//! Unified LRC/YRC/QRC lyric parsing, word timing, and shared frame snapshot layout.

pub mod cache;
pub mod color;
pub mod mode;
pub mod parser;
pub mod snapshot;
pub mod taskbar;

pub use cache::{
    make_layout_cache_key, stable_hash64, sung_line_count, taskbar_lyric_draw_x,
    taskbar_lyric_offset, taskbar_single_line, BoundedLayoutCache, LyricLanguageCache,
    LyricTranslationPolicyCache, TextAlignment, TextLayoutKey, WordPartitionKey,
    LYRIC_LAYOUT_CACHE_LIMIT,
};
pub use color::{
    contrast_ratio, desktop_lyric_word_color, desktop_lyrics_palette, format_desktop_lyrics_color,
    parse_desktop_lyrics_color, radix_gray, ArgbColor, DESKTOP_LYRICS_PRESETS,
    DESKTOP_LYRICS_REST_ALPHA, DESKTOP_LYRICS_SUNG_ALPHA, RADIX_PAPER_ARGB,
};
pub use lilt_core::{
    DesktopLyricsPalette, LayoutCacheKey, LyricFrameSnapshot, LyricLine, LyricPayload, LyricWord,
    LyricsMode, TaskbarCoverGeometry,
};
pub use mode::{
    apply_lyrics_mode, effective_desktop_lyrics_font_size, effective_lyrics_font_size,
    set_desktop_lyrics_enabled, set_lyrics_enabled, set_lyrics_mode, set_taskbar_lyrics_enabled,
    show_taskbar_lyrics_cover, stage_line_opacity,
};
pub use parser::{
    build_from_payload, build_lyrics, has_qrc, is_cjk, is_credit, is_han, is_hangul,
    is_instrumental, is_kana, line_index_at, parse_lrc, parse_qrc, parse_yrc,
    payload_is_instrumental, spread_words,
};
pub use snapshot::{
    build_frame_snapshot, comparable_text, desktop_lyric_at, desktop_lyric_wake_ms,
    desktop_lyrics_translation, has_kana as text_has_kana, line_progress, lyric_at,
    original_lyrics_language, taskbar_lyric_at, taskbar_lyrics_translation, word_progress,
    LyricBlend, LyricLineSelection, LyricTransitionState, SnapshotConfig, DESKTOP_LYRICS_FADE_MS,
    DESKTOP_LYRICS_ROW_FADE_MS,
};
pub use taskbar::{
    taskbar_cover_geometry, taskbar_lyrics_cover_placement, taskbar_lyrics_free_space,
    taskbar_lyrics_free_space_right, taskbar_lyrics_placement_space, TaskbarInterval,
    TaskbarLyricsPlacement, TASKBAR_LYRICS_COVER_GAP, TASKBAR_LYRICS_COVER_INSET,
    TASKBAR_LYRICS_EDGE_GAP,
};
