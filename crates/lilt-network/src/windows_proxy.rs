use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;

use windows::core::PWSTR;
use windows::Win32::Foundation::{GlobalFree, HGLOBAL};
use windows::Win32::Networking::WinHttp::{
    WinHttpGetIEProxyConfigForCurrentUser, WINHTTP_CURRENT_USER_IE_PROXY_CONFIG,
};

/// Reads the active Windows user's IE/WinHTTP proxy settings without mutating them,
/// falling back to the Windows Internet Settings registry key if WinHTTP fails.
pub fn read_system_proxy() -> (String, String) {
    if let Some(pair) = read_winhttp_proxy() {
        return pair;
    }
    read_registry_proxy()
}

fn read_winhttp_proxy() -> Option<(String, String)> {
    let mut config = WINHTTP_CURRENT_USER_IE_PROXY_CONFIG::default();
    let res = unsafe { WinHttpGetIEProxyConfigForCurrentUser(&mut config) };
    let proxy = unsafe { pwstr_to_string(config.lpszProxy) };
    let bypass = unsafe { pwstr_to_string(config.lpszProxyBypass) };
    unsafe {
        free_pwstr(config.lpszAutoConfigUrl);
        free_pwstr(config.lpszProxy);
        free_pwstr(config.lpszProxyBypass);
    }
    res.ok().map(|()| (proxy, bypass))
}

fn read_registry_proxy() -> (String, String) {
    let Ok(key) = windows_registry::CURRENT_USER
        .open(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings")
    else {
        return (String::new(), String::new());
    };
    let enabled = key.get_u32("ProxyEnable").unwrap_or(0);
    if enabled == 0 {
        return (String::new(), String::new());
    }
    let server = key.get_string("ProxyServer").unwrap_or_default();
    let bypass = key.get_string("ProxyOverride").unwrap_or_default();
    (server, bypass)
}

unsafe fn pwstr_to_string(ptr: PWSTR) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *ptr.0.add(len) != 0 {
        len += 1;
    }
    let slice = std::slice::from_raw_parts(ptr.0, len);
    OsString::from_wide(slice).to_string_lossy().into_owned()
}

unsafe fn free_pwstr(ptr: PWSTR) {
    if !ptr.is_null() {
        let _ = GlobalFree(Some(HGLOBAL(ptr.0.cast())));
    }
}
