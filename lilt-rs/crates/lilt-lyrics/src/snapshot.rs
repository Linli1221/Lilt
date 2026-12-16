use lilt_core::{LyricFrameSnapshot, LyricLine, LyricWord};

use crate::color::desktop_lyrics_palette;
use crate::parser::{is_credit, is_han, is_hangul, is_kana, line_index_at};
use crate::taskbar::taskbar_cover_geometry;

pub const DESKTOP_LYRICS_FADE_MS: u64 = 240;
pub const DESKTOP_LYRICS_ROW_FADE_MS: u64 = 160;
pub const DESKTOP_LYRICS_MIN_FRAME_MS: u64 = 16; // ~60 Hz cap during transitions

/// Returns `0.0..=1.0` progress for a single `LyricWord` at `pos_ms`, matching Go `Word.Progress`.
#[inline]
pub fn word_progress(word: &LyricWord, pos_ms: u64) -> f32 {
    if pos_ms < word.start_ms {
        return 0.0;
    }
    if pos_ms >= word.end_ms || word.end_ms <= word.start_ms {
        return 1.0;
    }
    (pos_ms - word.start_ms) as f32 / (word.end_ms - word.start_ms) as f32
}

/// Computes `0.0..=1.0` line progress for an untimed or timed line.
pub fn line_progress(line: &LyricLine, pos_ms: u64) -> f32 {
    if pos_ms <= line.at_ms {
        return 0.0;
    }
    if line.end_ms <= line.at_ms || pos_ms >= line.end_ms {
        return 1.0;
    }
    (pos_ms - line.at_ms) as f32 / (line.end_ms - line.at_ms) as f32
}

/// Returns `true` if `text` contains any Hiragana or Katakana character.
pub fn has_kana(text: &str) -> bool {
    text.chars().any(is_kana)
}

/// Returns `"ja"` when any non-credit lyric line contains Kana, otherwise `""`.
pub fn original_lyrics_language(lines: &[LyricLine]) -> &'static str {
    for line in lines {
        if is_credit(&line.text) {
            continue;
        }
        if has_kana(&line.text) {
            return "ja";
        }
    }
    ""
}

/// Normalizes text for duplicate translation detection (`desktopLyricComparable`).
pub fn comparable_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_whitespace() || is_unicode_punctuation(ch) {
            continue;
        }
        for lower in ch.to_lowercase() {
            out.push(lower);
        }
    }
    out
}

fn is_unicode_punctuation(ch: char) -> bool {
    ch.is_ascii_punctuation()
        || matches!(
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
                | '【'
                | '】'
                | '《'
                | '》'
                | '「'
                | '」'
                | '『'
                | '』'
                | '·'
                | '—'
                | '…'
                | '～'
        )
}

/// Desktop lyrics translation policy (`desktopLyricsTranslation` in `ui_desktop_lyrics.go`).
pub fn desktop_lyrics_translation(lines: &[LyricLine]) -> bool {
    const SIMPLIFIED_FORMS: &str = "们这说吗别该爱谢为对妈亲谁让";
    let mut chinese = false;
    for line in lines {
        for ch in line.text.chars() {
            if is_kana(ch) || is_hangul(ch) {
                return true;
            }
            if SIMPLIFIED_FORMS.contains(ch) {
                chinese = true;
            }
        }
    }
    !chinese
}

/// Taskbar lyrics translation policy (`taskbarLyricsTranslation` in `ui_taskbar_lyrics.go`).
/// Han lyrics without a distinct translation alternate current/next rows.
pub fn taskbar_lyrics_translation(lines: &[LyricLine]) -> bool {
    if !desktop_lyrics_translation(lines) {
        return false;
    }
    let mut han = false;
    for line in lines {
        if is_credit(&line.text) {
            continue;
        }
        let trans = comparable_text(&line.translation);
        if !trans.is_empty() && trans != comparable_text(&line.text) {
            return true;
        }
        for ch in line.text.chars() {
            if is_kana(ch) || is_hangul(ch) {
                return true;
            }
            han = han || is_han(ch);
        }
    }
    !han
}

/// Pure-data selection of the active line and its secondary/alternated pair (`desktopLyricContent`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LyricLineSelection {
    pub line: Option<LyricLine>,
    pub secondary_line: Option<LyricLine>,
    pub index: Option<usize>,
    pub active_row: usize,
    pub text: String,
    pub translation: String,
    pub preview: String,
    pub next_in_ms: Option<u64>,
}

impl LyricLineSelection {
    pub fn pair_start(&self) -> Option<usize> {
        self.index.map(|idx| idx.saturating_sub(self.active_row))
    }

    /// Returns the currently singing line (`line` when `active_row == 0`, `secondary_line` when `active_row == 1`).
    pub fn active_line(&self) -> Option<&LyricLine> {
        if self.active_row == 1 {
            self.secondary_line.as_ref()
        } else {
            self.line.as_ref()
        }
    }
}

/// Selects the active lyric line (or pair) for desktop display using `desktop_lyrics_translation`.
pub fn desktop_lyric_at(
    lines: &[LyricLine],
    loaded: bool,
    pos_ms: u64,
    double_line: bool,
) -> LyricLineSelection {
    lyric_at(
        lines,
        loaded,
        pos_ms,
        double_line,
        desktop_lyrics_translation(lines),
    )
}

/// Selects the active lyric line (or pair) for taskbar display using `taskbar_lyrics_translation`.
pub fn taskbar_lyric_at(
    lines: &[LyricLine],
    loaded: bool,
    instrumental: bool,
    pos_ms: u64,
) -> LyricLineSelection {
    if loaded && instrumental {
        return LyricLineSelection {
            text: "纯音乐，请欣赏".to_string(),
            ..Default::default()
        };
    }
    lyric_at(
        lines,
        loaded,
        pos_ms,
        true,
        taskbar_lyrics_translation(lines),
    )
}

/// Core line/pair selection shared across desktop and taskbar views (`lyricAt`).
pub fn lyric_at(
    lines: &[LyricLine],
    loaded: bool,
    pos_ms: u64,
    double_line: bool,
    show_translation: bool,
) -> LyricLineSelection {
    if !loaded {
        return LyricLineSelection {
            text: "歌词加载中…".to_string(),
            ..Default::default()
        };
    }
    if lines.is_empty() {
        return LyricLineSelection {
            text: "暂无歌词".to_string(),
            ..Default::default()
        };
    }

    let index = line_index_at(lines, pos_ms);
    let next_in_ms = match index {
        None => Some(lines[0].at_ms.saturating_sub(pos_ms)),
        Some(i) if i + 1 < lines.len() => Some(lines[i + 1].at_ms.saturating_sub(pos_ms)),
        Some(_) => None,
    };

    let Some(idx) = index else {
        return LyricLineSelection {
            next_in_ms,
            ..Default::default()
        };
    };

    let line = &lines[idx];
    let mut out = LyricLineSelection {
        index: Some(idx),
        next_in_ms,
        ..Default::default()
    };

    if show_translation {
        out.line = Some(line.clone());
        out.text = line.text.clone();
        out.translation = line.translation.clone();
    } else if double_line {
        let first_sung = lines
            .iter()
            .position(|l| !is_credit(&l.text))
            .unwrap_or(lines.len());
        if idx < first_sung {
            out.line = Some(line.clone());
            out.text = line.text.clone();
            if idx + 1 < first_sung {
                let sec = &lines[idx + 1];
                out.secondary_line = Some(sec.clone());
                out.preview = sec.text.clone();
            }
        } else {
            let offset = idx - first_sung;
            let base = first_sung + offset - (offset % 2);
            out.line = Some(lines[base].clone());
            out.active_row = offset % 2;
            out.text = lines[base].text.clone();
            if base + 1 < lines.len() {
                let sec = &lines[base + 1];
                out.secondary_line = Some(sec.clone());
                out.preview = sec.text.clone();
            }
        }
    } else {
        out.line = Some(line.clone());
        out.text = line.text.clone();
    }

    if !out.translation.is_empty()
        && comparable_text(&out.translation) == comparable_text(&out.text)
    {
        out.translation.clear();
    }

    out
}

/// Computes the next wakeup delay in ms (`desktopLyricWake`), sleeping through genuine word gaps
/// and requesting <=40 ms ticks while a timed word is actively being sung.
pub fn desktop_lyric_wake_ms(selection: &LyricLineSelection, pos_ms: u64) -> Option<u64> {
    let mut next = selection.next_in_ms.filter(|&d| d > 0);
    if selection.index.is_none() {
        return next;
    }
    let Some(active) = selection.active_line() else {
        return next;
    };
    if !active.timed {
        return next;
    }
    for word in &active.words {
        let delay = if pos_ms < word.start_ms {
            word.start_ms - pos_ms
        } else if pos_ms < word.end_ms {
            40u64.min(word.end_ms - pos_ms)
        } else {
            0
        };
        if delay > 0 {
            next = Some(match next {
                Some(cur) => cur.min(delay),
                None => delay,
            });
        }
    }
    next
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LyricBlend {
    pub current_alpha: f32,
    pub previous_alpha: f32,
    pub current_y: f32,
    pub previous_y: f32,
}

impl Default for LyricBlend {
    fn default() -> Self {
        Self {
            current_alpha: 1.0,
            previous_alpha: 0.0,
            current_y: 0.0,
            previous_y: 0.0,
        }
    }
}

/// Tracks crossfades between lyric pairs and row-2 reveals without drifting on seeks or pauses.
#[derive(Debug, Clone, Default)]
pub struct LyricTransitionState {
    pub track_id: i64,
    pub mid: String,
    pub revision: u64,
    pub current: LyricLineSelection,
    pub previous: LyricLineSelection,
    pub changed_ms: Option<u64>,
    pub row_changed_ms: Option<u64>,
    pub seen_ms: u64,
    pub position_ms: u64,
    pub initialized: bool,
}

impl LyricTransitionState {
    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        track_id: i64,
        mid: &str,
        revision: u64,
        content: LyricLineSelection,
        position_ms: u64,
        now_ms: u64,
        playing: bool,
        reduce_motion: bool,
    ) {
        let changed = !self.initialized
            || self.track_id != track_id
            || self.mid != mid
            || self.revision != revision;

        let mut jump = position_ms < self.position_ms;
        if self.initialized && !changed && playing {
            let pos_delta = position_ms as i64 - self.position_ms as i64;
            let wall_delta = now_ms as i64 - self.seen_ms as i64;
            let drift = pos_delta - wall_delta;
            if !(-500..=500).contains(&drift) {
                jump = true;
            }
        } else if self.initialized && position_ms != self.position_ms {
            jump = true;
        }

        let different = content.pair_start() != self.current.pair_start()
            || content.text != self.current.text
            || content.translation != self.current.translation
            || content.preview != self.current.preview;
        let row_switched = !different && content.active_row != self.current.active_row;

        if changed || jump || reduce_motion {
            self.previous = LyricLineSelection::default();
            self.changed_ms = None;
            self.row_changed_ms = None;
        } else if different {
            self.previous = std::mem::take(&mut self.current);
            self.changed_ms = Some(now_ms);
            self.row_changed_ms = None;
        } else if row_switched {
            self.row_changed_ms = Some(now_ms);
        }

        if let Some(c_ms) = self.changed_ms {
            if now_ms.saturating_sub(c_ms) >= DESKTOP_LYRICS_FADE_MS {
                self.previous = LyricLineSelection::default();
                self.changed_ms = None;
            }
        }
        if let Some(r_ms) = self.row_changed_ms {
            if now_ms.saturating_sub(r_ms) >= DESKTOP_LYRICS_ROW_FADE_MS {
                self.row_changed_ms = None;
            }
        }

        self.track_id = track_id;
        if self.mid != mid {
            self.mid = mid.to_string();
        }
        self.current = content;
        self.position_ms = position_ms;
        self.seen_ms = now_ms;
        self.revision = revision;
        self.initialized = true;
    }

    pub fn blend(&self, now_ms: u64) -> LyricBlend {
        let Some(changed_ms) = self.changed_ms else {
            return LyricBlend::default();
        };
        let elapsed = now_ms.saturating_sub(changed_ms);
        if elapsed >= DESKTOP_LYRICS_FADE_MS {
            return LyricBlend::default();
        }
        let mut exit = 0u64;
        let mut out_alpha = 0.0f32;
        if !self.previous.text.is_empty() {
            exit = 60;
            let p = (elapsed as f32 / exit as f32).min(1.0);
            out_alpha = 1.0 - p * p;
        }
        let denom = (DESKTOP_LYRICS_FADE_MS - exit) as f32;
        let p = (elapsed.saturating_sub(exit) as f32 / denom).max(0.0);
        let in_alpha = 1.0 - (1.0 - p).powi(3);
        LyricBlend {
            current_alpha: in_alpha,
            previous_alpha: out_alpha,
            current_y: 4.0 * (1.0 - in_alpha),
            previous_y: -2.0 * (1.0 - out_alpha),
        }
    }

    pub fn row_reveal(&self, now_ms: u64, active_row: usize, secondary_timed: bool) -> f32 {
        if active_row == 0 || secondary_timed {
            return 1.0;
        }
        let Some(row_changed_ms) = self.row_changed_ms else {
            return 1.0;
        };
        let elapsed = now_ms.saturating_sub(row_changed_ms);
        if elapsed >= DESKTOP_LYRICS_ROW_FADE_MS {
            return 1.0;
        }
        let p = elapsed as f32 / DESKTOP_LYRICS_ROW_FADE_MS as f32;
        1.0 - (1.0 - p) * (1.0 - p)
    }

    pub fn next_frame_ms(&self, now_ms: u64, mut next_ms: Option<u64>) -> Option<u64> {
        for started in [self.changed_ms, self.row_changed_ms].into_iter().flatten() {
            let dur = if Some(started) == self.changed_ms {
                DESKTOP_LYRICS_FADE_MS
            } else {
                DESKTOP_LYRICS_ROW_FADE_MS
            };
            let elapsed = now_ms.saturating_sub(started);
            if elapsed < dur {
                let delay = (dur - elapsed).min(DESKTOP_LYRICS_MIN_FRAME_MS);
                if delay > 0 {
                    next_ms = Some(match next_ms {
                        Some(cur) => cur.min(delay),
                        None => delay,
                    });
                }
            }
        }
        next_ms
    }
}

/// Parameters controlling `LyricFrameSnapshot` construction across stage, desktop, and taskbar views.
#[derive(Debug, Clone)]
pub struct SnapshotConfig<'a> {
    pub track_id: i64,
    pub track_title: &'a str,
    pub artist_names: &'a str,
    pub playing: bool,
    pub instrumental: bool,
    pub lyrics_loaded: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub double_line: bool,
    pub use_taskbar_policy: bool,
    pub desktop_color_hex: &'a str,
    pub dark_backdrop: bool,
    pub dpi: u32,
    pub taskbar_height_px: u32,
    pub revision: u64,
}

impl Default for SnapshotConfig<'_> {
    fn default() -> Self {
        Self {
            track_id: 0,
            track_title: "",
            artist_names: "",
            playing: false,
            instrumental: false,
            lyrics_loaded: true,
            position_ms: 0,
            duration_ms: 0,
            double_line: false,
            use_taskbar_policy: false,
            desktop_color_hex: "",
            dark_backdrop: true,
            dpi: 96,
            taskbar_height_px: 42,
            revision: 0,
        }
    }
}

/// Builds a pure-data `lilt_core::LyricFrameSnapshot` consumed by `lilt-stage` and `lilt-win-shell`.
pub fn build_frame_snapshot(lines: &[LyricLine], cfg: &SnapshotConfig<'_>) -> LyricFrameSnapshot {
    let selection = if cfg.use_taskbar_policy {
        taskbar_lyric_at(lines, cfg.lyrics_loaded, cfg.instrumental, cfg.position_ms)
    } else {
        desktop_lyric_at(lines, cfg.lyrics_loaded, cfg.position_ms, cfg.double_line)
    };

    let active_idx = selection.index;
    let current_line = active_idx.and_then(|i| lines.get(i).cloned());
    let next_line = match active_idx {
        Some(i) => lines.get(i + 1).cloned(),
        None if cfg.lyrics_loaded && !cfg.instrumental => lines.first().cloned(),
        None => None,
    };

    let current_word_progress = current_line
        .as_ref()
        .map(|l| {
            l.words
                .iter()
                .map(|w| word_progress(w, cfg.position_ms))
                .collect()
        })
        .unwrap_or_default();

    let secondary_text = if !selection.translation.is_empty() {
        selection.translation.clone()
    } else {
        selection.preview.clone()
    };

    let primary_progress = if selection.active_row == 1 {
        1.0
    } else if let Some(ref primary) = selection.line {
        line_progress(primary, cfg.position_ms)
    } else {
        0.0
    };

    LyricFrameSnapshot {
        track_id: cfg.track_id,
        track_title: cfg.track_title.to_string(),
        artist_names: cfg.artist_names.to_string(),
        playing: cfg.playing,
        instrumental: cfg.instrumental,
        lyrics_loaded: cfg.lyrics_loaded,
        position_ms: cfg.position_ms,
        duration_ms: cfg.duration_ms,
        active_line_index: active_idx,
        current_line,
        next_line,
        current_word_progress,
        primary_text: selection.text,
        secondary_text,
        primary_progress,
        taskbar_cover: taskbar_cover_geometry(cfg.dpi, cfg.taskbar_height_px),
        desktop_palette: desktop_lyrics_palette(cfg.desktop_color_hex, cfg.dark_backdrop),
        revision: cfg.revision,
    }
}
