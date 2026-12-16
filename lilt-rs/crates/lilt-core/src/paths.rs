use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::{LiltError, Result};
use crate::settings::Settings;

pub const APP_NAME: &str = "Lilt";
pub const LEGACY_APP_NAME: &str = "MyGo QQ 音乐";

static PROBE_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Standard user-data, cache, and log directories matching Go v0.7.0 (`mygo.App.Path`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub user_data_dir: PathBuf,
    pub default_cache_dir: PathBuf,
    pub logs_dir: PathBuf,
}

impl AppPaths {
    /// Resolves platform standard directories for `Lilt`.
    pub fn resolve() -> Result<Self> {
        let config_root = dirs::config_dir().ok_or_else(|| {
            LiltError::Other("unable to resolve platform user config directory".into())
        })?;
        let cache_root = dirs::cache_dir().ok_or_else(|| {
            LiltError::Other("unable to resolve platform cache directory".into())
        })?;
        Ok(Self::with_roots(
            config_root.join(APP_NAME),
            cache_root.join(APP_NAME),
        ))
    }

    /// Creates an `AppPaths` rooted at explicit `user_data_dir` and `default_cache_dir`.
    pub fn with_roots(user_data_dir: PathBuf, default_cache_dir: PathBuf) -> Self {
        let logs_dir = user_data_dir.join("logs");
        Self {
            user_data_dir,
            default_cache_dir,
            logs_dir,
        }
    }

    pub fn settings_path(&self) -> PathBuf {
        self.user_data_dir.join("settings.json")
    }

    pub fn session_path(&self) -> PathBuf {
        self.user_data_dir.join("session.json")
    }

    pub fn window_state_path(&self) -> PathBuf {
        self.user_data_dir.join("window-state.json")
    }

    pub fn updater_legacy_path(&self) -> PathBuf {
        self.user_data_dir.join("updater.json")
    }

    /// Resolves the song cache directory from `settings` (`newSongCache` in Go).
    ///
    /// When `settings.cache_dir` is non-empty, songs live in `<cache_dir>/Lilt/songs`.
    /// Otherwise they live in `<default_cache_dir>/songs`.
    pub fn song_cache_dir(&self, settings: &Settings) -> PathBuf {
        if !settings.cache_dir.trim().is_empty() {
            PathBuf::from(settings.cache_dir.trim())
                .join(APP_NAME)
                .join("songs")
        } else {
            self.default_cache_dir.join("songs")
        }
    }

    /// Migrates legacy `"MyGo QQ 音乐"` directories to `"Lilt"` when the target
    /// directory is missing or empty, matching Go `moveOldData` / `moveDir`.
    pub fn migrate_legacy_data_dirs(&self) {
        for target in [&self.user_data_dir, &self.default_cache_dir] {
            if let Some(parent) = target.parent() {
                let legacy = parent.join(LEGACY_APP_NAME);
                move_legacy_dir(&legacy, target);
            }
        }
    }
}

fn move_legacy_dir(old: &Path, target: &Path) {
    if old == target || !old.is_dir() {
        return;
    }
    if target.exists() {
        let is_empty = fs::read_dir(target)
            .map(|mut it| it.next().is_none())
            .unwrap_or(false);
        if !is_empty {
            return;
        }
        if fs::remove_dir(target).is_err() {
            return;
        }
    }
    if fs::rename(old, target).is_err() {
        let _ = fs::create_dir_all(target);
    }
}

/// Verifies `dir` can be created and written to, matching `prepareSongCache` in Go.
pub fn validate_writable_cache_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    let seq = PROBE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let probe = dir.join(format!(".write-check-{}-{seq}", std::process::id()));
    let write_res = (|| -> std::io::Result<()> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)?;
        f.write_all(b"")?;
        f.flush()?;
        Ok(())
    })();
    let remove_res = fs::remove_file(&probe);
    write_res?;
    if probe.exists() {
        remove_res?;
    }
    Ok(())
}
