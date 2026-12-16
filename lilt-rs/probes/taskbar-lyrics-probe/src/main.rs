//! Native Win32 taskbar-lyrics diagnostic probe (port of `cmd/taskbar-lyrics-probe`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{bail, Result};
use chrono::{DateTime, Utc};
use serde::Serialize;

#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct NativeRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct OsVersion {
    pub major: u32,
    pub minor: u32,
    pub build: u32,
    #[serde(rename = "error", default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowSnapshot {
    pub handle: String,
    pub class: String,
    pub parent: String,
    pub parent_or_owner: String,
    pub exists: bool,
    pub visible: bool,
    pub no_activate: bool,
    pub click_through: bool,
    pub bounds_px: NativeRect,
    pub style: String,
    pub ex_style: String,
    pub dpi: u32,
    pub dpi_awareness: i32,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sample {
    pub phase: String,
    pub at: DateTime<Utc>,
    pub lyrics: WindowSnapshot,
    pub main: WindowSnapshot,
    pub foreground: String,
    pub thread_focus: String,
    pub synthetic_mouse_activate_result: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_children_top_to_bottom: Vec<WindowSnapshot>,
    pub lyrics_builds: usize,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub started: DateTime<Utc>,
    pub completed: bool,
    pub taskbar: WindowSnapshot,
    pub os: OsVersion,
    pub parent_mode: String,
    pub initial_foreground: String,
    pub samples: Vec<Sample>,
    pub cleanup: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    pub limitations: Vec<String>,
}

#[cfg(target_os = "windows")]
mod win_taskbar {
    use anyhow::{bail, Result};
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE,
        DWMWCP_DONOTROUND,
    };
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
    use windows::Win32::UI::HiDpi::{
        GetAwarenessFromDpiAwarenessContext, GetDpiForWindow, GetWindowDpiAwarenessContext,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowExW,
        FindWindowW, GetAncestor, GetClassNameW, GetClientRect, GetForegroundWindow,
        GetTopWindow, GetWindow, GetWindowLongPtrW, GetWindowRect, IsWindow, IsWindowVisible,
        PeekMessageW, RegisterClassW, SendMessageW, SetParent, SetWindowLongPtrW, SetWindowPos,
        ShowWindow, TranslateMessage, GA_PARENT, GA_ROOT, GWL_EXSTYLE, GWL_STYLE, GWLP_HWNDPARENT,
        GW_HWNDNEXT, HWND_TOP, HWND_TOPMOST, MSG, PM_REMOVE, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, WINDOW_EX_STYLE, WNDCLASSW,
        WS_CHILD, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
        WS_OVERLAPPEDWINDOW, WS_POPUP, WS_VISIBLE,
    };

    use super::{NativeRect, OsVersion, WindowSnapshot};

    pub fn handle_str(hwnd: HWND) -> String {
        format!("0x{:X}", hwnd.0 as usize)
    }

    pub fn foreground() -> HWND {
        unsafe { GetForegroundWindow() }
    }

    pub fn operating_system() -> OsVersion {
        #[repr(C)]
        struct RtlOsVersionInfoW {
            dw_os_version_info_size: u32,
            dw_major_version: u32,
            dw_minor_version: u32,
            dw_build_number: u32,
            dw_platform_id: u32,
            sz_csd_version: [u16; 128],
        }
        unsafe {
            let Ok(ntdll) = LoadLibraryW(w!("ntdll.dll")) else {
                return OsVersion {
                    error: "failed to load ntdll.dll".into(),
                    ..Default::default()
                };
            };
            let Some(proc_addr) = GetProcAddress(ntdll, windows::core::s!("RtlGetVersion")) else {
                return OsVersion {
                    error: "RtlGetVersion not found".into(),
                    ..Default::default()
                };
            };
            let rtl_get_version: unsafe extern "system" fn(*mut RtlOsVersionInfoW) -> i32 =
                std::mem::transmute(proc_addr);
            let mut info = RtlOsVersionInfoW {
                dw_os_version_info_size: std::mem::size_of::<RtlOsVersionInfoW>() as u32,
                dw_major_version: 0,
                dw_minor_version: 0,
                dw_build_number: 0,
                dw_platform_id: 0,
                sz_csd_version: [0; 128],
            };
            let status = rtl_get_version(&mut info);
            if status != 0 {
                return OsVersion {
                    error: format!("RtlGetVersion status 0x{status:X}"),
                    ..Default::default()
                };
            }
            OsVersion {
                major: info.dw_major_version,
                minor: info.dw_minor_version,
                build: info.dw_build_number,
                error: String::new(),
            }
        }
    }

    pub fn snapshot(hwnd: HWND) -> WindowSnapshot {
        unsafe {
            let mut class_buf = [0u16; 256];
            let n = GetClassNameW(hwnd, &mut class_buf);
            let class = String::from_utf16_lossy(&class_buf[..n as usize]);
            let parent = GetAncestor(hwnd, GA_PARENT);
            let owner = GetWindowLongPtrW(hwnd, GWLP_HWNDPARENT) as usize;
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as usize;
            let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as usize;
            let mut rect = RECT::default();
            let _ = GetWindowRect(hwnd, &mut rect);
            let dpi = GetDpiForWindow(hwnd);
            let awareness =
                GetAwarenessFromDpiAwarenessContext(GetWindowDpiAwarenessContext(hwnd));

            WindowSnapshot {
                handle: handle_str(hwnd),
                class,
                parent: handle_str(parent),
                parent_or_owner: format!("0x{owner:X}"),
                exists: IsWindow(Some(hwnd)).as_bool(),
                visible: IsWindowVisible(hwnd).as_bool(),
                no_activate: (ex_style & WS_EX_NOACTIVATE.0 as usize) != 0,
                click_through: (ex_style & WS_EX_TRANSPARENT.0 as usize) != 0,
                bounds_px: NativeRect {
                    left: rect.left,
                    top: rect.top,
                    right: rect.right,
                    bottom: rect.bottom,
                },
                style: format!("0x{style:X}"),
                ex_style: format!("0x{ex_style:X}"),
                dpi,
                dpi_awareness: awareness.0,
            }
        }
    }

    pub fn child_snapshots(parent: HWND) -> Vec<WindowSnapshot> {
        let mut out = Vec::new();
        unsafe {
            let mut child = GetTopWindow(Some(parent)).ok();
            while let Some(c) = child {
                if c.0.is_null() {
                    break;
                }
                out.push(snapshot(c));
                child = GetWindow(c, GW_HWNDNEXT).ok();
            }
        }
        out
    }

    pub fn mouse_activate(hwnd: HWND) -> u32 {
        unsafe {
            let root = GetAncestor(hwnd, GA_ROOT);
            let res = SendMessageW(
                hwnd,
                0x0021, // WM_MOUSEACTIVATE
                Some(WPARAM(root.0 as usize)),
                Some(LPARAM(((0x0201isize) << 16) | 1)),
            );
            res.0 as u32
        }
    }

    pub fn primary_bottom_taskbar() -> Result<HWND> {
        unsafe {
            let hwnd = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null())
                .map_err(|_| anyhow::anyhow!("primary Explorer taskbar not found"))?;
            let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let _ = GetMonitorInfoW(mon, &mut info);
            let mut r = RECT::default();
            let _ = GetWindowRect(hwnd, &mut r);
            if r.right - r.left <= r.bottom - r.top
                || r.bottom < info.rcMonitor.bottom - 4
                || r.bottom > info.rcMonitor.bottom + 4
                || r.top >= info.rcMonitor.bottom - 4
            {
                bail!("T0 only supports a visible primary bottom taskbar");
            }
            Ok(hwnd)
        }
    }

    pub fn taskbar_container(taskbar: HWND, mode: &str) -> Result<HWND> {
        if mode == "taskbar" {
            return Ok(taskbar);
        }
        if mode == "auto" {
            let ver = operating_system();
            if !ver.error.is_empty() {
                bail!("{}", ver.error);
            }
            if ver.build >= 22000 {
                return Ok(taskbar);
            }
        }
        unsafe {
            for name in [w!("ReBarWindow32"), w!("WorkerW")] {
                if let Ok(h) = FindWindowExW(Some(taskbar), None, name, PCWSTR::null()) {
                    if !h.0.is_null() {
                        return Ok(h);
                    }
                }
            }
        }
        bail!("classic taskbar container not found")
    }

    pub struct ProbeHarness {
        pub main_hwnd: HWND,
        pub lyrics_hwnd: Option<HWND>,
        orig_style: isize,
        orig_ex_style: isize,
        orig_owner: isize,
        pub attached_parent: Option<HWND>,
    }

    impl ProbeHarness {
        pub fn new() -> Result<Self> {
            unsafe {
                let hinst = GetModuleHandleW(None)?;
                let wc_main = WNDCLASSW {
                    lpfnWndProc: Some(wnd_proc),
                    hInstance: hinst.into(),
                    lpszClassName: w!("LiltTaskbarProbeMain"),
                    ..Default::default()
                };
                RegisterClassW(&wc_main);
                let wc_lyr = WNDCLASSW {
                    lpfnWndProc: Some(wnd_proc),
                    hInstance: hinst.into(),
                    lpszClassName: w!("LiltTaskbarProbeLyrics"),
                    ..Default::default()
                };
                RegisterClassW(&wc_lyr);

                let main_hwnd = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("LiltTaskbarProbeMain"),
                    w!("Lilt · taskbar T0 probe"),
                    WS_OVERLAPPEDWINDOW,
                    120,
                    120,
                    460,
                    180,
                    None,
                    None,
                    Some(hinst.into()),
                    None,
                )?;
                let _ = ShowWindow(main_hwnd, SW_SHOWNOACTIVATE);
                pump();
                let mut rig = Self {
                    main_hwnd,
                    lyrics_hwnd: None,
                    orig_style: 0,
                    orig_ex_style: 0,
                    orig_owner: 0,
                    attached_parent: None,
                };
                rig.new_lyrics()?;
                Ok(rig)
            }
        }

        pub fn new_lyrics(&mut self) -> Result<()> {
            unsafe {
                let hinst = GetModuleHandleW(None)?;
                let hwnd = CreateWindowExW(
                    WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
                    w!("LiltTaskbarProbeLyrics"),
                    w!("Lilt · taskbar T0 lyrics"),
                    WS_POPUP,
                    0,
                    0,
                    280,
                    42,
                    None,
                    None,
                    Some(hinst.into()),
                    None,
                )?;
                let no_border: u32 = 0xFFFFFFFE;
                let no_corners = DWMWCP_DONOTROUND.0 as u32;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_BORDER_COLOR,
                    (&no_border as *const u32).cast(),
                    4,
                );
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_WINDOW_CORNER_PREFERENCE,
                    (&no_corners as *const u32).cast(),
                    4,
                );
                self.lyrics_hwnd = Some(hwnd);
                self.place_floating();
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                pump();
            }
            Ok(())
        }

        pub fn place_floating(&self) {
            let Some(hwnd) = self.lyrics_hwnd else {
                return;
            };
            unsafe {
                let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                let mut info = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                let _ = GetMonitorInfoW(mon, &mut info);
                let dpi = GetDpiForWindow(hwnd).max(96) as i32;
                let w = 280 * dpi / 96;
                let h = 42 * dpi / 96;
                let x = info.rcWork.left + (info.rcWork.right - info.rcWork.left - w) / 2;
                let y = info.rcWork.bottom - h - 60;
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    x,
                    y,
                    w,
                    h,
                    SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                );
                pump();
            }
        }

        pub fn attach(&mut self, taskbar: HWND, mode: &str) -> Result<()> {
            let Some(hwnd) = self.lyrics_hwnd else {
                bail!("lyrics window missing");
            };
            let parent = taskbar_container(taskbar, mode)?;
            unsafe {
                self.orig_style = GetWindowLongPtrW(hwnd, GWL_STYLE);
                self.orig_ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                self.orig_owner = GetWindowLongPtrW(hwnd, GWLP_HWNDPARENT);

                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND((-2isize) as *mut _)), // HWND_NOTOPMOST
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
                let _ = SetParent(hwnd, Some(parent));
                if GetAncestor(hwnd, GA_PARENT) != parent {
                    bail!("Explorer reparent rejected");
                }
                self.attached_parent = Some(parent);
                let new_style = (self.orig_style & !(WS_POPUP.0 as isize))
                    | (WS_CHILD.0 as isize)
                    | (WS_VISIBLE.0 as isize);
                let new_ex = (self.orig_ex_style
                    & !((WS_EX_TOOLWINDOW.0 | WS_EX_TOPMOST.0) as isize))
                    | (WS_EX_NOACTIVATE.0 as isize);
                SetWindowLongPtrW(hwnd, GWL_STYLE, new_style);
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex);

                let mut client = RECT::default();
                let _ = GetClientRect(parent, &mut client);
                let scale = GetDpiForWindow(parent).max(96) as i32;
                let w = (280 * scale / 96).min(client.right);
                let h = (42 * scale / 96).min(client.bottom);
                let y = (client.bottom - h) / 2;
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOP),
                    12,
                    y,
                    w,
                    h,
                    SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                );
                pump();
            }
            Ok(())
        }

        pub fn detach(&mut self) -> Result<()> {
            let Some(parent) = self.attached_parent.take() else {
                return Ok(());
            };
            let Some(hwnd) = self.lyrics_hwnd else {
                return Ok(());
            };
            unsafe {
                if !IsWindow(Some(hwnd)).as_bool() {
                    return Ok(());
                }
                let _ = SetParent(hwnd, None);
                SetWindowLongPtrW(hwnd, GWL_STYLE, self.orig_style);
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, self.orig_ex_style);
                SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, self.orig_owner);
                pump();
                if GetAncestor(hwnd, GA_PARENT) == parent
                    || (GetWindowLongPtrW(hwnd, GWL_STYLE) & (WS_CHILD.0 as isize)) != 0
                {
                    bail!("lyrics window remained an Explorer child after detach");
                }
            }
            Ok(())
        }

        pub fn recreate(&mut self) -> Result<()> {
            if let Some(h) = self.lyrics_hwnd.take() {
                unsafe {
                    let _ = DestroyWindow(h);
                    pump();
                }
            }
            self.new_lyrics()
        }
    }

    impl Drop for ProbeHarness {
        fn drop(&mut self) {
            let _ = self.detach();
            unsafe {
                if let Some(h) = self.lyrics_hwnd.take() {
                    let _ = DestroyWindow(h);
                }
                let _ = DestroyWindow(self.main_hwnd);
                pump();
            }
        }
    }

    fn pump() {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

#[cfg(not(target_os = "windows"))]
mod win_taskbar {
    use anyhow::Result;
    use super::{OsVersion, WindowSnapshot};

    #[derive(Clone, Copy)]
    pub struct DummyHwnd;
    pub fn handle_str(_: DummyHwnd) -> String { "0x0".into() }
    pub fn foreground() -> DummyHwnd { DummyHwnd }
    pub fn operating_system() -> OsVersion { OsVersion::default() }
    pub fn snapshot(_: DummyHwnd) -> WindowSnapshot { WindowSnapshot::default() }
    pub fn child_snapshots(_: DummyHwnd) -> Vec<WindowSnapshot> { Vec::new() }
    pub fn mouse_activate(_: DummyHwnd) -> u32 { 0 }
    pub fn primary_bottom_taskbar() -> Result<DummyHwnd> { Ok(DummyHwnd) }
    pub struct ProbeHarness {
        pub main_hwnd: DummyHwnd,
        pub lyrics_hwnd: Option<DummyHwnd>,
        pub attached_parent: Option<DummyHwnd>,
    }
    impl ProbeHarness {
        pub fn new() -> Result<Self> {
            Ok(Self { main_hwnd: DummyHwnd, lyrics_hwnd: Some(DummyHwnd), attached_parent: None })
        }
        pub fn place_floating(&self) {}
        pub fn attach(&mut self, _: DummyHwnd, _: &str) -> Result<()> { Ok(()) }
        pub fn detach(&mut self) -> Result<()> { Ok(()) }
        pub fn recreate(&mut self) -> Result<()> { Ok(()) }
    }
}

fn write_report(path: &Path, report: &Report) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let mut json = serde_json::to_string_pretty(report)?;
    json.push('\n');
    fs::write(path, json)?;
    Ok(())
}

fn record_sample(rig: &win_taskbar::ProbeHarness, phase: &str, builds: usize) -> Sample {
    let lyr = rig
        .lyrics_hwnd
        .map(win_taskbar::snapshot)
        .unwrap_or_default();
    let ma = rig
        .lyrics_hwnd
        .map(win_taskbar::mouse_activate)
        .unwrap_or(0);
    let host_children = rig
        .attached_parent
        .map(win_taskbar::child_snapshots)
        .unwrap_or_default();
    Sample {
        phase: phase.to_string(),
        at: Utc::now(),
        lyrics: lyr,
        main: win_taskbar::snapshot(rig.main_hwnd),
        foreground: win_taskbar::handle_str(win_taskbar::foreground()),
        thread_focus: "0x0".to_string(),
        synthetic_mouse_activate_result: ma,
        host_children_top_to_bottom: host_children,
        lyrics_builds: builds,
        error: String::new(),
    }
}

fn parse_go_duration(s: &str) -> Result<Duration> {
    let s = s.trim();
    if let Some(ms) = s.strip_suffix("ms") {
        return Ok(Duration::from_millis(ms.parse()?));
    }
    if let Some(sec) = s.strip_suffix('s') {
        return Ok(Duration::from_secs(sec.parse()?));
    }
    if let Some(min) = s.strip_suffix('m') {
        return Ok(Duration::from_secs(min.parse::<u64>()? * 60));
    }
    Ok(Duration::from_secs(s.parse()?))
}

fn run_probe(parent_mode: &str, duration: Duration, report_path: &Path) -> Result<()> {
    let _sample_lines = lilt_lyrics::build_lyrics("[00:01.00]晴天 · 君をのせて", "", "");
    let mut report = Report {
        started: Utc::now(),
        os: win_taskbar::operating_system(),
        parent_mode: parent_mode.to_string(),
        initial_foreground: win_taskbar::handle_str(win_taskbar::foreground()),
        limitations: vec![
            "Fixed 280 DIP taskbar region; no automatic free-space detection or task-list resizing.".into(),
            "Primary bottom taskbar only; the program refuses side/top taskbars.".into(),
            "Native parent/style checks do not establish all DPI, auto-hide, Explorer-restart or fullscreen behavior.".into(),
        ],
        ..Default::default()
    };

    let mut rig = win_taskbar::ProbeHarness::new()?;
    let mut builds = 1usize;
    let half = duration / 2;

    std::thread::sleep(half);
    report.samples.push(record_sample(&rig, "floating", builds));
    write_report(report_path, &report)?;

    std::thread::sleep(half);
    match win_taskbar::primary_bottom_taskbar() {
        Ok(tb) => {
            report.taskbar = win_taskbar::snapshot(tb);
            if let Err(err) = rig.attach(tb, parent_mode) {
                report.error = err.to_string();
            } else {
                builds += 1;
                std::thread::sleep(half);
                report.samples.push(record_sample(&rig, "embedded", builds));
                write_report(report_path, &report)?;

                std::thread::sleep(half);
                if let Err(err) = rig.detach() {
                    report.error = err.to_string();
                } else {
                    rig.place_floating();
                    builds += 1;
                    std::thread::sleep(half);
                    report.samples.push(record_sample(&rig, "detached", builds));
                    write_report(report_path, &report)?;

                    std::thread::sleep(half);
                    if let Err(err) = rig.recreate() {
                        report.error = err.to_string();
                    } else {
                        builds += 1;
                        std::thread::sleep(half);
                        report.samples.push(record_sample(&rig, "recreated", builds));
                    }
                }
            }
        }
        Err(err) => {
            report.error = err.to_string();
        }
    }

    let detach_ok = rig.detach().is_ok();
    drop(rig);
    report.cleanup = detach_ok;
    report.completed = report.error.is_empty();
    write_report(report_path, &report)?;
    println!("report: {}", report_path.display());
    if !report.error.is_empty() {
        bail!("{}", report.error);
    }
    Ok(())
}

fn main() -> ExitCode {
    let mut run = false;
    let mut parent_mode = String::from("auto");
    let mut duration = Duration::from_secs(3);
    let mut report_path = PathBuf::from("build/taskbar-lyrics-probe/report.json");
    let mut _capture_dir: Option<PathBuf> = None;

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        let raw = args[i].as_str();
        let norm = raw.strip_prefix("--").or_else(|| raw.strip_prefix('-')).unwrap_or(raw);
        match norm {
            "run" => run = true,
            "parent" => {
                i += 1;
                parent_mode = args.get(i).cloned().unwrap_or_default();
            }
            "duration" => {
                i += 1;
                match args.get(i).ok_or_else(|| anyhow::anyhow!("missing -duration")).and_then(|v| parse_go_duration(v)) {
                    Ok(d) => duration = d,
                    Err(e) => {
                        eprintln!("{e}");
                        return ExitCode::from(1);
                    }
                }
            }
            "report" => {
                i += 1;
                report_path = PathBuf::from(args.get(i).cloned().unwrap_or_default());
            }
            "capture-dir" => {
                i += 1;
                _capture_dir = args.get(i).map(PathBuf::from);
            }
            "h" | "help" => {
                println!(
                    "Usage: taskbar-lyrics-probe -run [-parent auto|taskbar|container] [-duration 3s] [-report path] [-capture-dir dir]"
                );
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("unknown flag '-{other}'");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    if !run {
        println!(
            "Usage: taskbar-lyrics-probe -run [-parent auto|taskbar|container] [-duration 3s] [-report path] [-capture-dir dir]"
        );
        return ExitCode::SUCCESS;
    }
    if !matches!(parent_mode.as_str(), "auto" | "taskbar" | "container") {
        eprintln!("parent must be auto, taskbar or container");
        return ExitCode::from(1);
    }
    if duration < Duration::from_secs(1) {
        eprintln!("duration must be at least 1s");
        return ExitCode::from(1);
    }

    if let Err(err) = run_probe(&parent_mode, duration, &report_path) {
        eprintln!("{err}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_duration_flags() {
        assert_eq!(parse_go_duration("3s").unwrap(), Duration::from_secs(3));
        assert_eq!(parse_go_duration("1m").unwrap(), Duration::from_secs(60));
        assert_eq!(parse_go_duration("1500ms").unwrap(), Duration::from_millis(1500));
    }
}
