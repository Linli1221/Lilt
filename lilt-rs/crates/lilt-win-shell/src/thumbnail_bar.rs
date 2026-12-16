use std::sync::Arc;

use lilt_core::MediaCommand;

pub const THUMBNAIL_ICON_SIZE: u32 = 64;
pub const THBN_CLICKED: u16 = 0x1800;

pub const THUMB_ID_PREV: u32 = 0;
pub const THUMB_ID_TOGGLE: u32 = 1;
pub const THUMB_ID_NEXT: u32 = 2;

/// Decodes a `WM_COMMAND` `(wparam, lparam)` pair for a taskbar thumbnail toolbar click.
///
/// Mirrors the `mygo-v1.0.0-beta.13-windows-window.patch` fix: Windows 10 Explorer
/// can supply a non-zero `lParam` (the HWND), so we intentionally do NOT require `lParam == 0`.
pub fn decode_thumbnail_command(wparam: usize, _lparam: isize) -> Option<MediaCommand> {
    let hiword = ((wparam >> 16) & 0xFFFF) as u16;
    if hiword != THBN_CLICKED {
        return None;
    }
    let id = (wparam & 0xFFFF) as u32;
    match id {
        THUMB_ID_PREV => Some(MediaCommand::Previous),
        THUMB_ID_TOGGLE => Some(MediaCommand::TogglePlay),
        THUMB_ID_NEXT => Some(MediaCommand::Next),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThumbnailIconKind {
    Prev,
    Play,
    Pause,
    Next,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThumbnailState {
    pub enabled: bool,
    pub playing: bool,
    pub dark: bool,
}

/// Renders a 64x64 premultiplied-alpha or straight RGBA icon matching Go's `thumbnail_bar.go`
/// (`Radix Sage 12` dark `#eceeed` / light `#1a211e`).
pub fn render_thumbnail_icon_rgba(kind: ThumbnailIconKind, dark: bool) -> Vec<u8> {
    let size = THUMBNAIL_ICON_SIZE as usize;
    let mut buf = vec![0u8; size * size * 4];
    let (r, g, b): (u8, u8, u8) = if dark {
        (0xEC, 0xEE, 0xED)
    } else {
        (0x1A, 0x21, 0x1E)
    };

    // 4x4 supersampling on a 24x24 SVG viewBox
    let sub = 4;
    let inv_sub2 = 1.0f32 / (sub * sub) as f32;
    for py in 0..size {
        for px in 0..size {
            let mut cov = 0.0f32;
            for sy in 0..sub {
                for sx in 0..sub {
                    let fx = (px as f32 + (sx as f32 + 0.5) / sub as f32) * (24.0 / size as f32);
                    let fy = (py as f32 + (sy as f32 + 0.5) / sub as f32) * (24.0 / size as f32);
                    cov += sample_icon_coverage(kind, fx, fy);
                }
            }
            let alpha = (cov * inv_sub2).clamp(0.0, 1.0);
            let a = (alpha * 255.0).round() as u8;
            let idx = (py * size + px) * 4;
            buf[idx] = r;
            buf[idx + 1] = g;
            buf[idx + 2] = b;
            buf[idx + 3] = a;
        }
    }
    buf
}

fn sample_icon_coverage(kind: ThumbnailIconKind, x: f32, y: f32) -> f32 {
    match kind {
        ThumbnailIconKind::Prev => {
            // Scale 0.56 around (12, 12), mirrored horizontally, 0.86 opacity
            let lx = (x - 12.0) / 0.56 + 12.0;
            let ly = (y - 12.0) / 0.56 + 12.0;
            let mx = 24.0 - lx;
            if inside_next_glyphs(mx, ly) {
                0.86
            } else {
                0.0
            }
        }
        ThumbnailIconKind::Next => {
            let lx = (x - 12.0) / 0.56 + 12.0;
            let ly = (y - 12.0) / 0.56 + 12.0;
            if inside_next_glyphs(lx, ly) {
                0.86
            } else {
                0.0
            }
        }
        ThumbnailIconKind::Play => {
            let lx = (x - 11.6) / 0.66 + 12.0;
            let ly = (y - 12.0) / 0.66 + 12.0;
            if inside_rounded_triangle(lx, ly, (7.0, 4.6), (7.0, 19.4), (19.6, 12.0), 0.7) {
                1.0
            } else {
                0.0
            }
        }
        ThumbnailIconKind::Pause => {
            let lx = (x - 12.0) / 0.62 + 12.0;
            let ly = (y - 12.0) / 0.62 + 12.0;
            if inside_rounded_rect(lx, ly, 5.5, 4.0, 10.0, 20.0, 1.4)
                || inside_rounded_rect(lx, ly, 14.0, 4.0, 18.5, 20.0, 1.4)
            {
                1.0
            } else {
                0.0
            }
        }
    }
}

fn inside_next_glyphs(x: f32, y: f32) -> bool {
    inside_rounded_triangle(x, y, (3.0, 5.6), (3.0, 18.4), (12.8, 12.0), 0.6)
        || inside_rounded_triangle(x, y, (10.5, 5.6), (10.5, 18.4), (20.3, 12.0), 0.6)
}

fn inside_rounded_rect(x: f32, y: f32, l: f32, t: f32, r: f32, b: f32, rad: f32) -> bool {
    let cx = (l + r) * 0.5;
    let cy = (t + b) * 0.5;
    let hx = (r - l) * 0.5 - rad;
    let hy = (b - t) * 0.5 - rad;
    let dx = (x - cx).abs() - hx;
    let dy = (y - cy).abs() - hy;
    let ox = dx.max(0.0);
    let oy = dy.max(0.0);
    let dist = (ox * ox + oy * oy).sqrt() + dx.max(dy).min(0.0) - rad;
    dist <= 0.0
}

fn inside_rounded_triangle(
    px: f32,
    py: f32,
    a: (f32, f32),
    b: (f32, f32),
    c: (f32, f32),
    radius: f32,
) -> bool {
    // Signed distance to triangle shrunk by `radius`
    let dist = sd_triangle(px, py, a, b, c);
    dist <= -radius * 0.15
}

fn sd_triangle(px: f32, py: f32, p0: (f32, f32), p1: (f32, f32), p2: (f32, f32)) -> f32 {
    let e0 = (p1.0 - p0.0, p1.1 - p0.1);
    let e1 = (p2.0 - p1.0, p2.1 - p1.1);
    let e2 = (p0.0 - p2.0, p0.1 - p2.1);

    let v0 = (px - p0.0, py - p0.1);
    let v1 = (px - p1.0, py - p1.1);
    let v2 = (px - p2.0, py - p2.1);

    let clamp01 = |t: f32| t.clamp(0.0, 1.0);
    let dot = |u: (f32, f32), v: (f32, f32)| u.0 * v.0 + u.1 * v.1;
    let pq = |v: (f32, f32), e: (f32, f32)| {
        let t = clamp01(dot(v, e) / dot(e, e).max(1e-6));
        (v.0 - e.0 * t, v.1 - e.1 * t)
    };

    let pq0 = pq(v0, e0);
    let pq1 = pq(v1, e1);
    let pq2 = pq(v2, e2);

    let s = (e0.0 * e2.1 - e0.1 * e2.0).signum();
    let d0 = (dot(pq0, pq0), s * (v0.0 * e0.1 - v0.1 * e0.0));
    let d1 = (dot(pq1, pq1), s * (v1.0 * e1.1 - v1.1 * e1.0));
    let d2 = (dot(pq2, pq2), s * (v2.0 * e2.1 - v2.1 * e2.0));

    let min_d2 = d0.0.min(d1.0).min(d2.0);
    let min_s = d0.1.min(d1.1).min(d2.1);
    -min_d2.sqrt() * min_s.signum()
}

pub type MediaCommandCallback = Arc<dyn Fn(MediaCommand) + Send + Sync>;
pub type ThemeChangedCallback = Arc<dyn Fn(bool) + Send + Sync>;

#[cfg(target_os = "windows")]
mod imp {
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, OnceLock};

    use lilt_core::{LiltError, Result};
    use parking_lot::Mutex;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BITMAPV5HEADER, BI_BITFIELDS, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject,
        GetDC, ReleaseDC,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    };
    use windows::Win32::UI::Shell::{
        DefSubclassProc, ITaskbarList3, RemoveWindowSubclass, SetWindowSubclass, THBF_DISABLED,
        THBF_ENABLED, THB_FLAGS, THB_ICON, THB_TOOLTIP, THUMBBUTTON, TaskbarList,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateIconIndirect, DestroyIcon, HICON, ICONINFO, IsIconic, IsWindow, PostMessageW,
        RegisterWindowMessageW, SetForegroundWindow, SetPropW, ShowWindow, SW_RESTORE, SW_SHOW,
        WM_COMMAND, WM_DPICHANGED, WM_NCDESTROY, WM_SETTINGCHANGE, WM_THEMECHANGED, WM_USER,
    };

    use super::{
        MediaCommandCallback, THUMBNAIL_ICON_SIZE, THUMB_ID_NEXT, THUMB_ID_PREV, THUMB_ID_TOGGLE,
        ThemeChangedCallback, ThumbnailIconKind, ThumbnailState, decode_thumbnail_command,
        render_thumbnail_icon_rgba,
    };
    use crate::process::{MAIN_WINDOW_PROP, WM_LILT_WAKE, to_wide, wake_message_id};
    use crate::theme::{system_uses_dark_theme, taskbar_uses_dark_theme};
    use crate::window_state::RESTORING_BOUNDS_PROP;

    const SUBCLASS_ID: usize = 0x4C49_4C54; // "LILT"
    const WM_LILT_THUMB_SYNC: u32 = WM_USER + 0x42;

    struct IconSet {
        prev: HICON,
        play: HICON,
        pause: HICON,
        next: HICON,
    }

    unsafe impl Send for IconSet {}
    unsafe impl Sync for IconSet {}

    impl IconSet {
        fn create(dark: bool) -> Result<Self> {
            Ok(Self {
                prev: create_hicon_from_rgba(&render_thumbnail_icon_rgba(
                    ThumbnailIconKind::Prev,
                    dark,
                ))?,
                play: create_hicon_from_rgba(&render_thumbnail_icon_rgba(
                    ThumbnailIconKind::Play,
                    dark,
                ))?,
                pause: create_hicon_from_rgba(&render_thumbnail_icon_rgba(
                    ThumbnailIconKind::Pause,
                    dark,
                ))?,
                next: create_hicon_from_rgba(&render_thumbnail_icon_rgba(
                    ThumbnailIconKind::Next,
                    dark,
                ))?,
            })
        }
    }

    impl Drop for IconSet {
        fn drop(&mut self) {
            unsafe {
                let _ = DestroyIcon(self.prev);
                let _ = DestroyIcon(self.play);
                let _ = DestroyIcon(self.pause);
                let _ = DestroyIcon(self.next);
            }
        }
    }

    fn create_hicon_from_rgba(rgba: &[u8]) -> Result<HICON> {
        let w = THUMBNAIL_ICON_SIZE as i32;
        let h = THUMBNAIL_ICON_SIZE as i32;
        let bi = BITMAPV5HEADER {
            bV5Size: size_of::<BITMAPV5HEADER>() as u32,
            bV5Width: w,
            bV5Height: -h, // top-down DIB
            bV5Planes: 1,
            bV5BitCount: 32,
            bV5Compression: BI_BITFIELDS,
            bV5RedMask: 0x00FF_0000,
            bV5GreenMask: 0x0000_FF00,
            bV5BlueMask: 0x0000_00FF,
            bV5AlphaMask: 0xFF00_0000,
            ..Default::default()
        };

        let mut bits: *mut c_void = std::ptr::null_mut();
        let hdc = unsafe { GetDC(None) };
        let color_bmp = unsafe {
            CreateDIBSection(
                Some(hdc),
                (&bi as *const BITMAPV5HEADER).cast(),
                DIB_RGB_COLORS,
                &mut bits,
                None,
                0,
            )
        };
        unsafe {
            ReleaseDC(None, hdc);
        }
        let color_bmp = color_bmp.map_err(|e| LiltError::Other(format!("CreateDIBSection: {e}")))?;
        if bits.is_null() {
            unsafe {
                let _ = DeleteObject(color_bmp.into());
            }
            return Err(LiltError::Other("CreateDIBSection returned null bits".into()));
        }

        // Convert RGBA to BGRA
        let pixel_count = (w * h) as usize;
        let dst = unsafe { std::slice::from_raw_parts_mut(bits.cast::<u8>(), pixel_count * 4) };
        for i in 0..pixel_count {
            let s = i * 4;
            dst[s] = rgba[s + 2];
            dst[s + 1] = rgba[s + 1];
            dst[s + 2] = rgba[s];
            dst[s + 3] = rgba[s + 3];
        }

        let mask_bmp = unsafe { CreateBitmap(w, h, 1, 1, None) };
        let icon_info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let hicon = unsafe { CreateIconIndirect(&icon_info) };
        unsafe {
            let _ = DeleteObject(color_bmp.into());
            if !mask_bmp.is_invalid() {
                let _ = DeleteObject(mask_bmp.into());
            }
        }
        hicon.map_err(|e| LiltError::Other(format!("CreateIconIndirect failed: {e}")))
    }

    struct DesiredThumbState {
        playing: bool,
        can_prev: bool,
        can_next: bool,
    }

    struct SubclassInner {
        hwnd: HWND,
        taskbar_btn_msg: u32,
        wake_msg: u32,
        restoring_prop: Vec<u16>,
        on_media: MediaCommandCallback,
        on_theme: Option<ThemeChangedCallback>,
        desired: Mutex<DesiredThumbState>,
        theme_dirty: AtomicBool,
    }

    unsafe impl Send for SubclassInner {}
    unsafe impl Sync for SubclassInner {}

    struct UiThreadComState {
        taskbar: Option<ITaskbarList3>,
        installed: bool,
        last_state: Option<ThumbnailState>,
        dark_icons: Option<IconSet>,
        light_icons: Option<IconSet>,
    }

    impl UiThreadComState {
        fn new() -> Self {
            Self {
                taskbar: None,
                installed: false,
                last_state: None,
                dark_icons: None,
                light_icons: None,
            }
        }

        fn ensure_taskbar(&mut self) -> Option<&ITaskbarList3> {
            if self.taskbar.is_none() {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                    if let Ok(tb) =
                        CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER)
                    {
                        if tb.HrInit().is_ok() {
                            self.taskbar = Some(tb);
                        }
                    }
                }
            }
            self.taskbar.as_ref()
        }

        fn icons(&mut self, dark: bool) -> Result<&IconSet> {
            let slot = if dark {
                &mut self.dark_icons
            } else {
                &mut self.light_icons
            };
            if slot.is_none() {
                *slot = Some(IconSet::create(dark)?);
            }
            Ok(slot.as_ref().expect("just initialized"))
        }

        fn sync(&mut self, inner: &SubclassInner) {
            let desired = inner.desired.lock();
            let enabled = desired.can_prev || desired.can_next || desired.playing;
            let playing = desired.playing;
            let can_prev = desired.can_prev;
            let can_next = desired.can_next;
            drop(desired);

            let theme_dirty = inner.theme_dirty.swap(false, Ordering::AcqRel);
            let dark = if !self.installed || theme_dirty {
                taskbar_uses_dark_theme()
            } else {
                self.last_state.map_or_else(taskbar_uses_dark_theme, |s| s.dark)
            };

            let next_state = ThumbnailState {
                enabled,
                playing,
                dark,
            };
            if self.installed && self.last_state == Some(next_state) && !theme_dirty {
                return;
            }

            let Ok(icons) = self.icons(dark) else {
                return;
            };
            let prev_icon = icons.prev;
            let toggle_icon = if playing { icons.pause } else { icons.play };
            let next_icon = icons.next;

            let Some(tb) = self.ensure_taskbar().cloned() else {
                return;
            };

            let make_button = |id: u32, icon: HICON, tip: &str, button_enabled: bool| -> THUMBBUTTON {
                let mut sz_tip = [0u16; 260];
                let wide = to_wide(tip);
                let copy_len = wide.len().min(sz_tip.len());
                sz_tip[..copy_len].copy_from_slice(&wide[..copy_len]);
                THUMBBUTTON {
                    dwMask: THB_ICON | THB_TOOLTIP | THB_FLAGS,
                    iId: id,
                    iBitmap: 0,
                    hIcon: icon,
                    szTip: sz_tip,
                    dwFlags: if button_enabled {
                        THBF_ENABLED
                    } else {
                        THBF_DISABLED
                    },
                }
            };

            let toggle_tip = if playing { "暂停" } else { "播放" };
            let buttons = [
                make_button(THUMB_ID_PREV, prev_icon, "上一首", can_prev),
                make_button(THUMB_ID_TOGGLE, toggle_icon, toggle_tip, enabled || can_prev || can_next),
                make_button(THUMB_ID_NEXT, next_icon, "下一首", can_next),
            ];

            let res = unsafe {
                if !self.installed {
                    tb.ThumbBarAddButtons(inner.hwnd, &buttons)
                } else {
                    tb.ThumbBarUpdateButtons(inner.hwnd, &buttons)
                }
            };

            if res.is_ok() {
                self.installed = true;
                self.last_state = Some(next_state);
            }
        }
    }

    struct SubclassPayload {
        inner: Arc<SubclassInner>,
        com: UiThreadComState,
    }

    fn taskbar_button_created_msg() -> u32 {
        static MSG: OnceLock<u32> = OnceLock::new();
        *MSG.get_or_init(|| {
            let wide = to_wide("TaskbarButtonCreated");
            unsafe { RegisterWindowMessageW(PCWSTR(wide.as_ptr())) }
        })
    }

    unsafe extern "system" fn main_subclass_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        uid_subclass: usize,
        dw_ref_data: usize,
    ) -> LRESULT {
        let payload = unsafe { &mut *(dw_ref_data as *mut SubclassPayload) };

        if msg == payload.inner.taskbar_btn_msg && payload.inner.taskbar_btn_msg != 0 {
            payload.com.installed = false;
            payload.com.last_state = None;
            payload.com.sync(&payload.inner);
        } else if msg == WM_LILT_THUMB_SYNC {
            payload.com.sync(&payload.inner);
            return LRESULT(0);
        } else if msg == WM_COMMAND {
            if let Some(cmd) = decode_thumbnail_command(wparam.0, lparam.0) {
                (payload.inner.on_media)(cmd);
                return LRESULT(0);
            }
        } else if msg == WM_DPICHANGED {
            let prop_ptr = payload.inner.restoring_prop.as_ptr();
            if !unsafe { windows::Win32::UI::WindowsAndMessaging::GetPropW(hwnd, PCWSTR(prop_ptr)) }
                .is_invalid()
            {
                return LRESULT(0);
            }
        } else if msg == WM_SETTINGCHANGE || msg == WM_THEMECHANGED {
            payload.inner.theme_dirty.store(true, Ordering::Release);
            payload.com.sync(&payload.inner);
            if let Some(cb) = &payload.inner.on_theme {
                cb(system_uses_dark_theme());
            }
        } else if msg == WM_LILT_WAKE
            || (payload.inner.wake_msg != 0 && msg == payload.inner.wake_msg)
        {
            unsafe {
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                } else {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                }
                let _ = SetForegroundWindow(hwnd);
            }
            return LRESULT(0);
        } else if msg == WM_NCDESTROY {
            unsafe {
                let _ = RemoveWindowSubclass(hwnd, Some(main_subclass_proc), uid_subclass);
                drop(Box::from_raw(dw_ref_data as *mut SubclassPayload));
            }
            return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
        }

        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    }

    pub struct MainWindowSubclass {
        inner: Arc<SubclassInner>,
    }

    impl MainWindowSubclass {
        pub fn attach(
            hwnd_raw: isize,
            on_media: MediaCommandCallback,
            on_theme: Option<ThemeChangedCallback>,
        ) -> Result<Self> {
            let hwnd = HWND(hwnd_raw as *mut _);
            if hwnd.is_invalid() || !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
                return Err(LiltError::InvalidInput("invalid main window HWND".into()));
            }

            let main_prop = to_wide(MAIN_WINDOW_PROP);
            unsafe {
                let _ = SetPropW(hwnd, PCWSTR(main_prop.as_ptr()), Some(HANDLE(1 as _)));
            }

            let inner = Arc::new(SubclassInner {
                hwnd,
                taskbar_btn_msg: taskbar_button_created_msg(),
                wake_msg: wake_message_id(),
                restoring_prop: to_wide(RESTORING_BOUNDS_PROP),
                on_media,
                on_theme,
                desired: Mutex::new(DesiredThumbState {
                    playing: false,
                    can_prev: false,
                    can_next: false,
                }),
                theme_dirty: AtomicBool::new(false),
            });

            let payload = Box::new(SubclassPayload {
                inner: Arc::clone(&inner),
                com: UiThreadComState::new(),
            });
            let ptr = Box::into_raw(payload);

            let ok = unsafe {
                SetWindowSubclass(
                    hwnd,
                    Some(main_subclass_proc),
                    SUBCLASS_ID,
                    ptr as usize,
                )
            };
            if !ok.as_bool() {
                unsafe {
                    drop(Box::from_raw(ptr));
                }
                return Err(LiltError::Other("SetWindowSubclass on main window failed".into()));
            }

            let _ = unsafe { PostMessageW(Some(hwnd), WM_LILT_THUMB_SYNC, WPARAM(0), LPARAM(0)) };
            Ok(Self { inner })
        }

        pub fn update(&self, playing: bool, can_prev: bool, can_next: bool) -> Result<()> {
            {
                let mut d = self.inner.desired.lock();
                d.playing = playing;
                d.can_prev = can_prev;
                d.can_next = can_next;
            }
            if unsafe { IsWindow(Some(self.inner.hwnd)) }.as_bool() {
                let _ = unsafe {
                    PostMessageW(Some(self.inner.hwnd), WM_LILT_THUMB_SYNC, WPARAM(0), LPARAM(0))
                };
            }
            Ok(())
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use lilt_core::Result;

    use super::{MediaCommandCallback, ThemeChangedCallback};

    pub struct MainWindowSubclass;

    impl MainWindowSubclass {
        pub fn attach(
            _hwnd: isize,
            _on_media: MediaCommandCallback,
            _on_theme: Option<ThemeChangedCallback>,
        ) -> Result<Self> {
            Ok(Self)
        }

        pub fn update(&self, _playing: bool, _can_prev: bool, _can_next: bool) -> Result<()> {
            Ok(())
        }
    }
}

pub use imp::MainWindowSubclass;
