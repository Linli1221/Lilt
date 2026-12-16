#[cfg(target_os = "windows")]
mod imp {
    use std::mem::size_of;
    use std::sync::OnceLock;

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};

    use crate::process::to_wide;

    const PERSONALIZE_SUBKEY: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    const EXPLORER_ADVANCED_SUBKEY: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";

    fn read_hkcu_dword(subkey: &str, value_name: &str) -> Option<u32> {
        let subkey_w = to_wide(subkey);
        let value_w = to_wide(value_name);
        let mut data: u32 = 0;
        let mut size: u32 = size_of::<u32>() as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_w.as_ptr()),
                PCWSTR(value_w.as_ptr()),
                RRF_RT_REG_DWORD,
                None,
                Some((&mut data as *mut u32).cast()),
                Some(&mut size),
            )
        };
        if status == ERROR_SUCCESS {
            Some(data)
        } else {
            None
        }
    }

    /// Returns `true` when Windows apps should use dark theme (`AppsUseLightTheme == 0`).
    pub fn system_uses_dark_theme() -> bool {
        match read_hkcu_dword(PERSONALIZE_SUBKEY, "AppsUseLightTheme") {
            Some(v) => v == 0,
            None => taskbar_uses_dark_theme(),
        }
    }

    /// Returns `true` when the Windows taskbar uses dark theme (`SystemUsesLightTheme == 0` or missing).
    /// Mirrors Go `taskbarUsesDarkTheme()` in `internal/app/taskbar_lyrics_windows.go`.
    pub fn taskbar_uses_dark_theme() -> bool {
        match read_hkcu_dword(PERSONALIZE_SUBKEY, "SystemUsesLightTheme") {
            Some(v) => v == 0,
            None => true,
        }
    }

    /// Reads the Windows OS build number via `RtlGetVersion` (unaffected by manifest shims).
    pub fn os_build_number() -> Option<u32> {
        static BUILD: OnceLock<Option<u32>> = OnceLock::new();
        *BUILD.get_or_init(|| {
            #[repr(C)]
            struct OsVersionInfoExW {
                dw_os_version_info_size: u32,
                dw_major_version: u32,
                dw_minor_version: u32,
                dw_build_number: u32,
                dw_platform_id: u32,
                sz_csd_version: [u16; 128],
                w_service_pack_major: u16,
                w_service_pack_minor: u16,
                w_suite_mask: u16,
                w_product_type: u8,
                w_reserved: u8,
            }
            type RtlGetVersionFn = unsafe extern "system" fn(*mut OsVersionInfoExW) -> i32;

            let ntdll = to_wide("ntdll.dll");
            let module = unsafe { GetModuleHandleW(PCWSTR(ntdll.as_ptr())) }.ok()?;
            let proc = unsafe {
                GetProcAddress(module, windows::core::PCSTR(c"RtlGetVersion".as_ptr().cast()))
            }?;
            let rtl_get_version: RtlGetVersionFn = unsafe { std::mem::transmute(proc) };
            let mut info = OsVersionInfoExW {
                dw_os_version_info_size: size_of::<OsVersionInfoExW>() as u32,
                dw_major_version: 0,
                dw_minor_version: 0,
                dw_build_number: 0,
                dw_platform_id: 0,
                sz_csd_version: [0; 128],
                w_service_pack_major: 0,
                w_service_pack_minor: 0,
                w_suite_mask: 0,
                w_product_type: 0,
                w_reserved: 0,
            };
            let status = unsafe { rtl_get_version(&mut info) };
            if status == 0 {
                Some(info.dw_build_number)
            } else {
                None
            }
        })
    }

    /// Windows 10 taskbars (`build < 22000`) are always left-aligned; Windows 11 records left
    /// alignment in `Explorer\Advanced\TaskbarAl == 0` and defaults to centered.
    pub fn taskbar_uses_left_alignment(build: u32) -> bool {
        if build < 22000 {
            return true;
        }
        matches!(read_hkcu_dword(EXPLORER_ADVANCED_SUBKEY, "TaskbarAl"), Some(0))
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    pub fn system_uses_dark_theme() -> bool {
        true
    }
    pub fn taskbar_uses_dark_theme() -> bool {
        true
    }
    pub fn os_build_number() -> Option<u32> {
        None
    }
    pub fn taskbar_uses_left_alignment(_build: u32) -> bool {
        false
    }
}

pub use imp::*;
