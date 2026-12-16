mod common;

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use common::{NullAudioDeviceFactory, TestMusicApi};
use lilt_audio::{AudioDeviceFactory, AudioOutput, AudioOutputConfig};
use lilt_core::{AudioEngine, RepeatMode, Settings, Track};
use lilt_player::LiltPlayer;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn fixture_mp3_bytes() -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/player/seek.mp3");
    fs::read(p).expect("read seek.mp3 fixture")
}

fn make_track(id: i64, name: &str) -> Track {
    Track {
        id,
        mid: format!("mid-{id}"),
        name: name.to_string(),
        duration_ms: 2500,
        ..Default::default()
    }
}

#[tokio::test]
async fn queue_shuffle_repeat_enqueue_radio_and_session_roundtrip() {
    let mp3 = fixture_mp3_bytes();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/q.mp3"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(mp3.clone()))
        .mount(&server)
        .await;

    let api = Arc::new(TestMusicApi::new(
        format!("{}/q.mp3", server.uri()),
        mp3.len() as i64,
    ));
    let mock_factory: Arc<dyn AudioDeviceFactory> = Arc::new(NullAudioDeviceFactory::new(48_000));
    let audio = AudioOutput::with_factory(AudioOutputConfig::default(), mock_factory);
    let mut settings = Settings::default();
    settings.playback_fade = false;

    let player = LiltPlayer::new(api, None, &settings, audio);
    let mut rx = player.subscribe();

    let tracks = vec![
        make_track(1, "One"),
        make_track(2, "Two"),
        make_track(3, "Three"),
        make_track(4, "Four"),
    ];
    player.play_queue(tracks, 1);

    let snap = player.snapshot();
    assert_eq!(snap.current.as_ref().unwrap().id, 2);
    assert_eq!(snap.order, vec![0, 1, 2, 3]);
    assert_eq!(snap.at, Some(1));

    // Enabling shuffle keeps current track (idx 1) at order[0], at == Some(0).
    player.set_shuffle(true);
    let s2 = player.snapshot();
    assert!(s2.shuffle);
    assert_eq!(s2.at, Some(0));
    assert_eq!(s2.order[0], 1);
    let uniq: HashSet<usize> = s2.order.iter().copied().collect();
    assert_eq!(uniq.len(), 4);

    // Disabling shuffle restores 0..4 and sets `at` back to idx 1.
    player.set_shuffle(false);
    let s3 = player.snapshot();
    assert_eq!(s3.order, vec![0, 1, 2, 3]);
    assert_eq!(s3.at, Some(1));

    // Enqueue next inserts right after current `at` (index 1 -> order position 2).
    player.enqueue_next(make_track(5, "Five"));
    let s4 = player.snapshot();
    assert_eq!(s4.queue.len(), 5);
    assert_eq!(s4.order[2], 4);

    // Next moves to enqueued track 5; Repeat::All wraps at end.
    player.next();
    assert_eq!(player.snapshot().current.as_ref().unwrap().id, 5);
    player.set_repeat(RepeatMode::All);
    player.next();
    player.next();
    player.next();
    assert_eq!(player.snapshot().current.as_ref().unwrap().id, 1);

    // Previous at position <= 3s wraps to end under Repeat::All.
    player.previous();
    assert_eq!(player.snapshot().current.as_ref().unwrap().id, 4);

    // Radio continuation appends deduplicated tracks when advancing past end under Repeat::Off.
    player.set_repeat(RepeatMode::Off);
    let radio_calls = Arc::new(AtomicUsize::new(0));
    let calls_ref = Arc::clone(&radio_calls);
    player.attach_radio(
        "fm-personal".into(),
        Some(Arc::new(move || {
            calls_ref.fetch_add(1, Ordering::Relaxed);
            vec![make_track(1, "DupOne"), make_track(10, "RadioTen")]
        })),
    );
    player.next();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let s = rx.borrow().clone();
            if s.current.as_ref().map(|t| t.id) == Some(10) {
                break;
            }
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("radio continuation appended and played RadioTen");
    assert_eq!(radio_calls.load(Ordering::Relaxed), 1);

    // Pause / session export & restore (paused at exact position).
    player.seek_ms(950);
    player.pause();
    let exported = player.export_session().expect("session exported");
    assert_eq!(exported.radio, "fm-personal");
    assert!(exported.position >= 900);

    player.restore_session(exported.clone());
    let restored = player.snapshot();
    assert!(!restored.playing);
    assert_eq!(restored.current.as_ref().unwrap().id, 10);
    assert!(restored.position_ms >= 900);

    // Shutdown finishes cleanly within fade + 1s bound.
    let start = std::time::Instant::now();
    player
        .shutdown(Duration::from_millis(50))
        .await
        .expect("clean shutdown");
    assert!(start.elapsed() < Duration::from_millis(1200));
}
