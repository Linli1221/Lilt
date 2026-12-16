use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui::Context;
use lilt_core::{
    AppPaths, AppearanceMode, AudioEngine, BackdropStyle, LyricsMode, LyricsOverlayBridge,
    ProgressEffect, Settings, UpdateProgress, UpdateRelease, UpdateState, UpdaterService,
    VolumeBalanceMode,
};

use crate::state::app_model::spawn_tokio;
use crate::theme::{
    Palette, ThemeWatcherGuard, read_windows_apps_use_dark_theme, resolve_dark_theme,
    spawn_windows_theme_watcher,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CacheMigrationPhase {
    #[default]
    Idle,
    Preparing,
    Copying,
    Done,
}

#[derive(Debug, Clone, Default)]
pub struct CacheMigrationState {
    pub phase: CacheMigrationPhase,
    pub moving: bool,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub target_dir: String,
    pub epoch: u64,
}

pub struct SettingsEntity {
    pub settings: Settings,
    pub paths: AppPaths,
    audio: Arc<dyn AudioEngine>,
    lyrics_overlay: Option<Arc<dyn LyricsOverlayBridge>>,
    updater: Option<Arc<dyn UpdaterService>>,

    pub system_dark: bool,
    pub cache_used_bytes: Option<u64>,
    pub cache_dir_error: Option<String>,
    pub migration: CacheMigrationState,

    pub update_state: UpdateState,
    pub update_release: Option<UpdateRelease>,
    pub update_progress: UpdateProgress,
    pub update_error: Option<String>,

    _theme_watcher: Option<ThemeWatcherGuard>,
}

impl SettingsEntity {
    pub fn new(
        settings: Settings,
        paths: AppPaths,
        audio: Arc<dyn AudioEngine>,
        lyrics_overlay: Option<Arc<dyn LyricsOverlayBridge>>,
        updater: Option<Arc<dyn UpdaterService>>,
    ) -> Self {
        let system_dark = read_windows_apps_use_dark_theme();
        Self {
            settings,
            paths,
            audio,
            lyrics_overlay,
            updater,
            system_dark,
            cache_used_bytes: None,
            cache_dir_error: None,
            migration: CacheMigrationState::default(),
            update_state: UpdateState::Idle,
            update_release: None,
            update_progress: UpdateProgress::default(),
            update_error: None,
            _theme_watcher: None,
        }
    }

    pub fn start_watching_system_theme(&mut self, cx: &mut Context<Self>) {
        let (tx, rx) = async_channel::unbounded::<bool>();
        let guard = spawn_windows_theme_watcher(Arc::new(move |is_dark| {
            let _ = tx.try_send(is_dark);
        }));
        self._theme_watcher = Some(guard);

        cx.spawn(async move |this, cx| {
            while let Ok(is_dark) = rx.recv().await {
                let Ok(_) = this.update(cx, |s, cx| {
                    if s.system_dark != is_dark {
                        s.system_dark = is_dark;
                        if let Some(ref bridge) = s.lyrics_overlay {
                            let _ = bridge.set_dark_mode(s.is_dark());
                        }
                        cx.notify();
                    }
                }) else {
                    break;
                };
            }
        })
        .detach();
    }

    pub fn is_dark(&self) -> bool {
        resolve_dark_theme(self.settings.effective_appearance(), self.system_dark)
    }

    pub fn palette(&self) -> Palette {
        Palette::for_dark(self.is_dark())
    }

    pub fn save(&self) {
        let _ = self.settings.save_to_file(&self.paths.settings_path());
    }

    pub fn set_appearance(&mut self, mode: AppearanceMode, cx: &mut Context<Self>) {
        self.settings.appearance = match mode {
            AppearanceMode::Light => "light",
            AppearanceMode::Dark => "dark",
            AppearanceMode::System => "system",
        }
        .to_string();
        self.save();
        if let Some(ref bridge) = self.lyrics_overlay {
            let _ = bridge.set_dark_mode(self.is_dark());
        }
        cx.notify();
    }

    pub fn set_sidebar_material(&mut self, mat: &str, cx: &mut Context<Self>) {
        self.settings.sidebar_material = mat.to_string();
        self.save();
        cx.notify();
    }

    pub fn set_quit_on_close(&mut self, quit_on_close: bool, cx: &mut Context<Self>) {
        self.settings.quit_on_close = quit_on_close;
        self.save();
        cx.notify();
    }

    pub fn set_quality(&mut self, quality: &str, cx: &mut Context<Self>) {
        self.settings.quality = quality.to_string();
        self.audio.set_quality(quality.to_string());
        self.save();
        cx.notify();
    }

    pub fn set_volume_balance(&mut self, mode: VolumeBalanceMode, cx: &mut Context<Self>) {
        self.settings.set_volume_balance(mode);
        self.audio.set_volume_balance(mode);
        self.save();
        cx.notify();
    }

    pub fn set_playback_fade(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.settings.playback_fade = enabled;
        self.audio.set_playback_fade(enabled);
        self.save();
        cx.notify();
    }

    pub fn set_progress_effect(&mut self, effect: ProgressEffect, cx: &mut Context<Self>) {
        self.settings.set_progress_effect(effect);
        self.save();
        cx.notify();
    }

    pub fn set_backdrop_style(&mut self, style: BackdropStyle, cx: &mut Context<Self>) {
        self.settings.set_backdrop_style(style);
        self.save();
        cx.notify();
    }

    pub fn set_stage_style(&mut self, style: &str, cx: &mut Context<Self>) {
        if self.settings.stage_style != style {
            self.settings.stage_style = style.to_string();
            self.save();
            cx.notify();
        }
    }

    pub fn set_stage_sparks(&mut self, sparks: bool, cx: &mut Context<Self>) {
        if self.settings.stage_sparks != sparks {
            self.settings.stage_sparks = sparks;
            self.save();
            cx.notify();
        }
    }

    pub fn set_lyrics_font_size(&mut self, size: f64, cx: &mut Context<Self>) {
        let clamped = size.clamp(16.0, 56.0);
        if (self.settings.lyrics_font_size - clamped).abs() > 0.01 {
            self.settings.lyrics_font_size = clamped;
            self.save();
            cx.notify();
        }
    }

    pub fn set_lyrics_mode(&mut self, mode: LyricsMode, cx: &mut Context<Self>) {
        let was_enabled = self.settings.lyrics_enabled();
        self.settings.lyrics_mode = mode.as_str().to_string();
        self.settings.desktop_lyrics = was_enabled && mode == LyricsMode::Desktop;
        self.settings.taskbar_lyrics = was_enabled && mode == LyricsMode::Taskbar;
        self.sync_lyrics_bridge();
        self.save();
        cx.notify();
    }

    pub fn toggle_lyrics_enabled(&mut self, cx: &mut Context<Self>) {
        let enable = !self.settings.lyrics_enabled();
        let mode = self.settings.effective_lyrics_mode();
        self.settings.desktop_lyrics = enable && mode == LyricsMode::Desktop;
        self.settings.taskbar_lyrics = enable && mode == LyricsMode::Taskbar;
        self.sync_lyrics_bridge();
        self.save();
        cx.notify();
    }

    pub fn toggle_desktop_lyrics_locked(&mut self, cx: &mut Context<Self>) {
        let next = !self.settings.desktop_lyrics_locked;
        self.settings.desktop_lyrics_locked = next;
        if let Some(ref bridge) = self.lyrics_overlay {
            let _ = bridge.set_desktop_locked(next);
        }
        self.save();
        cx.notify();
    }

    pub fn set_desktop_lyrics_double_line(&mut self, double: bool, cx: &mut Context<Self>) {
        self.settings.desktop_lyrics_double_line = double;
        self.sync_lyrics_bridge();
        self.save();
        cx.notify();
    }

    pub fn set_desktop_lyrics_color(&mut self, color: String, cx: &mut Context<Self>) {
        self.settings.desktop_lyrics_color = color;
        self.sync_lyrics_bridge();
        self.save();
        cx.notify();
    }

    pub fn set_taskbar_lyrics_material(&mut self, material: String, cx: &mut Context<Self>) {
        self.settings.taskbar_lyrics_material = material;
        self.sync_lyrics_bridge();
        self.save();
        cx.notify();
    }

    pub fn set_taskbar_lyrics_hide_cover(&mut self, hide: bool, cx: &mut Context<Self>) {
        self.settings.taskbar_lyrics_hide_cover = hide;
        self.sync_lyrics_bridge();
        self.save();
        cx.notify();
    }

    pub fn set_lyrics_font(&mut self, font: String, cx: &mut Context<Self>) {
        self.settings.lyrics_font = font;
        self.sync_lyrics_bridge();
        self.save();
        cx.notify();
    }

    fn sync_lyrics_bridge(&self) {
        if let Some(ref bridge) = self.lyrics_overlay {
            let _ = bridge.sync_settings(&self.settings);
        }
    }

    pub fn set_cache_limit_mb(&mut self, mb: i64, cx: &mut Context<Self>) {
        self.settings.cache_mb = mb;
        let bytes = (mb.max(0) as u64) << 20;
        self.audio.set_cache_limit_bytes(bytes);
        self.save();
        self.measure_cache(cx);
        cx.notify();
    }

    pub fn remember_search(&mut self, query: &str) {
        let q = query.trim();
        if q.is_empty() {
            return;
        }
        let mut history = vec![q.to_string()];
        for item in &self.settings.search_history {
            if item != q && history.len() < 50 {
                history.push(item.clone());
            }
        }
        self.settings.search_history = history;
        self.save();
    }

    pub fn remove_search_history_at(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx < self.settings.search_history.len() {
            self.settings.search_history.remove(idx);
            self.save();
            cx.notify();
        }
    }

    pub fn clear_search_history(&mut self, cx: &mut Context<Self>) {
        self.settings.search_history.clear();
        self.save();
        cx.notify();
    }

    pub fn measure_cache(&mut self, cx: &mut Context<Self>) {
        let dir = self.paths.song_cache_dir(&self.settings);
        let rx = spawn_tokio(async move {
            tokio::task::spawn_blocking(move || dir_size_bytes(&dir))
                .await
                .unwrap_or(0)
        });
        cx.spawn(async move |this, cx| {
            if let Ok(bytes) = rx.recv().await {
                let _ = this.update(cx, |s, cx| {
                    s.cache_used_bytes = Some(bytes);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn clear_cache(&mut self, cx: &mut Context<Self>) {
        if self.migration.moving {
            return;
        }
        let dir = self.paths.song_cache_dir(&self.settings);
        self.cache_used_bytes = Some(0);
        cx.notify();
        let rx = spawn_tokio(async move {
            let _ = tokio::task::spawn_blocking(move || {
                if dir.exists() {
                    let _ = std::fs::remove_dir_all(&dir);
                    let _ = std::fs::create_dir_all(&dir);
                }
            })
            .await;
        });
        cx.spawn(async move |this, cx| {
            let _ = rx.recv().await;
            let _ = this.update(cx, |s, cx| {
                s.measure_cache(cx);
            });
        })
        .detach();
    }

    pub fn begin_cache_migration(&mut self, new_root: String, cx: &mut Context<Self>) {
        if self.migration.moving {
            return;
        }
        let mut next_settings = self.settings.clone();
        next_settings.cache_dir = new_root.clone();
        let target_dir = self.paths.song_cache_dir(&next_settings);
        if let Err(e) = lilt_core::paths::validate_writable_cache_dir(&target_dir) {
            self.cache_dir_error = Some(format!("此目录不可写: {e}"));
            cx.notify();
            return;
        }

        let source_dir = self.paths.song_cache_dir(&self.settings);
        if source_dir == target_dir {
            self.cache_dir_error = None;
            return;
        }

        self.cache_dir_error = None;
        self.migration.epoch += 1;
        let epoch = self.migration.epoch;
        self.migration.moving = true;
        self.migration.phase = CacheMigrationPhase::Preparing;
        self.migration.done_bytes = 0;
        self.migration.total_bytes = dir_size_bytes(&source_dir);
        self.migration.target_dir = target_dir.to_string_lossy().to_string();
        cx.notify();

        let audio = Arc::clone(&self.audio);
        let target_clone = target_dir.clone();
        let rx = spawn_tokio(async move {
            let _ = audio.suspend_for_cache_move().await;
            let copy_res = tokio::task::spawn_blocking(move || copy_dir_all(&source_dir, &target_clone))
                .await
                .unwrap_or_else(|e| Err(std::io::Error::other(e)));
            let _ = audio.resume_after_cache_move(&target_dir).await;
            copy_res
        });

        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.recv().await else {
                return;
            };
            let _ = this.update(cx, |s, cx| {
                if s.migration.epoch != epoch {
                    return;
                }
                s.migration.moving = false;
                match res {
                    Ok(copied) => {
                        s.settings.cache_dir = new_root;
                        s.settings.pending_cache_dir = None;
                        s.save();
                        s.migration.phase = CacheMigrationPhase::Done;
                        s.migration.done_bytes = copied;
                        s.migration.total_bytes = copied;
                        s.measure_cache(cx);
                        let rx_done = spawn_tokio(async move {
                            tokio::time::sleep(Duration::from_millis(1800)).await;
                        });
                        cx.spawn(async move |this, cx| {
                            let _ = rx_done.recv().await;
                            let _ = this.update(cx, |s, cx| {
                                if s.migration.epoch == epoch {
                                    s.migration.phase = CacheMigrationPhase::Idle;
                                    s.migration.target_dir.clear();
                                    cx.notify();
                                }
                            });
                        })
                        .detach();
                    }
                    Err(e) => {
                        s.migration.phase = CacheMigrationPhase::Idle;
                        s.cache_dir_error = Some(format!("缓存迁移失败: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn check_updates(&mut self, cx: &mut Context<Self>) {
        let Some(ref updater) = self.updater else {
            return;
        };
        if !updater.enabled() {
            return;
        }
        let updater = Arc::clone(updater);
        self.settings.last_update_check = Some(chrono::Utc::now());
        self.save();
        let rx = spawn_tokio(async move { updater.check().await });
        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.recv().await {
                let _ = this.update(cx, |s, cx| {
                    match res {
                        Ok(Some(rel)) => {
                            s.update_release = Some(rel);
                            s.update_state = UpdateState::Available;
                            s.update_error = None;
                        }
                        Ok(None) => {
                            s.update_state = UpdateState::Idle;
                            s.update_error = None;
                        }
                        Err(e) => {
                            s.update_state = UpdateState::Failed;
                            s.update_error = Some(e.to_string());
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

fn dir_size_bytes(dir: &PathBuf) -> u64 {
    let mut total = 0u64;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            total += dir_size_bytes(&path);
        } else if let Ok(meta) = entry.metadata() {
            total += meta.len();
        }
    }
    total
}

fn copy_dir_all(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<u64> {
    std::fs::create_dir_all(dst)?;
    if !src.exists() {
        return Ok(0);
    }
    let mut total = 0u64;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let dst_path = dst.join(entry.file_name());
        if ty.is_dir() {
            total += copy_dir_all(&entry.path(), &dst_path)?;
        } else {
            total += std::fs::copy(entry.path(), dst_path)?;
        }
    }
    Ok(total)
}
