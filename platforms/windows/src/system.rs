//! Where Windows' own DLLs come from: always Windows' own folder, never the folder Lane is in. A
//! portable copy is often run from Downloads, where a website can have left a DLL with the right
//! name. `build.rs` sees to the DLLs the program names, and `only_system_dlls` to those loaded later.

use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LOAD_LIBRARY_SEARCH_USER_DIRS, SetDefaultDllDirectories};

/// From here on, a DLL asked for by name alone comes from Windows' folder. Other programs' add-ons,
/// such as those in the file dialog, are asked for by their full path, and still find the DLLs
/// they're linked to beside them.
pub fn only_system_dlls() {
    unsafe {
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32 | LOAD_LIBRARY_SEARCH_USER_DIRS);
    }
}

// The Visual C++ runtime is built in, because a PC may not have it. Release builds check it too:
// a RUSTFLAGS of the shell's own would quietly replace what .cargo/config.toml says.
#[cfg(target_env = "msvc")]
const _: () = assert!(cfg!(target_feature = "crt-static"), ".cargo/config.toml wasn't used");

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::FreeLibrary;
    use windows::Win32::System::LibraryLoader::LoadLibraryW;
    use windows::core::{PCWSTR, w};

    /// The linker writes what `build.rs` asked for into the program, at this place in its load
    /// configuration.
    #[test]
    #[cfg(all(target_env = "msvc", target_pointer_width = "64"))]
    fn dlls_the_program_names_come_from_the_system_folder() {
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        unsafe {
            let base = GetModuleHandleW(None).unwrap().0 as *const u8;
            let long = |at: usize| (base.add(at) as *const u32).read_unaligned() as usize;
            // The optional header starts 24 bytes past the signature. Its tenth directory is this one.
            let config = long(long(0x3C) + 24 + 112 + 10 * 8);
            assert!(config != 0 && long(config) >= 80, "no load configuration");
            assert_eq!((base.add(config + 78) as *const u16).read_unaligned() as u32, LOAD_LIBRARY_SEARCH_SYSTEM32.0);
        }
    }

    #[test]
    fn a_dll_beside_the_program_is_not_found_by_name() {
        let beside = std::env::current_exe().unwrap().with_file_name("lane-test-beside.dll");
        std::fs::copy(r"C:\Windows\System32\version.dll", &beside).unwrap();
        only_system_dlls();
        let by_name = unsafe { LoadLibraryW(w!("lane-test-beside.dll")) }.is_ok();
        let by_path = unsafe { LoadLibraryW(PCWSTR(crate::util::wide(&beside.to_string_lossy()).as_ptr())) };
        let found_by_path = by_path.is_ok();
        if let Ok(library) = by_path {
            let _ = unsafe { FreeLibrary(library) };
        }
        let _ = std::fs::remove_file(&beside);
        assert!(!by_name && found_by_path);
    }
}
