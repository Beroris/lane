//! Lane's MCP server.
//!
//! Speaks the Model Context Protocol over standard input and output: one JSON-RPC message per
//! line. An agent (Claude Code, Codex, anything that runs local MCP servers) starts `lane mcp`
//! and gets tools to read the board, create items, move them and comment. It opens the same
//! SQLite file as the app and writes through the same [`Store`], so the app shows each change
//! within a second and the item's history says which agent made it.
//!
//! Agents can archive but not delete, and can only use labels and modules that exist (or
//! create them on purpose with their own tools), so a busy agent can't empty or clutter a board.

mod picture;
mod tools;

use std::io::{self, BufRead, Write};

use lane_core::{Store, dates};
use serde_json::{Value, json};

/// Protocol versions this server can speak, newest first.
const VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "Lane is the user's local project board (kanban). Projects have a short key (WEB), columns such as To Do, In Progress, In Review and Done, \
modules (one per item: a milestone or area) and coloured labels (several per item). Items are addressed by key, like WEB-12. \
Call list_projects first to learn the keys, columns, modules and labels, and name the project you mean in every call that takes one. Use only labels and modules that exist; create new ones with create_label or create_module when the user asks for them. \
Move an item by setting its status with update_item. \
The user's inbox shows every item in a review column, and every open one labelled Waiting on me: they approve it, or answer in a comment that sends it back, so read the comments before you pick an item up. Descriptions are Markdown. Dates are YYYY-MM-DD. \
You cannot delete items: archive_item takes one off the board and restore_item brings it back. \
A project's tile shows letters from its name unless it has a picture; set_project_icon gives it one from a picture file, when the user asks. \
The user sees every change in the app straight away, with your name in the item's history, so keep titles short and specific.";

/// What a server lets its client do. The person who sets it up chooses, on the command line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Access {
    #[default]
    Full,
    /// Read the board and put new items on it, and change nothing that is there.
    ReadAndAdd,
    ReadOnly,
}

impl Access {
    /// From what follows `mcp` on the command line. Anything unknown is an error: a misspelt limit
    /// must not leave the client with none.
    pub fn from_args(args: &[String]) -> Result<Self, String> {
        match args {
            [] => Ok(Access::Full),
            [one] if one == "--read-only" => Ok(Access::ReadOnly),
            [one] if one == "--read-and-add" => Ok(Access::ReadAndAdd),
            _ => Err(format!("mcp takes --read-only or --read-and-add, not \"{}\"", args.join(" "))),
        }
    }

    fn allows(self, tool: &str) -> bool {
        match self {
            Access::Full => true,
            Access::ReadAndAdd => tools::READS.contains(&tool) || tools::ADDS.contains(&tool),
            Access::ReadOnly => tools::READS.contains(&tool),
        }
    }

    /// What the client is told about it, after the instructions everyone gets.
    fn note(self) -> &'static str {
        match self {
            Access::Full => "",
            Access::ReadAndAdd => " This connection can read the board and add items. It can't change what is there, whatever the lines above say.",
            Access::ReadOnly => " This connection can only read the board, whatever the lines above say.",
        }
    }
}

pub struct Server {
    store: Store,
    access: Access,
    /// Who the history says made each change: the connected client's name.
    actor: String,
    seen: tools::Seen,
    /// The day the board was last checked for that day's backup.
    backed_up: String,
}

impl Server {
    pub fn new(store: Store, access: Access) -> Self {
        Server { store, access, actor: "Agent".into(), seen: tools::Seen::new(), backed_up: String::new() }
    }

    /// Answers one message. `None` for notifications, which get no reply.
    pub fn handle(&mut self, message: &Value) -> Option<Value> {
        let id = message.get("id").cloned();
        let method = message.get("method").and_then(Value::as_str);
        let (Some(method), Some(id)) = (method, id.filter(|i| !i.is_null())) else {
            // A notification, or a reply to something we never asked: nothing to say.
            if method.is_none() && message.get("result").is_none() && message.get("error").is_none() {
                return Some(error(Value::Null, -32600, "not a JSON-RPC request"));
            }
            return None;
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let result = match method {
            "initialize" => Ok(self.initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": self.tools() })),
            "tools/call" => self.call(&params),
            _ => Err((-32601, format!("method not found: {method}"))),
        };
        Some(match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, text)) => error(id, code, &text),
        })
    }

    fn initialize(&mut self, params: &Value) -> Value {
        let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
        let version = VERSIONS.iter().find(|v| **v == asked).unwrap_or(&VERSIONS[0]);
        if let Some(info) = params.get("clientInfo") {
            let title = info.get("title").and_then(Value::as_str).filter(|t| !t.trim().is_empty());
            let name = info.get("name").and_then(Value::as_str).unwrap_or("");
            self.actor = title.map(str::to_string).unwrap_or_else(|| client_name(name));
        }
        json!({
            "protocolVersion": version,
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": { "name": "lane", "title": "Lane", "version": env!("CARGO_PKG_VERSION") },
            "instructions": format!("{INSTRUCTIONS}{}", self.access.note()),
        })
    }

    fn tools(&self) -> Vec<Value> {
        let mut all = tools::definitions();
        all.retain(|t| t["name"].as_str().is_some_and(|name| self.access.allows(name)));
        all
    }

    fn call(&mut self, params: &Value) -> Result<Value, (i64, String)> {
        let name = params.get("name").and_then(Value::as_str).ok_or((-32602, "tools/call needs a tool name".to_string()))?;
        if !tools::exists(name) {
            return Err((-32602, format!("unknown tool: {name}")));
        }
        if !self.access.allows(name) {
            return Err((-32602, format!("this connection isn't allowed to use {name}")));
        }
        let empty = json!({});
        let args = params.get("arguments").filter(|a| a.is_object()).unwrap_or(&empty);
        // Before an agent's first call of the day changes anything. A copy that can't be made is no
        // reason to turn the agent away: the app says so to the user.
        let today = dates::today();
        if self.backed_up != today && self.store.back_up_daily().unwrap_or(true) {
            self.backed_up = today;
        }
        // A tool that fails still answers: the agent reads why and can try again.
        Ok(match tools::run(&self.store, &self.actor, &mut self.seen, name, args) {
            Ok(value) => json!({ "content": [{ "type": "text", "text": value.to_string() }], "isError": false }),
            Err(why) => json!({ "content": [{ "type": "text", "text": why }], "isError": true }),
        })
    }
}

fn error(id: Value, code: i64, text: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": text } })
}

/// A readable name for a client from the identifier it sends: "claude-code" → "Claude Code".
fn client_name(name: &str) -> String {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return "Agent".into();
    }
    if lower.contains("claude-code") || lower == "claude code" {
        return "Claude Code".into();
    }
    if lower.starts_with("claude") {
        return "Claude".into();
    }
    if lower.starts_with("codex") {
        return "Codex".into();
    }
    // "my-agent_client" → "My Agent Client"
    name.trim()
        .split(['-', '_', ' '])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut cs = w.chars();
            cs.next().map(|f| f.to_uppercase().collect::<String>() + cs.as_str()).unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Serves until the input closes, which is how a client ends the session.
pub fn serve(store: Store, access: Access, input: impl BufRead, mut output: impl Write) -> io::Result<()> {
    let mut server = Server::new(store, access);
    for line in input.lines() {
        let line = line?;
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(line) {
            Ok(Value::Array(batch)) => {
                let replies: Vec<Value> = batch.iter().filter_map(|m| server.handle(m)).collect();
                (!replies.is_empty()).then_some(Value::Array(replies))
            }
            Ok(message) => server.handle(&message),
            Err(_) => Some(error(Value::Null, -32700, "parse error")),
        };
        if let Some(reply) = reply {
            // One message per line: serde_json writes no raw newlines inside a value.
            writeln!(output, "{reply}")?;
            output.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(server: &mut Server, name: &str, args: Value) -> (bool, String) {
        let reply = server.handle(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": args } })).unwrap();
        let result = &reply["result"];
        (result["isError"].as_bool().unwrap(), result["content"][0]["text"].as_str().unwrap().to_string())
    }

    fn ok(server: &mut Server, name: &str, args: Value) -> Value {
        let (failed, text) = call(server, name, args);
        assert!(!failed, "{name} failed: {text}");
        serde_json::from_str(&text).unwrap()
    }

    #[test]
    fn handshake_names_the_client() {
        let mut s = Server::new(Store::in_memory().unwrap(), Access::Full);
        let reply = s
            .handle(&json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": { "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": { "name": "claude-code", "version": "2.1" } } }))
            .unwrap();
        assert_eq!(reply["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(reply["result"]["serverInfo"]["name"], "lane");
        assert_eq!(s.actor, "Claude Code");
        assert!(s.handle(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).is_none());
        let tools = s.handle(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })).unwrap();
        let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert!(names.contains(&"create_item") && names.contains(&"update_item") && !names.contains(&"delete_item"));
        for t in tools["result"]["tools"].as_array().unwrap() {
            assert_eq!(t["inputSchema"]["type"], "object", "{}", t["name"]);
            assert!(tools::exists(t["name"].as_str().unwrap()));
        }
        let unknown = s.handle(&json!({ "jsonrpc": "2.0", "id": 3, "method": "resources/list" })).unwrap();
        assert_eq!(unknown["error"]["code"], -32601);
    }

    #[test]
    fn a_limited_client_gets_only_its_own_tools() {
        let args = |list: &[&str]| Access::from_args(&list.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        assert_eq!(args(&[]), Ok(Access::Full));
        assert_eq!(args(&["--read-only"]), Ok(Access::ReadOnly));
        assert_eq!(args(&["--read-and-add"]), Ok(Access::ReadAndAdd));
        for wrong in [&["--readonly"][..], &["--read-only", "--read-and-add"], &[""]] {
            assert!(args(wrong).is_err(), "{wrong:?}");
        }

        let everything: Vec<String> = tools::definitions().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
        for (access, count) in [(Access::Full, everything.len()), (Access::ReadAndAdd, 6), (Access::ReadOnly, 4)] {
            let store = Store::in_memory().unwrap();
            store.create_project("Web", None, None).unwrap();
            let mut s = Server::new(store, access);
            let listed = s.handle(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })).unwrap();
            let listed: Vec<&str> = listed["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
            assert_eq!(listed.len(), count, "{access:?}");
            // A tool that isn't listed is turned away as well, before it is given its arguments.
            for name in &everything {
                let reply = s.handle(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": name, "arguments": {} } })).unwrap();
                assert_eq!(reply["error"].is_null(), listed.contains(&name.as_str()), "{access:?} {name}");
            }
            for tool in s.tools() {
                let name = tool["name"].as_str().unwrap();
                assert_eq!(tool["annotations"]["readOnlyHint"], tools::READS.contains(&name), "{name}");
            }
        }

        let store = Store::in_memory().unwrap();
        store.create_project("Web", None, None).unwrap();
        let mut s = Server::new(store, Access::ReadAndAdd);
        assert_eq!(ok(&mut s, "create_item", json!({ "title": "New" }))["key"], "WEB-1");
        assert_eq!(ok(&mut s, "list_items", json!({}))["count"], 1);
    }

    #[test]
    fn an_agent_can_plan_and_move_work() {
        let mut s = Server::new(Store::in_memory().unwrap(), Access::Full);
        s.actor = "Claude Code".into();
        let p = ok(&mut s, "create_project", json!({ "name": "URL Shortener" }));
        assert_eq!(p["key"], "US");
        // With one project there is no need to name it.
        let made = ok(&mut s, "create_item", json!({ "title": "Test task from Claude", "description": "Check the **board**.", "priority": "medium" }));
        assert_eq!(made["key"], "US-1");
        assert_eq!(made["status"], "To Do");

        // Labels must exist first, and the error says what does.
        let (failed, why) = call(&mut s, "update_item", json!({ "key": "US-1", "labels": ["Backend"] }));
        assert!(failed && why.contains("create_label"), "{why}");
        ok(&mut s, "create_label", json!({ "name": "Backend", "colour": "blue" }));
        ok(&mut s, "create_module", json!({ "name": "MVP" }));

        let changed = ok(
            &mut s,
            "update_item",
            json!({ "key": "us-1", "priority": "high", "due": "2026-12-01", "status": "in review", "labels": ["backend"], "module": "mvp" }),
        );
        assert_eq!(changed["priority"], "high");
        assert_eq!(changed["due"], "2026-12-01");
        assert_eq!(changed["status"], "In Review");
        assert_eq!(changed["labels"], json!(["Backend"]));
        assert_eq!(changed["module"], "MVP");

        ok(&mut s, "add_comment", json!({ "key": "US-1", "body": "Ready for a look." }));
        let full = ok(&mut s, "get_item", json!({ "key": "US-1" }));
        assert_eq!(full["comments"][0]["author"], "Claude Code");
        assert!(full["history"].as_array().unwrap().iter().any(|h| h["what"].as_str().unwrap().contains("moved it from To Do to In Review")));

        let batch = ok(&mut s, "create_items", json!({ "items": [{ "title": "A", "status": "done" }, { "title": "B", "type": "bug" }] }));
        assert_eq!(batch["created"].as_array().unwrap().len(), 2);
        let open = ok(&mut s, "list_items", json!({ "include_done": false }));
        assert_eq!(open["count"], 2);

        // An icon comes from a picture file, and an empty path takes it away again.
        let file = std::env::temp_dir().join(format!("lane-icon-test-{}.svg", std::process::id()));
        std::fs::write(&file, r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><circle cx="4" cy="4" r="3" fill="#f0f"/></svg>"##).unwrap();
        let set = ok(&mut s, "set_project_icon", json!({ "path": file.to_string_lossy() }));
        std::fs::remove_file(&file).unwrap();
        assert_eq!(set["icon"], true);
        assert_eq!(ok(&mut s, "list_projects", json!({}))["projects"][0]["has_icon"], true);
        // A file that isn't there, one that isn't a picture and one on a server get the same answer.
        let text = std::env::temp_dir().join(format!("lane-icon-test-{}.txt", std::process::id()));
        std::fs::write(&text, "not a picture").unwrap();
        for path in ["C:/no/such/file.png", &text.to_string_lossy(), r"\\lane-test.invalid\share\icon.png"] {
            let (failed, why) = call(&mut s, "set_project_icon", json!({ "path": path }));
            assert!(failed && why == picture::UNUSABLE, "{path}: {why}");
        }
        std::fs::remove_file(&text).unwrap();
        assert_eq!(ok(&mut s, "list_projects", json!({}))["projects"][0]["has_icon"], true, "the old one stays");
        assert_eq!(ok(&mut s, "set_project_icon", json!({ "path": "" }))["icon"], false);
        let bugs = ok(&mut s, "list_items", json!({ "type": "bug" }));
        assert_eq!(bugs["items"][0]["title"], "B");

        ok(&mut s, "archive_item", json!({ "key": "US-1" }));
        assert_eq!(ok(&mut s, "list_items", json!({}))["count"], 2);
        assert_eq!(ok(&mut s, "list_items", json!({ "archived": true }))["count"], 1);
        ok(&mut s, "restore_item", json!({ "key": "US-1" }));
        assert_eq!(ok(&mut s, "search_items", json!({ "query": "claude test" }))["count"], 1);

        let listed = ok(&mut s, "list_projects", json!({}));
        assert_eq!(listed["projects"][0]["open_items"], 2);

        let (failed, why) = call(&mut s, "update_item", json!({ "key": "US-1", "status": "Shipping" }));
        assert!(failed && why.contains("In Progress"), "{why}");
        let (failed, _) = call(&mut s, "get_item", json!({ "key": "NOPE-4" }));
        assert!(failed);
    }

    #[test]
    fn with_several_projects_the_agent_has_to_say_which() {
        let mut s = Server::new(Store::in_memory().unwrap(), Access::Full);
        ok(&mut s, "create_project", json!({ "name": "Web" }));
        let other = ok(&mut s, "create_project", json!({ "name": "Api" }));
        // The one open in the app is no hint about what the agent means.
        let id = s.store.find_project("API").unwrap().unwrap().id;
        s.store.set_setting("current_project", &id.to_string()).unwrap();
        for (tool, args) in [
            ("create_item", json!({ "title": "Lost" })),
            ("create_items", json!({ "items": [{ "title": "Lost" }] })),
            ("list_items", json!({})),
            ("create_label", json!({ "name": "Lost" })),
            ("create_module", json!({ "name": "Lost" })),
            ("set_project_icon", json!({ "path": "" })),
        ] {
            let (failed, why) = call(&mut s, tool, args);
            assert!(failed && why.contains("WEB (Web), API (Api)"), "{tool}: {why}");
        }
        assert_eq!(ok(&mut s, "create_item", json!({ "project": other["key"], "title": "Found" }))["key"], "API-1");
    }

    #[test]
    fn a_description_edited_by_someone_else_is_not_replaced() {
        let mut s = Server::new(Store::in_memory().unwrap(), Access::Full);
        ok(&mut s, "create_project", json!({ "name": "Web" }));
        ok(&mut s, "create_item", json!({ "title": "A", "description": "First" }));
        // Its own text it can rewrite, again and again.
        ok(&mut s, "update_item", json!({ "key": "WEB-1", "description": "- [ ] One" }));
        ok(&mut s, "update_item", json!({ "key": "WEB-1", "append_description": "- [ ] Two" }));
        ok(&mut s, "update_item", json!({ "key": "WEB-1", "description": "- [ ] One\n- [ ] Two" }));

        let id = s.store.item_by_key("WEB-1").unwrap().id;
        let theirs = lane_core::ItemPatch { description: Some("- [ ] One\n- [ ] Two\n- [ ] Three".into()), ..Default::default() };
        s.store.update_item(id, theirs, "You").unwrap();
        let (failed, why) = call(&mut s, "update_item", json!({ "key": "WEB-1", "description": "Mine", "priority": "high" }));
        assert!(failed && why.contains("get_item"), "{why}");
        assert_eq!(s.store.item(id).unwrap().priority.name(), "none");
        // Ticking a box needs no reading, and leaves their line alone. It doesn't count as having read it.
        ok(&mut s, "update_item", json!({ "key": "WEB-1", "replace_in_description": { "from": "[ ] One", "to": "[x] One" } }));
        assert!(call(&mut s, "update_item", json!({ "key": "WEB-1", "description": "Mine" })).0);
        assert_eq!(ok(&mut s, "get_item", json!({ "key": "WEB-1" }))["description"], "- [x] One\n- [ ] Two\n- [ ] Three");
        ok(&mut s, "update_item", json!({ "key": "WEB-1", "description": "Mine" }));
        assert!(call(&mut s, "update_item", json!({ "key": "WEB-1", "description": "x", "append_description": "y" })).0);
    }

    #[test]
    fn serves_one_reply_per_line() {
        let input = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n\nnot json\n{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n";
        let mut out = Vec::new();
        serve(Store::in_memory().unwrap(), Access::Full, &input[..], &mut out).unwrap();
        let lines: Vec<Value> = String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["result"], json!({}));
        assert_eq!(lines[1]["error"]["code"], -32700);
    }
}
