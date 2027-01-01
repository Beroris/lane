//! Lane's interface (Slint) and the controller behind it. Platform-neutral: the things that
//! differ per system come in through [`Shell`].

mod colour;
mod ctrl;
#[cfg(debug_assertions)]
mod dev;
mod md;
mod repaint;
mod tile;

use std::path::{Path, PathBuf};
use std::rc::Rc;

slint::include_modules!();

pub type Rgb = (u8, u8, u8);

/// Window and desktop details that differ per platform.
pub trait Shell {
    /// Apps are set to use the dark theme.
    fn system_dark(&self) -> bool;
    /// The user wants animations.
    fn animations(&self) -> bool {
        true
    }
    /// Looks up the font the system shows code in and gives `found` its name, on any thread.
    /// Where there is one that is always there, the theme names it and this isn't needed.
    fn code_font(&self, _found: Box<dyn FnOnce(String) + Send>) {}
    /// Matches the window's frame (title bar, border) to the app's theme. Called after it shows.
    fn style_window(&self, window: &slint::Window, dark: bool, background: Rgb);
    /// Calls `lost` whenever the system has thrown away what the window shows, before the window is
    /// next drawn. `false` when the window doesn't exist yet: it is asked again later.
    fn on_contents_lost(&self, _window: &slint::Window, _lost: Box<dyn Fn()>) -> bool {
        true
    }
    /// Brings the window to the front, restoring it if it was minimised.
    fn raise(&self, window: &slint::Window);
    /// Puts text on the clipboard. `false` when it couldn't.
    fn copy_text(&self, text: &str) -> bool;
    /// Shows a folder in the system's file manager.
    fn open_folder(&self, path: &Path);
    /// Opens a web page in the browser. Only ever given an address of Lane's own.
    fn open_url(&self, url: &str);
    /// The system and its version alone, such as "Windows 11 (build 26200)", for the form that
    /// reports a problem.
    fn system_name(&self) -> String;
    /// Asks the user for a picture file, in the system's own dialog over the window. Returns at
    /// once; `done` gets the file, or `None` when they cancel, and may be called on any thread.
    fn pick_picture(&self, window: &slint::Window, done: Box<dyn FnOnce(Option<PathBuf>) + Send>);
    /// Whether this computer can be the one that connects to another to sync.
    fn can_connect(&self) -> bool {
        false
    }
    /// Starts `lane sync` now and at every sign-in, or stops it.
    fn keep_syncing(&self, _on: bool) -> Result<(), String> {
        Ok(())
    }
}

pub struct Platform {
    pub shell: Rc<dyn Shell>,
    /// Where the database lives.
    pub data_dir: PathBuf,
    /// This program, for the command agents run to reach its MCP server.
    pub exe: PathBuf,
}

/// Runs the app until its window closes.
pub fn run(platform: Platform) -> Result<(), Box<dyn std::error::Error>> {
    ctrl::run(platform)
}

/// A command from outside, on the interface's thread: "show" from a second launch, "quit" from
/// the installer.
pub fn external_command(command: &str) {
    ctrl::external_command(command);
}
