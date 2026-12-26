//! Two boards, changed apart and brought together.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::io::{BufReader, Read, Write};
use std::path::PathBuf;
use std::rc::Rc;

use serde_json::Value;

use crate::link::{End, Join, Peer, Talk, answer};
use crate::*;

/// The other computer, answering within the same thread.
#[derive(Clone)]
struct Wire {
    store: Rc<Store>,
    dir: PathBuf,
    asked: Rc<RefCell<Vec<u8>>>,
    answers: Rc<RefCell<VecDeque<u8>>>,
    /// Answers are lost on the way back.
    deaf: bool,
}

impl Write for Wire {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let mut asked = self.asked.borrow_mut();
        asked.extend(bytes);
        if asked.last() == Some(&b'\n') {
            let m: Value = serde_json::from_slice(&asked).unwrap();
            asked.clear();
            let reply = answer(&self.store, &self.dir, &m).unwrap_or_else(|e| serde_json::json!({ "error": e.to_string() }));
            if !(self.deaf && m["ask"] != "hello") {
                self.answers.borrow_mut().extend(format!("{reply}\n").as_bytes());
            }
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Read for Wire {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        self.answers.borrow_mut().read(into)
    }
}

struct Two {
    /// Connected to.
    pc: Rc<Store>,
    /// Connects.
    laptop: Store,
    dir: PathBuf,
}

impl Drop for Two {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Two {
    fn apart(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("lane-sync-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for d in ["pc", "laptop"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        let open = |d: &str| Store::open(&dir.join(d).join("lane.db")).unwrap();
        Two { pc: Rc::new(open("pc")), laptop: open("laptop"), dir }
    }

    /// Two computers with one project, WEB, and an item in it.
    fn joined(name: &str) -> Self {
        let two = Two::apart(name);
        let p = two.pc.create_project("Web", None, None).unwrap();
        two.pc.create_label(p.id, "Bug", None).unwrap();
        two.pc.create_label(p.id, "Idea", None).unwrap();
        two.pc.create_module(p.id, "MVP").unwrap();
        make(&two.pc, "First");
        two.join(Join::Take);
        two
    }

    fn talk(&self, join: Option<Join>, deaf: bool) -> std::result::Result<(), End> {
        let wire = Wire { store: self.pc.clone(), dir: self.dir.join("pc"), asked: Default::default(), answers: Default::default(), deaf };
        let mut talk = Talk::begin(&self.laptop, Peer { from: BufReader::new(wire.clone()), to: wire }, join)?;
        for _ in 0..3 {
            talk.exchange()?;
        }
        Ok(())
    }

    fn join(&self, how: Join) {
        self.talk(Some(how), false).unwrap();
        self.same();
    }

    fn sync(&self) {
        self.talk(None, false).unwrap();
        self.same();
    }

    /// Both boards are the same, and sound.
    fn same(&self) {
        let (a, b) = (whole(&self.pc), whole(&self.laptop));
        for (uid, row) in &a {
            assert_eq!(Some(row), b.get(uid), "{uid} differs");
        }
        assert_eq!(a.len(), b.len());
        for s in [&*self.pc, &self.laptop] {
            sound(s);
        }
    }
}

/// Everything on a board, by what it is called on both computers.
fn whole(s: &Store) -> BTreeMap<String, Value> {
    let sent = s.sync_changes(&None).unwrap().unwrap();
    let mut all: BTreeMap<String, Value> = BTreeMap::new();
    for row in sent["rows"].as_array().unwrap() {
        let mut row = row.clone();
        let labels =
            |m: &serde_json::Map<String, Value>| m.iter().filter(|(k, v)| k.starts_with("label:") && **v == 0).map(|(k, _)| k.clone()).collect::<Vec<_>>();
        for gone in labels(row["v"].as_object().unwrap()) {
            row["v"].as_object_mut().unwrap().remove(&gone);
        }
        // Stamps of labels that no longer exist stay on one side only, and mean nothing.
        row.as_object_mut().unwrap().remove("f");
        all.insert(row["u"].as_str().unwrap().to_string(), row);
    }
    // History, by the item it is shown on.
    let mut q = s
        .conn
        .prepare("SELECT r.uid, (SELECT uid FROM sync_rows WHERE tbl = 'items' AND local = a.item_id) FROM activity a JOIN sync_rows r ON r.tbl = 'activity' AND r.local = a.id")
        .unwrap();
    for shown in q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))).unwrap() {
        let (uid, item) = shown.unwrap();
        all.get_mut(&uid).unwrap()["shown on"] = item.into();
    }
    all
}

fn sound(s: &Store) {
    let count = |sql: &str| s.conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(count("SELECT COUNT(*) FROM pragma_foreign_key_check"), 0);
    assert_eq!(count("SELECT applying FROM sync_state"), 0);
    for t in ["projects", "statuses", "modules", "labels", "items", "comments", "activity"] {
        assert_eq!(count(&format!("SELECT COUNT(*) FROM {t}")), count(&format!("SELECT COUNT(*) FROM sync_rows WHERE tbl = '{t}'")), "{t}");
        assert_eq!(count(&format!("SELECT COUNT(*) FROM {t} WHERE id NOT IN (SELECT local FROM sync_rows WHERE tbl = '{t}')")), 0, "{t}");
    }
    assert_eq!(count("SELECT COUNT(*) FROM (SELECT 1 FROM statuses GROUP BY project_id, lower(name) HAVING COUNT(*) > 1)"), 0, "two columns with one name");
    assert_eq!(count("SELECT COUNT(*) FROM items i JOIN statuses s ON s.id = i.status_id WHERE s.project_id != i.project_id"), 0);
    assert_eq!(count("SELECT COUNT(*) FROM items i JOIN statuses s ON s.id = i.status_id WHERE (s.kind IN (4, 5)) != (completed_at IS NOT NULL)"), 0);
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM projects p WHERE next_number % 2 != (SELECT slot FROM sync_state) OR next_number <= (SELECT COALESCE(MAX(number), 0) FROM items WHERE project_id = p.id)"
        ),
        0
    );
    assert_eq!(count("SELECT COUNT(*) FROM projects p WHERE NOT EXISTS(SELECT 1 FROM statuses WHERE project_id = p.id)"), 0);
}

fn web(s: &Store) -> Id {
    s.find_project("WEB").unwrap().unwrap().id
}

fn make(s: &Store, title: &str) -> String {
    s.create_item(NewItem { project_id: web(s), title: title.into(), ..Default::default() }, "You").unwrap().key
}

fn change(s: &Store, key: &str, patch: ItemPatch) {
    s.update_item(s.item_by_key(key).unwrap().id, patch, "You").unwrap();
}

fn describe(s: &Store, key: &str, text: &str) {
    change(s, key, ItemPatch { description: Some(text.into()), ..Default::default() });
}

fn label(s: &Store, name: &str) -> Id {
    s.labels(web(s)).unwrap().into_iter().find(|l| l.name == name).unwrap().id
}

fn column(s: &Store, name: &str) -> Id {
    s.statuses(web(s)).unwrap().into_iter().find(|l| l.name == name).unwrap().id
}

/// So that one change is later than another by the clock.
fn wait() {
    std::thread::sleep(std::time::Duration::from_millis(3));
}

#[test]
fn a_board_that_is_not_synced_is_left_as_it_was() {
    let s = Store::in_memory().unwrap();
    let names = |s: &Store| -> i64 { s.conn.query_row("SELECT COUNT(*) FROM sqlite_schema WHERE name LIKE 'sync%'", [], |r| r.get(0)).unwrap() };
    assert_eq!((names(&s), s.sync_state().unwrap()), (0, None));
    s.create_project("Web", None, None).unwrap();
    s.sync_start(0, false, None).unwrap();
    assert!(names(&s) > 10);
    s.sync_off().unwrap();
    assert_eq!(names(&s), 0);
    assert_eq!(make(&s, "Still works"), "WEB-2");
}

#[test]
fn items_made_apart_never_share_a_key() {
    let two = Two::joined("numbers");
    let keys: Vec<String> = (0..3).flat_map(|n| [make(&two.pc, &format!("p{n}")), make(&two.laptop, &format!("l{n}"))]).collect();
    assert_eq!(keys, ["WEB-2", "WEB-3", "WEB-4", "WEB-5", "WEB-6", "WEB-7"]);
    two.sync();
    assert_eq!(two.laptop.items(web(&two.laptop), false).unwrap().len(), 7);
    assert_eq!((make(&two.pc, "x"), make(&two.laptop, "y")), ("WEB-8".into(), "WEB-9".into()));
}

#[test]
fn edits_to_one_item_are_both_kept() {
    let two = Two::joined("edits");
    let (pc, laptop) = (&two.pc, &two.laptop);
    change(pc, "WEB-1", ItemPatch { title: Some("Renamed".into()), add_labels: vec![label(pc, "Bug")], ..Default::default() });
    change(
        laptop,
        "WEB-1",
        ItemPatch { priority: Some(Priority::High), add_labels: vec![label(laptop, "Idea")], status_id: Some(column(laptop, "Done")), ..Default::default() },
    );
    pc.add_comment(pc.item_by_key("WEB-1").unwrap().id, "You", "From the PC").unwrap();
    laptop.add_comment(laptop.item_by_key("WEB-1").unwrap().id, "Claude Code", "From the laptop").unwrap();
    two.sync();
    let i = pc.item_by_key("WEB-1").unwrap();
    assert_eq!((i.title.as_str(), i.priority, i.labels.len(), i.comments, i.status_id), ("Renamed", Priority::High, 2, 2, column(pc, "Done")));
    assert!(i.completed_at.is_some());

    // Taking one label off while the other computer puts it on again: the later one counts.
    change(pc, "WEB-1", ItemPatch { remove_labels: vec![label(pc, "Bug")], ..Default::default() });
    two.sync();
    assert_eq!(laptop.item_by_key("WEB-1").unwrap().labels, [label(laptop, "Idea")]);
}

#[test]
fn a_description_that_loses_stays_in_the_history() {
    for pc_last in [true, false] {
        let two = Two::joined(&format!("lost-{pc_last}"));
        let (first, last) = if pc_last { (&two.laptop, &*two.pc) } else { (&*two.pc, &two.laptop) };
        describe(first, "WEB-1", "Earlier");
        wait();
        describe(last, "WEB-1", "Later");
        two.sync();
        for s in [&*two.pc, &two.laptop] {
            let i = s.item_by_key("WEB-1").unwrap();
            assert_eq!(i.description, "Later");
            let kept: Vec<String> = s.item_activity(i.id).unwrap().iter().filter(|a| a.keeps_text).map(|a| s.replaced_text(a.id).unwrap()).collect();
            assert_eq!(kept, ["Earlier"]);
        }
        // One after the other is an ordinary edit: nothing was lost.
        describe(first, "WEB-1", "Third");
        two.sync();
        describe(last, "WEB-1", "Fourth");
        two.sync();
        let i = two.pc.item_by_key("WEB-1").unwrap();
        assert_eq!(two.pc.item_activity(i.id).unwrap().iter().filter(|a| a.actor == "Sync").count(), 1);
    }
}

#[test]
fn a_title_or_move_that_loses_is_named_in_the_history() {
    for pc_last in [true, false] {
        let two = Two::joined(&format!("lost-move-{pc_last}"));
        let (first, last) = if pc_last { (&two.laptop, &*two.pc) } else { (&*two.pc, &two.laptop) };
        let both = |s: &Store, title: &str, to: &str| {
            change(s, "WEB-1", ItemPatch { title: Some(title.into()), status_id: Some(column(s, to)), ..Default::default() })
        };
        both(first, "Earlier", "In Review");
        wait();
        both(last, "Later", "Done");
        two.sync();
        let said = |s: &Store| -> Vec<String> {
            let id = s.item_by_key("WEB-1").unwrap().id;
            s.item_activity(id).unwrap().into_iter().filter(|a| a.actor == "Sync").map(|a| a.text).collect()
        };
        for s in [&*two.pc, &two.laptop] {
            let i = s.item_by_key("WEB-1").unwrap();
            assert_eq!((i.title.as_str(), i.status_id), ("Later", column(s, "Done")));
            let said = said(s);
            assert_eq!(said.len(), 2);
            assert!(said.iter().any(|t| t.ends_with("The other was \"Earlier\"")), "{said:?}");
            assert!(said.iter().any(|t| t.ends_with("The other was to In Review")), "{said:?}");
        }
        // The same move on both, or one after the other, loses nothing.
        both(first, "Same", "To Do");
        both(last, "Same", "To Do");
        two.sync();
        both(first, "Third", "Done");
        two.sync();
        both(last, "Fourth", "To Do");
        two.sync();
        assert_eq!(said(&two.pc).len(), 2);
    }
}

#[test]
fn a_deleted_item_comes_back_only_if_it_was_changed_unseen() {
    for pc_deletes in [true, false] {
        let two = Two::joined(&format!("deletes-{pc_deletes}"));
        let (deleter, other) = if pc_deletes { (&*two.pc, &two.laptop) } else { (&two.laptop, &*two.pc) };
        let [edited, commented, gone] = ["a", "b", "c"].map(|t| make(deleter, t));
        for key in [&edited, &commented, &gone] {
            change(deleter, key, ItemPatch { add_labels: vec![label(deleter, "Bug")], ..Default::default() });
            deleter.add_comment(deleter.item_by_key(key).unwrap().id, "You", "Old").unwrap();
        }
        two.sync();
        // The changes come first by the clock, and still count: whoever deleted it didn't know.
        describe(other, &edited, "Important");
        other.add_comment(other.item_by_key(&commented).unwrap().id, "You", "New").unwrap();
        wait();
        for key in [&edited, &commented, &gone] {
            deleter.delete_item(deleter.item_by_key(key).unwrap().id, "You").unwrap();
        }
        two.sync();
        for s in [&*two.pc, &two.laptop] {
            let i = s.item_by_key(&edited).unwrap();
            assert_eq!((i.description.as_str(), i.comments, i.labels.len()), ("Important", 1, 1));
            assert_eq!(s.item_by_key(&commented).unwrap().comments, 2);
            assert!(s.item_by_key(&gone).is_err());
        }
        // Deleted again, by somebody who has seen it, it stays away.
        other.delete_item(other.item_by_key(&edited).unwrap().id, "You").unwrap();
        two.sync();
        assert!(two.pc.item_by_key(&edited).is_err());
    }
}

#[test]
fn columns_labels_and_keys_made_twice_become_one() {
    let two = Two::joined("twins");
    for s in [&*two.pc, &two.laptop] {
        let c = s.create_status(web(s), "Testing", StatusKind::Started).unwrap();
        let l = s.create_label(web(s), "Urgent", None).unwrap();
        let key = make(s, "In testing");
        change(s, &key, ItemPatch { status_id: Some(c.id), add_labels: vec![l.id], ..Default::default() });
        s.create_project("Api", None, None).unwrap();
        wait();
    }
    two.sync();
    for s in [&*two.pc, &two.laptop] {
        assert_eq!(s.items(web(s), false).unwrap().iter().filter(|i| i.status_id == column(s, "Testing") && i.labels == [label(s, "Urgent")]).count(), 2);
        assert_eq!(s.labels(web(s)).unwrap().len(), 3);
        let mut keys: Vec<String> = s.projects().unwrap().into_iter().map(|p| p.key).collect();
        keys.sort();
        assert_eq!(keys, ["API", "API2", "WEB"]);
    }
}

#[test]
fn a_deleted_column_gives_its_cards_away() {
    let two = Two::joined("columns");
    let key = make(&two.laptop, "New there");
    change(&two.laptop, &key, ItemPatch { status_id: Some(column(&two.laptop, "In Review")), ..Default::default() });
    two.pc.delete_status(column(&two.pc, "In Review")).unwrap();
    two.sync();
    assert_eq!(two.pc.statuses(web(&two.pc)).unwrap().len(), 3);
    assert!(two.pc.item_by_key(&key).is_ok());
    // Between them they delete every column there is.
    for name in ["To Do", "In Progress"] {
        two.pc.delete_status(column(&two.pc, name)).unwrap();
    }
    for name in ["Done", "In Progress"] {
        two.laptop.delete_status(column(&two.laptop, name)).unwrap();
    }
    two.sync();
    assert_eq!(two.pc.items(web(&two.pc), false).unwrap().len(), 2);
}

#[test]
fn a_deleted_project_is_backed_up_where_it_goes() {
    let two = Two::joined("project");
    describe(&two.laptop, "WEB-1", "Written on the train");
    two.pc.delete_project(web(&two.pc)).unwrap();
    two.sync();
    assert!(two.laptop.projects().unwrap().is_empty());
    let kept = two.laptop.backups().into_iter().find(|b| b.before_restore).unwrap();
    assert_eq!((kept.projects, kept.items), (1, 1));
}

#[test]
fn joining_takes_adds_or_gives() {
    for how in [Join::Take, Join::Add, Join::Give] {
        let two = Two::apart(&format!("join-{how:?}"));
        two.pc.create_project("Web", None, None).unwrap();
        make(&two.pc, "On the PC");
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let png: Vec<u8> = {
            let mut out = std::io::Cursor::new(Vec::new());
            image::RgbaImage::from_pixel(8, 8, image::Rgba([200, 10, 99, 255])).write_to(&mut out, image::ImageFormat::Png).unwrap();
            out.into_inner()
        };
        let p = two.laptop.create_project("Web", None, None).unwrap();
        two.laptop.set_project_icon(p.id, Some(&png)).unwrap();
        make(&two.laptop, "On the laptop");
        // The answer to the first try is lost. The second must not make anything twice.
        assert!(matches!(two.talk(Some(how), true), Err(End::Lost(_))));
        two.join(how);
        let projects = two.pc.projects().unwrap();
        assert_eq!(projects.len(), if how == Join::Add { 2 } else { 1 });
        if how == Join::Add {
            assert_eq!((projects[0].key.as_str(), projects[1].key.as_str()), ("WEB", "WEB2"));
            assert!(two.pc.item_by_key("WEB2-1").is_ok());
        }
        assert_eq!(projects.iter().filter(|p| p.icon.is_some()).count(), if how == Join::Take { 0 } else { 1 });
        let replaced = match how {
            Join::Take => &two.laptop,
            Join::Give => &two.pc,
            Join::Add => continue,
        };
        assert!(replaced.backups().iter().any(|b| b.before_restore && b.items == 1));
    }
}

#[test]
fn an_answer_that_is_lost_is_sent_again() {
    let two = Two::joined("lost-answer");
    make(&two.laptop, "a");
    make(&two.pc, "b");
    assert!(matches!(two.talk(None, true), Err(End::Lost(_))));
    make(&two.laptop, "c");
    two.sync();
    assert_eq!(two.pc.items(web(&two.pc), false).unwrap().len(), 4);
}

#[test]
fn nothing_is_written_while_nothing_changes() {
    let two = Two::joined("quiet");
    two.sync();
    let watch = Store::open(&two.dir.join("pc/lane.db")).unwrap();
    let here = Store::open(&two.dir.join("laptop/lane.db")).unwrap();
    // The comparison itself writes, so it isn't used here.
    two.talk(None, false).unwrap();
    let before = (watch.data_version(), here.data_version());
    two.talk(None, false).unwrap();
    assert_eq!((watch.data_version(), here.data_version()), before);
}

/// What an older Lane does: the file becomes the copy, and sync isn't told.
fn put_back(s: &Store, copy: &std::path::Path) {
    let from = rusqlite::Connection::open(copy).unwrap();
    let mut live = rusqlite::Connection::open(s.conn.path().unwrap()).unwrap();
    rusqlite::backup::Backup::new(&from, &mut live).unwrap().step(-1).unwrap();
}

#[test]
fn a_restored_board_waits_for_an_answer() {
    for (n, (on_pc, older_lane, keep)) in
        [(true, true, true), (true, false, true), (true, false, false), (false, false, true), (false, false, false), (false, true, true), (true, true, false)]
            .into_iter()
            .enumerate()
    {
        for copied_synced in [true, false] {
            let two = Two::apart(&format!("restore-{n}-{copied_synced}"));
            two.pc.create_project("Web", None, None).unwrap();
            make(&two.pc, "Old");
            if !copied_synced && !on_pc {
                two.laptop.create_project("Web", None, None).unwrap();
                make(&two.laptop, "Old");
            } else if copied_synced {
                two.join(Join::Take);
            }
            let s: &Store = if on_pc { &two.pc } else { &two.laptop };
            assert!(s.back_up_daily().unwrap());
            let copy = s.backups().into_iter().find(|b| !b.before_restore).unwrap().path;
            if !copied_synced {
                two.join(Join::Take);
            }
            make(&two.pc, "New");
            two.sync();
            if older_lane {
                put_back(s, &copy)
            } else {
                s.restore(&copy).unwrap()
            }
            make(s, "After");

            assert!(matches!(two.talk(None, false), Err(End::Ask(_))), "{on_pc} {older_lane} {copied_synced}");
            assert!(matches!(two.talk(None, false), Err(End::Ask(_))));
            // Nothing went either way while it waits.
            assert_eq!(s.items(web(s), false).unwrap().len(), 2);
            if older_lane {
                // Only the computer that connects is sure to be asked.
                two.join(if keep == on_pc { Join::Take } else { Join::Give });
            } else {
                s.sync_settle(if keep { Restored::Keep } else { Restored::Discard }).unwrap();
                two.sync();
            }
            let titles: Vec<String> = two.pc.items(web(&two.pc), false).unwrap().into_iter().map(|i| i.title).collect();
            assert_eq!(titles, if keep { ["Old", "After"] } else { ["Old", "New"] });
            two.sync();
        }
    }
}

/// A small random number generator, so a failure can be repeated from its seed.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 33) as usize % n
    }
    fn pick<T: Clone>(&mut self, from: &[T]) -> Option<T> {
        (!from.is_empty()).then(|| from[self.roll(from.len())].clone())
    }
}

/// Does one thing somebody could do. Those that can't be done are passed over, as the app does.
fn anything(s: &Store, d: &mut Dice) -> Option<()> {
    let names = ["Alpha", "Beta", "Gamma", "Delta"];
    let name = names[d.roll(4)];
    if d.roll(40) == 0 {
        s.create_project(name, None, None).ok()?;
    }
    let p = d.pick(&s.projects().unwrap())?;
    let statuses = s.statuses(p.id).unwrap();
    let (status, labels, modules) = (d.pick(&statuses)?.id, s.labels(p.id).unwrap(), s.modules(p.id).unwrap());
    let archived = d.roll(6) == 0;
    let item = d.pick(&s.items(p.id, archived).unwrap());
    match d.roll(30) {
        0..=3 => drop(
            s.create_item(
                NewItem {
                    project_id: p.id,
                    title: name.into(),
                    status_id: Some(status),
                    labels: d.pick(&labels).iter().map(|l| l.id).collect(),
                    ..Default::default()
                },
                "You",
            )
            .ok()?,
        ),
        4 => drop(s.create_status(p.id, name, StatusKind::from_i64(d.roll(6) as i64)).ok()?),
        5 => drop(s.create_label(p.id, name, None).ok()?),
        6 => drop(s.create_module(p.id, name).ok()?),
        7 => match d.roll(4) {
            0 => s.delete_status(status).ok()?,
            1 => s.delete_label(d.pick(&labels)?.id).ok()?,
            2 => s.delete_module(d.pick(&modules)?.id).ok()?,
            _ if d.roll(8) == 0 => s.delete_project(p.id).ok()?,
            _ => {}
        },
        8 => drop(s.update_status(status, (d.roll(2) == 0).then_some(name), Some(StatusKind::from_i64(d.roll(6) as i64))).ok()?),
        9 => s.shift_status(status, 1).ok()?,
        10 => drop(s.update_project(p.id, Some(name), (d.roll(3) == 0).then_some(name), Some(name), None).ok()?),
        11 => s.update_label(d.pick(&labels)?.id, None, Some("red")).ok()?,
        12 => drop(s.add_comment(item?.id, "You", name).ok()?),
        13 => drop(s.set_archived(item?.id, d.roll(2) == 0, "You").ok()?),
        14 => s.delete_item(item?.id, "You").ok()?,
        24..=26 => drop(s.add_comment(item?.id, "You", name).ok()?),
        27..=29 => s.delete_item(item?.id, "You").ok()?,
        15..=18 => drop(s.move_item(item?.id, status, d.pick(&s.items(p.id, false).unwrap()).map(|i| i.id), "You").ok()?),
        _ => {
            let patch = ItemPatch {
                title: (d.roll(3) == 0).then(|| name.into()),
                description: (d.roll(3) == 0).then(|| format!("{name} {}", d.roll(9))),
                priority: (d.roll(3) == 0).then(|| Priority::from_i64(d.roll(5) as i64)),
                module_id: (d.roll(3) == 0).then(|| d.pick(&modules).map(|m| m.id)),
                add_labels: d.pick(&labels).iter().map(|l| l.id).collect(),
                remove_labels: d.pick(&labels).iter().map(|l| l.id).collect(),
                status_id: (d.roll(3) == 0).then_some(status),
                ..Default::default()
            };
            drop(s.update_item(item?.id, patch, "You").ok()?);
        }
    }
    Some(())
}

fn whatever_happens(part: u64) {
    // More of them when asked: LANE_SEEDS=200.
    let seeds = std::env::var("LANE_SEEDS").ok().and_then(|n| n.parse().ok()).unwrap_or(15);
    for seed in part * 10_000..part * 10_000 + seeds {
        let mut d = Dice(seed * 7919 + 1);
        let two = Two::joined(&format!("random-{seed}"));
        for round in 0..8 {
            for s in [&*two.pc, &two.laptop] {
                for _ in 0..d.roll(25) {
                    anything(s, &mut d);
                }
            }
            if d.roll(4) == 0 {
                let _ = two.talk(None, true);
                anything(&two.laptop, &mut d);
            }
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| two.sync()));
            assert!(done.is_ok(), "seed {seed}, round {round}");
        }
    }
}

// In parts, so they run at the same time.
#[test]
fn boards_agree_whatever_happens_1() {
    whatever_happens(0);
}
#[test]
fn boards_agree_whatever_happens_2() {
    whatever_happens(1);
}
#[test]
fn boards_agree_whatever_happens_3() {
    whatever_happens(2);
}
#[test]
fn boards_agree_whatever_happens_4() {
    whatever_happens(3);
}
