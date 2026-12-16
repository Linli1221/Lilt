#[cfg(target_os = "windows")]
mod imp {
    use std::mem::size_of;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, OnceLock, mpsc};
    use std::thread::JoinHandle;
    use std::time::Instant;

    use lilt_core::{LiltError, LyricFrameSnapshot, MediaCommand, Result};
    use parking_lot::Mutex;
    use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
    use windows::Win32::Graphics::Direct2D::{
        D2D1_ROUNDED_RECT, ID2D1Bitmap1,
    };
    use windows::Win32::Graphics::Dwm::{
        DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
        DWMWCP_ROUND, DwmSetWindowAttribute,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
    use windows::Win32::UI::HiDpi::{
        GetAwarenessFromDpiAwarenessContext, GetWindowDpiAwarenessContext,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE,
    };
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GA_PARENT, GW_HWNDPREV,
        GetAncestor, GetMessageW, GetWindow, GetWindowLongPtrW, GetWindowRect,
        GetWindowThreadProcessId, GWL_EXSTYLE, GWL_STYLE, HMENU, HWND_TOP, IsWindow, KillTimer,
        LoadCursorW, LWA_ALPHA, MSG, PostQuitMessage, PostThreadMessageW, RegisterClassExW,
        RegisterWindowMessageW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, SetLayeredWindowAttributes, SetParent, SetTimer,
        SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, WM_ACTIVATE, WM_CONTEXTMENU,
        WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCDESTROY, WM_QUIT,
        WM_TIMER, WM_USER, WNDCLASSEXW, WS_CHILD, WS_EX_LAYERED, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
    };
    use windows::core::PCWSTR;
    use windows_numerics::{Matrix3x2, Vector2};

    const WM_MOUSELEAVE: u32 = 0x02A3;

    use crate::d2d_renderer::{D2DRenderContext, LayeredD2DSurface, argb_color, d2d_color};
    use crate::process::to_wide;
    use crate::taskbar_layout::{
        TASKBAR_LYRICS_COVER_GAP, TASKBAR_LYRICS_COVER_INSET, TaskbarPlacement,
        taskbar_inline_cover_size, taskbar_lyric_draw_x, taskbar_lyric_single_line,
        taskbar_lyrics_cover_placement,
    };
    use crate::taskbar_uia::TaskbarMonitor;
    use crate::thumbnail_bar::MediaCommandCallback;

    const CONTEXT_SUBCLASS_ID: usize = 1;
    const WM_TASKBAR_CMD: u32 = WM_USER + 0x60;
    const TIMER_TICK_ID: usize = 1;

    const CONTROLS_WIDTH: i32 = 360;
    const CONTROLS_HEIGHT: i32 = 124;

    unsafe extern "system" fn taskbar_context_menu_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        uid_subclass: usize,
        _dw_ref_data: usize,
    ) -> LRESULT {
        if msg == WM_CONTEXTMENU {
            // Do not let default child-window handling synchronously forward WM_CONTEXTMENU to Explorer.
            return LRESULT(0);
        }
        if msg == WM_NCDESTROY {
            unsafe {
                let _ = RemoveWindowSubclass(hwnd, Some(taskbar_context_menu_proc), uid_subclass);
            }
        }
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    }

    /// Installs the `WM_CONTEXTMENU` isolation subclass on `hwnd` before it becomes Explorer's child.
    pub fn guard_taskbar_context_menu(hwnd_raw: isize) -> Result<()> {
        let hwnd = HWND(hwnd_raw as *mut _);
        if hwnd.is_invalid() {
            return Err(LiltError::InvalidInput("invalid taskbar child HWND".into()));
        }
        let ok = unsafe {
            SetWindowSubclass(hwnd, Some(taskbar_context_menu_proc), CONTEXT_SUBCLASS_ID, 0)
        };
        if !ok.as_bool() {
            return Err(LiltError::Other("cannot isolate taskbar context menu".into()));
        }
        Ok(())
    }

    /// Removes the `WM_CONTEXTMENU` isolation subclass from `hwnd`.
    pub fn remove_taskbar_context_menu_guard(hwnd_raw: isize) {
        let hwnd = HWND(hwnd_raw as *mut _);
        if !hwnd.is_invalid() {
            unsafe {
                let _ = RemoveWindowSubclass(
                    hwnd,
                    Some(taskbar_context_menu_proc),
                    CONTEXT_SUBCLASS_ID,
                );
            }
        }
    }

    fn taskbar_created_msg() -> u32 {
        static MSG: OnceLock<u32> = OnceLock::new();
        *MSG.get_or_init(|| {
            let wide = to_wide("TaskbarCreated");
            unsafe { RegisterWindowMessageW(PCWSTR(wide.as_ptr())) }
        })
    }

    fn dpi_awareness(hwnd: HWND) -> i32 {
        unsafe {
            let ctx = GetWindowDpiAwarenessContext(hwnd);
            GetAwarenessFromDpiAwarenessContext(ctx).0
        }
    }

    fn create_lyrics_hwnd(hinst: HINSTANCE, class_name: PCWSTR) -> Result<HWND> {
        let title_lyrics = to_wide("任务栏歌词");
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
                class_name,
                PCWSTR(title_lyrics.as_ptr()),
                WS_POPUP,
                0,
                0,
                280,
                42,
                None,
                None::<HMENU>,
                Some(hinst),
                None,
            )
        }
        .map_err(|e| LiltError::Other(format!("CreateWindowExW lyrics failed: {e}")))?;
        apply_taskbar_child_attributes(hwnd);
        Ok(hwnd)
    }

    fn create_cover_hwnd(hinst: HINSTANCE, class_name: PCWSTR) -> Result<HWND> {
        let title_cover = to_wide("任务栏歌曲封面");
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class_name,
                PCWSTR(title_cover.as_ptr()),
                WS_POPUP,
                0,
                0,
                34,
                34,
                None,
                None::<HMENU>,
                Some(hinst),
                None,
            )
        }
        .map_err(|e| LiltError::Other(format!("CreateWindowExW cover failed: {e}")))?;
        apply_taskbar_child_attributes(hwnd);
        Ok(hwnd)
    }

    fn apply_taskbar_child_attributes(hwnd: HWND) {
        if hwnd.is_invalid() {
            return;
        }
        unsafe {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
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
    }

    fn is_valid_hwnd(hwnd: HWND) -> bool {
        !hwnd.is_invalid() && unsafe { IsWindow(Some(hwnd)) }.as_bool()
    }

    fn place_taskbar_child(hwnd: HWND, p: TaskbarPlacement, click_through: bool) -> Result<()> {
        let parent = HWND(p.parent as *mut _);
        if hwnd.is_invalid() || !unsafe { IsWindow(Some(parent)) }.as_bool() || p.width <= 0 || p.height <= 0 {
            return Err(LiltError::Other("taskbar placement unavailable".into()));
        }

        let cur_parent = unsafe { GetAncestor(hwnd, GA_PARENT) };
        let attaching = cur_parent != parent;
        if attaching {
            if dpi_awareness(hwnd) != dpi_awareness(parent) {
                return Err(LiltError::Other(
                    "taskbar DPI awareness differs from application".into(),
                ));
            }
            guard_taskbar_context_menu(hwnd.0 as isize)?;
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND(-2isize as *mut _)), // HWND_NOTOPMOST
                    0,
                    0,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE,
                );
                let _ = SetParent(hwnd, Some(parent));
            }
            let attached_parent = unsafe { GetAncestor(hwnd, GA_PARENT) };
            if attached_parent != parent {
                return Err(LiltError::Other("Explorer rejected lyrics child".into()));
            }
            unsafe {
                let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
                let next_style = (style & !(WS_POPUP.0 as isize)) | (WS_CHILD.0 as isize);
                SetWindowLongPtrW(hwnd, GWL_STYLE, next_style);

                let mut ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                ex &= !((WS_EX_TOOLWINDOW.0 | WS_EX_TOPMOST.0) as isize);
                ex |= (WS_EX_NOACTIVATE.0 | WS_EX_LAYERED.0) as isize;
                if click_through {
                    ex |= WS_EX_TRANSPARENT.0 as isize;
                } else {
                    ex &= !(WS_EX_TRANSPARENT.0 as isize);
                }
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
            }
        }

        let mut current = RECT::default();
        let have_bounds = unsafe { GetWindowRect(hwnd, &mut current) }.is_ok();
        let mut origin = windows::Win32::Foundation::POINT::default();
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::ClientToScreen(parent, &mut origin);
        }
        let changed = !have_bounds
            || (current.left - origin.x) != p.x
            || (current.top - origin.y) != p.y
            || (current.right - current.left) != p.width
            || (current.bottom - current.top) != p.height;

        let mut flags = SWP_NOACTIVATE;
        if attaching {
            flags |= SWP_FRAMECHANGED;
        }
        if !changed && !attaching {
            let prev = unsafe { GetWindow(hwnd, GW_HWNDPREV) }.unwrap_or_default();
            if prev.is_invalid() {
                return Ok(());
            }
            let mut prev_pid = 0u32;
            unsafe {
                GetWindowThreadProcessId(prev, Some(&mut prev_pid));
            }
            if prev_pid == unsafe { GetCurrentProcessId() } {
                return Ok(());
            }
            flags |= SWP_NOMOVE | SWP_NOSIZE;
        }

        unsafe {
            SetWindowPos(hwnd, Some(HWND_TOP), p.x, p.y, p.width, p.height, flags)
                .map_err(|e| LiltError::Other(format!("position taskbar lyrics: {e}")))?;
        }
        Ok(())
    }

    fn detach_taskbar_child(hwnd: HWND) {
        if hwnd.is_invalid() || !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            return;
        }
        unsafe {
            let _ = SetParent(hwnd, None);
        }
        remove_taskbar_context_menu_guard(hwnd.0 as isize);
        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
            let next_style = (style & !(WS_CHILD.0 as isize)) | (WS_POPUP.0 as isize);
            SetWindowLongPtrW(hwnd, GWL_STYLE, next_style);
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(
                hwnd,
                GWL_EXSTYLE,
                ex | (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) as isize,
            );
        }
    }

    enum TaskbarCmd {
        SetEnabled(bool),
        SetShowCover(bool),
        SetMaterialWhite(bool),
        SetFontFamily(String),
        UpdateSnapshot(Box<LyricFrameSnapshot>),
        SetCoverBytes(Option<Vec<u8>>),
        PlacementUpdate(TaskbarPlacement),
        #[cfg(test)]
        TestSetEnabledOnly(bool),
        #[cfg(test)]
        QueryHandles(mpsc::Sender<(isize, isize)>),
        Shutdown,
    }

    struct TaskbarShared {
        snapshot: LyricFrameSnapshot,
        snapshot_at: Instant,
        enabled: bool,
        show_cover: bool,
        material_white: bool,
        font_family: String,
        cover_rgba: Option<(Vec<u8>, u32, u32)>,
        cover_dirty: bool,
        placement: TaskbarPlacement,
        controls_open: bool,
        cover_hovered: bool,
        hovered_btn: Option<usize>, // 0: prev, 1: play/pause, 2: next
    }

    struct TaskbarWindowHost {
        shared: Arc<Mutex<TaskbarShared>>,
        on_media: MediaCommandCallback,
        hinst: HINSTANCE,
        class_name: Vec<u16>,
        lyrics_hwnd: HWND,
        cover_hwnd: HWND,
        controls_hwnd: HWND,
        d2d: D2DRenderContext,
        lyrics_surface: LayeredD2DSurface,
        cover_surface: LayeredD2DSurface,
        controls_surface: LayeredD2DSurface,
        cover_bitmap: Option<ID2D1Bitmap1>,
        lyrics_visible: bool,
        cover_visible: bool,
        monitor: Option<TaskbarMonitor>,
        thread_id: u32,
        timer_active: bool,
        shutting_down: bool,
    }

    impl TaskbarWindowHost {
        fn ensure_lyrics_hwnd(&mut self) -> Result<HWND> {
            if is_valid_hwnd(self.lyrics_hwnd) {
                return Ok(self.lyrics_hwnd);
            }
            let hwnd = create_lyrics_hwnd(self.hinst, PCWSTR(self.class_name.as_ptr()))?;
            self.lyrics_hwnd = hwnd;
            self.lyrics_visible = false;
            self.timer_active = false;
            Ok(hwnd)
        }

        fn ensure_cover_hwnd(&mut self) -> Result<HWND> {
            if is_valid_hwnd(self.cover_hwnd) {
                return Ok(self.cover_hwnd);
            }
            let hwnd = create_cover_hwnd(self.hinst, PCWSTR(self.class_name.as_ptr()))?;
            self.cover_hwnd = hwnd;
            self.cover_visible = false;
            Ok(hwnd)
        }

        fn update_timer(&mut self) {
            let s = self.shared.lock();
            let need_timer = s.enabled
                && self.lyrics_visible
                && is_valid_hwnd(self.lyrics_hwnd)
                && (s.snapshot.playing || s.controls_open);
            drop(s);

            if need_timer && !self.timer_active {
                unsafe {
                    let _ = SetTimer(Some(self.lyrics_hwnd), TIMER_TICK_ID, 33, None);
                }
                self.timer_active = true;
            } else if !need_timer && self.timer_active {
                if is_valid_hwnd(self.lyrics_hwnd) {
                    unsafe {
                        let _ = KillTimer(Some(self.lyrics_hwnd), TIMER_TICK_ID);
                    }
                }
                self.timer_active = false;
            }
        }

        fn effective_position_ms(s: &TaskbarShared) -> u64 {
            if s.snapshot.playing {
                s.snapshot
                    .position_ms
                    .saturating_add(s.snapshot_at.elapsed().as_millis() as u64)
            } else {
                s.snapshot.position_ms
            }
        }

        fn handle_placement(&mut self, p: TaskbarPlacement) {
            let side_changed = {
                let mut s = self.shared.lock();
                let sc = s.placement.right_aligned != p.right_aligned;
                s.placement = p;
                sc
            };
            if side_changed {
                self.close_controls();
            }

            let enabled = self.shared.lock().enabled;
            if !enabled || p.parent == 0 || p.width <= 0 || p.height <= 0 {
                self.hide_windows();
                return;
            }

            let Ok(lyrics_hwnd) = self.ensure_lyrics_hwnd() else {
                self.hide_windows();
                return;
            };
            if place_taskbar_child(lyrics_hwnd, p, true).is_err() {
                self.hide_windows();
                return;
            }
            if !self.lyrics_visible {
                unsafe {
                    let _ = ShowWindow(lyrics_hwnd, SW_SHOWNOACTIVATE);
                }
                self.lyrics_visible = true;
            }
            self.sync_cover_window();
            self.render_all();
            self.update_timer();
        }

        fn hide_windows(&mut self) {
            self.close_controls();
            if self.cover_visible {
                if is_valid_hwnd(self.cover_hwnd) {
                    unsafe {
                        let _ = ShowWindow(self.cover_hwnd, SW_HIDE);
                    }
                }
                self.cover_visible = false;
            }
            if self.lyrics_visible {
                if is_valid_hwnd(self.lyrics_hwnd) {
                    unsafe {
                        let _ = ShowWindow(self.lyrics_hwnd, SW_HIDE);
                    }
                }
                self.lyrics_visible = false;
            }
            self.update_timer();
        }

        fn sync_cover_window(&mut self) {
            let (show, p) = {
                let s = self.shared.lock();
                let has_track = s.snapshot.track_id != 0 || !s.snapshot.track_title.is_empty();
                let show = self.lyrics_visible && s.enabled && s.show_cover && has_track;
                (show, s.placement)
            };
            if !show {
                if self.cover_visible {
                    self.close_controls();
                    if is_valid_hwnd(self.cover_hwnd) {
                        unsafe {
                            let _ = ShowWindow(self.cover_hwnd, SW_HIDE);
                        }
                    }
                    self.cover_visible = false;
                }
                return;
            }
            let cp = taskbar_lyrics_cover_placement(p);
            if cp.parent == 0 || cp.width <= 0 || cp.height <= 0 {
                return;
            }
            let Ok(cover_hwnd) = self.ensure_cover_hwnd() else {
                return;
            };
            if place_taskbar_child(cover_hwnd, cp, false).is_ok() {
                unsafe {
                    // Keep cover above lyrics sibling
                    let _ = SetWindowPos(
                        cover_hwnd,
                        Some(HWND_TOP),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                    if !self.cover_visible {
                        let _ = ShowWindow(cover_hwnd, SW_SHOWNOACTIVATE);
                    }
                }
                self.cover_visible = true;
            }
        }

        fn toggle_controls(&mut self) {
            let open = {
                let s = self.shared.lock();
                s.controls_open
            };
            if open {
                self.close_controls();
                return;
            }
            let (p, show) = {
                let s = self.shared.lock();
                let has_track = s.snapshot.track_id != 0 || !s.snapshot.track_title.is_empty();
                (s.placement, self.lyrics_visible && s.enabled && has_track)
            };
            if !show || !self.cover_visible {
                return;
            }

            let dpi = p.dpi.max(96) as i32;
            let cw = CONTROLS_WIDTH * dpi / 96;
            let ch = CONTROLS_HEIGHT * dpi / 96;
            let mut cover_rect = RECT::default();
            if unsafe { GetWindowRect(self.cover_hwnd, &mut cover_rect) }.is_err() {
                return;
            }
            let gap = 16 * dpi / 96;
            let x = if p.right_aligned {
                (cover_rect.right - cw).max(0)
            } else {
                cover_rect.left
            };
            let y = (cover_rect.top - ch - gap).max(0);

            {
                let mut s = self.shared.lock();
                s.controls_open = true;
            }
            unsafe {
                let corner = DWMWCP_ROUND.0 as u32;
                let _ = DwmSetWindowAttribute(
                    self.controls_hwnd,
                    DWMWA_WINDOW_CORNER_PREFERENCE,
                    (&corner as *const u32).cast(),
                    size_of::<u32>() as u32,
                );
                let _ = SetWindowPos(
                    self.controls_hwnd,
                    Some(HWND(-1isize as *mut _)), // HWND_TOPMOST
                    x,
                    y,
                    cw,
                    ch,
                    SWP_SHOWWINDOW,
                );
                let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(
                    self.controls_hwnd,
                );
            }
            self.render_controls();
            self.update_timer();
        }

        fn close_controls(&mut self) {
            let was_open = {
                let mut s = self.shared.lock();
                let prev = s.controls_open;
                s.controls_open = false;
                s.hovered_btn = None;
                prev
            };
            if was_open {
                unsafe {
                    let _ = ShowWindow(self.controls_hwnd, SW_HIDE);
                }
                self.render_cover();
                self.update_timer();
            }
        }

        fn sync_cover_bitmap(&mut self) {
            let next_rgba = {
                let mut s = self.shared.lock();
                if !s.cover_dirty {
                    return;
                }
                s.cover_dirty = false;
                s.cover_rgba.clone()
            };
            self.cover_bitmap = next_rgba
                .and_then(|(rgba, w, h)| self.d2d.create_bitmap_from_rgba(&rgba, w, h).ok());
        }

        fn render_all(&mut self) {
            self.sync_cover_bitmap();
            if self.lyrics_visible {
                self.render_lyrics();
            }
            if self.cover_visible {
                self.render_cover();
            }
            if self.shared.lock().controls_open {
                self.render_controls();
            }
        }

        fn render_lyrics(&mut self) {
            let (p, show_cover, font_family, snapshot, pos_ms) = {
                let s = self.shared.lock();
                (
                    s.placement,
                    s.show_cover,
                    s.font_family.clone(),
                    s.snapshot.clone(),
                    Self::effective_position_ms(&s),
                )
            };
            if p.width <= 0 || p.height <= 0 {
                return;
            }
            let w = p.width as u32;
            let h = p.height as u32;
            if self.lyrics_surface.resize(&self.d2d, w, h).is_err() {
                return;
            }
            if self.lyrics_surface.begin_draw(&self.d2d).is_err() {
                return;
            }

            let text_raw = if snapshot.instrumental {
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

            let primary = taskbar_lyric_single_line(&text_raw);
            let secondary = taskbar_lyric_single_line(&snapshot.secondary_text);

            if !primary.is_empty() {
                let scale = p.dpi.max(96) as f32 / 96.0;
                let mut inset = TASKBAR_LYRICS_COVER_INSET as f32 * scale;
                if show_cover && (snapshot.track_id != 0 || !snapshot.track_title.is_empty()) {
                    inset += taskbar_inline_cover_size(h as f32 / scale) * scale
                        + TASKBAR_LYRICS_COVER_GAP as f32 * scale;
                }
                let available = (w as f32 - inset - 6.0 * scale).max(1.0);
                let vp_x = if p.right_aligned {
                    TASKBAR_LYRICS_COVER_INSET as f32 * scale
                } else {
                    inset
                };

                let base_size = 16.0 * scale;
                let primary_layout = self.d2d.get_or_shape_layout(
                    &primary,
                    &font_family,
                    base_size,
                    600,
                    p.dpi,
                    4096.0,
                    h as f32,
                    false,
                    false,
                );
                if let Ok(mut pri) = primary_layout {
                    let mut total_h = pri.height;
                    let mut sec_layout = if !secondary.is_empty() {
                        self.d2d
                            .get_or_shape_layout(
                                &secondary,
                                &font_family,
                                base_size,
                                600,
                                p.dpi,
                                4096.0,
                                h as f32,
                                false,
                                false,
                            )
                            .ok()
                    } else {
                        None
                    };
                    if let Some(sec) = &sec_layout {
                        total_h += sec.height + 1.0 * scale;
                    }
                    // Shrink proportionally if dual-line exceeds taskbar height
                    if total_h > (h as f32 - 2.0 * scale).max(1.0) {
                        let gap = if sec_layout.is_some() { 1.0 * scale } else { 0.0 };
                        let fit_size = (base_size * (h as f32 - 2.0 * scale - gap).max(1.0)
                            / (total_h - gap).max(1.0))
                        .max(8.0);
                        if let Ok(shrunk) = self.d2d.get_or_shape_layout(
                            &primary,
                            &font_family,
                            fit_size,
                            600,
                            p.dpi,
                            4096.0,
                            h as f32,
                            false,
                            false,
                        ) {
                            pri = shrunk;
                        }
                        if !secondary.is_empty() {
                            sec_layout = self
                                .d2d
                                .get_or_shape_layout(
                                    &secondary,
                                    &font_family,
                                    fit_size,
                                    600,
                                    p.dpi,
                                    4096.0,
                                    h as f32,
                                    false,
                                    false,
                                )
                                .ok();
                        }
                        total_h = pri.height
                            + sec_layout.as_ref().map_or(0.0, |s| s.height + 1.0 * scale);
                    }

                    // Compute karaoke progress
                    let progress = compute_line_progress(&snapshot, pos_ms);
                    let progress_x = pri.width * progress;
                    let x = taskbar_lyric_draw_x(
                        vp_x,
                        available,
                        pri.width,
                        progress_x,
                        p.right_aligned,
                    );
                    let y = (h as f32 - total_h) * 0.5;

                    let (sung_argb, rest_argb, outline_argb) = if p.dark {
                        (0xF2EC_EEED, 0x7AEC_EEED, 0xCC11_1111)
                    } else {
                        (0xF21A_211E, 0x7A1A_211E, 0xCCFF_FFFF)
                    };

                    let clip_rect = D2D_RECT_F {
                        left: vp_x,
                        top: 0.0,
                        right: vp_x + available,
                        bottom: h as f32,
                    };
                    unsafe {
                        self.d2d.dc.PushAxisAlignedClip(
                            &clip_rect,
                            windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                        );
                    }

                    let _ = self.d2d.draw_karaoke_text(
                        &pri.layout,
                        Vector2 { X: x, Y: y },
                        pri.width,
                        progress,
                        argb_color(sung_argb, 1.0),
                        argb_color(rest_argb, 1.0),
                        Some(argb_color(outline_argb, 1.0)),
                    );

                    if let Some(sec) = sec_layout {
                        let sec_x = taskbar_lyric_draw_x(
                            vp_x,
                            available,
                            sec.width,
                            sec.width * progress,
                            p.right_aligned,
                        );
                        let sec_y = y + pri.height + 1.0 * scale;
                        let _ = self.d2d.draw_karaoke_text(
                            &sec.layout,
                            Vector2 { X: sec_x, Y: sec_y },
                            sec.width,
                            0.0,
                            argb_color(sung_argb, 1.0),
                            argb_color(rest_argb, 1.0),
                            Some(argb_color(outline_argb, 1.0)),
                        );
                    }

                    unsafe {
                        self.d2d.dc.PopAxisAlignedClip();
                    }
                }
            }

            let _ = self
                .lyrics_surface
                .end_draw_and_present(&self.d2d, self.lyrics_hwnd);
        }

        fn render_cover(&mut self) {
            let (p, hovered, open) = {
                let s = self.shared.lock();
                (s.placement, s.cover_hovered, s.controls_open)
            };
            let cp = taskbar_lyrics_cover_placement(p);
            if cp.width <= 0 || cp.height <= 0 {
                return;
            }
            let w = cp.width as u32;
            let h = cp.height as u32;
            if self.cover_surface.resize(&self.d2d, w, h).is_err() {
                return;
            }
            if self.cover_surface.begin_draw(&self.d2d).is_err() {
                return;
            }

            let rect = D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: w as f32,
                bottom: h as f32,
            };
            let radius = 6.0f32.min(w.min(h) as f32 * 0.5);
            let bg = if p.dark {
                0xFF22_2222
            } else {
                0xFFF0_F0F0
            };
            let _ = self.d2d.fill_rounded_rect(rect, radius, argb_color(bg, 1.0));

            if let Some(bmp) = &self.cover_bitmap {
                let rounded = D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: radius,
                    radiusY: radius,
                };
                if let Ok(geo) = unsafe { self.d2d.d2d_factory.CreateRoundedRectangleGeometry(&rounded) } {
                    if let Ok(layer) = unsafe { self.d2d.dc.CreateLayer(None) } {
                        let params = windows::Win32::Graphics::Direct2D::D2D1_LAYER_PARAMETERS1 {
                            contentBounds: rect,
                            geometricMask: std::mem::ManuallyDrop::new(Some(geo.into())),
                            maskAntialiasMode: windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                            maskTransform: Matrix3x2::identity(),
                            opacity: 1.0,
                            opacityBrush: std::mem::ManuallyDrop::new(None),
                            layerOptions: windows::Win32::Graphics::Direct2D::D2D1_LAYER_OPTIONS1_NONE,
                        };
                        unsafe {
                            self.d2d.dc.PushLayer(&params, &layer);
                            self.d2d.dc.DrawBitmap(
                                bmp,
                                Some(&rect),
                                1.0,
                                windows::Win32::Graphics::Direct2D::D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                                None,
                                None,
                            );
                            self.d2d.dc.PopLayer();
                        }
                    }
                }
            }

            if hovered || open {
                let _ = self.d2d.fill_rounded_rect(
                    rect,
                    radius,
                    d2d_color(0.0, 0.0, 0.0, 0.5),
                );
                if let Ok(glyph) = self.d2d.get_or_shape_layout(
                    "♫",
                    "Segoe UI Symbol",
                    (w as f32 * 0.45).max(10.0),
                    600,
                    p.dpi,
                    w as f32,
                    h as f32,
                    false,
                    true,
                ) {
                    if let Ok(br) = self.d2d.create_brush(d2d_color(1.0, 1.0, 1.0, 0.95)) {
                        unsafe {
                            self.d2d.dc.DrawTextLayout(
                                Vector2 { X: 0.0, Y: 0.0 },
                                &glyph.layout,
                                &br,
                                windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                            );
                        }
                    }
                }
            }

            let _ = self
                .cover_surface
                .end_draw_and_present(&self.d2d, self.cover_hwnd);
        }

        fn render_controls(&mut self) {
            let (p, white_mat, font_family, snapshot, pos_ms, hovered_btn) = {
                let s = self.shared.lock();
                if !s.controls_open {
                    return;
                }
                (
                    s.placement,
                    s.material_white,
                    s.font_family.clone(),
                    s.snapshot.clone(),
                    Self::effective_position_ms(&s),
                    s.hovered_btn,
                )
            };
            let dpi = p.dpi.max(96);
            let scale = dpi as f32 / 96.0;
            let w = (CONTROLS_WIDTH as f32 * scale).round() as u32;
            let h = (CONTROLS_HEIGHT as f32 * scale).round() as u32;
            if self.controls_surface.resize(&self.d2d, w, h).is_err() {
                return;
            }
            if self.controls_surface.begin_draw(&self.d2d).is_err() {
                return;
            }

            let dark = if white_mat { false } else { p.dark };
            let bg_argb = if dark { 0xF219_1919 } else { 0xF8F9_F9F9 };
            let text_argb = if dark { 0xFFEC_EEED } else { 0xFF1A_211E };
            let muted_argb = if dark { 0xFFB4_B4B4 } else { 0xFF64_6464 };
            let surface_argb = if dark { 0xFF2A_2A2A } else { 0xFFE8_E8E8 };
            let hover_argb = if dark { 0xFF3A_3A3A } else { 0xFFD9_D9D9 };

            let _ = self.d2d.fill_rounded_rect(
                D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: w as f32,
                    bottom: h as f32,
                },
                12.0 * scale,
                argb_color(bg_argb, 1.0),
            );

            let pad = 12.0 * scale;
            let art_size = 64.0 * scale;
            let art_rect = D2D_RECT_F {
                left: pad,
                top: pad,
                right: pad + art_size,
                bottom: pad + art_size,
            };
            let _ = self.d2d.fill_rounded_rect(
                art_rect,
                7.0 * scale,
                argb_color(surface_argb, 1.0),
            );
            if let Some(bmp) = &self.cover_bitmap {
                unsafe {
                    self.d2d.dc.DrawBitmap(
                        bmp,
                        Some(&art_rect),
                        1.0,
                        windows::Win32::Graphics::Direct2D::D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                        None,
                        None,
                    );
                }
            }

            // Title + artist
            let text_left = pad + art_size + 12.0 * scale;
            let controls_left = w as f32 - pad - 108.0 * scale;
            let text_w = (controls_left - text_left - 8.0 * scale).max(40.0);
            if let Ok(title) = self.d2d.get_or_shape_layout(
                &snapshot.track_title,
                &font_family,
                14.0 * scale,
                600,
                dpi,
                text_w,
                22.0 * scale,
                false,
                false,
            ) {
                if let Ok(br) = self.d2d.create_brush(argb_color(text_argb, 1.0)) {
                    unsafe {
                        self.d2d.dc.DrawTextLayout(
                            Vector2 {
                                X: text_left,
                                Y: pad + 10.0 * scale,
                            },
                            &title.layout,
                            &br,
                            windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                        );
                    }
                }
            }
            if let Ok(artist) = self.d2d.get_or_shape_layout(
                &snapshot.artist_names,
                &font_family,
                13.0 * scale,
                400,
                dpi,
                text_w,
                20.0 * scale,
                false,
                false,
            ) {
                if let Ok(br) = self.d2d.create_brush(argb_color(muted_argb, 1.0)) {
                    unsafe {
                        self.d2d.dc.DrawTextLayout(
                            Vector2 {
                                X: text_left,
                                Y: pad + 34.0 * scale,
                            },
                            &artist.layout,
                            &br,
                            windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                        );
                    }
                }
            }

            // Buttons: Prev (28x28), Play/Pause (36x36), Next (28x28)
            let btn_specs = [
                (0usize, controls_left, pad + 18.0 * scale, 28.0 * scale, "⏮"),
                (
                    1usize,
                    controls_left + 36.0 * scale,
                    pad + 14.0 * scale,
                    36.0 * scale,
                    if snapshot.playing { "⏸" } else { "▶" },
                ),
                (
                    2usize,
                    controls_left + 80.0 * scale,
                    pad + 18.0 * scale,
                    28.0 * scale,
                    "⏭",
                ),
            ];
            for (idx, bx, by, bsz, glyph) in btn_specs {
                let bg = if hovered_btn == Some(idx) {
                    hover_argb
                } else {
                    surface_argb
                };
                let _ = self.d2d.fill_rounded_rect(
                    D2D_RECT_F {
                        left: bx,
                        top: by,
                        right: bx + bsz,
                        bottom: by + bsz,
                    },
                    bsz * 0.5,
                    argb_color(bg, 1.0),
                );
                if let Ok(lbl) = self.d2d.get_or_shape_layout(
                    glyph,
                    "Segoe UI Symbol",
                    13.0 * scale,
                    600,
                    dpi,
                    bsz,
                    bsz,
                    false,
                    true,
                ) {
                    if let Ok(br) = self.d2d.create_brush(argb_color(text_argb, 1.0)) {
                        unsafe {
                            self.d2d.dc.DrawTextLayout(
                                Vector2 { X: bx, Y: by },
                                &lbl.layout,
                                &br,
                                windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                            );
                        }
                    }
                }
            }

            // Progress bar + timestamps
            let bar_y = pad + art_size + 12.0 * scale;
            let bar_w = (w as f32 - 2.0 * pad).max(1.0);
            let bar_h = 4.0 * scale;
            let _ = self.d2d.fill_rounded_rect(
                D2D_RECT_F {
                    left: pad,
                    top: bar_y,
                    right: pad + bar_w,
                    bottom: bar_y + bar_h,
                },
                bar_h * 0.5,
                argb_color(surface_argb, 1.0),
            );
            let frac = if snapshot.duration_ms > 0 {
                (pos_ms as f32 / snapshot.duration_ms as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            if frac > 0.0 {
                let _ = self.d2d.fill_rounded_rect(
                    D2D_RECT_F {
                        left: pad,
                        top: bar_y,
                        right: pad + bar_w * frac,
                        bottom: bar_y + bar_h,
                    },
                    bar_h * 0.5,
                    argb_color(0xFF30_A46C, 1.0),
                );
            }

            let time_text = format!(
                "{} / {}",
                format_clock(pos_ms),
                format_clock(snapshot.duration_ms)
            );
            if let Ok(t) = self.d2d.get_or_shape_layout(
                &time_text,
                &font_family,
                11.0 * scale,
                400,
                dpi,
                bar_w,
                16.0 * scale,
                false,
                false,
            ) {
                if let Ok(br) = self.d2d.create_brush(argb_color(muted_argb, 1.0)) {
                    unsafe {
                        self.d2d.dc.DrawTextLayout(
                            Vector2 {
                                X: pad,
                                Y: bar_y + 8.0 * scale,
                            },
                            &t.layout,
                            &br,
                            windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                        );
                    }
                }
            }

            let _ = self
                .controls_surface
                .end_draw_and_present(&self.d2d, self.controls_hwnd);
        }

        fn hit_test_controls(&self, x: i32, y: i32) -> ControlsHit {
            let dpi = self.shared.lock().placement.dpi.max(96) as f32;
            let scale = dpi / 96.0;
            let w = (CONTROLS_WIDTH as f32 * scale).round();
            let pad = 12.0 * scale;
            let art_size = 64.0 * scale;
            let controls_left = w - pad - 108.0 * scale;
            let fx = x as f32;
            let fy = y as f32;

            let in_rect = |rx: f32, ry: f32, rw: f32, rh: f32| {
                fx >= rx && fx <= rx + rw && fy >= ry && fy <= ry + rh
            };
            if in_rect(controls_left, pad + 18.0 * scale, 28.0 * scale, 28.0 * scale) {
                return ControlsHit::Button(0);
            }
            if in_rect(
                controls_left + 36.0 * scale,
                pad + 14.0 * scale,
                36.0 * scale,
                36.0 * scale,
            ) {
                return ControlsHit::Button(1);
            }
            if in_rect(
                controls_left + 80.0 * scale,
                pad + 18.0 * scale,
                28.0 * scale,
                28.0 * scale,
            ) {
                return ControlsHit::Button(2);
            }
            let bar_y = pad + art_size + 6.0 * scale;
            let bar_w = (w - 2.0 * pad).max(1.0);
            if in_rect(pad, bar_y, bar_w, 18.0 * scale) {
                let frac = ((fx - pad) / bar_w).clamp(0.0, 1.0);
                return ControlsHit::Seek(frac);
            }
            ControlsHit::None
        }
    }

    enum ControlsHit {
        None,
        Button(usize),
        Seek(f32),
    }

    fn format_clock(ms: u64) -> String {
        let secs = ms / 1000;
        format!("{}:{:02}", secs / 60, secs % 60)
    }

    fn compute_line_progress(snapshot: &LyricFrameSnapshot, pos_ms: u64) -> f32 {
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
        static TLS_HOST: std::cell::RefCell<Option<*mut TaskbarWindowHost>> = const { std::cell::RefCell::new(None) };
    }

    unsafe extern "system" fn taskbar_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let host_ptr = TLS_HOST.with(|c| *c.borrow());
        if let Some(ptr) = host_ptr {
            let host = unsafe { &mut *ptr };
            let tb_created = taskbar_created_msg();
            if tb_created != 0 && msg == tb_created {
                if let Some(mon) = &host.monitor {
                    mon.trigger();
                }
                return LRESULT(0);
            }
            if hwnd == host.lyrics_hwnd && msg == WM_TIMER && wparam.0 == TIMER_TICK_ID {
                host.render_all();
                return LRESULT(0);
            }
            if hwnd == host.cover_hwnd {
                match msg {
                    WM_MOUSEMOVE => {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        unsafe {
                            let _ = TrackMouseEvent(&mut tme);
                        }
                        let changed = {
                            let mut s = host.shared.lock();
                            let prev = s.cover_hovered;
                            s.cover_hovered = true;
                            !prev
                        };
                        if changed {
                            host.render_cover();
                        }
                        return LRESULT(0);
                    }
                    WM_MOUSELEAVE => {
                        {
                            let mut s = host.shared.lock();
                            s.cover_hovered = false;
                        }
                        host.render_cover();
                        return LRESULT(0);
                    }
                    WM_LBUTTONUP => {
                        host.toggle_controls();
                        return LRESULT(0);
                    }
                    _ => {}
                }
            }
            if hwnd == host.controls_hwnd {
                match msg {
                    WM_ACTIVATE => {
                        if (wparam.0 & 0xFFFF) == 0 {
                            host.close_controls();
                        }
                        return LRESULT(0);
                    }
                    WM_KEYDOWN => {
                        if wparam.0 == VK_ESCAPE.0 as usize {
                            host.close_controls();
                            return LRESULT(0);
                        }
                    }
                    WM_MOUSEMOVE => {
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
                        let btn = match host.hit_test_controls(x, y) {
                            ControlsHit::Button(b) => Some(b),
                            _ => None,
                        };
                        let changed = {
                            let mut s = host.shared.lock();
                            let prev = s.hovered_btn;
                            s.hovered_btn = btn;
                            prev != btn
                        };
                        if changed {
                            host.render_controls();
                        }
                        return LRESULT(0);
                    }
                    WM_MOUSELEAVE => {
                        {
                            let mut s = host.shared.lock();
                            s.hovered_btn = None;
                        }
                        host.render_controls();
                        return LRESULT(0);
                    }
                    WM_LBUTTONDOWN | WM_LBUTTONUP => {
                        if msg == WM_LBUTTONUP {
                            let x = (lparam.0 & 0xFFFF) as i16 as i32;
                            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                            match host.hit_test_controls(x, y) {
                                ControlsHit::Button(0) => (host.on_media)(MediaCommand::Previous),
                                ControlsHit::Button(1) => (host.on_media)(MediaCommand::TogglePlay),
                                ControlsHit::Button(2) => (host.on_media)(MediaCommand::Next),
                                ControlsHit::Seek(frac) => {
                                    let dur = host.shared.lock().snapshot.duration_ms;
                                    if dur > 0 {
                                        let target = ((dur as f32) * frac).round() as u64;
                                        (host.on_media)(MediaCommand::SeekMs(target));
                                    }
                                }
                                ControlsHit::Button(_) | ControlsHit::None => {}
                            }
                        }
                        return LRESULT(0);
                    }
                    _ => {}
                }
            }
            if msg == WM_DESTROY {
                if hwnd == host.lyrics_hwnd {
                    host.lyrics_hwnd = HWND::default();
                    host.lyrics_visible = false;
                    host.timer_active = false;
                    if host.shutting_down {
                        unsafe {
                            PostQuitMessage(0);
                        }
                    }
                    return LRESULT(0);
                }
                if hwnd == host.cover_hwnd {
                    host.cover_hwnd = HWND::default();
                    host.cover_visible = false;
                    host.close_controls();
                    return LRESULT(0);
                }
                if hwnd == host.controls_hwnd {
                    host.controls_hwnd = HWND::default();
                    host.shared.lock().controls_open = false;
                    return LRESULT(0);
                }
            }
        }
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    pub struct TaskbarLyricsOverlay {
        thread_id: u32,
        tx: mpsc::Sender<TaskbarCmd>,
        stopped: Arc<AtomicBool>,
        join: Mutex<Option<JoinHandle<()>>>,
    }

    impl TaskbarLyricsOverlay {
        pub fn start(on_media: MediaCommandCallback) -> Result<Self> {
            let (init_tx, init_rx) = mpsc::sync_channel::<Result<u32>>(1);
            let (cmd_tx, cmd_rx) = mpsc::channel::<TaskbarCmd>();
            let cmd_tx_thread = cmd_tx.clone();
            let stopped = Arc::new(AtomicBool::new(false));
            let stopped_thread = Arc::clone(&stopped);

            let join = std::thread::Builder::new()
                .name("lilt-taskbar-lyrics".into())
                .spawn(move || {
                    let tid = unsafe { GetCurrentThreadId() };
                    let hinst: HINSTANCE = unsafe { GetModuleHandleW(None) }
                        .map(Into::into)
                        .unwrap_or_default();
                    let class_name = to_wide("LiltTaskbarLyricsClass");
                    let wc = WNDCLASSEXW {
                        cbSize: size_of::<WNDCLASSEXW>() as u32,
                        lpfnWndProc: Some(taskbar_wnd_proc),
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
                    let lyrics_surface = match LayeredD2DSurface::new(&d2d, 280, 42) {
                        Ok(s) => s,
                        Err(e) => {
                            let _ = init_tx.send(Err(e));
                            return;
                        }
                    };
                    let cover_surface = match LayeredD2DSurface::new(&d2d, 34, 34) {
                        Ok(s) => s,
                        Err(e) => {
                            let _ = init_tx.send(Err(e));
                            return;
                        }
                    };
                    let controls_surface = match LayeredD2DSurface::new(
                        &d2d,
                        CONTROLS_WIDTH as u32,
                        CONTROLS_HEIGHT as u32,
                    ) {
                        Ok(s) => s,
                        Err(e) => {
                            let _ = init_tx.send(Err(e));
                            return;
                        }
                    };

                    let title_controls = to_wide("任务栏歌曲控制");

                    let lyrics_hwnd = match create_lyrics_hwnd(hinst, PCWSTR(class_name.as_ptr())) {
                        Ok(h) => h,
                        Err(e) => {
                            let _ = init_tx.send(Err(e));
                            return;
                        }
                    };
                    let cover_hwnd = match create_cover_hwnd(hinst, PCWSTR(class_name.as_ptr())) {
                        Ok(h) => h,
                        Err(e) => {
                            unsafe {
                                let _ = DestroyWindow(lyrics_hwnd);
                            }
                            let _ = init_tx.send(Err(e));
                            return;
                        }
                    };
                    let controls_hwnd = unsafe {
                        CreateWindowExW(
                            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                            PCWSTR(class_name.as_ptr()),
                            PCWSTR(title_controls.as_ptr()),
                            WS_POPUP,
                            0,
                            0,
                            CONTROLS_WIDTH,
                            CONTROLS_HEIGHT,
                            None,
                            None::<HMENU>,
                            Some(hinst),
                            None,
                        )
                    }
                    .unwrap_or_default();

                    if controls_hwnd.is_invalid() {
                        unsafe {
                            let _ = DestroyWindow(cover_hwnd);
                            let _ = DestroyWindow(lyrics_hwnd);
                        }
                        let _ = init_tx.send(Err(LiltError::Other(
                            "CreateWindowExW failed for taskbar controls".into(),
                        )));
                        return;
                    }

                    unsafe {
                        let _ = SetLayeredWindowAttributes(controls_hwnd, COLORREF(0), 255, LWA_ALPHA);
                    }

                    let mut host = Box::new(TaskbarWindowHost {
                        shared: Arc::new(Mutex::new(TaskbarShared {
                            snapshot: LyricFrameSnapshot::default(),
                            snapshot_at: Instant::now(),
                            enabled: false,
                            show_cover: true,
                            material_white: false,
                            font_family: String::new(),
                            cover_rgba: None,
                            cover_dirty: false,
                            placement: TaskbarPlacement::default(),
                            controls_open: false,
                            cover_hovered: false,
                            hovered_btn: None,
                        })),
                        on_media,
                        hinst,
                        class_name,
                        lyrics_hwnd,
                        cover_hwnd,
                        controls_hwnd,
                        d2d,
                        lyrics_surface,
                        cover_surface,
                        controls_surface,
                        cover_bitmap: None,
                        lyrics_visible: false,
                        cover_visible: false,
                        monitor: None,
                        thread_id: tid,
                        timer_active: false,
                        shutting_down: false,
                    });

                    TLS_HOST.with(|c| {
                        *c.borrow_mut() = Some(&mut *host as *mut TaskbarWindowHost);
                    });

                    let _ = init_tx.send(Ok(tid));

                    let mut msg = MSG::default();
                    while !stopped_thread.load(Ordering::Acquire) {
                        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) };
                        if ret.0 <= 0 {
                            break;
                        }
                        if msg.message == WM_TASKBAR_CMD {
                            while let Ok(cmd) = cmd_rx.try_recv() {
                                match cmd {
                                    TaskbarCmd::SetEnabled(en) => {
                                        let prev = {
                                            let mut s = host.shared.lock();
                                            let p = s.enabled;
                                            s.enabled = en;
                                            p
                                        };
                                        if en && !prev {
                                            let tx_mon = cmd_tx_thread.clone();
                                            let target_tid = host.thread_id;
                                            host.monitor = Some(TaskbarMonitor::start(move |p| {
                                                let _ = tx_mon.send(TaskbarCmd::PlacementUpdate(p));
                                                unsafe {
                                                    let _ = PostThreadMessageW(
                                                        target_tid,
                                                        WM_TASKBAR_CMD,
                                                        WPARAM(0),
                                                        LPARAM(0),
                                                    );
                                                }
                                            }));
                                        } else if !en {
                                            if let Some(m) = host.monitor.take() {
                                                m.stop();
                                            }
                                            host.hide_windows();
                                        }
                                    }
                                    TaskbarCmd::SetShowCover(show) => {
                                        host.shared.lock().show_cover = show;
                                        host.sync_cover_window();
                                        host.render_all();
                                    }
                                    TaskbarCmd::SetMaterialWhite(white) => {
                                        host.shared.lock().material_white = white;
                                        if host.shared.lock().controls_open {
                                            host.render_controls();
                                        }
                                    }
                                    TaskbarCmd::SetFontFamily(font) => {
                                        host.shared.lock().font_family = font;
                                        host.render_all();
                                    }
                                    TaskbarCmd::UpdateSnapshot(snap) => {
                                        {
                                            let mut s = host.shared.lock();
                                            s.snapshot = *snap;
                                            s.snapshot_at = Instant::now();
                                        }
                                        host.sync_cover_window();
                                        host.render_all();
                                        host.update_timer();
                                    }
                                    TaskbarCmd::SetCoverBytes(bytes) => {
                                        let decoded = bytes.and_then(|raw| {
                                            image::load_from_memory(&raw).ok().map(|img| {
                                                let rgba = img.into_rgba8();
                                                let (w, h) = rgba.dimensions();
                                                (rgba.into_raw(), w, h)
                                            })
                                        });
                                        {
                                            let mut s = host.shared.lock();
                                            s.cover_rgba = decoded;
                                            s.cover_dirty = true;
                                        }
                                        host.render_all();
                                    }
                                    TaskbarCmd::PlacementUpdate(p) => {
                                        host.handle_placement(p);
                                    }
                                    #[cfg(test)]
                                    TaskbarCmd::TestSetEnabledOnly(en) => {
                                        host.shared.lock().enabled = en;
                                    }
                                    #[cfg(test)]
                                    TaskbarCmd::QueryHandles(reply) => {
                                        let _ = reply.send((
                                            host.lyrics_hwnd.0 as isize,
                                            host.cover_hwnd.0 as isize,
                                        ));
                                    }
                                    TaskbarCmd::Shutdown => {
                                        host.shutting_down = true;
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

                    host.shutting_down = true;
                    if let Some(m) = host.monitor.take() {
                        m.stop();
                    }
                    detach_taskbar_child(host.cover_hwnd);
                    detach_taskbar_child(host.lyrics_hwnd);
                    unsafe {
                        if is_valid_hwnd(host.controls_hwnd) {
                            let _ = DestroyWindow(host.controls_hwnd);
                        }
                        if is_valid_hwnd(host.cover_hwnd) {
                            let _ = DestroyWindow(host.cover_hwnd);
                        }
                        if is_valid_hwnd(host.lyrics_hwnd) {
                            let _ = DestroyWindow(host.lyrics_hwnd);
                        }
                    }
                    TLS_HOST.with(|c| {
                        *c.borrow_mut() = None;
                    });
                })
                .map_err(|e| LiltError::Other(format!("spawn lilt-taskbar-lyrics failed: {e}")))?;

            let thread_id = init_rx
                .recv()
                .map_err(|e| LiltError::Other(format!("taskbar lyrics init failed: {e}")))??;

            Ok(Self {
                thread_id,
                tx: cmd_tx,
                stopped,
                join: Mutex::new(Some(join)),
            })
        }

        fn send(&self, cmd: TaskbarCmd) {
            if self.stopped.load(Ordering::Acquire) {
                return;
            }
            let _ = self.tx.send(cmd);
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, WM_TASKBAR_CMD, WPARAM(0), LPARAM(0));
            }
        }

        pub fn set_enabled(&self, enabled: bool) {
            self.send(TaskbarCmd::SetEnabled(enabled));
        }

        pub fn set_show_cover(&self, show: bool) {
            self.send(TaskbarCmd::SetShowCover(show));
        }

        pub fn set_material_white(&self, white: bool) {
            self.send(TaskbarCmd::SetMaterialWhite(white));
        }

        pub fn set_font_family(&self, font: String) {
            self.send(TaskbarCmd::SetFontFamily(font));
        }

        pub fn update_lyrics(&self, snapshot: &LyricFrameSnapshot) {
            self.send(TaskbarCmd::UpdateSnapshot(Box::new(snapshot.clone())));
        }

        pub fn set_cover_image(&self, bytes: Option<&[u8]>) {
            self.send(TaskbarCmd::SetCoverBytes(bytes.map(|b| b.to_vec())));
        }

        #[cfg(test)]
        pub(crate) fn test_set_enabled_only(&self, enabled: bool) {
            self.send(TaskbarCmd::TestSetEnabledOnly(enabled));
        }

        #[cfg(test)]
        pub(crate) fn test_deliver_placement(&self, placement: TaskbarPlacement) {
            self.send(TaskbarCmd::PlacementUpdate(placement));
        }

        #[cfg(test)]
        pub(crate) fn test_query_handles(&self) -> (isize, isize) {
            let (tx, rx) = mpsc::channel();
            self.send(TaskbarCmd::QueryHandles(tx));
            rx.recv().unwrap_or((0, 0))
        }

        #[cfg(test)]
        pub(crate) fn is_stopped(&self) -> bool {
            self.stopped.load(Ordering::Acquire)
        }

        pub fn shutdown(&self) {
            self.stopped.store(true, Ordering::Release);
            let _ = self.tx.send(TaskbarCmd::Shutdown);
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, WM_TASKBAR_CMD, WPARAM(0), LPARAM(0));
                let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
            if let Some(j) = self.join.lock().take() {
                let _ = j.join();
            }
        }
    }

    impl Drop for TaskbarLyricsOverlay {
        fn drop(&mut self) {
            self.shutdown();
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use lilt_core::{LyricFrameSnapshot, Result};

    use crate::thumbnail_bar::MediaCommandCallback;

    pub fn guard_taskbar_context_menu(_hwnd: isize) -> Result<()> {
        Ok(())
    }
    pub fn remove_taskbar_context_menu_guard(_hwnd: isize) {}

    pub struct TaskbarLyricsOverlay;

    impl TaskbarLyricsOverlay {
        pub fn start(_on_media: MediaCommandCallback) -> Result<Self> {
            Ok(Self)
        }
        pub fn set_enabled(&self, _enabled: bool) {}
        pub fn set_show_cover(&self, _show: bool) {}
        pub fn set_material_white(&self, _white: bool) {}
        pub fn set_font_family(&self, _font: String) {}
        pub fn update_lyrics(&self, _snapshot: &LyricFrameSnapshot) {}
        pub fn set_cover_image(&self, _bytes: Option<&[u8]>) {}
        pub fn shutdown(&self) {}
    }
}

pub use imp::*;
