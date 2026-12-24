//! Lane for Linux, on Wayland and X11.
//!
//! Command line, the same as on Windows:
//! - no arguments: the app. A second launch brings the running one forward.
//! - `mcp`: the MCP server, speaking JSON-RPC on standard input and output. Agents start it; it
//!   needs no desktop and works whether or not the app is open. `--read-only` or `--read-and-add`
//!   after it limits what they can do.
//! - `--quit`: ask a running copy to close, and wait for it.

#[cfg(target_os = "linux")]
mod folders;
#[cfg(target_os = "linux")]
mod instance;
#[cfg(target_os = "linux")]
mod portal;
#[cfg(target_os = "linux")]
mod shell;

/// What the desktop knows Lane by: the name of its entry in the app list and of its icon.
#[cfg(target_os = "linux")]
const APP_ID: &str = "io.github.beroris.lane";

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("This is Lane for Linux. Build lane-windows for Windows.");
    std::process::exit(1);
}

#[cfg(target_os = "linux")]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("mcp") => std::process::exit(serve_mcp(&args[1..])),
        Some("--quit") => {
            if instance::send("quit", 0) && !instance::wait_for_exit(10_000) {
                eprintln!("lane: the running copy didn't close");
                std::process::exit(1);
            }
            return;
        }
        _ => {}
    }

    let _held = match instance::claim() {
        Ok(Some(held)) => held,
        // Already running: bring it forward.
        Ok(None) => {
            instance::send("show", 3000);
            return;
        }
        Err(e) => fail(&e),
    };

    if let Err(e) = run() {
        fail(&*e);
    }
}

#[cfg(target_os = "linux")]
fn run() -> Result<(), Box<dyn std::error::Error>> {
    // The software renderer: a board is text and flat shapes, and it keeps start-up and memory low.
    slint::BackendSelector::new().backend_name("winit".into()).renderer_name("software".into()).select()?;
    slint::set_xdg_app_id(APP_ID)?;
    portal::follow_settings();
    instance::listen()?;
    let exe = std::env::current_exe().unwrap_or_default();
    lane_app::run(lane_app::Platform { shell: std::rc::Rc::new(shell::LinuxShell), data_dir: folders::data_dir(), exe })
}

#[cfg(target_os = "linux")]
fn fail(why: &dyn std::fmt::Display) -> ! {
    eprintln!("lane: couldn't start: {why}");
    std::process::exit(1);
}

/// Runs the MCP server until the client closes its end. Returns the exit code.
#[cfg(target_os = "linux")]
fn serve_mcp(limits: &[String]) -> i32 {
    let access = match lane_mcp::Access::from_args(limits) {
        Ok(access) => access,
        Err(why) => {
            eprintln!("lane: {why}");
            return 2;
        }
    };
    let store = match lane_core::Store::open(&folders::data_dir().join("lane.db")) {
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
