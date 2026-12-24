//! Where things are kept. Nothing here may rely on the desktop's variables being set: Codex starts
//! MCP servers without most of them.

use std::ffi::{CStr, OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

/// A folder named by a variable. One that isn't absolute doesn't count, as the XDG rules say.
fn named(value: Option<OsString>) -> Option<PathBuf> {
    value.map(PathBuf::from).filter(|p| p.is_absolute())
}

/// The user's home folder as the system has it on record.
fn recorded_home() -> Option<PathBuf> {
    // SAFETY: called before other threads use it, and what it points to is copied at once.
    unsafe {
        let entry = libc::getpwuid(libc::geteuid());
        if entry.is_null() || (*entry).pw_dir.is_null() {
            return None;
        }
        Some(PathBuf::from(OsStr::from_bytes(CStr::from_ptr((*entry).pw_dir).to_bytes())))
    }
}

fn usual_data_dir(xdg: Option<OsString>, home: Option<OsString>) -> PathBuf {
    named(xdg)
        .or_else(|| Some(named(home).or_else(recorded_home)?.join(".local/share")))
        .unwrap_or_else(std::env::temp_dir)
        .join("lane")
}

/// Makes a folder only this user can look into, if it isn't there.
fn make(dir: &Path) -> bool {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).is_ok()
}

/// Where the database lives, created if needed: the folder `LANE_DATA` names if it is set,
/// otherwise `~/.local/share/lane`. The app and its MCP server both come here, which is how they
/// see the same boards.
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("LANE_DATA").map(PathBuf::from).filter(|d| !d.as_os_str().is_empty())
        && make(&dir)
    {
        return dir;
    }
    let dir = usual_data_dir(std::env::var_os("XDG_DATA_HOME"), std::env::var_os("HOME"));
    make(&dir);
    dir
}

/// The folder the system keeps for this user's running programs, which nobody else can get into.
/// The data folder when there is none.
pub fn runtime_dir() -> PathBuf {
    // SAFETY: it takes nothing and can't fail.
    let usual = || PathBuf::from(format!("/run/user/{}", unsafe { libc::geteuid() }));
    named(std::env::var_os("XDG_RUNTIME_DIR")).filter(|d| d.is_dir()).or_else(|| Some(usual()).filter(|d| d.is_dir())).unwrap_or_else(data_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_data_folder_follows_the_xdg_rules() {
        let at = |xdg: Option<&str>, home: Option<&str>| usual_data_dir(xdg.map(Into::into), home.map(Into::into));
        assert_eq!(at(Some("/data"), Some("/home/a")), Path::new("/data/lane"));
        assert_eq!(at(None, Some("/home/a")), Path::new("/home/a/.local/share/lane"));
        assert_eq!(at(Some("relative"), Some("/home/a")), Path::new("/home/a/.local/share/lane"));
        assert_eq!(at(Some(""), Some("/home/a")), Path::new("/home/a/.local/share/lane"));
        // Without either, the system's own record of the home folder is used.
        assert!(at(None, None).ends_with(".local/share/lane"));
    }
}
