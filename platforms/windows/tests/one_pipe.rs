//! `sync-serve` the way Windows' SSH server runs it: with one pipe for both its input and its
//! output, opened for overlapped use. A read that waits on such a pipe ends when a write does, as
//! if the other end had closed.
#![cfg(windows)]

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{FromRawHandle, RawHandle};
use std::process::{Command, Stdio};
use std::time::Duration;

const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const PIPE_ACCESS_DUPLEX: u32 = 3;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateNamedPipeW(name: *const u16, open: u32, mode: u32, most: u32, out: u32, into: u32, wait: u32, security: *const u8) -> RawHandle;
}

/// Both ends of a pipe that goes both ways: this program's, and the one to give away.
fn pipe() -> (File, File) {
    let name = format!(r"\\.\pipe\lane-test-{}", std::process::id());
    let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let ours = unsafe { CreateNamedPipeW(wide.as_ptr(), PIPE_ACCESS_DUPLEX, 0, 1, 65536, 65536, 0, std::ptr::null()) };
    assert_ne!(ours as isize, -1, "{}", std::io::Error::last_os_error());
    let theirs = OpenOptions::new().read(true).write(true).custom_flags(FILE_FLAG_OVERLAPPED).open(name).unwrap();
    (unsafe { File::from_raw_handle(ours) }, theirs)
}

#[test]
fn sync_goes_on_over_one_pipe_for_both_ways() {
    let dir = std::env::temp_dir().join(format!("lane-one-pipe-{}", std::process::id()));
    let (ours, theirs) = pipe();
    let mut child = Command::new(env!("CARGO_BIN_EXE_lane"))
        .arg("sync-serve")
        .env("LANE_DATA", &dir)
        .stdin(Stdio::from(theirs.try_clone().unwrap()))
        .stdout(Stdio::from(theirs))
        .spawn()
        .unwrap();
    let (done, waiting) = std::sync::mpsc::channel();
    let talk = std::thread::spawn(move || {
        let mut from = BufReader::new(ours.try_clone().unwrap());
        let mut to = ours;
        // The last one is longer than the pipe holds.
        for (n, padding) in [0, 10, 0, 300_000].into_iter().enumerate() {
            // Long enough for the other end to be waiting for it.
            std::thread::sleep(Duration::from_millis(300));
            let sent = writeln!(to, r#"{{"lane_sync":1,"ask":"hello","pad":"{}"}}"#, "x".repeat(padding));
            sent.unwrap_or_else(|e| panic!("message {n} couldn't be sent: {e}"));
            let mut line = String::new();
            from.read_line(&mut line).unwrap_or_else(|e| panic!("message {n} got no answer: {e}"));
            assert!(line.contains(r#""together":false"#), "message {n} was answered with {line:?}");
        }
        let _ = done.send(());
    });
    let in_time = waiting.recv_timeout(Duration::from_secs(30));
    // Also ends a conversation that hangs.
    let _ = child.kill();
    let _ = child.wait();
    let talked = talk.join();
    let _ = std::fs::remove_dir_all(&dir);
    talked.unwrap();
    in_time.expect("no answer within 30 seconds");
}
