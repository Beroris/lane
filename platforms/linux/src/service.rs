//! `lane sync` as a service of the user's own, so agents' changes are sent with the window closed.

use std::path::{Path, PathBuf};
use std::process::Command;

const NAME: &str = "lane-sync.service";

fn folder() -> PathBuf {
    let named = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    named("XDG_CONFIG_HOME").or_else(|| Some(named("HOME")?.join(".config"))).unwrap_or_default().join("systemd/user")
}

/// Text as the service's file takes it: quotes, backslashes and `%` mean something there.
fn quoted(text: &str) -> String {
    let safe = text.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%");
    format!("\"{safe}\"")
}

fn unit(exe: &Path, data: Option<&Path>) -> String {
    // A board kept somewhere else is synced there too.
    let data = data.map(|d| format!("Environment={}\n", quoted(&format!("LANE_DATA={}", d.display())))).unwrap_or_default();
    // By way of a shell, because systemd takes no quotes and such in a program's own path.
    format!(
        "[Unit]\nDescription=Keeps Lane's board the same as another computer's\n\n\
         [Service]\nExecStart=/bin/sh -c \"exec \\\"$$0\\\" sync\" {}\n{data}Restart=on-failure\nRestartSec=10\nNice=10\n\n\
         [Install]\nWantedBy=default.target\n",
        quoted(&exe.to_string_lossy()).replace('$', "$$")
    )
}

fn systemctl(args: &[&str]) -> Result<(), String> {
    let out = Command::new("systemctl").arg("--user").args(args).output().map_err(|e| format!("couldn't run systemctl: {e}"))?;
    if out.status.success() { Ok(()) } else { Err(format!("systemd: {}", String::from_utf8_lossy(&out.stderr).trim())) }
}

pub fn set(on: bool) -> Result<(), String> {
    let file = folder().join(NAME);
    if on {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let data = std::env::var_os("LANE_DATA").filter(|d| !d.is_empty()).map(|_| crate::folders::data_dir());
        std::fs::create_dir_all(folder())
            .and_then(|_| std::fs::write(&file, unit(&exe, data.as_deref())))
            .map_err(|e| format!("can't save {}: {e}", file.display()))?;
        systemctl(&["daemon-reload"])?;
        return systemctl(&["enable", "--now", NAME]);
    }
    if !file.exists() {
        return Ok(());
    }
    systemctl(&["disable", "--now", NAME])?;
    std::fs::remove_file(&file).map_err(|e| e.to_string())?;
    systemctl(&["daemon-reload"])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn awkward_paths_are_written_so_systemd_reads_them_back() {
        let text = unit(Path::new("/home/a b/100%/$x/lane"), Some(Path::new("/data \"1\"")));
        assert!(text.contains(" \"/home/a b/100%%/$$x/lane\"\n"), "{text}");
        assert!(text.contains("Environment=\"LANE_DATA=/data \\\"1\\\"\"\n"), "{text}");
        assert!(!unit(Path::new("/lane"), None).contains("Environment"));
    }
}
