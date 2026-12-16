use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use chrono::{DateTime, Datelike, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::atomic::write_json_atomic;
use crate::error::Result;
use crate::models::deserialize_null_default;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VolumeBalanceMode {
    Off,
    Quiet,
    Standard,
    High,
}

impl VolumeBalanceMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Quiet => "quiet",
            Self::Standard => "standard",
            Self::High => "high",
        }
    }

    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s {
            "off" => Some(Self::Off),
            "quiet" => Some(Self::Quiet),
            "standard" => Some(Self::Standard),
            "high" => Some(Self::High),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProgressEffect {
    Standard,
    Smoke,
    Squiggly,
}

impl ProgressEffect {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Smoke => "smoke",
            Self::Squiggly => "squiggly",
        }
    }

    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s {
            "standard" => Some(Self::Standard),
            "smoke" => Some(Self::Smoke),
            "squiggly" => Some(Self::Squiggly),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackdropStyle {
    Frosted,
    Flow,
    Fog,
}

impl BackdropStyle {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Frosted => "frosted",
            Self::Flow => "flow",
            Self::Fog => "fog",
        }
    }

    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s {
            "frosted" => Some(Self::Frosted),
            "flow" => Some(Self::Flow),
            "fog" => Some(Self::Fog),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LyricsMode {
    Desktop,
    Taskbar,
}

impl LyricsMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Taskbar => "taskbar",
        }
    }

    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s {
            "desktop" => Some(Self::Desktop),
            "taskbar" => Some(Self::Taskbar),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppearanceMode {
    Light,
    Dark,
    System,
}

impl AppearanceMode {
    pub fn from_str_lossy(s: &str) -> Self {
        match s {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }
}

fn default_true() -> bool {
    true
}
fn default_quality() -> String {
    "exhigh".to_string()
}
fn default_appearance() -> String {
    "system".to_string()
}
fn default_sidebar_material() -> String {
    "acrylic".to_string()
}
fn default_volume() -> f64 {
    0.8
}
fn default_app_icon() -> String {
    "dock-and-menubar".to_string()
}
fn default_cache_mb() -> i64 {
    2048
}

fn is_false(b: &bool) -> bool {
    !*b
}
fn is_zero_f32(v: &f32) -> bool {
    *v == 0.0
}
fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}

/// Application settings stored in `settings.json`, backward-compatible with Go v0.7.0.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(rename = "quitOnClose", default)]
    pub quit_on_close: bool,
    #[serde(rename = "notch", default)]
    pub notch: bool,
    #[serde(rename = "desktopLyrics", default)]
    pub desktop_lyrics: bool,
    #[serde(rename = "desktopLyricsLocked", default)]
    pub desktop_lyrics_locked: bool,
    #[serde(
        rename = "desktopLyricsFontSize",
        default,
        skip_serializing_if = "is_zero_f32"
    )]
    pub desktop_lyrics_font_size: f32,
    #[serde(
        rename = "desktopLyricsDoubleLine",
        default,
        skip_serializing_if = "is_false"
    )]
    pub desktop_lyrics_double_line: bool,
    #[serde(
        rename = "desktopLyricsColor",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub desktop_lyrics_color: String,
    #[serde(rename = "taskbarLyrics", default, skip_serializing_if = "is_false")]
    pub taskbar_lyrics: bool,
    #[serde(
        rename = "taskbarLyricsHideCover",
        default,
        skip_serializing_if = "is_false"
    )]
    pub taskbar_lyrics_hide_cover: bool,
    #[serde(
        rename = "taskbarLyricsMaterial",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub taskbar_lyrics_material: String,
    #[serde(
        rename = "lyricsMode",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub lyrics_mode: String,
    #[serde(rename = "notchActivity", default = "default_true")]
    pub notch_activity: bool,
    #[serde(rename = "notchVirtual", default)]
    pub notch_virtual: bool,
    #[serde(rename = "notchGreeted", default)]
    pub notch_greeted: bool,
    #[serde(rename = "quality", default = "default_quality")]
    pub quality: String,
    #[serde(rename = "appearance", default = "default_appearance")]
    pub appearance: String,
    #[serde(
        rename = "sidebarMaterial",
        default = "default_sidebar_material",
        skip_serializing_if = "String::is_empty"
    )]
    pub sidebar_material: String,
    #[serde(rename = "smoke", default)]
    pub smoke: bool,
    #[serde(
        rename = "progressEffect",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub progress_effect: String,
    #[serde(rename = "lyricsStage", default)]
    pub lyrics_stage: bool,
    #[serde(
        rename = "lyricsFontSize",
        default,
        skip_serializing_if = "is_zero_f64"
    )]
    pub lyrics_font_size: f64,
    #[serde(
        rename = "lyricsFont",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub lyrics_font: String,
    #[serde(
        rename = "stageStyle",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub stage_style: String,
    #[serde(rename = "stageSparks", default, skip_serializing_if = "is_false")]
    pub stage_sparks: bool,
    #[serde(rename = "volume", default = "default_volume")]
    pub volume: f64,
    #[serde(rename = "playbackFade", default = "default_true")]
    pub playback_fade: bool,
    /// Legacy volume-balance switch (`"volumeBalance"` in Go JSON).
    #[serde(rename = "volumeBalance", default = "default_true")]
    pub normalize: bool,
    #[serde(
        rename = "volumeBalanceMode",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub volume_balance_mode: String,
    /// Legacy backdrop switch (`"fog"` in Go JSON).
    #[serde(rename = "fog", default)]
    pub fog: bool,
    #[serde(
        rename = "backdropStyle",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub backdrop_style: String,
    #[serde(rename = "appIcon", default = "default_app_icon")]
    pub app_icon: String,
    #[serde(rename = "cacheMB", default = "default_cache_mb")]
    pub cache_mb: i64,
    #[serde(rename = "cacheDir", default, skip_serializing_if = "String::is_empty")]
    pub cache_dir: String,
    #[serde(
        rename = "pendingCacheDir",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub pending_cache_dir: Option<String>,
    #[serde(
        rename = "searchHistory",
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "deserialize_null_default"
    )]
    pub search_history: Vec<String>,
    #[serde(
        rename = "autoCheckUpdates",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub auto_check_updates: Option<bool>,
    #[serde(
        rename = "lastUpdateCheck",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub last_update_check: Option<DateTime<Utc>>,
    /// Preserves any unknown JSON keys across saves.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            quit_on_close: false,
            notch: false,
            desktop_lyrics: false,
            desktop_lyrics_locked: false,
            desktop_lyrics_font_size: 0.0,
            desktop_lyrics_double_line: false,
            desktop_lyrics_color: String::new(),
            taskbar_lyrics: false,
            taskbar_lyrics_hide_cover: false,
            taskbar_lyrics_material: String::new(),
            lyrics_mode: String::new(),
            notch_activity: true,
            notch_virtual: false,
            notch_greeted: false,
            quality: default_quality(),
            appearance: default_appearance(),
            sidebar_material: default_sidebar_material(),
            smoke: false,
            progress_effect: String::new(),
            lyrics_stage: false,
            lyrics_font_size: 0.0,
            lyrics_font: String::new(),
            stage_style: String::new(),
            stage_sparks: false,
            volume: default_volume(),
            playback_fade: true,
            normalize: true,
            volume_balance_mode: String::new(),
            fog: false,
            backdrop_style: String::new(),
            app_icon: default_app_icon(),
            cache_mb: default_cache_mb(),
            cache_dir: String::new(),
            pending_cache_dir: None,
            search_history: Vec::new(),
            auto_check_updates: None,
            last_update_check: None,
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Deserialize)]
struct LegacyUpdaterJson {
    #[serde(rename = "automaticChecks")]
    automatic_checks: Option<bool>,
    #[serde(rename = "lastCheck")]
    last_check: Option<DateTime<Utc>>,
}

fn is_zero_timestamp(dt: Option<DateTime<Utc>>) -> bool {
    match dt {
        None => true,
        Some(t) => t.year() <= 1,
    }
}

impl Settings {
    pub fn auto_check_updates_enabled(&self) -> bool {
        self.auto_check_updates.unwrap_or(true)
    }

    pub fn effective_volume_balance(&self) -> VolumeBalanceMode {
        if let Some(mode) = VolumeBalanceMode::from_str_opt(&self.volume_balance_mode) {
            return mode;
        }
        if self.normalize {
            VolumeBalanceMode::Standard
        } else {
            VolumeBalanceMode::Off
        }
    }

    pub fn set_volume_balance(&mut self, mode: VolumeBalanceMode) {
        self.volume_balance_mode = mode.as_str().to_string();
        self.normalize = mode != VolumeBalanceMode::Off;
    }

    pub fn effective_progress_effect(&self) -> ProgressEffect {
        if let Some(effect) = ProgressEffect::from_str_opt(&self.progress_effect) {
            return effect;
        }
        if self.smoke {
            ProgressEffect::Smoke
        } else {
            ProgressEffect::Standard
        }
    }

    pub fn set_progress_effect(&mut self, effect: ProgressEffect) {
        self.progress_effect = effect.as_str().to_string();
        self.smoke = effect == ProgressEffect::Smoke;
    }

    pub fn effective_backdrop_style(&self) -> BackdropStyle {
        if let Some(style) = BackdropStyle::from_str_opt(&self.backdrop_style) {
            return style;
        }
        if self.fog {
            BackdropStyle::Fog
        } else {
            BackdropStyle::Frosted
        }
    }

    pub fn set_backdrop_style(&mut self, style: BackdropStyle) {
        self.backdrop_style = style.as_str().to_string();
        self.fog = style == BackdropStyle::Fog;
    }

    pub fn effective_appearance(&self) -> AppearanceMode {
        AppearanceMode::from_str_lossy(&self.appearance)
    }

    pub fn effective_lyrics_mode(&self) -> LyricsMode {
        if self.lyrics_mode == "taskbar"
            || (self.lyrics_mode.is_empty() && self.taskbar_lyrics)
        {
            LyricsMode::Taskbar
        } else {
            LyricsMode::Desktop
        }
    }

    pub fn lyrics_enabled(&self) -> bool {
        self.desktop_lyrics || self.taskbar_lyrics
    }

    /// Migrates independent lyrics switches to a single supported location (`lyrics_mode.go`).
    pub fn normalize_lyrics(&mut self) {
        let enabled = self.lyrics_enabled();
        let mode = self.effective_lyrics_mode();
        self.lyrics_mode = mode.as_str().to_string();
        self.desktop_lyrics = enabled && mode == LyricsMode::Desktop;
        self.taskbar_lyrics = enabled && mode == LyricsMode::Taskbar;
        if is_zero_timestamp(self.last_update_check) {
            self.last_update_check = None;
        }
    }

    /// Loads settings from `path` (falling back to defaults if missing or invalid),
    /// merges legacy `updater.json` in the same directory, and normalizes lyrics flags.
    pub fn load_from_file(path: &Path) -> Result<Self> {
        let mut settings = match fs::read(path) {
            Ok(bytes) => serde_json::from_slice::<Self>(&bytes).unwrap_or_default(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(err) => return Err(err.into()),
        };
        if let Some(dir) = path.parent() {
            settings.read_legacy_update_settings(&dir.join("updater.json"));
        }
        settings.normalize_lyrics();
        Ok(settings)
    }

    /// Reads legacy `updater.json` (`automaticChecks` / `lastCheck`) when unset in `settings.json`.
    pub fn read_legacy_update_settings(&mut self, updater_path: &Path) {
        if self.auto_check_updates.is_some() && !is_zero_timestamp(self.last_update_check) {
            return;
        }
        let Ok(bytes) = fs::read(updater_path) else {
            return;
        };
        let Ok(legacy) = serde_json::from_slice::<LegacyUpdaterJson>(&bytes) else {
            return;
        };
        if self.auto_check_updates.is_none() {
            self.auto_check_updates = legacy.automatic_checks;
        }
        if is_zero_timestamp(self.last_update_check) && !is_zero_timestamp(legacy.last_check) {
            self.last_update_check = legacy.last_check;
        }
    }

    /// Atomically saves settings to `path`.
    pub fn save_to_file(&self, path: &Path) -> Result<()> {
        write_json_atomic(path, self)
    }
}
