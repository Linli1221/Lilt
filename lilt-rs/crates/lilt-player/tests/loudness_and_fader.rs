mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{NullAudioDeviceFactory, TestMusicApi};
use lilt_audio::{AudioDeviceFactory, AudioOutput, AudioOutputConfig};
use lilt_core::{AudioEngine, Loudness, Settings, StreamInfo, Track, VolumeBalanceMode};
use lilt_player::{effective_gain, norm_gain, norm_preamp_db, with_loudness, LiltPlayer};
use tokio::sync::Notify;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn fixture_mp3_bytes() -> Vec<u8> {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/player/seek.mp3");
    std::fs::read(path).expect("read seek.mp3 fixture")
}

#[test]
fn loudness_preamp_and_anti_clipping_match_go() {
    assert!((norm_preamp_db(VolumeBalanceMode::Off) - 0.0).abs() < 1e-12);
    assert!((norm_preamp_db(VolumeBalanceMode::Quiet) - 1.0).abs() < 1e-12);
    assert!((norm_preamp_db(VolumeBalanceMode::Standard) - 4.0).abs() < 1e-12);
    assert!((norm_preamp_db(VolumeBalanceMode::High) - 7.0).abs() < 1e-12);

    assert!((norm_gain(None, VolumeBalanceMode::Standard) - 1.0).abs() < 1e-12);

    let zero = StreamInfo::default();
    assert!((norm_gain(Some(&zero), VolumeBalanceMode::High) - 1.0).abs() < 1e-12);

    let st = StreamInfo {
        gain: -14.0,
        peak: 0.9,
        ..Default::default()
    };
    assert!((norm_gain(Some(&st), VolumeBalanceMode::Off) - 1.0).abs() < 1e-12);
    assert!((norm_gain(Some(&st), VolumeBalanceMode::Quiet) - 10f64.powf(-13.0 / 20.0)).abs() < 1e-9);
    assert!((norm_gain(Some(&st), VolumeBalanceMode::Standard) - 10f64.powf(-10.0 / 20.0)).abs() < 1e-9);
    assert!((norm_gain(Some(&st), VolumeBalanceMode::High) - 10f64.powf(-7.0 / 20.0)).abs() < 1e-9);

    let hot = StreamInfo {
        gain: 6.0,
        peak: 0.8,
        ..Default::default()
    };
    assert!((norm_gain(Some(&hot), VolumeBalanceMode::Standard) - 1.25).abs() < 1e-9);

    let no_peak = StreamInfo {
        gain: 6.0,
        peak: 0.0,
        ..Default::default()
    };
    assert!(
        (norm_gain(Some(&no_peak), VolumeBalanceMode::Standard) - 10f64.powf(10.0 / 20.0)).abs()
            < 1e-9
    );

    let eff = effective_gain(0.5, Some(&hot), VolumeBalanceMode::Standard);
    assert!((eff - (0.25 * 1.25) as f32).abs() < 1e-5);

    let updated = with_loudness(&zero, -8.5, 0.72);
    assert_eq!(zero.gain, 0.0);
    assert_eq!(zero.peak, 0.0);
    assert_eq!(updated.gain, -8.5);
    assert_eq!(updated.peak, 0.72);
}

#[tokio::test]
async fn player_applies_late_loudness_after_50ms_wait() {
    let mp3 = fixture_mp3_bytes();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/track.mp3"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(mp3.clone()))
        .mount(&server)
        .await;

    let gate = Arc::new(Notify::new());
    let mut api = TestMusicApi::new(format!("{}/track.mp3", server.uri()), mp3.len() as i64);
    api.loudness_gate = Some(Arc::clone(&gate));
    api.loudness = Some(Loudness {
        gain: -12.0,
        peak: 0.75,
        lra: 5.0,
    });

    let mock_factory: Arc<dyn AudioDeviceFactory> = Arc::new(NullAudioDeviceFactory::new(48_000));
    let audio = AudioOutput::with_factory(AudioOutputConfig::default(), mock_factory);
    let mut settings = Settings::default();
    settings.set_volume_balance(VolumeBalanceMode::Standard);
    settings.playback_fade = false;

    let player = LiltPlayer::new(Arc::new(api), None, &settings, audio);
    let mut rx = player.subscribe();
    let track = Track {
        id: 101,
        mid: "late101".into(),
        name: "Late Loudness".into(),
        duration_ms: 2000,
        ..Default::default()
    };
    player.play_track(track);

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let s = rx.borrow().clone();
            if !s.loading && s.stream.is_some() {
                assert_eq!(s.stream.as_ref().unwrap().gain, 0.0);
                break;
            }
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("track starts before late loudness completes");

    gate.notify_waiters();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let s = rx.borrow().clone();
            if let Some(st) = s.stream.as_ref() {
                if (st.gain - (-12.0)).abs() < 1e-6 {
                    assert!((st.peak - 0.75).abs() < 1e-6);
                    break;
                }
            }
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("late loudness applied to active stream");

    player.shutdown(Duration::ZERO).await.unwrap();
}
