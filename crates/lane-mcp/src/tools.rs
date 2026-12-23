//! The tools an agent gets, and what each does to the store.

use std::collections::HashMap;

use lane_core::{Error, Id, Item, ItemPatch, Kind, Label, Module, NewItem, Priority, Project, Status, StatusKind, Store, TextEdit, dates};
use serde_json::{Map, Value, json};

type Out = Result<Value, String>;

/// The description of each item as this agent last saw it, to tell when it is about to replace one
/// that has been edited since.
pub type Seen = HashMap<Id, String>;

const PROJECT_ARG: &str = "The project's key (WEB) or name. Needed whenever there is more than one project.";

fn schema(properties: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
}

/// The fields an item can be given, shared by create_item, create_items and update_item.
fn item_fields() -> Map<String, Value> {
    let fields = json!({
        "title": { "type": "string", "description": "Short and specific: what is to be done." },
        "description": { "type": "string", "description": "Details, in Markdown. Checklists (- [ ]) and code blocks are shown as such." },
        "status": { "type": "string", "description": "The column, by its name (\"In Review\") or by kind: backlog, todo, in_progress, in_review, done, cancelled." },
        "priority": { "type": "string", "enum": ["none", "low", "medium", "high", "urgent"] },
        "type": { "type": "string", "enum": ["task", "bug", "feature"] },
        "module": { "type": "string", "description": "Name of an existing module. An empty string takes the item out of its module." },
        "labels": { "type": "array", "items": { "type": "string" }, "description": "Names of existing labels. Replaces the item's labels." },
        "due": { "type": "string", "description": "Due date as YYYY-MM-DD. An empty string removes it." },
    });
    match fields {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

fn with(mut base: Map<String, Value>, extra: Value) -> Value {
    if let Value::Object(more) = extra {
        for (k, v) in more {
            base.insert(k, v);
        }
    }
    Value::Object(base)
}

fn tool(name: &str, title: &str, description: &str, input: Value, read_only: bool) -> Value {
    json!({
        "name": name,
        "title": title,
        "description": description,
        "inputSchema": input,
        "annotations": { "title": title, "readOnlyHint": read_only, "destructiveHint": false, "openWorldHint": false },
    })
}

pub fn definitions() -> Vec<Value> {
    let project = json!({ "type": "string", "description": PROJECT_ARG });
    let key = json!({ "type": "string", "description": "The item's key, such as WEB-12." });
    vec![
        tool(
            "list_projects",
            "List projects",
            "Every project with its key, columns (and how many items each holds), modules and labels. Start here.",
            schema(json!({}), &[]),
            true,
        ),
        tool(
            "list_items",
            "List items",
            "Items of one project, in board order, without their descriptions. Filter by column, label, module, priority, type or words in the title.",
            schema(
                json!({
                    "project": project,
                    "status": { "type": "string", "description": "Only this column: its name, or a kind such as in_progress." },
                    "label": { "type": "string", "description": "Only items with this label." },
                    "module": { "type": "string", "description": "Only items in this module." },
                    "priority": { "type": "string", "enum": ["none", "low", "medium", "high", "urgent"] },
                    "type": { "type": "string", "enum": ["task", "bug", "feature"] },
                    "query": { "type": "string", "description": "Only items whose key, title or description contains every one of these words." },
                    "include_done": { "type": "boolean", "description": "Include items in done and cancelled columns. Default true." },
                    "archived": { "type": "boolean", "description": "List the archived items instead of the ones on the board. Default false." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "description": "Default 100." },
                }),
                &[],
            ),
            true,
        ),
        tool(
            "get_item",
            "Read an item",
            "One item in full: description, comments and the history of what changed.",
            schema(json!({ "key": key }), &["key"]),
            true,
        ),
        tool(
            "search_items",
            "Search items",
            "Search every project for items whose key, title or description contains all the given words.",
            schema(
                json!({ "query": { "type": "string" }, "limit": { "type": "integer", "minimum": 1, "maximum": 100, "description": "Default 20." } }),
                &["query"],
            ),
            true,
        ),
        tool(
            "create_item",
            "Create an item",
            "Adds an item at the end of a column (the first to-do column unless a status is given). Returns it with its new key.",
            schema(with(item_fields(), json!({ "project": project })), &["title"]),
            false,
        ),
        tool(
            "create_items",
            "Create several items",
            "Adds several items to one project in one go, in the order given: all of them, or none when one has a mistake. Use it when breaking work down into tasks.",
            schema(
                json!({ "project": project, "items": { "type": "array", "minItems": 1, "maxItems": 50, "items": schema(Value::Object(item_fields()), &["title"]) } }),
                &["items"],
            ),
            false,
        ),
        tool(
            "update_item",
            "Update an item",
            "Changes any of an item's fields; fields left out stay as they are. Set status to move it to another column. Each change is recorded in the item's history.",
            schema(
                with(
                    item_fields(),
                    json!({
                        "key": key,
                        "add_labels": { "type": "array", "items": { "type": "string" }, "description": "Labels to add, keeping the others." },
                        "remove_labels": { "type": "array", "items": { "type": "string" }, "description": "Labels to take off." },
                        "description": { "type": "string", "description": "Replaces the whole description, in Markdown. Read the item first: a description that has changed since you read it isn't replaced. To add to it or tick a box, use append_description or replace_in_description instead." },
                        "append_description": { "type": "string", "description": "Markdown to add at the end of the description, keeping the rest." },
                        "replace_in_description": {
                            "type": "object",
                            "properties": { "from": { "type": "string", "description": "Text that is in the description exactly once." }, "to": { "type": "string" } },
                            "required": ["from", "to"],
                            "additionalProperties": false,
                            "description": "Replaces one passage of the description, keeping the rest. Tick a box with from \"- [ ] Write tests\" and to \"- [x] Write tests\"."
                        },
                    }),
                ),
                &["key"],
            ),
            false,
        ),
        tool(
            "add_comment",
            "Comment on an item",
            "Adds a comment under your name. Good for progress notes, findings and questions for the user.",
            schema(json!({ "key": key, "body": { "type": "string", "description": "Markdown." } }), &["key", "body"]),
            false,
        ),
        tool(
            "archive_item",
            "Archive an item",
            "Takes an item off the board. It keeps its history and can be restored.",
            schema(json!({ "key": key }), &["key"]),
            false,
        ),
        tool("restore_item", "Restore an item", "Puts an archived item back at the end of its column.", schema(json!({ "key": key }), &["key"]), false),
        tool(
            "create_project",
            "Create a project",
            "Creates a project with the columns To Do, In Progress, In Review and Done. Only when the user asks for a new project.",
            schema(
                json!({
                    "name": { "type": "string" },
                    "key": { "type": "string", "description": "1 to 8 letters or digits, such as WEB. Made from the name when left out." },
                    "description": { "type": "string" },
                    "colour": { "type": "string", "description": "fuchsia, violet, blue, teal, green, lime, amber, orange, red or grey." },
                }),
                &["name"],
            ),
            false,
        ),
        tool(
            "create_label",
            "Create a label",
            "Adds a label to a project. Returns the existing one when the name is taken.",
            schema(
                json!({ "project": project, "name": { "type": "string" }, "colour": { "type": "string", "description": "fuchsia, violet, blue, teal, green, lime, amber, orange, red or grey. Picked for you when left out." } }),
                &["name"],
            ),
            false,
        ),
        tool(
            "create_module",
            "Create a module",
            "Adds a module (a milestone, release or area) to a project. Returns the existing one when the name is taken.",
            schema(json!({ "project": project, "name": { "type": "string" } }), &["name"]),
            false,
        ),
        tool(
            "set_project_icon",
            "Set a project's icon",
            "Gives a project a picture for its tile in the app, from a picture file on this computer. Without one the tile shows the project's letters. Only when the user asks.",
            schema(
                json!({
                    "project": project,
                    "path": { "type": "string", "description": "Full path of a PNG, JPEG, ICO, BMP or SVG file, square for the best result. An empty string takes the picture away." },
                }),
                &["path"],
            ),
            false,
        ),
    ]
}

const NAMES: [&str; 14] = [
    "list_projects",
    "list_items",
    "get_item",
    "search_items",
    "create_item",
    "create_items",
    "update_item",
    "add_comment",
    "archive_item",
    "restore_item",
    "create_project",
    "create_label",
    "create_module",
    "set_project_icon",
];

/// The ones that leave the board as it is.
pub const READS: [&str; 4] = ["list_projects", "list_items", "get_item", "search_items"];
/// The ones that put new items on it.
pub const ADDS: [&str; 2] = ["create_item", "create_items"];

pub fn exists(name: &str) -> bool {
    NAMES.contains(&name)
}

fn text<'a>(args: &'a Value, name: &str) -> Option<&'a str> {
    args.get(name).and_then(Value::as_str)
}

fn need<'a>(args: &'a Value, name: &str) -> Result<&'a str, String> {
    text(args, name).map(str::trim).filter(|t| !t.is_empty()).ok_or_else(|| format!("\"{name}\" is required"))
}

fn names(args: &Value, name: &str) -> Result<Option<Vec<String>>, String> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(list)) => list
            .iter()
            .map(|v| v.as_str().map(|s| s.trim().to_string()).ok_or_else(|| format!("\"{name}\" is a list of names")))
            .collect::<Result<Vec<_>, _>>()
            .map(Some),
        // A single name instead of a list of one is what was meant.
        Some(Value::String(one)) => Ok(Some(vec![one.trim().to_string()])),
        Some(_) => Err(format!("\"{name}\" is a list of names")),
    }
}

fn fail(e: lane_core::Error) -> String {
    e.to_string()
}

/// Everything about one project that tools look names up in.
struct Scope {
    project: Project,
    statuses: Vec<Status>,
    modules: Vec<Module>,
    labels: Vec<Label>,
}

impl Scope {
    fn load(store: &Store, project: Project) -> Result<Self, String> {
        Ok(Scope {
            statuses: store.statuses(project.id).map_err(fail)?,
            modules: store.modules(project.id).map_err(fail)?,
            labels: store.labels(project.id).map_err(fail)?,
            project,
        })
    }

    /// The project a tool call is about: the one it names, or the only one there is. Never a guess:
    /// work filed on the wrong board is hard to notice.
    fn pick(store: &Store, args: &Value) -> Result<Self, String> {
        let all = store.projects().map_err(fail)?;
        let listing = || all.iter().map(|p| format!("{} ({})", p.key, p.name)).collect::<Vec<_>>().join(", ");
        let project = match text(args, "project").map(str::trim).filter(|t| !t.is_empty()) {
            Some(wanted) => store
                .find_project(wanted)
                .map_err(fail)?
                .ok_or_else(|| format!("no project called \"{wanted}\". Projects: {}", if all.is_empty() { "none yet".into() } else { listing() }))?,
            None => match all.len() {
                0 => return Err("there are no projects yet. Create one with create_project.".into()),
                1 => all[0].clone(),
                _ => return Err(format!("say which project this is about, with \"project\". Projects: {}", listing())),
            },
        };
        Self::load(store, project)
    }

    fn of_item(store: &Store, item: &Item) -> Result<Self, String> {
        Self::load(store, store.project(item.project_id).map_err(fail)?)
    }

    fn status(&self, wanted: &str) -> Result<&Status, String> {
        let w = wanted.trim();
        self.statuses
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(w))
            .or_else(|| StatusKind::parse(w).and_then(|kind| self.statuses.iter().find(|s| s.kind == kind)))
            .ok_or_else(|| {
                format!("{} has no column \"{w}\". Columns: {}", self.project.key, self.statuses.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", "))
            })
    }

    fn module(&self, wanted: &str) -> Result<&Module, String> {
        let w = wanted.trim();
        self.modules.iter().find(|m| m.name.eq_ignore_ascii_case(w)).ok_or_else(|| {
            let have =
                if self.modules.is_empty() { "none yet".to_string() } else { self.modules.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", ") };
            format!(
                "{} has no module \"{w}\". Modules: {have}. Use an existing one, or create it first with create_module if the user wants a new one.",
                self.project.key
            )
        })
    }

    fn label(&self, wanted: &str) -> Result<&Label, String> {
        let w = wanted.trim();
        self.labels.iter().find(|l| l.name.eq_ignore_ascii_case(w)).ok_or_else(|| {
            let have = if self.labels.is_empty() { "none yet".to_string() } else { self.labels.iter().map(|l| l.name.as_str()).collect::<Vec<_>>().join(", ") };
            format!(
                "{} has no label \"{w}\". Labels: {have}. Use an existing one, or create it first with create_label if the user wants a new one.",
                self.project.key
            )
        })
    }

    fn label_ids(&self, wanted: &[String]) -> Result<Vec<Id>, String> {
        wanted.iter().filter(|w| !w.is_empty()).map(|w| self.label(w).map(|l| l.id)).collect()
    }

    /// An item the way lists show it.
    fn brief(&self, item: &Item) -> Value {
        let status = self.statuses.iter().find(|s| s.id == item.status_id);
        let mut out = json!({
            "key": item.key,
            "title": item.title,
            "status": status.map(|s| s.name.as_str()).unwrap_or(""),
            "priority": item.priority.name(),
            "type": item.kind.name(),
        });
        let o = out.as_object_mut().expect("an object");
        if let Some(m) = item.module_id.and_then(|id| self.modules.iter().find(|m| m.id == id)) {
            o.insert("module".into(), json!(m.name));
        }
        let labels: Vec<&str> = item.labels.iter().filter_map(|id| self.labels.iter().find(|l| l.id == *id)).map(|l| l.name.as_str()).collect();
        if !labels.is_empty() {
            o.insert("labels".into(), json!(labels));
        }
        if let Some(due) = &item.due {
            o.insert("due".into(), json!(due));
        }
        if item.comments > 0 {
            o.insert("comment_count".into(), json!(item.comments));
        }
        if item.archived {
            o.insert("archived".into(), json!(true));
        }
        out
    }

    fn full(&self, store: &Store, item: &Item) -> Out {
        let mut out = self.brief(item);
        let o = out.as_object_mut().expect("an object");
        o.remove("comment_count");
        o.insert("project".into(), json!(self.project.name));
        o.insert("description".into(), json!(item.description));
        o.insert("created".into(), json!(dates::date_time(item.created_at)));
        o.insert("updated".into(), json!(dates::date_time(item.updated_at)));
        if let Some(done) = item.completed_at {
            o.insert("completed".into(), json!(dates::date_time(done)));
        }
        let comments: Vec<Value> = store
            .comments(item.id)
            .map_err(fail)?
            .iter()
            .map(|c| json!({ "author": c.author, "at": dates::date_time(c.created_at), "body": c.body }))
            .collect();
        o.insert("comments".into(), json!(comments));
        let history: Vec<Value> = store
            .item_activity(item.id)
            .map_err(fail)?
            .iter()
            .map(|a| json!({ "at": dates::date_time(a.created_at), "who": a.actor, "what": a.text }))
            .collect();
        o.insert("history".into(), json!(history));
        Ok(out)
    }
}

/// The fields of `args` as a new item for this project.
fn new_item(scope: &Scope, args: &Value) -> Result<NewItem, String> {
    let labels = match names(args, "labels")? {
        Some(l) => scope.label_ids(&l)?,
        None => Vec::new(),
    };
    Ok(NewItem {
        project_id: scope.project.id,
        title: need(args, "title")?.to_string(),
        description: text(args, "description").unwrap_or("").to_string(),
        status_id: text(args, "status").filter(|s| !s.trim().is_empty()).map(|s| scope.status(s).map(|s| s.id)).transpose()?,
        priority: text(args, "priority")
            .map(|p| Priority::parse(p).ok_or_else(|| format!("unknown priority \"{p}\": use none, low, medium, high or urgent")))
            .transpose()?,
        kind: text(args, "type").map(|k| Kind::parse(k).ok_or_else(|| format!("unknown type \"{k}\": use task, bug or feature"))).transpose()?,
        module_id: text(args, "module").filter(|m| !m.trim().is_empty()).map(|m| scope.module(m).map(|m| m.id)).transpose()?,
        due: text(args, "due").map(str::to_string),
        labels,
    })
}

pub fn run(store: &Store, actor: &str, seen: &mut Seen, name: &str, args: &Value) -> Out {
    match name {
        "list_projects" => {
            let mut projects = Vec::new();
            for p in store.projects().map_err(fail)? {
                let scope = Scope::load(store, p)?;
                // Counted by the database: reading every item, with its description and labels,
                // only to count them is most of this call's work on a large board.
                let counts = store.item_counts(scope.project.id).map_err(fail)?;
                let held = |s: &Status| counts.iter().find(|(id, _)| *id == s.id).map_or(0, |(_, n)| *n);
                let columns: Vec<Value> = scope.statuses.iter().map(|s| json!({ "name": s.name, "kind": s.kind.name(), "items": held(s) })).collect();
                let open: i64 = scope.statuses.iter().filter(|s| !s.kind.is_closed()).map(held).sum();
                projects.push(json!({
                    "key": scope.project.key,
                    "name": scope.project.name,
                    "description": scope.project.description,
                    "open_items": open,
                    "has_icon": scope.project.icon.is_some(),
                    "columns": columns,
                    "modules": scope.modules.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(),
                    "labels": scope.labels.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(),
                }));
            }
            Ok(json!({ "projects": projects }))
        }
        "list_items" => {
            let scope = Scope::pick(store, args)?;
            let status = text(args, "status").filter(|s| !s.trim().is_empty()).map(|s| scope.status(s).map(|s| s.id)).transpose()?;
            let label = text(args, "label").filter(|s| !s.trim().is_empty()).map(|l| scope.label(l).map(|l| l.id)).transpose()?;
            let module = text(args, "module").filter(|s| !s.trim().is_empty()).map(|m| scope.module(m).map(|m| m.id)).transpose()?;
            let priority = text(args, "priority").map(|p| Priority::parse(p).ok_or_else(|| format!("unknown priority \"{p}\""))).transpose()?;
            let kind = text(args, "type").map(|k| Kind::parse(k).ok_or_else(|| format!("unknown type \"{k}\""))).transpose()?;
            let words: Vec<String> = text(args, "query").unwrap_or("").split_whitespace().map(str::to_lowercase).collect();
            let include_done = args.get("include_done").and_then(Value::as_bool).unwrap_or(true);
            let archived = args.get("archived").and_then(Value::as_bool).unwrap_or(false);
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(100).clamp(1, 500) as usize;
            let mut items = store.items(scope.project.id, archived).map_err(fail)?;
            items.retain(|i| {
                let column = scope.statuses.iter().find(|s| s.id == i.status_id);
                status.is_none_or(|s| i.status_id == s)
                    && label.is_none_or(|l| i.labels.contains(&l))
                    && module.is_none_or(|m| i.module_id == Some(m))
                    && priority.is_none_or(|p| i.priority == p)
                    && kind.is_none_or(|k| i.kind == k)
                    && (include_done || column.is_none_or(|s| !s.kind.is_closed()))
                    && words.iter().all(|w| i.title.to_lowercase().contains(w) || i.key.to_lowercase().contains(w) || i.description.to_lowercase().contains(w))
            });
            // Column by column, the way the board reads.
            let order = |i: &Item| scope.statuses.iter().position(|s| s.id == i.status_id).unwrap_or(usize::MAX);
            items.sort_by(|a, b| order(a).cmp(&order(b)).then(a.position.total_cmp(&b.position)));
            let total = items.len();
            let shown: Vec<Value> = items.iter().take(limit).map(|i| scope.brief(i)).collect();
            let mut out = json!({ "project": scope.project.key, "count": total, "items": shown });
            if total > limit {
                out["note"] = json!(format!("showing the first {limit} of {total}; narrow the filters or raise limit"));
            }
            Ok(out)
        }
        "get_item" => {
            let item = store.item_by_key(need(args, "key")?).map_err(fail)?;
            let full = Scope::of_item(store, &item)?.full(store, &item)?;
            seen.insert(item.id, item.description);
            Ok(full)
        }
        "search_items" => {
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(20).clamp(1, 100) as usize;
            let items = store.search(need(args, "query")?, limit).map_err(fail)?;
            let mut scopes: Vec<Scope> = Vec::new();
            let mut found = Vec::new();
            for item in &items {
                let at = match scopes.iter().position(|s| s.project.id == item.project_id) {
                    Some(at) => at,
                    None => {
                        scopes.push(Scope::of_item(store, item)?);
                        scopes.len() - 1
                    }
                };
                found.push(scopes[at].brief(item));
            }
            Ok(json!({ "count": found.len(), "items": found }))
        }
        "create_item" => {
            let scope = Scope::pick(store, args)?;
            let item = store.create_item(new_item(&scope, args)?, actor).map_err(fail)?;
            let brief = scope.brief(&item);
            seen.insert(item.id, item.description);
            Ok(brief)
        }
        "create_items" => {
            let scope = Scope::pick(store, args)?;
            let list = args.get("items").and_then(Value::as_array).filter(|l| !l.is_empty()).ok_or("\"items\" is a list of at least one item")?;
            if list.len() > 50 {
                return Err("50 items at most in one call".into());
            }
            let drafts =
                list.iter().enumerate().map(|(n, one)| new_item(&scope, one).map_err(|e| format!("item {}: {e}", n + 1))).collect::<Result<Vec<_>, _>>()?;
            let items = store.create_items(drafts, actor).map_err(fail)?;
            let created: Vec<Value> = items.iter().map(|i| scope.brief(i)).collect();
            seen.extend(items.into_iter().map(|i| (i.id, i.description)));
            Ok(json!({ "project": scope.project.key, "created": created }))
        }
        "update_item" => {
            let item = store.item_by_key(need(args, "key")?).map_err(fail)?;
            let scope = Scope::of_item(store, &item)?;
            let ids = |field: &str| -> Result<Option<Vec<Id>>, String> { names(args, field)?.map(|l| scope.label_ids(&l)).transpose() };
            let description = text(args, "description").map(str::to_string);
            let edit = match (text(args, "append_description").filter(|t| !t.trim().is_empty()), args.get("replace_in_description").filter(|r| r.is_object())) {
                (Some(_), Some(_)) => return Err("give append_description or replace_in_description, not both".into()),
                (Some(more), None) => Some(TextEdit::Append(more.to_string())),
                (None, Some(swap)) => Some(TextEdit::Replace {
                    from: text(swap, "from").ok_or("\"from\" is required")?.to_string(),
                    to: text(swap, "to").ok_or("\"to\" is required")?.to_string(),
                }),
                (None, None) => None,
            };
            let known = seen.get(&item.id).cloned();
            let patch = ItemPatch {
                title: text(args, "title").map(str::to_string),
                // An agent that hasn't read the item may only fill in an empty description.
                description_was: description.is_some().then(|| known.clone().unwrap_or_default()),
                description: description.clone(),
                edit: edit.clone(),
                status_id: text(args, "status").filter(|s| !s.trim().is_empty()).map(|s| scope.status(s).map(|s| s.id)).transpose()?,
                priority: text(args, "priority")
                    .map(|p| Priority::parse(p).ok_or_else(|| format!("unknown priority \"{p}\": use none, low, medium, high or urgent")))
                    .transpose()?,
                kind: text(args, "type").map(|k| Kind::parse(k).ok_or_else(|| format!("unknown type \"{k}\": use task, bug or feature"))).transpose()?,
                module_id: text(args, "module").map(|m| if m.trim().is_empty() { Ok(None) } else { scope.module(m).map(|m| Some(m.id)) }).transpose()?,
                due: text(args, "due").map(|d| Some(d.to_string()).filter(|d| !d.trim().is_empty())),
                labels: ids("labels")?,
                add_labels: ids("add_labels")?.unwrap_or_default(),
                remove_labels: ids("remove_labels")?.unwrap_or_default(),
            };
            let item = store.update_item(item.id, patch, actor).map_err(|e| match e {
                Error::Stale => format!(
                    "nothing was changed: {} has a description that you haven't read, or that was edited since you read it. Read it with get_item and send the whole new text, or change part of it with append_description or replace_in_description.",
                    item.key
                ),
                e => fail(e),
            })?;
            // What the agent now knows the description to say. Not when someone else's edit is in it.
            let expected = match (&edit, known) {
                (Some(edit), Some(known)) => edit.apply(&known).ok(),
                _ => description,
            };
            if expected.is_some_and(|t| t.trim() == item.description) {
                seen.insert(item.id, item.description.clone());
            }
            Ok(scope.brief(&item))
        }
        "add_comment" => {
            let item = store.item_by_key(need(args, "key")?).map_err(fail)?;
            let comment = store.add_comment(item.id, actor, need(args, "body")?).map_err(fail)?;
            Ok(json!({ "key": item.key, "author": comment.author, "at": dates::date_time(comment.created_at), "body": comment.body }))
        }
        "archive_item" | "restore_item" => {
            let item = store.item_by_key(need(args, "key")?).map_err(fail)?;
            let item = store.set_archived(item.id, name == "archive_item", actor).map_err(fail)?;
            Ok(Scope::of_item(store, &item)?.brief(&item))
        }
        "create_project" => {
            let p = store.create_project(need(args, "name")?, text(args, "key"), text(args, "colour")).map_err(fail)?;
            let p = match text(args, "description") {
                Some(d) => store.update_project(p.id, None, None, Some(d), None).map_err(fail)?,
                None => p,
            };
            let scope = Scope::load(store, p)?;
            Ok(json!({ "key": scope.project.key, "name": scope.project.name, "columns": scope.statuses.iter().map(|s| s.name.as_str()).collect::<Vec<_>>() }))
        }
        "create_label" => {
            let scope = Scope::pick(store, args)?;
            let label = store.create_label(scope.project.id, need(args, "name")?, text(args, "colour")).map_err(fail)?;
            Ok(json!({ "project": scope.project.key, "label": label.name, "colour": label.colour }))
        }
        "create_module" => {
            let scope = Scope::pick(store, args)?;
            let module = store.create_module(scope.project.id, need(args, "name")?).map_err(fail)?;
            Ok(json!({ "project": scope.project.key, "module": module.name }))
        }
        "set_project_icon" => {
            let scope = Scope::pick(store, args)?;
            // Unlike other fields, an empty path means something: no picture.
            let path = args.get("path").and_then(Value::as_str).ok_or("\"path\" is required")?.trim();
            let picture = if path.is_empty() {
                None
            } else {
                let size = std::fs::metadata(path).map_err(|e| format!("can't read {path}: {e}"))?.len();
                if size > lane_core::icon::MAX_FILE {
                    return Err(format!("{path} is too large for an icon"));
                }
                Some(std::fs::read(path).map_err(|e| format!("can't read {path}: {e}"))?)
            };
            let p = store.set_project_icon(scope.project.id, picture.as_deref()).map_err(fail)?;
            Ok(json!({ "project": p.key, "name": p.name, "icon": p.icon.is_some() }))
        }
        _ => Err(format!("unknown tool: {name}")),
    }
}
