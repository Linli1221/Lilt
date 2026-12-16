use lilt_core::{LayoutCacheKey, LyricLine};
use smallvec::SmallVec;

use crate::parser::is_credit;
use crate::snapshot::original_lyrics_language;

/// Maximum retained layout entries per cache (current + outgoing blocks across font/DPI sizes).
pub const LYRIC_LAYOUT_CACHE_LIMIT: usize = 16;

/// Stable FNV-1a 64-bit hash for text/font keys inside `LayoutCacheKey`.
pub fn stable_hash64(s: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &b in s.as_bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Constructs a `LayoutCacheKey` shared between `lilt-stage` and `lilt-win-shell`.
pub fn make_layout_cache_key(
    font_family: &str,
    font_size: f32,
    dpi: u32,
    max_width_px: u32,
    text: &str,
) -> LayoutCacheKey {
    let tenths = (font_size.max(0.0) * 10.0).round() as u32;
    LayoutCacheKey {
        font_hash: stable_hash64(font_family),
        font_size_tenths: tenths,
        dpi: dpi.max(96),
        max_width_px,
        text_hash: stable_hash64(text),
    }
}

/// Extended layout key preserving exact key comparison when needed (e.g. alignment, word partitions).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TextLayoutKey {
    pub cache_key: LayoutCacheKey,
    pub font_family: String,
    pub weight: u16,
    pub line_height_hundredths: u16,
    pub align: TextAlignment,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TextAlignment {
    Start,
    #[default]
    Center,
    End,
}

impl TextLayoutKey {
    pub fn new(
        text: impl Into<String>,
        font_family: impl Into<String>,
        font_size: f32,
        weight: u16,
        line_height: f32,
        dpi: u32,
        max_width_px: u32,
        align: TextAlignment,
    ) -> Self {
        let text = text.into();
        let font_family = font_family.into();
        let cache_key = make_layout_cache_key(&font_family, font_size, dpi, max_width_px, &text);
        Self {
            cache_key,
            font_family,
            weight,
            line_height_hundredths: (line_height.max(0.0) * 100.0).round() as u16,
            align,
            text,
        }
    }
}

#[derive(Debug, Clone)]
struct CacheEntry<K, V> {
    key: K,
    value: V,
}

/// Bounded 16-entry LRU cache backed by inline `SmallVec` storage.
#[derive(Debug, Clone)]
pub struct BoundedLayoutCache<K, V> {
    entries: SmallVec<[CacheEntry<K, V>; LYRIC_LAYOUT_CACHE_LIMIT]>,
}

impl<K, V> Default for BoundedLayoutCache<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K, V> BoundedLayoutCache<K, V> {
    pub fn new() -> Self {
        Self {
            entries: SmallVec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn contains_key(&self, key: &K) -> bool
    where
        K: PartialEq,
    {
        self.entries.iter().any(|e| &e.key == key)
    }

    pub fn get_or_insert_with(&mut self, key: K, build: impl FnOnce(&K) -> V) -> &V
    where
        K: PartialEq,
    {
        if let Some(pos) = self.entries.iter().position(|e| e.key == key) {
            if pos > 0 {
                self.entries[0..=pos].rotate_right(1);
            }
            return &self.entries[0].value;
        }
        let value = build(&key);
        if self.entries.len() == LYRIC_LAYOUT_CACHE_LIMIT {
            self.entries.pop();
        }
        self.entries.insert(0, CacheEntry { key, value });
        &self.entries[0].value
    }
}

/// Key for caching word-level shaped geometry without including playback position or colors.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WordPartitionKey {
    pub layout_key: LayoutCacheKey,
    pub single_line: bool,
    pub word_lengths: SmallVec<[u16; 16]>,
}

impl WordPartitionKey {
    pub fn from_words<'a>(
        words: impl IntoIterator<Item = &'a str>,
        font_family: &str,
        font_size: f32,
        dpi: u32,
        max_width_px: u32,
        single_line: bool,
    ) -> Self {
        let mut combined = String::new();
        let mut word_lengths = SmallVec::new();
        for w in words {
            combined.push_str(w);
            word_lengths.push(w.len().min(u16::MAX as usize) as u16);
        }
        let layout_key =
            make_layout_cache_key(font_family, font_size, dpi, max_width_px, &combined);
        Self {
            layout_key,
            single_line,
            word_lengths,
        }
    }
}

/// Fingerprint of a published `Vec<LyricLine>` slice so language/translation policies
/// re-evaluate whenever a new publication replaces the old one, even if length is identical.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct PublicationFingerprint {
    count: usize,
    first_at_ms: u64,
    first_text_hash: u64,
    last_text_hash: u64,
}

impl PublicationFingerprint {
    fn from_lines(lines: &[LyricLine]) -> Option<Self> {
        let first = lines.first()?;
        let last = lines.last()?;
        Some(Self {
            count: lines.len(),
            first_at_ms: first.at_ms,
            first_text_hash: stable_hash64(&first.text),
            last_text_hash: stable_hash64(&last.text),
        })
    }
}

/// Caches detected original lyric language (`"ja"` or `""`) per lyric publication.
#[derive(Debug, Clone, Default)]
pub struct LyricLanguageCache {
    pub_id: Option<PublicationFingerprint>,
    lang: &'static str,
}

impl LyricLanguageCache {
    pub fn get(&mut self, lines: &[LyricLine]) -> &'static str {
        let fp = PublicationFingerprint::from_lines(lines);
        if fp != self.pub_id {
            self.pub_id = fp;
            self.lang = original_lyrics_language(lines);
        }
        self.lang
    }

    pub fn cached_lang(&self) -> &'static str {
        self.lang
    }
}

/// Caches per-publication translation display policy and language.
#[derive(Debug, Clone, Default)]
pub struct LyricTranslationPolicyCache {
    pub_id: Option<PublicationFingerprint>,
    value: bool,
    lang: &'static str,
}

impl LyricTranslationPolicyCache {
    pub fn get(&mut self, lines: &[LyricLine], policy: fn(&[LyricLine]) -> bool) -> bool {
        let fp = PublicationFingerprint::from_lines(lines);
        if fp != self.pub_id {
            self.pub_id = fp;
            self.value = policy(lines);
            self.lang = original_lyrics_language(lines);
        } else if lines.is_empty() {
            return policy(lines);
        }
        self.value
    }

    pub fn lang(&self) -> &'static str {
        self.lang
    }
}

/// Normalizes multi-line or tabbed lyric text into a single taskbar line (`taskbarLyricSingleLine`).
pub fn taskbar_single_line(text: &str) -> String {
    if !text.contains(['\r', '\n', '\t']) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push(' ');
            }
            '\n' | '\t' => out.push(' '),
            _ => out.push(ch),
        }
    }
    out
}

/// Computes horizontal scroll offset so the sung word stays inside the viewport.
pub fn taskbar_lyric_offset(width: f32, available: f32, progress_x: f32) -> f32 {
    if width <= available {
        return 0.0;
    }
    -((progress_x - available * 0.55)
        .max(0.0)
        .min(width - available))
}

/// Computes draw X position for left- or right-aligned taskbar lyrics.
pub fn taskbar_lyric_draw_x(
    x: f32,
    available: f32,
    width: f32,
    progress_x: f32,
    right_aligned: bool,
) -> f32 {
    if width <= available {
        if right_aligned {
            return x + available - width;
        }
        return x;
    }
    x + taskbar_lyric_offset(width, available, progress_x)
}

/// Counts non-credit sung lines, used to inspect lyrics density without re-scanning.
pub fn sung_line_count(lines: &[LyricLine]) -> usize {
    lines.iter().filter(|l| !is_credit(&l.text)).count()
}
