//! Reads the picture file an agent names for a project's tile.
//!
//! An agent can be talked into things by text it reads, so the file has to be on this computer:
//! only opening one on a stranger's server would already tell that server who is asking. And
//! whatever is wrong gets the same answer, so that an agent can't learn from it which files exist.
//!
//! A drive letter the user gave to a network folder counts as this computer: they chose that server.

use std::path::{Component, Path, PathBuf, Prefix};

/// The answer to every path that gives no icon.
pub const UNUSABLE: &str = "that can't be used as an icon: give the full path of a PNG, JPEG, ICO, BMP or SVG file on this computer, \
at most 20 MB and 8192 pixels a side, or less with more colour depth";

/// More links than this in one path go round in circles.
const LINKS: usize = 16;

pub fn read(path: &str) -> Result<Vec<u8>, String> {
    let read = || {
        let path = on_this_computer(Path::new(path), LINKS)?;
        // Not a pipe or a device, which might never end.
        let about = std::fs::metadata(&path).ok()?;
        if about.is_file() && about.len() <= lane_core::icon::MAX_FILE { std::fs::read(&path).ok() } else { None }
    };
    read().ok_or_else(|| UNUSABLE.into())
}

/// The path with the links in it followed, or `None` when it leads to another computer. Looks at
/// each folder on the way before going into it, and never opens what a link points at to find out.
fn on_this_computer(path: &Path, links: usize) -> Option<PathBuf> {
    if !is_local(path) {
        return None;
    }
    let mut steps: Vec<&Path> = path.ancestors().collect();
    steps.reverse();
    for step in steps {
        if std::fs::symlink_metadata(step).ok()?.is_symlink() {
            let target = step.parent()?.join(std::fs::read_link(step).ok()?);
            let rest = path.strip_prefix(step).ok()?;
            // Joining nothing would add a separator, and a file with one isn't found.
            let whole = if rest.as_os_str().is_empty() { target } else { target.join(rest) };
            return on_this_computer(&whole, links.checked_sub(1)?);
        }
    }
    Some(path.into())
}

/// A full path that starts at a drive, or at the root where there are no drives. Windows also has
/// paths that start at a server (`\\server\share`, `//server/share`, `\\?\UNC\server\share`) or a
/// device (`\\.\pipe\name`). `\\?\Volume{…}` is a disk here, and what a folder that one is mounted at
/// links to.
fn is_local(path: &Path) -> bool {
    path.is_absolute()
        && match path.components().next() {
            Some(Component::Prefix(start)) => match start.kind() {
                Prefix::Disk(_) | Prefix::VerbatimDisk(_) => true,
                Prefix::Verbatim(name) => name.to_string_lossy().starts_with("Volume{"),
                _ => false,
            },
            _ => cfg!(not(windows)),
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_full_paths_on_this_computer_are_local() {
        for path in ["icon.png", "../icon.png", "", "https://example.com/icon.png"] {
            assert!(!is_local(Path::new(path)), "{path}");
        }
        #[cfg(windows)]
        {
            for path in [r"C:\icons\a.png", "C:/icons/a.png", r"\\?\C:\icons\a.png", r"\\?\Volume{26a21bda-0000-0000-0000-100000000000}\a.png"] {
                assert!(is_local(Path::new(path)), "{path}");
            }
            for path in [
                r"\\server\share\a.png",
                "//server/share/a.png",
                r"\/server\share\a.png",
                r"\\server@80\share\a.png",
                r"\\?\UNC\server\share\a.png",
                r"\\.\UNC\server\share\a.png",
                r"\\.\pipe\name",
                r"\\?\GLOBALROOT\Device\Mup\server\share\a.png",
                r"\??\UNC\server\share\a.png",
                r"\icons\a.png",
                "C:a.png",
            ] {
                assert!(!is_local(Path::new(path)), "{path}");
            }
        }
        #[cfg(not(windows))]
        assert!(is_local(Path::new("/home/me/a.png")));
    }

    #[test]
    fn a_link_is_followed_to_a_file_here_and_not_to_a_server() {
        let dir = std::env::temp_dir().join(format!("lane-picture-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("real")).unwrap();
        std::fs::write(dir.join("real/a.png"), b"a").unwrap();
        let text = |name: &str| dir.join(name).to_string_lossy().into_owned();
        assert_eq!(read(&text("real/a.png")).unwrap(), b"a");
        assert_eq!(read(&text("real")).unwrap_err(), UNUSABLE);

        // A junction, which every account may make, is followed like a link.
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(dir.join("junction")).arg(dir.join("real")).output().unwrap();
            assert!(made.status.success());
            assert_eq!(on_this_computer(&dir.join("junction/a.png"), LINKS), Some(dir.join("real").join("a.png")));
            assert_eq!(read(&text("junction/a.png")).unwrap(), b"a");
        }

        #[cfg(windows)]
        let link = |target: &str, name: &str| std::os::windows::fs::symlink_dir(target, dir.join(name));
        #[cfg(not(windows))]
        let link = |target: &str, name: &str| std::os::unix::fs::symlink(target, dir.join(name));
        // Windows lets only some accounts make links. The rest can't be tested there.
        if link("real", "here").is_ok() {
            assert_eq!(read(&text("here/a.png")).unwrap(), b"a");
            link("round", "round").unwrap();
            assert_eq!(read(&text("round/a.png")).unwrap_err(), UNUSABLE);
            #[cfg(windows)]
            {
                // Refused before anything is opened: the answer alone would be the same after a try.
                link(r"\\lane-test.invalid\share", "there").unwrap();
                assert_eq!(on_this_computer(&dir.join("there/a.png"), LINKS), None);
                assert_eq!(on_this_computer(&dir.join("there"), LINKS), None);
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
