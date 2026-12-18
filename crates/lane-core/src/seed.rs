//! The project a new copy of Lane opens with: a handful of items that show what the app does,
//! each one something to try.

use crate::dates;
use crate::model::*;
use crate::store::{Result, Store};

const ACTOR: &str = "Lane";

impl Store {
    /// Creates the starter project the first time the app runs with an empty file. Returns its
    /// id when it did.
    pub fn seed_first_run(&self) -> Result<Option<Id>> {
        if self.setting("seeded").is_some() || !self.projects()?.is_empty() {
            return Ok(None);
        }
        self.set_setting("seeded", "1")?;
        let p = self.create_project("Getting started", Some("GO"), None)?;
        self.update_project(p.id, None, None, Some("A few things to try. Delete this project when you have your own."), None)?;
        let cols = self.statuses(p.id)?;
        let (todo, doing, review, done) = (cols[0].id, cols[1].id, cols[2].id, cols[3].id);
        let basics = self.create_module(p.id, "Basics")?.id;
        let agents = self.create_module(p.id, "Agents")?.id;
        let board = self.create_label(p.id, "Board", None)?.id;
        let keys = self.create_label(p.id, "Keyboard", None)?.id;
        let mcp = self.create_label(p.id, "MCP", None)?.id;
        let today = dates::today();

        let add =
            |title: &str, status: Id, priority: Priority, kind: Kind, module: Option<Id>, labels: &[Id], due: Option<i64>, description: &str| -> Result<Item> {
                self.create_item(
                    NewItem {
                        project_id: p.id,
                        title: title.into(),
                        description: description.into(),
                        status_id: Some(status),
                        priority: Some(priority),
                        kind: Some(kind),
                        module_id: module,
                        due: due.map(|d| dates::add_days(&today, d)),
                        labels: labels.to_vec(),
                    },
                    ACTOR,
                )
            };

        add(
            "Drag this card to In Progress",
            todo,
            Priority::Medium,
            Kind::Task,
            Some(basics),
            &[board],
            None,
            "Cards move between columns by dragging. Drop one between two others to reorder a column.\n\nRight-click a card for the same moves without the mouse travel.",
        )?;
        add(
            "Press C to create an item",
            todo,
            Priority::High,
            Kind::Task,
            Some(basics),
            &[keys],
            Some(1),
            "## Shortcuts\n\n- `C` new item\n- `Ctrl+K` search everything and run commands\n- `Ctrl+1` to `Ctrl+9` switch project\n- `Ctrl+B` hide the sidebar\n- `Esc` close what is open",
        )?;
        add(
            "Connect Claude or another agent",
            todo,
            Priority::High,
            Kind::Feature,
            Some(agents),
            &[mcp],
            Some(3),
            "Lane has an MCP server built in, so an agent working on your code can read the board, create items, move them and comment.\n\nOpen **Settings** and copy the command under *Connect an agent*. Then ask the agent something like:\n\n```\nAdd a bug to the Getting started project: the login button does nothing on mobile.\n```\n\nThe card appears here within a second.",
        )?;
        add(
            "Write a description in Markdown",
            doing,
            Priority::Low,
            Kind::Task,
            Some(basics),
            &[],
            None,
            "# Headings\n\nParagraphs, **bold** and `code`.\n\n- Lists\n- [x] Checklists, ticked\n- [ ] and not\n\n> Quotes\n\n```\ncode blocks\n```\n\nClick the text to edit it. Click away and it is drawn again.",
        )?;
        add("Click a label in the sidebar to filter the board", doing, Priority::None, Kind::Task, Some(basics), &[board], None, "")?;
        add(
            "Every change is kept in the item's history",
            review,
            Priority::Medium,
            Kind::Feature,
            Some(agents),
            &[mcp],
            None,
            "Who moved it, who changed the due date, what an agent did while you were away. Open any item and look under History.",
        )?;
        add(
            "Give each project its own colour",
            review,
            Priority::Low,
            Kind::Task,
            Some(basics),
            &[],
            None,
            "Click the project's name at the top of the sidebar, then Colour.",
        )?;
        add("Install Lane", done, Priority::None, Kind::Task, Some(basics), &[], None, "")?;
        add("Cards with a past due date turn red", done, Priority::None, Kind::Bug, None, &[board], Some(-2), "")?;
        Ok(Some(p.id))
    }
}
