pub mod atomic;
pub mod cache;
pub mod error;
pub mod mocks;
pub mod models;
pub mod paths;
pub mod settings;
pub mod traits;
pub mod window_state;

pub use error::{LiltError, Result};
pub use models::*;
pub use paths::AppPaths;
pub use settings::{
    AppearanceMode, BackdropStyle, LyricsMode, ProgressEffect, Settings, VolumeBalanceMode,
};
pub use traits::{
    AudioEngine, LyricsOverlayBridge, MusicApi, RadioFeedFn, UpdaterService, WinShellBridge,
};
pub use window_state::{load_window_states, migrate_window_states, save_window_states, WindowState};

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;

    use chrono::{TimeZone, Utc};
    use tempfile::tempdir;

    use super::*;
    use crate::atomic::{long_path, write_atomic};
    use crate::cache::{
        load_cached_playlist, load_home_catalog, load_home_feed, save_cached_playlist,
        save_home_catalog, save_home_feed, CachedChart, CachedHomeCatalog, CachedHomeFeed,
        CachedPlaylist, PageCacheLru,
    };

    #[test]
    fn settings_defaults_and_legacy_volume_balance_migration() {
        let def = Settings::default();
        assert_eq!(def.quality, "exhigh");
        assert_eq!(def.appearance, "system");
        assert_eq!(def.sidebar_material, "acrylic");
        assert!((def.volume - 0.8).abs() < f64::EPSILON);
        assert!(def.playback_fade);
        assert!(def.normalize);
        assert_eq!(def.cache_mb, 2048);
        assert!(def.auto_check_updates_enabled());

        let s_true: Settings = serde_json::from_str(r#"{"volumeBalance":true}"#).unwrap();
        assert_eq!(s_true.effective_volume_balance(), VolumeBalanceMode::Standard);

        let s_false: Settings = serde_json::from_str(r#"{"volumeBalance":false}"#).unwrap();
        assert_eq!(s_false.effective_volume_balance(), VolumeBalanceMode::Off);

        let mut s_set = Settings::default();
        s_set.set_volume_balance(VolumeBalanceMode::High);
        assert_eq!(s_set.effective_volume_balance(), VolumeBalanceMode::High);
        assert!(s_set.normalize);
        s_set.set_volume_balance(VolumeBalanceMode::Off);
        assert!(!s_set.normalize);
    }

    #[test]
    fn settings_legacy_progress_backdrop_lyrics_and_updater_json() {
        let dir = tempdir().unwrap();
        let settings_path = dir.path().join("settings.json");
        let updater_path = dir.path().join("updater.json");

        fs::write(
            &settings_path,
            r#"{
                "smoke": true,
                "fog": true,
                "taskbarLyrics": true,
                "lastUpdateCheck": "0001-01-01T00:00:00Z",
                "unknownSetting": 42
            }"#,
        )
        .unwrap();
        fs::write(
            &updater_path,
            r#"{
                "automaticChecks": false,
                "lastCheck": "2026-05-01T12:00:00Z"
            }"#,
        )
        .unwrap();

        let loaded = Settings::load_from_file(&settings_path).unwrap();
        assert_eq!(loaded.effective_progress_effect(), ProgressEffect::Smoke);
        assert_eq!(loaded.effective_backdrop_style(), BackdropStyle::Fog);
        assert_eq!(loaded.effective_lyrics_mode(), LyricsMode::Taskbar);
        assert!(loaded.taskbar_lyrics);
        assert!(!loaded.desktop_lyrics);
        assert_eq!(loaded.auto_check_updates, Some(false));
        assert!(!loaded.auto_check_updates_enabled());
        assert_eq!(
            loaded.last_update_check,
            Some(Utc.with_ymd_and_hms(2026, 5, 1, 12, 0, 0).unwrap())
        );

        loaded.save_to_file(&settings_path).unwrap();
        let reloaded = Settings::load_from_file(&settings_path).unwrap();
        assert_eq!(reloaded.extra.get("unknownSetting").and_then(|v| v.as_i64()), Some(42));
    }

    #[test]
    fn migrate_window_states_matches_go_tests() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("window-state.json");
        let input = r#"{
            "main":{"x":2286,"y":57,"width":900,"height":600,"maximized":true,
                "windowsBounds":{"x":4000,"y":100,"width":1575,"height":1050},
                "future":{"id":9007199254740993}},
            "desktop-lyrics":{"width":600,"height":180,"pixelX":12,"pixelWidth":-1,"pixelHeight":0,
                "windowsBounds":{"X":-1250,"Y":0,"Width":900,"Height":270}},
            "other":{"width":420,"height":320,"pixelWidth":840,"pixelHeight":640,"extra":[1,2]}
        }"#;
        fs::write(&path, input).unwrap();

        assert!(migrate_window_states(&path).unwrap());
        let data = fs::read_to_string(&path).unwrap();
        assert!(!data.contains("windowsBounds"));

        let states: BTreeMap<String, WindowState> = serde_json::from_str(&data).unwrap();
        assert_eq!(
            states["main"],
            WindowState {
                x: 2286,
                y: 57,
                width: 900,
                height: 600,
                maximized: true,
                full_screen: false,
                pixel_x: 4000,
                pixel_y: 100,
                pixel_width: 1575,
                pixel_height: 1050,
            }
        );
        assert_eq!(
            states["desktop-lyrics"],
            WindowState {
                x: 0,
                y: 0,
                width: 600,
                height: 180,
                maximized: false,
                full_screen: false,
                pixel_x: -1250,
                pixel_y: 0,
                pixel_width: 900,
                pixel_height: 270,
            }
        );
        assert_eq!(
            states["other"],
            WindowState {
                x: 0,
                y: 0,
                width: 420,
                height: 320,
                maximized: false,
                full_screen: false,
                pixel_x: 0,
                pixel_y: 0,
                pixel_width: 840,
                pixel_height: 640,
            }
        );

        let raw: serde_json::Value = serde_json::from_str(&data).unwrap();
        assert_eq!(raw["main"]["future"]["id"].as_i64(), Some(9007199254740993));
        assert_eq!(raw["other"]["extra"], serde_json::json!([1, 2]));
    }

    #[test]
    fn migrate_window_states_pixel_priority_and_no_write() {
        let dir = tempdir().unwrap();

        for dims in [
            r#""pixelWidth":800,"pixelHeight":600"#,
            r#""pixelWidth":800"#,
            r#""pixelHeight":600"#,
        ] {
            let p = dir.path().join("priority.json");
            let json = format!(
                r#"{{"main":{{"windowsBounds":{{"x":1,"y":2,"width":3,"height":4}},"pixelX":12,"pixelY":34,{dims}}}}}"#
            );
            fs::write(&p, json).unwrap();
            assert!(migrate_window_states(&p).unwrap());
            let states = load_window_states(&p).unwrap();
            assert_eq!(states["main"].pixel_x, 12);
            assert_eq!(states["main"].pixel_y, 34);
        }

        let missing = dir.path().join("missing.json");
        assert!(!migrate_window_states(&missing).unwrap());
        assert!(!missing.exists());

        for untouched in [
            r#"{"main":{"pixelX":10,"pixelWidth":800,"pixelHeight":600}}"#,
            r#"{"main":{"windowsBounds":{"width":800}},"#,
            r#"{"main":{"windowsBounds":{"width":800}},"other":{"windowsBounds":{"height":"broken"}}}"#,
        ] {
            let p = dir.path().join("untouched.json");
            fs::write(&p, untouched).unwrap();
            assert!(!migrate_window_states(&p).unwrap());
            assert_eq!(fs::read_to_string(&p).unwrap(), untouched);
        }
    }

    #[test]
    fn paths_and_legacy_dir_migration() {
        let dir = tempdir().unwrap();
        let config_root = dir.path().join("config");
        let cache_root = dir.path().join("cache");
        let legacy_user = config_root.join(paths::LEGACY_APP_NAME);
        fs::create_dir_all(&legacy_user).unwrap();
        fs::write(legacy_user.join("settings.json"), b"{}").unwrap();

        let paths = AppPaths::with_roots(config_root.join("Lilt"), cache_root.join("Lilt"));
        paths.migrate_legacy_data_dirs();
        assert!(paths.settings_path().exists());

        let mut settings = Settings::default();
        assert_eq!(paths.song_cache_dir(&settings), cache_root.join("Lilt").join("songs"));

        let custom_dir = dir.path().join("CustomCache");
        settings.cache_dir = custom_dir.to_string_lossy().to_string();
        assert_eq!(
            paths.song_cache_dir(&settings),
            custom_dir.join("Lilt").join("songs")
        );
        paths::validate_writable_cache_dir(&paths.song_cache_dir(&settings)).unwrap();
    }

    #[test]
    fn go_cache_and_session_roundtrip() {
        let dir = tempdir().unwrap();
        let cache_dir = dir.path();

        let catalog = CachedHomeCatalog {
            featured: vec![Playlist {
                id: 101,
                name: "Featured".into(),
                ..Default::default()
            }],
            featured_at: Some(Utc.with_ymd_and_hms(2026, 5, 1, 8, 0, 0).unwrap()),
            charts: vec![CachedChart {
                playlist: Playlist {
                    id: 202,
                    name: "Hot".into(),
                    ..Default::default()
                },
                preview: vec![ChartLine {
                    first: "Song A".into(),
                    second: "Artist A".into(),
                }],
            }],
            charts_at: None,
        };
        save_home_catalog(cache_dir, &catalog).unwrap();
        assert_eq!(load_home_catalog(cache_dir).unwrap(), Some(catalog));

        let feed = CachedHomeFeed {
            daily: vec![Track {
                id: 1,
                name: "Track 1".into(),
                duration_ms: 180_000,
                ..Default::default()
            }],
            song_shelves: vec![SongShelf {
                title: "Morning".into(),
                tracks: Vec::new(),
            }],
            ..Default::default()
        };
        save_home_feed(cache_dir, 999, &feed).unwrap();
        assert_eq!(load_home_feed(cache_dir, 999).unwrap(), Some(feed));

        let cached_pl = CachedPlaylist {
            playlist: Playlist {
                id: 55,
                name: "My List".into(),
                ..Default::default()
            },
            cached_at: None,
        };
        save_cached_playlist(cache_dir, &cached_pl).unwrap();
        assert_eq!(load_cached_playlist(cache_dir, 55).unwrap(), Some(cached_pl));

        // Verify RepeatMode serializes as Go integer 0/1/2
        let sess = PlaybackSession {
            queue: vec![Track {
                id: 7,
                name: "Seven".into(),
                ..Default::default()
            }],
            order: vec![0],
            at: 0,
            shuffle: true,
            repeat: RepeatMode::One,
            position: 12345,
            radio: "99".into(),
        };
        let encoded = serde_json::to_string(&sess).unwrap();
        assert!(encoded.contains(r#""repeat":2"#));
        let decoded: PlaybackSession = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, sess);
    }

    #[test]
    fn page_cache_lru_and_atomic_write() {
        let mut lru = PageCacheLru::new(2);
        lru.insert(1, "a", None);
        lru.insert(2, "b", None);
        assert_eq!(lru.get(&1), Some(&"a"));
        lru.insert(3, "c", Some(&2));
        assert_eq!(lru.peek(&1), None);
        assert_eq!(lru.peek(&2), Some(&"b"));
        assert_eq!(lru.peek(&3), Some(&"c"));

        let dir = tempdir().unwrap();
        let file = dir.path().join("atomic.txt");
        write_atomic(&file, b"hello").unwrap();
        write_atomic(&file, b"world").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "world");
        let _ = long_path(&file);
    }

    #[test]
    fn go_null_slices_and_long_path_normalization() {
        let dir = tempdir().unwrap();
        let settings_path = dir.path().join("settings.json");
        fs::write(
            &settings_path,
            r#"{"quality":"lossless","searchHistory":null}"#,
        )
        .unwrap();
        let settings = Settings::load_from_file(&settings_path).unwrap();
        assert_eq!(settings.quality, "lossless");
        assert!(settings.search_history.is_empty());

        let home_dir = dir.path().join("home");
        fs::create_dir_all(&home_dir).unwrap();
        fs::write(
            home_dir.join("catalog.json"),
            r#"{"Featured":null,"Charts":[{"playlist":{"id":1,"name":"C","tracks":null,"trackIds":null},"preview":null}]}"#,
        )
        .unwrap();
        let catalog = load_home_catalog(dir.path()).unwrap().unwrap();
        assert!(catalog.featured.is_empty());
        assert_eq!(catalog.charts.len(), 1);
        assert!(catalog.charts[0].playlist.tracks.is_empty());

        fs::write(
            home_dir.join("guest.json"),
            r#"{"Daily":[{"id":9,"name":"S","ar":null,"alia":null}],"RecPlaylists":null,"SongShelves":[{"Title":"T","Tracks":null}]}"#,
        )
        .unwrap();
        let feed = load_home_feed(dir.path(), 0).unwrap().unwrap();
        assert_eq!(feed.daily.len(), 1);
        assert!(feed.daily[0].artists.is_empty());
        assert!(feed.rec_playlists.is_empty());
        assert!(feed.song_shelves[0].tracks.is_empty());

        let sess: PlaybackSession = serde_json::from_str(
            r#"{"queue":null,"order":null,"at":-1,"shuffle":false,"repeat":0,"position":0}"#,
        )
        .unwrap();
        assert!(sess.queue.is_empty());
        assert!(sess.order.is_empty());

        #[cfg(target_os = "windows")]
        {
            use std::path::{Path, PathBuf};
            assert_eq!(
                long_path(Path::new(r"C:\Lilt\cache\..\songs\.\a.mp3")),
                PathBuf::from(r"\\?\C:\Lilt\songs\a.mp3")
            );
        }
    }
}
