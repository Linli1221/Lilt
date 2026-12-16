//! Shared UI cards & primitives: playlistCard, chartCard, albumCard, artistCard,
//! pillButton, segmentedControl, pageHeading, centeredMessage.

use std::sync::Arc;

use gpui::{
    AnyElement, App, ElementId, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use lilt_core::{AlbumProfile, ArtistProfile, Playlist};

use crate::components::cover::{cover_box, cover_fill, format_plays};
use crate::icons::{ICON_HEADSET, ICON_PLAY, icon};
use crate::state::{AppModel, Route};
use crate::theme::{Palette, radix_ink, radix_paper, radix_sage};

pub fn page_heading(title: &str, subtitle: &str, palette: Palette) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .mb(px(18.0))
        .when(!subtitle.is_empty(), |el| {
            el.child(
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.muted)
                    .child(subtitle.to_string()),
            )
        })
        .child(
            div()
                .text_size(px(30.0))
                .font_weight(FontWeight::BOLD)
                .text_color(palette.text)
                .child(title.to_string()),
        )
}

pub fn section_title(title: &str, palette: Palette) -> impl IntoElement {
    div()
        .text_size(px(19.0))
        .font_weight(FontWeight::BOLD)
        .text_color(palette.text)
        .mt(px(28.0))
        .mb(px(12.0))
        .child(title.to_string())
}

pub fn pill_button(
    id: impl Into<ElementId>,
    svg_bytes: Option<&'static [u8]>,
    label: &str,
    bg: gpui::Hsla,
    fg: gpui::Hsla,
    on_click: impl Fn(&mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id.into())
        .h(px(36.0))
        .px(px(18.0))
        .gap(px(8.0))
        .rounded_full()
        .bg(bg)
        .text_color(fg)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.opacity(0.92))
        .active(|s| s.opacity(0.84))
        .on_click(move |_, _, cx| on_click(cx))
        .when_some(svg_bytes, |el, bytes| el.child(icon(bytes, px(14.0), fg)))
        .child(
            div()
                .text_size(px(14.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(label.to_string()),
        )
}

pub fn segmented_control(
    id_prefix: &'static str,
    labels: &[&'static str],
    selected: usize,
    palette: Palette,
    on_select: impl Fn(usize, &mut App) + Clone + 'static,
) -> impl IntoElement {
    let track = radix_sage(palette.dark, 3);
    let pill = if palette.dark {
        radix_sage(true, 5)
    } else {
        radix_sage(false, 1)
    };

    div()
        .h(px(30.0))
        .p(px(2.0))
        .rounded(px(7.0))
        .bg(track)
        .flex()
        .items_center()
        .gap(px(2.0))
        .children(labels.iter().enumerate().map(|(i, label)| {
            let active = i == selected;
            let cb = on_select.clone();
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "{id_prefix}-seg-{i}"
                ))))
                .h_full()
                .px(px(14.0))
                .rounded(px(5.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .when(active, |el| el.bg(pill).shadow_sm())
                .text_size(px(13.0))
                .font_weight(if active {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if active { palette.text } else { palette.muted })
                .hover(move |s| {
                    if active {
                        s
                    } else {
                        s.text_color(palette.text)
                    }
                })
                .on_click(move |_, _, cx| cb(i, cx))
                .child(*label)
        }))
}

pub fn playlist_card(
    model: &Entity<AppModel>,
    pl: &Playlist,
    art: &Arc<crate::artwork::ArtPipeline>,
    palette: Palette,
) -> AnyElement {
    let pl_id = pl.id;
    let pl_name = pl.name.clone();
    let update_freq = pl.update_freq.clone();
    let play_count = pl.play_count;
    let cover_url = pl.cover().to_string();

    let model_open = model.clone();
    let model_play = model.clone();

    div()
        .id(ElementId::Name(SharedString::from(format!(
            "pl-card-{pl_id}"
        ))))
        .w(px(172.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .cursor_pointer()
        .on_click(move |_, _, cx| {
            model_open.update(cx, |m, cx| {
                m.open_route(Route::Playlist { id: pl_id, tab: 0 }, cx)
            });
        })
        .child(
            div()
                .w(px(172.0))
                .h(px(172.0))
                .relative()
                .rounded(px(10.0))
                .shadow_sm()
                .child(cover_fill(art, &cover_url, 400, px(10.0), false, palette))
                .when(play_count > 0.0, |el| {
                    el.child(
                        div()
                            .absolute()
                            .top(px(8.0))
                            .right(px(8.0))
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded_full()
                            .bg(radix_ink().opacity(0.38))
                            .flex()
                            .items_center()
                            .gap(px(3.0))
                            .child(icon(ICON_HEADSET, px(10.0), radix_paper()))
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(radix_paper())
                                    .child(format_plays(play_count)),
                            ),
                    )
                })
                .child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "pl-card-play-{pl_id}"
                        ))))
                        .absolute()
                        .bottom(px(10.0))
                        .right(px(10.0))
                        .w(px(36.0))
                        .h(px(36.0))
                        .rounded_full()
                        .bg(palette.accent)
                        .shadow_md()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(palette.accent_hover))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            model_play.update(cx, |m, cx| m.play_playlist_by_id(pl_id, cx));
                        })
                        .child(icon(ICON_PLAY, px(14.0), radix_paper())),
                ),
        )
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text)
                .line_clamp(2)
                .child(pl_name),
        )
        .when(!update_freq.is_empty(), |el| {
            el.child(
                div()
                    .text_size(px(12.0))
                    .text_color(palette.muted)
                    .truncate()
                    .child(update_freq),
            )
        })
        .into_any_element()
}

pub fn chart_card(
    model: &Entity<AppModel>,
    pl: &Playlist,
    art: &Arc<crate::artwork::ArtPipeline>,
    palette: Palette,
) -> AnyElement {
    let pl_id = pl.id;
    let model_open = model.clone();
    div()
        .id(ElementId::Name(SharedString::from(format!(
            "chart-card-{pl_id}"
        ))))
        .p(px(12.0))
        .gap(px(14.0))
        .rounded(px(14.0))
        .bg(palette.hover)
        .hover(|s| s.bg(palette.press))
        .flex()
        .items_center()
        .cursor_pointer()
        .w(px(320.0))
        .on_click(move |_, _, cx| {
            model_open.update(cx, |m, cx| {
                m.open_route(Route::Playlist { id: pl_id, tab: 0 }, cx)
            });
        })
        .child(cover_box(
            art,
            pl.cover(),
            200,
            px(84.0),
            px(9.0),
            false,
            palette,
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(14.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(palette.text)
                                .truncate()
                                .child(pl.name.clone()),
                        )
                        .when(!pl.update_freq.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(palette.faint)
                                    .truncate()
                                    .child(pl.update_freq.clone()),
                            )
                        }),
                )
                .children(pl.preview.iter().enumerate().take(3).map(|(i, line)| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .text_size(px(12.0))
                        .child(
                            div()
                                .w(px(10.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(palette.muted)
                                .child(format!("{}", i + 1)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(palette.text)
                                .child(format!("{}  {}", line.first, line.second)),
                        )
                })),
        )
        .into_any_element()
}

pub fn album_card(
    model: &Entity<AppModel>,
    al: &AlbumProfile,
    art: &Arc<crate::artwork::ArtPipeline>,
    show_artist: bool,
    palette: Palette,
) -> AnyElement {
    let al_id = al.album.id;
    let model_open = model.clone();
    let mut meta = Vec::new();
    if show_artist {
        let an = al.artist_names();
        if !an.is_empty() {
            meta.push(an);
        }
    }
    if al.publish_time > 0 {
        if let Some(dt) = chrono::DateTime::from_timestamp_millis(al.publish_time) {
            meta.push(dt.format("%Y").to_string());
        }
    }

    div()
        .id(ElementId::Name(SharedString::from(format!(
            "al-card-{al_id}"
        ))))
        .w(px(164.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .cursor_pointer()
        .on_click(move |_, _, cx| {
            model_open.update(cx, |m, cx| m.open_route(Route::Album { id: al_id }, cx));
        })
        .child(
            div()
                .w(px(164.0))
                .h(px(164.0))
                .rounded(px(10.0))
                .shadow_sm()
                .child(cover_fill(
                    art,
                    &al.album.pic_url,
                    400,
                    px(10.0),
                    false,
                    palette,
                )),
        )
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text)
                .line_clamp(2)
                .child(al.album.name.clone()),
        )
        .when(!meta.is_empty(), |el| {
            el.child(
                div()
                    .text_size(px(12.0))
                    .text_color(palette.muted)
                    .truncate()
                    .child(meta.join(" · ")),
            )
        })
        .into_any_element()
}

pub fn artist_card(
    model: &Entity<AppModel>,
    ar: &ArtistProfile,
    art: &Arc<crate::artwork::ArtPipeline>,
    palette: Palette,
) -> AnyElement {
    let ar_id = ar.artist.id;
    let photo = if ar.avatar.is_empty() {
        &ar.pic_url
    } else {
        &ar.avatar
    };
    let model_open = model.clone();

    div()
        .id(ElementId::Name(SharedString::from(format!(
            "ar-card-{ar_id}"
        ))))
        .w(px(140.0))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(10.0))
        .cursor_pointer()
        .on_click(move |_, _, cx| {
            model_open.update(cx, |m, cx| {
                m.open_route(
                    Route::Artist {
                        id: ar_id,
                        tab: Default::default(),
                    },
                    cx,
                )
            });
        })
        .child(
            div()
                .w(px(136.0))
                .h(px(136.0))
                .rounded_full()
                .shadow_sm()
                .child(cover_fill(art, photo, 400, px(999.0), false, palette)),
        )
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text)
                .truncate()
                .child(ar.artist.name.clone()),
        )
        .into_any_element()
}

pub fn centered_message(
    msg: &str,
    retry_label: Option<&'static str>,
    palette: Palette,
    on_retry: Option<Arc<dyn Fn(&mut App) + Send + Sync>>,
) -> AnyElement {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(12.0))
        .child(
            div()
                .text_size(px(13.0))
                .text_color(palette.muted)
                .child(msg.to_string()),
        )
        .when_some(retry_label.zip(on_retry), |el, (label, cb)| {
            el.child(pill_button(
                "retry-btn",
                None,
                label,
                palette.hover,
                palette.text,
                move |cx| cb(cx),
            ))
        })
        .into_any_element()
}
