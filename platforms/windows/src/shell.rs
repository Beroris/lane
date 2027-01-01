//! Windows' side of the interface: the system theme, the DWM attributes that make the title bar
//! match the app, the clipboard and Explorer.

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use lane_app::{Rgb, Shell};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{COLORREF, HANDLE, HWND};
use windows::Win32::Graphics::Dwm::{DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWINDOWATTRIBUTE, DwmSetWindowAttribute};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::{
    IsIconic, SPI_GETCLIENTAREAANIMATION, SW_RESTORE, SW_SHOWNORMAL, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetForegroundWindow, ShowWindow,
    SystemParametersInfoW,
};
use windows::core::{BOOL, PCWSTR, w};

use crate::util::{os_build, user_dword, wide};

pub struct WinShell;

const PERSONALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
/// The clipboard format for UTF-16 text.
const CF_UNICODETEXT: u32 = 13;

fn hwnd(window: &slint::Window) -> Option<HWND> {
    let handle = window.window_handle();
    match handle.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as *mut _)),
        _ => None,
    }
}

fn set_attr<T>(hwnd: HWND, attr: DWMWINDOWATTRIBUTE, value: &T) {
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, attr, value as *const T as *const _, std::mem::size_of::<T>() as u32);
    }
}

/// Shows the system's "open file" dialog for pictures and waits for the answer. `owner` is the
/// window it sits over, as a number so it can cross to this thread.
fn pick_picture(owner: Option<isize>) -> Option<PathBuf> {
    unsafe {
        let started = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok();
        let picked = (|| -> windows::core::Result<PathBuf> {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetTitle(w!("Choose an icon"))?;
            dialog.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: w!("Pictures"), pszSpec: w!("*.png;*.jpg;*.jpeg;*.ico;*.bmp;*.svg;*.svgz") }])?;
            dialog.SetOptions(dialog.GetOptions()? | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM)?;
            // Cancelling comes back as an error, like any other reason there is no file.
            dialog.Show(owner.map(|h| HWND(h as *mut _)))?;
            let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = PathBuf::from(OsString::from_wide(name.as_wide()));
            CoTaskMemFree(Some(name.0 as *const _));
            Ok(path)
        })();
        if started {
            CoUninitialize();
        }
        picked.ok()
    }
}

fn colorref(c: Rgb) -> COLORREF {
    COLORREF(c.0 as u32 | (c.1 as u32) << 8 | (c.2 as u32) << 16)
}

impl Shell for WinShell {
    fn system_dark(&self) -> bool {
        // Missing on old builds: those only had light apps.
        user_dword(PERSONALIZE, "AppsUseLightTheme") == Some(0)
    }

    fn animations(&self) -> bool {
        let mut on = BOOL(1);
        let ok = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) };
        ok.is_err() || on.as_bool()
    }

    fn style_window(&self, window: &slint::Window, dark: bool, background: Rgb) {
        let Some(h) = hwnd(window) else { return };
        set_attr(h, DWMWA_USE_IMMERSIVE_DARK_MODE, &BOOL::from(dark));
        // The title bar takes the window's base colour, so it and the sidebar read as one surface.
        set_attr(h, DWMWA_CAPTION_COLOR, &colorref(background));
        set_attr(h, DWMWA_TEXT_COLOR, &colorref(if dark { (0xe8, 0xe8, 0xe8) } else { (0x1a, 0x1a, 0x1a) }));
    }

    fn on_contents_lost(&self, window: &slint::Window, lost: Box<dyn Fn()>) -> bool {
        hwnd(window).is_some_and(|h| crate::repaint::watch(h, lost))
    }

    fn raise(&self, window: &slint::Window) {
        let Some(h) = hwnd(window) else { return };
        unsafe {
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            let _ = SetForegroundWindow(h);
        }
    }

    fn copy_text(&self, text: &str) -> bool {
        let data = wide(text);
        let bytes = data.len() * 2;
        unsafe {
            if OpenClipboard(None).is_err() {
                return false;
            }
            let mut done = false;
            if EmptyClipboard().is_ok()
                && let Ok(block) = GlobalAlloc(GMEM_MOVEABLE, bytes)
            {
                let to = GlobalLock(block) as *mut u16;
                if !to.is_null() {
                    std::ptr::copy_nonoverlapping(data.as_ptr(), to, data.len());
                    let _ = GlobalUnlock(block);
                    // The clipboard owns the block from here.
                    done = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(block.0))).is_ok();
                }
            }
            let _ = CloseClipboard();
            done
        }
    }

    fn pick_picture(&self, window: &slint::Window, done: Box<dyn FnOnce(Option<PathBuf>) + Send>) {
        // On its own thread: the dialog runs its own message loop, and the interface's must keep turning.
        let owner = hwnd(window).map(|h| h.0 as isize);
        let _ = std::thread::Builder::new().name("lane-pick".into()).spawn(move || done(pick_picture(owner)));
    }

    fn open_url(&self, url: &str) {
        self.open_folder(Path::new(url));
    }

    fn system_name(&self) -> String {
        lane_core::report::windows_name(os_build())
    }

    fn open_folder(&self, path: &Path) {
        let p = wide(&path.to_string_lossy());
        unsafe {
            ShellExecuteW(None, w!("open"), PCWSTR(p.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
        }
    }
}
