//! The SQLite file and every way to change it.
//!
//! The app and the MCP server each open their own connection to the same file. Write-ahead
//! logging lets them read while the other writes, and `data_version` tells the app when the
//! file has been changed from outside so it can reload.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};

use crate::model::*;
use crate::{COLOURS, dates};

#[derive(Debug)]
pub enum Error {
    /// The thing asked for doesn't exist. The text says which.
    NotFound(String),
    /// The request can't be carried out as given. The text says why.
    Invalid(String),
    /// The text to be replaced isn't the one the change was made from: somebody edited it first.
    Stale,
    Db(rusqlite::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotFound(what) => write!(f, "{what} not found"),
            Error::Invalid(why) => f.write_str(why),
            Error::Stale => f.write_str("the description has changed since it was read"),
            Error::Db(e) => write!(f, "database error: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Db(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn invalid<T>(why: impl Into<String>) -> Result<T> {
    Err(Error::Invalid(why.into()))
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Room left between neighbours in a column, so a card can be dropped between two others
/// without renumbering the rest.
const GAP: f64 = 1024.0;

/// The version of the tables below, kept in the file. A file with an older one is brought up to it
/// when it is opened. Only add to the tables: an agent's server that was started before an update
/// goes on using the file with the old program.
pub(crate) const VERSION: i64 = 3;

const SCHEMA: &str = "
CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE projects(
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    key TEXT NOT NULL UNIQUE COLLATE NOCASE,
    description TEXT NOT NULL DEFAULT '',
    colour TEXT NOT NULL,
    next_number INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL
);
CREATE TABLE statuses(
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    kind INTEGER NOT NULL,
    position REAL NOT NULL
);
CREATE TABLE modules(
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    name TEXT NOT NULL
);
CREATE TABLE labels(
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    colour TEXT NOT NULL
);
CREATE TABLE items(
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    number INTEGER NOT NULL,
    title TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    status_id INTEGER NOT NULL REFERENCES statuses(id),
    priority INTEGER NOT NULL DEFAULT 0,
    kind INTEGER NOT NULL DEFAULT 0,
    module_id INTEGER REFERENCES modules(id) ON DELETE SET NULL,
    due TEXT,
    position REAL NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    completed_at INTEGER,
    archived INTEGER NOT NULL DEFAULT 0,
    UNIQUE(project_id, number)
);
CREATE INDEX items_by_project ON items(project_id, archived);
CREATE TABLE item_labels(
    item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    label_id INTEGER NOT NULL REFERENCES labels(id) ON DELETE CASCADE,
    PRIMARY KEY(item_id, label_id)
) WITHOUT ROWID;
CREATE TABLE comments(
    id INTEGER PRIMARY KEY,
    item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    author TEXT NOT NULL,
    body TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX comments_by_item ON comments(item_id);
CREATE TABLE activity(
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    item_id INTEGER REFERENCES items(id) ON DELETE SET NULL,
    item_key TEXT NOT NULL,
    item_title TEXT NOT NULL,
    actor TEXT NOT NULL,
    text TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX activity_by_project ON activity(project_id, id);
CREATE INDEX activity_by_item ON activity(item_id, id);
";

const ITEM_COLUMNS: &str = "i.id, i.project_id, i.number, p.key, i.title, i.description, i.status_id, i.priority, i.kind, i.module_id, i.due, i.position, \
     i.created_at, i.updated_at, i.completed_at, i.archived, (SELECT COUNT(*) FROM comments c WHERE c.item_id = i.id)";

fn item_from(row: &Row<'_>) -> rusqlite::Result<Item> {
    let number: i64 = row.get(2)?;
    let key: String = row.get(3)?;
    Ok(Item {
        id: row.get(0)?,
        project_id: row.get(1)?,
        number,
        key: format!("{key}-{number}"),
        title: row.get(4)?,
        description: row.get(5)?,
        status_id: row.get(6)?,
        priority: Priority::from_i64(row.get(7)?),
        kind: Kind::from_i64(row.get(8)?),
        module_id: row.get(9)?,
        due: row.get(10)?,
        position: row.get(11)?,
        created_at: row.get(12)?,
        updated_at: row.get(13)?,
        completed_at: row.get(14)?,
        archived: row.get::<_, i64>(15)? != 0,
        labels: Vec::new(),
        comments: row.get(16)?,
    })
}

fn project_from(row: &Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: row.get(0)?,
        name: row.get(1)?,
        key: row.get(2)?,
        description: row.get(3)?,
        colour: row.get(4)?,
        created_at: row.get(5)?,
        icon: row.get(6)?,
    })
}

fn status_from(row: &Row<'_>) -> rusqlite::Result<Status> {
    Ok(Status { id: row.get(0)?, project_id: row.get(1)?, name: row.get(2)?, kind: StatusKind::from_i64(row.get(3)?), position: row.get(4)? })
}

const ACTIVITY_COLUMNS: &str = "id, project_id, item_id, item_key, item_title, actor, text, created_at, was IS NOT NULL";

fn activity_from(row: &Row<'_>) -> rusqlite::Result<Activity> {
    Ok(Activity {
        id: row.get(0)?,
        project_id: row.get(1)?,
        item_id: row.get(2)?,
        item_key: row.get(3)?,
        item_title: row.get(4)?,
        actor: row.get(5)?,
        text: row.get(6)?,
        created_at: row.get(7)?,
        keeps_text: row.get(8)?,
    })
}

/// A name with the spaces at its ends removed, or an error naming what was left blank.
fn clean_name(what: &str, name: &str) -> Result<String> {
    let t = name.trim();
    if t.is_empty() {
        return invalid(format!("{what} needs a name"));
    }
    if t.chars().count() > 200 {
        return invalid(format!("{what} name is too long (200 characters at most)"));
    }
    Ok(t.to_string())
}

/// A project key made from a name: the initials of its words, or the start of a single word.
pub fn key_from_name(name: &str) -> String {
    let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let raw: String = match words.len() {
        0 => "PRJ".into(),
        1 => words[0].chars().take(3).collect(),
        _ => words.iter().take(4).filter_map(|w| w.chars().next()).collect(),
    };
    let key: String = raw.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_uppercase();
    if key.is_empty() { "PRJ".into() } else { key }
}

fn clean_key(key: &str) -> Result<String> {
    let k: String = key.trim().to_ascii_uppercase();
    if k.is_empty() || k.len() > 8 || !k.chars().all(|c| c.is_ascii_alphanumeric()) || !k.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
        return invalid("a project key is 1 to 8 letters or digits and starts with a letter, like WEB or APP2");
    }
    Ok(k)
}

pub struct Store {
    pub(crate) conn: Connection,
}

impl Store {
    /// Opens the file, creating it and its tables on first use.
    pub fn open(path: &Path) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }

    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    pub(crate) fn init(conn: Connection) -> Result<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        // The write-ahead file is cut back to 1 MB when it is next reset, instead of keeping the
        // largest size it ever reached: servers stay open for hours, so it is rarely removed.
        conn.pragma_update(None, "journal_size_limit", 1_048_576)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        Self::migrate(&conn)?;
        Ok(Store { conn })
    }

    /// Makes the tables in a new file, and adds what later versions added to an old one.
    fn migrate(conn: &Connection) -> Result<()> {
        let version = || conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0));
        if version()? >= VERSION {
            return Ok(());
        }
        // The app and an agent's server can open a file at the same moment: take the write lock
        // first and look again, so only one of them does this.
        let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        let from = version()?;
        if from < 1 {
            tx.execute_batch(SCHEMA)?;
        }
        if from < 2 {
            tx.execute_batch("ALTER TABLE projects ADD COLUMN icon BLOB;")?;
        }
        if from < 3 {
            // The description an edit replaced, so it can be put back.
            tx.execute_batch("ALTER TABLE activity ADD COLUMN was TEXT;")?;
        }
        if from < VERSION {
            tx.pragma_update(None, "user_version", VERSION)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Carries out a change as one whole: everything in `change` is saved together, or none of it.
    /// The write lock is taken before `change` reads anything, so what it reads can't be altered by
    /// another program before it writes. Called inside another change, it becomes part of that one.
    pub(crate) fn write<T>(&self, change: impl FnOnce() -> Result<T>) -> Result<T> {
        if !self.conn.is_autocommit() {
            return change();
        }
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let out = change()?;
        tx.commit()?;
        Ok(out)
    }

    /// Changes each time another connection commits to the file. Not changed by this one.
    pub fn data_version(&self) -> i64 {
        self.conn.query_row("PRAGMA data_version", [], |r| r.get(0)).unwrap_or(0)
    }

    // ─── Settings ───

    pub fn setting(&self, key: &str) -> Option<String> {
        self.conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0)).optional().ok().flatten()
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute("INSERT INTO meta(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value", params![key, value])?;
        Ok(())
    }

    // ─── Projects ───

    pub fn projects(&self) -> Result<Vec<Project>> {
        let mut q = self.conn.prepare("SELECT id, name, key, description, colour, created_at, length(icon) FROM projects ORDER BY created_at, id")?;
        let rows = q.query_map([], project_from)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// The projects' pictures, as `(project, PNG)`. Not part of [`Project`], which is read far more
    /// often than a picture changes.
    pub fn icons(&self) -> Result<Vec<(Id, Vec<u8>)>> {
        let mut q = self.conn.prepare("SELECT id, icon FROM projects WHERE icon IS NOT NULL")?;
        let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn project(&self, id: Id) -> Result<Project> {
        self.conn
            .query_row("SELECT id, name, key, description, colour, created_at, length(icon) FROM projects WHERE id = ?1", [id], project_from)
            .optional()?
            .ok_or_else(|| Error::NotFound("project".into()))
    }

    /// Finds a project by its key or its name, ignoring case.
    pub fn find_project(&self, text: &str) -> Result<Option<Project>> {
        let t = text.trim();
        let all = self.projects()?;
        Ok(all.iter().find(|p| p.key.eq_ignore_ascii_case(t)).or_else(|| all.iter().find(|p| p.name.eq_ignore_ascii_case(t))).cloned())
    }

    /// Creates a project with the usual four columns. Without a key, one is made from the name.
    pub fn create_project(&self, name: &str, key: Option<&str>, colour: Option<&str>) -> Result<Project> {
        self.write(|| {
            let name = clean_name("a project", name)?;
            let existing = self.projects()?;
            let key = match key.map(str::trim).filter(|k| !k.is_empty()) {
                Some(k) => {
                    let k = clean_key(k)?;
                    if existing.iter().any(|p| p.key.eq_ignore_ascii_case(&k)) {
                        return invalid(format!("another project already uses the key {k}"));
                    }
                    k
                }
                None => {
                    let base = key_from_name(&name);
                    let mut k = base.clone();
                    let mut n = 2;
                    while existing.iter().any(|p| p.key.eq_ignore_ascii_case(&k)) {
                        k = format!("{base}{n}");
                        n += 1;
                    }
                    k
                }
            };
            let colour = match colour {
                Some(c) => crate::colour_hex(c).ok_or_else(|| Error::Invalid(format!("unknown colour: {c}")))?,
                // The next colour nobody has yet, so projects are told apart at a glance.
                None => COLOURS
                    .iter()
                    .map(|(_, hex)| *hex)
                    .find(|hex| !existing.iter().any(|p| p.colour == *hex))
                    .unwrap_or(COLOURS[existing.len() % COLOURS.len()].1)
                    .to_string(),
            };
            self.conn.execute("INSERT INTO projects(name, key, colour, created_at) VALUES(?1, ?2, ?3, ?4)", params![name, key, colour, now()])?;
            let id = self.conn.last_insert_rowid();
            for (i, (status, kind)) in
                [("To Do", StatusKind::Todo), ("In Progress", StatusKind::Started), ("In Review", StatusKind::Review), ("Done", StatusKind::Done)]
                    .iter()
                    .enumerate()
            {
                self.conn.execute(
                    "INSERT INTO statuses(project_id, name, kind, position) VALUES(?1, ?2, ?3, ?4)",
                    params![id, status, kind.as_i64(), (i as f64 + 1.0) * GAP],
                )?;
            }
            self.project(id)
        })
    }

    pub fn update_project(&self, id: Id, name: Option<&str>, key: Option<&str>, description: Option<&str>, colour: Option<&str>) -> Result<Project> {
        self.write(|| {
            let current = self.project(id)?;
            if let Some(name) = name {
                self.conn.execute("UPDATE projects SET name = ?1 WHERE id = ?2", params![clean_name("a project", name)?, id])?;
            }
            if let Some(key) = key {
                let k = clean_key(key)?;
                if !k.eq_ignore_ascii_case(&current.key) && self.projects()?.iter().any(|p| p.key.eq_ignore_ascii_case(&k)) {
                    return invalid(format!("another project already uses the key {k}"));
                }
                self.conn.execute("UPDATE projects SET key = ?1 WHERE id = ?2", params![k, id])?;
            }
            if let Some(description) = description {
                self.conn.execute("UPDATE projects SET description = ?1 WHERE id = ?2", params![description.trim(), id])?;
            }
            if let Some(colour) = colour {
                let hex = crate::colour_hex(colour).ok_or_else(|| Error::Invalid(format!("unknown colour: {colour}")))?;
                self.conn.execute("UPDATE projects SET colour = ?1 WHERE id = ?2", params![hex, id])?;
            }
            self.project(id)
        })
    }

    /// Gives a project a picture for its tile, from the bytes of a picture file (PNG, JPEG, ICO,
    /// BMP or SVG), or takes the picture away so the tile shows its letters again.
    pub fn set_project_icon(&self, id: Id, picture: Option<&[u8]>) -> Result<Project> {
        // Read before the file is locked: a large picture takes a moment.
        let stored = picture.map(crate::icon::normalise).transpose().map_err(Error::Invalid)?;
        self.write(|| {
            if self.conn.execute("UPDATE projects SET icon = ?1 WHERE id = ?2", params![stored, id])? == 0 {
                return Err(Error::NotFound("project".into()));
            }
            self.project(id)
        })
    }

    /// Deletes a project and everything in it.
    pub fn delete_project(&self, id: Id) -> Result<()> {
        self.write(|| {
            self.project(id)?;
            // Items point at statuses without a cascade, so they go first.
            self.conn.execute("DELETE FROM items WHERE project_id = ?1", [id])?;
            self.conn.execute("DELETE FROM projects WHERE id = ?1", [id])?;
            Ok(())
        })
    }

    // ─── Columns ───

    pub fn statuses(&self, project_id: Id) -> Result<Vec<Status>> {
        let mut q = self.conn.prepare("SELECT id, project_id, name, kind, position FROM statuses WHERE project_id = ?1 ORDER BY position, id")?;
        let rows = q.query_map([project_id], status_from)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// How many items that aren't archived each of a project's columns holds, as `(column, count)`.
    /// Columns with none are left out.
    pub fn item_counts(&self, project_id: Id) -> Result<Vec<(Id, i64)>> {
        let mut q = self.conn.prepare("SELECT status_id, COUNT(*) FROM items WHERE project_id = ?1 AND archived = 0 GROUP BY status_id")?;
        let rows = q.query_map([project_id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn status(&self, id: Id) -> Result<Status> {
        self.conn
            .query_row("SELECT id, project_id, name, kind, position FROM statuses WHERE id = ?1", [id], status_from)
            .optional()?
            .ok_or_else(|| Error::NotFound("column".into()))
    }

    pub fn create_status(&self, project_id: Id, name: &str, kind: StatusKind) -> Result<Status> {
        self.write(|| {
            let name = clean_name("a column", name)?;
            let existing = self.statuses(project_id)?;
            if existing.iter().any(|s| s.name.eq_ignore_ascii_case(&name)) {
                return invalid(format!("there is already a column called {name}"));
            }
            let position = existing.last().map_or(GAP, |s| s.position + GAP);
            self.conn
                .execute("INSERT INTO statuses(project_id, name, kind, position) VALUES(?1, ?2, ?3, ?4)", params![project_id, name, kind.as_i64(), position])?;
            self.status(self.conn.last_insert_rowid())
        })
    }

    pub fn update_status(&self, id: Id, name: Option<&str>, kind: Option<StatusKind>) -> Result<Status> {
        self.write(|| {
            let current = self.status(id)?;
            if let Some(name) = name {
                let name = clean_name("a column", name)?;
                if self.statuses(current.project_id)?.iter().any(|s| s.id != id && s.name.eq_ignore_ascii_case(&name)) {
                    return invalid(format!("there is already a column called {name}"));
                }
                self.conn.execute("UPDATE statuses SET name = ?1 WHERE id = ?2", params![name, id])?;
            }
            if let Some(kind) = kind {
                self.conn.execute("UPDATE statuses SET kind = ?1 WHERE id = ?2", params![kind.as_i64(), id])?;
                // Items in a column that now counts as done are done, and the other way round.
                if kind.is_closed() {
                    self.conn.execute("UPDATE items SET completed_at = ?1 WHERE status_id = ?2 AND completed_at IS NULL", params![now(), id])?;
                } else {
                    self.conn.execute("UPDATE items SET completed_at = NULL WHERE status_id = ?1", [id])?;
                }
            }
            self.status(id)
        })
    }

    /// Moves a column one place left (`-1`) or right (`1`).
    pub fn shift_status(&self, id: Id, direction: i32) -> Result<()> {
        self.write(|| {
            let current = self.status(id)?;
            let all = self.statuses(current.project_id)?;
            let Some(at) = all.iter().position(|s| s.id == id) else { return Ok(()) };
            let to = at as i32 + direction.signum();
            if to < 0 || to as usize >= all.len() {
                return Ok(());
            }
            let other = &all[to as usize];
            self.conn.execute("UPDATE statuses SET position = ?1 WHERE id = ?2", params![other.position, id])?;
            self.conn.execute("UPDATE statuses SET position = ?1 WHERE id = ?2", params![current.position, other.id])?;
            Ok(())
        })
    }

    /// Deletes a column. Its items move to the column before it, or after when it was the first.
    pub fn delete_status(&self, id: Id) -> Result<()> {
        self.write(|| {
            let current = self.status(id)?;
            let all = self.statuses(current.project_id)?;
            if all.len() <= 1 {
                return invalid("a project needs at least one column");
            }
            let at = all.iter().position(|s| s.id == id).unwrap_or(0);
            let heir = if at > 0 { &all[at - 1] } else { &all[1] };
            let base: f64 = self.conn.query_row("SELECT COALESCE(MAX(position), 0) FROM items WHERE status_id = ?1", [heir.id], |r| r.get(0))?;
            self.conn.execute("UPDATE items SET status_id = ?1, position = position + ?2 WHERE status_id = ?3", params![heir.id, base + GAP, id])?;
            if heir.kind.is_closed() {
                self.conn.execute("UPDATE items SET completed_at = ?1 WHERE status_id = ?2 AND completed_at IS NULL", params![now(), heir.id])?;
            } else {
                self.conn.execute("UPDATE items SET completed_at = NULL WHERE status_id = ?1", [heir.id])?;
            }
            self.conn.execute("DELETE FROM statuses WHERE id = ?1", [id])?;
            Ok(())
        })
    }

    // ─── Modules ───

    pub fn modules(&self, project_id: Id) -> Result<Vec<Module>> {
        let mut q = self.conn.prepare("SELECT id, project_id, name FROM modules WHERE project_id = ?1 ORDER BY id")?;
        let rows =
            q.query_map([project_id], |r| Ok(Module { id: r.get(0)?, project_id: r.get(1)?, name: r.get(2)? }))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn create_module(&self, project_id: Id, name: &str) -> Result<Module> {
        self.write(|| {
            let name = clean_name("a module", name)?;
            if let Some(m) = self.modules(project_id)?.into_iter().find(|m| m.name.eq_ignore_ascii_case(&name)) {
                return Ok(m);
            }
            self.project(project_id)?;
            self.conn.execute("INSERT INTO modules(project_id, name) VALUES(?1, ?2)", params![project_id, name])?;
            Ok(Module { id: self.conn.last_insert_rowid(), project_id, name })
        })
    }

    pub fn rename_module(&self, id: Id, name: &str) -> Result<()> {
        let name = clean_name("a module", name)?;
        if self.conn.execute("UPDATE modules SET name = ?1 WHERE id = ?2", params![name, id])? == 0 {
            return Err(Error::NotFound("module".into()));
        }
        Ok(())
    }

    /// Deletes a module. Its items stay, without a module.
    pub fn delete_module(&self, id: Id) -> Result<()> {
        self.conn.execute("DELETE FROM modules WHERE id = ?1", [id])?;
        Ok(())
    }

    // ─── Labels ───

    pub fn labels(&self, project_id: Id) -> Result<Vec<Label>> {
        let mut q = self.conn.prepare("SELECT id, project_id, name, colour FROM labels WHERE project_id = ?1 ORDER BY id")?;
        let rows = q
            .query_map([project_id], |r| Ok(Label { id: r.get(0)?, project_id: r.get(1)?, name: r.get(2)?, colour: r.get(3)? }))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Creates a label, or returns the one with that name. Without a colour it takes the next
    /// one the project's labels haven't used.
    pub fn create_label(&self, project_id: Id, name: &str, colour: Option<&str>) -> Result<Label> {
        self.write(|| {
            let name = clean_name("a label", name)?;
            let existing = self.labels(project_id)?;
            if let Some(l) = existing.iter().find(|l| l.name.eq_ignore_ascii_case(&name)) {
                return Ok(l.clone());
            }
            self.project(project_id)?;
            let colour = match colour {
                Some(c) => crate::colour_hex(c).ok_or_else(|| Error::Invalid(format!("unknown colour: {c}")))?,
                None => {
                    // Start from red and walk the wheel, so the first labels look different from the project's own colour.
                    let order = [8, 2, 6, 4, 1, 7, 3, 0, 5, 9];
                    order
                        .iter()
                        .map(|&i| COLOURS[i].1)
                        .find(|hex| !existing.iter().any(|l| l.colour == *hex))
                        .unwrap_or(COLOURS[order[existing.len() % order.len()]].1)
                        .to_string()
                }
            };
            self.conn.execute("INSERT INTO labels(project_id, name, colour) VALUES(?1, ?2, ?3)", params![project_id, name, colour])?;
            Ok(Label { id: self.conn.last_insert_rowid(), project_id, name, colour })
        })
    }

    pub fn update_label(&self, id: Id, name: Option<&str>, colour: Option<&str>) -> Result<()> {
        self.write(|| {
            if let Some(name) = name {
                self.conn.execute("UPDATE labels SET name = ?1 WHERE id = ?2", params![clean_name("a label", name)?, id])?;
            }
            if let Some(colour) = colour {
                let hex = crate::colour_hex(colour).ok_or_else(|| Error::Invalid(format!("unknown colour: {colour}")))?;
                self.conn.execute("UPDATE labels SET colour = ?1 WHERE id = ?2", params![hex, id])?;
            }
            Ok(())
        })
    }

    pub fn delete_label(&self, id: Id) -> Result<()> {
        self.conn.execute("DELETE FROM labels WHERE id = ?1", [id])?;
        Ok(())
    }

    // ─── Items ───

    fn attach_labels(&self, items: &mut [Item], project_id: Option<Id>) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        let mut by_item: HashMap<Id, Vec<Id>> = HashMap::new();
        let mut collect = |r: &Row<'_>| -> rusqlite::Result<()> {
            by_item.entry(r.get(0)?).or_default().push(r.get(1)?);
            Ok(())
        };
        match project_id {
            Some(pid) => {
                let mut q = self.conn.prepare(
                    "SELECT il.item_id, il.label_id FROM item_labels il JOIN items i ON i.id = il.item_id WHERE i.project_id = ?1 ORDER BY il.label_id",
                )?;
                let mut rows = q.query([pid])?;
                while let Some(r) = rows.next()? {
                    collect(r)?;
                }
            }
            None => {
                let mut q = self.conn.prepare("SELECT item_id, label_id FROM item_labels WHERE item_id = ?1 ORDER BY label_id")?;
                for item in items.iter() {
                    let mut rows = q.query([item.id])?;
                    while let Some(r) = rows.next()? {
                        collect(r)?;
                    }
                }
            }
        }
        for item in items.iter_mut() {
            item.labels = by_item.remove(&item.id).unwrap_or_default();
        }
        Ok(())
    }

    /// A project's items in board order. `archived` picks the archived ones instead of the live ones.
    pub fn items(&self, project_id: Id, archived: bool) -> Result<Vec<Item>> {
        let mut q = self.conn.prepare(&format!(
            "SELECT {ITEM_COLUMNS} FROM items i JOIN projects p ON p.id = i.project_id WHERE i.project_id = ?1 AND i.archived = ?2 ORDER BY i.position, i.id"
        ))?;
        let mut items = q.query_map(params![project_id, archived as i64], item_from)?.collect::<rusqlite::Result<Vec<_>>>()?;
        self.attach_labels(&mut items, Some(project_id))?;
        Ok(items)
    }

    pub fn item(&self, id: Id) -> Result<Item> {
        let item = self
            .conn
            .query_row(&format!("SELECT {ITEM_COLUMNS} FROM items i JOIN projects p ON p.id = i.project_id WHERE i.id = ?1"), [id], item_from)
            .optional()?
            .ok_or_else(|| Error::NotFound("item".into()))?;
        let mut one = [item];
        self.attach_labels(&mut one, None)?;
        let [item] = one;
        Ok(item)
    }

    /// Finds an item by its key, such as "WEB-12" (any case).
    pub fn item_by_key(&self, key: &str) -> Result<Item> {
        let missing = || Error::NotFound(format!("item {}", key.trim()));
        let (prefix, number) = key.trim().rsplit_once('-').ok_or_else(missing)?;
        let number: i64 = number.trim().parse().map_err(|_| missing())?;
        let id: Option<Id> = self
            .conn
            .query_row(
                "SELECT i.id FROM items i JOIN projects p ON p.id = i.project_id WHERE p.key = ?1 AND i.number = ?2",
                params![prefix.trim(), number],
                |r| r.get(0),
            )
            .optional()?;
        self.item(id.ok_or_else(missing)?)
    }

    /// Items in any project whose key, title or description contains every word of `query`.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<Item>> {
        let words: Vec<String> = query.split_whitespace().map(|w| w.to_lowercase()).collect();
        if words.is_empty() {
            return Ok(Vec::new());
        }
        let mut q = self
            .conn
            .prepare(&format!("SELECT {ITEM_COLUMNS} FROM items i JOIN projects p ON p.id = i.project_id WHERE i.archived = 0 ORDER BY i.updated_at DESC"))?;
        let mut found = Vec::new();
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            let item = item_from(r)?;
            let title = item.title.to_lowercase();
            let key = item.key.to_lowercase();
            let hit = |w: &String| title.contains(w.as_str()) || key.contains(w.as_str());
            let deep = |w: &String| hit(w) || item.description.to_lowercase().contains(w.as_str());
            if words.iter().all(deep) {
                // Matches in the title or key come before matches only in the description.
                found.push((!words.iter().all(hit), item));
            }
        }
        found.sort_by_key(|(weak, _)| *weak);
        let mut items: Vec<Item> = found.into_iter().take(limit).map(|(_, i)| i).collect();
        self.attach_labels(&mut items, None)?;
        Ok(items)
    }

    fn log(&self, item: &Item, actor: &str, text: &str) -> Result<()> {
        self.log_with(item, actor, text, None)
    }

    /// Records something that happened. `was` is the description it replaced, kept so that it can be
    /// put back.
    pub(crate) fn log_with(&self, item: &Item, actor: &str, text: &str, was: Option<&str>) -> Result<()> {
        self.conn.execute(
            "INSERT INTO activity(project_id, item_id, item_key, item_title, actor, text, created_at, was) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![item.project_id, item.id, item.key, item.title, actor, text, now(), was],
        )?;
        Ok(())
    }

    fn check_due(due: &str) -> Result<String> {
        let d = due.trim();
        if !dates::valid(d) {
            return invalid(format!("a due date is written YYYY-MM-DD, such as 2026-03-31 (got \"{d}\")"));
        }
        Ok(d.to_string())
    }

    /// The column new items go to: the first "to do" one, or failing that the first of all.
    pub fn default_status(&self, project_id: Id) -> Result<Status> {
        let all = self.statuses(project_id)?;
        all.iter().find(|s| s.kind == StatusKind::Todo).or(all.first()).cloned().ok_or_else(|| Error::NotFound("column".into()))
    }

    fn own_status(&self, project_id: Id, status_id: Id) -> Result<Status> {
        let s = self.status(status_id)?;
        if s.project_id != project_id {
            return invalid("that column belongs to another project");
        }
        Ok(s)
    }

    fn check_module(&self, project_id: Id, module_id: Id) -> Result<Module> {
        self.modules(project_id)?.into_iter().find(|m| m.id == module_id).ok_or_else(|| Error::NotFound("module".into()))
    }

    fn check_labels(&self, project_id: Id, labels: &[Id]) -> Result<Vec<Label>> {
        let all = self.labels(project_id)?;
        labels.iter().map(|id| all.iter().find(|l| l.id == *id).cloned().ok_or_else(|| Error::NotFound("label".into()))).collect()
    }

    pub fn create_item(&self, new: NewItem, actor: &str) -> Result<Item> {
        self.write(|| {
            let title = clean_name("an item", &new.title)?;
            self.project(new.project_id)?;
            let status = match new.status_id {
                Some(id) => self.own_status(new.project_id, id)?,
                None => self.default_status(new.project_id)?,
            };
            if let Some(m) = new.module_id {
                self.check_module(new.project_id, m)?;
            }
            self.check_labels(new.project_id, &new.labels)?;
            let due = new.due.as_deref().map(str::trim).filter(|d| !d.is_empty()).map(Self::check_due).transpose()?;
            let t = now();
            let number: i64 =
                self.conn.query_row("UPDATE projects SET next_number = next_number + 1 WHERE id = ?1 RETURNING next_number - 1", [new.project_id], |r| r.get(0))?;
            let position: f64 = self.conn.query_row("SELECT COALESCE(MAX(position), 0) + ?2 FROM items WHERE status_id = ?1", params![status.id, GAP], |r| r.get(0))?;
            self.conn.execute(
                "INSERT INTO items(project_id, number, title, description, status_id, priority, kind, module_id, due, position, created_at, updated_at, completed_at) \
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11, ?12)",
                params![
                    new.project_id,
                    number,
                    title,
                    new.description.trim(),
                    status.id,
                    new.priority.unwrap_or(Priority::None).as_i64(),
                    new.kind.unwrap_or(Kind::Task).as_i64(),
                    new.module_id,
                    due,
                    position,
                    t,
                    status.kind.is_closed().then_some(t),
                ],
            )?;
            let id = self.conn.last_insert_rowid();
            for label in &new.labels {
                self.conn.execute("INSERT OR IGNORE INTO item_labels(item_id, label_id) VALUES(?1, ?2)", params![id, label])?;
            }
            let item = self.item(id)?;
            self.log(&item, actor, &format!("created it in {}", status.name))?;
            Ok(item)
        })
    }

    /// Creates several items in the order given: all of them, or none when one can't be made.
    pub fn create_items(&self, new: Vec<NewItem>, actor: &str) -> Result<Vec<Item>> {
        self.write(|| new.into_iter().map(|one| self.create_item(one, actor)).collect())
    }

    /// Changes the given fields and records each change in the item's history. All of it is saved,
    /// or none of it.
    pub fn update_item(&self, id: Id, patch: ItemPatch, actor: &str) -> Result<Item> {
        self.write(|| {
            let before = self.item(id)?;
            let mut notes: Vec<String> = Vec::new();
            // The description that was replaced, and which note says so.
            let mut replaced: Option<usize> = None;
            if let Some(title) = &patch.title {
                let title = clean_name("an item", title)?;
                if title != before.title {
                    self.conn.execute("UPDATE items SET title = ?1 WHERE id = ?2", params![title, id])?;
                    notes.push(format!("renamed it from \"{}\"", before.title));
                }
            }
            let description = match (&patch.description, &patch.edit) {
                (Some(whole), None) => Some(whole.clone()),
                (None, Some(edit)) => Some(edit.apply(&before.description)?),
                (None, None) => None,
                (Some(_), Some(_)) => return invalid("give the whole description or an edit to it, not both"),
            };
            if let Some(description) = &description {
                let description = description.trim();
                if description != before.description {
                    if patch.description_was.as_ref().is_some_and(|was| *was != before.description) {
                        return Err(Error::Stale);
                    }
                    self.conn.execute("UPDATE items SET description = ?1 WHERE id = ?2", params![description, id])?;
                    if !before.description.is_empty() {
                        replaced = Some(notes.len());
                    }
                    notes.push(if before.description.is_empty() {
                        "added a description".into()
                    } else if description.is_empty() {
                        "removed the description".into()
                    } else {
                        "edited the description".into()
                    });
                }
            }
            if let Some(priority) = patch.priority
                && priority != before.priority
            {
                self.conn.execute("UPDATE items SET priority = ?1 WHERE id = ?2", params![priority.as_i64(), id])?;
                notes.push(format!("set priority to {} (was {})", priority.label(), before.priority.label()));
            }
            if let Some(kind) = patch.kind
                && kind != before.kind
            {
                self.conn.execute("UPDATE items SET kind = ?1 WHERE id = ?2", params![kind.as_i64(), id])?;
                notes.push(format!("changed its type to {} (was {})", kind.label(), before.kind.label()));
            }
            if let Some(module) = patch.module_id
                && module != before.module_id
            {
                let name = module.map(|m| self.check_module(before.project_id, m)).transpose()?.map(|m| m.name);
                self.conn.execute("UPDATE items SET module_id = ?1 WHERE id = ?2", params![module, id])?;
                notes.push(match name {
                    Some(n) => format!("moved it to module {n}"),
                    None => "took it out of its module".into(),
                });
            }
            if let Some(due) = &patch.due {
                let due = due.as_deref().map(str::trim).filter(|d| !d.is_empty()).map(Self::check_due).transpose()?;
                if due != before.due {
                    self.conn.execute("UPDATE items SET due = ?1 WHERE id = ?2", params![due, id])?;
                    notes.push(match (&due, &before.due) {
                        (Some(d), Some(was)) => format!("changed the due date to {d} (was {was})"),
                        (Some(d), None) => format!("set the due date to {d}"),
                        _ => "removed the due date".into(),
                    });
                }
            }
            if patch.labels.is_some() || !patch.add_labels.is_empty() || !patch.remove_labels.is_empty() {
                // Added to and taken from the labels it has now, not the ones it had when the caller
                // last looked.
                let mut wanted = patch.labels.as_ref().unwrap_or(&before.labels).clone();
                wanted.extend(&patch.add_labels);
                wanted.retain(|l| !patch.remove_labels.contains(l));
                wanted.sort_unstable();
                wanted.dedup();
                let mut had = before.labels.clone();
                had.sort_unstable();
                if wanted != had {
                    let known = self.labels(before.project_id)?;
                    let name = |id: &Id| known.iter().find(|l| l.id == *id).map(|l| l.name.clone());
                    if wanted.iter().any(|l| name(l).is_none()) {
                        return Err(Error::NotFound("label".into()));
                    }
                    // Only what differs, so that sync sends only what the user changed.
                    for l in had.iter().filter(|l| !wanted.contains(l)) {
                        self.conn.execute("DELETE FROM item_labels WHERE item_id = ?1 AND label_id = ?2", params![id, l])?;
                    }
                    for l in wanted.iter().filter(|l| !had.contains(l)) {
                        self.conn.execute("INSERT INTO item_labels(item_id, label_id) VALUES(?1, ?2)", params![id, l])?;
                    }
                    let added: Vec<String> = wanted.iter().filter(|l| !had.contains(l)).filter_map(name).collect();
                    let removed: Vec<String> = had.iter().filter(|l| !wanted.contains(l)).filter_map(name).collect();
                    if !added.is_empty() {
                        notes.push(format!("added {} {}", if added.len() == 1 { "label" } else { "labels" }, added.join(", ")));
                    }
                    if !removed.is_empty() {
                        notes.push(format!("removed {} {}", if removed.len() == 1 { "label" } else { "labels" }, removed.join(", ")));
                    }
                }
            }
            if !notes.is_empty() {
                self.conn.execute("UPDATE items SET updated_at = ?1 WHERE id = ?2", params![now(), id])?;
            }
            if let Some(status_id) = patch.status_id
                && status_id != before.status_id
            {
                self.move_item(id, status_id, None, actor)?;
            }
            let item = self.item(id)?;
            for (n, note) in notes.iter().enumerate() {
                self.log_with(&item, actor, note, (replaced == Some(n)).then_some(before.description.as_str()))?;
            }
            Ok(item)
        })
    }

    /// Puts an item in a column, above the item `before` or at the end. Also how items are
    /// reordered within a column.
    pub fn move_item(&self, id: Id, status_id: Id, before: Option<Id>, actor: &str) -> Result<Item> {
        self.write(|| {
            let item = self.item(id)?;
            let status = self.own_status(item.project_id, status_id)?;
            let was = self.status(item.status_id)?;
            let neighbours = || -> rusqlite::Result<Vec<(Id, f64)>> {
                let mut q = self.conn.prepare("SELECT id, position FROM items WHERE status_id = ?1 AND archived = 0 AND id != ?2 ORDER BY position, id")?;
                q.query_map(params![status_id, id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
            };
            let place = |list: &[(Id, f64)]| -> f64 {
                match before.and_then(|b| list.iter().position(|(other, _)| *other == b)) {
                    Some(0) => list[0].1 - GAP,
                    Some(at) => (list[at - 1].1 + list[at].1) / 2.0,
                    None => list.last().map_or(GAP, |(_, p)| p + GAP),
                }
            };
            let mut list = neighbours()?;
            let mut position = place(&list);
            // Halving the gap between two cards runs out of room after about fifty drops in the
            // same spot. Then the column is spaced out again.
            if list.iter().any(|(_, p)| (p - position).abs() < 1e-6) {
                for (n, (other, _)) in list.iter().enumerate() {
                    self.conn.execute("UPDATE items SET position = ?1 WHERE id = ?2", params![(n as f64 + 1.0) * GAP, other])?;
                }
                list = neighbours()?;
                position = place(&list);
            }
            let t = now();
            let changed_column = status_id != item.status_id;
            if changed_column {
                let completed = if status.kind.is_closed() { item.completed_at.or(Some(t)) } else { None };
                self.conn.execute(
                    "UPDATE items SET status_id = ?1, position = ?2, updated_at = ?3, completed_at = ?4 WHERE id = ?5",
                    params![status_id, position, t, completed, id],
                )?;
            } else {
                self.conn.execute("UPDATE items SET position = ?1 WHERE id = ?2", params![position, id])?;
            }
            let item = self.item(id)?;
            if changed_column {
                self.log(&item, actor, &format!("moved it from {} to {}", was.name, status.name))?;
            }
            Ok(item)
        })
    }

    /// Archives an item (off the board, kept with its history) or brings it back.
    pub fn set_archived(&self, id: Id, archived: bool, actor: &str) -> Result<Item> {
        self.write(|| {
            let item = self.item(id)?;
            if item.archived == archived {
                return Ok(item);
            }
            self.conn.execute("UPDATE items SET archived = ?1, updated_at = ?2 WHERE id = ?3", params![archived as i64, now(), id])?;
            if !archived {
                // Back at the end of its column.
                self.move_item(id, item.status_id, None, actor)?;
            }
            let item = self.item(id)?;
            self.log(&item, actor, if archived { "archived it" } else { "restored it from the archive" })?;
            Ok(item)
        })
    }

    // ─── The inbox ───

    /// Every item in any project that is waiting on the user, the latest first: the ones in a review
    /// column, and the open ones labelled [`WAITING_LABEL`].
    pub fn inbox(&self) -> Result<Vec<InboxItem>> {
        let mut q = self.conn.prepare(&format!(
            "SELECT {ITEM_COLUMNS}, s.kind, s.name, \
                 COALESCE((SELECT MAX(a.created_at) FROM activity a WHERE a.item_id = i.id \
                     AND (a.text LIKE 'moved it from %' OR a.text LIKE 'created it in %' OR a.text LIKE 'added label%{WAITING_LABEL}%')), i.created_at) AS since \
             FROM items i JOIN projects p ON p.id = i.project_id JOIN statuses s ON s.id = i.status_id \
             WHERE i.archived = 0 AND (s.kind = {review} OR (s.kind NOT IN ({done}, {cancelled}) AND EXISTS( \
                 SELECT 1 FROM item_labels il JOIN labels l ON l.id = il.label_id WHERE il.item_id = i.id AND l.name = ?1 COLLATE NOCASE))) \
             ORDER BY since DESC, i.id DESC",
            review = StatusKind::Review.as_i64(),
            done = StatusKind::Done.as_i64(),
            cancelled = StatusKind::Cancelled.as_i64(),
        ))?;
        let rows = q
            .query_map([WAITING_LABEL], |r| {
                let ask = if StatusKind::from_i64(r.get(17)?) == StatusKind::Review { Ask::Review } else { Ask::Decision };
                Ok(InboxItem { item: item_from(r)?, ask, status: r.get(18)?, since: r.get(19)? })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// What an item is waiting on the user for, and its project's labels that say it is.
    fn asked(&self, item: &Item) -> Result<(Ask, Vec<Id>)> {
        let waiting: Vec<Id> = self.labels(item.project_id)?.iter().filter(|l| item.labels.contains(&l.id) && l.is_waiting()).map(|l| l.id).collect();
        match Ask::of(self.status(item.status_id)?.kind, !waiting.is_empty()).filter(|_| !item.archived) {
            Some(ask) => Ok((ask, waiting)),
            None => invalid(format!("{} isn't waiting on you any more", item.key)),
        }
    }

    /// The user's yes. An item in review goes to the done column; a decision stays where it is, to be
    /// worked on. Either way it stops waiting on them.
    pub fn approve(&self, id: Id, actor: &str) -> Result<Approval> {
        self.write(|| {
            let before = self.item(id)?;
            let (ask, remove_labels) = self.asked(&before)?;
            let status_id = match ask {
                Ask::Decision => None,
                Ask::Review => Some(
                    self.statuses(before.project_id)?
                        .iter()
                        .find(|s| s.kind == StatusKind::Done)
                        .ok_or_else(|| Error::Invalid("this project has no column for done items to move it to".into()))?
                        .id,
                ),
            };
            self.log(&before, actor, "approved it")?;
            let after = self.update_item(id, ItemPatch { status_id, remove_labels, ..Default::default() }, actor)?;
            Ok(Approval { before, after })
        })
    }

    /// Takes an approval back: the item returns to its place, waiting as it was.
    pub fn undo_approval(&self, approval: &Approval, actor: &str) -> Result<Item> {
        let before = &approval.before;
        self.write(|| {
            let now = self.item(before.id)?;
            if now.status_id != approval.after.status_id || now.archived {
                return invalid(format!("{} has been moved since", now.key));
            }
            self.log(&now, actor, "took the approval back")?;
            let add_labels = before.labels.iter().filter(|l| !approval.after.labels.contains(l)).copied().collect();
            self.update_item(before.id, ItemPatch { status_id: Some(before.status_id), add_labels, ..Default::default() }, actor)?;
            self.conn.execute("UPDATE items SET position = ?1 WHERE id = ?2", params![before.position, before.id])?;
            self.item(before.id)
        })
    }

    /// The user's answer when it isn't a plain yes, left as a comment. An item in review goes back to
    /// being worked on; a decision stays where it is. Either way it stops waiting on them. `asked` is
    /// what they were answering: the item may have come to wait for the other since.
    pub fn send_back(&self, id: Id, asked: Ask, words: &str, actor: &str) -> Result<Item> {
        self.write(|| {
            let item = self.item(id)?;
            let (ask, remove_labels) = self.asked(&item)?;
            if ask != asked {
                return invalid(match ask {
                    Ask::Review => format!("{} has gone to review since you began, so this wasn't sent", item.key),
                    Ask::Decision => format!("{} has left review since you began, so this wasn't sent", item.key),
                });
            }
            let status_id = match ask {
                Ask::Decision => None,
                Ask::Review => {
                    let all = self.statuses(item.project_id)?;
                    let to = |kind| all.iter().find(|s| s.kind == kind);
                    Some(
                        to(StatusKind::Started)
                            .or(to(StatusKind::Todo))
                            .or(to(StatusKind::Backlog))
                            .ok_or_else(|| Error::Invalid("this project has no column to send it back to".into()))?
                            .id,
                    )
                }
            };
            self.add_comment(id, actor, words)?;
            self.update_item(id, ItemPatch { status_id, remove_labels, ..Default::default() }, actor)
        })
    }

    /// Deletes an item for good. Its history keeps the key and title.
    pub fn delete_item(&self, id: Id, actor: &str) -> Result<()> {
        self.write(|| {
            let item = self.item(id)?;
            self.log(&item, actor, "deleted it")?;
            self.conn.execute("DELETE FROM items WHERE id = ?1", [id])?;
            Ok(())
        })
    }

    // ─── Comments and history ───

    pub fn comments(&self, item_id: Id) -> Result<Vec<Comment>> {
        let mut q = self.conn.prepare("SELECT id, item_id, author, body, created_at FROM comments WHERE item_id = ?1 ORDER BY created_at, id")?;
        let rows = q
            .query_map([item_id], |r| Ok(Comment { id: r.get(0)?, item_id: r.get(1)?, author: r.get(2)?, body: r.get(3)?, created_at: r.get(4)? }))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn add_comment(&self, item_id: Id, author: &str, body: &str) -> Result<Comment> {
        self.write(|| {
            let body = body.trim();
            if body.is_empty() {
                return invalid("a comment needs some text");
            }
            let item = self.item(item_id)?;
            let t = now();
            self.conn.execute("INSERT INTO comments(item_id, author, body, created_at) VALUES(?1, ?2, ?3, ?4)", params![item_id, author, body, t])?;
            let id = self.conn.last_insert_rowid();
            self.conn.execute("UPDATE items SET updated_at = ?1 WHERE id = ?2", params![t, item_id])?;
            self.log(&item, author, "commented")?;
            Ok(Comment { id, item_id, author: author.to_string(), body: body.to_string(), created_at: t })
        })
    }

    /// The latest things that happened in a project, newest first.
    pub fn activity(&self, project_id: Id, limit: usize) -> Result<Vec<Activity>> {
        let mut q = self.conn.prepare(&format!("SELECT {ACTIVITY_COLUMNS} FROM activity WHERE project_id = ?1 ORDER BY created_at DESC, id DESC LIMIT ?2"))?;
        let rows = q.query_map(params![project_id, limit as i64], activity_from)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// The description that an edit in an item's history replaced.
    pub fn replaced_text(&self, activity_id: Id) -> Result<String> {
        self.conn
            .query_row("SELECT was FROM activity WHERE id = ?1 AND was IS NOT NULL", [activity_id], |r| r.get(0))
            .optional()?
            .ok_or_else(|| Error::NotFound("that earlier description".into()))
    }

    /// An item's history, oldest first.
    pub fn item_activity(&self, item_id: Id) -> Result<Vec<Activity>> {
        let mut q = self.conn.prepare(&format!("SELECT {ACTIVITY_COLUMNS} FROM activity WHERE item_id = ?1 ORDER BY created_at, id"))?;
        let rows = q.query_map([item_id], activity_from)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (Store, Project) {
        let s = Store::in_memory().unwrap();
        let p = s.create_project("Web Shop", None, None).unwrap();
        (s, p)
    }

    fn add(s: &Store, p: &Project, title: &str) -> Item {
        s.create_item(NewItem { project_id: p.id, title: title.into(), ..Default::default() }, "You").unwrap()
    }

    #[test]
    fn project_gets_key_and_columns() {
        let (s, p) = store();
        assert_eq!(p.key, "WS");
        let names: Vec<String> = s.statuses(p.id).unwrap().into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["To Do", "In Progress", "In Review", "Done"]);
        let second = s.create_project("Web site", None, None).unwrap();
        assert_eq!(second.key, "WS2");
        assert_ne!(second.colour, p.colour);
        assert!(s.create_project("X", Some("ws"), None).is_err());
    }

    #[test]
    fn a_project_says_it_has_a_picture_and_icons_gives_it() {
        let (s, p) = store();
        s.create_project("Plain", None, None).unwrap();
        assert!(p.icon.is_none() && s.icons().unwrap().is_empty());
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32" fill="#f00"/></svg>"##;
        let with = s.set_project_icon(p.id, Some(svg)).unwrap();
        let icons = s.icons().unwrap();
        assert_eq!(icons.len(), 1);
        assert_eq!((icons[0].0, Some(icons[0].1.len() as i64)), (p.id, with.icon));
        assert!(s.set_project_icon(p.id, None).unwrap().icon.is_none());
        assert!(s.icons().unwrap().is_empty());
    }

    #[test]
    fn items_are_numbered_and_found_by_key() {
        let (s, p) = store();
        let a = add(&s, &p, "First");
        let b = add(&s, &p, "Second");
        assert_eq!((a.key.as_str(), b.key.as_str()), ("WS-1", "WS-2"));
        assert_eq!(s.item_by_key("ws-2").unwrap().id, b.id);
        assert!(s.item_by_key("WS-9").is_err());
        s.delete_item(a.id, "You").unwrap();
        // A deleted item's number is not handed out again.
        assert_eq!(add(&s, &p, "Third").key, "WS-3");
    }

    #[test]
    fn moving_orders_cards_and_marks_done() {
        let (s, p) = store();
        let cols = s.statuses(p.id).unwrap();
        let (a, b, c) = (add(&s, &p, "A"), add(&s, &p, "B"), add(&s, &p, "C"));
        s.move_item(c.id, cols[0].id, Some(a.id), "You").unwrap();
        let order: Vec<String> = s.items(p.id, false).unwrap().into_iter().map(|i| i.title).collect();
        assert_eq!(order, ["C", "A", "B"]);
        // Dropping in the same gap many times never produces two cards in one place.
        for _ in 0..80 {
            s.move_item(c.id, cols[0].id, Some(b.id), "You").unwrap();
            s.move_item(a.id, cols[0].id, Some(b.id), "You").unwrap();
        }
        let order: Vec<String> = s.items(p.id, false).unwrap().into_iter().map(|i| i.title).collect();
        assert_eq!(order, ["C", "A", "B"]);
        let done = s.move_item(b.id, cols[3].id, None, "Claude").unwrap();
        assert!(done.completed_at.is_some());
        assert!(s.move_item(b.id, cols[1].id, None, "You").unwrap().completed_at.is_none());
        let history: Vec<String> = s.item_activity(b.id).unwrap().into_iter().map(|a| format!("{} {}", a.actor, a.text)).collect();
        assert_eq!(history, ["You created it in To Do", "Claude moved it from To Do to Done", "You moved it from Done to In Progress"]);
    }

    #[test]
    fn update_records_each_change() {
        let (s, p) = store();
        let item = add(&s, &p, "Checkout");
        let ux = s.create_label(p.id, "UX", None).unwrap();
        let mvp = s.create_module(p.id, "MVP").unwrap();
        let patch = ItemPatch {
            title: Some("Checkout page".into()),
            priority: Some(Priority::High),
            due: Some(Some("2026-12-31".into())),
            labels: Some(vec![ux.id]),
            module_id: Some(Some(mvp.id)),
            ..Default::default()
        };
        let after = s.update_item(item.id, patch, "You").unwrap();
        assert_eq!(after.title, "Checkout page");
        assert_eq!(after.labels, vec![ux.id]);
        assert_eq!(after.module_id, Some(mvp.id));
        assert_eq!(s.item_activity(item.id).unwrap().len(), 6);
        assert!(s.update_item(item.id, ItemPatch { due: Some(Some("31/12/2026".into())), ..Default::default() }, "You").is_err());
        // Nothing changed, nothing recorded.
        s.update_item(item.id, ItemPatch { priority: Some(Priority::High), ..Default::default() }, "You").unwrap();
        assert_eq!(s.item_activity(item.id).unwrap().len(), 6);
    }

    #[test]
    fn deleting_a_column_keeps_its_items() {
        let (s, p) = store();
        let cols = s.statuses(p.id).unwrap();
        let item = add(&s, &p, "A");
        s.move_item(item.id, cols[1].id, None, "You").unwrap();
        s.delete_status(cols[1].id).unwrap();
        assert_eq!(s.item(item.id).unwrap().status_id, cols[0].id);
        assert_eq!(s.statuses(p.id).unwrap().len(), 3);
    }

    #[test]
    fn archive_search_and_delete_project() {
        let (s, p) = store();
        let a = add(&s, &p, "Password reset email");
        add(&s, &p, "Email templates");
        assert_eq!(s.search("email reset", 10).unwrap().len(), 1);
        assert_eq!(s.search("ws-2", 10).unwrap().len(), 1);
        s.set_archived(a.id, true, "You").unwrap();
        assert_eq!(s.items(p.id, false).unwrap().len(), 1);
        assert_eq!(s.items(p.id, true).unwrap().len(), 1);
        assert!(s.search("reset", 10).unwrap().is_empty());
        s.delete_project(p.id).unwrap();
        assert!(s.projects().unwrap().is_empty());
    }

    #[test]
    fn two_programs_never_lose_each_others_labels() {
        let file = std::env::temp_dir().join(format!("lane-labels-{}.db", std::process::id()));
        let gone = || ["", "-wal", "-shm"].map(|end| std::fs::remove_file(format!("{}{end}", file.display())));
        let _ = gone();
        let s = Store::open(&file).unwrap();
        let p = s.create_project("Web", None, None).unwrap();
        let item = add(&s, &p, "Busy");
        let labels: Vec<Id> = (0..16).map(|n| s.create_label(p.id, &format!("L{n}"), None).unwrap().id).collect();
        // Each agent has its own connection, and adds its labels while the others add theirs.
        std::thread::scope(|scope| {
            for mine in labels.chunks(4) {
                let file = &file;
                scope.spawn(move || {
                    let s = Store::open(file).unwrap();
                    for label in mine {
                        s.update_item(item.id, ItemPatch { add_labels: vec![*label], ..Default::default() }, "Agent").unwrap();
                    }
                });
            }
        });
        assert_eq!(s.item(item.id).unwrap().labels, labels);
        assert_eq!(s.item_activity(item.id).unwrap().len(), 17);
        drop(s);
        let _ = gone();
    }

    #[test]
    fn a_change_is_saved_whole_or_not_at_all() {
        let (s, p) = store();
        let other = s.create_project("Other", None, None).unwrap();
        let elsewhere = s.statuses(other.id).unwrap()[0].id;
        let item = add(&s, &p, "Checkout");
        // The move fails, so the new title isn't kept either.
        assert!(s.update_item(item.id, ItemPatch { title: Some("New".into()), status_id: Some(elsewhere), ..Default::default() }, "You").is_err());
        assert_eq!(s.item(item.id).unwrap(), item);
        assert_eq!(s.item_activity(item.id).unwrap().len(), 1);
        let draft = |title: &str| NewItem { project_id: p.id, title: title.into(), ..Default::default() };
        assert!(s.create_items(vec![draft("A"), draft("B"), draft(" ")], "You").is_err());
        assert_eq!(s.items(p.id, false).unwrap().len(), 1);
        let made = s.create_items(vec![draft("A"), draft("B")], "You").unwrap();
        assert_eq!((made[0].key.as_str(), made[1].key.as_str()), ("WS-2", "WS-3"));
    }

    #[test]
    fn descriptions_are_edited_in_place_and_kept() {
        let (s, p) = store();
        let item = add(&s, &p, "Checkout");
        let edit = |edit: TextEdit| s.update_item(item.id, ItemPatch { edit: Some(edit), ..Default::default() }, "Claude");
        edit(TextEdit::Append("- [ ] Cart".into())).unwrap();
        assert_eq!(edit(TextEdit::Append("- [ ] Pay".into())).unwrap().description, "- [ ] Cart\n\n- [ ] Pay");
        let ticked = edit(TextEdit::Replace { from: "[ ] Pay".into(), to: "[x] Pay".into() }).unwrap();
        assert_eq!(ticked.description, "- [ ] Cart\n\n- [x] Pay");
        assert!(edit(TextEdit::Replace { from: "- [".into(), to: "".into() }).unwrap_err().to_string().contains("2 times"));
        assert!(edit(TextEdit::Replace { from: "Refund".into(), to: "".into() }).is_err());

        // A whole new text written from an old copy is turned away.
        let whole = |was: &str| ItemPatch { description: Some("Rewritten".into()), description_was: Some(was.into()), ..Default::default() };
        assert!(matches!(s.update_item(item.id, whole("- [ ] Cart"), "Codex"), Err(Error::Stale)));
        s.update_item(item.id, whole(&ticked.description), "Codex").unwrap();
        let history = s.item_activity(item.id).unwrap();
        let last = history.last().unwrap();
        assert_eq!((last.text.as_str(), last.keeps_text), ("edited the description", true));
        assert_eq!(s.replaced_text(last.id).unwrap(), ticked.description);
        assert!(!history[1].keeps_text && s.replaced_text(history[1].id).is_err());
    }

    #[test]
    fn the_inbox_holds_what_waits_on_the_user_in_every_project() {
        let (s, p) = store();
        let q = s.create_project("Other", None, None).unwrap();
        let cols = s.statuses(p.id).unwrap();
        let waiting = s.create_label(q.id, "waiting on ME", None).unwrap();
        let (a, b, c) = (add(&s, &p, "Review me"), add(&s, &q, "Decide me"), add(&s, &p, "Not yours"));
        let label = |id: Id| s.update_item(id, ItemPatch { add_labels: vec![waiting.id], ..Default::default() }, "Claude").unwrap();
        s.move_item(a.id, cols[2].id, None, "Claude").unwrap();
        label(b.id);
        let asks = || s.inbox().unwrap().into_iter().map(|i| (i.item.key, i.ask)).collect::<Vec<_>>();
        assert_eq!(asks(), [("OTH-1".to_string(), Ask::Decision), ("WS-1".to_string(), Ask::Review)]);
        assert!(s.approve(c.id, "You").is_err());

        // A yes to finished work files it as done. It can be taken back.
        let yes = s.approve(a.id, "You").unwrap();
        assert_eq!(yes.after.status_id, cols[3].id);
        assert_eq!(asks().len(), 1);
        let back = s.undo_approval(&yes, "You").unwrap();
        assert_eq!((back.status_id, back.position, back.completed_at), (cols[2].id, a.position.max(back.position), None));
        assert_eq!(asks().len(), 2);
        s.approve(a.id, "You").unwrap();
        s.move_item(a.id, cols[0].id, None, "Claude").unwrap();
        assert!(s.undo_approval(&yes, "You").is_err());

        // A yes to a question leaves the item to be worked on.
        let yes = s.approve(b.id, "You").unwrap();
        assert_eq!((yes.after.status_id, yes.after.labels.len()), (b.status_id, 0));
        assert!(asks().is_empty());
        assert_eq!(s.undo_approval(&yes, "You").unwrap().labels, [waiting.id]);

        // Anything else needs words.
        assert!(s.send_back(b.id, Ask::Decision, "  ", "You").is_err());
        assert_eq!(asks().len(), 1);
        assert_eq!(s.send_back(b.id, Ask::Decision, "Use the blue one", "You").unwrap().status_id, b.status_id);
        s.move_item(a.id, cols[2].id, None, "Claude").unwrap();
        // It was answered as a question, but has gone to review.
        assert!(s.send_back(a.id, Ask::Decision, "Yes, do", "You").is_err());
        assert_eq!((s.item(a.id).unwrap().status_id, s.item(a.id).unwrap().comments), (cols[2].id, 0));
        let sent = s.send_back(a.id, Ask::Review, "The button is cut off", "You").unwrap();
        assert_eq!((sent.status_id, sent.comments), (cols[1].id, 1));
        assert!(asks().is_empty());
    }
}
