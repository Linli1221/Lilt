use std::borrow::Cow;

use lilt_core::{LyricLine, LyricPayload, LyricWord};
use smallvec::SmallVec;
use unicode_segmentation::UnicodeSegmentation;

const CREDIT_NAMES: &[&str] = &[
    "作词", "作曲", "编曲", "制作", "监制", "混音", "录音", "母带", "和声", "吉他", "贝斯", "鼓",
    "键盘", "弦乐", "出品", "发行", "OP", "SP", "词", "曲", "Lyrics", "Music", "Composer",
    "Arranger", "Producer",
];

const INSTRUMENTAL_MARKER: &str = "此歌曲为没有填词的纯音乐";

/// Recognizes QQ's explicit instrumental placeholder, including inside raw LRC.
/// Empty or unavailable lyrics are distinct and return `false`.
pub fn is_instrumental(text: &str) -> bool {
    text.contains(INSTRUMENTAL_MARKER)
}

/// Reports whether a lyric payload explicitly represents an instrumental track.
pub fn payload_is_instrumental(payload: &LyricPayload) -> bool {
    is_instrumental(&payload.lrc) || is_instrumental(&payload.word_timed)
}

/// Reports whether a line names song credits (e.g. `"作词 : 林夕"`) rather than sung lyrics.
pub fn is_credit(text: &str) -> bool {
    let Some(colon_idx) = text.find([':', '：']) else {
        return false;
    };
    if colon_idx == 0 || text[..colon_idx].chars().count() > 12 {
        return false;
    }
    let head = text[..colon_idx].trim();
    CREDIT_NAMES
        .iter()
        .any(|&name| head == name || (name.chars().count() > 1 && head.starts_with(name)))
}

/// Returns the index of the line sung at `pos_ms`, or `None` before the first line.
pub fn line_index_at(lines: &[LyricLine], pos_ms: u64) -> Option<usize> {
    let idx = lines.partition_point(|line| line.at_ms <= pos_ms);
    idx.checked_sub(1)
}

/// Builds timed lyrics preferring QRC, then YRC, then line-timed LRC with estimated word spans,
/// and aligns each line with its nearest translation within 1500 ms.
pub fn build_lyrics(lrc: &str, translation: &str, word_timed: &str) -> Vec<LyricLine> {
    let mut lines = if !word_timed.is_empty() {
        let qrc = parse_qrc(word_timed);
        if qrc.is_empty() {
            parse_yrc(word_timed)
        } else {
            qrc
        }
    } else {
        Vec::new()
    };

    if lines.is_empty() {
        for line in parse_lrc(lrc) {
            if !line.text.is_empty() && !is_instrumental(&line.text) {
                lines.push(line);
            }
        }
        for i in 0..lines.len() {
            let mut end_ms = lines[i].at_ms.saturating_add(6000);
            if i + 1 < lines.len() {
                end_ms = end_ms.min(lines[i + 1].at_ms);
            }
            lines[i].end_ms = end_ms;
            lines[i].words = spread_words(&lines[i].text, lines[i].at_ms, end_ms);
        }
    }

    if !lines.is_empty() && !translation.is_empty() {
        align_translations(&mut lines, translation);
    }

    lines
}

/// Convenience wrapper for building lyrics directly from `lilt_core::LyricPayload`.
pub fn build_from_payload(payload: &LyricPayload) -> Vec<LyricLine> {
    build_lyrics(&payload.lrc, &payload.translation, &payload.word_timed)
}

fn align_translations(lines: &mut [LyricLine], translation: &str) {
    let mut j = 0usize;
    for t in parse_lrc(translation) {
        if t.text.is_empty() {
            continue;
        }
        while j < lines.len() && lines[j].at_ms < t.at_ms {
            j += 1;
        }
        let mut best: Option<usize> = None;
        let mut best_gap = 1500u64;

        if j > 0 {
            let mut left = j - 1;
            while left > 0 && lines[left - 1].at_ms == lines[left].at_ms {
                left -= 1;
            }
            let gap = t.at_ms - lines[left].at_ms;
            if gap < best_gap {
                best = Some(left);
                best_gap = gap;
            }
        }
        if j < lines.len() {
            let gap = lines[j].at_ms - t.at_ms;
            if gap < best_gap {
                best = Some(j);
            }
        }
        if let Some(idx) = best {
            if lines[idx].translation.is_empty() {
                lines[idx].translation = t.text;
            }
        }
    }
}

/// Parses standard LRC lyrics, including lines carrying multiple `[mm:ss.ff]` tags.
pub fn parse_lrc(lrc: &str) -> Vec<LyricLine> {
    let mut out = Vec::new();
    let mut times: SmallVec<[(u64, usize); 4]> = SmallVec::new();

    for raw in lrc.split('\n') {
        times.clear();
        scan_lrc_timestamps(raw, &mut times);
        if times.is_empty() {
            continue;
        }
        let last_end = times[times.len() - 1].1;
        let text = raw[last_end..].trim();
        for &(at_ms, _) in &times {
            out.push(LyricLine {
                at_ms,
                end_ms: 0,
                text: text.to_string(),
                translation: String::new(),
                words: Vec::new(),
                timed: false,
            });
        }
    }

    out.sort_by_key(|l| l.at_ms);
    out
}

fn scan_lrc_timestamps(raw: &str, out: &mut SmallVec<[(u64, usize); 4]>) {
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'[' {
            i += 1;
            continue;
        }
        if let Some((at_ms, end)) = parse_lrc_tag_at(bytes, i) {
            out.push((at_ms, end));
            i = end;
        } else {
            i += 1;
        }
    }
}

fn parse_lrc_tag_at(bytes: &[u8], start: usize) -> Option<(u64, usize)> {
    let mut pos = start + 1;
    let (mins, next) = parse_u64_digits(bytes, pos)?;
    pos = next;
    if bytes.get(pos).copied() != Some(b':') {
        return None;
    }
    pos += 1;
    let (secs, next) = parse_u64_digits(bytes, pos)?;
    pos = next;

    let mut frac_ms = 0u64;
    if matches!(bytes.get(pos).copied(), Some(b'.' | b':')) {
        pos += 1;
        let frac_start = pos;
        let (frac_val, next) = parse_u64_digits(bytes, pos)?;
        let digits = (next - frac_start) as u32;
        pos = next;
        let denom = 10u128.pow(digits.min(18));
        frac_ms = ((frac_val as u128 * 1_000) / denom) as u64;
    }

    if bytes.get(pos).copied() != Some(b']') {
        return None;
    }
    let at_ms = mins
        .saturating_mul(60_000)
        .saturating_add(secs.saturating_mul(1_000))
        .saturating_add(frac_ms);
    Some((at_ms, pos + 1))
}

/// Parses NetEase YRC word-timed lyrics: `[start,len](start,len,0)word...`.
pub fn parse_yrc(yrc: &str) -> Vec<LyricLine> {
    let mut out = Vec::new();
    let mut text_buf = String::new();

    for raw in yrc.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let Some((at_ms, dur_ms, body_start)) = parse_bracket_header(raw.as_bytes()) else {
            continue;
        };
        let end_ms = at_ms.saturating_add(dur_ms);
        let body = &raw[body_start..];
        let mut words: Vec<LyricWord> = Vec::new();

        let bytes = body.as_bytes();
        let mut pos = 0usize;
        while pos < bytes.len() {
            if bytes[pos] != b'(' {
                pos += 1;
                continue;
            }
            if let Some((w_start, w_dur, after_paren)) = parse_yrc_word_header(bytes, pos) {
                let text_end = bytes[after_paren..]
                    .iter()
                    .position(|&b| b == b'(')
                    .map_or(bytes.len(), |rel| after_paren + rel);
                let word_text = &body[after_paren..text_end];
                if word_text.trim().is_empty() {
                    if let Some(prev) = words.last_mut() {
                        prev.text.push(' ');
                    }
                } else {
                    words.push(LyricWord {
                        text: word_text.to_string(),
                        start_ms: w_start,
                        end_ms: w_start.saturating_add(w_dur),
                    });
                }
                pos = text_end;
            } else {
                pos += 1;
            }
        }

        text_buf.clear();
        for w in &words {
            text_buf.push_str(&w.text);
        }
        let text = text_buf.trim().to_string();
        if !text.is_empty() {
            out.push(LyricLine {
                at_ms,
                end_ms,
                text,
                translation: String::new(),
                words,
                timed: true,
            });
        }
    }

    out.sort_by_key(|l| l.at_ms);
    out
}

/// Reports whether `qrc` contains at least one valid word-timed QRC line
/// without allocating the full lyric structure.
pub fn has_qrc(qrc: &str) -> bool {
    let content = extract_qrc_content(qrc);
    for raw in content.split('\n') {
        let raw = raw.trim();
        let Some((_, _, body_start)) = parse_bracket_header(raw.as_bytes()) else {
            continue;
        };
        let body = &raw[body_start..];
        let bytes = body.as_bytes();
        let mut at = 0usize;
        let mut i = 0usize;
        let mut has_text = false;
        while i < bytes.len() {
            if bytes[i] == b'(' {
                if let Some((_, _, end)) = parse_qrc_word_tag(bytes, i) {
                    if !body[at..i].trim().is_empty() {
                        has_text = true;
                    }
                    at = end;
                    i = end;
                    continue;
                }
            }
            i += 1;
        }
        if has_text && body[at..].trim().is_empty() {
            return true;
        }
    }
    false
}

/// Parses QQ Music QRC word-timed lyrics (XML-wrapped or raw `LyricContent`).
pub fn parse_qrc(qrc: &str) -> Vec<LyricLine> {
    let content = extract_qrc_content(qrc);
    let mut lines = Vec::new();
    let mut text_buf = String::new();

    for raw in content.split('\n') {
        let raw = raw.trim();
        let Some((at_ms, dur_ms, body_start)) = parse_bracket_header(raw.as_bytes()) else {
            continue;
        };
        let mut line_end_ms = at_ms.saturating_add(dur_ms);
        let body = &raw[body_start..];
        let bytes = body.as_bytes();
        let mut words: Vec<LyricWord> = Vec::new();
        text_buf.clear();

        let mut at = 0usize;
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'(' {
                if let Some((w_start, w_dur, end)) = parse_qrc_word_tag(bytes, i) {
                    let word_text = &body[at..i];
                    at = end;
                    i = end;
                    if word_text.is_empty() {
                        continue;
                    }
                    let w_end = w_start.saturating_add(w_dur);
                    line_end_ms = line_end_ms.max(w_end);
                    words.push(LyricWord {
                        text: word_text.to_string(),
                        start_ms: w_start,
                        end_ms: w_end,
                    });
                    text_buf.push_str(word_text);
                    continue;
                }
            }
            i += 1;
        }

        let text = text_buf.trim().to_string();
        if !text.is_empty() && body[at..].trim().is_empty() {
            lines.push(LyricLine {
                at_ms,
                end_ms: line_end_ms,
                text,
                translation: String::new(),
                words,
                timed: true,
            });
        }
    }

    lines.sort_by_key(|l| l.at_ms);
    lines
}

/// Extracts `LyricContent="(.*?)"\s*/>` (matching Go's non-greedy regex that tolerates
/// unescaped embedded quotes inside credits) and unescapes XML/HTML entities.
fn extract_qrc_content(qrc: &str) -> Cow<'_, str> {
    let bytes = qrc.as_bytes();
    const NEEDLE: &[u8] = b"LyricContent=\"";
    let mut search_from = 0usize;
    let mut content_start = None;

    while let Some(rel) = find_bytes(&bytes[search_from..], NEEDLE) {
        let idx = search_from + rel;
        let is_word_boundary = idx == 0 || !is_ascii_word_byte(bytes[idx - 1]);
        if is_word_boundary {
            content_start = Some(idx + NEEDLE.len());
            break;
        }
        search_from = idx + 1;
    }

    let Some(start) = content_start else {
        return Cow::Borrowed(qrc);
    };

    let mut pos = start;
    while pos < bytes.len() {
        if bytes[pos] == b'"' {
            let mut ws = pos + 1;
            while ws < bytes.len() && bytes[ws].is_ascii_whitespace() {
                ws += 1;
            }
            if bytes.get(ws..ws + 2) == Some(b"/>") {
                return unescape_html(&qrc[start..pos]);
            }
        }
        pos += 1;
    }
    Cow::Borrowed(qrc)
}

fn unescape_html(input: &str) -> Cow<'_, str> {
    if !input.contains('&') {
        return Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after_amp = &rest[amp..];
        if let Some(semi) = after_amp[1..].find(';').filter(|&s| s <= 10) {
            let entity = &after_amp[1..1 + semi];
            if let Some(ch) = decode_html_entity(entity) {
                out.push(ch);
                rest = &after_amp[2 + semi..];
                continue;
            }
        }
        out.push('&');
        rest = &rest[amp + 1..];
    }
    out.push_str(rest);
    Cow::Owned(out)
}

fn decode_html_entity(entity: &str) -> Option<char> {
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some('\u{00A0}'),
        _ if entity.starts_with("#x") || entity.starts_with("#X") => {
            u32::from_str_radix(&entity[2..], 16)
                .ok()
                .and_then(char::from_u32)
        }
        _ if entity.starts_with('#') => entity[1..].parse::<u32>().ok().and_then(char::from_u32),
        _ => None,
    }
}

/// Splits `text` into words (each CJK character individually, non-CJK tokens with trailing space)
/// and distributes `[start_ms, end_ms]` across 85% of the line span by character/grapheme weight.
pub fn spread_words(text: &str, start_ms: u64, end_ms: u64) -> Vec<LyricWord> {
    let mut raw_words: SmallVec<[String; 16]> = SmallVec::new();
    let mut cur = String::new();

    for ch in text.chars() {
        if ch.is_whitespace() {
            if !cur.is_empty() {
                cur.push(' ');
                raw_words.push(std::mem::take(&mut cur));
            }
        } else if is_cjk(ch) {
            if !cur.is_empty() {
                raw_words.push(std::mem::take(&mut cur));
            }
            let mut single = String::with_capacity(ch.len_utf8());
            single.push(ch);
            raw_words.push(single);
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        raw_words.push(cur);
    }
    if raw_words.is_empty() {
        return Vec::new();
    }

    let weights: SmallVec<[usize; 16]> = raw_words
        .iter()
        .map(|w| w.trim().graphemes(true).count())
        .collect();
    let total: usize = weights.iter().sum::<usize>().max(1);

    // Singing takes most of the line, not the pause before the next.
    let span = ((end_ms.saturating_sub(start_ms)) as f64 * 0.85) as u64;
    let mut out = Vec::with_capacity(raw_words.len());
    let mut at = start_ms;
    for (w, weight) in raw_words.into_iter().zip(weights) {
        let d = ((span as u128 * weight as u128) / total as u128) as u64;
        let next = at.saturating_add(d);
        out.push(LyricWord {
            text: w,
            start_ms: at,
            end_ms: next,
        });
        at = next;
    }
    out
}

/// Returns `true` for Han, Hiragana, Katakana, or Hangul characters.
pub fn is_cjk(ch: char) -> bool {
    is_han(ch) || is_kana(ch) || is_hangul(ch)
}

/// Returns `true` for Hiragana or Katakana characters.
pub fn is_kana(ch: char) -> bool {
    let c = ch as u32;
    (0x3040..=0x309F).contains(&c) // Hiragana
        || (0x30A0..=0x30FF).contains(&c) // Katakana
        || (0x31F0..=0x31FF).contains(&c) // Katakana Phonetic Extensions
        || (0xFF66..=0xFF9F).contains(&c) // Halfwidth Katakana
        || (0x1B000..=0x1B16F).contains(&c) // Kana Supplement / Extended-A / Small Kana
}

/// Returns `true` for Hangul Syllables / Jamo characters.
pub fn is_hangul(ch: char) -> bool {
    let c = ch as u32;
    (0xAC00..=0xD7AF).contains(&c) // Hangul Syllables
        || (0x1100..=0x11FF).contains(&c) // Hangul Jamo
        || (0x3130..=0x318F).contains(&c) // Hangul Compatibility Jamo
        || (0xA960..=0xA97F).contains(&c) // Hangul Jamo Extended-A
        || (0xD7B0..=0xD7FF).contains(&c) // Hangul Jamo Extended-B
}

/// Returns `true` for CJK Unified Ideographs (Han).
pub fn is_han(ch: char) -> bool {
    let c = ch as u32;
    (0x4E00..=0x9FFF).contains(&c) // CJK Unified Ideographs
        || (0x3400..=0x4DBF).contains(&c) // Extension A
        || (0xF900..=0xFAFF).contains(&c) // Compatibility Ideographs
        || (0x20000..=0x2CEAF).contains(&c) // Extensions B..F
        || (0x2F800..=0x2FA1F).contains(&c) // Compatibility Supplement
        || (0x30000..=0x323AF).contains(&c) // Extensions G..H
}

#[inline]
fn parse_u64_digits(bytes: &[u8], start: usize) -> Option<(u64, usize)> {
    let mut pos = start;
    let mut val = 0u64;
    while pos < bytes.len() && bytes[pos].is_ascii_digit() {
        val = val
            .saturating_mul(10)
            .saturating_add(u64::from(bytes[pos] - b'0'));
        pos += 1;
    }
    if pos == start {
        None
    } else {
        Some((val, pos))
    }
}

#[inline]
fn parse_bracket_header(bytes: &[u8]) -> Option<(u64, u64, usize)> {
    if bytes.first().copied() != Some(b'[') {
        return None;
    }
    let (start_ms, next) = parse_u64_digits(bytes, 1)?;
    if bytes.get(next).copied() != Some(b',') {
        return None;
    }
    let (dur_ms, next) = parse_u64_digits(bytes, next + 1)?;
    if bytes.get(next).copied() != Some(b']') {
        return None;
    }
    Some((start_ms, dur_ms, next + 1))
}

#[inline]
fn parse_yrc_word_header(bytes: &[u8], start: usize) -> Option<(u64, u64, usize)> {
    if bytes.get(start).copied() != Some(b'(') {
        return None;
    }
    let (w_start, next) = parse_u64_digits(bytes, start + 1)?;
    if bytes.get(next).copied() != Some(b',') {
        return None;
    }
    let (w_dur, next) = parse_u64_digits(bytes, next + 1)?;
    if bytes.get(next).copied() != Some(b',') {
        return None;
    }
    let (_, next) = parse_u64_digits(bytes, next + 1)?;
    if bytes.get(next).copied() != Some(b')') {
        return None;
    }
    Some((w_start, w_dur, next + 1))
}

#[inline]
fn parse_qrc_word_tag(bytes: &[u8], start: usize) -> Option<(u64, u64, usize)> {
    if bytes.get(start).copied() != Some(b'(') {
        return None;
    }
    let (w_start, next) = parse_u64_digits(bytes, start + 1)?;
    if bytes.get(next).copied() != Some(b',') {
        return None;
    }
    let (w_dur, next) = parse_u64_digits(bytes, next + 1)?;
    if bytes.get(next).copied() != Some(b')') {
        return None;
    }
    Some((w_start, w_dur, next + 1))
}

#[inline]
fn is_ascii_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[inline]
fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}
