//! How two computers with the same board reach each other.
//!
//! One connects and the other is connected to. The one that connects runs `lane sync`, which
//! starts `lane sync-serve` on the other over SSH and talks to it through its standard input and
//! output, one JSON message per line. So nothing listens on the network for Lane, and who may
//! connect is up to SSH.
//!
//! Two files beside the board belong to this: `sync.json` says which computer to connect to, and
//! being outside the board it survives a board being put back from a copy. `sync-status.json` is
//! how it is going, for the app to show.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::store::{Error, Result, Store, invalid, now};
use crate::sync::{FORMAT, Have, Restored, Sent, SyncState};

/// How often the other computer is asked for changes. A change made here is sent within a second.
const EVERY: Duration = Duration::from_secs(2);
const LOOK: Duration = Duration::from_millis(500);
/// How long to wait before connecting again: longer each time it fails, up to the last.
const RETRY: [u64; 5] = [2, 5, 10, 20, 30];
/// The computer that connects says something every few seconds. This much silence means it is gone.
const SILENCE: Duration = Duration::from_secs(120);

/// What happens to the two boards when they are first joined, or joined again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Join {
    /// This computer gets the other's board instead of its own.
    Take,
    /// Both get every project of both.
    Add,
    /// The other computer gets this one's board instead of its own.
    Give,
}

impl Join {
    const NAMES: [(Join, &'static str); 3] = [(Join::Take, "take"), (Join::Add, "add"), (Join::Give, "give")];
}

/// Which computer to keep the board the same with.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    /// As SSH knows it: `name`, `user@name` or an entry in its settings.
    pub computer: String,
    /// Run instead of SSH, for a connection of another kind.
    pub command: Option<Vec<String>>,
    /// Still to be done.
    pub join: Option<Join>,
}

impl Target {
    pub fn new(computer: &str, join: Join) -> Result<Self> {
        let computer = computer.trim();
        // One that starts with a dash would be read as an option.
        if computer.is_empty() || computer.starts_with('-') || computer.contains(|c: char| c.is_whitespace() || c.is_control()) {
            return invalid("give the other computer's name as you would to ssh, like me@my-pc");
        }
        Ok(Target { computer: computer.into(), command: None, join: Some(join) })
    }

    fn path(dir: &Path) -> PathBuf {
        dir.join("sync.json")
    }

    pub fn read(dir: &Path) -> Option<Self> {
        let v: Value = serde_json::from_str(&fs::read_to_string(Self::path(dir)).ok()?).ok()?;
        let join = v["join"].as_str().and_then(|j| Join::NAMES.iter().find(|(_, n)| *n == j)).map(|(j, _)| *j);
        let command: Option<Vec<String>> = v["command"].as_array().map(|c| c.iter().filter_map(|x| x.as_str().map(String::from)).collect());
        Some(Target { command: command.filter(|c| !c.is_empty()), join, ..Target::new(v["computer"].as_str()?, Join::Take).ok()? })
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        let join = self.join.and_then(|j| Join::NAMES.iter().find(|(x, _)| *x == j)).map(|(_, n)| *n);
        write_whole(&Self::path(dir), &json!({ "computer": self.computer, "command": self.command, "join": join }))
    }

    pub fn remove(dir: &Path) {
        let _ = fs::remove_file(Self::path(dir));
        let _ = fs::remove_file(Status::path(dir));
    }

    fn start(&self) -> Command {
        if let Some(command) = &self.command {
            let mut c = Command::new(&command[0]);
            c.args(&command[1..]);
            return c;
        }
        let mut c = Command::new("ssh");
        // It never stops to ask for anything, and notices within half a minute that the other
        // computer went to sleep.
        c.args(["-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=10", "-o", "ServerAliveCountMax=3", "--"]);
        c.args([self.computer.as_str(), "lane", "sync-serve"]);
        c
    }
}

/// How sync is going.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// Both boards are the same.
    Synced,
    /// The other computer can't be reached. Changes are kept until it can.
    Away,
    /// Waits for the user to say which board to go on with.
    Ask,
    /// Something is wrong that waiting won't mend.
    Failed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub how: How,
    /// When both boards were last the same.
    pub synced_at: Option<i64>,
    /// What there is to say about it.
    pub why: String,
}

impl Status {
    const NAMES: [(How, &'static str); 4] = [(How::Synced, "synced"), (How::Away, "away"), (How::Ask, "ask"), (How::Failed, "failed")];

    fn path(dir: &Path) -> PathBuf {
        dir.join("sync-status.json")
    }

    pub fn read(dir: &Path) -> Option<Self> {
        let v: Value = serde_json::from_str(&fs::read_to_string(Self::path(dir)).ok()?).ok()?;
        let how = Self::NAMES.iter().find(|(_, n)| v["how"] == *n)?.0;
        Some(Status { how, synced_at: v["synced_at"].as_i64(), why: v["why"].as_str().unwrap_or_default().into() })
    }

    /// Saves it when it says something new, or is half a minute old.
    fn show(dir: &Path, how: How, why: &str) {
        let old = Self::read(dir);
        let last = old.as_ref().and_then(|s| s.synced_at);
        if old.is_some_and(|s| s.how == how && s.why == why && (how != How::Synced || last.is_some_and(|at| (0..30).contains(&(now() - at))))) {
            return;
        }
        let name = Self::NAMES.iter().find(|(h, _)| *h == how).map(|(_, n)| *n);
        let at = if how == How::Synced { Some(now()) } else { last };
        let _ = write_whole(&Self::path(dir), &json!({ "how": name, "synced_at": at, "why": why }));
    }
}

/// Replaces a file in one step, so nobody reads half of it.
fn write_whole(path: &Path, what: &Value) -> Result<()> {
    let part = path.with_extension(format!("{}.part", std::process::id()));
    fs::write(&part, what.to_string()).and_then(|_| fs::rename(&part, path)).map_err(|e| {
        let _ = fs::remove_file(&part);
        Error::Invalid(format!("can't save {}: {e}", path.display()))
    })
}

fn my_name() -> String {
    std::env::var("COMPUTERNAME")
        .ok()
        .or_else(|| fs::read_to_string("/proc/sys/kernel/hostname").ok())
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "the other computer".into())
}

fn have_from(v: &Value) -> Have {
    Some((v[0].as_i64()?, v[1].as_str()?.to_string()))
}

fn have_json(have: &Have) -> Value {
    have.as_ref().map_or(Value::Null, |(seq, mark)| json!([seq, mark]))
}

fn has_projects(store: &Store) -> Result<bool> {
    Ok(!store.projects()?.is_empty())
}

/// Takes in changes, with a copy made first of anything that couldn't be had back otherwise.
fn apply(store: &Store, batch: &Value) -> Result<()> {
    if batch.is_null() {
        return Ok(());
    }
    // As before an agent's first change of the day. One that can't be made is no reason to stop.
    let _ = store.back_up_daily();
    if store.sync_deletes_project(batch)? {
        store.back_up_before()?;
    }
    store.sync_apply(batch)
}

// ─── The computer that is connected to ───

/// Answers the computer that connected, until it goes. One that went to sleep or lost its network
/// may never say so, and it connects anew when it is back, so a long silence is taken for that. It
/// also connects anew to a Lane that was updated.
pub fn serve(store: &Store, dir: &Path, input: impl Read + Send + 'static, mut output: impl Write) -> std::io::Result<()> {
    store.sync_surely().map_err(std::io::Error::other)?;
    let program = Program::this();
    let (send, lines) = mpsc::channel();
    let (next, wanted) = mpsc::channel();
    // It reads only when told to, never while an answer is being written. Windows' SSH server gives
    // one pipe for both, and there a read that is waiting ends, as if at the end, when a write does.
    std::thread::spawn(move || {
        let mut lines = BufReader::new(input).lines();
        while wanted.recv().is_ok() {
            let Some(line) = lines.next() else { break };
            if send.send(line).is_err() {
                break;
            }
        }
    });
    while next.send(()).is_ok()
        && let Ok(line) = lines.recv_timeout(SILENCE)
    {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(message) => answer(store, dir, &message).unwrap_or_else(|e| json!({ "error": e.to_string() })),
            Err(_) => json!({ "error": "that message can't be read" }),
        };
        writeln!(output, "{reply}")?;
        output.flush()?;
        if program.replaced() {
            break;
        }
    }
    Ok(())
}

pub(crate) fn answer(store: &Store, dir: &Path, m: &Value) -> Result<Value> {
    if m["lane_sync"] != FORMAT {
        return invalid("the two computers have different versions of Lane. Update both to the same one");
    }
    let node = m["node"].as_str().unwrap_or_default();
    let state = store.sync_state()?;
    match m["ask"].as_str().unwrap_or_default() {
        "hello" => {
            let mine = state.as_ref().filter(|s| s.peer.as_deref() == Some(node));
            let mut restored = state.as_ref().map_or(Restored::No, |s| s.restored);
            let mut sent = Sent::Yes;
            if mine.is_some() && restored == Restored::No {
                sent = store.sync_look(&have_from(&m["have"]))?;
                if sent == Sent::Never {
                    // An older Lane put a copy back, without a word to anybody.
                    restored = Restored::Ask;
                    store.sync_settle(restored)?;
                }
            }
            if restored != Restored::No {
                Status::show(dir, How::Ask, "");
            }
            Ok(json!({
                "name": my_name(),
                "together": mine.is_some(),
                "restored": restored as i64,
                "you_restored": sent == Sent::Before,
                "have": mine.map_or(Value::Null, |s| have_json(&s.have)),
            }))
        }
        "join" => {
            let wipe = m["wipe"] == true;
            if wipe && has_projects(store)? {
                store.back_up_before()?;
            }
            let _ = store.back_up_daily();
            store.write(|| {
                // Asked again, because the answer never arrived: what it sent is here already.
                let again = !wipe && !m["batch"].is_null() && state.as_ref().is_some_and(|s| s.peer.as_deref() == Some(node) && s.restored == Restored::No);
                if !again {
                    store.sync_start(0, wipe, None)?;
                }
                store.sync_set_peer(node, m["name"].as_str().unwrap_or("the other computer"))?;
                if m["batch"].is_null() { Ok(()) } else { store.sync_apply(&m["batch"]) }
            })?;
            Status::show(dir, How::Synced, "");
            reply(store, &None)
        }
        "changes" => {
            let Some(state) = state.filter(|s| s.peer.as_deref() == Some(node)) else { return Ok(json!({ "apart": true })) };
            let theirs = have_from(&m["have"]);
            // When something is wrong the other computer says hello again, and finds out what.
            if state.restored != Restored::No || store.sync_look(&theirs)? != Sent::Yes {
                return Ok(json!({ "apart": true }));
            }
            apply(store, &m["batch"])?;
            Status::show(dir, How::Synced, "");
            reply(store, &theirs)
        }
        _ => invalid("that isn't something Lane can do"),
    }
}

fn reply(store: &Store, theirs: &Have) -> Result<Value> {
    let batch = store.sync_changes(theirs)?;
    let state = store.sync_state()?;
    Ok(json!({ "node": state.as_ref().map(|s| &s.node), "have": state.map_or(Value::Null, |s| have_json(&s.have)), "batch": batch }))
}

// ─── The computer that connects ───

/// Why a connection came to its end.
#[derive(Debug)]
pub(crate) enum End {
    /// It broke, or couldn't be made.
    Lost(String),
    Failed(Error),
    /// The user has to say which board to go on with.
    Ask(String),
    /// Sync was turned off, or is to be done differently.
    Changed,
}

impl From<Error> for End {
    fn from(e: Error) -> Self {
        End::Failed(e)
    }
}

/// The other computer, once connected.
pub(crate) struct Peer<R, W> {
    pub(crate) from: R,
    pub(crate) to: W,
}

impl<R: BufRead, W: Write> Peer<R, W> {
    fn ask(&mut self, mut message: Value) -> std::result::Result<Value, End> {
        message["lane_sync"] = json!(FORMAT);
        let lost = |e: std::io::Error| End::Lost(e.to_string());
        writeln!(self.to, "{message}").and_then(|_| self.to.flush()).map_err(lost)?;
        let mut line = String::new();
        if self.from.read_line(&mut line).map_err(lost)? == 0 {
            return Err(End::Lost(String::new()));
        }
        let reply: Value =
            serde_json::from_str(&line).map_err(|_| Error::Invalid(format!("the other computer answered with something else: {}", line.trim())))?;
        match reply["error"].as_str() {
            Some(why) => Err(Error::Invalid(why.into()).into()),
            None => Ok(reply),
        }
    }
}

/// One conversation, from the first word.
pub(crate) struct Talk<'a, R, W> {
    store: &'a Store,
    peer: Peer<R, W>,
    /// What the other computer has of this one's changes.
    theirs: Have,
}

impl<'a, R: BufRead, W: Write> Talk<'a, R, W> {
    /// Says hello and gets the two boards in step, joining them if that is still to be done.
    pub(crate) fn begin(store: &'a Store, peer: Peer<R, W>, join: Option<Join>) -> std::result::Result<Self, End> {
        let mut talk = Talk { store, peer, theirs: None };
        let state = store.sync_state()?;
        let hello = talk
            .peer
            .ask(json!({ "ask": "hello", "node": state.as_ref().map(|s| &s.node), "have": state.as_ref().map_or(Value::Null, |s| have_json(&s.have)) }))?;
        let name = hello["name"].as_str().unwrap_or("the other computer").to_string();
        if let Some(join) = join {
            talk.join(join, &name)?;
            return Ok(talk);
        }
        let mut theirs = Restored::from_i64(hello["restored"].as_i64().unwrap_or(0));
        let mut mine = state.as_ref().map_or(Restored::Ask, |s| s.restored);
        let have = have_from(&hello["have"]);
        if mine == Restored::No && hello["together"] == true {
            let sent = store.sync_look(&have)?;
            if hello["you_restored"] == true || sent == Sent::Never {
                store.sync_settle(Restored::Ask)?;
                mine = Restored::Ask;
            } else if sent == Sent::Before && theirs == Restored::No {
                theirs = Restored::Ask;
            }
        }
        match (mine, theirs) {
            (Restored::Keep, Restored::Keep) | (Restored::Discard, Restored::Discard) => {
                store.sync_settle(Restored::Ask)?;
                return Err(End::Ask(format!("The boards on this computer and {name} were both restored from backups.")));
            }
            (Restored::Keep, _) | (_, Restored::Discard) => talk.join(Join::Give, &name)?,
            (Restored::Discard, _) | (_, Restored::Keep) => talk.join(Join::Take, &name)?,
            (Restored::Ask, _) => return Err(End::Ask("The board on this computer was restored from a backup.".into())),
            _ if hello["together"] != true || theirs == Restored::Ask => {
                return Err(End::Ask(format!("The board on {name} was restored from a backup, or sync was turned off there.")));
            }
            _ => talk.theirs = have,
        }
        Ok(talk)
    }

    fn join(&mut self, how: Join, name: &str) -> std::result::Result<(), End> {
        let store = self.store;
        let me = my_name();
        if how == Join::Take {
            let node = store.new_name()?;
            let reply = self.peer.ask(json!({ "ask": "join", "node": node, "name": me }))?;
            if has_projects(store)? {
                store.back_up_before()?;
            }
            store.write(|| {
                store.sync_start(1, true, Some(&node))?;
                store.sync_set_peer(reply["node"].as_str().unwrap_or_default(), name)?;
                store.sync_apply(&reply["batch"])
            })?;
            return Ok(());
        }
        // Kept from a try whose answer never arrived, so the other computer knows these rows.
        if !store.sync_state()?.is_some_and(|s| s.joining && s.restored == Restored::No) {
            store.write(|| {
                store.sync_start(1, false, None)?;
                store.sync_set_joining(true)
            })?;
        }
        let node = store.sync_state()?.map(|s| s.node);
        let batch = store.sync_changes(&None)?;
        let reply = self.peer.ask(json!({ "ask": "join", "node": node, "name": me, "wipe": how == Join::Give, "batch": batch }))?;
        store.write(|| {
            store.sync_set_peer(reply["node"].as_str().unwrap_or_default(), name)?;
            store.sync_set_joining(false)?;
            store.sync_apply(&reply["batch"])
        })?;
        self.theirs = have_from(&reply["have"]);
        Ok(())
    }

    /// Sends what changed here and takes in what changed there.
    pub(crate) fn exchange(&mut self) -> std::result::Result<(), End> {
        let state: SyncState = self.store.sync_state()?.filter(|s| s.restored == Restored::No).ok_or(End::Changed)?;
        let batch = self.store.sync_changes(&self.theirs)?;
        let reply = self.peer.ask(json!({ "ask": "changes", "node": state.node, "have": have_json(&state.have), "batch": batch }))?;
        if reply["apart"] == true {
            return Err(End::Changed);
        }
        self.theirs = have_from(&reply["have"]);
        Ok(apply(self.store, &reply["batch"])?)
    }
}

/// This program's own file, to notice when Lane is updated.
struct Program {
    file: PathBuf,
    made: Option<std::time::SystemTime>,
}

impl Program {
    fn this() -> Self {
        // Asked once: when the file is replaced, Linux gives it another name.
        let file = std::env::current_exe().unwrap_or_default();
        Program { made: fs::metadata(&file).and_then(|m| m.modified()).ok(), file }
    }

    /// While it is being replaced there is no file, so it counts once there is another one.
    fn replaced(&self) -> bool {
        fs::metadata(&self.file).and_then(|m| m.modified()).is_ok_and(|made| Some(made) != self.made)
    }
}

/// Keeps the board the same as the other computer's for as long as `sync.json` says to. Also
/// returns, with `true`, when Lane was updated and the new one should go on with it.
pub fn run(store: &Store, dir: &Path) -> bool {
    if let Err(e) = store.sync_surely() {
        Status::show(dir, How::Failed, &e.to_string());
    }
    let program = Program::this();
    let mut failures = 0;
    while let Some(target) = Target::read(dir) {
        if program.replaced() {
            return true;
        }
        let connected = Instant::now();
        let end = match connect(store, dir, &target, &program) {
            Ok(()) => End::Changed,
            Err(end) => end,
        };
        if connected.elapsed() > Duration::from_secs(60) {
            failures = 0;
        }
        let mut pause = RETRY[failures.min(RETRY.len() - 1)];
        failures += 1;
        match end {
            End::Lost(why) => Status::show(dir, How::Away, &why),
            End::Failed(e) => {
                pause = 30;
                Status::show(dir, How::Failed, &e.to_string());
            }
            End::Ask(why) => {
                pause = 30;
                Status::show(dir, How::Ask, &why);
            }
            End::Changed => {}
        }
        // An answer from the user is acted on at once.
        let settled = |s: &Store| s.sync_state().ok().flatten().map(|s| s.restored);
        let (since, was) = (Instant::now(), settled(store));
        while since.elapsed() < Duration::from_secs(pause) && Target::read(dir).as_ref() == Some(&target) && settled(store) == was {
            std::thread::sleep(LOOK);
        }
    }
    let _ = fs::remove_file(Status::path(dir));
    false
}

/// Whether a line from SSH may say why it stopped. It also gives advice, such as three lines about
/// the other computer's encryption, each starting with `**`.
fn is_reason(line: &str) -> bool {
    !line.is_empty() && !line.starts_with("**") && !line.starts_with("Warning: Permanently added")
}

fn connect(store: &Store, dir: &Path, target: &Target, program: &Program) -> std::result::Result<(), End> {
    let mut child = target
        .start()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Error::Invalid(format!("couldn't start ssh: {e}")))?;
    let (Some(to), Some(from), Some(errors)) = (child.stdin.take(), child.stdout.take(), child.stderr.take()) else {
        return Err(End::Lost(String::new()));
    };
    // What SSH says when it can't connect is the best explanation there is.
    let said = Arc::new(Mutex::new(String::new()));
    let listener = std::thread::spawn({
        let said = said.clone();
        move || {
            for line in BufReader::new(errors).split(b'\n').map_while(std::io::Result::ok) {
                let line = String::from_utf8_lossy(&line).trim().to_string();
                if let (true, Ok(mut said)) = (is_reason(&line), said.lock()) {
                    *said = line;
                }
            }
        }
    });
    let end = keep(store, dir, target, program, Peer { from: BufReader::new(from), to });
    // Its input is closed by now, which ends it. It isn't waited for if it doesn't.
    let _ = child.kill();
    let _ = child.wait();
    let _ = listener.join();
    match end {
        Err(End::Lost(why)) => {
            let said = said.lock().map(|s| s.clone()).unwrap_or_default();
            Err(End::Lost(if said.is_empty() { why } else { said }))
        }
        end => end,
    }
}

fn keep(store: &Store, dir: &Path, target: &Target, program: &Program, peer: Peer<impl BufRead, impl Write>) -> std::result::Result<(), End> {
    let mut talk = Talk::begin(store, peer, target.join)?;
    let mut target = target.clone();
    if target.join.is_some() {
        // Unless the user has asked for something else in the meantime.
        if Target::read(dir).as_ref() != Some(&target) {
            return Err(End::Changed);
        }
        target.join = None;
        target.save(dir)?;
    }
    loop {
        talk.exchange()?;
        Status::show(dir, How::Synced, "");
        let (since, version) = (Instant::now(), store.data_version());
        while since.elapsed() < EVERY && store.data_version() == version {
            std::thread::sleep(LOOK);
        }
        if Target::read(dir).as_ref() != Some(&target) || program.replaced() {
            return Err(End::Changed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Notes when it is read from or written to.
    #[derive(Clone)]
    struct Pipe(Arc<Mutex<Vec<&'static str>>>, usize);

    impl Read for Pipe {
        fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().push("read");
            self.1 += 1;
            if self.1 > 3 {
                return Ok(0);
            }
            to[..3].copy_from_slice(b"{}\n");
            Ok(3)
        }
    }

    impl Write for Pipe {
        fn write(&mut self, from: &[u8]) -> std::io::Result<usize> {
            // Long enough for a read that doesn't wait its turn to get in first.
            std::thread::sleep(Duration::from_millis(20));
            let mut done = self.0.lock().unwrap();
            if done.last() != Some(&"write") {
                done.push("write");
            }
            Ok(from.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn nothing_is_read_while_an_answer_is_written() {
        let pipe = Pipe(Arc::default(), 0);
        serve(&Store::in_memory().unwrap(), Path::new(""), pipe.clone(), pipe.clone()).unwrap();
        assert_eq!(*pipe.0.lock().unwrap(), ["read", "write", "read", "write", "read", "write", "read"]);
    }

    #[test]
    fn advice_from_ssh_is_not_taken_for_the_reason() {
        assert!(is_reason("ssh: connect to host pc port 22: No route to host"));
        assert!(!is_reason("** The server may need to be upgraded. See https://openssh.com/pq.html"));
        assert!(!is_reason(""));
    }
}
