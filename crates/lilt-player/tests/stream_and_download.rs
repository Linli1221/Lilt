use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use lilt_audio::SymphoniaDecoder;
use lilt_player::{
    build_streaming_http_client, temporary_download_file, Cache, Download, DownloadMediaSource,
    MAX_MEMORY_DOWNLOAD,
};
use tempfile::tempdir;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn fixture_bytes(name: &str) -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/player")
        .join(name);
    fs::read(p).expect("read audio fixture")
}

#[test]
fn download_part_file_streams_incrementally_and_releases_windows_handle() {
    let dir = tempdir().unwrap();
    let cache = Cache::new(dir.path(), 32 << 20);
    let st = lilt_core::StreamInfo {
        format: "flac".into(),
        level: "lossless".into(),
        size: 16_384,
        ..Default::default()
    };
    let (file, part_path) = cache.part(&st).expect("part file created");
    let dl = Download::new_streaming(16_384, Some((file, part_path.clone())), None, false);

    // Producer thread feeds chunks incrementally.
    let dl_writer = Arc::clone(&dl);
    let writer = std::thread::spawn(move || {
        let chunk = vec![0x5Au8; 4096];
        for _ in 0..4 {
            std::thread::sleep(Duration::from_millis(15));
            dl_writer.write_chunk(&chunk).unwrap();
        }
        dl_writer.finish_ok();
    });

    // Consumer blocks on AtomicU64 + Condvar until enough bytes arrive.
    let got = dl.wait_for(8192);
    assert!(got >= 8192);
    let head = dl.peek(0, 16);
    assert_eq!(head, vec![0x5Au8; 16]);

    writer.join().unwrap();
    assert!(dl.is_done_ok());
    assert!((dl.progress() - 1.0).abs() < 1e-6);

    // Closing releases the Windows file handle and deletes transient .part so dir can be removed.
    dl.close();
    assert!(dl.wait_released(Duration::from_secs(2)));
    assert!(!part_path.exists());
    fs::remove_dir_all(dir.path()).expect("dir removable after download handle closed");
}

#[test]
fn download_media_source_starts_playback_before_eof_via_seek_gate() {
    let flac = fixture_bytes("seek.flac");
    let total = flac.len() as u64;
    let dl = Download::new_streaming(total, None, None, false);

    // Feed first 16 KiB (first chunk) BEFORE EOF.
    let split = 16_384.min(flac.len());
    dl.write_chunk(&flac[..split]).unwrap();

    let gate = Arc::new(AtomicBool::new(false));
    let dl_src = Arc::clone(&dl);
    let gate_src = Arc::clone(&gate);

    // Finish feeding remaining bytes asynchronously after decoder has opened!
    let dl_tail = Arc::clone(&dl);
    let flac_tail = flac[split..].to_vec();
    let feeder = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(40));
        dl_tail.write_chunk(&flac_tail).unwrap();
        dl_tail.finish_ok();
    });

    let src = DownloadMediaSource::new(dl_src, gate_src);
    let mut dec = SymphoniaDecoder::open(Box::new(src), Some("flac"), None, Some(Arc::clone(&gate)))
        .expect("probe succeeds on first chunk without waiting for EOF");
    assert!(gate.load(Ordering::Acquire), "seek_gate enabled post-probe");

    let mut pcm = Vec::new();
    let mut frames = 0usize;
    while frames < 4096 {
        match dec.decode_next(&mut pcm).unwrap() {
            lilt_audio::DecodeOutcome::Frames { frames: n, .. } => frames += n,
            lilt_audio::DecodeOutcome::Eof => break,
        }
    }
    assert!(frames > 0);
    feeder.join().unwrap();
}

#[test]
fn memory_download_fallback_caps_at_64_mib() {
    let dl = Download::new_streaming(0, None, None, false);
    assert!(dl.write_chunk(&[1u8; 1024]).is_ok());
    assert!(dl.has_memory_data());

    // Simulate oversized > 64 MiB download failing cleanly on memory fallback.
    let huge = Download::new_streaming(0, None, None, false);
    let chunk = vec![0u8; (8 << 20) as usize];
    for _ in 0..8 {
        assert!(huge.write_chunk(&chunk).is_ok());
    }
    // Now at 64 MiB exactly; 1 more byte exceeds MAX_MEMORY_DOWNLOAD.
    let err = huge.write_chunk(&[0u8; 1]).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::FileTooLarge);
    assert_eq!(MAX_MEMORY_DOWNLOAD, 64 << 20);
}

#[test]
fn temporary_download_file_deletes_on_close() {
    let (mut f, p) = temporary_download_file().expect("temp delete-on-close file created");
    std::io::Write::write_all(&mut f, b"temp-audio-data").unwrap();
    assert!(p.exists());
    drop(f);
    assert!(!p.exists(), "delete-on-close temp file removed on handle close");
}

#[tokio::test]
async fn streaming_http_client_downloads_mp3_over_http() {
    let mp3 = fixture_bytes("seek.mp3");
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/stream.mp3"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(mp3.clone()))
        .mount(&server)
        .await;

    let dir = tempdir().unwrap();
    let cache = Cache::new(dir.path(), 32 << 20);
    let client = build_streaming_http_client();
    let st = lilt_core::StreamInfo {
        url: format!("{}/stream.mp3", server.uri()),
        format: "mp3".into(),
        level: "exhigh".into(),
        size: mp3.len() as i64,
        ..Default::default()
    };

    let dl = cache.download_stream(
        &tokio::runtime::Handle::current(),
        client,
        555,
        &st,
    );
    let dl_wait = Arc::clone(&dl);
    let n = tokio::task::spawn_blocking(move || dl_wait.wait_for(u64::MAX))
        .await
        .unwrap();
    assert_eq!(n, mp3.len() as u64);
    assert!(dl.is_done_ok());
    let dl_close = Arc::clone(&dl);
    let released = tokio::task::spawn_blocking(move || {
        dl_close.close();
        dl_close.wait_released(Duration::from_secs(2))
    })
    .await
    .unwrap();
    assert!(released);
    assert!(cache.lookup(555, "exhigh").is_some());
}

#[tokio::test]
async fn concurrent_read_during_keep_open_and_close_never_panics() {
    let mp3 = fixture_bytes("seek.mp3");
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/race.mp3"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(mp3.clone()))
        .mount(&server)
        .await;

    let dir = tempdir().unwrap();
    let cache = Cache::new(dir.path(), 32 << 20);
    let client = build_streaming_http_client();
    let st = lilt_core::StreamInfo {
        url: format!("{}/race.mp3", server.uri()),
        format: "mp3".into(),
        level: "standard".into(),
        size: mp3.len() as i64,
        ..Default::default()
    };

    for i in 0..8 {
        let dl = cache.download_stream(
            &tokio::runtime::Handle::current(),
            client.clone(),
            7000 + i,
            &st,
        );
        let dl_reader = Arc::clone(&dl);
        let reader = tokio::task::spawn_blocking(move || {
            let mut buf = [0u8; 1024];
            let mut off = 0u64;
            loop {
                match dl_reader.read_blocking(off, &mut buf) {
                    Ok(0) => break,
                    Ok(n) => off += n as u64,
                    Err(_) => break,
                }
            }
        });
        if i % 2 == 0 {
            tokio::time::sleep(Duration::from_millis(2)).await;
            dl.close();
        }
        reader.await.unwrap();
        let dl_close = Arc::clone(&dl);
        tokio::task::spawn_blocking(move || {
            dl_close.close();
            dl_close.wait_released(Duration::from_secs(2))
        })
        .await
        .unwrap();
    }
}
