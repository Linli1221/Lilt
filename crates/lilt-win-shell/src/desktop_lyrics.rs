use std::sync::Arc;
use std::time::{Duration, Instant};

use lilt_core::WindowState;

pub const DEFAULT_DESKTOP_LYRICS_WIDTH: i32 = 760;
pub const DEFAULT_DESKTOP_LYRICS_HEIGHT: i32 = 180;
pub const DESKTOP_LYRICS_MIN_WIDTH: i32 = 320;
pub const DESKTOP_LYRICS_MAX_WIDTH: i32 = 1800;
pub const DESKTOP_LYRICS_SETTLE_DELAY: Duration = Duration::from_millis(500);

pub type BoundsSettledCallback = Arc<dyn Fn(WindowState) + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopLyricsAction {
    FontSizeChanged(u32),
    LockedChanged(bool),
    Closed,
}

pub type DesktopLyricsActionCallback = Arc<dyn Fn(DesktopLyricsAction) + Send + Sync>;

/// Debounces move/resize events before persisting bounds (`window-state-settle.patch`).
#[derive(Debug)]
pub struct SettleDebouncer {
    delay: Duration,
    pending_since: Option<Instant>,
    dirty: bool,
}

impl SettleDebouncer {
    pub fn new(delay: Duration) -> Self {
        Self {
            delay,
            pending_since: None,
            dirty: false,
        }
    }

    /// Marks bounds as changed at `now`; resets the settle deadline.
    pub fn mark_changed(&mut self, now: Instant) {
        self.pending_since = Some(now);
        self.dirty = true;
    }

    /// Returns `true` exactly once when `now >= last_change + delay` while dirty.
    pub fn poll_settled(&mut self, now: Instant) -> bool {
        if !self.dirty {
            return false;
        }
        let Some(since) = self.pending_since else {
            return false;
        };
        if now.saturating_duration_since(since) >= self.delay {
            self.dirty = false;
            self.pending_since = None;
            true
        } else {
            false
        }
    }

    pub fn cancel(&mut self) {
        self.dirty = false;
        self.pending_since = None;
    }
}

pub fn clamp_desktop_font_size(size: f32) -> f32 {
    if !size.is_finite() || size <= 0.0 {
        32.0
    } else {
        size.clamp(18.0, 64.0)
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use std::mem::size_of;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, mpsc};
    use std::thread::JoinHandle;
    use std::time::Instant;

    use lilt_core::{LiltError, LyricFrameSnapshot, MediaCommand, Result, WindowState};
    use parking_lot::Mutex;
    use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
    use windows::Win32::Graphics::Direct2D::{
        D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_ROUNDED_RECT,
    };
    use windows::Win32::Graphics::Dwm::{
        DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
        DwmSetWindowAttribute,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        ReleaseCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        GetWindowLongPtrW, GetWindowRect, GWL_EXSTYLE, HMENU, HTCAPTION, KillTimer, LoadCursorW,
        LWA_ALPHA, MSG, PostQuitMessage, PostThreadMessageW, RegisterClassExW,
        SPI_SETWORKAREA, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
        SW_HIDE, SW_SHOWNOACTIVATE, SendMessageW, SetCursor, SetLayeredWindowAttributes, SetTimer,
        SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, WM_DESTROY,
        WM_DISPLAYCHANGE, WM_EXITSIZEMOVE, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOVE,
        WM_NCLBUTTONDOWN, WM_QUIT, WM_SETTINGCHANGE, WM_SIZE, WM_TIMER, WM_USER, WNDCLASSEXW,
        WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
        WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
    };
    use windows::core::PCWSTR;
    use windows_numerics::Vector2;

    const WM_MOUSELEAVE: u32 = 0x02A3;

    use super::{
        BoundsSettledCallback, DEFAULT_DESKTOP_LYRICS_HEIGHT, DEFAULT_DESKTOP_LYRICS_WIDTH,
        DESKTOP_LYRICS_MAX_WIDTH, DESKTOP_LYRICS_MIN_WIDTH, DESKTOP_LYRICS_SETTLE_DELAY,
        DesktopLyricsAction, DesktopLyricsActionCallback, SettleDebouncer, clamp_desktop_font_size,
    };
    use crate::d2d_renderer::{
        D2DRenderContext, DCompSurface, LayeredD2DSurface, argb_color, d2d_color,
        desktop_lyric_word_argb, effective_desktop_palette,
    };
    use crate::process::to_wide;
    use crate::thumbnail_bar::MediaCommandCallback;
    use crate::window_state::{
        capture_window_bounds, clamp_rect_to_work_area, monitor_work_area_for_hwnd,
        monitor_work_area_for_rect, restore_window_bounds,
    };

    const WM_DESKTOP_CMD: u32 = WM_USER + 0x70;
    const TIMER_TICK_ID: usize = 1;
    const TIMER_SETTLE_ID: usize = 2;
    const TOOLBAR_HEIGHT: f32 = 44.0;

    enum SurfaceKind {
        DComp(DCompSurface),
        Layered(LayeredD2DSurface),
    }

    impl SurfaceKind {
        fn resize(&mut self, ctx: &D2DRenderContext, w: u32, h: u32) -> Result<()> {
            match self {
                Self::DComp(s) => s.resize(ctx, w, h),
                Self::Layered(s) => s.resize(ctx, w, h),
            }
        }
        fn begin_draw(&self, ctx: &D2DRenderContext) -> Result<()> {
            match self {
                Self::DComp(s) => s.begin_draw(ctx),
                Self::Layered(s) => s.begin_draw(ctx),
            }
        }
        fn end_draw_and_present(&self, ctx: &D2DRenderContext, hwnd: HWND) -> Result<()> {
            match self {
                Self::DComp(s) => s.end_draw_and_commit(ctx),
                Self::Layered(s) => s.end_draw_and_present(ctx, hwnd),
            }
        }
    }

    enum DesktopCmd {
        SetEnabled(bool),
        SetLocked(bool),
        SetFontSize(f32),
        SetFontFamily(String),
        SetColor(String),
        SetDoubleLine(bool),
        RestoreBounds(WindowState),
        UpdateSnapshot(Box<LyricFrameSnapshot>),
        Shutdown,
    }

    struct DesktopShared {
        snapshot: LyricFrameSnapshot,
        snapshot_at: Instant,
        enabled: bool,
        locked: bool,
        font_size: f32,
        font_family: String,
        color_hex: String,
        double_line: bool,
        hovered: bool,
        hovered_btn: Option<usize>,
        resizing_width: bool,
        resize_last_x: i32,
        desired_height: i32,
        last_content_height: i32,
    }

    struct DesktopHost {
        shared: Arc<Mutex<DesktopShared>>,
        on_media: MediaCommandCallback,
        on_action: Option<DesktopLyricsActionCallback>,
        on_settled: Option<BoundsSettledCallback>,
        hwnd: HWND,
        d2d: D2DRenderContext,
        surface: SurfaceKind,
        visible: bool,
        tick_timer_active: bool,
        settle: SettleDebouncer,
        settle_timer_active: bool,
        suppress_settle_once: bool,
    }

    #[derive(Clone, Copy)]
    enum HitZone {
        DragWindow,
        ResizeRightEdge,
        ToolbarButton(usize),
    }

    impl DesktopHost {
        fn effective_position_ms(s: &DesktopShared) -> u64 {
            if s.snapshot.playing {
                s.snapshot
                    .position_ms
                    .saturating_add(s.snapshot_at.elapsed().as_millis() as u64)
            } else {
                s.snapshot.position_ms
            }
        }

        fn update_tick_timer(&mut self) {
            let s = self.shared.lock();
            let need = s.enabled && self.visible && s.snapshot.playing;
            drop(s);
            if need && !self.tick_timer_active {
                unsafe {
                    let _ = SetTimer(Some(self.hwnd), TIMER_TICK_ID, 33, None);
                }
                self.tick_timer_active = true;
            } else if !need && self.tick_timer_active {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_TICK_ID);
                }
                self.tick_timer_active = false;
            }
        }

        fn mark_bounds_changed(&mut self) {
            if self.suppress_settle_once {
                self.suppress_settle_once = false;
                return;
            }
            self.settle.mark_changed(Instant::now());
            if !self.settle_timer_active {
                unsafe {
                    let _ = SetTimer(
                        Some(self.hwnd),
                        TIMER_SETTLE_ID,
                        DESKTOP_LYRICS_SETTLE_DELAY.as_millis() as u32,
                        None,
                    );
                }
                self.settle_timer_active = true;
            }
        }

        fn check_settled(&mut self) {
            if self.settle.poll_settled(Instant::now()) {
                if self.settle_timer_active {
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), TIMER_SETTLE_ID);
                    }
                    self.settle_timer_active = false;
                }
                if let Some(cb) = &self.on_settled {
                    if let Ok(ws) = capture_window_bounds(self.hwnd.0 as isize, None) {
                        cb(ws);
                    }
                }
            }
        }

        fn apply_locked_style(&mut self, locked: bool) {
            unsafe {
                let mut ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
                if locked {
                    ex |= WS_EX_TRANSPARENT.0 as isize;
                } else {
                    ex &= !(WS_EX_TRANSPARENT.0 as isize);
                }
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, ex);
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            if locked {
                let mut s = self.shared.lock();
                s.hovered = false;
                s.hovered_btn = None;
                s.resizing_width = false;
            }
            if self.visible {
                self.render();
            }
        }

        fn set_enabled(&mut self, enabled: bool) {
            self.shared.lock().enabled = enabled;
            if enabled {
                self.clamp_to_work_area();
                if !self.visible {
                    unsafe {
                        let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                    }
                    self.visible = true;
                }
                self.render();
            } else if self.visible {
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
                self.visible = false;
            }
            self.update_tick_timer();
        }

        fn clamp_to_work_area(&mut self) {
            let mut r = RECT::default();
            if unsafe { GetWindowRect(self.hwnd, &mut r) }.is_err() {
                return;
            }
            if let Some((_mon, work)) = monitor_work_area_for_rect(&r) {
                let (cx, cy, cw, ch) = clamp_rect_to_work_area(
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    work.left,
                    work.top,
                    work.right - work.left,
                    work.bottom - work.top,
                );
                if cx != r.left || cy != r.top || cw != (r.right - r.left) || ch != (r.bottom - r.top) {
                    self.suppress_settle_once = true;
                    unsafe {
                        let _ = SetWindowPos(
                            self.hwnd,
                            None,
                            cx,
                            cy,
                            cw,
                            ch,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
            }
        }

        fn fit_height(&mut self, content_height_px: f32) {
            if !content_height_px.is_finite() {
                return;
            }
            let dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96) as f32;
            let scale = dpi / 96.0;
            let min_h = (100.0 * scale).round() as i32;
            let want = (content_height_px.ceil() as i32).max(min_h);

            let (prev_desired, prev_content) = {
                let s = self.shared.lock();
                (s.desired_height, s.last_content_height)
            };
            if prev_desired > 0 && want == prev_content {
                return;
            }

            let mut r = RECT::default();
            if unsafe { GetWindowRect(self.hwnd, &mut r) }.is_err() {
                return;
            }
            let work = monitor_work_area_for_rect(&r).map(|(_, w)| w).unwrap_or(RECT {
                left: 0,
                top: 0,
                right: 3840,
                bottom: 2160,
            });
            let work_h = (work.bottom - work.top).max(min_h);
            let h = want.min(work_h);

            {
                let mut s = self.shared.lock();
                s.last_content_height = want;
                if h == s.desired_height {
                    return;
                }
                s.desired_height = h;
            }

            let cur_h = r.bottom - r.top;
            if cur_h == h {
                return;
            }
            let new_y = r.top + (cur_h - h);
            let (cx, cy, cw, ch) = clamp_rect_to_work_area(
                r.left,
                new_y,
                r.right - r.left,
                h,
                work.left,
                work.top,
                work.right - work.left,
                work.bottom - work.top,
            );
            // Content auto-fit height changes keep the bottom edge anchored and do
            // NOT trigger user placement save.
            self.suppress_settle_once = true;
            unsafe {
                let _ = SetWindowPos(self.hwnd, None, cx, cy, cw, ch, SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }

        fn resize_width_by(&mut self, delta_px: i32) {
            if delta_px == 0 {
                return;
            }
            let mut r = RECT::default();
            if unsafe { GetWindowRect(self.hwnd, &mut r) }.is_err() {
                return;
            }
            let dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96) as f32;
            let scale = dpi / 96.0;
            let min_w = (DESKTOP_LYRICS_MIN_WIDTH as f32 * scale).round() as i32;
            let max_w = (DESKTOP_LYRICS_MAX_WIDTH as f32 * scale).round() as i32;
            let work = monitor_work_area_for_rect(&r).map(|(_, w)| w).unwrap_or(RECT {
                left: 0,
                top: 0,
                right: 3840,
                bottom: 2160,
            });
            let work_w = (work.right - work.left).max(min_w);
            let new_w = ((r.right - r.left) + delta_px).clamp(min_w, max_w.min(work_w));
            let (cx, cy, cw, ch) = clamp_rect_to_work_area(
                r.left,
                r.top,
                new_w,
                r.bottom - r.top,
                work.left,
                work.top,
                work.right - work.left,
                work.bottom - work.top,
            );
            unsafe {
                let _ = SetWindowPos(self.hwnd, None, cx, cy, cw, ch, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            self.mark_bounds_changed();
        }

        fn hit_test(&self, x: i32, y: i32) -> HitZone {
            let mut r = RECT::default();
            let _ = unsafe { GetWindowRect(self.hwnd, &mut r) };
            let w = (r.right - r.left).max(1) as f32;
            let dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96) as f32;
            let scale = dpi / 96.0;
            let fx = x as f32;
            let fy = y as f32;

            if fx >= w - 16.0 * scale && fy >= TOOLBAR_HEIGHT * scale {
                return HitZone::ResizeRightEdge;
            }

            // Toolbar centered at top (4..40 DIP), 7 buttons of 32x32 + divider
            let bar_w = (7.0 * 34.0 + 12.0) * scale;
            let bar_x = (w - bar_w) * 0.5;
            let bar_y = 6.0 * scale;
            if fy >= bar_y && fy <= bar_y + 32.0 * scale && fx >= bar_x && fx <= bar_x + bar_w {
                let mut cur = bar_x + 6.0 * scale;
                for idx in 0..7 {
                    if idx == 3 {
                        cur += 11.0 * scale;
                    }
                    if fx >= cur && fx <= cur + 32.0 * scale {
                        return HitZone::ToolbarButton(idx);
                    }
                    cur += 34.0 * scale;
                }
            }
            HitZone::DragWindow
        }

        fn render(&mut self) {
            let (
                enabled,
                locked,
                hovered,
                hovered_btn,
                font_size,
                font_family,
                color_hex,
                double_line,
                snapshot,
                pos_ms,
            ) = {
                let s = self.shared.lock();
                (
                    s.enabled,
                    s.locked,
                    s.hovered,
                    s.hovered_btn,
                    s.font_size,
                    s.font_family.clone(),
                    s.color_hex.clone(),
                    s.double_line,
                    s.snapshot.clone(),
                    Self::effective_position_ms(&s),
                )
            };
            if !enabled {
                return;
            }

            let mut r = RECT::default();
            if unsafe { GetWindowRect(self.hwnd, &mut r) }.is_err() {
                return;
            }
            let w = (r.right - r.left).max(1) as u32;
            let h = (r.bottom - r.top).max(1) as u32;
            let dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96);
            let scale = dpi as f32 / 96.0;

            if self.surface.resize(&self.d2d, w, h).is_err() {
                return;
            }
            if self.surface.begin_draw(&self.d2d).is_err() {
                return;
            }

            let show_tools = !locked && hovered;
            if show_tools {
                let panel_rect = D2D_RECT_F {
                    left: 0.5,
                    top: 0.5,
                    right: w as f32 - 0.5,
                    bottom: h as f32 - 0.5,
                };
                let _ = self.d2d.fill_rounded_rect(
                    panel_rect,
                    16.0 * scale,
                    d2d_color(0.0, 0.0, 0.0, 0.25),
                );
                if let Ok(border_br) = self.d2d.create_brush(d2d_color(1.0, 1.0, 1.0, 0.14)) {
                    unsafe {
                        self.d2d.dc.DrawRoundedRectangle(
                            &D2D1_ROUNDED_RECT {
                                rect: panel_rect,
                                radiusX: 16.0 * scale,
                                radiusY: 16.0 * scale,
                            },
                            &border_br,
                            1.0,
                            None,
                        );
                    }
                }
                self.draw_toolbar(w as f32, dpi, scale, &snapshot, font_size, hovered_btn);

                // Width grip handle on right edge
                let grip_x = w as f32 - 9.0 * scale;
                let grip_y = (TOOLBAR_HEIGHT * scale + h as f32) * 0.5 - 12.0 * scale;
                let _ = self.d2d.fill_rounded_rect(
                    D2D_RECT_F {
                        left: grip_x,
                        top: grip_y,
                        right: grip_x + 2.0 * scale,
                        bottom: grip_y + 24.0 * scale,
                    },
                    scale,
                    d2d_color(1.0, 1.0, 1.0, 0.35),
                );
            }

            // Compute lyric text & palette
            let palette = effective_desktop_palette(snapshot.desktop_palette, &color_hex);
            let opacity = ((palette.highlight_argb >> 24) & 0xFF) as f32 / 255.0;

            let primary_text = if snapshot.instrumental {
                "纯音乐，请欣赏".to_string()
            } else if !snapshot.lyrics_loaded {
                "歌词加载中…".to_string()
            } else if !snapshot.primary_text.is_empty() {
                snapshot.primary_text.clone()
            } else if let Some(line) = &snapshot.current_line {
                line.text.clone()
            } else {
                String::new()
            };

            let secondary_text = if !snapshot.secondary_text.is_empty() {
                if double_line || snapshot.current_line.as_ref().is_some_and(|l| !l.translation.is_empty()) {
                    snapshot.secondary_text.clone()
                } else {
                    String::new()
                }
            } else {
                String::new()
            };

            let mut total_content_h = 0.0f32;
            if !primary_text.is_empty() && opacity > 0.0 {
                let text_w = (w as f32 - 48.0 * scale).max(60.0);
                let pri_size = font_size * scale;
                if let Ok(pri) = self.d2d.get_or_shape_layout(
                    &primary_text,
                    &font_family,
                    pri_size,
                    700,
                    dpi,
                    text_w,
                    1024.0,
                    true,
                    true,
                ) {
                    let sec_layout = if !secondary_text.is_empty() {
                        self.d2d
                            .get_or_shape_layout(
                                &secondary_text,
                                &font_family,
                                pri_size * 0.625,
                                500,
                                dpi,
                                text_w,
                                512.0,
                                true,
                                true,
                            )
                            .ok()
                    } else {
                        None
                    };

                    total_content_h = pri.height
                        + sec_layout
                            .as_ref()
                            .map_or(0.0, |s| s.height + 6.0 * scale);

                    let top_y = (h as f32 - 28.0 * scale - total_content_h)
                        .max(TOOLBAR_HEIGHT * scale);
                    let progress = compute_desktop_progress(&snapshot, pos_ms);

                    let sung_argb = desktop_lyric_word_argb(palette.highlight_argb, 1.0);
                    let rest_argb = desktop_lyric_word_argb(palette.highlight_argb, 0.0);

                    let _ = self.draw_outlined_karaoke_block(
                        &pri.layout,
                        24.0 * scale,
                        top_y,
                        text_w,
                        progress,
                        argb_color(sung_argb, opacity),
                        argb_color(rest_argb, opacity),
                        opacity,
                    );

                    if let Some(sec) = sec_layout {
                        let sec_y = top_y + pri.height + 6.0 * scale;
                        let _ = self.draw_outlined_karaoke_block(
                            &sec.layout,
                            24.0 * scale,
                            sec_y,
                            text_w,
                            0.0,
                            argb_color(palette.secondary_argb, opacity),
                            argb_color(palette.secondary_argb, opacity),
                            opacity,
                        );
                    }
                }
            }

            let _ = self.surface.end_draw_and_present(&self.d2d, self.hwnd);

            if total_content_h > 0.0 {
                let wanted_window_h = TOOLBAR_HEIGHT * scale + total_content_h + 28.0 * scale;
                self.fit_height(wanted_window_h);
            }
        }

        #[allow(clippy::too_many_arguments)]
        fn draw_outlined_karaoke_block(
            &self,
            layout: &windows::Win32::Graphics::DirectWrite::IDWriteTextLayout,
            x: f32,
            y: f32,
            width: f32,
            progress: f32,
            sung_color: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
            rest_color: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
            opacity: f32,
        ) -> Result<()> {
            if opacity <= 0.0 {
                return Ok(());
            }
            // Drop shadow
            if let Ok(shadow_br) = self.d2d.create_brush(d2d_color(0.0, 0.0, 0.0, 0.35 * opacity)) {
                unsafe {
                    self.d2d.dc.DrawTextLayout(
                        Vector2 { X: x, Y: y + 2.0 },
                        layout,
                        &shadow_br,
                        D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                    );
                }
            }
            // 8-direction outline
            if let Ok(stroke_br) = self.d2d.create_brush(d2d_color(0.0, 0.0, 0.0, 0.90 * opacity)) {
                for i in 0..8 {
                    let angle = (i as f32) * std::f32::consts::FRAC_PI_4;
                    unsafe {
                        self.d2d.dc.DrawTextLayout(
                            Vector2 {
                                X: x + angle.cos() * 0.8,
                                Y: y + angle.sin() * 0.8,
                            },
                            layout,
                            &stroke_br,
                            D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                        );
                    }
                }
            }
            self.d2d.draw_karaoke_text(
                layout,
                Vector2 { X: x, Y: y },
                width,
                progress,
                sung_color,
                rest_color,
                None,
            )
        }

        fn draw_toolbar(
            &mut self,
            win_w: f32,
            dpi: u32,
            scale: f32,
            snapshot: &LyricFrameSnapshot,
            font_size: f32,
            hovered_btn: Option<usize>,
        ) {
            let bar_w = (7.0 * 34.0 + 12.0) * scale;
            let bar_x = (win_w - bar_w) * 0.5;
            let bar_y = 4.0 * scale;
            let bar_h = 36.0 * scale;
            let _ = self.d2d.fill_rounded_rect(
                D2D_RECT_F {
                    left: bar_x,
                    top: bar_y,
                    right: bar_x + bar_w,
                    bottom: bar_y + bar_h,
                },
                12.0 * scale,
                d2d_color(0.0, 0.0, 0.0, 0.80),
            );

            let glyphs = [
                "⏮",
                if snapshot.playing { "⏸" } else { "▶" },
                "⏭",
                "A-",
                "A+",
                "🔒",
                "✕",
            ];
            let mut cur_x = bar_x + 6.0 * scale;
            for (idx, glyph) in glyphs.iter().enumerate() {
                if idx == 3 {
                    let _ = self.d2d.fill_rounded_rect(
                        D2D_RECT_F {
                            left: cur_x + 5.0 * scale,
                            top: bar_y + 10.0 * scale,
                            right: cur_x + 6.0 * scale,
                            bottom: bar_y + 26.0 * scale,
                        },
                        0.5,
                        d2d_color(1.0, 1.0, 1.0, 0.25),
                    );
                    cur_x += 11.0 * scale;
                }
                let btn_rect = D2D_RECT_F {
                    left: cur_x,
                    top: bar_y + 2.0 * scale,
                    right: cur_x + 32.0 * scale,
                    bottom: bar_y + 34.0 * scale,
                };
                if hovered_btn == Some(idx) {
                    let _ = self.d2d.fill_rounded_rect(
                        btn_rect,
                        8.0 * scale,
                        d2d_color(1.0, 1.0, 1.0, 0.18),
                    );
                }
                let disabled = (idx == 3 && font_size <= 18.0) || (idx == 4 && font_size >= 64.0);
                let alpha = if disabled { 0.4 } else { 0.95 };
                if let Ok(lbl) = self.d2d.get_or_shape_layout(
                    glyph,
                    "Segoe UI Symbol",
                    14.0 * scale,
                    600,
                    dpi,
                    32.0 * scale,
                    32.0 * scale,
                    false,
                    true,
                ) {
                    if let Ok(br) = self.d2d.create_brush(d2d_color(1.0, 1.0, 1.0, alpha)) {
                        unsafe {
                            self.d2d.dc.DrawTextLayout(
                                Vector2 {
                                    X: btn_rect.left,
                                    Y: btn_rect.top,
                                },
                                &lbl.layout,
                                &br,
                                D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                            );
                        }
                    }
                }
                cur_x += 34.0 * scale;
            }
        }
    }

    fn compute_desktop_progress(snapshot: &LyricFrameSnapshot, pos_ms: u64) -> f32 {
        if let Some(line) = &snapshot.current_line {
            if line.timed && !line.words.is_empty() {
                let total = line.words.len() as f32;
                let mut sum = 0.0f32;
                for w in &line.words {
                    sum += w.progress_at(pos_ms);
                }
                return (sum / total).clamp(0.0, 1.0);
            }
            if line.end_ms > line.at_ms {
                return ((pos_ms.saturating_sub(line.at_ms)) as f32
                    / (line.end_ms - line.at_ms) as f32)
                    .clamp(0.0, 1.0);
            }
        }
        snapshot.primary_progress.clamp(0.0, 1.0)
    }

    thread_local! {
        static TLS_DESKTOP: std::cell::RefCell<Option<*mut DesktopHost>> = const { std::cell::RefCell::new(None) };
    }

    unsafe extern "system" fn desktop_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let host_ptr = TLS_DESKTOP.with(|c| *c.borrow());
        if let Some(ptr) = host_ptr {
            let host = unsafe { &mut *ptr };
            if hwnd == host.hwnd {
                match msg {
                    WM_TIMER => {
                        if wparam.0 == TIMER_TICK_ID {
                            host.render();
                            return LRESULT(0);
                        }
                        if wparam.0 == TIMER_SETTLE_ID {
                            host.check_settled();
                            return LRESULT(0);
                        }
                    }
                    WM_MOVE | WM_SIZE | WM_EXITSIZEMOVE => {
                        host.mark_bounds_changed();
                        if msg == WM_SIZE {
                            host.render();
                        }
                    }
                    WM_DISPLAYCHANGE => {
                        host.clamp_to_work_area();
                        host.render();
                    }
                    WM_SETTINGCHANGE => {
                        if wparam.0 == SPI_SETWORKAREA.0 as usize {
                            host.clamp_to_work_area();
                            host.render();
                        }
                    }
                    WM_MOUSEMOVE => {
                        let locked = host.shared.lock().locked;
                        if locked {
                            return LRESULT(0);
                        }
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        unsafe {
                            let _ = TrackMouseEvent(&mut tme);
                        }
                        let x = (lparam.0 & 0xFFFF) as i16 as i32;
                        let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;

                        let resizing = {
                            let mut s = host.shared.lock();
                            if s.resizing_width {
                                let delta = x - s.resize_last_x;
                                s.resize_last_x = x;
                                Some(delta)
                            } else {
                                None
                            }
                        };
                        if let Some(delta) = resizing {
                            host.resize_width_by(delta);
                            host.render();
                            return LRESULT(0);
                        }

                        let zone = host.hit_test(x, y);
                        if matches!(zone, HitZone::ResizeRightEdge) {
                            if let Ok(cur) = unsafe {
                                LoadCursorW(None, windows::Win32::UI::WindowsAndMessaging::IDC_SIZEWE)
                            } {
                                unsafe {
                                    SetCursor(Some(cur));
                                }
                            }
                        }
                        let btn = match zone {
                            HitZone::ToolbarButton(b) => Some(b),
                            _ => None,
                        };
                        let changed = {
                            let mut s = host.shared.lock();
                            let prev_h = s.hovered;
                            let prev_b = s.hovered_btn;
                            s.hovered = true;
                            s.hovered_btn = btn;
                            !prev_h || prev_b != btn
                        };
                        if changed {
                            host.render();
                        }
                        return LRESULT(0);
                    }
                    WM_MOUSELEAVE => {
                        {
                            let mut s = host.shared.lock();
                            s.hovered = false;
                            s.hovered_btn = None;
                            s.resizing_width = false;
                        }
                        host.render();
                        return LRESULT(0);
                    }
                    WM_LBUTTONDOWN => {
                        let locked = host.shared.lock().locked;
                        if locked {
                            return LRESULT(0);
                        }
                        let x = (lparam.0 & 0xFFFF) as i16 as i32;
                        let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                        match host.hit_test(x, y) {
                            HitZone::ResizeRightEdge => {
                                let mut s = host.shared.lock();
                                s.resizing_width = true;
                                s.resize_last_x = x;
                                unsafe {
                                    windows::Win32::UI::Input::KeyboardAndMouse::SetCapture(hwnd);
                                }
                            }
                            HitZone::DragWindow => unsafe {
                                let _ = ReleaseCapture();
                                SendMessageW(
                                    hwnd,
                                    WM_NCLBUTTONDOWN,
                                    Some(WPARAM(HTCAPTION as usize)),
                                    Some(LPARAM(0)),
                                );
                            },
                            HitZone::ToolbarButton(_) => {}
                        }
                        return LRESULT(0);
                    }
                    WM_LBUTTONUP => {
                        let was_resizing = {
                            let mut s = host.shared.lock();
                            let prev = s.resizing_width;
                            s.resizing_width = false;
                            prev
                        };
                        if was_resizing {
                            unsafe {
                                let _ = ReleaseCapture();
                            }
                            return LRESULT(0);
                        }
                        let locked = host.shared.lock().locked;
                        if locked {
                            return LRESULT(0);
                        }
                        let x = (lparam.0 & 0xFFFF) as i16 as i32;
                        let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                        if let HitZone::ToolbarButton(idx) = host.hit_test(x, y) {
                            match idx {
                                0 => (host.on_media)(MediaCommand::Previous),
                                1 => (host.on_media)(MediaCommand::TogglePlay),
                                2 => (host.on_media)(MediaCommand::Next),
                                3 => {
                                    let next = {
                                        let mut s = host.shared.lock();
                                        let v = (s.font_size - 2.0).max(18.0);
                                        s.font_size = v;
                                        v
                                    };
                                    host.render();
                                    if let Some(cb) = &host.on_action {
                                        cb(DesktopLyricsAction::FontSizeChanged(next.round() as u32));
                                    }
                                }
                                4 => {
                                    let next = {
                                        let mut s = host.shared.lock();
                                        let v = (s.font_size + 2.0).min(64.0);
                                        s.font_size = v;
                                        v
                                    };
                                    host.render();
                                    if let Some(cb) = &host.on_action {
                                        cb(DesktopLyricsAction::FontSizeChanged(next.round() as u32));
                                    }
                                }
                                5 => {
                                    host.shared.lock().locked = true;
                                    host.apply_locked_style(true);
                                    if let Some(cb) = &host.on_action {
                                        cb(DesktopLyricsAction::LockedChanged(true));
                                    }
                                }
                                6 => {
                                    host.set_enabled(false);
                                    if let Some(cb) = &host.on_action {
                                        cb(DesktopLyricsAction::Closed);
                                    }
                                }
                                _ => {}
                            }
                        }
                        return LRESULT(0);
                    }
                    WM_DESTROY => {
                        unsafe {
                            PostQuitMessage(0);
                        }
                        return LRESULT(0);
                    }
                    _ => {}
                }
            }
        }
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    pub struct DesktopLyricsOverlay {
        thread_id: u32,
        tx: mpsc::Sender<DesktopCmd>,
        stopped: Arc<AtomicBool>,
        join: Mutex<Option<JoinHandle<()>>>,
    }

    impl DesktopLyricsOverlay {
        pub fn start(
            on_media: MediaCommandCallback,
            on_action: Option<DesktopLyricsActionCallback>,
            on_settled: Option<BoundsSettledCallback>,
        ) -> Result<Self> {
            let (init_tx, init_rx) = mpsc::sync_channel::<Result<u32>>(1);
            let (cmd_tx, cmd_rx) = mpsc::channel::<DesktopCmd>();
            let stopped = Arc::new(AtomicBool::new(false));
            let stopped_thread = Arc::clone(&stopped);

            let join = std::thread::Builder::new()
                .name("lilt-desktop-lyrics".into())
                .spawn(move || {
                    let tid = unsafe { GetCurrentThreadId() };
                    let hinst: HINSTANCE = unsafe { GetModuleHandleW(None) }
                        .map(Into::into)
                        .unwrap_or_default();
                    let class_name = to_wide("LiltDesktopLyricsClass");
                    let wc = WNDCLASSEXW {
                        cbSize: size_of::<WNDCLASSEXW>() as u32,
                        lpfnWndProc: Some(desktop_wnd_proc),
                        hInstance: hinst,
                        hCursor: unsafe {
                            LoadCursorW(None, windows::Win32::UI::WindowsAndMessaging::IDC_ARROW)
                        }
                        .unwrap_or_default(),
                        lpszClassName: PCWSTR(class_name.as_ptr()),
                        ..Default::default()
                    };
                    unsafe {
                        RegisterClassExW(&wc);
                    }

                    let d2d = match D2DRenderContext::new() {
                        Ok(d) => d,
                        Err(e) => {
                            let _ = init_tx.send(Err(e));
                            return;
                        }
                    };

                    let title = to_wide("桌面歌词");
                    let init_w = DEFAULT_DESKTOP_LYRICS_WIDTH;
                    let init_h = DEFAULT_DESKTOP_LYRICS_HEIGHT;

                    // Prefer WS_EX_NOREDIRECTIONBITMAP for DirectComposition; fall back to
                    // WS_EX_LAYERED if DComp creation fails.
                    let mut ex_style =
                        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP;
                    let mut hwnd = unsafe {
                        CreateWindowExW(
                            ex_style,
                            PCWSTR(class_name.as_ptr()),
                            PCWSTR(title.as_ptr()),
                            WS_POPUP,
                            100,
                            100,
                            init_w,
                            init_h,
                            None,
                            None::<HMENU>,
                            Some(hinst),
                            None,
                        )
                    }
                    .unwrap_or_default();

                    let surface = if !hwnd.is_invalid() {
                        match DCompSurface::new(&d2d, hwnd, init_w as u32, init_h as u32) {
                            Ok(dc) => SurfaceKind::DComp(dc),
                            Err(_) => {
                                unsafe {
                                    let _ = DestroyWindow(hwnd);
                                }
                                ex_style = WS_EX_TOPMOST
                                    | WS_EX_TOOLWINDOW
                                    | WS_EX_NOACTIVATE
                                    | WS_EX_LAYERED;
                                hwnd = unsafe {
                                    CreateWindowExW(
                                        ex_style,
                                        PCWSTR(class_name.as_ptr()),
                                        PCWSTR(title.as_ptr()),
                                        WS_POPUP,
                                        100,
                                        100,
                                        init_w,
                                        init_h,
                                        None,
                                        None::<HMENU>,
                                        Some(hinst),
                                        None,
                                    )
                                }
                                .unwrap_or_default();
                                if !hwnd.is_invalid() {
                                    unsafe {
                                        let _ = SetLayeredWindowAttributes(
                                            hwnd,
                                            COLORREF(0),
                                            255,
                                            LWA_ALPHA,
                                        );
                                    }
                                }
                                match LayeredD2DSurface::new(&d2d, init_w as u32, init_h as u32) {
                                    Ok(ls) => SurfaceKind::Layered(ls),
                                    Err(e) => {
                                        let _ = init_tx.send(Err(e));
                                        return;
                                    }
                                }
                            }
                        }
                    } else {
                        let _ = init_tx.send(Err(LiltError::Other(
                            "CreateWindowExW failed for desktop lyrics".into(),
                        )));
                        return;
                    };

                    if hwnd.is_invalid() {
                        let _ = init_tx.send(Err(LiltError::Other(
                            "CreateWindowExW failed for desktop lyrics fallback".into(),
                        )));
                        return;
                    }

                    // Initial centered bottom placement on primary work area
                    if let Some((_mon, work)) = monitor_work_area_for_hwnd(hwnd) {
                        let (cx, cy, cw, ch) = clamp_rect_to_work_area(
                            work.left + (work.right - work.left - init_w) / 2,
                            work.top + (work.bottom - work.top) - 220,
                            init_w,
                            init_h,
                            work.left,
                            work.top,
                            work.right - work.left,
                            work.bottom - work.top,
                        );
                        unsafe {
                            let _ = SetWindowPos(
                                hwnd,
                                None,
                                cx,
                                cy,
                                cw,
                                ch,
                                SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                        }
                    }

                    unsafe {
                        let border = DWMWA_COLOR_NONE;
                        let corner = DWMWCP_DONOTROUND.0 as u32;
                        let _ = DwmSetWindowAttribute(
                            hwnd,
                            DWMWA_BORDER_COLOR,
                            (&border as *const u32).cast(),
                            size_of::<u32>() as u32,
                        );
                        let _ = DwmSetWindowAttribute(
                            hwnd,
                            DWMWA_WINDOW_CORNER_PREFERENCE,
                            (&corner as *const u32).cast(),
                            size_of::<u32>() as u32,
                        );
                    }

                    let mut host = Box::new(DesktopHost {
                        shared: Arc::new(Mutex::new(DesktopShared {
                            snapshot: LyricFrameSnapshot::default(),
                            snapshot_at: Instant::now(),
                            enabled: false,
                            locked: false,
                            font_size: 32.0,
                            font_family: String::new(),
                            color_hex: String::new(),
                            double_line: false,
                            hovered: false,
                            hovered_btn: None,
                            resizing_width: false,
                            resize_last_x: 0,
                            desired_height: 0,
                            last_content_height: 0,
                        })),
                        on_media,
                        on_action,
                        on_settled,
                        hwnd,
                        d2d,
                        surface,
                        visible: false,
                        tick_timer_active: false,
                        settle: SettleDebouncer::new(DESKTOP_LYRICS_SETTLE_DELAY),
                        settle_timer_active: false,
                        suppress_settle_once: false,
                    });

                    TLS_DESKTOP.with(|c| {
                        *c.borrow_mut() = Some(&mut *host as *mut DesktopHost);
                    });

                    let _ = init_tx.send(Ok(tid));

                    let mut msg = MSG::default();
                    while !stopped_thread.load(Ordering::Acquire) {
                        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) };
                        if ret.0 <= 0 {
                            break;
                        }
                        if msg.message == WM_DESKTOP_CMD {
                            while let Ok(cmd) = cmd_rx.try_recv() {
                                match cmd {
                                    DesktopCmd::SetEnabled(en) => host.set_enabled(en),
                                    DesktopCmd::SetLocked(locked) => {
                                        host.shared.lock().locked = locked;
                                        host.apply_locked_style(locked);
                                    }
                                    DesktopCmd::SetFontSize(sz) => {
                                        host.shared.lock().font_size = clamp_desktop_font_size(sz);
                                        if host.visible {
                                            host.render();
                                        }
                                    }
                                    DesktopCmd::SetFontFamily(font) => {
                                        host.shared.lock().font_family = font;
                                        if host.visible {
                                            host.render();
                                        }
                                    }
                                    DesktopCmd::SetColor(color) => {
                                        host.shared.lock().color_hex = color;
                                        if host.visible {
                                            host.render();
                                        }
                                    }
                                    DesktopCmd::SetDoubleLine(double) => {
                                        host.shared.lock().double_line = double;
                                        if host.visible {
                                            host.render();
                                        }
                                    }
                                    DesktopCmd::RestoreBounds(ws) => {
                                        host.suppress_settle_once = true;
                                        let _ = restore_window_bounds(host.hwnd.0 as isize, &ws);
                                        if host.visible {
                                            host.render();
                                        }
                                    }
                                    DesktopCmd::UpdateSnapshot(snap) => {
                                        {
                                            let mut s = host.shared.lock();
                                            s.snapshot = *snap;
                                            s.snapshot_at = Instant::now();
                                        }
                                        if host.visible {
                                            host.render();
                                        }
                                        host.update_tick_timer();
                                    }
                                    DesktopCmd::Shutdown => {
                                        stopped_thread.store(true, Ordering::Release);
                                    }
                                }
                            }
                            if stopped_thread.load(Ordering::Acquire) {
                                break;
                            }
                            continue;
                        }
                        unsafe {
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }

                    // Flush any pending settled bounds on shutdown
                    if let Some(cb) = &host.on_settled {
                        if let Ok(ws) = capture_window_bounds(host.hwnd.0 as isize, None) {
                            cb(ws);
                        }
                    }

                    unsafe {
                        let _ = DestroyWindow(host.hwnd);
                    }
                    TLS_DESKTOP.with(|c| {
                        *c.borrow_mut() = None;
                    });
                })
                .map_err(|e| LiltError::Other(format!("spawn lilt-desktop-lyrics failed: {e}")))?;

            let thread_id = init_rx
                .recv()
                .map_err(|e| LiltError::Other(format!("desktop lyrics init failed: {e}")))??;

            Ok(Self {
                thread_id,
                tx: cmd_tx,
                stopped,
                join: Mutex::new(Some(join)),
            })
        }

        fn send(&self, cmd: DesktopCmd) {
            if self.stopped.load(Ordering::Acquire) {
                return;
            }
            let _ = self.tx.send(cmd);
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, WM_DESKTOP_CMD, WPARAM(0), LPARAM(0));
            }
        }

        pub fn set_enabled(&self, enabled: bool) {
            self.send(DesktopCmd::SetEnabled(enabled));
        }

        pub fn set_locked(&self, locked: bool) {
            self.send(DesktopCmd::SetLocked(locked));
        }

        pub fn set_font_size(&self, size: f32) {
            self.send(DesktopCmd::SetFontSize(size));
        }

        pub fn set_font_family(&self, font: String) {
            self.send(DesktopCmd::SetFontFamily(font));
        }

        pub fn set_color(&self, hex: String) {
            self.send(DesktopCmd::SetColor(hex));
        }

        pub fn set_double_line(&self, double: bool) {
            self.send(DesktopCmd::SetDoubleLine(double));
        }

        pub fn restore_bounds(&self, state: WindowState) {
            self.send(DesktopCmd::RestoreBounds(state));
        }

        pub fn update_lyrics(&self, snapshot: &LyricFrameSnapshot) {
            self.send(DesktopCmd::UpdateSnapshot(Box::new(snapshot.clone())));
        }

        pub fn shutdown(&self) {
            self.stopped.store(true, Ordering::Release);
            let _ = self.tx.send(DesktopCmd::Shutdown);
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, WM_DESKTOP_CMD, WPARAM(0), LPARAM(0));
                let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
            if let Some(j) = self.join.lock().take() {
                let _ = j.join();
            }
        }
    }

    impl Drop for DesktopLyricsOverlay {
        fn drop(&mut self) {
            self.shutdown();
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use lilt_core::{LyricFrameSnapshot, Result, WindowState};

    use super::{BoundsSettledCallback, DesktopLyricsActionCallback};
    use crate::thumbnail_bar::MediaCommandCallback;

    pub struct DesktopLyricsOverlay;

    impl DesktopLyricsOverlay {
        pub fn start(
            _on_media: MediaCommandCallback,
            _on_action: Option<DesktopLyricsActionCallback>,
            _on_settled: Option<BoundsSettledCallback>,
        ) -> Result<Self> {
            Ok(Self)
        }
        pub fn set_enabled(&self, _enabled: bool) {}
        pub fn set_locked(&self, _locked: bool) {}
        pub fn set_font_size(&self, _size: f32) {}
        pub fn set_font_family(&self, _font: String) {}
        pub fn set_color(&self, _hex: String) {}
        pub fn set_double_line(&self, _double: bool) {}
        pub fn restore_bounds(&self, _state: WindowState) {}
        pub fn update_lyrics(&self, _snapshot: &LyricFrameSnapshot) {}
        pub fn shutdown(&self) {}
    }
}

pub use imp::DesktopLyricsOverlay;
