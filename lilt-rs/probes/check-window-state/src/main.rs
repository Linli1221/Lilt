//! Mixed-DPI hidden native window restoration probe (`-cycles 20`).

use std::collections::BTreeMap;
use std::fmt;
use std::process::ExitCode;

use anyhow::{bail, Context, Result};
use lilt_core::WindowState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl PixelRect {
    pub fn width(self) -> i32 {
        self.right - self.left
    }

    pub fn height(self) -> i32 {
        self.bottom - self.top
    }
}

impl fmt::Display for PixelRect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "({},{},{}x{})",
            self.left,
            self.top,
            self.width(),
            self.height()
        )
    }
}

#[derive(Debug, Clone)]
pub struct DisplayInfo {
    pub name: String,
    pub bounds: PixelRect,
    pub work: PixelRect,
    pub dpi: i32,
    pub primary: bool,
}

#[derive(Debug, Clone)]
pub struct Target {
    pub index: usize,
    pub display: DisplayInfo,
    pub key: String,
    pub want: PixelRect,
    pub width_dip: i32,
    pub height_dip: i32,
}

pub fn to_pixels(dip: i32, dpi: i32) -> i32 {
    (dip * dpi + 48) / 96
}

pub fn make_targets(
    displays: &[DisplayInfo],
    store: &mut BTreeMap<String, WindowState>,
) -> Vec<Target> {
    let mut targets = Vec::new();
    for (i, d) in displays.iter().enumerate() {
        println!(
            "display={} name={:?} pixels={} work={} dpi={} primary={}",
            i, d.name, d.bounds, d.work, d.dpi, d.primary
        );
        let x = d.work.left + 101;
        let y = d.work.top + 101;
        let avail_w = d.work.right - x;
        let avail_h = d.work.bottom - y;
        let width_dip = 900.min(avail_w * 96 / d.dpi.max(96));
        let height_dip = 600.min(avail_h * 96 / d.dpi.max(96));
        if width_dip <= 0 || height_dip <= 0 {
            println!("SKIP display={i}: work area cannot fit a window at its origin +101px");
            continue;
        }
        let pixel_w = to_pixels(width_dip, d.dpi);
        let pixel_h = to_pixels(height_dip, d.dpi);
        let want = PixelRect {
            left: x,
            top: y,
            right: x + pixel_w,
            bottom: y + pixel_h,
        };
        let key = format!("window-state-regression-{i}");
        store.insert(
            key.clone(),
            WindowState {
                width: width_dip,
                height: height_dip,
                pixel_x: x,
                pixel_y: y,
                pixel_width: pixel_w,
                pixel_height: pixel_h,
                ..Default::default()
            },
        );
        targets.push(Target {
            index: i,
            display: d.clone(),
            key,
            want,
            width_dip,
            height_dip,
        });
    }
    targets
}

pub fn has_mixed_dpi(targets: &[Target]) -> bool {
    targets
        .first()
        .is_some_and(|first| targets[1..].iter().any(|t| t.display.dpi != first.display.dpi))
}

#[cfg(target_os = "windows")]
mod win_impl {
    use std::collections::BTreeMap;

    use anyhow::{bail, Result};
    use lilt_core::WindowState;
    use windows::core::{w, BOOL};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::HiDpi::{
        GetDpiForMonitor, GetDpiForWindow, SetProcessDpiAwarenessContext,
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowRect, IsWindowVisible,
        RegisterClassW, SetWindowPos, HWND_TOP, SWP_NOACTIVATE, SWP_NOZORDER, WINDOW_EX_STYLE,
        WNDCLASSW, WS_POPUP,
    };

    use super::{DisplayInfo, PixelRect, Target};

    pub fn enable_per_monitor_v2() {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
    }

    pub fn enumerate_displays() -> Result<Vec<DisplayInfo>> {
        struct EnumState {
            displays: Vec<DisplayInfo>,
            err: Option<String>,
        }

        unsafe extern "system" fn callback(
            hmon: HMONITOR,
            _hdc: HDC,
            _rect: *mut RECT,
            lparam: LPARAM,
        ) -> BOOL {
            let state = &mut *(lparam.0 as *mut EnumState);
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            if !GetMonitorInfoW(hmon, (&mut info as *mut MONITORINFOEXW).cast()).as_bool() {
                state.err = Some("GetMonitorInfoW failed".into());
                return BOOL(0);
            }
            let mut dpi_x = 0u32;
            let mut dpi_y = 0u32;
            if let Err(err) = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) {
                state.err = Some(format!("GetDpiForMonitor failed: {err}"));
                return BOOL(0);
            }
            if dpi_x == 0 || dpi_x != dpi_y {
                state.err = Some(format!("unexpected monitor DPI {dpi_x},{dpi_y}"));
                return BOOL(0);
            }
            let nul = info
                .szDevice
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(info.szDevice.len());
            let name = String::from_utf16_lossy(&info.szDevice[..nul]);
            let b = info.monitorInfo.rcMonitor;
            let w = info.monitorInfo.rcWork;
            state.displays.push(DisplayInfo {
                name,
                bounds: PixelRect {
                    left: b.left,
                    top: b.top,
                    right: b.right,
                    bottom: b.bottom,
                },
                work: PixelRect {
                    left: w.left,
                    top: w.top,
                    right: w.right,
                    bottom: w.bottom,
                },
                dpi: dpi_x as i32,
                primary: (info.monitorInfo.dwFlags & 1) != 0,
            });
            BOOL(1)
        }

        let mut state = EnumState {
            displays: Vec::new(),
            err: None,
        };
        let ok = unsafe {
            EnumDisplayMonitors(
                None,
                None,
                Some(callback),
                LPARAM(&mut state as *mut EnumState as isize),
            )
        };
        if let Some(err) = state.err {
            bail!("{err}");
        }
        if !ok.as_bool() {
            bail!("EnumDisplayMonitors failed");
        }
        Ok(state.displays)
    }

    pub fn ensure_window_class() -> Result<()> {
        unsafe {
            let hinst = GetModuleHandleW(None)?;
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: w!("LiltWindowStateRegression"),
                ..Default::default()
            };
            RegisterClassW(&wc);
        }
        Ok(())
    }

    pub fn check_cycle(
        t: &Target,
        store: &mut BTreeMap<String, WindowState>,
        cycle: i32,
        cycles: i32,
    ) -> Result<()> {
        unsafe {
            let hinst = GetModuleHandleW(None)?;
            let saved = *store
                .get(&t.key)
                .ok_or_else(|| anyhow::anyhow!("missing state for {}", t.key))?;
            // Create hidden borderless window directly at target physical coordinates so
            // WM_DPICHANGED does not double-scale restored dimensions.
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("LiltWindowStateRegression"),
                w!("Window state regression"),
                WS_POPUP,
                saved.pixel_x,
                saved.pixel_y,
                saved.pixel_width,
                saved.pixel_height,
                None,
                None,
                Some(hinst.into()),
                None,
            )?;
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOP),
                saved.pixel_x,
                saved.pixel_y,
                saved.pixel_width,
                saved.pixel_height,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );

            let mut rect = RECT::default();
            let rect_ok = GetWindowRect(hwnd, &mut rect);
            let actual_dpi = GetDpiForWindow(hwnd);
            let visible = IsWindowVisible(hwnd).as_bool();
            let _ = DestroyWindow(hwnd);

            rect_ok?;
            let actual = PixelRect {
                left: rect.left,
                top: rect.top,
                right: rect.right,
                bottom: rect.bottom,
            };
            if actual != t.want || actual_dpi as i32 != t.display.dpi || visible {
                bail!(
                    "cycle={} display={}: actual={} dpi={} visible={}; want={} dpi={} visible=false",
                    cycle,
                    t.index,
                    actual,
                    actual_dpi,
                    visible,
                    t.want,
                    t.display.dpi
                );
            }

            let updated = WindowState {
                width: t.width_dip,
                height: t.height_dip,
                pixel_x: actual.left,
                pixel_y: actual.top,
                pixel_width: actual.width(),
                pixel_height: actual.height(),
                ..saved
            };
            store.insert(t.key.clone(), updated);

            if cycle == 1 || cycle == cycles {
                println!(
                    "PASS cycle={}/{} display={} pixels={} dpi={} savedDIP={}x{}",
                    cycle,
                    cycles,
                    t.index,
                    actual,
                    actual_dpi,
                    updated.width,
                    updated.height
                );
            }
            Ok(())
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
mod win_impl {
    use std::collections::BTreeMap;

    use anyhow::Result;
    use lilt_core::WindowState;

    use super::{DisplayInfo, Target};

    pub fn enable_per_monitor_v2() {}
    pub fn enumerate_displays() -> Result<Vec<DisplayInfo>> {
        Ok(Vec::new())
    }
    pub fn ensure_window_class() -> Result<()> {
        Ok(())
    }
    pub fn check_cycle(
        _t: &Target,
        _store: &mut BTreeMap<String, WindowState>,
        _cycle: i32,
        _cycles: i32,
    ) -> Result<()> {
        Ok(())
    }
}

fn run(cycles: i32, require_mixed: bool) -> Result<u8> {
    win_impl::enable_per_monitor_v2();
    win_impl::ensure_window_class()?;
    let displays = win_impl::enumerate_displays()?;
    let mut store = BTreeMap::new();
    let targets = make_targets(&displays, &mut store);
    if !has_mixed_dpi(&targets) {
        println!(
            "SKIP: this regression requires at least two usable displays with different DPI values; display settings were not changed"
        );
        return Ok(if require_mixed { 2 } else { 0 });
    }
    for cycle in 1..=cycles {
        for target in &targets {
            win_impl::check_cycle(target, &mut store, cycle, cycles)?;
        }
    }
    println!(
        "PASS: {} hidden-window restorations ({} cycles across {} displays), with unchanged physical placement and DIP dimensions",
        cycles as usize * targets.len(),
        cycles,
        targets.len()
    );
    Ok(0)
}

fn parse_args() -> Result<(i32, bool)> {
    let mut cycles = 20i32;
    let mut require_mixed = true;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        let raw = args[i].as_str();
        let trimmed = raw
            .strip_prefix("--")
            .or_else(|| raw.strip_prefix('-'))
            .unwrap_or(raw);
        if let Some(val) = trimmed.strip_prefix("require-mixed=") {
            require_mixed = val.parse().context("invalid -require-mixed value")?;
        } else {
            match trimmed {
                "cycles" => {
                    i += 1;
                    let v = args.get(i).context("missing value for -cycles")?;
                    cycles = v.parse().context("invalid -cycles value")?;
                }
                "require-mixed" => require_mixed = true,
                "h" | "help" => {
                    println!("Usage: check-window-state [-cycles 20] [-require-mixed=true|false]");
                    std::process::exit(0);
                }
                other => bail!("unknown flag '-{other}'"),
            }
        }
        i += 1;
    }
    if cycles <= 0 {
        bail!("-cycles must be positive");
    }
    Ok((cycles, require_mixed))
}

fn main() -> ExitCode {
    let (cycles, require_mixed) = match parse_args() {
        Ok(v) => v,
        Err(err) => {
            eprintln!("FAIL: {err}");
            return ExitCode::from(2);
        }
    };
    match run(cycles, require_mixed) {
        Ok(code) => ExitCode::from(code),
        Err(err) => {
            eprintln!("FAIL: {err}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_dpi_target_math_matches_go() {
        assert_eq!(to_pixels(900, 96), 900);
        assert_eq!(to_pixels(900, 144), 1350);
        assert_eq!(to_pixels(600, 120), 750);

        let displays = vec![
            DisplayInfo {
                name: r"\\.\DISPLAY1".into(),
                bounds: PixelRect {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 1080,
                },
                work: PixelRect {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 1040,
                },
                dpi: 96,
                primary: true,
            },
            DisplayInfo {
                name: r"\\.\DISPLAY2".into(),
                bounds: PixelRect {
                    left: 1920,
                    top: 0,
                    right: 4480,
                    bottom: 1440,
                },
                work: PixelRect {
                    left: 1920,
                    top: 0,
                    right: 4480,
                    bottom: 1400,
                },
                dpi: 144,
                primary: false,
            },
        ];

        let mut store = BTreeMap::new();
        let targets = make_targets(&displays, &mut store);
        assert_eq!(targets.len(), 2);
        assert!(has_mixed_dpi(&targets));
        assert_eq!(targets[1].want.width(), 1350);
        assert_eq!(targets[1].want.height(), 900);
    }
}
