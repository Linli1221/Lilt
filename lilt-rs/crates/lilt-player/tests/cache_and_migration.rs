mod common;

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use common::{NullAudioDeviceFactory, TestMusicApi};
use lilt_audio::{AudioDeviceFactory, AudioOutput, AudioOutputConfig};
use lilt_core::cache::{CachedHomeCatalog, CachedHomeFeed, CachedLyrics};
use lilt_core::{AlbumProfile, AudioEngine, LyricPayload, Playlist, Settings, StreamInfo, Track};
use lilt_player::{same_directory, Cache, CacheMove, LiltPlayer};
use tempfile::tempdir;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn fixture_mp3_bytes() -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/player/seek.mp3");
    fs::read(p).expect("read seek.mp3 fixture")
}

#[test]
fn cache_json_assets_and_lru_eviction() {
    let dir = tempdir().unwrap();
    let cache = Cache::new(dir.path(), 5000);

    // Covers
    assert!(cache.keep_cover("https://example.com/a.jpg", b"cover-bytes"));
    assert_eq!(
        cache.lookup_cover("https://example.com/a.jpg").as_deref(),
        Some(&b"cover-bytes"[..])
    );

    // Lyrics
    let lyric = CachedLyrics::from(LyricPayload {
        lrc: "[00:01.00]hello".into(),
        ..Default::default()
    });
    assert!(cache.keep_lyrics(42, &lyric));
    assert_eq!(cache.lookup_lyrics(42).unwrap().lrc, "[00:01.00]hello");

    // Playlist, UserPlaylists, LikedIds, Purchased, Home
    assert!(cache.keep_playlist(&Playlist {
        id: 7,
        name: "Favorites".into(),
        ..Default::default()
    }));
    assert_eq!(cache.lookup_playlist(7).unwrap().0.name, "Favorites");

    assert!(cache.keep_user_playlists(
        99,
        vec![Playlist {
            id: 1,
            name: "Made".into(),
            ..Default::default()
        }],
        vec![],
    ));
    assert_eq!(cache.lookup_user_playlists(99).unwrap().made.len(), 1);

    assert!(cache.keep_liked_ids(99, vec![11, 22, 33]));
    assert_eq!(cache.lookup_liked_ids(99).unwrap().ids, vec![11, 22, 33]);

    assert!(cache.keep_purchased_songs(
        99,
        vec![Track {
            id: 55,
            name: "Bought".into(),
            ..Default::default()
        }],
        false,
    ));
    assert_eq!(cache.lookup_purchased_songs(99).unwrap().songs.len(), 1);

    assert!(cache.keep_purchased_albums(
        99,
        vec![AlbumProfile {
            album: lilt_core::Album {
                id: 88,
                name: "BoughtAlbum".into(),
                ..Default::default()
            },
            ..Default::default()
        }],
        false,
    ));
    assert_eq!(cache.lookup_purchased_albums(99).unwrap().albums.len(), 1);

    assert!(cache.keep_home_catalog(&CachedHomeCatalog {
        featured: vec![Playlist {
            id: 2,
            name: "Featured".into(),
            ..Default::default()
        }],
        featured_at: Some(chrono::Utc::now()),
        ..Default::default()
    }));
    assert_eq!(cache.lookup_home_catalog().unwrap().featured.len(), 1);

    assert!(cache.keep_home_feed(0, &CachedHomeFeed::default()));
    assert!(cache.lookup_home_feed(0).is_some());

    // Song part -> keep -> lookup exact & upgrade level
    let st = StreamInfo {
        format: "mp3".into(),
        level: "lossless".into(),
        size: 128,
        ..Default::default()
    };
    let (mut f, p) = cache.part(&st).expect("part file created");
    std::io::Write::write_all(&mut f, &[0xAB; 128]).unwrap();
    drop(f);
    let (_audio_path, kept) = cache.keep(1001, &st, &p, 128);
    assert!(kept);
    assert!(cache.lookup(1001, "standard").is_some());
    assert!(cache.lookup(1001, "lossless").is_some());
    assert!(cache.lookup(1001, "hires").is_none());

    // Set limit smaller than total size and verify LRU pruning shrinks size.
    assert!(cache.size() > 100);
    cache.set_limit(1);
    assert!(cache.size() <= 1 || cache.lookup_cover("https://example.com/a.jpg").is_none());

    cache.clear();
    assert_eq!(cache.size(), 0);
}

#[test]
fn cache_copy_and_move_commit_and_rollback() {
    let src_dir = tempdir().unwrap();
    let dst_dir = tempdir().unwrap();

    let cache = Cache::new(src_dir.path(), 10 << 20);
    cache.keep_cover("https://example.com/c.jpg", b"0123456789");
    let st = StreamInfo {
        format: "flac".into(),
        level: "hires".into(),
        size: 256,
        ..Default::default()
    };
    let (mut f, p) = cache.part(&st).unwrap();
    std::io::Write::write_all(&mut f, &[0x42; 256]).unwrap();
    drop(f);
    assert!(cache.keep(2002, &st, &p, 256).1);

    // Leave a stray .part file; migration must skip transient .part files.
    fs::write(src_dir.path().join("stray.part"), b"partial").unwrap();

    let dst_cache_dir = dst_dir.path().join("migrated");
    let dst_cache = Cache::new(&dst_cache_dir, 10 << 20);
    let mut progress_seen = Vec::new();
    let mut progress_cb = |done: u64, total: u64| {
        progress_seen.push((done, total));
    };
    let mut cleanup = cache
        .copy_to(&dst_cache, None, Some(&mut progress_cb))
        .unwrap();
    assert!(!progress_seen.is_empty());
    assert!(!dst_cache_dir.join("stray.part").exists());

    assert!(dst_cache.lookup(2002, "hires").is_some());
    assert_eq!(
        dst_cache.lookup_cover("https://example.com/c.jpg").as_deref(),
        Some(&b"0123456789"[..])
    );

    cleanup.cleanup().unwrap();
    assert!(!src_dir.path().join("2002-hires.flac").exists());

    // Re-copy back to src for move commit/rollback verification.
    let mut cleanup2 = dst_cache.copy_to(&cache, None, None).unwrap();
    cleanup2.cleanup().unwrap();

    assert!(same_directory(src_dir.path(), src_dir.path()));
    let moved_dir = dst_dir.path().join("moved_cache");
    let moved_cache = Cache::new(&moved_dir, 10 << 20);
    let mut mv: CacheMove = cache.move_to(&moved_cache, None, None).unwrap();
    assert!(moved_dir.join("2002-hires.flac").exists());
    assert!(!src_dir.path().join("2002-hires.flac").exists());
    mv.rollback().unwrap();
    assert!(!moved_dir.join("2002-hires.flac").exists());
    assert!(src_dir.path().join("2002-hires.flac").exists());

    let mut mv2 = cache.move_to(&moved_cache, None, None).unwrap();
    mv2.commit().unwrap();
    assert!(moved_dir.join("2002-hires.flac").exists());
    assert!(!src_dir.path().join("2002-hires.flac").exists());
}

#[tokio::test]
async fn suspend_for_cache_move_releases_windows_handles_and_resumes_exact_position() {
    let root = tempdir().unwrap();
    let old_dir = root.path().join("cache_old");
    let new_dir = root.path().join("cache_new");
    fs::create_dir_all(&old_dir).unwrap();

    let mp3 = fixture_mp3_bytes();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/move.mp3"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(mp3.clone()))
        .mount(&server)
        .await;

    let cache = Cache::new(&old_dir, 64 << 20);
    let api = Arc::new(TestMusicApi::new(
        format!("{}/move.mp3", server.uri()),
        mp3.len() as i64,
    ));
    let mock_factory: Arc<dyn AudioDeviceFactory> = Arc::new(NullAudioDeviceFactory::new(48_000));
    let audio = AudioOutput::with_factory(AudioOutputConfig::default(), mock_factory);
    let mut settings = Settings::default();
    settings.playback_fade = false;
    settings.quality = "standard".into();

    let player = LiltPlayer::new(api, Some(Arc::clone(&cache)), &settings, audio);
    let mut rx = player.subscribe();

    player.play_track(Track {
        id: 777,
        mid: "mv777".into(),
        name: "Move Test".into(),
        duration_ms: 4000,
        ..Default::default()
    });

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let s = rx.borrow().clone();
            if !s.loading && s.playing && s.download_progress >= 1.0 {
                break;
            }
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("track cached and playing");

    player.seek_ms(1250);
    tokio::time::sleep(Duration::from_millis(80)).await;
    player.suspend_for_cache_move().await.unwrap();
    assert!(player.active_cache_path().is_none());

    let suspended_snap = player.snapshot();
    assert!(!suspended_snap.playing);
    let saved_pos = suspended_snap.position_ms;
    assert!(saved_pos >= 1200, "expected >=1200ms, got {saved_pos}");

    fs::rename(&old_dir, &new_dir).expect("old cache directory unlocked on Windows");

    player.resume_after_cache_move(&new_dir).await.unwrap();
    assert_eq!(player.cache_directory().as_deref(), Some(new_dir.as_path()));

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let s = rx.borrow().clone();
            if !s.loading && s.playing {
                assert!(
                    s.position_ms >= saved_pos.saturating_sub(50),
                    "resumed position {} < saved {}",
                    s.position_ms,
                    saved_pos
                );
                break;
            }
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("resumed playback at exact saved position");

    player.shutdown(Duration::ZERO).await.unwrap();
}
