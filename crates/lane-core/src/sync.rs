//! Keeping the same board on two computers.
//!
//! Each computer has the whole board and can change it while the other is off. When they next
//! reach each other (see [`crate::link`]) each sends what changed, and both end up the same.
//!
//! What changed is noted by triggers inside the file, so changes made by an older Lane that still
//! has the file open are noted too. They exist only while sync is on: a board that isn't synced
//! is the same file it always was.
//!
//! - Every row has a name that is the same on both computers (`uid`). Local ids never leave.
//! - Every field has the moment it was last changed (`stamp`), and the later change wins. The
//!   moments come from a clock that never falls behind one it has heard of, so a computer whose
//!   time is wrong can't undo what it has already seen.
//! - A deleted row leaves a note of what its deleter had seen of the other computer. A change it
//!   hadn't seen brings the row back.
//! - When two changes are each fine but don't go together (two columns with the same name), the
//!   repair is an ordinary change, made by the same rule on both sides.

use std::collections::{BTreeMap, HashMap};

use rusqlite::types::{Value as Sql, ValueRef};
use rusqlite::{OptionalExtension, params, params_from_iter};
use serde_json::{Map, Value, json};

use crate::model::{Id, StatusKind};
use crate::store::{Error, Result, Store, invalid};

/// The version of what computers send each other and of the tables below.
pub(crate) const FORMAT: i64 = 1;

type Stamp = (i64, String);
type Seen = BTreeMap<String, i64>;

struct Table {
    name: &'static str,
    /// Set when the row is made.
    fixed: &'static [&'static str],
    /// Can change afterwards, each on its own.
    fields: &'static [&'static str],
}

/// In the order rows are sent and made: what others point at comes first.
const TABLES: [Table; 7] = [
    Table { name: "projects", fixed: &["created_at"], fields: &["name", "key", "description", "colour", "icon"] },
    Table { name: "statuses", fixed: &["project_id"], fields: &["name", "kind", "position"] },
    Table { name: "modules", fixed: &["project_id"], fields: &["name"] },
    Table { name: "labels", fixed: &["project_id"], fields: &["name", "colour"] },
    Table {
        name: "items",
        fixed: &["project_id", "created_at"],
        fields: &["number", "title", "description", "status_id", "priority", "kind", "module_id", "due", "position", "updated_at", "completed_at", "archived"],
    },
    Table { name: "comments", fixed: &["item_id", "author", "body", "created_at"], fields: &[] },
    Table { name: "activity", fixed: &["project_id", "item_id", "item_key", "item_title", "actor", "text", "created_at", "was"], fields: &[] },
];

/// Changes to these follow from others, so they are no reason to keep an item somebody deleted.
const MINOR: [&str; 3] = ["position", "updated_at", "completed_at"];
/// Stands for "a comment was added", which is a reason to keep an item.
const COMMENTS: &str = "comments";
const LABEL: &str = "label:";

fn table(name: &str) -> Result<&'static Table> {
    TABLES.iter().find(|t| t.name == name).ok_or_else(|| Error::Invalid(format!("the other computer sent something unknown: {name}")))
}

/// The table a column points at.
fn target(column: &str) -> Option<&'static str> {
    Some(match column {
        "project_id" => "projects",
        "status_id" => "statuses",
        "module_id" => "modules",
        "item_id" => "items",
        _ => return None,
    })
}

/// Moves the clock on: to now, or just past the latest moment known.
const TICK: &str = "UPDATE sync_state SET seq = seq + 1, clock = MAX(clock + 1, CAST(unixepoch('subsec') * 1000 AS INTEGER) * 65536)";

/// Notes that one field of one row was changed here, now. `row` and `field` are SQL.
///
/// Written without `OR REPLACE`: a trigger takes that from the statement that set it off.
fn note(table: &str, row: &str, field: &str) -> String {
    format!(
        "{TICK} WHERE applying = 0;
         UPDATE sync_rows SET seq = (SELECT seq FROM sync_state) WHERE tbl = '{table}' AND local = {row};
         DELETE FROM sync_fields WHERE field = {field} AND uid = (SELECT uid FROM sync_rows WHERE tbl = '{table}' AND local = {row});
         INSERT INTO sync_fields(uid, field, stamp, node) SELECT r.uid, {field}, s.clock, s.node FROM sync_rows r, sync_state s
             WHERE r.tbl = '{table}' AND r.local = {row} AND {field} IS NOT NULL;"
    )
}

fn objects() -> String {
    let mut sql = String::from(
        "CREATE TABLE sync_state(
             id INTEGER PRIMARY KEY CHECK(id = 1),
             format INTEGER NOT NULL,
             node TEXT NOT NULL,
             slot INTEGER NOT NULL,
             clock INTEGER NOT NULL,
             seq INTEGER NOT NULL DEFAULT 0,
             applying INTEGER NOT NULL DEFAULT 0,
             seen TEXT NOT NULL DEFAULT '{}',
             peer TEXT,
             peer_name TEXT,
             have_seq INTEGER,
             have_mark TEXT,
             joining INTEGER NOT NULL DEFAULT 0,
             restored INTEGER NOT NULL DEFAULT 0
         );
         CREATE TABLE sync_rows(uid TEXT PRIMARY KEY, tbl TEXT NOT NULL, local INTEGER NOT NULL, ref TEXT,
             stamp INTEGER NOT NULL, node TEXT NOT NULL, seq INTEGER NOT NULL) WITHOUT ROWID;
         CREATE UNIQUE INDEX sync_rows_local ON sync_rows(tbl, local);
         CREATE INDEX sync_rows_seq ON sync_rows(seq);
         CREATE INDEX sync_rows_ref ON sync_rows(ref) WHERE ref IS NOT NULL;
         CREATE TABLE sync_fields(uid TEXT NOT NULL, field TEXT NOT NULL, stamp INTEGER NOT NULL, node TEXT NOT NULL, PRIMARY KEY(uid, field)) WITHOUT ROWID;
         CREATE TABLE sync_dead(uid TEXT PRIMARY KEY, tbl TEXT NOT NULL, stamp INTEGER NOT NULL, node TEXT NOT NULL,
             seen TEXT NOT NULL, seq INTEGER NOT NULL) WITHOUT ROWID;
         CREATE TABLE sync_marks(seq INTEGER NOT NULL, mark TEXT NOT NULL UNIQUE);",
    );
    const HERE: &str = "WHEN (SELECT applying FROM sync_state) = 0";
    for t in &TABLES {
        let name = t.name;
        // History remembers which item it was about, even when the item is gone: it may come back.
        let about = if name == "activity" { "(SELECT uid FROM sync_rows WHERE tbl = 'items' AND local = new.item_id)" } else { "NULL" };
        let more = if name == "comments" { note("items", "new.item_id", &format!("'{COMMENTS}'")) } else { String::new() };
        sql += &format!(
            "CREATE TRIGGER sync_{name}_new AFTER INSERT ON {name} {HERE} BEGIN
                 {TICK};
                 INSERT INTO sync_rows(uid, tbl, local, ref, stamp, node, seq)
                     SELECT lower(hex(randomblob(16))), '{name}', new.id, {about}, clock, node, seq FROM sync_state;
                 {more}
             END;"
        );
        for f in t.fields {
            sql += &format!(
                "CREATE TRIGGER sync_{name}_{f} AFTER UPDATE OF {f} ON {name}
                 WHEN old.{f} IS NOT new.{f} AND (SELECT applying FROM sync_state) = 0 BEGIN {} END;",
                note(name, "new.id", &format!("'{f}'"))
            );
        }
        // Comments and history only ever go with what they belong to, so they leave no note.
        let grave = if t.fields.is_empty() {
            String::new()
        } else {
            format!(
                "{TICK} WHERE applying = 0;
                 DELETE FROM sync_dead WHERE uid = (SELECT uid FROM sync_rows WHERE tbl = '{name}' AND local = old.id);
                 INSERT INTO sync_dead(uid, tbl, stamp, node, seen, seq) SELECT r.uid, r.tbl, s.clock, s.node, s.seen, s.seq
                     FROM sync_rows r, sync_state s WHERE s.applying = 0 AND r.tbl = '{name}' AND r.local = old.id;"
            )
        };
        sql += &format!(
            "CREATE TRIGGER sync_{name}_gone AFTER DELETE ON {name} BEGIN
                 {grave}
                 DELETE FROM sync_fields WHERE uid = (SELECT uid FROM sync_rows WHERE tbl = '{name}' AND local = old.id);
                 DELETE FROM sync_rows WHERE tbl = '{name}' AND local = old.id;
             END;"
        );
    }
    for (event, row) in [("INSERT", "new"), ("DELETE", "old")] {
        let field = format!("(SELECT '{LABEL}' || uid FROM sync_rows WHERE tbl = 'labels' AND local = {row}.label_id)");
        sql += &format!(
            "CREATE TRIGGER sync_item_labels_{event} AFTER {event} ON item_labels {HERE} BEGIN {} END;",
            note("items", &format!("{row}.item_id"), &field)
        );
    }
    // One computer gives out even numbers and the other odd ones, so they never make the same key.
    for event in ["INSERT", "UPDATE OF next_number"] {
        sql += &format!(
            "CREATE TRIGGER sync_numbers_{} AFTER {event} ON projects WHEN new.next_number % 2 != (SELECT slot FROM sync_state) BEGIN
                 UPDATE projects SET next_number = new.next_number + 1 WHERE id = new.id;
             END;",
            &event[..6]
        );
    }
    sql
}

/// A value as it is sent. Numbers with a fraction go as text and pictures as hex, so that both
/// arrive exactly as they were.
fn to_json(v: ValueRef<'_>) -> Value {
    match v {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(n) => json!(n),
        ValueRef::Real(x) => json!({ "r": format!("{x:?}") }),
        ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
        ValueRef::Blob(b) => json!({ "b": b.iter().map(|x| format!("{x:02x}")).collect::<String>() }),
    }
}

fn garbled() -> Error {
    Error::Invalid("the other computer sent something that can't be read".into())
}

fn from_json(v: &Value) -> Result<Sql> {
    Ok(match v {
        Value::Null => Sql::Null,
        Value::Number(n) => Sql::Integer(n.as_i64().ok_or_else(garbled)?),
        Value::String(s) => Sql::Text(s.clone()),
        Value::Object(o) => {
            if let Some(x) = o.get("r").and_then(Value::as_str) {
                Sql::Real(x.parse::<f64>().ok().filter(|x| x.is_finite()).ok_or_else(garbled)?)
            } else {
                let hex = o.get("b").and_then(Value::as_str).filter(|h| h.len() % 2 == 0 && h.is_ascii()).ok_or_else(garbled)?;
                Sql::Blob(
                    (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16)).collect::<std::result::Result<_, _>>().map_err(|_| garbled())?,
                )
            }
        }
        _ => return Err(garbled()),
    })
}

fn stamp_from(v: &Value) -> Result<Stamp> {
    Ok((v[0].as_i64().ok_or_else(garbled)?, v[1].as_str().ok_or_else(garbled)?.to_string()))
}

fn seen_from(text: &str) -> Seen {
    serde_json::from_str(text).unwrap_or_default()
}

fn text<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key].as_str().ok_or_else(garbled)
}

/// How far this computer has got with the other's changes: the number of the last one it has, and
/// the random word that came with it. A board that was put back from a copy doesn't know the word.
pub(crate) type Have = Option<(i64, String)>;

/// Whether the last changes the other computer says it has were sent from here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sent {
    Yes,
    /// They were, but it has said since that it had later ones: its board was put back from a copy.
    Before,
    /// This board doesn't know them: it was put back from a copy itself.
    Never,
}

/// What sync knows about itself on this computer.
#[derive(Clone, Debug, PartialEq)]
pub struct SyncState {
    pub(crate) node: String,
    pub(crate) slot: i64,
    pub(crate) seq: i64,
    pub(crate) peer: Option<String>,
    /// The other computer's name.
    pub with: Option<String>,
    pub(crate) have: Have,
    pub(crate) joining: bool,
    /// The board was put back from a copy, and which board both should have hasn't been settled.
    pub restored: Restored,
}

impl SyncState {
    /// Changes when sync starts afresh, and with it what the board holds.
    pub fn id(&self) -> &str {
        &self.node
    }
}

/// What to do about a board that was put back from a copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restored {
    No,
    /// It was, and the user hasn't said which board to go on with.
    Ask,
    /// Both computers get this one.
    Keep,
    /// This computer gets the other's.
    Discard,
}

impl Restored {
    pub(crate) fn from_i64(n: i64) -> Self {
        [Restored::No, Restored::Ask, Restored::Keep, Restored::Discard].get(n as usize).copied().unwrap_or(Restored::Ask)
    }
}

/// What each computer had seen of the other when the changes being taken in were sent.
struct Both {
    me: String,
    seen_of_me: i64,
    seen: Seen,
}

/// Repairs to make once everything that was sent is in.
#[derive(Default)]
struct Later {
    /// Fields this computer had to give a value of its own.
    touched: Vec<(&'static str, Id, &'static str)>,
    /// Rows that got a name, which another may have.
    named: Vec<(&'static str, Id)>,
    /// What lost to a change made on the other computer without having seen it: what the history
    /// says, and the whole text of a description.
    replaced: Vec<(Id, String, Option<String>)>,
}

impl Store {
    fn sync_on(&self) -> Result<bool> {
        Ok(self.conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = 'sync_state')", [], |r| r.get(0))?)
    }

    /// `None` while sync is off.
    pub fn sync_state(&self) -> Result<Option<SyncState>> {
        if !self.sync_on()? {
            return Ok(None);
        }
        let (format, state) =
            self.conn.query_row("SELECT format, node, slot, seq, peer, peer_name, have_seq, have_mark, joining, restored FROM sync_state", [], |r| {
                let have = r.get::<_, Option<i64>>(6)?.zip(r.get::<_, Option<String>>(7)?);
                Ok((
                    r.get::<_, i64>(0)?,
                    SyncState {
                        node: r.get(1)?,
                        slot: r.get(2)?,
                        seq: r.get(3)?,
                        peer: r.get(4)?,
                        with: r.get(5)?,
                        have,
                        joining: r.get(8)?,
                        restored: Restored::from_i64(r.get(9)?),
                    },
                ))
            })?;
        if format != FORMAT {
            return invalid("this board is synced by a newer version of Lane. Update Lane on this computer");
        }
        Ok(Some(state))
    }

    /// Stops noting changes and forgets the other computer. The board stays.
    pub fn sync_off(&self) -> Result<()> {
        self.write(|| self.drop_sync())
    }

    fn drop_sync(&self) -> Result<()> {
        let names: Vec<(String, String)> = {
            let mut q =
                self.conn.prepare("SELECT type, name FROM sqlite_schema WHERE name GLOB 'sync_*' AND type IN ('trigger', 'table') ORDER BY type DESC")?;
            q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?
        };
        for (kind, name) in names {
            self.conn.execute_batch(&format!("DROP {kind} \"{name}\";"))?;
        }
        Ok(())
    }

    /// Starts noting changes, from the board as it is now. `slot` is 0 on the computer that is
    /// connected to and 1 on the one that connects. With `wipe` the board is emptied first, to be
    /// filled with the other computer's.
    pub(crate) fn sync_start(&self, slot: i64, wipe: bool, node: Option<&str>) -> Result<()> {
        self.write(|| {
            self.drop_sync()?;
            if wipe {
                self.conn.execute_batch("DELETE FROM items; DELETE FROM projects;")?;
            }
            self.conn.execute_batch(&objects())?;
            self.conn.execute(
                "INSERT INTO sync_state(id, format, node, slot, clock) VALUES(1, ?1, COALESCE(?3, lower(hex(randomblob(8)))), ?2, CAST(unixepoch('subsec') * 1000 AS INTEGER) * 65536)",
                params![FORMAT, slot, node],
            )?;
            for t in &TABLES {
                let (name, about) = (t.name, if t.name == "activity" { "(SELECT uid FROM sync_rows WHERE tbl = 'items' AND local = item_id)" } else { "NULL" });
                self.conn.execute(
                    &format!(
                        "INSERT INTO sync_rows(uid, tbl, local, ref, stamp, node, seq)
                         SELECT lower(hex(randomblob(16))), '{name}', x.id, {about}, s.clock, s.node, 1 FROM {name} x, sync_state s"
                    ),
                    [],
                )?;
            }
            self.conn.execute_batch("UPDATE sync_state SET seq = 1; UPDATE projects SET next_number = next_number;")?;
            Ok(())
        })
    }

    /// A random name for a computer.
    pub(crate) fn new_name(&self) -> Result<String> {
        Ok(self.conn.query_row("SELECT lower(hex(randomblob(8)))", [], |r| r.get(0))?)
    }

    pub(crate) fn sync_set_peer(&self, node: &str, name: &str) -> Result<()> {
        self.conn.execute("UPDATE sync_state SET peer = ?1, peer_name = ?2", params![node, name])?;
        Ok(())
    }

    pub(crate) fn sync_set_joining(&self, joining: bool) -> Result<()> {
        self.conn.execute("UPDATE sync_state SET joining = ?1", [joining])?;
        Ok(())
    }

    /// From here on, what this connection saves is on the disk before it goes on. The other computer
    /// is told what this one has and sent, and a power cut must not take that back: it would look
    /// like a board put back from a copy.
    pub(crate) fn sync_surely(&self) -> Result<()> {
        self.conn.pragma_update(None, "synchronous", "FULL")?;
        Ok(())
    }

    /// Says which board both computers should go on with, after this one was put back from a copy.
    pub fn sync_settle(&self, answer: Restored) -> Result<()> {
        self.conn.execute("UPDATE sync_state SET restored = ?1", [answer as i64])?;
        Ok(())
    }

    /// Looks for the last changes the other computer says it has among those sent from here.
    pub(crate) fn sync_look(&self, have: &Have) -> Result<Sent> {
        let Some((seq, mark)) = have else { return Ok(Sent::Yes) };
        let known: bool = self.conn.query_row("SELECT EXISTS(SELECT 1 FROM sync_marks WHERE mark = ?1 AND seq = ?2)", params![mark, seq], |r| r.get(0))?;
        if known {
            // Checked first, so nothing is written, and nobody reloads, while nothing changes.
            let old: bool = self.conn.query_row("SELECT EXISTS(SELECT 1 FROM sync_marks WHERE seq < ?1)", [seq], |r| r.get(0))?;
            if old {
                self.conn.execute("DELETE FROM sync_marks WHERE seq < ?1", [seq])?;
            }
            return Ok(Sent::Yes);
        }
        // Ones it is known to have are forgotten when it has later ones.
        let first: Option<i64> = self.conn.query_row("SELECT MIN(seq) FROM sync_marks", [], |r| r.get(0))?;
        Ok(if first.is_some_and(|first| *seq < first) { Sent::Before } else { Sent::Never })
    }

    fn uid(&self, table: &str, local: Id) -> Result<Option<String>> {
        Ok(self.conn.prepare_cached("SELECT uid FROM sync_rows WHERE tbl = ?1 AND local = ?2")?.query_row(params![table, local], |r| r.get(0)).optional()?)
    }

    fn local(&self, table: &str, uid: &str) -> Result<Option<Id>> {
        Ok(self.conn.prepare_cached("SELECT local FROM sync_rows WHERE uid = ?1 AND tbl = ?2")?.query_row(params![uid, table], |r| r.get(0)).optional()?)
    }

    fn stamps(&self, uid: &str) -> Result<HashMap<String, Stamp>> {
        let mut q = self.conn.prepare_cached("SELECT field, stamp, node FROM sync_fields WHERE uid = ?1")?;
        Ok(q.query_map([uid], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?.collect::<rusqlite::Result<_>>()?)
    }

    fn set_stamp(&self, uid: &str, field: &str, stamp: &Stamp) -> Result<()> {
        self.conn
            .prepare_cached("INSERT INTO sync_fields(uid, field, stamp, node) VALUES(?1, ?2, ?3, ?4) ON CONFLICT DO UPDATE SET stamp = excluded.stamp, node = excluded.node")?
            .execute(params![uid, field, stamp.0, stamp.1])?;
        Ok(())
    }

    fn touch(&self, table: &str, id: Id, field: &str) -> Result<()> {
        self.conn.execute_batch(&note(table, &id.to_string(), &format!("'{field}'")))?;
        Ok(())
    }

    fn applying(&self, on: bool) -> Result<()> {
        self.conn.execute("UPDATE sync_state SET applying = ?1", [on])?;
        Ok(())
    }

    // ─── Sending ───

    /// Everything that changed here after what the other computer has. `None` when that is nothing.
    pub(crate) fn sync_changes(&self, theirs: &Have) -> Result<Option<Value>> {
        // Everything, when it has nothing. Rows that came from the other computer have number 0.
        let since = theirs.as_ref().map_or(-1, |h| h.0);
        if self.conn.query_row("SELECT seq FROM sync_state", [], |r| r.get::<_, i64>(0))? <= since {
            return Ok(None);
        }
        self.write(|| {
            let (upto, clock, node, seen, mark): (i64, i64, String, String, String) =
                self.conn.query_row("SELECT seq, clock, node, seen, lower(hex(randomblob(8))) FROM sync_state", [], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })?;
            let mut seen = seen_from(&seen);
            seen.insert(node, clock);
            let mut rows = Vec::new();
            for t in &TABLES {
                self.rows_since(t, since, &mut rows)?;
            }
            let mut q = self.conn.prepare("SELECT uid, tbl, stamp, node, seen, uid IN (SELECT uid FROM sync_rows) FROM sync_dead WHERE seq > ?1 ORDER BY seq")?;
            let dead: Vec<Value> = q
                .query_map([since], |r| {
                    let seen: String = r.get(4)?;
                    Ok(json!({ "u": r.get::<_, String>(0)?, "t": r.get::<_, String>(1)?, "s": [r.get::<_, i64>(2)?, r.get::<_, String>(3)?], "seen": seen_from(&seen), "back": r.get::<_, bool>(5)? }))
                })?
                .collect::<rusqlite::Result<_>>()?;
            self.conn.execute("INSERT INTO sync_marks(seq, mark) VALUES(?1, ?2)", params![upto, mark])?;
            Ok(Some(json!({ "upto": upto, "mark": mark, "clock": clock, "seen": seen, "rows": rows, "dead": dead })))
        })
    }

    fn rows_since(&self, t: &Table, since: i64, out: &mut Vec<Value>) -> Result<()> {
        let columns: Vec<&str> = t.fixed.iter().chain(t.fields).copied().collect();
        let picked: Vec<String> = columns
            .iter()
            .map(|c| match target(c) {
                Some(_) if t.name == "activity" && *c == "item_id" => "r.ref".to_string(),
                Some(to) => format!("(SELECT uid FROM sync_rows WHERE tbl = '{to}' AND local = x.{c})"),
                None => format!("x.{c}"),
            })
            .collect();
        let mut q = self.conn.prepare(&format!(
            "SELECT r.uid, r.stamp, r.node, r.local, {} FROM sync_rows r JOIN {} x ON x.id = r.local WHERE r.tbl = '{}' AND r.seq > ?1 ORDER BY r.local",
            picked.join(", "),
            t.name,
            t.name
        ))?;
        let mut labelled = self
            .conn
            .prepare("SELECT 1 FROM item_labels il JOIN sync_rows r ON r.tbl = 'labels' AND r.local = il.label_id WHERE il.item_id = ?1 AND r.uid = ?2")?;
        let mut rows = q.query([since])?;
        while let Some(r) = rows.next()? {
            let uid: String = r.get(0)?;
            let id: Id = r.get(3)?;
            let mut values = Map::new();
            for (n, c) in columns.iter().enumerate() {
                values.insert(c.to_string(), to_json(r.get_ref(n + 4)?));
            }
            // Labels from before sync was turned on have no moment of their own: the item's does.
            if t.name == "items" {
                let mut q = self
                    .conn
                    .prepare_cached("SELECT r.uid FROM item_labels il JOIN sync_rows r ON r.tbl = 'labels' AND r.local = il.label_id WHERE il.item_id = ?1")?;
                for label in q.query_map([id], |r| r.get::<_, String>(0))? {
                    values.insert(format!("{LABEL}{}", label?), json!(1));
                }
            }
            let mut stamps = Map::new();
            for (field, stamp) in self.stamps(&uid)? {
                if let Some(label) = field.strip_prefix(LABEL)
                    && !labelled.exists(params![id, label])?
                {
                    values.insert(field.clone(), json!(0));
                }
                stamps.insert(field, json!([stamp.0, stamp.1]));
            }
            out.push(json!({ "t": t.name, "u": uid, "s": [r.get::<_, i64>(1)?, r.get::<_, String>(2)?], "v": values, "f": stamps }));
        }
        Ok(())
    }

    // ─── Receiving ───

    /// Whether a batch deletes a project that is here, so the board is worth copying first.
    pub(crate) fn sync_deletes_project(&self, batch: &Value) -> Result<bool> {
        for d in batch["dead"].as_array().into_iter().flatten() {
            if d["t"] == "projects" && self.local("projects", text(d, "u")?)?.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Takes in what the other computer sent: all of it, or none of it. The same batch can come
    /// twice.
    pub(crate) fn sync_apply(&self, batch: &Value) -> Result<()> {
        self.write(|| {
            let (me, before): (String, String) = self.conn.query_row("SELECT node, seen FROM sync_state", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let theirs: Seen = serde_json::from_value(batch["seen"].clone()).map_err(|_| garbled())?;
            let clock = batch["clock"].as_i64().ok_or_else(garbled)?;
            let mut seen = seen_from(&before);
            for (node, upto) in theirs.iter().filter(|(n, _)| **n != me) {
                let known = seen.entry(node.clone()).or_default();
                *known = (*known).max(*upto);
            }
            self.conn.execute(
                "UPDATE sync_state SET applying = 1, clock = MAX(clock, ?1), seen = ?2, have_seq = ?3, have_mark = ?4",
                params![clock, json!(seen).to_string(), batch["upto"].as_i64().ok_or_else(garbled)?, text(batch, "mark")?],
            )?;
            let dead = batch["dead"].as_array().ok_or_else(garbled)?;
            for d in dead.iter().filter(|d| d["t"] == "projects") {
                if let Some(id) = self.local("projects", text(d, "u")?)? {
                    self.conn.execute("DELETE FROM items WHERE project_id = ?1", [id])?;
                    self.conn.execute("DELETE FROM projects WHERE id = ?1", [id])?;
                }
                self.bury(d)?;
            }
            let mut later = Later::default();
            let both = Both { seen_of_me: theirs.get(&me).copied().unwrap_or(0), me, seen: seen_from(&before) };
            for row in batch["rows"].as_array().ok_or_else(garbled)? {
                self.take_row(row, &both, &mut later)?;
            }

            self.applying(false)?;
            for (table, id, field) in &later.touched {
                self.touch(table, *id, field)?;
            }
            for (id, says, was) in &later.replaced {
                self.log_with(&self.item(*id)?, "Sync", says, was.as_deref())?;
            }
            for (table, id) in &later.named {
                self.join_twins(table, *id)?;
            }

            // Columns go last and as a change of this computer's, because their cards have to move.
            let mut columns = Vec::new();
            self.applying(true)?;
            for d in dead.iter().filter(|d| d["t"] != "projects") {
                let (name, uid) = (table(text(d, "t")?)?.name, text(d, "u")?);
                let Some(id) = self.local(name, uid)? else {
                    if d["back"] != true {
                        self.bury(d)?;
                    }
                    continue;
                };
                // It is back already over there, or will be: this computer has what it needs.
                if d["back"] == true || self.changed_unseen(uid, d)? {
                    self.send_again(name, uid, id)?;
                } else if name == "statuses" {
                    columns.push(id);
                } else {
                    self.conn.execute(&format!("DELETE FROM {name} WHERE id = ?1"), [id])?;
                    self.bury(d)?;
                }
            }
            self.applying(false)?;
            for id in columns {
                let project = self.status(id)?.project_id;
                if self.statuses(project)?.len() <= 1 {
                    let name = if self.status(id)?.name.eq_ignore_ascii_case("To Do") { "To Do 2" } else { "To Do" };
                    self.create_status(project, name, StatusKind::Todo)?;
                }
                self.delete_status(id)?;
            }
            self.mend_done()
        })
    }

    /// Items are done exactly when their column says so.
    fn mend_done(&self) -> Result<()> {
        let closed = format!("(SELECT kind FROM statuses s WHERE s.id = status_id) IN ({}, {})", StatusKind::Done.as_i64(), StatusKind::Cancelled.as_i64());
        self.conn.execute(&format!("UPDATE items SET completed_at = updated_at WHERE completed_at IS NULL AND {closed}"), [])?;
        self.conn.execute(&format!("UPDATE items SET completed_at = NULL WHERE completed_at IS NOT NULL AND NOT {closed}"), [])?;
        Ok(())
    }

    fn bury(&self, d: &Value) -> Result<()> {
        let stamp = stamp_from(&d["s"])?;
        self.conn.execute(
            "INSERT INTO sync_dead(uid, tbl, stamp, node, seen, seq) VALUES(?1, ?2, ?3, ?4, ?5, 0)
                 ON CONFLICT DO UPDATE SET stamp = excluded.stamp, node = excluded.node, seen = excluded.seen WHERE excluded.stamp > stamp",
            params![text(d, "u")?, text(d, "t")?, stamp.0, stamp.1, d["seen"].to_string()],
        )?;
        Ok(())
    }

    /// Whether a row here was changed in a way that whoever deleted it on the other computer hadn't
    /// seen.
    fn changed_unseen(&self, uid: &str, dead: &Value) -> Result<bool> {
        let seen: Seen = serde_json::from_value(dead["seen"].clone()).map_err(|_| garbled())?;
        let deleter = stamp_from(&dead["s"])?.1;
        Ok(unseen(self.stamps(uid)?.iter().map(|(f, s)| (f.as_str(), s)), &seen, &deleter))
    }

    /// Sends a row the other computer deleted back to it, with everything that belongs to it.
    fn send_again(&self, table: &str, uid: &str, id: Id) -> Result<()> {
        self.conn.execute(TICK, [])?;
        self.conn.execute(
            "UPDATE sync_rows SET seq = (SELECT seq FROM sync_state) WHERE uid = ?1 OR ref = ?1
                 OR (?2 = 'items' AND tbl = 'comments' AND local IN (SELECT id FROM comments WHERE item_id = ?3))",
            params![uid, table, id],
        )?;
        Ok(())
    }

    /// The local form of a value: what another row is called here, for a column that points at one.
    fn value(&self, column: &str, v: &Value) -> Result<Sql> {
        match (target(column), v.as_str()) {
            (Some(to), Some(uid)) => Ok(self.local(to, uid)?.map_or(Sql::Null, Sql::Integer)),
            (Some(_), None) => Ok(Sql::Null),
            (None, _) => from_json(v),
        }
    }

    fn take_row(&self, row: &Value, both: &Both, later: &mut Later) -> Result<()> {
        let t = table(text(row, "t")?)?;
        let uid = text(row, "u")?;
        let base = stamp_from(&row["s"])?;
        let values = row["v"].as_object().ok_or_else(garbled)?;
        let mut stamps: HashMap<&str, Stamp> = HashMap::new();
        for (field, stamp) in row["f"].as_object().ok_or_else(garbled)? {
            stamps.insert(field, stamp_from(stamp)?);
        }
        let value = |column: &str| values.get(column).ok_or_else(garbled);

        let Some(id) = self.local(t.name, uid)? else {
            return self.take_new_row(t, uid, &base, values, &stamps, later);
        };
        // Comments and history never change.
        if t.fields.is_empty() {
            return Ok(());
        }
        let here = self.stamps(uid)?;
        let here_base: Stamp =
            self.conn.prepare_cached("SELECT stamp, node FROM sync_rows WHERE uid = ?1")?.query_row([uid], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let newer = |field: &str| {
            let theirs = stamps.get(field).unwrap_or(&base);
            (theirs > here.get(field).unwrap_or(&here_base)).then_some(theirs)
        };
        for field in ["title", "status_id", "description"] {
            let ("items", Some((at, node)), Some((their_at, their_node))) = (t.name, here.get(field), stamps.get(field)) else { continue };
            if *node != both.me || *at <= both.seen_of_me || *their_at <= both.seen.get(their_node).copied().unwrap_or(0) {
                continue;
            }
            // Neither had seen the other's change. The one that isn't kept goes into the history.
            let item = self.item(id)?;
            let (mine, theirs) = match field {
                "title" => (item.title, text(&row["v"], field)?.to_string()),
                "description" => (item.description, text(&row["v"], field)?.to_string()),
                _ => {
                    let theirs = match self.value(field, value(field)?)? {
                        Sql::Integer(column) => self.status(column)?.name,
                        // It was moved to a column that is gone by now.
                        _ => String::new(),
                    };
                    (self.status(item.status_id)?.name, theirs)
                }
            };
            let lost = if newer(field).is_some() { &mine } else { &theirs };
            if mine == theirs || lost.is_empty() {
                continue;
            }
            later.replaced.push(match field {
                "title" => (id, format!("kept the later of two titles given on both computers at once. The other was \"{lost}\""), None),
                "description" => (id, "kept a description that was edited on both computers at once: the later one is shown".into(), Some(lost.clone())),
                _ => (id, format!("kept the later of two moves made on both computers at once. The other was to {lost}"), None),
            });
        }
        for field in t.fields {
            let Some(stamp) = newer(field) else { continue };
            let mut v = self.value(field, value(field)?)?;
            match *field {
                "key" => v = Sql::Text(self.settle_key(id, uid, values, later)?),
                "number" => {
                    let project = self.item(id)?.project_id;
                    v = Sql::Integer(self.settle_number(project, Some(id), &v, later)?);
                }
                "status_id" if v == Sql::Null => {
                    v = Sql::Integer(self.any_status(self.item(id)?.project_id)?);
                    later.touched.push((t.name, id, "status_id"));
                }
                _ => {}
            }
            self.conn.prepare_cached(&format!("UPDATE {} SET {field} = ?1 WHERE id = ?2", t.name))?.execute(params![v, id])?;
            if *field == "name" {
                later.named.push((t.name, id));
            }
            self.set_stamp(uid, field, stamp)?;
        }
        if t.name == "items" {
            for (field, on) in values.iter().filter(|(f, _)| f.starts_with(LABEL)) {
                if let Some(stamp) = newer(field) {
                    self.put_label(id, field, on)?;
                    self.set_stamp(uid, field, stamp)?;
                }
            }
            if stamps.contains_key(COMMENTS)
                && let Some(stamp) = newer(COMMENTS)
            {
                self.set_stamp(uid, COMMENTS, stamp)?;
            }
        }
        Ok(())
    }

    fn take_new_row(
        &self,
        t: &'static Table,
        uid: &str,
        base: &Stamp,
        values: &Map<String, Value>,
        stamps: &HashMap<&str, Stamp>,
        later: &mut Later,
    ) -> Result<()> {
        let grave: Option<(String, String)> =
            self.conn.query_row("SELECT node, seen FROM sync_dead WHERE uid = ?1", [uid], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        if let Some((deleter, seen)) = &grave
            && (t.name == "projects" || !unseen(stamps.iter().map(|(f, s)| (*f, s)), &seen_from(seen), deleter))
        {
            // The note stays, so that the other computer hears of it and sends what else belonged to
            // the item: its comments went with it.
            return Ok(());
        }
        let columns: Vec<&str> = t.fixed.iter().chain(t.fields).copied().collect();
        let mut row: Vec<Sql> = Vec::new();
        for c in &columns {
            row.push(self.value(c, values.get(*c).ok_or_else(garbled)?)?);
        }
        let at = |c: &str| columns.iter().position(|x| *x == c);
        // It belongs to something that is gone here: gone for good, or this would have come with it.
        for owner in ["project_id", "item_id"] {
            if at(owner).is_some_and(|n| row[n] == Sql::Null) && !(t.name == "activity" && owner == "item_id") {
                return Ok(());
            }
        }
        let mut fix = Vec::new();
        if t.name == "projects" {
            let (k, key) = (at("key").unwrap_or_default(), Sql::Text(self.settle_key(0, uid, values, later)?));
            if row[k] != key {
                fix.push("key");
            }
            row[k] = key;
        }
        if t.name == "items" {
            let Sql::Integer(project) = row[0] else { return Err(garbled()) };
            let (n, s) = (at("number").unwrap_or_default(), at("status_id").unwrap_or_default());
            let number = self.free_number(project, None, &row[n])?;
            if row[n] != Sql::Integer(number) {
                row[n] = Sql::Integer(number);
                fix.push("number");
            }
            if row[s] == Sql::Null {
                row[s] = Sql::Integer(self.any_status(project)?);
                fix.push("status_id");
            }
        }
        let marks: Vec<String> = (1..=columns.len()).map(|n| format!("?{n}")).collect();
        self.conn
            .prepare_cached(&format!("INSERT INTO {}({}) VALUES({})", t.name, columns.join(", "), marks.join(", ")))?
            .execute(params_from_iter(row.iter()))?;
        let id = self.conn.last_insert_rowid();
        let about = (t.name == "activity").then(|| values["item_id"].as_str()).flatten();
        self.conn
            .prepare_cached("INSERT INTO sync_rows(uid, tbl, local, ref, stamp, node, seq) VALUES(?1, ?2, ?3, ?4, ?5, ?6, 0)")?
            .execute(params![uid, t.name, id, about, base.0, base.1])?;
        for (field, stamp) in stamps {
            self.set_stamp(uid, field, stamp)?;
        }
        if t.name == "items" {
            for (field, on) in values.iter().filter(|(f, _)| f.starts_with(LABEL)) {
                self.put_label(id, field, on)?;
            }
            // Its history can be here before it is: that of a deleted item stays behind.
            self.conn
                .execute("UPDATE activity SET item_id = ?1 WHERE id IN (SELECT local FROM sync_rows WHERE tbl = 'activity' AND ref = ?2)", params![id, uid])?;
        }
        later.touched.extend(fix.into_iter().map(|f| (t.name, id, f)));
        later.named.push((t.name, id));
        Ok(())
    }

    fn put_label(&self, item: Id, field: &str, on: &Value) -> Result<()> {
        // A label that was deleted has nothing to put on.
        let Some(label) = self.local("labels", &field[LABEL.len()..])? else { return Ok(()) };
        let sql = if on == &json!(1) {
            "INSERT INTO item_labels(item_id, label_id) VALUES(?1, ?2) ON CONFLICT DO NOTHING"
        } else {
            "DELETE FROM item_labels WHERE item_id = ?1 AND label_id = ?2"
        };
        self.conn.prepare_cached(sql)?.execute([item, label])?;
        Ok(())
    }

    fn any_status(&self, project: Id) -> Result<Id> {
        match self.default_status(project) {
            Ok(s) => Ok(s.id),
            Err(Error::NotFound(_)) => {
                self.applying(false)?;
                let made = self.create_status(project, "To Do", StatusKind::Todo)?;
                self.applying(true)?;
                Ok(made.id)
            }
            Err(e) => Err(e),
        }
    }

    fn settle_number(&self, project: Id, own: Option<Id>, wanted: &Sql, later: &mut Later) -> Result<i64> {
        let number = self.free_number(project, own, wanted)?;
        if let (Some(id), true) = (own, *wanted != Sql::Integer(number)) {
            later.touched.push(("items", id, "number"));
        }
        Ok(number)
    }

    /// The number asked for, or the project's next one when another item has it. That happens only
    /// to items from before the two computers knew each other.
    fn free_number(&self, project: Id, own: Option<Id>, wanted: &Sql) -> Result<i64> {
        let Sql::Integer(wanted) = *wanted else { return Err(garbled()) };
        let taken: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM items WHERE project_id = ?1 AND number = ?2 AND id IS NOT ?3)",
            params![project, wanted, own],
            |r| r.get(0),
        )?;
        let number = if taken { self.conn.query_row("SELECT next_number FROM projects WHERE id = ?1", [project], |r| r.get(0))? } else { wanted };
        self.conn.execute("UPDATE projects SET next_number = ?1 + 1 WHERE id = ?2 AND next_number <= ?1", params![number, project])?;
        Ok(number)
    }

    /// The key a project from the other computer gets here. When two projects want the same one, the
    /// older project has it.
    fn settle_key(&self, id: Id, uid: &str, values: &Map<String, Value>, later: &mut Later) -> Result<String> {
        let wanted = values.get("key").and_then(Value::as_str).ok_or_else(garbled)?;
        let all = self.projects()?;
        let Some(rival) = all.iter().find(|p| p.id != id && p.key.eq_ignore_ascii_case(wanted)) else { return Ok(wanted.to_string()) };
        let base: String = wanted.chars().take(6).collect();
        let free = (2..).map(|n| format!("{base}{n}")).find(|k| !all.iter().any(|p| p.key.eq_ignore_ascii_case(k))).unwrap_or(base);
        let made = values.get("created_at").and_then(Value::as_i64).unwrap_or(0);
        if (made, Some(uid.to_string())) < (rival.created_at, self.uid("projects", rival.id)?) {
            self.conn.execute("UPDATE projects SET key = ?1 WHERE id = ?2", params![free, rival.id])?;
            later.touched.push(("projects", rival.id, "key"));
            return Ok(wanted.to_string());
        }
        if id != 0 {
            later.touched.push(("projects", id, "key"));
        }
        Ok(free)
    }

    /// Both computers gave a column, module or label the same name: they become one.
    fn join_twins(&self, table: &str, mut id: Id) -> Result<()> {
        if !["statuses", "modules", "labels"].contains(&table) {
            return Ok(());
        }
        loop {
            let twin: Option<Id> = self
                .conn
                .query_row(
                    &format!("SELECT b.id FROM {table} a JOIN {table} b ON b.project_id = a.project_id AND b.id != a.id AND b.name = a.name COLLATE NOCASE WHERE a.id = ?1 LIMIT 1"),
                    [id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(twin) = twin else { return Ok(()) };
            let (keep, drop) = if self.uid(table, id)? < self.uid(table, twin)? { (id, twin) } else { (twin, id) };
            match table {
                "statuses" => self.conn.execute("UPDATE items SET status_id = ?1 WHERE status_id = ?2", [keep, drop])?,
                "modules" => self.conn.execute("UPDATE items SET module_id = ?1 WHERE module_id = ?2", [keep, drop])?,
                _ => self.conn.execute(
                    "INSERT INTO item_labels(item_id, label_id) SELECT item_id, ?1 FROM item_labels WHERE label_id = ?2 ON CONFLICT DO NOTHING",
                    [keep, drop],
                )?,
            };
            self.conn.execute(&format!("DELETE FROM {table} WHERE id = ?1"), [drop])?;
            id = keep;
        }
    }
}

fn unseen<'a>(stamps: impl Iterator<Item = (&'a str, &'a Stamp)>, seen: &Seen, deleter: &str) -> bool {
    stamps.filter(|(field, (_, node))| !MINOR.contains(field) && node != deleter).any(|(_, (at, node))| *at > seen.get(node).copied().unwrap_or(0))
}
