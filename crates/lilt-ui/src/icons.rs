//! Inline SVG icons ported from `internal/app/icons.go` and `ui_player.go`.

use gpui::{Hsla, Pixels, Styled, svg};

macro_rules! stroke_svg {
    ($paths:expr) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round">"#,
            $paths,
            r#"</svg>"#
        )
        .as_bytes()
    };
}

macro_rules! fill_svg {
    ($paths:expr) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor">"#,
            $paths,
            r#"</svg>"#
        )
        .as_bytes()
    };
}

pub const ICON_PLAY: &[u8] = fill_svg!(
    r#"<path d="M7 4.6v14.8c0 .8.9 1.3 1.6.9l12-7.4c.6-.4.6-1.3 0-1.7l-12-7.4C7.9 3.3 7 3.8 7 4.6z"/>"#
);
pub const ICON_PAUSE: &[u8] = fill_svg!(
    r#"<rect x="5.5" y="4" width="4.5" height="16" rx="1.4"/><rect x="14" y="4" width="4.5" height="16" rx="1.4"/>"#
);
pub const ICON_NEXT: &[u8] = fill_svg!(
    r#"<path d="M3 5.6v12.8c0 .8.9 1.3 1.6.8l9.4-6.4c.6-.4.6-1.2 0-1.6L4.6 4.8C3.9 4.3 3 4.8 3 5.6z"/><path d="M12 5.6v12.8c0 .8.9 1.3 1.6.8l9.4-6.4c.6-.4.6-1.2 0-1.6l-9.4-6.4c-.7-.5-1.6 0-1.6.8z" transform="translate(-1.5 0)"/>"#
);
pub const ICON_PREV: &[u8] = fill_svg!(
    r#"<g transform="matrix(-1 0 0 1 24 0)"><path d="M3 5.6v12.8c0 .8.9 1.3 1.6.8l9.4-6.4c.6-.4.6-1.2 0-1.6L4.6 4.8C3.9 4.3 3 4.8 3 5.6z"/><path d="M12 5.6v12.8c0 .8.9 1.3 1.6.8l9.4-6.4c.6-.4.6-1.2 0-1.6l-9.4-6.4c-.7-.5-1.6 0-1.6.8z" transform="translate(-1.5 0)"/></g>"#
);

pub const ICON_SHUFFLE: &[u8] = stroke_svg!(
    r#"<path d="M2 18h1.4c1.3 0 2.5-.6 3.3-1.7l6.1-8.6c.8-1.1 2-1.7 3.3-1.7H22"/><path d="m18 2 4 4-4 4"/><path d="M2 6h1.9c1.5 0 2.9.9 3.6 2.2"/><path d="M22 18h-5.9c-1.3 0-2.6-.7-3.3-1.8l-.5-.8"/><path d="m18 14 4 4-4 4"/>"#
);
pub const ICON_REPEAT: &[u8] = stroke_svg!(
    r#"<path d="m17 2 4 4-4 4"/><path d="M3 11v-1a4 4 0 0 1 4-4h14"/><path d="m7 22-4-4 4-4"/><path d="M21 13v1a4 4 0 0 1-4 4H3"/>"#
);
pub const ICON_REPEAT1: &[u8] = stroke_svg!(
    r#"<path d="m17 2 4 4-4 4"/><path d="M3 11v-1a4 4 0 0 1 4-4h14"/><path d="m7 22-4-4 4-4"/><path d="M21 13v1a4 4 0 0 1-4 4H3"/><path d="M11 10h1v4"/>"#
);
pub const ICON_VOLUME: &[u8] = stroke_svg!(
    r#"<path d="M11 4.7a.7.7 0 0 0-1.2-.5L6.4 7.6A1.4 1.4 0 0 1 5.4 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.4a1.4 1.4 0 0 1 1 .4l3.4 3.4a.7.7 0 0 0 1.2-.5z"/><path d="M16 9a5 5 0 0 1 0 6"/><path d="M19.4 18.4a9 9 0 0 0 0-12.8"/>"#
);
pub const ICON_VOLUME_LOW: &[u8] = stroke_svg!(
    r#"<path d="M11 4.7a.7.7 0 0 0-1.2-.5L6.4 7.6A1.4 1.4 0 0 1 5.4 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.4a1.4 1.4 0 0 1 1 .4l3.4 3.4a.7.7 0 0 0 1.2-.5z"/><path d="M16 9a5 5 0 0 1 0 6"/>"#
);
pub const ICON_MUTE: &[u8] = stroke_svg!(
    r#"<path d="M11 4.7a.7.7 0 0 0-1.2-.5L6.4 7.6A1.4 1.4 0 0 1 5.4 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.4a1.4 1.4 0 0 1 1 .4l3.4 3.4a.7.7 0 0 0 1.2-.5z"/><line x1="22" x2="16" y1="9" y2="15"/><line x1="16" x2="22" y1="9" y2="15"/>"#
);
pub const ICON_SEARCH: &[u8] = stroke_svg!(r#"<circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/>"#);
pub const ICON_LOCATE: &[u8] = stroke_svg!(
    r#"<path d="M8 5.07a8 8 0 0 1 8 0m2.93 2.93a8 8 0 0 1 0 8M16 18.93a8 8 0 0 1-8 0M5.07 16a8 8 0 0 1 0-8"/>"#
);
pub const ICON_HOME: &[u8] =
    stroke_svg!(r#"<path d="M12 3 4 9v11a1 1 0 0 0 1 1h4v-6h6v6h4a1 1 0 0 0 1-1V9z"/>"#);
pub const ICON_CHARTS: &[u8] = stroke_svg!(
    r#"<path d="M4 20V10"/><path d="M10 20V4"/><path d="M16 20v-7"/><path d="M22 20H2"/>"#
);
pub const ICON_QUEUE: &[u8] = stroke_svg!(
    r#"<path d="M16 5H3"/><path d="M11 12H3"/><path d="M11 19H3"/><path d="M21 16V5"/><circle cx="18" cy="16" r="3"/>"#
);
pub const ICON_LYRICS: &[u8] = stroke_svg!(
    r#"<path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"/><path d="M8 9h8"/><path d="M8 13h5"/>"#
);
pub const ICON_DOWN: &[u8] = stroke_svg!(r#"<path d="m6 9 6 6 6-6"/>"#);
pub const ICON_ARROW_DOWN: &[u8] = stroke_svg!(r#"<path d="M12 5v14"/><path d="m18 13-6 6-6-6"/>"#);
pub const ICON_BACK: &[u8] = stroke_svg!(r#"<path d="m15 18-6-6 6-6"/>"#);
pub const ICON_FORWARD: &[u8] = stroke_svg!(r#"<path d="m9 18 6-6-6-6"/>"#);
pub const ICON_NOTE: &[u8] = stroke_svg!(
    r#"<path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/>"#
);
pub const ICON_PURCHASED: &[u8] = stroke_svg!(
    r#"<rect x="4" y="7" width="16" height="14" rx="2"/><path d="M8 7V6a4 4 0 0 1 8 0v1"/><path d="m9 14 2 2 4-4"/>"#
);
pub const ICON_HEART: &[u8] = stroke_svg!(
    r#"<path d="M19 14c1.5-1.5 3-3.2 3-5.5A5.5 5.5 0 0 0 16.5 3c-1.8 0-3 .5-4.5 2-1.5-1.5-2.7-2-4.5-2A5.5 5.5 0 0 0 2 8.5c0 2.3 1.5 4 3 5.5l7 7z"/>"#
);
pub const ICON_HEART_FILL: &[u8] = fill_svg!(
    r#"<path d="M19 14c1.5-1.5 3-3.2 3-5.5A5.5 5.5 0 0 0 16.5 3c-1.8 0-3 .5-4.5 2-1.5-1.5-2.7-2-4.5-2A5.5 5.5 0 0 0 2 8.5c0 2.3 1.5 4 3 5.5l7 7z"/>"#
);
pub const ICON_USER: &[u8] =
    stroke_svg!(r#"<circle cx="12" cy="8" r="4"/><path d="M4 21a8 8 0 0 1 16 0"/>"#);
pub const ICON_HEADSET: &[u8] = stroke_svg!(
    r#"<path d="M3 14h3a2 2 0 0 1 2 2v3a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-7a9 9 0 0 1 18 0v7a2 2 0 0 1-2 2h-1a2 2 0 0 1-2-2v-3a2 2 0 0 1 2-2h3"/>"#
);
pub const ICON_RADIO: &[u8] = stroke_svg!(
    r#"<circle cx="12" cy="12" r="2"/><path d="M16.24 7.76a6 6 0 0 1 0 8.49"/><path d="M7.76 16.24a6 6 0 0 1 0-8.49"/><path d="M19.07 4.93a10 10 0 0 1 0 14.14"/><path d="M4.93 19.07a10 10 0 0 1 0-14.14"/>"#
);
pub const ICON_TRASH: &[u8] = stroke_svg!(
    r#"<path d="M3 6h18"/><path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6"/><path d="M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/>"#
);
pub const ICON_PLUS: &[u8] = stroke_svg!(r#"<path d="M12 5v14"/><path d="M5 12h14"/>"#);
pub const ICON_CHECK: &[u8] = stroke_svg!(r#"<path d="m5 12 4 4L19 6"/>"#);
pub const ICON_X: &[u8] = stroke_svg!(r#"<path d="M18 6 6 18"/><path d="m6 6 12 12"/>"#);
pub const ICON_MORE: &[u8] =
    fill_svg!(r#"<circle cx="5" cy="12" r="1.9"/><circle cx="12" cy="12" r="1.9"/><circle cx="19" cy="12" r="1.9"/>"#);
pub const ICON_RELOAD: &[u8] =
    stroke_svg!(r#"<path d="M20 7v5h-5"/><path d="M20 12a8 8 0 1 0-2.3 5.7"/>"#);
pub const ICON_UP_DOWN: &[u8] =
    stroke_svg!(r#"<path d="m7 15 5 5 5-5"/><path d="m7 9 5-5 5 5"/>"#);
pub const ICON_SETTINGS: &[u8] = stroke_svg!(
    r#"<path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z"/><circle cx="12" cy="12" r="3"/>"#
);
pub const ICON_SIGN_OUT: &[u8] = stroke_svg!(
    r#"<path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4"/><path d="m16 17 5-5-5-5"/><path d="M21 12H9"/>"#
);
pub const ICON_GRID: &[u8] = stroke_svg!(
    r#"<rect x="3" y="3" width="7" height="7" rx="1.5"/><rect x="14" y="3" width="7" height="7" rx="1.5"/><rect x="3" y="14" width="7" height="7" rx="1.5"/><rect x="14" y="14" width="7" height="7" rx="1.5"/>"#
);
pub const ICON_INFO: &[u8] = stroke_svg!(
    r#"<circle cx="12" cy="12" r="9"/><path d="M12 16v-4"/><path d="M12 8h.01"/>"#
);
pub const ICON_DESKTOP_LYRICS: &[u8] = stroke_svg!(
    r#"<path d="M7 10h10M9 14h6"/><path d="M8 4H6a3 3 0 0 0-3 3v2M16 4h2a3 3 0 0 1 3 3v2M21 15v2a3 3 0 0 1-3 3h-2M8 20H6a3 3 0 0 1-3-3v-2"/>"#
);
pub const ICON_DESKTOP_LYRICS_LOCKED: &[u8] =
    stroke_svg!(r#"<path d="M7 10h10M9 14h6"/><rect x="3" y="4" width="18" height="16" rx="3"/>"#);
pub const ICON_TASKBAR_LYRICS: &[u8] =
    stroke_svg!(r#"<rect x="3" y="4" width="18" height="16" rx="3"/><path d="M3 14h18M7 17h10"/>"#);

pub const ICON_WIN_MINIMIZE: &[u8] = stroke_svg!(r#"<line x1="6" y1="12" x2="18" y2="12"/>"#);
pub const ICON_WIN_MAXIMIZE: &[u8] =
    stroke_svg!(r#"<rect x="6" y="6" width="12" height="12" rx="1"/>"#);
pub const ICON_WIN_RESTORE: &[u8] = stroke_svg!(
    r#"<rect x="6" y="8" width="10" height="10" rx="1"/><path d="M9 8V6.5A1.5 1.5 0 0 1 10.5 5H17a1 1 0 0 1 1 1v6.5A1.5 1.5 0 0 1 16.5 14H16"/>"#
);

#[inline]
pub fn icon(data: &'static [u8], size: Pixels, color: Hsla) -> gpui::Svg {
    svg().data(data).size(size).text_color(color)
}
