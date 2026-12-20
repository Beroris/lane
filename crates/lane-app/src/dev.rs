//! Debug builds only: plays a script of pointer and key events into the window, so the interface
//! can be driven and checked without a hand on the mouse. `LANE_DEV` holds the steps, separated
//! by semicolons, with positions in logical pixels from the window's top-left corner:
//!
//! `size:w,h` `wait:400` `move:x,y` `press:x,y` `release:x,y` `click:x,y` `rclick:x,y` `type:some text`
//! `key:c` `ctrl:k` `ctrl:enter` `esc` `enter` `down` `up` `mark:file` (creates the file, to show how far it got)

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, SharedString, Timer, TimerMode};

use crate::MainWindow;

thread_local! {
    static PLAYER: RefCell<Option<Timer>> = const { RefCell::new(None) };
}

fn point(text: &str) -> Option<LogicalPosition> {
    let (x, y) = text.split_once(',')?;
    Some(LogicalPosition::new(x.trim().parse().ok()?, y.trim().parse().ok()?))
}

fn events(step: &str) -> (Vec<WindowEvent>, u64) {
    let (name, arg) = step.split_once(':').unwrap_or((step, ""));
    let key = |text: SharedString| vec![WindowEvent::KeyPressed { text: text.clone() }, WindowEvent::KeyReleased { text }];
    let left = PointerEventButton::Left;
    let list = match name.trim() {
        "mark" => {
            let _ = std::fs::write(arg.trim(), "");
            return (Vec::new(), 0);
        }
        "wait" => return (Vec::new(), arg.trim().parse().unwrap_or(200)),
        "move" => point(arg).map(|position| vec![WindowEvent::PointerMoved { position }]),
        "press" => point(arg).map(|position| vec![WindowEvent::PointerMoved { position }, WindowEvent::PointerPressed { position, button: left }]),
        "release" => point(arg).map(|position| vec![WindowEvent::PointerMoved { position }, WindowEvent::PointerReleased { position, button: left }]),
        "click" => point(arg).map(|position| {
            vec![
                WindowEvent::PointerMoved { position },
                WindowEvent::PointerPressed { position, button: left },
                WindowEvent::PointerReleased { position, button: left },
            ]
        }),
        "rclick" => point(arg).map(|position| {
            vec![
                WindowEvent::PointerMoved { position },
                WindowEvent::PointerPressed { position, button: PointerEventButton::Right },
                WindowEvent::PointerReleased { position, button: PointerEventButton::Right },
            ]
        }),
        "type" => Some(arg.chars().flat_map(|c| key(SharedString::from(c.to_string()))).collect()),
        "key" => Some(key(arg.into())),
        "ctrl" => {
            let control: SharedString = Key::Control.into();
            let mut all = vec![WindowEvent::KeyPressed { text: control.clone() }];
            all.extend(key(if arg == "enter" { Key::Return.into() } else { arg.into() }));
            all.push(WindowEvent::KeyReleased { text: control });
            Some(all)
        }
        "esc" => Some(key(Key::Escape.into())),
        "enter" => Some(key(Key::Return.into())),
        "down" => Some(key(Key::DownArrow.into())),
        "up" => Some(key(Key::UpArrow.into())),
        _ => None,
    };
    (list.unwrap_or_default(), 0)
}

pub fn play(ui: &MainWindow) {
    let Ok(script) = std::env::var("LANE_DEV") else { return };
    if script.is_empty() {
        return;
    }
    let steps: Vec<String> = script.split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    let next = Rc::new(Cell::new(0usize));
    // Milliseconds still to wait before the next step.
    let hold = Rc::new(Cell::new(0u64));
    let weak = ui.as_weak();
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(50), move || {
        let Some(ui) = weak.upgrade() else { return };
        if hold.get() > 0 {
            hold.set(hold.get().saturating_sub(50));
            return;
        }
        let Some(step) = steps.get(next.get()) else { return };
        next.set(next.get() + 1);
        if let Some(size) = step.strip_prefix("size:").and_then(point) {
            ui.window().set_size(slint::LogicalSize::new(size.x, size.y));
        }
        let (list, wait) = events(step);
        for event in list {
            ui.window().dispatch_event(event);
        }
        hold.set(wait.max(100));
    });
    PLAYER.with(|p| *p.borrow_mut() = Some(timer));
}
