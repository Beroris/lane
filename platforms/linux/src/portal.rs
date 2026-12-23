//! What Lane asks the desktop for, through its portal: whether apps are to be dark, whether to
//! animate, and a file dialog. Every desktop that has the portal answers in the same way.

use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const AT: &str = "/org/freedesktop/portal/desktop";
/// How long the first window waits to hear which theme to start in.
const FIRST_ANSWER: Duration = Duration::from_millis(400);

static DARK: AtomicBool = AtomicBool::new(false);
static MOTION: AtomicBool = AtomicBool::new(true);

const DARK_SETTING: (&str, &str) = ("org.freedesktop.appearance", "color-scheme");
const MOTION_SETTING: (&str, &str) = ("org.gnome.desktop.interface", "enable-animations");

pub fn dark() -> bool {
    DARK.load(Relaxed)
}

pub fn motion() -> bool {
    MOTION.load(Relaxed)
}

fn heard(setting: (&str, &str), value: &OwnedValue) {
    if setting == DARK_SETTING {
        // 1 is dark, 2 is light and 0 is no preference.
        DARK.store(matches!(value.downcast_ref::<u32>(), Ok(1)), Relaxed);
    } else if setting == MOTION_SETTING {
        MOTION.store(value.downcast_ref::<bool>().unwrap_or(true), Relaxed);
    }
}

/// Reads the desktop's settings, and keeps up with them from then on. Without a portal Lane is
/// light and animated, as it is on a Windows without the setting.
pub fn follow_settings() {
    let (known, wait) = channel();
    let _ = std::thread::Builder::new().name("lane-settings".into()).spawn(move || follow(known));
    let _ = wait.recv_timeout(FIRST_ANSWER);
}

fn follow(known: Sender<()>) -> zbus::Result<()> {
    let bus = Connection::session()?;
    let settings = Proxy::new(&bus, PORTAL, AT, "org.freedesktop.portal.Settings")?;
    // Before the first look, so a change in between isn't missed.
    let changes = settings.receive_signal("SettingChanged")?;
    for setting in [DARK_SETTING, MOTION_SETTING] {
        // `Read` is the older call. Every portal has it, and its answer is wrapped once more, which
        // `downcast_ref` sees through.
        if let Ok(value) = settings.call::<_, _, OwnedValue>("Read", &setting) {
            heard(setting, &value);
        }
    }
    let _ = known.send(());
    for change in changes {
        if let Ok((space, key, value)) = change.body().deserialize::<(String, String, OwnedValue)>() {
            heard((&space, &key), &value);
        }
    }
    Ok(())
}

/// Shows the desktop's "open file" dialog for pictures and waits for the answer. `parent` is the
/// window it belongs to, as the portal names windows, or nothing.
pub fn pick_picture(parent: &str) -> zbus::Result<Option<PathBuf>> {
    let bus = Connection::session()?;
    // The answer comes as a signal from an object whose name can be worked out beforehand, so it
    // can be listened for before the question is asked.
    let me = bus.unique_name().map(|n| n.trim_start_matches(':').replace('.', "_")).unwrap_or_default();
    let token = "lane_icon";
    let request = Proxy::new(&bus, PORTAL, format!("{AT}/request/{me}/{token}"), "org.freedesktop.portal.Request")?;
    let mut answers = request.receive_signal("Response")?;

    let kinds: Vec<(u32, String)> = ["png", "jpg", "jpeg", "ico", "bmp", "svg", "svgz"].iter().flat_map(|e| [(0, format!("*.{e}")), (0, format!("*.{}", e.to_uppercase()))]).collect();
    let options: HashMap<&str, Value<'_>> =
        HashMap::from([("handle_token", Value::from(token)), ("modal", Value::from(true)), ("filters", Value::from(vec![("Pictures", kinds)]))]);
    let chooser = Proxy::new(&bus, PORTAL, AT, "org.freedesktop.portal.FileChooser")?;
    let _: OwnedObjectPath = chooser.call("OpenFile", &(parent, "Choose an icon", options))?;

    let Some(answer) = answers.next() else { return Ok(None) };
    let (outcome, mut results): (u32, HashMap<String, OwnedValue>) = answer.body().deserialize()?;
    // Anything but 0 is a cancel.
    if outcome != 0 {
        return Ok(None);
    }
    let picked: Vec<String> = results.remove("uris").map(Vec::try_from).transpose()?.unwrap_or_default();
    Ok(picked.first().and_then(|uri| file_path(uri)))
}

/// The path in a `file://` address, whose unusual characters are written as `%20` and so on.
fn file_path(uri: &str) -> Option<PathBuf> {
    let text = uri.strip_prefix("file://")?.as_bytes();
    let mut path = Vec::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        if text[at] == b'%' {
            let digits = std::str::from_utf8(text.get(at + 1..at + 3)?).ok()?;
            path.push(u8::from_str_radix(digits, 16).ok()?);
            at += 3;
        } else {
            path.push(text[at]);
            at += 1;
        }
    }
    let path = PathBuf::from(OsString::from_vec(path));
    path.is_absolute().then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_file_addresses() {
        assert_eq!(file_path("file:///home/a/My%20icon%C3%A9.png"), Some("/home/a/My iconé.png".into()));
        assert_eq!(file_path("file:///a/100%25.svg"), Some("/a/100%.svg".into()));
        assert_eq!(file_path("https://example.com/a.png"), None);
        assert_eq!(file_path("file://a.png"), None);
        assert_eq!(file_path("file:///a%2"), None);
    }
}
