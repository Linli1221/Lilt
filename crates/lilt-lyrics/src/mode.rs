use lilt_core::{LyricsMode, Settings};

/// Applies a lyric owner mode (`Desktop` or `Taskbar`), keeping desktop and taskbar mutually
/// exclusive while preserving the chosen location across enable/disable toggles (`lyrics_mode.go`).
pub fn apply_lyrics_mode(
    settings: &mut Settings,
    mode: LyricsMode,
    enabled: bool,
    supports_desktop: bool,
    supports_taskbar: bool,
) {
    let supported = match mode {
        LyricsMode::Desktop => supports_desktop,
        LyricsMode::Taskbar => supports_taskbar,
    };
    if !supported {
        return;
    }
    settings.lyrics_mode = mode.as_str().to_string();
    settings.desktop_lyrics = enabled && mode == LyricsMode::Desktop;
    settings.taskbar_lyrics = enabled && mode == LyricsMode::Taskbar;
}

/// Switches the active lyric location while preserving whether lyrics are currently enabled.
pub fn set_lyrics_mode(
    settings: &mut Settings,
    mode_str: &str,
    supports_desktop: bool,
    supports_taskbar: bool,
) {
    let Some(mode) = LyricsMode::from_str_opt(mode_str) else {
        return;
    };
    let enabled = settings.lyrics_enabled();
    apply_lyrics_mode(settings, mode, enabled, supports_desktop, supports_taskbar);
}

/// Enables or disables lyrics in the currently selected mode.
pub fn set_lyrics_enabled(
    settings: &mut Settings,
    enabled: bool,
    supports_desktop: bool,
    supports_taskbar: bool,
) {
    if !supports_desktop {
        return;
    }
    let mode = settings.effective_lyrics_mode();
    apply_lyrics_mode(settings, mode, enabled, supports_desktop, supports_taskbar);
}

pub fn set_desktop_lyrics_enabled(
    settings: &mut Settings,
    enabled: bool,
    supports_desktop: bool,
    supports_taskbar: bool,
) {
    if !supports_desktop {
        return;
    }
    if enabled {
        apply_lyrics_mode(
            settings,
            LyricsMode::Desktop,
            true,
            supports_desktop,
            supports_taskbar,
        );
    } else if settings.desktop_lyrics {
        set_lyrics_enabled(settings, false, supports_desktop, supports_taskbar);
    }
}

pub fn set_taskbar_lyrics_enabled(
    settings: &mut Settings,
    enabled: bool,
    supports_desktop: bool,
    supports_taskbar: bool,
) {
    if !supports_taskbar {
        return;
    }
    if enabled {
        apply_lyrics_mode(
            settings,
            LyricsMode::Taskbar,
            true,
            supports_desktop,
            supports_taskbar,
        );
    } else if settings.taskbar_lyrics {
        set_lyrics_enabled(settings, false, supports_desktop, supports_taskbar);
    }
}

/// Clamps desktop lyrics font size to `[18.0, 64.0]` with `32.0` default (`desktopLyrics.fontSize`).
pub fn effective_desktop_lyrics_font_size(settings: &Settings) -> f32 {
    let size = settings.desktop_lyrics_font_size;
    if size == 0.0 || !size.is_finite() {
        32.0
    } else {
        size.clamp(18.0, 64.0)
    }
}

/// Clamps in-app lyrics font size to `[18.0, 60.0]` with `30.0` default (`lyricsFontSize`).
pub fn effective_lyrics_font_size(settings: &Settings) -> f64 {
    let size = settings.lyrics_font_size;
    if size <= 0.0 || !size.is_finite() {
        30.0
    } else {
        size.clamp(18.0, 60.0)
    }
}

/// Reports whether the taskbar cover thumbnail is enabled (`!taskbar_lyrics_hide_cover`).
pub fn show_taskbar_lyrics_cover(settings: &Settings) -> bool {
    !settings.taskbar_lyrics_hide_cover
}

/// Computes `0.0..=1.0` opacity ramp for a line relative to the currently active line (`lyricLineOpacity`).
pub fn stage_line_opacity(line_index: usize, current_index: Option<usize>) -> f32 {
    let Some(cur) = current_index else {
        return 0.34;
    };
    let d = line_index as isize - cur as isize;
    match d {
        0 => 1.0,
        -1 => 0.22,
        -2 => 0.16,
        d if d < -2 => 0.12,
        1 => 0.40,
        2 => 0.30,
        3 => 0.23,
        _ => 0.18,
    }
}
