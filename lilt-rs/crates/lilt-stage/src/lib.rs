//! Now-Playing stage, offscreen D3D11 shader backdrops, and synchronized lyrics view.

pub mod backdrop;
pub mod color;
pub mod cover;
pub mod d3d11_pipeline;
pub mod lyrics_pane;
pub mod quiet_hover;
pub mod stage_styles;
pub mod stage_view;
pub mod transition;

pub use backdrop::{
    BackdropController, BackdropLayer, BackdropTrail, FrameUpdateOutcome, BACKDROP_FADE_DURATION,
    BACKDROP_FRAME_INTERVAL, MAX_BACKDROP_TRAILS,
};
pub use color::{
    backdrop_colors, bgra_to_render_image, blur_cover_rgba, cover_rect,
    decode_cover_to_render_image, dominant_color, fog_colors, hsv_to_rgb, radix, rgb_to_hsv,
    RgbaColor,
};
pub use cover::{step_dir, CoverInteractionState};
pub use d3d11_pipeline::{
    D3d11BackdropRenderer, D3d11Error, ShaderKind, ShaderParams, BACKDROP_PS_CSO, FLOW_PS_CSO,
    FOG_PS_CSO, FULLSCREEN_VS_CSO,
};
pub use lyrics_pane::{
    build_line_word_highlights, clamp_lyrics_font_size, lyric_line_opacity, lyric_row_padding,
    LyricsPaneState, LYRICS_FONT_SIZE_DEFAULT, LYRICS_FONT_SIZE_MAX, LYRICS_FONT_SIZE_MIN,
};
pub use quiet_hover::{QuietHoverState, ScrollHoverGuard};
pub use stage_styles::{
    classic_word, ease_out_cubic, line_random, partita_rows, split_parts, spring_step,
    stage_next_wake_ms, stage_units, StageStyle, STAGE_STYLES,
};
pub use stage_view::{
    ActionCallback, BackdropView, PaneSlotBuilder, StageAction, StagePane, StageSlotBuilders,
    StageView, TrackMenuSlotBuilder,
};
pub use transition::{NowPlayingTransition, StageRect};
