//! One running copy: a locked file says whether another is running, and a socket beside it lets a
//! second launch (or `--quit`) hand it a command. Both are in a folder only this user can open.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::time::Duration;

use crate::folders;

/// Development builds use their own name, so one can run beside an installed copy.
const NAME: &str = if cfg!(debug_assertions) { "lane-dev" } else { "lane" };
/// Longer than any command there is.
const LONGEST: u64 = 64;

/// Held for the life of the process; the system lets go of it when the process ends.
pub struct Instance(#[allow(dead_code)] File);

fn path(ending: &str) -> PathBuf {
    folders::runtime_dir().join(format!("{NAME}.{ending}"))
}

/// Takes the lock. `None` when another copy already holds it.
pub fn claim() -> io::Result<Option<Instance>> {
    let file = OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).open(path("lock"))?;
    // SAFETY: the file is open for as long as the call lasts.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(Some(Instance(file)));
    }
    match io::Error::last_os_error() {
        e if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
        e => Err(e),
    }
}

/// Sends `command` to the running copy and says whether it was reached. Waits up to `wait_ms` for
/// a copy that is still starting.
pub fn send(command: &str, wait_ms: u64) -> bool {
    let mut waited = 0;
    loop {
        if let Ok(mut stream) = UnixStream::connect(path("sock")) {
            return stream.write_all(command.as_bytes()).is_ok();
        }
        if waited >= wait_ms {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
        waited += 100;
    }
}

/// Waits for the running copy to end, up to `ms`. `false` when it is still there.
pub fn wait_for_exit(ms: u64) -> bool {
    for _ in 0..=ms / 100 {
        if !matches!(claim(), Ok(None)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

/// Starts taking commands. Only for the copy that holds the lock: a socket that is already there
/// was left by one that has ended.
pub fn listen() -> io::Result<()> {
    let at = path("sock");
    let _ = std::fs::remove_file(&at);
    let listener = UnixListener::bind(at)?;
    std::thread::Builder::new().name("lane-commands".into()).spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut command = String::new();
            if stream.take(LONGEST).read_to_string(&mut command).is_err() {
                continue;
            }
            if command == "quit" {
                // If the app hasn't closed itself in a few seconds, end it anyway. Everything is
                // saved as it changes, so nothing is lost.
                std::thread::spawn(|| {
                    std::thread::sleep(Duration::from_secs(5));
                    std::process::exit(0);
                });
            }
            let _ = slint::invoke_from_event_loop(move || lane_app::external_command(&command));
        }
    })?;
    Ok(())
}
