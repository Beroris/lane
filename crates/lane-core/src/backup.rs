//! Copies of the board, kept beside it, and putting one back.
//!
//! Everything is in one file, so one bad change could spoil every project. The first program to
//! use the board on a day, the app or an agent's server, copies it before anything else happens
//! that day. The last seven of those are kept.
//!
//! A copy is put back into the file itself, through SQLite, instead of in its place: agents'
//! servers keep the file open for hours, and they go on working with what was put back.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::backup::{Backup as Copier, StepResult};
use rusqlite::{Connection, OpenFlags};

use crate::dates;
use crate::store::{Error, Result, Store, VERSION, invalid};
use crate::sync::Restored;

/// Daily copies kept.
const KEEP: usize = 7;
/// Copies kept of what was there before something replaced it.
const KEEP_BEFORE: usize = 3;
const DAILY: &str = "lane-";
const BEFORE: &str = "lane-before-restore-";

/// A copy of the whole board.
#[derive(Clone, Debug, PartialEq)]
pub struct Backup {
    pub path: PathBuf,
    /// When it was made.
    pub made_at: i64,
    /// It holds what was on the board before something replaced it: another copy, or sync.
    pub before_restore: bool,
    pub projects: i64,
    pub items: i64,
}

impl Backup {
    /// The file is still the copy that was listed: not removed, nor another one by the same name.
    pub fn is_there(&self) -> bool {
        made_at(&self.path) == Some(self.made_at)
    }
}

fn failed(what: &str, e: impl std::fmt::Display) -> Error {
    Error::Invalid(format!("{what}: {e}"))
}

/// The day or moment in a copy's name, and whether it was made before a restore. `None` for a file
/// that isn't a copy.
fn parse_name(path: &Path) -> Option<(String, bool)> {
    let name = path.file_name()?.to_str()?.strip_suffix(".db")?;
    let before = name.strip_prefix(BEFORE);
    let when = before.or_else(|| name.strip_prefix(DAILY))?;
    dates::valid(when.get(..10)?).then(|| (when.to_string(), before.is_some()))
}

fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn made_at(path: &Path) -> Option<i64> {
    Some(modified(path)?.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64)
}

/// The copies in a folder, newest first by name.
fn copies(dir: &Path) -> Vec<(PathBuf, String, bool)> {
    let mut found: Vec<(PathBuf, String, bool)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let (when, before) = parse_name(&path)?;
            Some((path, when, before))
        })
        .collect();
    found.sort_by(|a, b| b.1.cmp(&a.1));
    found
}

/// Removes the copies there are too many of, and what a program that was stopped halfway left.
fn prune(dir: &Path) {
    let all = copies(dir);
    for (before, keep) in [(false, KEEP), (true, KEEP_BEFORE)] {
        for (path, ..) in all.iter().filter(|c| c.2 == before).skip(keep) {
            let _ = fs::remove_file(path);
        }
    }
    for path in fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "tmp")) {
        if modified(&path).and_then(|m| m.elapsed().ok()).is_some_and(|age| age > Duration::from_secs(3600)) {
            let _ = fs::remove_file(path);
        }
    }
}

/// Opens a copy to read it, having checked that it is a board this version can use.
fn open_copy(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 1 {
        return invalid("that file isn't a copy of a board");
    }
    if version > VERSION {
        return invalid("that copy was made by a newer version of Lane");
    }
    Ok(conn)
}

impl Store {
    /// The folder the copies are in. `None` for a board that isn't in a file.
    pub fn backup_dir(&self) -> Option<PathBuf> {
        let file = self.conn.path().filter(|p| !p.is_empty())?;
        Some(Path::new(file).parent()?.join("backups"))
    }

    /// Copies the board if that hasn't been done today. `true` when there is a copy from today;
    /// `false` when there is nothing to copy yet.
    pub fn back_up_daily(&self) -> Result<bool> {
        let Some(dir) = self.backup_dir() else { return Ok(false) };
        let to = dir.join(format!("{DAILY}{}.db", dates::today()));
        if to.exists() {
            return Ok(true);
        }
        // An empty board would use up the day's copy before there was anything in it.
        if self.conn.query_row("SELECT COUNT(*) FROM projects", [], |r| r.get::<_, i64>(0))? == 0 {
            return Ok(false);
        }
        self.copy_to(&dir, &to)?;
        Ok(true)
    }

    fn copy_to(&self, dir: &Path, to: &Path) -> Result<()> {
        fs::create_dir_all(dir).map_err(|e| failed("can't make the folder for backups", e))?;
        // Written under another name first, so a copy with its proper name is always a whole one.
        let part = to.with_extension(format!("{}.tmp", std::process::id()));
        let _ = fs::remove_file(&part);
        let made = self
            .conn
            .execute("VACUUM INTO ?1", [part.to_string_lossy()])
            .map_err(Error::from)
            .and_then(|_| fs::rename(&part, to).map_err(|e| failed("can't save the backup", e)));
        if made.is_err() {
            let _ = fs::remove_file(&part);
        }
        made?;
        prune(dir);
        Ok(())
    }

    /// The copies there are, newest first. One that can't be read is left out.
    pub fn backups(&self) -> Vec<Backup> {
        let Some(dir) = self.backup_dir() else { return Vec::new() };
        let mut all: Vec<Backup> = copies(&dir)
            .into_iter()
            .filter_map(|(path, _, before_restore)| {
                let conn = open_copy(&path).ok()?;
                let count = |table: &str| conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get::<_, i64>(0)).ok();
                let made_at = made_at(&path)?;
                let (projects, items) = (count("projects")?, count("items")?);
                Some(Backup { path, made_at, before_restore, projects, items })
            })
            .collect();
        all.sort_by_key(|b| std::cmp::Reverse(b.made_at));
        all
    }

    /// Puts a copy back: the board becomes what it was then, for every program that has it open.
    /// What is there now is copied first, so this can be undone the same way.
    pub fn restore(&self, copy: &Path) -> Result<()> {
        let Some(file) = self.conn.path().filter(|p| !p.is_empty()) else { return invalid("this board isn't in a file") };
        let from = open_copy(copy)?;
        let sound: String = from.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
        if sound != "ok" {
            return invalid(format!("that copy is damaged: {sound}"));
        }
        self.back_up_before()?;
        let synced = self.sync_state()?;

        let mut live = Connection::open(file)?;
        live.busy_timeout(Duration::from_secs(5))?;
        {
            let copier = Copier::new(&from, &mut live)?;
            // All at once, as one change: others see the board before it or after it.
            let mut tries = 0;
            while copier.step(-1)? != StepResult::Done {
                tries += 1;
                if tries > 20 {
                    return invalid("another program is busy with the board. Try again in a moment");
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        // A copy from an older version is brought up to this one.
        let live = Store::init(live)?;
        // The copy may have what sync knew back then, which is no longer true.
        match synced {
            // The two boards are no longer in step, and the user says which one to go on with.
            Some(was) => live.write(|| {
                live.sync_start(was.slot, false, None)?;
                if let (Some(peer), Some(with)) = (&was.peer, &was.with) {
                    live.sync_set_peer(peer, with)?;
                }
                live.sync_settle(Restored::Ask)
            })?,
            None => live.sync_off()?,
        }
        Ok(())
    }

    /// Copies the board as it is now, before something replaces it.
    pub(crate) fn back_up_before(&self) -> Result<()> {
        let Some(dir) = self.backup_dir() else { return Ok(()) };
        self.copy_to(&dir, &dir.join(format!("{BEFORE}{}.db", dates::file_stamp())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NewItem;

    /// A folder of its own for a test, removed afterwards.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("lane-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Folder(dir)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn add(s: &Store, title: &str) {
        let project_id = s.projects().unwrap()[0].id;
        s.create_item(NewItem { project_id, title: title.into(), ..Default::default() }, "You").unwrap();
    }

    fn titles(s: &Store) -> Vec<String> {
        s.items(s.projects().unwrap()[0].id, false).unwrap().into_iter().map(|i| i.title).collect()
    }

    #[test]
    fn one_copy_a_day_and_seven_kept() {
        let dir = Folder::new("daily");
        let s = Store::open(&dir.0.join("lane.db")).unwrap();
        assert!(!s.back_up_daily().unwrap());
        s.create_project("Web", None, None).unwrap();
        let backups = dir.0.join("backups");
        fs::create_dir_all(&backups).unwrap();
        for day in 1..=9 {
            fs::write(backups.join(format!("lane-2025-01-0{day}.db")), "old").unwrap();
        }
        fs::write(backups.join("my notes.txt"), "mine").unwrap();
        assert!(s.back_up_daily().unwrap());
        // Once there is one for the day, it stays as it was.
        add(&s, "Later");
        assert!(s.back_up_daily().unwrap());
        let mut names: Vec<String> = fs::read_dir(&backups).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names.len(), 8, "{names:?}");
        assert_eq!(names[0], "lane-2025-01-04.db");
        assert!(names.contains(&"my notes.txt".to_string()));
        // The files that aren't boards are passed over.
        let listed = s.backups();
        assert_eq!((listed.len(), listed[0].projects, listed[0].items), (1, 1, 0));
    }

    #[test]
    fn a_copy_goes_back_while_another_program_has_the_board_open() {
        let dir = Folder::new("restore");
        let file = dir.0.join("lane.db");
        let app = Store::open(&file).unwrap();
        let agent = Store::open(&file).unwrap();
        app.create_project("Web", None, None).unwrap();
        add(&app, "Kept");
        assert!(app.back_up_daily().unwrap());
        add(&agent, "Added since");
        assert_eq!(titles(&app), ["Kept", "Added since"]);

        let seen = (app.data_version(), agent.data_version());
        app.restore(&app.backups()[0].path).unwrap();
        assert_eq!((titles(&app), titles(&agent)), (vec!["Kept".to_string()], vec!["Kept".to_string()]));
        // Both are told, and both can go on.
        assert!(app.data_version() != seen.0 && agent.data_version() != seen.1);
        add(&agent, "After");
        assert_eq!(titles(&app), ["Kept", "After"]);
        let mode: String = app.conn.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
        assert_eq!(mode, "wal");

        // What was there before can be had back.
        let before = app.backups().into_iter().find(|b| b.before_restore).unwrap();
        assert_eq!(before.items, 2);
        app.restore(&before.path).unwrap();
        assert_eq!(titles(&agent), ["Kept", "Added since"]);

        fs::write(dir.0.join("backups/lane-2025-01-01.db"), "not a board").unwrap();
        assert!(app.restore(&dir.0.join("backups/lane-2025-01-01.db")).is_err());
        assert_eq!(titles(&app), ["Kept", "Added since"]);
    }

    #[test]
    fn a_copy_is_known_from_another_by_its_name() {
        let dir = Folder::new("known");
        let s = Store::open(&dir.0.join("lane.db")).unwrap();
        s.create_project("Web", None, None).unwrap();
        s.back_up_daily().unwrap();
        let copy = s.backups().remove(0);
        assert!(copy.is_there());
        // Removed, and the day's copy made again.
        fs::remove_file(&copy.path).unwrap();
        assert!(!copy.is_there());
        fs::write(&copy.path, "").unwrap();
        fs::File::options().write(true).open(&copy.path).unwrap().set_modified(SystemTime::now() + Duration::from_secs(60)).unwrap();
        assert!(!copy.is_there());
    }

    #[test]
    fn a_copy_from_the_first_version_is_brought_up_to_date() {
        let dir = Folder::new("old");
        let s = Store::open(&dir.0.join("lane.db")).unwrap();
        s.create_project("Web", None, None).unwrap();
        s.back_up_daily().unwrap();
        let copy = s.backups().remove(0).path;
        let old = Connection::open(&copy).unwrap();
        old.execute_batch("ALTER TABLE activity DROP COLUMN was; ALTER TABLE projects DROP COLUMN icon; PRAGMA user_version = 1;").unwrap();
        drop(old);
        s.restore(&copy).unwrap();
        add(&s, "Works");
        assert_eq!(titles(&s), ["Works"]);
        let newer = Connection::open(&copy).unwrap();
        newer.pragma_update(None, "user_version", VERSION + 1).unwrap();
        drop(newer);
        assert!(s.restore(&copy).unwrap_err().to_string().contains("newer"));
    }
}
