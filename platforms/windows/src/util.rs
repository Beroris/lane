//! Small Win32 helpers: wide strings, the registry value the theme is read from, folders.

use std::path::PathBuf;

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD, REG_VALUE_TYPE, RRF_RT_REG_SZ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
};
use windows::Win32::UI::Shell::{FOLDERID_RoamingAppData, KNOWN_FOLDER_FLAG, SHGetKnownFolderPath};
use windows::core::PCWSTR;

pub const APP_NAME: &str = "Lane";
/// Held while the app runs, so the installer and a second launch can tell. Development builds
/// use their own names, so one can run beside an installed copy instead of handing over to it.
#[cfg(not(debug_assertions))]
pub const MUTEX_NAME: &str = r"Local\Beroris.Lane.Instance";
#[cfg(debug_assertions)]
pub const MUTEX_NAME: &str = r"Local\Beroris.Lane.Instance.Dev";
/// Class of the hidden window a second launch talks to.
#[cfg(not(debug_assertions))]
pub const IPC_CLASS: &str = "Beroris.Lane.Ipc";
#[cfg(debug_assertions)]
pub const IPC_CLASS: &str = "Beroris.Lane.Ipc.Dev";

/// Null-terminated UTF-16.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A DWORD value under the current user's part of the registry.
pub fn user_dword(path: &str, name: &str) -> Option<u32> {
    let (p, n) = (wide(path), wide(name));
    let mut key = HKEY::default();
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(p.as_ptr()), Some(0), KEY_READ, &mut key) != ERROR_SUCCESS {
            return None;
        }
        let mut ty = REG_VALUE_TYPE::default();
        let mut buf = [0u8; 4];
        let mut len = buf.len() as u32;
        let r = RegQueryValueExW(key, PCWSTR(n.as_ptr()), None, Some(&mut ty), Some(buf.as_mut_ptr()), Some(&mut len));
        let _ = RegCloseKey(key);
        (r == ERROR_SUCCESS && ty == REG_DWORD && len == 4).then(|| u32::from_le_bytes(buf))
    }
}

/// Windows' build number, such as 26200.
pub fn os_build() -> Option<u32> {
    reg_text(HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "CurrentBuildNumber")?.parse().ok()
}

/// A text value in the registry, under `root`, with any `%NAME%` in it filled in.
///
/// Read with the function as Windows' core library has it, which every program has loaded
/// already. The usual way in is advapi32, which would bring two more libraries with it into an
/// MCP server that needs none of them. Nothing is returned if the core library ever stops
/// offering it, and the caller then asks the long way.
fn reg_text(root: HKEY, path: &str, name: &str) -> Option<String> {
    type RegGetValueW = unsafe extern "system" fn(HKEY, PCWSTR, PCWSTR, u32, *mut u32, *mut core::ffi::c_void, *mut u32) -> u32;
    let (p, n) = (wide(path), wide(name));
    let mut buf = [0u16; 1024];
    let mut len = std::mem::size_of_val(&buf) as u32;
    let r = unsafe {
        let core = GetModuleHandleW(windows::core::w!("kernelbase.dll")).ok()?;
        let read: RegGetValueW = std::mem::transmute(GetProcAddress(core, windows::core::s!("RegGetValueW"))?);
        read(root, PCWSTR(p.as_ptr()), PCWSTR(n.as_ptr()), RRF_RT_REG_SZ.0, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len)
    };
    (r == ERROR_SUCCESS.0).then(|| String::from_utf16_lossy(&buf[..(len as usize / 2).min(buf.len())]).trim_end_matches('\0').to_string())
}

/// `%APPDATA%\Lane`, when that can be trusted without asking the shell where the roaming folder
/// is: asking loads shell32, COM and a dozen more libraries, which an MCP server otherwise never
/// needs. It is trusted only when both hold:
/// - Windows' own record of the folder, the registry value the shell reads, names the same place.
///   A program that starts Lane with another `APPDATA`, or with one left over from before the
///   folder was moved, is not believed. The record is filled in from this program's own
///   `USERPROFILE`, as the shell fills it in, so the two still agree when that is changed too.
/// - The board is already there, so a first run goes the proper way.
fn usual_dir() -> Option<PathBuf> {
    let roaming = PathBuf::from(std::env::var_os("APPDATA")?);
    let recorded = reg_text(HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders", "AppData")?;
    let plain = |path: &str| path.trim_end_matches(['\\', '/']).to_lowercase();
    let usual = roaming.join(APP_NAME);
    (plain(&roaming.to_string_lossy()) == plain(&recorded) && usual.join("lane.db").is_file()).then_some(usual)
}

fn roaming() -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_RoamingAppData, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let s = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

/// A copy whose file name contains "portable" keeps its data beside itself.
pub fn is_portable() -> bool {
    std::env::current_exe().ok().and_then(|exe| exe.file_stem().map(|s| s.to_string_lossy().to_ascii_lowercase())).is_some_and(|stem| stem.contains("portable"))
}

/// Where the database lives, created if needed: the folder `LANE_DATA` names if it is set, a
/// "Lane settings" folder beside a portable copy, otherwise `%APPDATA%\Lane`. The app and its MCP
/// server both come here, which is how they see the same boards.
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("LANE_DATA").map(PathBuf::from).filter(|d| !d.as_os_str().is_empty())
        && std::fs::create_dir_all(&dir).is_ok()
    {
        return dir;
    }
    if is_portable()
        && let Some(beside) = std::env::current_exe().ok().and_then(|exe| exe.parent().map(|p| p.join(format!("{APP_NAME} settings"))))
        && std::fs::create_dir_all(&beside).is_ok()
    {
        return beside;
    }
    if let Some(usual) = usual_dir() {
        return usual;
    }
    let dir = roaming().unwrap_or_else(std::env::temp_dir).join(APP_NAME);
    let _ = std::fs::create_dir_all(&dir);
    dir
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_says_which_build_it_is() {
        assert!(os_build().is_some_and(|build| build >= 10240));
    }

    #[test]
    fn wide_ends_with_a_null() {
        let w = wide("Lane ✓");
        assert_eq!(*w.last().unwrap(), 0);
        assert_eq!(String::from_utf16_lossy(&w[..w.len() - 1]), "Lane ✓");
    }
}
