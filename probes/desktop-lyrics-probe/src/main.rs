//! Native Win32 desktop-lyrics overlay diagnostic probe (port of `cmd/desktop-lyrics-probe`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use lilt_core::{LyricFrameSnapshot, Settings};
use serde::Serialize;

#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct NativeRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct NativePoint {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopLyricsSnapshot {
    pub enabled: bool,
    pub locked: bool,
    pub main_visible: bool,
    pub double_line: bool,
    pub window_exists: bool,
    pub visible: bool,
    pub handle: String,
    pub owner: String,
    pub owner_is_main: bool,
    pub no_activate: bool,
    pub tool_window: bool,
    pub topmost: bool,
    pub click_through: bool,
    pub hit_is_lyrics: bool,
    pub foreground_is_lyrics: bool,
    pub bounds_px: NativeRect,
    pub client_bounds_px: NativeRect,
    pub client_origin_px: NativePoint,
    pub client_fills_window: bool,
}

#[cfg(target_os = "windows")]
mod win_probe {
    use lilt_core::Settings;
    use windows::core::w;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{ClientToScreen, MonitorFromWindow, GetMonitorInfoW, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetAncestor,
        GetClientRect, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, IsWindowVisible,
        PeekMessageW, RegisterClassW, SetWindowLongPtrW, SetWindowPos, ShowWindow,
        TranslateMessage, WindowFromPoint, GA_ROOT, GWL_EXSTYLE, GWLP_HWNDPARENT, HWND_TOPMOST,
        MSG, PM_REMOVE, SW_HIDE, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, WINDOW_EX_STYLE, WNDCLASSW, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_OVERLAPPEDWINDOW, WS_POPUP,
    };

    use super::{DesktopLyricsSnapshot, NativePoint, NativeRect};

    pub struct DesktopProbeRig {
        main_hwnd: HWND,
        lyrics_hwnd: Option<HWND>,
        main_visible: bool,
        bounds: (i32, i32, i32, i32),
    }

    impl DesktopProbeRig {
        pub fn new() -> anyhow::Result<Self> {
            unsafe {
                let hinst = GetModuleHandleW(None)?;
                let main_wc = WNDCLASSW {
                    lpfnWndProc: Some(wnd_proc),
                    hInstance: hinst.into(),
                    lpszClassName: w!("LiltDesktopLyricsProbeMain"),
                    ..Default::default()
                };
                RegisterClassW(&main_wc);
                let lyr_wc = WNDCLASSW {
                    lpfnWndProc: Some(wnd_proc),
                    hInstance: hinst.into(),
                    lpszClassName: w!("LiltDesktopLyricsProbeOverlay"),
                    ..Default::default()
                };
                RegisterClassW(&lyr_wc);

                let main_hwnd = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("LiltDesktopLyricsProbeMain"),
                    w!("Lilt Lyrics Probe"),
                    WS_OVERLAPPEDWINDOW,
                    120,
                    120,
                    580,
                    300,
                    None,
                    None,
                    Some(hinst.into()),
                    None,
                )?;
                let _ = ShowWindow(main_hwnd, SW_SHOWNOACTIVATE);
                pump();
                Ok(Self {
                    main_hwnd,
                    lyrics_hwnd: None,
                    main_visible: true,
                    bounds: (260, 720, 760, 140),
                })
            }
        }

        pub fn set_enabled(&mut self, enabled: bool, locked: bool) -> anyhow::Result<()> {
            if !enabled {
                if let Some(h) = self.lyrics_hwnd.take() {
                    unsafe {
                        let _ = DestroyWindow(h);
                        pump();
                    }
                }
                return Ok(());
            }
            if self.lyrics_hwnd.is_none() {
                unsafe {
                    let hinst = GetModuleHandleW(None)?;
                    let mut ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
                    if locked {
                        ex |= WS_EX_TRANSPARENT;
                    }
                    let (x, y, w, h) = self.bounds;
                    let hwnd = CreateWindowExW(
                        ex,
                        w!("LiltDesktopLyricsProbeOverlay"),
                        w!("桌面歌词"),
                        WS_POPUP,
                        x,
                        y,
                        w,
                        h,
                        Some(self.main_hwnd),
                        None,
                        Some(hinst.into()),
                        None,
                    )?;
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    pump();
                    self.lyrics_hwnd = Some(hwnd);
                }
            } else {
                self.set_locked(locked);
            }
            Ok(())
        }

        pub fn set_locked(&self, locked: bool) {
            let Some(hwnd) = self.lyrics_hwnd else {
                return;
            };
            unsafe {
                let cur = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
                let next = if locked {
                    cur | WS_EX_TRANSPARENT.0
                } else {
                    cur & !WS_EX_TRANSPARENT.0
                };
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next as isize);
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
                pump();
            }
        }

        pub fn resize_width(&mut self, delta: i32) {
            self.bounds.2 = (self.bounds.2 + delta).max(200);
            if let Some(hwnd) = self.lyrics_hwnd {
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        self.bounds.0,
                        self.bounds.1,
                        self.bounds.2,
                        self.bounds.3,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    pump();
                }
            }
        }

        pub fn move_by(&mut self, dx: i32, dy: i32) {
            self.bounds.0 += dx;
            self.bounds.1 += dy;
            if let Some(hwnd) = self.lyrics_hwnd {
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        self.bounds.0,
                        self.bounds.1,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    pump();
                }
            }
        }

        pub fn snap_to_bottom_edge(&mut self) {
            let target = self.lyrics_hwnd.unwrap_or(self.main_hwnd);
            unsafe {
                let mon = MonitorFromWindow(target, MONITOR_DEFAULTTONEAREST);
                let mut mi = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetMonitorInfoW(mon, &mut mi).as_bool() {
                    self.bounds.1 = mi.rcWork.bottom - self.bounds.3;
                    if let Some(hwnd) = self.lyrics_hwnd {
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            self.bounds.0,
                            self.bounds.1,
                            self.bounds.2,
                            self.bounds.3,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                        pump();
                    }
                }
            }
        }

        pub fn set_main_visible(&mut self, visible: bool) {
            self.main_visible = visible;
            unsafe {
                let _ = ShowWindow(
                    self.main_hwnd,
                    if visible {
                        SW_SHOWNOACTIVATE
                    } else {
                        SW_HIDE
                    },
                );
                if visible {
                    if let Some(h) = self.lyrics_hwnd {
                        let _ = SetWindowPos(
                            h,
                            Some(HWND_TOPMOST),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                        );
                    }
                }
                pump();
            }
        }

        pub fn snapshot(&self, settings: &Settings) -> DesktopLyricsSnapshot {
            let mut out = DesktopLyricsSnapshot {
                enabled: settings.desktop_lyrics,
                locked: settings.desktop_lyrics_locked,
                main_visible: self.main_visible,
                double_line: settings.desktop_lyrics_double_line,
                ..Default::default()
            };
            let Some(hwnd) = self.lyrics_hwnd else {
                return out;
            };
            unsafe {
                let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as usize;
                let owner = GetWindowLongPtrW(hwnd, GWLP_HWNDPARENT);
                let fg = GetForegroundWindow();
                let mut wr = RECT::default();
                let _ = GetWindowRect(hwnd, &mut wr);
                let mut cr = RECT::default();
                let _ = GetClientRect(hwnd, &mut cr);
                let mut origin = POINT::default();
                let _ = ClientToScreen(hwnd, &mut origin);

                let hit_pt = POINT {
                    x: (wr.left + wr.right) / 2,
                    y: (wr.top + wr.bottom) / 2,
                };
                let hit = WindowFromPoint(hit_pt);
                let root = GetAncestor(hit, GA_ROOT);

                out.window_exists = true;
                out.visible = IsWindowVisible(hwnd).as_bool();
                out.handle = format!("0x{:X}", hwnd.0 as usize);
                out.owner = format!("0x{:X}", owner as usize);
                out.owner_is_main = owner == self.main_hwnd.0 as isize;
                out.no_activate = (ex & WS_EX_NOACTIVATE.0 as usize) != 0;
                out.tool_window = (ex & WS_EX_TOOLWINDOW.0 as usize) != 0;
                out.topmost = (ex & WS_EX_TOPMOST.0 as usize) != 0;
                out.click_through = (ex & WS_EX_TRANSPARENT.0 as usize) != 0;
                out.hit_is_lyrics = root == hwnd;
                out.foreground_is_lyrics = fg == hwnd;
                out.bounds_px = NativeRect {
                    left: wr.left,
                    top: wr.top,
                    right: wr.right,
                    bottom: wr.bottom,
                };
                out.client_bounds_px = NativeRect {
                    left: cr.left,
                    top: cr.top,
                    right: cr.right,
                    bottom: cr.bottom,
                };
                out.client_origin_px = NativePoint {
                    x: origin.x,
                    y: origin.y,
                };
                out.client_fills_window = origin.x == wr.left
                    && origin.y == wr.top
                    && cr.right == (wr.right - wr.left)
                    && cr.bottom == (wr.bottom - wr.top);
            }
            out
        }
    }

    impl Drop for DesktopProbeRig {
        fn drop(&mut self) {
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
mod win_probe {
    use lilt_core::Settings;
    use super::DesktopLyricsSnapshot;

    pub struct DesktopProbeRig;
    impl DesktopProbeRig {
        pub fn new() -> anyhow::Result<Self> {
            Ok(Self)
        }
        pub fn set_enabled(&mut self, _enabled: bool, _locked: bool) -> anyhow::Result<()> {
            Ok(())
        }
        pub fn set_locked(&self, _locked: bool) {}
        pub fn resize_width(&mut self, _delta: i32) {}
        pub fn move_by(&mut self, _dx: i32, _dy: i32) {}
        pub fn snap_to_bottom_edge(&mut self) {}
        pub fn set_main_visible(&mut self, _visible: bool) {}
        pub fn snapshot(&self, settings: &Settings) -> DesktopLyricsSnapshot {
            DesktopLyricsSnapshot {
                enabled: settings.desktop_lyrics,
                locked: settings.desktop_lyrics_locked,
                double_line: settings.desktop_lyrics_double_line,
                ..Default::default()
            }
        }
    }
}

fn sample_snapshot(primary: &str, translation: &str, settings: &Settings) -> LyricFrameSnapshot {
    let lrc = format!("[00:01.00]{primary}");
    let trans = if translation.is_empty() {
        String::new()
    } else {
        format!("[00:01.00]{translation}")
    };
    let lines = lilt_lyrics::build_lyrics(&lrc, &trans, "");
    let cfg = lilt_lyrics::SnapshotConfig {
        track_id: 1,
        track_title: "歌词验证",
        artist_names: "Lilt",
        playing: false,
        lyrics_loaded: true,
        position_ms: 4500,
        duration_ms: 60_000,
        double_line: settings.desktop_lyrics_double_line,
        desktop_color_hex: &settings.desktop_lyrics_color,
        ..Default::default()
    };
    lilt_lyrics::build_frame_snapshot(&lines, &cfg)
}

fn run_desktop_lyrics_probe(dir: &Path, duration: Duration, check: bool) -> Result<()> {
    let abs_dir = if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        std::env::current_dir()?.join(dir)
    };
    fs::create_dir_all(abs_dir.join("data"))?;
    fs::create_dir_all(abs_dir.join("cache"))?;

    let mut settings = Settings {
        desktop_lyrics: true,
        ..Default::default()
    };
    let mut rig = win_probe::DesktopProbeRig::new()?;
    rig.set_enabled(true, settings.desktop_lyrics_locked)?;
    let mut _lyric_snap = sample_snapshot("风吹过遥远的山海", "", &settings);

    if check {
        let mut results: BTreeMap<&str, DesktopLyricsSnapshot> = BTreeMap::new();
        let stages: [(&str, Box<dyn FnMut(&mut win_probe::DesktopProbeRig, &mut Settings, &mut LyricFrameSnapshot) -> Result<()>>); 21] = [
            ("shown", Box::new(|_, _, _| Ok(()))),
            ("resized", Box::new(|r, _, _| { r.resize_width(40); Ok(()) })),
            ("long-line", Box::new(|_, s, l| { *l = sample_snapshot("让每个平凡瞬间化作旋律，陪伴我们走过漫长的夜晚，一起听见那些熟悉的声音", "", s); Ok(()) })),
            ("short-line", Box::new(|_, s, l| { *l = sample_snapshot("我们一起听音乐", "", s); Ok(()) })),
            ("double-line", Box::new(|_, s, l| { s.desktop_lyrics_double_line = true; *l = sample_snapshot("我们一起听音乐", "让声音陪伴远方", s); Ok(()) })),
            ("single-line", Box::new(|_, s, _| { s.desktop_lyrics_double_line = false; Ok(()) })),
            ("translated-double-line", Box::new(|_, s, l| { s.desktop_lyrics_double_line = true; *l = sample_snapshot("Let the music carry us home", "让音乐陪伴我们回家", s); Ok(()) })),
            ("translated-single-line", Box::new(|_, s, _| { s.desktop_lyrics_double_line = false; Ok(()) })),
            ("main-hidden", Box::new(|r, _, _| { r.set_main_visible(false); Ok(()) })),
            ("locked", Box::new(|r, s, _| { s.desktop_lyrics_locked = true; r.set_locked(true); Ok(()) })),
            ("locked-moved", Box::new(|r, _, _| { r.move_by(32, -32); Ok(()) })),
            ("unlocked", Box::new(|r, s, _| { s.desktop_lyrics_locked = false; r.set_locked(false); Ok(()) })),
            ("closed", Box::new(|r, s, _| { s.desktop_lyrics = false; r.set_enabled(false, s.desktop_lyrics_locked) })),
            ("reopened", Box::new(|r, s, _| { s.desktop_lyrics = true; r.set_enabled(true, s.desktop_lyrics_locked)?; r.set_main_visible(true); Ok(()) })),
            ("locked-again", Box::new(|r, s, _| { s.desktop_lyrics_locked = true; r.set_locked(true); Ok(()) })),
            ("closed-while-locked", Box::new(|r, s, _| { s.desktop_lyrics = false; r.set_enabled(false, s.desktop_lyrics_locked) })),
            ("restored-locked", Box::new(|r, s, _| { s.desktop_lyrics = true; r.set_enabled(true, s.desktop_lyrics_locked) })),
            ("bottom-edge", Box::new(|r, _, _| { r.snap_to_bottom_edge(); Ok(()) })),
            ("unlocked-bottom-edge", Box::new(|r, s, _| { s.desktop_lyrics_locked = false; r.set_locked(false); r.snap_to_bottom_edge(); Ok(()) })),
            ("idle-locked", Box::new(|r, s, _| { s.desktop_lyrics_locked = true; r.set_locked(true); Ok(()) })),
            ("idle-unlocked", Box::new(|r, s, _| { s.desktop_lyrics_locked = false; r.set_locked(false); Ok(()) })),
        ];

        for (name, mut action) in stages {
            eprintln!("lyrics-probe action={name}");
            action(&mut rig, &mut settings, &mut _lyric_snap)?;
            let snap = rig.snapshot(&settings);
            eprintln!(
                "lyrics-probe snapshot={name} locked={}",
                settings.desktop_lyrics_locked
            );
            results.insert(name, snap);
        }
        let report_path = abs_dir.join("native-report.json");
        let mut json = serde_json::to_string_pretty(&results)?;
        json.push('\n');
        fs::write(&report_path, json)?;
        println!("wrote {}", report_path.display());
    } else if !duration.is_zero() {
        std::thread::sleep(duration.min(Duration::from_secs(2)));
    }
    Ok(())
}

fn parse_go_duration(s: &str) -> Result<Duration> {
    let s = s.trim();
    if s == "0" {
        return Ok(Duration::ZERO);
    }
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

fn main() -> Result<()> {
    let mut output = PathBuf::from("build/desktop-lyrics-probe");
    let mut duration = Duration::from_secs(120);
    let mut check = false;

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        let raw = args[i].as_str();
        let norm = raw.strip_prefix("--").or_else(|| raw.strip_prefix('-')).unwrap_or(raw);
        match norm {
            "output" => {
                i += 1;
                output = PathBuf::from(args.get(i).context("missing value for -output")?);
            }
            "duration" => {
                i += 1;
                let v = args.get(i).context("missing value for -duration")?;
                duration = parse_go_duration(v)?;
            }
            "check" => check = true,
            "h" | "help" => {
                println!("Usage: desktop-lyrics-probe [-output dir] [-duration 2m] [-check]");
                return Ok(());
            }
            other => bail!("unknown flag '-{other}'"),
        }
        i += 1;
    }

    run_desktop_lyrics_probe(&output, duration, check)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_go_durations() {
        assert_eq!(parse_go_duration("0").unwrap(), Duration::ZERO);
        assert_eq!(parse_go_duration("2m").unwrap(), Duration::from_secs(120));
        assert_eq!(parse_go_duration("45s").unwrap(), Duration::from_secs(45));
        assert_eq!(parse_go_duration("300ms").unwrap(), Duration::from_millis(300));
    }
}
