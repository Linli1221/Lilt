//! GPUI desktop UI views, Radix Colors theme, virtualized lists, and cover pipeline.

pub mod app_view;
pub mod artwork;
pub mod components;
pub mod icons;
pub mod music_font;
pub mod pages;
pub mod state;
pub mod theme;

#[cfg(test)]
mod tests;

pub use app_view::{LiltRootView, build_app_model, open_main_window, register_key_bindings};
pub use artwork::{
    ART_LIMIT_BYTES, ArtFetcher, ArtPipeline, CoverDiskCache, DecodedArt,
    decode_bytes_to_render_image, decode_cover_to_render_image, dominant_color_from_rgba,
    first_webp_frame, sized_cover_url, still_cover,
};
pub use music_font::{
    MusicLang, MusicSpan, music_language, music_spans, original_lyrics_language,
    styled_music_text,
};
pub use state::{
    AccountEntity, AppModel, AppServices, ArtistTab, HomeEntity, LibraryEntity, PageScrollCache,
    PlayerEntity, PurchasedTab, Route, RouteKey, SearchEntity, SearchTab, SettingsEntity,
};
pub use theme::{
    Palette, RADIX_ALPHA, RADIX_AMBER_DARK, RADIX_AMBER_LIGHT, RADIX_BLUE_9_HEX,
    RADIX_CYAN_9_HEX, RADIX_GRAY_DARK, RADIX_GRAY_LIGHT, RADIX_GREEN_DARK, RADIX_GREEN_LIGHT,
    RADIX_INK_HEX, RADIX_ORANGE_9_HEX, RADIX_PAPER_HEX, RADIX_PINK_9_HEX, RADIX_PURPLE_9_HEX,
    RADIX_RED_DARK, RADIX_RED_LIGHT, RADIX_SAGE_DARK, RADIX_SAGE_LIGHT, SidebarPalette, radix_amber,
    radix_black, radix_blue_9, radix_cyan_9, radix_gray, radix_green, radix_ink, radix_orange_9,
    radix_paper, radix_pink_9, radix_purple_9, radix_red, radix_sage, radix_white,
    read_windows_apps_use_dark_theme, resolve_dark_theme,
};
