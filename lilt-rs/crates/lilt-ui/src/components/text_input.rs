//! Single-line GPUI `EntityInputHandler`-backed text input for search and dialogs.

use std::ops::Range;
use std::sync::Arc;

use gpui::{
    App, Bounds, ClipboardItem, Context, ElementInputHandler, EntityInputHandler, FocusHandle,
    Focusable, Hsla, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    ParentElement, Pixels, Point, Render, SharedString, Styled, UTF16Selection, Window, div,
    prelude::FluentBuilder, px,
};

use crate::theme::Palette;

pub struct TextInput {
    pub focus_handle: FocusHandle,
    pub value: String,
    pub placeholder: SharedString,
    pub selected_range: Range<usize>,
    pub selection_reversed: bool,
    pub marked_range: Option<Range<usize>>,
    on_change: Option<Arc<dyn Fn(&str, &mut Window, &mut App) + Send + Sync>>,
    on_submit: Option<Arc<dyn Fn(&str, &mut Window, &mut App) + Send + Sync>>,
    on_escape: Option<Arc<dyn Fn(&mut Window, &mut App) + Send + Sync>>,
    pub palette: Palette,
}

impl TextInput {
    pub fn new(placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            value: String::new(),
            placeholder: placeholder.into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            on_change: None,
            on_submit: None,
            on_escape: None,
            palette: Palette::for_dark(false),
        }
    }

    pub fn set_palette(&mut self, palette: Palette) {
        self.palette = palette;
    }

    pub fn on_change(
        &mut self,
        cb: impl Fn(&str, &mut Window, &mut App) + Send + Sync + 'static,
    ) {
        self.on_change = Some(Arc::new(cb));
    }

    pub fn on_submit(
        &mut self,
        cb: impl Fn(&str, &mut Window, &mut App) + Send + Sync + 'static,
    ) {
        self.on_submit = Some(Arc::new(cb));
    }

    pub fn on_escape(&mut self, cb: impl Fn(&mut Window, &mut App) + Send + Sync + 'static) {
        self.on_escape = Some(Arc::new(cb));
    }

    pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        let s = text.into();
        let len = s.len();
        self.value = s;
        self.selected_range = len..len;
        self.marked_range = None;
        cx.notify();
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.selected_range = 0..self.value.len();
        self.selection_reversed = false;
        cx.notify();
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let clamped = offset.min(self.value.len());
        self.selected_range = clamped..clamped;
        self.selection_reversed = false;
        cx.notify();
    }

    fn prev_boundary(&self, offset: usize) -> usize {
        if offset == 0 {
            return 0;
        }
        let mut idx = offset.min(self.value.len()) - 1;
        while idx > 0 && !self.value.is_char_boundary(idx) {
            idx -= 1;
        }
        idx
    }

    fn next_boundary(&self, offset: usize) -> usize {
        let len = self.value.len();
        if offset >= len {
            return len;
        }
        let mut idx = offset + 1;
        while idx < len && !self.value.is_char_boundary(idx) {
            idx += 1;
        }
        idx
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf16_count = 0;
        for (byte_idx, ch) in self.value.char_indices() {
            if utf16_count >= offset {
                return byte_idx;
            }
            utf16_count += ch.len_utf16();
        }
        self.value.len()
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        self.value[..offset.min(self.value.len())]
            .chars()
            .map(|c| c.len_utf16())
            .sum()
    }

    fn range_from_utf16(&self, range_utf16: Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let ctrl = event.keystroke.modifiers.control || event.keystroke.modifiers.platform;
        match key {
            "enter" => {
                if let Some(cb) = self.on_submit.clone() {
                    let val = self.value.clone();
                    cb(&val, window, cx);
                }
                cx.stop_propagation();
            }
            "escape" => {
                if let Some(cb) = self.on_escape.clone() {
                    cb(window, cx);
                }
                cx.stop_propagation();
            }
            "backspace" => {
                if self.selected_range.is_empty() {
                    let prev = self.prev_boundary(self.cursor_offset());
                    if prev < self.selected_range.start {
                        self.selected_range = prev..self.selected_range.end;
                        self.replace_text_in_range(None, "", window, cx);
                    }
                } else {
                    self.replace_text_in_range(None, "", window, cx);
                }
                cx.stop_propagation();
            }
            "delete" => {
                if self.selected_range.is_empty() {
                    let next = self.next_boundary(self.cursor_offset());
                    if next > self.selected_range.end {
                        self.selected_range = self.selected_range.start..next;
                        self.replace_text_in_range(None, "", window, cx);
                    }
                } else {
                    self.replace_text_in_range(None, "", window, cx);
                }
                cx.stop_propagation();
            }
            "left" => {
                let prev = self.prev_boundary(self.cursor_offset());
                self.move_to(prev, cx);
                cx.stop_propagation();
            }
            "right" => {
                let next = self.next_boundary(self.cursor_offset());
                self.move_to(next, cx);
                cx.stop_propagation();
            }
            "home" => {
                self.move_to(0, cx);
                cx.stop_propagation();
            }
            "end" => {
                self.move_to(self.value.len(), cx);
                cx.stop_propagation();
            }
            "a" if ctrl => {
                self.select_all(cx);
                cx.stop_propagation();
            }
            "c" if ctrl => {
                if !self.selected_range.is_empty() {
                    let text = self.value[self.selected_range.clone()].to_string();
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                cx.stop_propagation();
            }
            "x" if ctrl => {
                if !self.selected_range.is_empty() {
                    let text = self.value[self.selected_range.clone()].to_string();
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    self.replace_text_in_range(None, "", window, cx);
                }
                cx.stop_propagation();
            }
            "v" if ctrl => {
                if let Some(item) = cx.read_from_clipboard() {
                    if let Some(text) = item.text() {
                        self.replace_text_in_range(None, &text, window, cx);
                    }
                }
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn on_mouse_down(
        &mut self,
        _: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_handle.focus(window, cx);
        cx.notify();
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl gpui::EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(range_utf16);
        *adjusted_range = Some(self.range_to_utf16(&range));
        Some(self.value[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());
        let start = range.start.min(self.value.len());
        let end = range.end.min(self.value.len());
        let clean: String = new_text.chars().filter(|&c| c != '\r' && c != '\n').collect();
        self.value = format!("{}{}{}", &self.value[..start], clean, &self.value[end..]);
        let next_pos = start + clean.len();
        self.selected_range = next_pos..next_pos;
        self.marked_range = None;
        if let Some(cb) = self.on_change.clone() {
            cb(&self.value, window, cx);
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());
        let start = range.start.min(self.value.len());
        let end = range.end.min(self.value.len());
        self.value = format!("{}{}{}", &self.value[..start], new_text, &self.value[end..]);
        if !new_text.is_empty() {
            self.marked_range = Some(start..start + new_text.len());
        } else {
            self.marked_range = None;
        }
        self.selected_range = new_selected_range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r.start + self.offset_to_utf16(start)..r.end + self.offset_to_utf16(start)))
            .unwrap_or_else(|| start + new_text.len()..start + new_text.len());
        if let Some(cb) = self.on_change.clone() {
            cb(&self.value, window, cx);
        }
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(bounds)
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.offset_to_utf16(self.value.len()))
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let focused = self.focus_handle.is_focused(window);
        let empty = self.value.is_empty();
        let display_text: SharedString = if empty {
            self.placeholder.clone()
        } else {
            self.value.clone().into()
        };
        let text_color: Hsla = if empty { p.faint } else { p.text };

        let entity = cx.entity();
        div()
            .id("text-input-box")
            .key_context("TextInput")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .flex()
            .items_center()
            .w_full()
            .h_full()
            .text_size(px(13.0))
            .text_color(text_color)
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .w_full()
                    .child(
                        gpui::canvas(
                            move |_bounds, _window, _cx| {},
                            move |bounds, _, window, cx| {
                                window.handle_input(
                                    &entity.read(cx).focus_handle,
                                    ElementInputHandler::new(bounds, entity.clone()),
                                    cx,
                                );
                            },
                        )
                        .w_0()
                        .h_full(),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .w_full()
                            .truncate()
                            .child(display_text)
                            .when(focused && !empty, |el| {
                                el.child(div().w(px(1.5)).h(px(15.0)).bg(p.accent).ml(px(1.0)))
                            })
                            .when(focused && empty, |el| {
                                el.child(div().w(px(1.5)).h(px(15.0)).bg(p.accent))
                            }),
                    ),
            )
    }
}
