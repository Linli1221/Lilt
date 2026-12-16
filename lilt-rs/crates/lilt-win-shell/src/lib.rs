//! Windows native shell integration: taskbar/desktop lyrics, thumbnail toolbar, tray, DPI restore.

pub mod d2d_renderer;
pub mod desktop_lyrics;
pub mod process;
pub mod taskbar_layout;
pub mod taskbar_lyrics;
pub mod taskbar_uia;
pub mod theme;
pub mod thumbnail_bar;
pub mod tray;
pub mod window_state;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use lilt_core::{
    LyricsMode, LyricsOverlayBridge, LyricFrameSnapshot, MediaCommand, MemoryStats,
    ProcessCpuStats, Result, Settings, TrayCommand, WinShellBridge, WindowState,
};
use parking_lot::Mutex;

use crate::desktop_lyrics::{
    BoundsSettledCallback, DesktopLyricsActionCallback, DesktopLyricsOverlay,
};
use crate::process::SingleInstanceGuard;
use crate::taskbar_lyrics::TaskbarLyricsOverlay;
use crate::thumbnail_bar::{MainWindowSubclass, MediaCommandCallback, ThemeChangedCallback};
use crate::tray::{TrayCommandCallback, TrayController, TrayUnlockCallback};

/// Native Windows shell integration implementing `lilt_core::WinShellBridge`.
pub struct WinShellImpl {
    on_media: MediaCommandCallback,
    on_tray: TrayCommandCallback,
    on_theme: Option<ThemeChangedCallback>,
    on_unlock_desktop: Option<TrayUnlockCallback>,
    single_instance: Mutex<Option<SingleInstanceGuard>>,
    subclass: Mutex<Option<MainWindowSubclass>>,
    tray: Mutex<Option<TrayController>>,
    desktop_locked: AtomicBool,
}

impl Default for WinShellImpl {
    fn default() -> Self {
        Self::new(Arc::new(|_| {}), Arc::new(|_| {}))
    }
}

impl WinShellImpl {
    pub fn new(on_media: MediaCommandCallback, on_tray: TrayCommandCallback) -> Self {
        Self {
            on_media,
            on_tray,
            on_theme: None,
            on_unlock_desktop: None,
            single_instance: Mutex::new(None),
            subclass: Mutex::new(None),
            tray: Mutex::new(None),
            desktop_locked: AtomicBool::new(false),
        }
    }

    pub fn with_theme_callback(mut self, on_theme: ThemeChangedCallback) -> Self {
        self.on_theme = Some(on_theme);
        self
    }

    pub fn with_unlock_callback(mut self, on_unlock: TrayUnlockCallback) -> Self {
        self.on_unlock_desktop = Some(on_unlock);
        self
    }

    pub fn set_desktop_locked_state(&self, locked: bool) {
        self.desktop_locked.store(locked, Ordering::Relaxed);
    }
}

impl WinShellBridge for WinShellImpl {
    fn acquire_single_instance(&self, app_id: &str) -> Result<bool> {
        let mut guard_slot = self.single_instance.lock();
        if guard_slot.is_some() {
            return Ok(true);
        }
        match process::acquire_single_instance(app_id)? {
            Some(guard) => {
                *guard_slot = Some(guard);
                Ok(true)
            }
            None => Ok(false),
        }
    }

    fn attach_main_window(&self, hwnd: isize) -> Result<()> {
        let subclass = MainWindowSubclass::attach(
            hwnd,
            Arc::clone(&self.on_media),
            self.on_theme.clone(),
        )?;
        *self.subclass.lock() = Some(subclass);
        Ok(())
    }

    fn update_thumbnail_bar(&self, playing: bool, can_prev: bool, can_next: bool) -> Result<()> {
        if let Some(sub) = self.subclass.lock().as_ref() {
            sub.update(playing, can_prev, can_next)?;
        }
        Ok(())
    }

    fn init_tray(&self, tooltip: &str) -> Result<()> {
        let mut tray_slot = self.tray.lock();
        if tray_slot.is_some() {
            return Ok(());
        }
        let controller = TrayController::start(
            tooltip,
            Arc::clone(&self.on_tray),
            self.on_unlock_desktop.clone(),
        )?;
        *tray_slot = Some(controller);
        Ok(())
    }

    fn update_tray_state(
        &self,
        playing: bool,
        lyrics_enabled: bool,
        lyrics_mode: LyricsMode,
    ) -> Result<()> {
        if let Some(tray) = self.tray.lock().as_ref() {
            tray.update(
                playing,
                lyrics_enabled,
                lyrics_mode,
                self.desktop_locked.load(Ordering::Relaxed),
            );
        }
        Ok(())
    }

    fn restore_window_bounds(&self, hwnd: isize, state: &WindowState) -> Result<()> {
        window_state::restore_window_bounds(hwnd, state)
    }

    fn capture_window_bounds(&self, hwnd: isize, prev: Option<&WindowState>) -> Result<WindowState> {
        window_state::capture_window_bounds(hwnd, prev)
    }

    fn system_uses_dark_theme(&self) -> bool {
        theme::system_uses_dark_theme()
    }

    fn process_memory_stats(&self) -> Result<MemoryStats> {
        process::process_memory_stats()
    }

    fn process_cpu_stats(&self) -> Result<ProcessCpuStats> {
        process::process_cpu_stats()
    }

    fn shutdown(&self) {
        if let Some(tray) = self.tray.lock().take() {
            tray.shutdown();
        }
        *self.subclass.lock() = None;
        *self.single_instance.lock() = None;
    }
}

/// Native Windows external lyrics overlay bridge implementing `lilt_core::LyricsOverlayBridge`.
pub struct LyricsOverlayImpl {
    on_media: MediaCommandCallback,
    on_desktop_action: Option<DesktopLyricsActionCallback>,
    on_bounds_settled: Option<BoundsSettledCallback>,
    desktop: Mutex<Option<DesktopLyricsOverlay>>,
    taskbar: Mutex<Option<TaskbarLyricsOverlay>>,
    pending_bounds: Mutex<Option<WindowState>>,
    desktop_enabled: AtomicBool,
    taskbar_enabled: AtomicBool,
    dark_mode: AtomicBool,
}

impl Default for LyricsOverlayImpl {
    fn default() -> Self {
        Self::new(Arc::new(|_| {}))
    }
}

impl LyricsOverlayImpl {
    pub fn new(on_media: MediaCommandCallback) -> Self {
        Self {
            on_media,
            on_desktop_action: None,
            on_bounds_settled: None,
            desktop: Mutex::new(None),
            taskbar: Mutex::new(None),
            pending_bounds: Mutex::new(None),
            desktop_enabled: AtomicBool::new(false),
            taskbar_enabled: AtomicBool::new(false),
            dark_mode: AtomicBool::new(true),
        }
    }

    pub fn with_desktop_callbacks(
        mut self,
        on_action: DesktopLyricsActionCallback,
        on_settled: BoundsSettledCallback,
    ) -> Self {
        self.on_desktop_action = Some(on_action);
        self.on_bounds_settled = Some(on_settled);
        self
    }

    pub fn restore_desktop_bounds(&self, state: WindowState) {
        *self.pending_bounds.lock() = Some(state);
        if let Some(desktop) = self.desktop.lock().as_ref() {
            desktop.restore_bounds(state);
        }
    }

    fn ensure_desktop(&self) -> Result<()> {
        let mut slot = self.desktop.lock();
        if slot.is_none() {
            let overlay = DesktopLyricsOverlay::start(
                Arc::clone(&self.on_media),
                self.on_desktop_action.clone(),
                self.on_bounds_settled.clone(),
            )?;
            if let Some(bounds) = *self.pending_bounds.lock() {
                overlay.restore_bounds(bounds);
            }
            *slot = Some(overlay);
        }
        Ok(())
    }

    fn ensure_taskbar(&self) -> Result<()> {
        let mut slot = self.taskbar.lock();
        if slot.is_none() {
            let overlay = TaskbarLyricsOverlay::start(Arc::clone(&self.on_media))?;
            *slot = Some(overlay);
        }
        Ok(())
    }
}

impl LyricsOverlayBridge for LyricsOverlayImpl {
    fn sync_settings(&self, settings: &Settings) -> Result<()> {
        let mut normalized = settings.clone();
        normalized.normalize_lyrics();

        self.desktop_enabled
            .store(normalized.desktop_lyrics, Ordering::Release);
        self.taskbar_enabled
            .store(normalized.taskbar_lyrics, Ordering::Release);

        if normalized.desktop_lyrics {
            self.ensure_desktop()?;
            if let Some(d) = self.desktop.lock().as_ref() {
                d.set_locked(normalized.desktop_lyrics_locked);
                d.set_font_size(normalized.desktop_lyrics_font_size);
                d.set_font_family(normalized.lyrics_font.clone());
                d.set_color(normalized.desktop_lyrics_color.clone());
                d.set_double_line(normalized.desktop_lyrics_double_line);
                d.set_enabled(true);
            }
        } else if let Some(d) = self.desktop.lock().as_ref() {
            d.set_enabled(false);
        }

        if normalized.taskbar_lyrics {
            self.ensure_taskbar()?;
            if let Some(t) = self.taskbar.lock().as_ref() {
                t.set_show_cover(!normalized.taskbar_lyrics_hide_cover);
                t.set_material_white(normalized.taskbar_lyrics_material == "white");
                t.set_font_family(normalized.lyrics_font.clone());
                t.set_enabled(true);
            }
        } else if let Some(t) = self.taskbar.lock().as_ref() {
            t.set_enabled(false);
        }

        Ok(())
    }

    fn update_lyrics(&self, snapshot: &LyricFrameSnapshot) -> Result<()> {
        if self.desktop_enabled.load(Ordering::Acquire) {
            if let Some(d) = self.desktop.lock().as_ref() {
                d.update_lyrics(snapshot);
            }
        }
        if self.taskbar_enabled.load(Ordering::Acquire) {
            if let Some(t) = self.taskbar.lock().as_ref() {
                t.update_lyrics(snapshot);
            }
        }
        Ok(())
    }

    fn set_desktop_locked(&self, locked: bool) -> Result<()> {
        if let Some(d) = self.desktop.lock().as_ref() {
            d.set_locked(locked);
        }
        Ok(())
    }

    fn set_cover_image(&self, bytes: Option<&[u8]>) -> Result<()> {
        if let Some(t) = self.taskbar.lock().as_ref() {
            t.set_cover_image(bytes);
        }
        Ok(())
    }

    fn set_dark_mode(&self, dark: bool) -> Result<()> {
        self.dark_mode.store(dark, Ordering::Release);
        Ok(())
    }

    fn shutdown(&self) {
        self.desktop_enabled.store(false, Ordering::Release);
        self.taskbar_enabled.store(false, Ordering::Release);
        if let Some(d) = self.desktop.lock().take() {
            d.shutdown();
        }
        if let Some(t) = self.taskbar.lock().take() {
            t.shutdown();
        }
    }
}

/// Convenience helper for converting a `TrayCommand` into a `MediaCommand` when applicable.
pub fn tray_to_media_command(cmd: TrayCommand) -> Option<MediaCommand> {
    match cmd {
        TrayCommand::TogglePlay => Some(MediaCommand::TogglePlay),
        TrayCommand::Next => Some(MediaCommand::Next),
        TrayCommand::Previous => Some(MediaCommand::Previous),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use lilt_core::{LyricsMode, MediaCommand, WinShellBridge, WindowState};

    use crate::d2d_renderer::{
        DESKTOP_LYRICS_REST_ALPHA, DESKTOP_LYRICS_SUNG_ALPHA, desktop_lyric_word_argb,
        parse_desktop_lyrics_color,
    };
    use crate::desktop_lyrics::SettleDebouncer;
    use crate::taskbar_layout::{
        TaskbarInterval, TaskbarPlacement, taskbar_lyric_draw_x, taskbar_lyrics_cover_placement,
        taskbar_lyrics_free_space, taskbar_lyrics_placement_space,
    };
    use crate::thumbnail_bar::{
        THBN_CLICKED, THUMBNAIL_ICON_SIZE, ThumbnailIconKind, decode_thumbnail_command,
        render_thumbnail_icon_rgba,
    };
    use crate::tray::build_tray_menu_model;
    use crate::window_state::{
        clamp_rect_to_work_area, pixels_to_dips, resolve_target_pixel_bounds,
    };

    #[test]
    fn thumbnail_command_dispatch_accepts_nonzero_lparam() {
        for lp in [0isize, 0x1234isize, -1isize] {
            assert_eq!(
                decode_thumbnail_command(((THBN_CLICKED as usize) << 16) | 0, lp),
                Some(MediaCommand::Previous)
            );
            assert_eq!(
                decode_thumbnail_command(((THBN_CLICKED as usize) << 16) | 1, lp),
                Some(MediaCommand::TogglePlay)
            );
            assert_eq!(
                decode_thumbnail_command(((THBN_CLICKED as usize) << 16) | 2, lp),
                Some(MediaCommand::Next)
            );
        }
        assert_eq!(decode_thumbnail_command(1, 0x1234), None);
        assert_eq!(decode_thumbnail_command(0x1_0001, 0x1234), None);
        assert_eq!(
            decode_thumbnail_command(((THBN_CLICKED as usize) << 16) | 9, 0),
            None
        );
    }

    fn avg_opaque_luma(rgba: &[u8]) -> f64 {
        let mut sum = 0.0f64;
        let mut weight = 0.0f64;
        for px in rgba.chunks_exact(4) {
            if px[3] == 0 {
                continue;
            }
            let r = px[0] as f64 / 255.0;
            let g = px[1] as f64 / 255.0;
            let b = px[2] as f64 / 255.0;
            let a = px[3] as f64 / 255.0;
            let luma = 0.299 * r + 0.587 * g + 0.114 * b;
            sum += luma * a;
            weight += a;
        }
        assert!(weight > 0.0, "rendered icon has no visible pixels");
        sum / weight
    }

    #[test]
    fn thumbnail_icons_contrast_and_dimensions() {
        for kind in [
            ThumbnailIconKind::Prev,
            ThumbnailIconKind::Play,
            ThumbnailIconKind::Pause,
            ThumbnailIconKind::Next,
        ] {
            let dark = render_thumbnail_icon_rgba(kind, true);
            let light = render_thumbnail_icon_rgba(kind, false);
            assert_eq!(dark.len(), (THUMBNAIL_ICON_SIZE * THUMBNAIL_ICON_SIZE * 4) as usize);
            assert_eq!(light.len(), dark.len());
            assert_ne!(dark, light);
            assert!(
                avg_opaque_luma(&dark) > avg_opaque_luma(&light),
                "dark taskbar icon must be brighter than light taskbar icon for {kind:?}"
            );
        }
    }

    #[test]
    fn taskbar_lyrics_free_space_cases() {
        let iv = |s, e| TaskbarInterval { start: s, end: e };
        assert_eq!(
            taskbar_lyrics_free_space(1000, 280, 100, 8, &[iv(400, 600), iv(900, 1000)]),
            (8, 280)
        );
        assert_eq!(
            taskbar_lyrics_free_space(1000, 280, 100, 8, &[iv(180, 500)]),
            (8, 164)
        );
        assert_eq!(
            taskbar_lyrics_free_space(1000, 280, 100, 8, &[iv(0, 150), iv(500, 800)]),
            (158, 280)
        );
        assert_eq!(
            taskbar_lyrics_free_space(
                1000,
                280,
                100,
                8,
                &[iv(400, 800), iv(0, 450), iv(900, 1000)]
            ),
            (0, 0)
        );
        assert_eq!(
            taskbar_lyrics_free_space(1000, 280, 100, 8, &[iv(0, 600), iv(800, 1000)]),
            (608, 184)
        );
        assert_eq!(
            taskbar_lyrics_free_space(1000, 280, 100, 8, &[iv(0, 1000)]),
            (0, 0)
        );
        assert_eq!(taskbar_lyrics_free_space(1000, 280, 100, 8, &[]), (0, 0));
        assert_eq!(
            taskbar_lyrics_free_space(1000, 280, 100, 8, &[iv(20, 10)]),
            (0, 0)
        );
    }

    #[test]
    fn taskbar_lyrics_placement_space_cases() {
        let iv = |s, e| TaskbarInterval { start: s, end: e };
        assert_eq!(
            taskbar_lyrics_placement_space(1000, 280, 100, 8, &[iv(400, 600), iv(900, 1000)], false),
            (8, 280)
        );
        assert_eq!(
            taskbar_lyrics_placement_space(
                1000,
                280,
                100,
                8,
                &[iv(0, 150), iv(460, 600), iv(900, 1000)],
                false
            ),
            (158, 280)
        );
        assert_eq!(
            taskbar_lyrics_placement_space(
                1000,
                280,
                100,
                8,
                &[iv(0, 150), iv(220, 620), iv(900, 1000)],
                false
            ),
            (0, 0)
        );
        assert_eq!(
            taskbar_lyrics_placement_space(1000, 280, 100, 8, &[iv(0, 300), iv(880, 1000)], true),
            (592, 280)
        );
        assert_eq!(
            taskbar_lyrics_placement_space(1000, 280, 100, 8, &[iv(0, 500), iv(880, 1000)], true),
            (592, 280)
        );
        assert_eq!(
            taskbar_lyrics_placement_space(1000, 280, 100, 8, &[iv(0, 700), iv(880, 1000)], true),
            (708, 164)
        );
        assert_eq!(
            taskbar_lyrics_placement_space(1000, 280, 100, 8, &[iv(0, 400)], true),
            (712, 280)
        );
        assert_eq!(
            taskbar_lyrics_placement_space(1000, 280, 100, 8, &[iv(0, 120), iv(480, 1000)], true),
            (0, 0)
        );
    }

    #[test]
    fn taskbar_lyric_draw_x_and_cover_geometry() {
        assert_eq!(taskbar_lyric_draw_x(10.0, 100.0, 80.0, 0.0, false), 10.0);
        assert_eq!(taskbar_lyric_draw_x(10.0, 100.0, 80.0, 0.0, true), 30.0);
        assert_eq!(taskbar_lyric_draw_x(10.0, 100.0, 300.0, 0.0, false), 10.0);
        assert_eq!(taskbar_lyric_draw_x(10.0, 100.0, 300.0, 100.0, false), -35.0);
        assert_eq!(taskbar_lyric_draw_x(10.0, 100.0, 300.0, 500.0, true), -190.0);

        for (dpi, height, x, y, size, right_x) in [
            (96, 42, 106, 24, 34, 660),
            (144, 63, 109, 26, 51, 640),
            (192, 84, 112, 28, 68, 620),
            (96, 28, 106, 22, 24, 670),
            (120, 53, 108, 25, 43, 649),
        ] {
            let base = TaskbarPlacement {
                parent: 1,
                taskbar: 2,
                x: 100,
                y: 20,
                width: 600,
                height,
                dpi,
                dark: true,
                right_aligned: false,
            };
            let p = taskbar_lyrics_cover_placement(base);
            assert_eq!((p.x, p.y, p.width, p.height), (x, y, size, size));

            let mut rbase = base;
            rbase.right_aligned = true;
            let rp = taskbar_lyrics_cover_placement(rbase);
            assert_eq!((rp.x, rp.y, rp.width, rp.height), (right_x, y, size, size));
        }

        assert_eq!(
            taskbar_lyrics_cover_placement(TaskbarPlacement::default()),
            TaskbarPlacement::default()
        );
    }

    #[test]
    fn desktop_lyrics_color_parsing_and_word_progress() {
        for invalid in ["", "#bad", "#gg1122", "#1122334455", "#1122334"] {
            assert_eq!(parse_desktop_lyrics_color(invalid), 0xFFFF_FFFF);
        }
        assert_eq!(parse_desktop_lyrics_color("#9Ab8D6"), 0xFF9A_B8D6);
        assert_eq!(parse_desktop_lyrics_color("  9ab8d680  "), 0x809A_B8D6);
        assert_eq!(parse_desktop_lyrics_color("#b1f1cb00"), 0x00B1_F1CB);

        let mint = 0xFFB1_F1CB;
        let at0 = desktop_lyric_word_argb(mint, 0.0);
        let at1 = desktop_lyric_word_argb(mint, 1.0);
        let at_mid = desktop_lyric_word_argb(mint, 0.5);
        assert_eq!(at0 & 0x00FF_FFFF, 0x00FF_FFFF);
        assert_eq!(at1 & 0x00FF_FFFF, 0x00B1_F1CB);
        assert_eq!((at0 >> 24) & 0xFF, (DESKTOP_LYRICS_SUNG_ALPHA * 255.0).round() as u32);
        assert_eq!((at1 >> 24) & 0xFF, (DESKTOP_LYRICS_SUNG_ALPHA * 255.0).round() as u32);
        assert!(((at_mid >> 16) & 0xFF) < 255 && ((at_mid >> 16) & 0xFF) > 0xB1);

        let white0 = desktop_lyric_word_argb(0xFFFF_FFFF, 0.0);
        let white1 = desktop_lyric_word_argb(0xFFFF_FFFF, 1.0);
        assert_eq!(
            (white0 >> 24) & 0xFF,
            (DESKTOP_LYRICS_REST_ALPHA * 255.0).round() as u32
        );
        assert_eq!(
            (white1 >> 24) & 0xFF,
            (DESKTOP_LYRICS_SUNG_ALPHA * 255.0).round() as u32
        );
    }

    #[test]
    fn bounds_clamping_pixel_priority_and_settle_debounce() {
        assert_eq!(
            clamp_rect_to_work_area(2000, 1600, 1600, 900, -1280, 40, 1280, 680),
            (-1280, 40, 1280, 680)
        );

        let ws = WindowState {
            x: 100,
            y: 100,
            width: 800,
            height: 600,
            pixel_x: 4000,
            pixel_y: 100,
            pixel_width: 1575,
            pixel_height: 1050,
            ..Default::default()
        };
        assert_eq!(resolve_target_pixel_bounds(&ws, 96), Some((4000, 100, 1575, 1050)));
        assert_eq!(pixels_to_dips(4000, 100, 1575, 1050, 144), (2667, 67, 1050, 700));

        let t0 = Instant::now();
        let mut deb = SettleDebouncer::new(Duration::from_millis(500));
        assert!(!deb.poll_settled(t0));
        deb.mark_changed(t0);
        assert!(!deb.poll_settled(t0 + Duration::from_millis(300)));
        deb.mark_changed(t0 + Duration::from_millis(300));
        assert!(!deb.poll_settled(t0 + Duration::from_millis(700)));
        assert!(deb.poll_settled(t0 + Duration::from_millis(800)));
        assert!(!deb.poll_settled(t0 + Duration::from_millis(1000)));
    }

    #[test]
    fn tray_menu_model_tracks_lyrics_mode_and_lock() {
        let m1 = build_tray_menu_model("Lilt", false, true, LyricsMode::Desktop, true);
        assert_eq!(m1.lyrics_label, "桌面歌词");
        assert!(m1.lyrics_checked);
        assert!(m1.show_unlock_desktop);
        assert!(m1.unlock_enabled);

        let m2 = build_tray_menu_model("Lilt", true, true, LyricsMode::Taskbar, true);
        assert_eq!(m2.lyrics_label, "任务栏歌词");
        assert!(!m2.show_unlock_desktop);
        assert!(!m2.unlock_enabled);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn win32_taskbar_context_menu_stays_in_host() {
        use std::mem::size_of;
        use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
        use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, SendMessageW, WM_APP, WM_CONTEXTMENU,
            WM_RBUTTONUP, WS_CHILD, WS_POPUP,
        };
        use windows::core::PCWSTR;

        use crate::process::to_wide;
        use crate::taskbar_lyrics::{guard_taskbar_context_menu, remove_taskbar_context_menu_guard};

        struct State {
            parent: HWND,
            host: HWND,
            content: HWND,
            menus: usize,
            releases: usize,
        }

        const PROBE: u32 = WM_APP + 1;

        unsafe extern "system" fn observer_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
            _id: usize,
            dw_ref: usize,
        ) -> LRESULT {
            let st = unsafe { &mut *(dw_ref as *mut State) };
            if hwnd == st.parent && msg == WM_CONTEXTMENU {
                st.menus += 1;
                return LRESULT(0);
            }
            if hwnd == st.host && msg == PROBE {
                return LRESULT(42);
            }
            if hwnd == st.content && msg == WM_RBUTTONUP {
                st.releases += 1;
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            if hwnd == st.content && msg == WM_CONTEXTMENU {
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }

        let static_cls = to_wide("STATIC");
        let create = |parent: Option<HWND>| -> HWND {
            let style = if parent.is_some() { WS_CHILD } else { WS_POPUP };
            unsafe {
                CreateWindowExW(
                    Default::default(),
                    PCWSTR(static_cls.as_ptr()),
                    None,
                    style,
                    0,
                    0,
                    40,
                    40,
                    parent,
                    None,
                    None,
                    None,
                )
            }
            .expect("create hidden window")
        };

        let parent = create(None);
        let host = create(Some(parent));
        let content = create(Some(host));

        let mut st = Box::new(State {
            parent,
            host,
            content,
            menus: 0,
            releases: 0,
        });
        let st_ptr = &mut *st as *mut State as usize;

        for h in [parent, host, content] {
            let ok = unsafe { SetWindowSubclass(h, Some(observer_proc), 2, st_ptr) };
            assert!(ok.as_bool(), "install observer");
        }

        unsafe {
            SendMessageW(content, WM_RBUTTONUP, Some(WPARAM(0)), Some(LPARAM(0)));
        }
        assert_eq!((st.menus, st.releases), (1, 1));

        for _ in 0..2 {
            guard_taskbar_context_menu(host.0 as isize).unwrap();
        }
        unsafe {
            SendMessageW(content, WM_RBUTTONUP, Some(WPARAM(0)), Some(LPARAM(0)));
            SendMessageW(
                content,
                WM_CONTEXTMENU,
                Some(WPARAM(content.0 as usize)),
                Some(LPARAM(-1)),
            );
        }
        assert_eq!((st.menus, st.releases), (1, 2));
        let probe_res = unsafe { SendMessageW(host, PROBE, Some(WPARAM(0)), Some(LPARAM(0))) };
        assert_eq!(probe_res.0, 42);

        remove_taskbar_context_menu_guard(host.0 as isize);
        unsafe {
            SendMessageW(content, WM_RBUTTONUP, Some(WPARAM(0)), Some(LPARAM(0)));
        }
        assert_eq!((st.menus, st.releases), (2, 3));

        guard_taskbar_context_menu(host.0 as isize).unwrap();
        unsafe {
            SendMessageW(content, WM_RBUTTONUP, Some(WPARAM(0)), Some(LPARAM(0)));
        }
        assert_eq!((st.menus, st.releases), (2, 4));

        for h in [content, host, parent] {
            unsafe {
                let _ = RemoveWindowSubclass(h, Some(observer_proc), 2);
                let _ = DestroyWindow(h);
            }
        }
        let _ = size_of::<State>();
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn win32_process_stats_single_instance_and_dpi_restore() {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
        use windows::core::PCWSTR;

        use crate::process::to_wide;

        let shell = crate::WinShellImpl::default();
        assert!(
            shell
                .acquire_single_instance("lilt-win-shell-unit-test")
                .unwrap()
        );
        let mem = shell.process_memory_stats().unwrap();
        assert!(mem.working_set_bytes > 0);
        assert!(mem.private_bytes > 0);
        let cpu = shell.process_cpu_stats().unwrap();
        assert!(cpu.cpu_percent >= 0.0);
        let _dark = shell.system_uses_dark_theme();
        assert!(crate::theme::os_build_number().is_some());

        // Real hidden top-level HWND roundtrip through attach + restore + capture
        let cls = to_wide("STATIC");
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                PCWSTR(cls.as_ptr()),
                None,
                WS_POPUP,
                100,
                100,
                500,
                400,
                None,
                None,
                None,
                None,
            )
        }
        .expect("create hidden test window");

        shell.attach_main_window(hwnd.0 as isize).unwrap();
        let target = WindowState {
            pixel_x: 120,
            pixel_y: 120,
            pixel_width: 640,
            pixel_height: 480,
            ..Default::default()
        };
        shell.restore_window_bounds(hwnd.0 as isize, &target).unwrap();
        let captured = shell.capture_window_bounds(hwnd.0 as isize, None).unwrap();
        assert_eq!(captured.pixel_x, 120);
        assert_eq!(captured.pixel_y, 120);
        assert_eq!(captured.pixel_width, 640);
        assert_eq!(captured.pixel_height, 480);

        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        shell.shutdown();
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn win32_d2d_dwrite_shaping_and_cache_smoke() {
        use crate::d2d_renderer::D2DRenderContext;

        let mut d2d = D2DRenderContext::new().expect("D2DRenderContext::new");
        let l1 = d2d
            .get_or_shape_layout("风吹过遥远的山海", "", 32.0, 700, 96, 600.0, 200.0, true, true)
            .expect("shape primary");
        assert!(l1.width > 0.0 && l1.height > 0.0);
        let l2 = d2d
            .get_or_shape_layout("风吹过遥远的山海", "", 32.0, 700, 96, 600.0, 200.0, true, true)
            .expect("cached hit");
        assert_eq!(l1.width, l2.width);
        let cx = d2d.caret_x(&l1.layout, 3);
        assert!(cx > 0.0);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn win32_taskbar_child_recovers_after_parent_destroy() {
        use std::sync::Arc;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, GA_PARENT, GetAncestor, IsWindow, WS_POPUP,
        };
        use windows::core::PCWSTR;

        use crate::process::to_wide;
        use crate::taskbar_layout::TaskbarPlacement;
        use crate::taskbar_lyrics::TaskbarLyricsOverlay;

        let cls = to_wide("STATIC");
        let create_parent = || -> HWND {
            unsafe {
                CreateWindowExW(
                    Default::default(),
                    PCWSTR(cls.as_ptr()),
                    None,
                    WS_POPUP,
                    0,
                    0,
                    800,
                    48,
                    None,
                    None,
                    None,
                    None,
                )
            }
            .expect("create dummy taskbar parent")
        };

        let parent1 = create_parent();
        let overlay = TaskbarLyricsOverlay::start(Arc::new(|_| {})).expect("start overlay");
        overlay.test_set_enabled_only(true);
        overlay.update_lyrics(&lilt_core::LyricFrameSnapshot {
            track_id: 42,
            track_title: "Song".into(),
            lyrics_loaded: true,
            primary_text: "Hello World".into(),
            ..Default::default()
        });
        overlay.test_deliver_placement(TaskbarPlacement {
            parent: parent1.0 as isize,
            taskbar: parent1.0 as isize,
            x: 8,
            y: 3,
            width: 280,
            height: 42,
            dpi: 96,
            dark: true,
            right_aligned: false,
        });

        let (lyr1, cov1) = overlay.test_query_handles();
        assert_ne!(lyr1, 0);
        assert_ne!(cov1, 0);
        assert!(unsafe { IsWindow(Some(HWND(lyr1 as *mut _))) }.as_bool());
        assert!(unsafe { IsWindow(Some(HWND(cov1 as *mut _))) }.as_bool());
        assert_eq!(
            unsafe { GetAncestor(HWND(lyr1 as *mut _), GA_PARENT) },
            parent1
        );
        assert_eq!(
            unsafe { GetAncestor(HWND(cov1 as *mut _), GA_PARENT) },
            parent1
        );

        // Simulate Explorer restart destroying Shell_TrayWnd (and thus its WS_CHILD HWNDs).
        unsafe {
            let _ = DestroyWindow(parent1);
        }
        std::thread::sleep(Duration::from_millis(50));
        assert!(!overlay.is_stopped(), "taskbar lyrics thread must stay alive after parent destroy");

        let (lyr_after_destroy, cov_after_destroy) = overlay.test_query_handles();
        assert_eq!(lyr_after_destroy, 0);
        assert_eq!(cov_after_destroy, 0);

        // New Explorer Shell_TrayWnd arrives -> overlay recreates & re-attaches both child HWNDs.
        let parent2 = create_parent();
        overlay.test_deliver_placement(TaskbarPlacement {
            parent: parent2.0 as isize,
            taskbar: parent2.0 as isize,
            x: 12,
            y: 3,
            width: 280,
            height: 42,
            dpi: 96,
            dark: true,
            right_aligned: false,
        });

        let (lyr2, cov2) = overlay.test_query_handles();
        assert_ne!(lyr2, 0);
        assert_ne!(cov2, 0);
        assert!(unsafe { IsWindow(Some(HWND(lyr2 as *mut _))) }.as_bool());
        assert!(unsafe { IsWindow(Some(HWND(cov2 as *mut _))) }.as_bool());
        assert_eq!(
            unsafe { GetAncestor(HWND(lyr2 as *mut _), GA_PARENT) },
            parent2
        );
        assert_eq!(
            unsafe { GetAncestor(HWND(cov2 as *mut _), GA_PARENT) },
            parent2
        );

        overlay.shutdown();
        unsafe {
            let _ = DestroyWindow(parent2);
        }
    }
}
