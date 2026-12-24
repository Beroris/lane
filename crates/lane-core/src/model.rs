//! What Lane stores.

use crate::store::{Result, invalid};

pub type Id = i64;

#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    pub id: Id,
    pub name: String,
    /// The prefix of its items' keys: "WEB" gives WEB-1, WEB-2…
    pub key: String,
    pub description: String,
    /// Its colour in the interface, as "#rrggbb".
    pub colour: String,
    pub created_at: i64,
    /// The size in bytes of the picture chosen for it. Without one its tile shows letters. The
    /// picture itself comes from `Store::icons`.
    pub icon: Option<i64>,
}

/// What a column means, whatever it is called. Decides its icon and what counts as done.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum StatusKind {
    Backlog,
    Todo,
    Started,
    Review,
    Done,
    Cancelled,
}

impl StatusKind {
    pub const ALL: [StatusKind; 6] = [StatusKind::Backlog, StatusKind::Todo, StatusKind::Started, StatusKind::Review, StatusKind::Done, StatusKind::Cancelled];

    pub fn from_i64(v: i64) -> Self {
        match v {
            0 => StatusKind::Backlog,
            2 => StatusKind::Started,
            3 => StatusKind::Review,
            4 => StatusKind::Done,
            5 => StatusKind::Cancelled,
            _ => StatusKind::Todo,
        }
    }

    pub fn as_i64(self) -> i64 {
        self as i64
    }

    /// The name agents and files use.
    pub fn name(self) -> &'static str {
        match self {
            StatusKind::Backlog => "backlog",
            StatusKind::Todo => "todo",
            StatusKind::Started => "in_progress",
            StatusKind::Review => "in_review",
            StatusKind::Done => "done",
            StatusKind::Cancelled => "cancelled",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            StatusKind::Backlog => "Backlog",
            StatusKind::Todo => "To do",
            StatusKind::Started => "In progress",
            StatusKind::Review => "In review",
            StatusKind::Done => "Done",
            StatusKind::Cancelled => "Cancelled",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let t: String = text.trim().to_ascii_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        Some(match t.as_str() {
            "backlog" => StatusKind::Backlog,
            "todo" | "unstarted" | "open" => StatusKind::Todo,
            "inprogress" | "started" | "doing" | "active" => StatusKind::Started,
            "inreview" | "review" => StatusKind::Review,
            "done" | "completed" | "complete" | "closed" => StatusKind::Done,
            "cancelled" | "canceled" => StatusKind::Cancelled,
            _ => return None,
        })
    }

    /// Finished one way or the other: no longer work to do.
    pub fn is_closed(self) -> bool {
        matches!(self, StatusKind::Done | StatusKind::Cancelled)
    }
}

/// A column of the board.
#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub id: Id,
    pub project_id: Id,
    pub name: String,
    pub kind: StatusKind,
    pub position: f64,
}

/// A slice of the project that items can belong to, one each: a milestone, a release, an area.
#[derive(Clone, Debug, PartialEq)]
pub struct Module {
    pub id: Id,
    pub project_id: Id,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Label {
    pub id: Id,
    pub project_id: Id,
    pub name: String,
    pub colour: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Priority {
    None,
    Urgent,
    High,
    Medium,
    Low,
}

impl Priority {
    pub const ALL: [Priority; 5] = [Priority::None, Priority::Urgent, Priority::High, Priority::Medium, Priority::Low];

    pub fn from_i64(v: i64) -> Self {
        match v {
            1 => Priority::Urgent,
            2 => Priority::High,
            3 => Priority::Medium,
            4 => Priority::Low,
            _ => Priority::None,
        }
    }

    pub fn as_i64(self) -> i64 {
        self as i64
    }

    pub fn name(self) -> &'static str {
        match self {
            Priority::None => "none",
            Priority::Urgent => "urgent",
            Priority::High => "high",
            Priority::Medium => "medium",
            Priority::Low => "low",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Priority::None => "No priority",
            Priority::Urgent => "Urgent",
            Priority::High => "High",
            Priority::Medium => "Medium",
            Priority::Low => "Low",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Some(match text.trim().to_ascii_lowercase().as_str() {
            "" | "none" | "no priority" | "0" => Priority::None,
            "urgent" | "critical" | "1" => Priority::Urgent,
            "high" | "2" => Priority::High,
            "medium" | "normal" | "3" => Priority::Medium,
            "low" | "4" => Priority::Low,
            _ => return None,
        })
    }

    /// For sorting: urgent first, no priority last.
    pub fn rank(self) -> i64 {
        match self {
            Priority::None => 5,
            p => p.as_i64(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Task,
    Bug,
    Feature,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::Task, Kind::Bug, Kind::Feature];

    pub fn from_i64(v: i64) -> Self {
        match v {
            1 => Kind::Bug,
            2 => Kind::Feature,
            _ => Kind::Task,
        }
    }

    pub fn as_i64(self) -> i64 {
        self as i64
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Task => "task",
            Kind::Bug => "bug",
            Kind::Feature => "feature",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::Task => "Task",
            Kind::Bug => "Bug",
            Kind::Feature => "Feature",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Some(match text.trim().to_ascii_lowercase().as_str() {
            "task" | "0" => Kind::Task,
            "bug" | "1" => Kind::Bug,
            "feature" | "2" => Kind::Feature,
            _ => return None,
        })
    }
}

/// One piece of work.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: Id,
    pub project_id: Id,
    pub number: i64,
    /// "WEB-12": the project's key and the item's number.
    pub key: String,
    pub title: String,
    /// Markdown.
    pub description: String,
    pub status_id: Id,
    pub priority: Priority,
    pub kind: Kind,
    pub module_id: Option<Id>,
    /// "YYYY-MM-DD".
    pub due: Option<String>,
    /// Its place in its column: lower is higher up.
    pub position: f64,
    pub created_at: i64,
    pub updated_at: i64,
    pub completed_at: Option<i64>,
    pub archived: bool,
    pub labels: Vec<Id>,
    pub comments: i64,
}

#[derive(Clone, Debug, Default)]
pub struct NewItem {
    pub project_id: Id,
    pub title: String,
    pub description: String,
    /// The project's first "to do" column when not given.
    pub status_id: Option<Id>,
    pub priority: Option<Priority>,
    pub kind: Option<Kind>,
    pub module_id: Option<Id>,
    pub due: Option<String>,
    pub labels: Vec<Id>,
}

/// A change to part of a description, made to whatever it says at that moment.
#[derive(Clone, Debug, PartialEq)]
pub enum TextEdit {
    /// Adds text at the end, as a paragraph of its own.
    Append(String),
    /// Replaces one passage. It has to be there exactly once.
    Replace { from: String, to: String },
}

impl TextEdit {
    pub fn apply(&self, text: &str) -> Result<String> {
        match self {
            TextEdit::Append(more) if text.is_empty() => Ok(more.trim().to_string()),
            TextEdit::Append(more) => Ok(format!("{text}\n\n{}", more.trim())),
            TextEdit::Replace { from, to } => match text.matches(from.as_str()).count() {
                _ if from.is_empty() => invalid("say which text to replace"),
                0 => invalid("the text to replace isn't in the description"),
                1 => Ok(text.replacen(from.as_str(), to, 1)),
                n => invalid(format!("the text to replace is in the description {n} times: give more of it, so that only one place matches")),
            },
        }
    }
}

/// The fields of an item to change. `None` leaves a field as it is.
#[derive(Clone, Debug, Default)]
pub struct ItemPatch {
    pub title: Option<String>,
    pub description: Option<String>,
    pub status_id: Option<Id>,
    pub priority: Option<Priority>,
    pub kind: Option<Kind>,
    pub module_id: Option<Option<Id>>,
    pub due: Option<Option<String>>,
    /// Replaces all of its labels.
    pub labels: Option<Vec<Id>>,
    /// Added to the labels it has, or to `labels`.
    pub add_labels: Vec<Id>,
    /// Taken off after that.
    pub remove_labels: Vec<Id>,
    /// Changes part of the description, instead of `description`.
    pub edit: Option<TextEdit>,
    /// The description the new one was written from. If it says something else by now, nothing is
    /// changed and the answer is `Error::Stale`.
    pub description_was: Option<String>,
}

/// The label that says an item needs the user, whatever column it is in. Each project has its own
/// label of this name, or none.
pub const WAITING_LABEL: &str = "Waiting on me";

impl Label {
    pub fn is_waiting(&self) -> bool {
        self.name.trim().eq_ignore_ascii_case(WAITING_LABEL)
    }
}

/// What an item in the inbox wants from the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    /// An answer before it can go on.
    Decision,
    /// A look at finished work.
    Review,
}

impl Ask {
    /// From the column an item is in, and whether it has the [`WAITING_LABEL`].
    pub fn of(column: StatusKind, waiting: bool) -> Option<Ask> {
        match column {
            StatusKind::Review => Some(Ask::Review),
            _ if waiting && !column.is_closed() => Some(Ask::Decision),
            _ => None,
        }
    }
}

/// An item waiting on the user. Its `labels` are left empty.
#[derive(Clone, Debug, PartialEq)]
pub struct InboxItem {
    pub item: Item,
    pub ask: Ask,
    /// The name of its column.
    pub status: String,
    /// When it came to its column or got the label.
    pub since: i64,
}

/// An approval, with the item before and after it, so that it can be undone.
#[derive(Clone, Debug)]
pub struct Approval {
    pub before: Item,
    pub after: Item,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Comment {
    pub id: Id,
    pub item_id: Id,
    pub author: String,
    pub body: String,
    pub created_at: i64,
}

/// One thing that happened: who did what to which item.
#[derive(Clone, Debug, PartialEq)]
pub struct Activity {
    pub id: Id,
    pub project_id: Id,
    /// Gone when the item has since been deleted; its key and title stay.
    pub item_id: Option<Id>,
    pub item_key: String,
    pub item_title: String,
    pub actor: String,
    /// What they did, to follow the actor's name: "moved it to In review".
    pub text: String,
    pub created_at: i64,
    /// It replaced a description, which is kept: see `Store::replaced_text`.
    pub keeps_text: bool,
}
