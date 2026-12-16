//! Cover artwork view backed by `ArtPipeline`, plus formatting helpers.

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, ImageSource, IntoElement, ObjectFit, ParentElement, Pixels, Styled, StyledImage,
    div, img, prelude::FluentBuilder, px,
};

use crate::artwork::ArtPipeline;
use crate::icons::{ICON_NOTE, icon};
use crate::theme::Palette;

pub fn cover_box(
    art: &Arc<ArtPipeline>,
    url: &str,
    target_px: u32,
    size: Pixels,
    radius: Pixels,
    pinned: bool,
    palette: Palette,
) -> AnyElement {
    let decoded = art.get_or_request(url, target_px, false, pinned);
    div()
        .w(size)
        .h(size)
        .flex_none()
        .rounded(radius)
        .overflow_hidden()
        .bg(palette.hover)
        .flex()
        .items_center()
        .justify_center()
        .map(|el| {
            if let Some(art_img) = decoded {
                el.child(
                    img(ImageSource::Render(art_img.image))
                        .w(size)
                        .h(size)
                        .object_fit(ObjectFit::Cover),
                )
            } else {
                el.child(icon(ICON_NOTE, size * 0.34, palette.faint))
            }
        })
        .into_any_element()
}

pub fn cover_fill(
    art: &Arc<ArtPipeline>,
    url: &str,
    target_px: u32,
    radius: Pixels,
    pinned: bool,
    palette: Palette,
) -> AnyElement {
    let decoded = art.get_or_request(url, target_px, false, pinned);
    div()
        .size_full()
        .rounded(radius)
        .overflow_hidden()
        .bg(palette.hover)
        .flex()
        .items_center()
        .justify_center()
        .map(|el| {
            if let Some(art_img) = decoded {
                el.child(
                    img(ImageSource::Render(art_img.image))
                        .size_full()
                        .object_fit(ObjectFit::Cover),
                )
            } else {
                el.child(icon(ICON_NOTE, px(28.0), palette.faint))
            }
        })
        .into_any_element()
}

pub fn format_duration(d: Duration) -> String {
    let secs = d.as_secs();
    format!("{}:{:02}", secs / 60, secs % 60)
}

pub fn format_duration_ms(ms: u64) -> String {
    format_duration(Duration::from_millis(ms))
}

pub fn format_plays(n: f64) -> String {
    if n >= 1e8 {
        format!("{:.1}亿", n / 1e8)
    } else if n >= 1e4 {
        format!("{:.0}万", n / 1e4)
    } else {
        format!("{:.0}", n)
    }
}

pub fn format_count(n: i32) -> String {
    if n >= 10_000 && n < 1_000_000 {
        format!("{:.1}万", n as f64 / 10_000.0)
    } else {
        format_plays(n.max(0) as f64)
    }
}

pub fn greeting_for_hour(hour: u32) -> &'static str {
    if hour < 5 {
        "夜深了"
    } else if hour < 11 {
        "早上好"
    } else if hour < 13 {
        "中午好"
    } else if hour < 18 {
        "下午好"
    } else {
        "晚上好"
    }
}

pub fn weekday_zh(weekday: chrono::Weekday) -> &'static str {
    match weekday {
        chrono::Weekday::Sun => "星期日",
        chrono::Weekday::Mon => "星期一",
        chrono::Weekday::Tue => "星期二",
        chrono::Weekday::Wed => "星期三",
        chrono::Weekday::Thu => "星期四",
        chrono::Weekday::Fri => "星期五",
        chrono::Weekday::Sat => "星期六",
    }
}
