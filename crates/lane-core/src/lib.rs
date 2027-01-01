//! Lane's data layer: projects, their columns, work items, labels, modules, comments and the
//! history of what changed, all in one SQLite file. The app and the MCP server both go through
//! [`Store`], so every change follows the same rules whoever makes it.

mod backup;
pub mod dates;
pub mod icon;
pub mod link;
mod model;
pub mod report;
mod seed;
mod store;
mod sync;
#[cfg(test)]
mod sync_tests;

pub use backup::Backup;
pub use model::*;
pub use store::{Error, Result, Store};
pub use sync::{Restored, SyncState};

/// Colours a project or label can take, as `(name, hex)`. Chosen to read on dark and light.
pub const COLOURS: [(&str, &str); 10] = [
    ("Fuchsia", "#e879f9"),
    ("Violet", "#a78bfa"),
    ("Blue", "#60a5fa"),
    ("Teal", "#2dd4bf"),
    ("Green", "#4ade80"),
    ("Lime", "#a3e635"),
    ("Amber", "#fbbf24"),
    ("Orange", "#fb923c"),
    ("Red", "#f87171"),
    ("Grey", "#a3a3a3"),
];

/// The hex for a colour given by name ("blue") or already as hex ("#60a5fa"). `None` if neither.
pub fn colour_hex(input: &str) -> Option<String> {
    let t = input.trim();
    if let Some((_, hex)) = COLOURS.iter().find(|(name, _)| name.eq_ignore_ascii_case(t)) {
        return Some((*hex).to_string());
    }
    let digits = t.strip_prefix('#')?;
    (digits.len() == 6 && digits.chars().all(|c| c.is_ascii_hexdigit())).then(|| format!("#{}", digits.to_ascii_lowercase()))
}
