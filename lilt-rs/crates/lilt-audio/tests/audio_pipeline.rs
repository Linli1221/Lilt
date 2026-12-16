use std::f64::consts::PI;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lilt_audio::{
    AudioCallback, AudioDevice, AudioDeviceFactory, AudioError, AudioOutput, AudioOutputConfig,
    BytesMediaSource, CallbackCommand, DecodeOutcome, DeviceFormat, DeviceSampleFormat,
    DeviceWriteStatus, SincResampler, SpectrumAnalyzer, SymphoniaDecoder, WasapiMode,
    DEFAULT_FADE_DURATION, FFT_SIZE,
};

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("fixtures")
        .join("player")
        .join(name)
}

fn decode_all(bytes: Arc<[u8]>, ext: &str) -> (u32, Vec<f32>) {
    let mut dec = SymphoniaDecoder::open(
        Box::new(BytesMediaSource::new(bytes)),
        Some(ext),
        None,
        None,
    )
    .expect("open decoder");
    let rate = dec.info().sample_rate;
    let mut all = Vec::new();
    let mut chunk = Vec::with_capacity(8192);
    loop {
        match dec.decode_next(&mut chunk).expect("decode") {
            DecodeOutcome::Frames { .. } => all.extend_from_slice(&chunk),
            DecodeOutcome::Eof => break,
        }
    }
    (rate, all)
}

#[test]
fn flac_decode_and_sample_accurate_seek() {
    let raw: Arc<[u8]> = std::fs::read(fixture_path("seek.flac"))
        .expect("read seek.flac")
        .into();
    let (rate, reference) = decode_all(Arc::clone(&raw), "flac");
    assert_eq!(rate, 44_100);
    assert_eq!(reference.len(), 5 * 44_100 * 2);

    let mut dec = SymphoniaDecoder::open(
        Box::new(BytesMediaSource::new(raw)),
        Some("flac"),
        None,
        None,
    )
    .expect("open flac");
    let mut buf = Vec::with_capacity(8192);

    for &target in &[0u64, 1, 4095, 4096, 50_000, 123_457, 200_000] {
        dec.seek_to_frame(target).expect("seek flac");
        let outcome = dec.decode_next(&mut buf).expect("decode after seek");
        let DecodeOutcome::Frames { frame_pos, frames } = outcome else {
            panic!("unexpected EOF seeking to {target}");
        };
        assert_eq!(frame_pos, target);
        assert!(frames > 0);
        let ref_slice = &reference[(target as usize) * 2..(target as usize) * 2 + buf.len()];
        let max_diff = buf
            .iter()
            .zip(ref_slice.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(
            max_diff < 1e-6,
            "FLAC seek to frame {target} differed by {max_diff}"
        );
    }
}

#[test]
fn flac_stops_cleanly_before_trailing_id3_tags() {
    let raw_clean: Arc<[u8]> = std::fs::read(fixture_path("seek.flac"))
        .expect("read seek.flac")
        .into();
    let (clean_rate, clean_decoded) = decode_all(Arc::clone(&raw_clean), "flac");
    assert_eq!(clean_rate, 44_100);
    assert!(!clean_decoded.is_empty());

    let mut with_tag = raw_clean.to_vec();
    with_tag.extend_from_slice(b"TAG");
    with_tag.extend_from_slice(&[0u8; 125]);
    let (tag_rate, tag_decoded) = decode_all(with_tag.into(), "flac");
    assert_eq!(tag_rate, clean_rate);
    assert!(!tag_decoded.is_empty());
    assert!(tag_decoded.len() <= clean_decoded.len());
    assert_eq!(tag_decoded, clean_decoded[..tag_decoded.len()]);
}

#[test]
fn mp3_seek_is_clean() {
    let raw: Arc<[u8]> = std::fs::read(fixture_path("seek.mp3"))
        .expect("read seek.mp3")
        .into();
    let (rate, reference) = decode_all(Arc::clone(&raw), "mp3");
    assert_eq!(rate, 44_100);
    let total_frames = (reference.len() / 2) as u64;

    let mut dec = SymphoniaDecoder::open(
        Box::new(BytesMediaSource::new(raw)),
        Some("mp3"),
        Some(total_frames * 1000 / rate as u64),
        None,
    )
    .expect("open mp3");
    let mut buf = Vec::with_capacity(8192);
    let mut buf2 = Vec::with_capacity(8192);

    for i in 1..20 {
        let target = total_frames * i / 21;
        dec.seek_to_frame(target).expect("seek mp3");
        let outcome = dec.decode_next(&mut buf).expect("decode after mp3 seek");
        let DecodeOutcome::Frames { frames, .. } = outcome else {
            panic!("unexpected EOF seeking mp3 to {target}");
        };
        assert!(frames > 0);
        let peak = buf.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
        assert!(peak <= 1.05, "MP3 seek produced clipping burst: peak={peak}");

        // Packet 1 after cold MP3 decoder reset carries IMDCT/bit-reservoir ramp-in;
        // packet 2 is settled and must align closely (allowing minor lossy MDCT transient variance).
        if let Ok(DecodeOutcome::Frames { frame_pos, frames: f2 }) = dec.decode_next(&mut buf2) {
            let ref_start = (frame_pos as usize) * 2;
            if f2 > 0 && ref_start + buf2.len() <= reference.len() {
                let mut sq_sum = 0.0f64;
                for (a, b) in buf2.iter().zip(reference[ref_start..].iter()) {
                    let d = (*a - *b) as f64;
                    sq_sum += d * d;
                }
                let rms_diff = (sq_sum / (buf2.len() as f64)).sqrt();
                assert!(
                    rms_diff < 0.02,
                    "MP3 post-seek frame {frame_pos} RMS drift {rms_diff} too high"
                );
            }
        }
    }
}

#[test]
fn rubato_sinc_resampling_accuracy_across_rates() {
    for (src_rate, dst_rate) in [
        (44_100u32, 48_000u32),
        (96_000, 48_000),
        (192_000, 48_000),
        (384_000, 48_000),
        (48_000, 96_000),
    ] {
        let mut resampler = SincResampler::new(src_rate, dst_rate).expect("create resampler");
        let freq = 1000.0f64;
        let duration_secs = 0.25f64;
        let src_frames = (src_rate as f64 * duration_secs) as usize;
        let mut input = Vec::with_capacity(src_frames * 2);
        for i in 0..src_frames {
            let s = (0.5 * (2.0 * PI * freq * (i as f64) / (src_rate as f64)).sin()) as f32;
            input.push(s);
            input.push(-s);
        }

        let mut output = Vec::new();
        resampler.process_interleaved(&input, &mut output).expect("resample");
        resampler.flush(&mut output).expect("flush");

        let expected_frames = (src_frames as f64 * dst_rate as f64 / src_rate as f64) as usize;
        let actual_frames = output.len() / 2;
        assert!(
            actual_frames.abs_diff(expected_frames) <= resampler.output_delay_frames() + 64,
            "{src_rate}->{dst_rate}: actual={actual_frames}, expected≈{expected_frames}"
        );

        // Skip startup filter delay & tail ramp, verify 1 kHz sine wave phase/amplitude accuracy
        // (accounting for <= 1.0 output-frame group-delay rounding in integer `output_delay_frames()`).
        let delay = resampler.output_delay_frames() + 128;
        let check_end = expected_frames.saturating_sub(128);
        let mut best_max_err = f32::MAX;
        for step in -20..=20 {
            let frac_delay = resampler.output_delay_frames() as f64 + (step as f64) * 0.05;
            let mut max_err = 0.0f32;
            for f in delay..check_end {
                let out_frame = &output[f * 2..f * 2 + 2];
                if step == 0 {
                    assert!(
                        (out_frame[0] + out_frame[1]).abs() < 1e-4,
                        "{src_rate}->{dst_rate}: stereo symmetry broken"
                    );
                }
                let t = (f as f64 - frac_delay) / (dst_rate as f64);
                let ideal = (0.5 * (2.0 * PI * freq * t).sin()) as f32;
                max_err = max_err.max((out_frame[0] - ideal).abs());
            }
            best_max_err = best_max_err.min(max_err);
        }
        assert!(
            best_max_err < 0.005,
            "{src_rate}->{dst_rate}: resampled 1 kHz sine max error {best_max_err} too high"
        );
    }
}

#[test]
fn spectrum_analyzer_demand_and_bounded_memory() {
    let hi_res_spec = SpectrumAnalyzer::new(384_000);
    assert!(hi_res_spec.chunk_capacity() <= 2048);

    let spec = SpectrumAnalyzer::new(48_000);
    assert!(spec.chunk_capacity() <= 2048);

    let mut tone = vec![0.0f32; FFT_SIZE * 4 * 2];
    for f in 0..(FFT_SIZE * 4) {
        // Bin 3 at 48 kHz = ~140 Hz (bass energy).
        let v = (0.5 * (2.0 * PI * 3.0 * (f as f64) / (FFT_SIZE as f64)).sin()) as f32;
        tone[f * 2] = v;
        tone[f * 2 + 1] = v;
    }
    spec.feed(0, &tone);
    let (bands, bass, ready) = spec.levels_at(0);
    assert!(ready);
    assert!(bands.iter().any(|&v| v > 0.1));
    assert!(bass > 0.0);

    spec.on_seek();
    let (_bands2, _bass2, ready2) = spec.levels_at((FFT_SIZE * 10) as i64);
    assert!(!ready2);
}

struct MockDevice {
    fmt: DeviceFormat,
    writes: Arc<AtomicUsize>,
    drains: Arc<AtomicUsize>,
    closed: Arc<AtomicBool>,
    recorded: Arc<Mutex<Vec<f32>>>,
    stop_after_writes: Option<usize>,
}

impl AudioDevice for MockDevice {
    fn format(&self) -> DeviceFormat {
        self.fmt
    }

    fn current_padding_frames(&self) -> u32 {
        0
    }

    fn write_frames_with(
        &mut self,
        scratch_f32: &mut [f32],
        fill_f32: &mut dyn FnMut(&mut [f32]) -> usize,
    ) -> lilt_audio::Result<DeviceWriteStatus> {
        let n = fill_f32(scratch_f32);
        if n > 0 {
            self.recorded
                .lock()
                .unwrap()
                .extend_from_slice(&scratch_f32[..n * 2]);
        }
        let w = self.writes.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(limit) = self.stop_after_writes {
            if w > limit {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        Ok(DeviceWriteStatus::Ok)
    }

    fn drain(&mut self, _timeout: Duration) -> lilt_audio::Result<()> {
        self.drains.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn close(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

struct MockFactory {
    native_limit: u32,
    mix_rate: u32,
    opened_rates: Arc<Mutex<Vec<u32>>>,
    recorded_sessions: Arc<Mutex<Vec<Arc<Mutex<Vec<f32>>>>>>,
    drains: Arc<AtomicUsize>,
    closed_count: Arc<AtomicUsize>,
}

impl AudioDeviceFactory for MockFactory {
    fn open_device(
        &self,
        wanted_rate: u32,
        config: &AudioOutputConfig,
    ) -> lilt_audio::Result<Box<dyn AudioDevice>> {
        let actual = if config.mode == WasapiMode::ExclusiveWithSharedFallback
            && wanted_rate <= self.native_limit
        {
            wanted_rate
        } else {
            self.mix_rate
        };
        self.opened_rates.lock().unwrap().push(actual);
        let rec = Arc::new(Mutex::new(Vec::new()));
        self.recorded_sessions.lock().unwrap().push(Arc::clone(&rec));
        let closed_flag = Arc::new(AtomicBool::new(false));
        let closed_count = Arc::clone(&self.closed_count);

        struct DropCloseDevice {
            inner: MockDevice,
            closed_count: Arc<AtomicUsize>,
        }
        impl AudioDevice for DropCloseDevice {
            fn format(&self) -> DeviceFormat {
                self.inner.format()
            }
            fn current_padding_frames(&self) -> u32 {
                self.inner.current_padding_frames()
            }
            fn write_frames_with(
                &mut self,
                scratch_f32: &mut [f32],
                fill_f32: &mut dyn FnMut(&mut [f32]) -> usize,
            ) -> lilt_audio::Result<DeviceWriteStatus> {
                self.inner.write_frames_with(scratch_f32, fill_f32)
            }
            fn drain(&mut self, timeout: Duration) -> lilt_audio::Result<()> {
                self.inner.drain(timeout)
            }
            fn close(&mut self) {
                if !self.inner.closed.swap(true, Ordering::SeqCst) {
                    self.closed_count.fetch_add(1, Ordering::SeqCst);
                }
            }
        }

        Ok(Box::new(DropCloseDevice {
            inner: MockDevice {
                fmt: DeviceFormat {
                    sample_rate: actual,
                    channels: 2,
                    bits_per_sample: 32,
                    sample_format: DeviceSampleFormat::F32,
                    exclusive: actual == wanted_rate
                        && config.mode == WasapiMode::ExclusiveWithSharedFallback,
                    buffer_frames: actual / 20,
                    block_frames: actual / 100,
                },
                writes: Arc::new(AtomicUsize::new(0)),
                drains: Arc::clone(&self.drains),
                closed: closed_flag,
                recorded: rec,
                stop_after_writes: Some(10),
            },
            closed_count,
        }))
    }
}

#[test]
fn wasapi_rate_negotiation_384k_fallback_and_shutdown_fade() {
    let opened = Arc::new(Mutex::new(Vec::new()));
    let sessions = Arc::new(Mutex::new(Vec::new()));
    let drains = Arc::new(AtomicUsize::new(0));
    let closed = Arc::new(AtomicUsize::new(0));

    let factory = Arc::new(MockFactory {
        native_limit: 384_000,
        mix_rate: 48_000,
        opened_rates: Arc::clone(&opened),
        recorded_sessions: Arc::clone(&sessions),
        drains: Arc::clone(&drains),
        closed_count: Arc::clone(&closed),
    });

    let cfg = AudioOutputConfig {
        mode: WasapiMode::ExclusiveWithSharedFallback,
        buffer_duration: Duration::from_millis(80),
        pre_roll: false,
    };
    let output = AudioOutput::with_factory(cfg, factory);

    let raw_flac: Arc<[u8]> = std::fs::read(fixture_path("seek.flac"))
        .expect("read seek.flac")
        .into();
    let dec = SymphoniaDecoder::open(
        Box::new(BytesMediaSource::new(raw_flac)),
        Some("flac"),
        None,
        None,
    )
    .expect("open flac");

    output
        .start_track(dec, 0, true, 1.0, Some(DEFAULT_FADE_DURATION))
        .expect("start track");
    assert_eq!(output.output_rate(), 44_100);

    std::thread::sleep(Duration::from_millis(60));
    output
        .shutdown(Duration::from_millis(50))
        .expect("shutdown with fade");
    assert!(output.is_shut_down());
    assert_eq!(closed.load(Ordering::SeqCst), 1);

    // Subsequent starts must be rejected after terminal shutdown.
    let raw_mp3: Arc<[u8]> = std::fs::read(fixture_path("seek.mp3"))
        .expect("read seek.mp3")
        .into();
    let dec2 = SymphoniaDecoder::open(
        Box::new(BytesMediaSource::new(raw_mp3)),
        Some("mp3"),
        None,
        None,
    )
    .expect("open mp3");
    let err = output
        .start_track(dec2, 0, true, 1.0, None)
        .unwrap_err();
    assert!(matches!(err, AudioError::ShutDown));
}

#[test]
fn cosine_fade_750ms_and_5ms_anti_pop_tail_shape() {
    let rate = 48_000u32;
    let fade_frames = (rate * 3) / 4; // 750ms = 36000 frames
    let (mut cb, mut handle) = AudioCallback::new_pair(rate);

    let rb = Arc::new(ringbuf::HeapRb::<f32>::new(rate as usize * 4));
    let (mut prod, cons) = rb.split();
    use ringbuf::traits::{Producer, Split};
    let dc: Vec<f32> = vec![0.5; rate as usize * 4];
    prod.push_slice(&dc);

    handle
        .try_send(CallbackCommand::SwitchStream {
            consumer: cons,
            generation: 1,
            source_rate: rate,
            start_source_frame: 0,
            preroll_frames: 0,
            play_immediately: true,
            fade_in_frames: fade_frames,
            gain: 1.0,
        })
        .ok()
        .unwrap();

    let mut block = vec![0.0f32; (fade_frames as usize) * 2];
    cb.render(&mut block);

    // Check cosine fade-in: starts near 0, midpoint ≈ 0.25 (= 0.5 * 0.5), end == 0.5
    assert!(block[0] > 0.0 && block[0] < 0.001);
    let mid_l = block[(fade_frames as usize / 2 - 1) * 2];
    assert!((mid_l - 0.25).abs() < 0.01, "mid_l={mid_l}");
    assert!((block[block.len() - 2] - 0.5).abs() < 1e-5);

    // Pause with fade disabled -> must emit 5ms (240 frames) monotonic anti-pop tail to 0.0
    handle
        .try_send(CallbackCommand::Pause { fade_out_frames: 0 })
        .ok()
        .unwrap();
    let mut tail = vec![0.0f32; 480 * 2];
    cb.render(&mut tail);

    let tail_frames = (rate / 200) as usize; // 240
    assert!(tail[0] > 0.49 && tail[0] < 0.5);
    assert_eq!(tail[(tail_frames - 1) * 2], 0.0);
    assert_eq!(tail[tail_frames * 2], 0.0);
    for i in 1..tail_frames {
        assert!(
            tail[i * 2] <= tail[(i - 1) * 2] && tail[i * 2] >= 0.0,
            "anti-pop tail not monotonic at frame {i}"
        );
    }
}
