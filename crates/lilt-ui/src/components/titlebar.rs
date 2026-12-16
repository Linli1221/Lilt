//! Custom borderless Windows titlebar using GPUI `WindowControlArea` for drag, min, max/snap, and close.

use gpui::{
    AnyElement, App, Entity, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, Window, WindowControlArea, div, prelude::FluentBuilder, px,
};

use crate::components::text_input::TextInput;
use crate::icons::{
    ICON_BACK, ICON_SEARCH, ICON_WIN_MAXIMIZE, ICON_WIN_MINIMIZE, ICON_WIN_RESTORE, ICON_X, icon,
};
use crate::state::{AppModel, Route};
use crate::theme::Palette;

pub const TITLEBAR_HEIGHT: f32 = 46.0;

pub fn render_titlebar(
    model: &Entity<AppModel>,
    search_input: &Entity<TextInput>,
    palette: Palette,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let m = model.read(cx);
    let can_back = m.can_go_back() || m.player.read(cx).now_playing_open;
    let on_search_page = matches!(m.route, Route::Search { .. });
    let has_search_draft = !search_input.read(cx).value.is_empty();
    let is_maximized = window.is_maximized();
    let model_for_back = model.clone();
    let model_for_clear = model.clone();
    let search_for_clear = search_input.clone();

    div()
        .id("custom-titlebar")
        .h(px(TITLEBAR_HEIGHT))
        .w_full()
        .flex()
        .items_center()
        .px(px(16.0))
        .gap(px(10.0))
        .bg(palette.bg)
        // Left: back button when history exists or NowPlaying is open
        .when(can_back, |el| {
            el.child(
                div()
                    .id("titlebar-back")
                    .w(px(30.0))
                    .h(px(30.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(palette.hover))
                    .active(|s| s.bg(palette.press))
                    .on_click(move |_, _, cx| {
                        model_for_back.update(cx, |m, cx| {
                            m.go_back(cx);
                        });
                    })
                    .child(icon(ICON_BACK, px(17.0), palette.muted)),
            )
        })
        // Search field when on Search page
        .when(on_search_page, |el| {
            let input_el = search_input.clone();
            el.child(
                div()
                    .id("search-field")
                    .w(px(400.0))
                    .max_w(px(440.0))
                    .h(px(30.0))
                    .px(px(11.0))
                    .gap(px(6.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .bg(palette.hover)
                    .border_1()
                    .border_color(palette.hairline)
                    .child(icon(ICON_SEARCH, px(13.0), palette.muted))
                    .child(div().flex_1().min_w_0().h_full().child(input_el))
                    .when(has_search_draft, |el| {
                        el.child(
                            div()
                                .id("search-clear")
                                .w(px(20.0))
                                .h(px(20.0))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|s| s.bg(palette.press))
                                .on_click(move |_, window, cx| {
                                    search_for_clear.update(cx, |ti, cx| {
                                        ti.set_text("", cx);
                                        ti.focus_handle.focus(window, cx);
                                    });
                                    model_for_clear.update(cx, |m, cx| {
                                        m.submit_search(String::new(), cx);
                                    });
                                })
                                .child(icon(ICON_X, px(11.0), palette.muted)),
                        )
                    }),
            )
        })
        // Drag spacer
        .child(
            div()
                .id("titlebar-drag-area")
                .flex_1()
                .h_full()
                .window_control_area(WindowControlArea::Drag)
                .on_mouse_down(MouseButton::Left, |ev, window, _| {
                    if ev.click_count == 2 {
                        window.zoom_window();
                    }
                }),
        )
        // Right: Windows min / max / close caption buttons
        .child(
            div()
                .flex()
                .items_center()
                .h_full()
                .mr(px(-16.0))
                .child(caption_button(
                    "win-min",
                    ICON_WIN_MINIMIZE,
                    WindowControlArea::Min,
                    palette,
                    false,
                    |_, window, _| window.minimize_window(),
                ))
                .child(caption_button(
                    "win-max",
                    if is_maximized {
                        ICON_WIN_RESTORE
                    } else {
                        ICON_WIN_MAXIMIZE
                    },
                    WindowControlArea::Max,
                    palette,
                    false,
                    |_, window, _| window.zoom_window(),
                ))
                .child(caption_button(
                    "win-close",
                    ICON_X,
                    WindowControlArea::Close,
                    palette,
                    true,
                    |_, window, _| {
                        window.remove_window();
                    },
                )),
        )
        .into_any_element()
}

fn caption_button(
    id: &'static str,
    svg_bytes: &'static [u8],
    area: WindowControlArea,
    palette: Palette,
    is_close: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let hover_bg = if is_close {
        palette.danger_bg
    } else {
        palette.hover
    };
    let hover_fg = if is_close {
        palette.danger
    } else {
        palette.text
    };
    div()
        .id(id)
        .w(px(46.0))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .window_control_area(area)
        .cursor_pointer()
        .text_color(palette.muted)
        .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
        .on_click(on_click)
        .child(icon(svg_bytes, px(13.0), palette.text))
}
