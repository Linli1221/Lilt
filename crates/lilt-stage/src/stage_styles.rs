use gpui::{div, prelude::*, px, FontWeight, IntoElement, SharedString};
use lilt_core::{LyricFrameSnapshot, LyricLine, LyricWord};
use lilt_lyrics::word_progress;

use crate::color::RgbaColor;
use crate::transition::lerp;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StageStyle {
    #[default]
    Classic,
    Partita,
    Tilt,
}

impl StageStyle {
    pub fn from_settings_str(s: &str) -> Self {
        match s {
            "partita" => Self::Partita,
            "tilt" => Self::Tilt,
            _ => Self::Classic,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Classic => "",
            Self::Partita => "partita",
            Self::Tilt => "tilt",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Classic => "流光",
            Self::Partita => "云阶",
            Self::Tilt => "倾诉",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::Classic => "经典浮字",
            Self::Partita => "错落阶梯",
            Self::Tilt => "倾斜大字",
        }
    }
}

pub const STAGE_STYLES: &[StageStyle] =
    &[StageStyle::Classic, StageStyle::Partita, StageStyle::Tilt];

pub const CLASSIC_LOOKAHEAD_MS: u64 = 80;
pub const TILT_LOOKAHEAD_MS: u64 = 250;

pub fn line_random(seed: f64, offset: f64) -> f32 {
    let x = (seed + offset).sin() * 10_000.0;
    (x - x.floor()) as f32
}

pub fn spring_step(t: f32) -> f32 {
    if t <= 0.0 {
        return 0.0;
    }
    let tf = t as f64;
    let e = (-10.0 * tf).exp() as f32;
    1.0 - e * ((10.0 * tf).cos() as f32 + (10.0 * tf).sin() as f32)
}

pub fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    1.0 - inv * inv * inv
}

#[derive(Debug, Clone, Copy, Default)]
pub struct WordShape {
    pub x: f32,
    pub y: f32,
    pub rotate: f32,
    pub scale: f32,
    pub drift: f32,
    pub margin: f32,
    pub last: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct WordAppearance {
    pub x: f32,
    pub y: f32,
    pub scale: f32,
    pub rotate: f32,
    pub opacity: f32,
    pub glow: f32,
    pub text_alpha: f32,
}

pub fn classic_word(word: &LyricWord, shape: WordShape, pos_ms: u64) -> WordAppearance {
    let start_ms = word.start_ms.saturating_sub(CLASSIC_LOOKAHEAD_MS);
    let end_ms = word.end_ms.max(word.start_ms + 150);
    let since = (pos_ms as f32 - start_ms as f32) / 1000.0;
    let after = (pos_ms as f32 - end_ms as f32) / 1000.0;
    let singing = ((end_ms - word.start_ms) as f32 / 1000.0).max(0.08);
    let x0 = shape.x + (shape.y as f64).sin() as f32 * 100.0;
    let y0 = shape.y + (shape.x as f64).cos() as f32 * 50.0;

    let mut res = WordAppearance {
        x: x0,
        y: y0,
        scale: 0.5,
        rotate: shape.rotate + 20.0,
        opacity: 0.0,
        glow: 0.0,
        text_alpha: 0.5,
    };

    if since > 0.0 {
        let e = spring_step(since);
        res.x = lerp(x0, shape.x, e);
        res.y = lerp(y0, shape.y, e);
        res.scale = lerp(0.5, shape.scale * 1.4, e);
        res.rotate = lerp(shape.rotate + 20.0, shape.rotate, e);
        res.opacity = (since / 0.1).clamp(0.0, 1.0);
        res.text_alpha = lerp(0.5, 1.0, (since / singing).clamp(0.0, 1.0));
        res.glow = (since / (0.3 * singing).max(0.08)).clamp(0.0, 1.0);
    }
    if after > 0.0 {
        let q = ease_out_cubic(after / 0.5);
        res.scale = lerp(shape.scale * 1.4, shape.scale, q);
        res.opacity = lerp(1.0, 0.82, q);
        res.rotate = shape.rotate + shape.drift * (after / 5.0).clamp(0.0, 1.0);
        res.text_alpha = lerp(1.0, 0.5, ease_out_cubic(after / 0.8));
        res.glow = 1.0 - (after / 0.9).clamp(0.0, 1.0);
    }
    res
}

fn is_mark(ch: char) -> bool {
    ch.is_whitespace() || ch.is_ascii_punctuation() || is_unicode_punct(ch)
}

fn is_unicode_punct(ch: char) -> bool {
    matches!(
        ch,
        '，' | '。'
            | '、'
            | '；'
            | '：'
            | '？'
            | '！'
            | '“'
            | '”'
            | '‘'
            | '’'
            | '（'
            | '）'
            | '《'
            | '》'
            | '【'
            | '】'
            | '—'
            | '…'
            | '·'
            | '「'
            | '」'
            | '『'
            | '』'
    )
}

pub fn stage_units(words: &[LyricWord]) -> Vec<[usize; 2]> {
    let mut units: Vec<[usize; 2]> = Vec::new();
    let push_phrase = |units: &mut Vec<[usize; 2]>, from: usize, to: usize| {
        let len = to - from;
        let n = if len <= 6 { 1 } else { (len + 3) / 4 };
        for k in 0..n {
            units.push([from + len * k / n, from + len * (k + 1) / n]);
        }
    };

    let mut from = 0;
    for (i, w) in words.iter().enumerate() {
        if i == from && !units.is_empty() && w.text.trim_matches(is_mark).is_empty() {
            if let Some(last) = units.last_mut() {
                last[1] = i + 1;
            }
            from = i + 1;
            continue;
        }
        let last_ch = w.text.chars().last();
        let is_joiner = matches!(last_ch, Some('\'' | '’' | '-'));
        if i + 1 == words.len() || (last_ch.is_some_and(is_mark) && !is_joiner) {
            push_phrase(&mut units, from, i + 1);
            from = i + 1;
        }
    }
    units
}

pub fn words_char_length(words: &[LyricWord]) -> usize {
    words.iter().map(|w| w.text.trim().chars().count()).sum()
}

#[derive(Debug, Clone, Copy)]
pub struct PartitaRow {
    pub from: usize,
    pub to: usize,
    pub x: f32,
    pub y: f32,
    pub scale: f32,
    pub left: bool,
}

pub fn partita_rows(line: &LyricLine, height: f32) -> Vec<PartitaRow> {
    let units = stage_units(&line.words);
    if units.is_empty() {
        return Vec::new();
    }
    let seed = (line.at_ms as f64) / 1000.0;
    let mut k = 0.0;
    let mut rnd = || {
        k += 1.0;
        line_random(seed, k)
    };
    let max_rows = ((height * 0.65 / 100.0) as usize).max(1);
    let count = units.len().min(max_rows);
    let mut rows = Vec::with_capacity(count);
    let mut left = units.len();
    let mut unit_ix = 0;
    for i in 0..count {
        let mut n = left;
        if i < count - 1 {
            let avg = left as f32 / (count - i) as f32;
            let raw = (avg + (rnd() - 0.5) * avg).round() as usize;
            let cap = (avg * 1.5).ceil() as usize;
            n = raw.max(1).min(cap);
        }
        n = n.min(left - (count - i - 1)).max(1);
        let stagger = 20.0 + rnd() * 80.0;
        let is_left = i % 2 == 0;
        rows.push(PartitaRow {
            from: units[unit_ix][0],
            to: units[unit_ix + n - 1][1],
            x: if is_left { -stagger } else { stagger },
            y: (i as f32 - (count - 1) as f32 * 0.5) * 2.5,
            scale: 0.8 + rnd() * 0.9,
            left: is_left,
        });
        unit_ix += n;
        left -= n;
    }
    rows
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TiltPart {
    pub from: usize,
    pub to: usize,
    pub lean: bool,
    pub tail: bool,
}

pub fn split_parts(words: &[LyricWord], units: &[[usize; 2]], n: usize) -> Vec<TiltPart> {
    let total = words_char_length(words) as f32;
    let mut before = vec![0.0f32; units.len() + 1];
    for (i, u) in units.iter().enumerate() {
        before[i + 1] = before[i] + words_char_length(&words[u[0]..u[1]]) as f32;
    }
    let mut parts = Vec::with_capacity(n);
    let mut from = 0;
    for k in 1..n {
        let mut best_cut = from + 1;
        let mut best_dist = f32::MAX;
        for cut in (from + 1)..=(units.len() - (n - k)) {
            let mut d = (before[cut] - total * (k as f32) / (n as f32)).abs();
            let tail_text = words[units[cut - 1][1] - 1].text.trim();
            if tail_text
                .chars()
                .last()
                .is_some_and(|ch| ch.is_ascii_punctuation() || is_unicode_punct(ch))
            {
                d -= total * 0.15;
            }
            if d < best_dist {
                best_dist = d;
                best_cut = cut;
            }
        }
        parts.push(TiltPart {
            from: units[from][0],
            to: units[best_cut - 1][1],
            lean: false,
            tail: false,
        });
        from = best_cut;
    }
    parts.push(TiltPart {
        from: units[from][0],
        to: units[units.len() - 1][1],
        lean: false,
        tail: false,
    });
    parts
}

/// Computes how long the stage animation timer should sleep before the next
/// meaningful word/line/interlude change (`stageDelay` in `ui_stage.go`).
pub fn stage_next_wake_ms(
    lines: &[LyricLine],
    cur_idx: Option<usize>,
    pos_ms: u64,
    lead_ms: u64,
) -> Option<u64> {
    const DRIFT_FRAME_MS: u64 = 100;
    const FRAME_MS: u64 = 16;

    if lines.is_empty() {
        return None;
    }
    let Some(cur) = cur_idx else {
        let until = lines[0].at_ms.saturating_sub(pos_ms);
        return if until == 0 {
            Some(DRIFT_FRAME_MS)
        } else {
            Some(DRIFT_FRAME_MS.min(until))
        };
    };

    let mut next: Option<u64> = None;
    let mut wake_at = |at_ms: u64| {
        if at_ms > pos_ms {
            let d = at_ms - pos_ms;
            next = Some(next.map_or(d, |prev| prev.min(d)));
        }
    };

    if cur + 1 < lines.len() {
        wake_at(lines[cur + 1].at_ms);
        if lines[cur + 1].at_ms.saturating_sub(lines[cur].end_ms) > 4000 {
            let interlude_at = lines[cur].end_ms + 1001;
            if pos_ms >= interlude_at {
                wake_at(pos_ms + DRIFT_FRAME_MS);
            } else {
                wake_at(interlude_at);
            }
        }
    }

    let first = if cur > 0 && pos_ms < lines[cur].at_ms + 400 {
        wake_at((lines[cur].at_ms + 400).min(pos_ms + FRAME_MS));
        cur - 1
    } else {
        cur
    };

    for line in &lines[first..=cur] {
        for w in &line.words {
            let start = w.start_ms.saturating_sub(lead_ms);
            let end = w.end_ms.max(w.start_ms + 150);
            let settle = (start + 700).max(end + 900);
            if pos_ms < start {
                wake_at(start);
            } else if pos_ms < settle {
                wake_at(settle.min(pos_ms + FRAME_MS));
            } else if pos_ms >= end && pos_ms < end + 5000 {
                wake_at((end + 5000).min(pos_ms + DRIFT_FRAME_MS));
            }
        }
    }
    next
}

pub fn stage_shapes_for_line(line: &LyricLine, font_size: f32) -> Vec<WordShape> {
    let seed = line.at_ms as f64;
    let mut shapes = Vec::with_capacity(line.words.len());
    let gap = font_size * 0.08;
    for (i, w) in line.words.iter().enumerate() {
        let ws = seed + i as f64;
        let char_est = (w.text.chars().count().max(1) as f32) * font_size * 0.85;
        let scale = 1.1 + line_random(ws, 4.0) * 0.2;
        let grow = char_est * (scale * 1.4 - 1.0) * 0.15;
        shapes.push(WordShape {
            x: (line_random(ws, 1.0) - 0.5) * 36.0,
            y: (line_random(ws, 2.0) - 0.5) * 36.0,
            rotate: (line_random(ws, 3.0) - 0.5) * 10.0,
            scale,
            drift: (line_random(ws, 5.0) - 0.5) * 10.0,
            margin: (2.0 * gap).max(grow + gap),
            last: i + 1 == line.words.len(),
        });
    }
    shapes
}

/// Renders the Stage visualizer view from `LyricFrameSnapshot` + full lines.
pub fn render_stage_visualizer(
    snapshot: &LyricFrameSnapshot,
    lines: &[LyricLine],
    style: StageStyle,
    sparks: bool,
    accent: RgbaColor,
    win_w: f32,
    win_h: f32,
) -> impl IntoElement {
    let font_size = (win_w * 0.045).clamp(36.0, 64.0);
    let pos_ms = snapshot.position_ms;

    if lines.is_empty() {
        return div()
            .flex_1()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(if !snapshot.lyrics_loaded {
                div()
                    .text_size(px(24.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(RgbaColor::WHITE.with_alpha(0.35).to_hsla())
                    .child("正在加载歌词…")
            } else {
                div()
                    .text_size(px(28.0))
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .text_color(RgbaColor::WHITE.with_alpha(0.4).to_hsla())
                    .child("纯音乐，请欣赏")
            })
            .into_any_element();
    }

    let cur_idx = snapshot.active_line_index;
    let active_line = cur_idx
        .and_then(|i| lines.get(i))
        .or(snapshot.current_line.as_ref());

    let main_area = match active_line {
        None => render_interlude(pos_ms, 0, lines[0].at_ms).into_any_element(),
        Some(line) => {
            let show_interlude = cur_idx.and_then(|i| lines.get(i + 1)).is_some_and(|next| {
                next.at_ms.saturating_sub(line.end_ms) > 4000 && pos_ms > line.end_ms + 1000
            });
            if show_interlude {
                let next_at = cur_idx
                    .and_then(|i| lines.get(i + 1))
                    .map_or(line.end_ms + 4000, |n| n.at_ms);
                render_interlude(pos_ms, line.end_ms, next_at).into_any_element()
            } else {
                match style {
                    StageStyle::Classic => {
                        render_classic_line(line, pos_ms, font_size, win_w, accent, sparks)
                            .into_any_element()
                    }
                    StageStyle::Partita => {
                        render_partita_line(line, pos_ms, font_size, win_h, accent)
                            .into_any_element()
                    }
                    StageStyle::Tilt => {
                        render_tilt_line(line, pos_ms, win_w, accent).into_any_element()
                    }
                }
            }
        }
    };

    let translation_text = active_line
        .map(|l| l.translation.as_str())
        .filter(|t| !t.is_empty())
        .map(|t| SharedString::from(t.to_string()));
    let next_text = cur_idx
        .and_then(|i| lines.get(i + 1))
        .or(snapshot.next_line.as_ref())
        .map(|l| SharedString::from(l.text.clone()));

    let footer = div()
        .absolute()
        .left_0()
        .right_0()
        .bottom(px(24.0))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(8.0))
        .children(translation_text.map(|tr| {
            div()
                .text_size(px(18.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(RgbaColor::WHITE.with_alpha(0.72).to_hsla())
                .child(tr)
        }))
        .children(next_text.map(|nx| {
            div()
                .text_size(px(14.0))
                .text_color(RgbaColor::WHITE.with_alpha(0.32).to_hsla())
                .child(nx)
        }));

    div()
        .relative()
        .flex_1()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(main_area)
        .child(footer)
        .into_any_element()
}

fn render_classic_line(
    line: &LyricLine,
    pos_ms: u64,
    font_size: f32,
    win_w: f32,
    accent: RgbaColor,
    sparks: bool,
) -> impl IntoElement {
    let shapes = stage_shapes_for_line(line, font_size);
    let pad_x = (win_w * 0.1).max(32.0);
    let mut row = div()
        .w_full()
        .px(px(pad_x))
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_center();

    if line.words.is_empty() {
        return row.child(
            div()
                .text_size(px(font_size))
                .font_weight(FontWeight::EXTRA_BOLD)
                .text_color(RgbaColor::WHITE.to_hsla())
                .child(SharedString::from(line.text.clone())),
        );
    }

    for (i, w) in line.words.iter().enumerate() {
        let shape = shapes[i];
        let look = classic_word(w, shape, pos_ms);
        let color = if sparks && look.glow > 0.25 {
            RgbaColor::WHITE.mix(accent, look.glow * 0.35)
        } else {
            RgbaColor::WHITE
        };
        row = row.child(
            div()
                .mr(px(shape.margin))
                .ml(px(look.x * 0.12))
                .mt(px(look.y * 0.12))
                .opacity(look.opacity)
                .text_size(px(font_size * (0.85 + 0.15 * look.scale)))
                .font_weight(FontWeight::EXTRA_BOLD)
                .text_color(color.with_alpha(look.text_alpha).to_hsla())
                .child(SharedString::from(w.text.clone())),
        );
    }
    row
}

fn render_partita_line(
    line: &LyricLine,
    pos_ms: u64,
    font_size: f32,
    win_h: f32,
    accent: RgbaColor,
) -> impl IntoElement {
    let rows = partita_rows(line, win_h);
    let f = if words_char_length(&line.words) > 40 {
        font_size * 0.64
    } else {
        font_size * 0.8
    };
    let mut col = div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(12.0));

    for row_spec in rows {
        let slice = &line.words[row_spec.from..row_spec.to];
        let row_start = slice[0].start_ms.saturating_sub(CLASSIC_LOOKAHEAD_MS);
        let since = (pos_ms as f32 - row_start as f32) / 1000.0;
        let row_opacity = (since / 0.1).clamp(0.18, 1.0);
        let guide_color = if pos_ms > slice[slice.len() - 1].end_ms {
            RgbaColor::WHITE.with_alpha(0.22 * row_opacity)
        } else {
            accent.with_alpha(row_opacity)
        };

        let mut row_el = div()
            .flex()
            .flex_row()
            .items_center()
            .ml(px(row_spec.x))
            .opacity(row_opacity)
            .border_b_1()
            .border_color(guide_color.to_hsla())
            .pb(px(4.0));

        for w in slice {
            let p = word_progress(w, pos_ms);
            row_el = row_el.child(
                div()
                    .text_size(px(f * (0.9 + 0.1 * row_spec.scale.min(1.4))))
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .text_color(RgbaColor::WHITE.with_alpha(0.42 + 0.58 * p).to_hsla())
                    .child(SharedString::from(w.text.clone())),
            );
        }
        col = col.child(row_el);
    }
    col
}

fn render_tilt_line(
    line: &LyricLine,
    pos_ms: u64,
    win_w: f32,
    accent: RgbaColor,
) -> impl IntoElement {
    let units = stage_units(&line.words);
    let parts = if units.is_empty() {
        Vec::new()
    } else {
        let n = units.len().min(3);
        let mut p = split_parts(&line.words, &units, n);
        let seed = line.at_ms as f64 / 1000.0;
        if p.len() > 1 {
            let lean_ix = ((line_random(seed, 200.0) * p.len() as f32) as usize) % p.len();
            p[lean_ix].lean = true;
        }
        p
    };
    let size = (win_w * 0.06875).min(84.0).max(32.0);
    let mut col = div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(14.0));

    for part in parts {
        let slice = &line.words[part.from..part.to];
        let since =
            (pos_ms as f32 - slice[0].start_ms.saturating_sub(TILT_LOOKAHEAD_MS) as f32) / 1000.0;
        let part_alpha = (since / 0.55).clamp(0.15, 1.0);
        let base_color = if part.lean { accent } else { RgbaColor::WHITE };
        let mut row = div().flex().flex_row().items_center().opacity(part_alpha);
        for w in slice {
            let p = word_progress(w, pos_ms);
            row = row.child(
                div()
                    .text_size(px(size * (1.0 + 0.1 * p)))
                    .font_weight(if part.lean {
                        FontWeight::LIGHT
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(base_color.with_alpha(0.45 + 0.55 * p).to_hsla())
                    .child(SharedString::from(w.text.clone())),
            );
        }
        col = col.child(row);
    }
    col
}

fn render_interlude(pos_ms: u64, from_ms: u64, to_ms: u64) -> impl IntoElement {
    let span = (to_ms.saturating_sub(from_ms) as f32 / 1000.0).max(0.1);
    let elapsed = pos_ms.saturating_sub(from_ms) as f32 / 1000.0;
    let progress = (elapsed / span).clamp(0.0, 1.0);
    let pulse = 1.0 + 0.12 * ((pos_ms as f64) / 420.0).sin() as f32;
    let dot_size = 16.0 * pulse;

    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(18.0));
    for i in 0..3 {
        let a = 0.2 + 0.7 * (progress * 3.0 - i as f32).clamp(0.0, 1.0);
        row = row.child(
            div()
                .w(px(dot_size))
                .h(px(dot_size))
                .rounded_full()
                .bg(RgbaColor::WHITE.with_alpha(a).to_hsla()),
        );
    }
    row
}
