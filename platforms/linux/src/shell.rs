//! Linux's side of the interface: the desktop's theme, the window's frame, the clipboard and the
//! file manager.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use i_slint_core::platform::{Clipboard, PlatformError};
use lane_app::{Rgb, Shell};
use slint::winit_030::WinitWindowAccessor;
use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::winit_030::winit::window::{Theme, UserAttentionType, Window};

use crate::{portal, service};

pub struct LinuxShell;

/// The window as the portal names it, so a dialog opens over it. Only X11 has a name ready to give.
fn portal_name(window: &Window) -> String {
    match window.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Xlib(h)) => format!("x11:{:x}", h.window),
        Ok(RawWindowHandle::Xcb(h)) => format!("x11:{:x}", h.window),
        _ => String::new(),
    }
}

impl Shell for LinuxShell {
    fn system_dark(&self) -> bool {
        portal::dark()
    }

    fn animations(&self) -> bool {
        portal::motion()
    }

    fn code_font(&self, found: Box<dyn FnOnce(String) + Send>) {
        // "monospace" is a wish and not a font, and the interface needs one by name. Fontconfig, which
        // every desktop has, knows which one it stands for here.
        let _ = std::thread::Builder::new().name("lane-font".into()).spawn(move || {
            let asked = Command::new("fc-match").args(["--format=%{family[0]}", "monospace"]).stdin(Stdio::null()).stderr(Stdio::null()).output();
            if let Some(name) = asked.ok().and_then(|o| String::from_utf8(o.stdout).ok()).filter(|name| !name.is_empty()) {
                found(name);
            }
        });
    }

    fn style_window(&self, window: &slint::Window, dark: bool, _background: Rgb) {
        // Desktops that draw the title bar themselves take dark or light, but no colour.
        window.with_winit_window(|w| w.set_theme(Some(if dark { Theme::Dark } else { Theme::Light })));
    }

    fn raise(&self, window: &slint::Window) {
        window.with_winit_window(|w| {
            w.set_minimized(false);
            w.focus_window();
            // On Wayland a window can't take the focus for itself. The desktop is told it wants it,
            // and says so in its own way. One that has the focus already isn't announced.
            if !w.has_focus() {
                w.request_user_attention(Some(UserAttentionType::Informational));
            }
        });
    }

    fn copy_text(&self, text: &str) -> bool {
        // Through Slint, which keeps the clipboard for as long as the app runs: on Linux the text
        // is gone when the program that offered it lets go.
        i_slint_core::with_global_context(
            || Err(PlatformError::NoPlatform),
            |ctx| {
                let platform = ctx.platform();
                platform.set_clipboard_text(text, Clipboard::DefaultClipboard);
                // It doesn't say when it fails, so look.
                platform.clipboard_text(Clipboard::DefaultClipboard).as_deref() == Some(text)
            },
        )
        .unwrap_or(false)
    }

    fn open_url(&self, url: &str) {
        self.open_folder(Path::new(url));
    }

    fn system_name(&self) -> String {
        lane_core::report::linux_name(&std::fs::read_to_string("/etc/os-release").unwrap_or_default())
    }

    fn open_folder(&self, path: &Path) {
        let started = Command::new("xdg-open").arg(path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
        if let Ok(mut child) = started {
            // Waited for, so it doesn't stay behind as a finished process nobody collected.
            std::thread::spawn(move || child.wait());
        }
    }

    fn pick_picture(&self, window: &slint::Window, done: Box<dyn FnOnce(Option<PathBuf>) + Send>) {
        let parent = window.with_winit_window(portal_name).unwrap_or_default();
        // On its own thread: the interface's must keep turning while the dialog is open.
        let _ = std::thread::Builder::new().name("lane-pick".into()).spawn(move || {
            done(portal::pick_picture(&parent).unwrap_or_else(|e| {
                eprintln!("lane: the file dialog couldn't be shown: {e}");
                None
            }))
        });
    }

    fn can_connect(&self) -> bool {
        true
    }

    fn keep_syncing(&self, on: bool) -> Result<(), String> {
        service::set(on)
    }
}
