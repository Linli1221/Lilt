use lilt_core::WindowState;

/// Pure-geometry clamping of a rectangle into a display work area, ensuring the
/// window remains reachable and never larger than the target work area.
pub fn clamp_rect_to_work_area(
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    work_x: i32,
    work_y: i32,
    work_w: i32,
    work_h: i32,
) -> (i32, i32, i32, i32) {
    if work_w <= 0 || work_h <= 0 {
        return (x, y, width, height);
    }
    let w = width.max(1).min(work_w);
    let h = height.max(1).min(work_h);
    let cx = x.max(work_x).min(work_x + work_w - w);
    let cy = y.max(work_y).min(work_y + work_h - h);
    (cx, cy, w, h)
}

/// Resolves target physical pixel bounds `(x, y, width, height)` from a `WindowState`.
/// Physical `pixel_*` fields take priority over logical DIPs (`width`/`height`) when either
/// `pixel_width > 0` or `pixel_height > 0` (matching `window_state_test.go`).
pub fn resolve_target_pixel_bounds(state: &WindowState, fallback_dpi: u32) -> Option<(i32, i32, i32, i32)> {
    let dpi = fallback_dpi.max(96) as i64;
    if state.pixel_width > 0 && state.pixel_height > 0 {
        Some((
            state.pixel_x,
            state.pixel_y,
            state.pixel_width,
            state.pixel_height,
        ))
    } else if state.pixel_width > 0 || state.pixel_height > 0 {
        let w = if state.pixel_width > 0 {
            state.pixel_width
        } else {
            ((state.width.max(1) as i64 * dpi + 48) / 96) as i32
        };
        let h = if state.pixel_height > 0 {
            state.pixel_height
        } else {
            ((state.height.max(1) as i64 * dpi + 48) / 96) as i32
        };
        Some((state.pixel_x, state.pixel_y, w, h))
    } else if state.width > 0 && state.height > 0 {
        let x = ((state.x as i64 * dpi) / 96) as i32;
        let y = ((state.y as i64 * dpi) / 96) as i32;
        let w = ((state.width as i64 * dpi + 48) / 96) as i32;
        let h = ((state.height as i64 * dpi + 48) / 96) as i32;
        Some((x, y, w, h))
    } else {
        None
    }
}

/// Converts physical pixel coordinates to logical 96-DPI DIPs using integer rounding.
pub fn pixels_to_dips(px: i32, py: i32, pw: i32, ph: i32, dpi: u32) -> (i32, i32, i32, i32) {
    let d = dpi.max(96) as i64;
    let scale = |v: i32| -> i32 {
        let num = v as i64 * 96;
        if num >= 0 {
            ((num + d / 2) / d) as i32
        } else {
            ((num - d / 2) / d) as i32
        }
    };
    (scale(px), scale(py), scale(pw).max(1), scale(ph).max(1))
}

#[cfg(target_os = "windows")]
mod imp {
    use std::mem::size_of;

    use lilt_core::{LiltError, Result, WindowState};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HANDLE, HWND, POINT, RECT};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITORINFO, MONITOR_DEFAULTTONEAREST, MonitorFromPoint, MonitorFromRect,
        MonitorFromWindow,
    };
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowPlacement, GetWindowRect, IsIconic, IsWindow, IsZoomed, RemovePropW, SetPropW,
        SetWindowPos, ShowWindow, SW_MAXIMIZE, SW_RESTORE, SWP_NOACTIVATE, SWP_NOZORDER,
        WINDOWPLACEMENT,
    };

    use super::{clamp_rect_to_work_area, pixels_to_dips, resolve_target_pixel_bounds};
    use crate::process::to_wide;

    pub const RESTORING_BOUNDS_PROP: &str = "LiltRestoringBounds";

    struct RestoreGuard {
        hwnd: HWND,
        prop: Vec<u16>,
    }

    impl RestoreGuard {
        fn new(hwnd: HWND) -> Self {
            let prop = to_wide(RESTORING_BOUNDS_PROP);
            unsafe {
                let _ = SetPropW(hwnd, PCWSTR(prop.as_ptr()), Some(HANDLE(1 as _)));
            }
            Self { hwnd, prop }
        }
    }

    impl Drop for RestoreGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = RemovePropW(self.hwnd, PCWSTR(self.prop.as_ptr()));
            }
        }
    }

    pub fn monitor_dpi_for_rect(rect: &RECT) -> u32 {
        let hmon = unsafe { MonitorFromRect(rect, MONITOR_DEFAULTTONEAREST) };
        let mut dpi_x = 96u32;
        let mut dpi_y = 96u32;
        if unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }.is_ok()
            && dpi_x > 0
        {
            dpi_x
        } else {
            96
        }
    }

    pub fn monitor_work_area_for_rect(rect: &RECT) -> Option<(RECT, RECT)> {
        let hmon = unsafe { MonitorFromRect(rect, MONITOR_DEFAULTTONEAREST) };
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetMonitorInfoW(hmon, &mut mi) }.as_bool() {
            Some((mi.rcMonitor, mi.rcWork))
        } else {
            None
        }
    }

    pub fn monitor_work_area_for_hwnd(hwnd: HWND) -> Option<(RECT, RECT)> {
        let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetMonitorInfoW(hmon, &mut mi) }.as_bool() {
            Some((mi.rcMonitor, mi.rcWork))
        } else {
            None
        }
    }

    /// Restores exact physical pixel bounds onto the target monitor, avoiding
    /// `WM_DPICHANGED` double-scaling drift across mixed-DPI monitors.
    pub fn restore_window_bounds(hwnd_raw: isize, state: &WindowState) -> Result<()> {
        let hwnd = HWND(hwnd_raw as *mut _);
        if hwnd.is_invalid() || !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            return Err(LiltError::InvalidInput("invalid HWND for restore_window_bounds".into()));
        }

        let probe_dpi = if state.pixel_width <= 0 && state.pixel_height <= 0 {
            let hmon = unsafe {
                MonitorFromPoint(POINT { x: state.x, y: state.y }, MONITOR_DEFAULTTONEAREST)
            };
            let mut dx = 96u32;
            let mut dy = 96u32;
            if unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) }.is_ok()
                && dx > 0
            {
                dx
            } else {
                unsafe { GetDpiForWindow(hwnd) }.max(96)
            }
        } else {
            96
        };

        let Some((tx, ty, tw, th)) = resolve_target_pixel_bounds(state, probe_dpi) else {
            if state.maximized {
                unsafe {
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                }
            }
            return Ok(());
        };

        let raw_rect = RECT {
            left: tx,
            top: ty,
            right: tx + tw,
            bottom: ty + th,
        };
        let (x, y, w, h) = if let Some((_mon, work)) = monitor_work_area_for_rect(&raw_rect) {
            clamp_rect_to_work_area(
                tx,
                ty,
                tw,
                th,
                work.left,
                work.top,
                work.right - work.left,
                work.bottom - work.top,
            )
        } else {
            (tx, ty, tw, th)
        };

        let _guard = RestoreGuard::new(hwnd);

        if unsafe { IsIconic(hwnd).as_bool() || IsZoomed(hwnd).as_bool() } {
            unsafe {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
        }

        // Two-pass SetWindowPos: pass 1 moves the window to the target monitor so
        // its per-monitor DPI updates (and any WM_DPICHANGED is absorbed); pass 2
        // re-applies the exact physical pixel coordinates & size at the target DPI.
        let flags = SWP_NOZORDER | SWP_NOACTIVATE;
        unsafe { SetWindowPos(hwnd, None, x, y, w, h, flags) }
            .map_err(|e| LiltError::Other(format!("SetWindowPos pass 1 failed: {e}")))?;
        unsafe { SetWindowPos(hwnd, None, x, y, w, h, flags) }
            .map_err(|e| LiltError::Other(format!("SetWindowPos pass 2 failed: {e}")))?;

        if state.maximized {
            unsafe {
                let _ = ShowWindow(hwnd, SW_MAXIMIZE);
            }
        }

        Ok(())
    }

    pub fn capture_window_bounds(hwnd_raw: isize, prev: Option<&WindowState>) -> Result<WindowState> {
        let hwnd = HWND(hwnd_raw as *mut _);
        if hwnd.is_invalid() || !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            return Err(LiltError::InvalidInput("invalid HWND for capture_window_bounds".into()));
        }

        let maximized = unsafe { IsZoomed(hwnd) }.as_bool();
        let minimized = unsafe { IsIconic(hwnd) }.as_bool();

        let rect = if !maximized && !minimized {
            let mut r = RECT::default();
            unsafe { GetWindowRect(hwnd, &mut r) }
                .map_err(|e| LiltError::Other(format!("GetWindowRect failed: {e}")))?;
            r
        } else {
            let mut wp = WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            if unsafe { GetWindowPlacement(hwnd, &mut wp) }.is_ok()
                && wp.rcNormalPosition.right > wp.rcNormalPosition.left
                && wp.rcNormalPosition.bottom > wp.rcNormalPosition.top
            {
                // rcNormalPosition is in workspace coordinates; convert back to screen pixels.
                if let Some((mon, work)) = monitor_work_area_for_rect(&wp.rcNormalPosition) {
                    let dx = work.left - mon.left;
                    let dy = work.top - mon.top;
                    RECT {
                        left: wp.rcNormalPosition.left + dx,
                        top: wp.rcNormalPosition.top + dy,
                        right: wp.rcNormalPosition.right + dx,
                        bottom: wp.rcNormalPosition.bottom + dy,
                    }
                } else {
                    wp.rcNormalPosition
                }
            } else if let Some(p) = prev.filter(|s| s.pixel_width > 0 && s.pixel_height > 0) {
                RECT {
                    left: p.pixel_x,
                    top: p.pixel_y,
                    right: p.pixel_x + p.pixel_width,
                    bottom: p.pixel_y + p.pixel_height,
                }
            } else {
                let mut r = RECT::default();
                unsafe { GetWindowRect(hwnd, &mut r) }
                    .map_err(|e| LiltError::Other(format!("GetWindowRect fallback failed: {e}")))?;
                r
            }
        };

        let pw = (rect.right - rect.left).max(1);
        let ph = (rect.bottom - rect.top).max(1);
        let dpi = monitor_dpi_for_rect(&rect).max(unsafe { GetDpiForWindow(hwnd) }).max(96);
        let (x, y, width, height) = pixels_to_dips(rect.left, rect.top, pw, ph, dpi);

        Ok(WindowState {
            x,
            y,
            width,
            height,
            maximized,
            full_screen: prev.map_or(false, |s| s.full_screen),
            pixel_x: rect.left,
            pixel_y: rect.top,
            pixel_width: pw,
            pixel_height: ph,
        })
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use lilt_core::{LiltError, Result, WindowState};

    pub fn restore_window_bounds(_hwnd: isize, _state: &WindowState) -> Result<()> {
        Err(LiltError::Unsupported("Windows only".into()))
    }

    pub fn capture_window_bounds(_hwnd: isize, prev: Option<&WindowState>) -> Result<WindowState> {
        Ok(prev.copied().unwrap_or_default())
    }
}

pub use imp::*;
