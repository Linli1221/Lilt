//! Music title & lyrics script detection (`music_font.go`, `lyrics_font.go`).

use gpui::{FontWeight, Hsla, SharedString, StyledText, TextRun, font};
use lilt_core::LyricLine;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MusicLang {
    Default,
    Ja,
    Ko,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MusicSpan {
    pub text: String,
    pub lang: MusicLang,
    pub boost_weight: bool,
}

pub fn is_kana(ch: char) -> bool {
    matches!(ch, '\u{3040}'..='\u{309F}' | '\u{30A0}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}')
}

pub fn is_hangul(ch: char) -> bool {
    matches!(ch, '\u{AC00}'..='\u{D7AF}' | '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}')
}

pub fn has_kana(text: &str) -> bool {
    text.chars().any(is_kana)
}

pub fn music_language(text: &str) -> MusicLang {
    if has_kana(text) {
        MusicLang::Ja
    } else if text.chars().any(is_hangul) {
        MusicLang::Ko
    } else {
        MusicLang::Default
    }
}

pub fn preferred_font_for_lang(lang: MusicLang) -> Option<&'static str> {
    match lang {
        MusicLang::Ja => Some("Yu Gothic"),
        MusicLang::Ko => Some("Malgun Gothic"),
        MusicLang::Default => None,
    }
}

/// Splits `text` across brackets and separators so Han-only aliases keep the UI font.
pub fn music_spans(text: &str, medium: bool) -> Vec<MusicSpan> {
    if music_language(text) == MusicLang::Default {
        return vec![MusicSpan {
            text: text.to_string(),
            lang: MusicLang::Default,
            boost_weight: false,
        }];
    }
    let mut spans = Vec::new();
    let mut push_part = |part: &str| {
        if part.is_empty() {
            return;
        }
        let lang = music_language(part);
        let boost_weight = medium && matches!(lang, MusicLang::Ja | MusicLang::Ko);
        spans.push(MusicSpan {
            text: part.to_string(),
            lang,
            boost_weight,
        });
    };

    let mut start = 0;
    for (i, ch) in text.char_indices() {
        if "()（）[]【】/,、·".contains(ch) {
            push_part(&text[start..i]);
            let end = i + ch.len_utf8();
            push_part(&text[i..end]);
            start = end;
        }
    }
    push_part(&text[start..]);
    spans
}

pub fn original_lyrics_language(lines: &[LyricLine]) -> MusicLang {
    for line in lines {
        if line.text.contains("作词")
            || line.text.contains("作曲")
            || line.text.contains("编曲")
        {
            continue;
        }
        if has_kana(&line.text) {
            return MusicLang::Ja;
        }
    }
    MusicLang::Default
}

/// Renders a `StyledText` with per-script font families and weights.
pub fn styled_music_text(
    text: &str,
    base_weight: FontWeight,
    color: Hsla,
    medium: bool,
) -> StyledText {
    let spans = music_spans(text, medium);
    let mut joined = String::with_capacity(text.len());
    let mut runs = Vec::with_capacity(spans.len());
    for span in spans {
        let len = span.text.len();
        joined.push_str(&span.text);
        let weight = if span.boost_weight {
            FontWeight::SEMIBOLD
        } else {
            base_weight
        };
        let mut run = TextRun {
            len,
            color,
            ..Default::default()
        };
        if let Some(family) = preferred_font_for_lang(span.lang) {
            run.font = font(SharedString::from(family));
        }
        run.font.weight = weight;
        runs.push(run);
    }
    StyledText::new(joined).with_runs(runs)
}
