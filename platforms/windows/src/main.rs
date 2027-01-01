#![cfg_attr(not(test), windows_subsystem = "windows")]

//! Lane for Windows.
//!
//! Command line:
//! - no arguments: the app. A second launch brings the running one forward.
//! - `mcp`: the MCP server, speaking JSON-RPC on standard input and output. Agents start it; it
//!   shows no window and works whether or not the app is open. `--read-only` or `--read-and-add`
//!   after it limits what they can do.
//! - `sync-serve`: the other end of `lane sync` on another computer, which starts it over SSH.
//! - `--quit`: ask a running copy to close, and wait for it (used by the installer).

mod instance;
mod repaint;
mod shell;
mod system;
mod util;

use std::rc::Rc;

fn main() {
    system::only_system_dlls();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("mcp") => std::process::exit(serve_mcp(&args[1..])),
        Some("sync-serve") => std::process::exit(serve_sync()),
        Some("--quit") => {
            if let Some(pid) = instance::send("quit", 0) {
                instance::wait_for_exit(pid, 10_000);
            }
            return;
        }
        _ => {}
    }

    let Some(_held) = instance::claim() else {
        // Already running: bring it forward.
        instance::send("show", 3000);
        return;
    };

    // The software renderer: a board is text and flat shapes, and it keeps start-up and memory low.
    if let Err(e) = slint::BackendSelector::new().backend_name("winit".into()).renderer_name("software".into()).select() {
        show_error(&format!("Lane couldn't start.\n\n{e}"));
        std::process::exit(1);
    }
    instance::listen();

    let platform = lane_app::Platform { shell: Rc::new(shell::WinShell), data_dir: util::data_dir(), exe: std::env::current_exe().unwrap_or_default() };
    if let Err(e) = lane_app::run(platform) {
        show_error(&format!("Lane couldn't start.\n\n{e}"));
        std::process::exit(1);
    }
}

/// Runs the MCP server until the client closes its end. Returns the exit code.
fn serve_mcp(limits: &[String]) -> i32 {
    let access = match lane_mcp::Access::from_args(limits) {
        Ok(access) => access,
        Err(why) => {
            eprintln!("lane: {why}");
            return 2;
        }
    };
    let store = match lane_core::Store::open(&util::data_dir().join("lane.db")) {
        Ok(store) => store,
        Err(e) => {
            eprintln!("lane: can't open the database: {e}");
            return 1;
        }
    };
    match lane_mcp::serve(store, access, std::io::stdin().lock(), std::io::stdout().lock()) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("lane: {e}");
            1
        }
    }
}

/// Answers a computer that connected to sync. Returns the exit code.
fn serve_sync() -> i32 {
    let dir = util::data_dir();
    let served = lane_core::Store::open(&dir.join("lane.db"))
        .map_err(|e| format!("can't open the database: {e}"))
        .and_then(|store| lane_core::link::serve(&store, &dir, std::io::stdin(), std::io::stdout().lock()).map_err(|e| e.to_string()));
    match served {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("lane: {e}");
            1
        }
    }
}

fn show_error(text: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    use windows::core::PCWSTR;
    let t = util::wide(text);
    let c = util::wide(util::APP_NAME);
    unsafe {
        MessageBoxW(None, PCWSTR(t.as_ptr()), PCWSTR(c.as_ptr()), MB_OK | MB_ICONERROR);
    }
}
