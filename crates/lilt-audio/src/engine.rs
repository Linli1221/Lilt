use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ringbuf::traits::{Observer, Producer, Split};
use ringbuf::HeapRb;

use crate::decoder::{DecodeOutcome, SymphoniaDecoder};
use crate::error::{AudioError, Result};
use crate::mixer::{
    AudioCallback, CallbackCommand, CallbackHandle, CallbackShared, PcmProd, CHANNELS,
    DEFAULT_FADE_DURATION,
};
use crate::resampler::SincResampler;
use crate::spectrum::SpectrumAnalyzer;
use crate::wasapi::{
    clamp_sample_rate, AudioDevice, AudioDeviceFactory, AudioOutputConfig, DeviceWriteStatus,
    WasapiDeviceFactory, DEFAULT_SAMPLE_RATE,
};

pub const SHUTDOWN_EXTRA_WAIT: Duration = Duration::from_secs(1);
const IDLE_CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
const DECODE_CHUNK_FRAMES: usize = 2048;

pub type OnEndCallback = Arc<dyn Fn() + Send + Sync>;

struct DecoderControl {
    stop: AtomicBool,
    seek_target_frame: Mutex<Option<(u64, bool)>>,
    wake: Condvar,
    wake_mu: Mutex<()>,
}

struct ActiveTrack {
    source_rate: u32,
    total_frames: Option<u64>,
    spectrum: Arc<SpectrumAnalyzer>,
    ctrl: Arc<DecoderControl>,
    decode_thread: Option<JoinHandle<()>>,
}

impl ActiveTrack {
    fn stop_and_join(&mut self) {
        self.ctrl.stop.store(true, Ordering::Release);
        {
            let _g = self.ctrl.wake_mu.lock();
            self.ctrl.wake.notify_all();
        }
        if let Some(handle) = self.decode_thread.take() {
            let _ = handle.join();
        }
    }
}

enum OutputThreadMsg {
    EnsureOpen {
        wanted_rate: u32,
        reopen_if_rate_differs: bool,
        reply: Arc<(Mutex<Option<Result<u32>>>, Condvar)>,
    },
    SendCommand(CallbackCommand),
    Shutdown {
        fade: Duration,
        done: Arc<(Mutex<Option<Result<()>>>, Condvar)>,
    },
}

struct OutputState {
    config: AudioOutputConfig,
    msg_tx: std::sync::mpsc::Sender<OutputThreadMsg>,
    output_thread: Mutex<Option<JoinHandle<()>>>,
    shared: Arc<Mutex<Option<Arc<CallbackShared>>>>,
    output_rate: Arc<std::sync::atomic::AtomicU32>,
    shut_down: AtomicBool,
    next_gen: AtomicU64,
    active_track: Mutex<Option<ActiveTrack>>,
    on_end: Mutex<Option<OnEndCallback>>,
}

/// High-level audio output engine coordinating WASAPI device lifecycle, lock-free SPSC
/// playback mixing, `symphonia` decoding, `rubato` Sinc resampling, cosine fades, and clean shutdown.
pub struct AudioOutput {
    inner: Arc<OutputState>,
}

impl AudioOutput {
    pub fn new(config: AudioOutputConfig) -> Self {
        Self::with_factory(config, Arc::new(WasapiDeviceFactory))
    }

    pub fn with_factory(config: AudioOutputConfig, factory: Arc<dyn AudioDeviceFactory>) -> Self {
        let (msg_tx, msg_rx) = std::sync::mpsc::channel::<OutputThreadMsg>();
        let shared_slot: Arc<Mutex<Option<Arc<CallbackShared>>>> = Arc::new(Mutex::new(None));
        let output_rate = Arc::new(std::sync::atomic::AtomicU32::new(0));

        let thread_shared = Arc::clone(&shared_slot);
        let thread_rate = Arc::clone(&output_rate);
        let thread_factory = Arc::clone(&factory);

        let handle = thread::Builder::new()
            .name("lilt-audio-output".into())
            .spawn(move || {
                output_thread_loop(config, thread_factory, msg_rx, thread_shared, thread_rate);
            })
            .expect("spawn audio output thread");

        Self {
            inner: Arc::new(OutputState {
                config,
                msg_tx,
                output_thread: Mutex::new(Some(handle)),
                shared: shared_slot,
                output_rate,
                shut_down: AtomicBool::new(false),
                next_gen: AtomicU64::new(1),
                active_track: Mutex::new(None),
                on_end: Mutex::new(None),
            }),
        }
    }

    pub fn set_on_end(&self, cb: Option<OnEndCallback>) {
        if let Ok(mut guard) = self.inner.on_end.lock() {
            *guard = cb;
        }
    }

    pub fn output_rate(&self) -> u32 {
        self.inner.output_rate.load(Ordering::Acquire)
    }

    pub fn is_shut_down(&self) -> bool {
        self.inner.shut_down.load(Ordering::Acquire)
    }

    /// Opens or reuses the audio output device for `decoder` (negotiating up to 384 kHz or
    /// falling back to the device mix rate), spawns the decode/resample thread, and starts
    /// playback (or pauses at `start_frame` if `play == false`).
    pub fn start_track(
        &self,
        mut decoder: SymphoniaDecoder,
        start_frame: u64,
        play: bool,
        gain: f32,
        fade_in: Option<Duration>,
    ) -> Result<()> {
        if self.inner.shut_down.load(Ordering::Acquire) {
            return Err(AudioError::ShutDown);
        }

        // Stop any previous track decoder synchronously before attaching the new one.
        self.stop_track();

        let info = decoder.info();
        let source_rate = clamp_sample_rate(info.sample_rate);
        let reopen_if_rate_differs =
            self.inner.config.mode == crate::wasapi::WasapiMode::ExclusiveWithSharedFallback;

        let prev_rate = self.output_rate();
        let output_rate = self.ensure_device_open(source_rate, reopen_if_rate_differs)?;
        let cold_or_rate_changed = prev_rate == 0 || prev_rate != output_rate;
        let preroll_frames = if self.inner.config.pre_roll && cold_or_rate_changed && play {
            output_rate / 5 // 200 ms pre-roll
        } else {
            0
        };

        if start_frame > 0 {
            let _ = decoder.seek_to_frame(start_frame);
        }

        let gen = self.inner.next_gen.fetch_add(1, Ordering::AcqRel);
        let spectrum = Arc::new(SpectrumAnalyzer::new(source_rate));

        // 1.5 seconds of stereo f32 ring buffer at output_rate.
        let rb_samples = ((output_rate as usize) * 3 / 2).max(16384) * CHANNELS;
        let rb = Arc::new(HeapRb::<f32>::new(rb_samples));
        let (pcm_prod, pcm_cons) = rb.split();

        let fade_frames = fade_in
            .map(|d| duration_to_frames(d, output_rate))
            .unwrap_or(0);

        // Reset shared producer flags before switching stream.
        let pending_ms = start_frame.saturating_mul(1000) / u64::from(source_rate.max(1));
        if let Ok(guard) = self.inner.shared.lock() {
            if let Some(sh) = guard.as_ref() {
                sh.producer_eof.store(false, Ordering::Release);
                sh.pending_start_ms.store(pending_ms, Ordering::Release);
                sh.seek_applied_seq
                    .store(sh.seek_issued_seq.load(Ordering::Acquire), Ordering::Release);
                sh.producer_generation.store(gen, Ordering::Release);
                sh.natural_eof_reached.store(false, Ordering::Release);
            }
        }

        self.send_cmd(CallbackCommand::SwitchStream {
            consumer: pcm_cons,
            generation: gen,
            source_rate,
            start_source_frame: start_frame,
            preroll_frames,
            play_immediately: play,
            fade_in_frames: fade_frames,
            gain,
        })?;

        let ctrl = Arc::new(DecoderControl {
            stop: AtomicBool::new(false),
            seek_target_frame: Mutex::new(None),
            wake: Condvar::new(),
            wake_mu: Mutex::new(()),
        });

        let decode_ctrl = Arc::clone(&ctrl);
        let decode_spec = Arc::clone(&spectrum);
        let shared_opt = self.inner.shared.lock().ok().and_then(|g| g.clone());
        let on_end_ref = Arc::clone(&self.inner);

        let decode_thread = thread::Builder::new()
            .name(format!("lilt-audio-decode-{gen}"))
            .spawn(move || {
                decode_loop(
                    decoder,
                    output_rate,
                    gen,
                    pcm_prod,
                    decode_spec,
                    decode_ctrl,
                    shared_opt,
                    on_end_ref,
                );
            })
            .map_err(|e| AudioError::Device(format!("spawn decode thread: {e}")))?;

        let mut track_guard = self.inner.active_track.lock().unwrap();
        *track_guard = Some(ActiveTrack {
            source_rate,
            total_frames: info.total_frames,
            spectrum,
            ctrl,
            decode_thread: Some(decode_thread),
        });

        Ok(())
    }

    pub fn play(&self, fade_in: Option<Duration>) -> Result<()> {
        if self.inner.shut_down.load(Ordering::Acquire) {
            return Err(AudioError::ShutDown);
        }
        let rate = self.output_rate().max(DEFAULT_SAMPLE_RATE);
        let frames = fade_in.map(|d| duration_to_frames(d, rate)).unwrap_or(0);
        self.send_cmd(CallbackCommand::Play {
            fade_in_frames: frames,
        })
    }

    pub fn pause(&self, fade_out: Option<Duration>) -> Result<()> {
        let rate = self.output_rate().max(DEFAULT_SAMPLE_RATE);
        let frames = fade_out.map(|d| duration_to_frames(d, rate)).unwrap_or(0);
        self.send_cmd(CallbackCommand::Pause {
            fade_out_frames: frames,
        })
    }

    pub fn seek_ms(&self, position_ms: u64, resume_after: bool, fade_in: Option<Duration>) -> Result<()> {
        if self.inner.shut_down.load(Ordering::Acquire) {
            return Err(AudioError::ShutDown);
        }
        let (source_rate, total_frames, ctrl, spec) = {
            let guard = self.inner.active_track.lock().unwrap();
            let Some(track) = guard.as_ref() else {
                return Ok(());
            };
            (
                track.source_rate,
                track.total_frames,
                Arc::clone(&track.ctrl),
                Arc::clone(&track.spectrum),
            )
        };

        let mut target_frame = position_ms.saturating_mul(source_rate as u64) / 1000;
        if let Some(total) = total_frames {
            target_frame = target_frame.min(total);
        }

        spec.on_seek();
        if let Ok(mut slot) = ctrl.seek_target_frame.lock() {
            *slot = Some((target_frame, resume_after));
        }
        {
            let _g = ctrl.wake_mu.lock();
            ctrl.wake.notify_all();
        }

        let seek_seq = if let Ok(guard) = self.inner.shared.lock() {
            if let Some(sh) = guard.as_ref() {
                sh.seek_pending_ms.store(position_ms, Ordering::Release);
                sh.seek_issued_seq.fetch_add(1, Ordering::AcqRel) + 1
            } else {
                0
            }
        } else {
            0
        };

        let rate = self.output_rate().max(DEFAULT_SAMPLE_RATE);
        let fade_frames = fade_in.map(|d| duration_to_frames(d, rate)).unwrap_or(0);
        self.send_cmd(CallbackCommand::SeekFlush {
            new_source_frame: target_frame,
            resume_after,
            fade_in_frames: fade_frames,
            seq: seek_seq,
        })
    }

    pub fn set_gain(&self, target_gain: f32, ramp: Duration) -> Result<()> {
        let rate = self.output_rate().max(DEFAULT_SAMPLE_RATE);
        let ramp_frames = duration_to_frames(ramp, rate);
        self.send_cmd(CallbackCommand::SetGain {
            target_gain,
            ramp_frames,
        })
    }

    /// Stops decoding and releases all `MediaSource` file handles synchronously.
    pub fn stop_track(&self) {
        let mut active = {
            let mut guard = self.inner.active_track.lock().unwrap();
            guard.take()
        };
        if let Some(mut track) = active.take() {
            let _ = self.send_cmd(CallbackCommand::Pause { fade_out_frames: 0 });
            track.stop_and_join();
        }
    }

    pub fn position_ms(&self) -> u64 {
        let Ok(guard) = self.inner.shared.lock() else {
            return 0;
        };
        guard.as_ref().map_or(0, |sh| sh.audible_position_ms())
    }

    pub fn playing(&self) -> bool {
        if self.inner.shut_down.load(Ordering::Acquire) {
            return false;
        }
        let Ok(guard) = self.inner.shared.lock() else {
            return false;
        };
        guard
            .as_ref()
            .is_some_and(|sh| sh.playing_state.load(Ordering::Acquire))
    }

    pub fn levels(&self) -> ([f32; lilt_core::SPECTRUM_BANDS], f32, bool) {
        let playing = self.playing();
        if !playing {
            return ([0.0; lilt_core::SPECTRUM_BANDS], 0.0, false);
        }
        let (rate, spec) = {
            let guard = self.inner.active_track.lock().unwrap();
            let Some(track) = guard.as_ref() else {
                return ([0.0; lilt_core::SPECTRUM_BANDS], 0.0, false);
            };
            (track.source_rate, Arc::clone(&track.spectrum))
        };
        let pos_ms = self.position_ms();
        let frame = (pos_ms.saturating_mul(rate as u64) / 1000) as i64;
        let (bands, bass, _) = spec.levels_at(frame);
        (bands, bass, true)
    }

    /// Terminal audio shutdown with `fade + 1s` timeout cap.
    ///
    /// Fades continuous music for `fade` when playing (or emits a 5ms anti-pop tail if `fade == 0`
    /// and audio was active), drains the device, closes it, and joins worker threads up to the cap.
    pub fn shutdown(&self, fade: Duration) -> Result<()> {
        if self.inner.shut_down.swap(true, Ordering::AcqRel) {
            return Ok(());
        }

        let done = Arc::new((Mutex::new(None), Condvar::new()));
        let _ = self.inner.msg_tx.send(OutputThreadMsg::Shutdown {
            fade,
            done: Arc::clone(&done),
        });

        let timeout = fade.saturating_add(SHUTDOWN_EXTRA_WAIT);
        let (lock, cv) = &*done;
        let mut guard = lock.lock().unwrap();
        let deadline = Instant::now() + timeout;
        while guard.is_none() {
            let now = Instant::now();
            if now >= deadline {
                // Stop decoder thread before returning on timeout.
                self.stop_track();
                return Err(AudioError::Device("audio shutdown timed out".into()));
            }
            let (g, res) = cv.wait_timeout(guard, deadline - now).unwrap();
            guard = g;
            if res.timed_out() && guard.is_none() {
                drop(guard);
                self.stop_track();
                return Err(AudioError::Device("audio shutdown timed out".into()));
            }
        }
        let result = guard.take().unwrap_or(Ok(()));
        drop(guard);
        self.stop_track();
        result
    }

    fn ensure_device_open(&self, wanted_rate: u32, reopen_if_rate_differs: bool) -> Result<u32> {
        let reply = Arc::new((Mutex::new(None), Condvar::new()));
        self.inner
            .msg_tx
            .send(OutputThreadMsg::EnsureOpen {
                wanted_rate,
                reopen_if_rate_differs,
                reply: Arc::clone(&reply),
            })
            .map_err(|_| AudioError::ShutDown)?;

        let (lock, cv) = &*reply;
        let mut guard = lock.lock().unwrap();
        while guard.is_none() {
            guard = cv.wait(guard).unwrap();
        }
        guard.take().unwrap()
    }

    fn send_cmd(&self, cmd: CallbackCommand) -> Result<()> {
        self.inner
            .msg_tx
            .send(OutputThreadMsg::SendCommand(cmd))
            .map_err(|_| AudioError::ShutDown)
    }
}

impl Drop for AudioOutput {
    fn drop(&mut self) {
        let _ = self.shutdown(Duration::ZERO);
        if let Ok(mut guard) = self.inner.output_thread.lock() {
            if let Some(handle) = guard.take() {
                let _ = handle.join();
            }
        }
    }
}

pub fn duration_to_frames(d: Duration, rate: u32) -> u32 {
    if d.is_zero() {
        return 0;
    }
    ((d.as_secs_f64() * (rate as f64)).round() as u32).max(1)
}

#[allow(clippy::too_many_arguments)]
fn decode_loop(
    mut decoder: SymphoniaDecoder,
    output_rate: u32,
    gen: u64,
    mut pcm_prod: PcmProd,
    spectrum: Arc<SpectrumAnalyzer>,
    ctrl: Arc<DecoderControl>,
    shared: Option<Arc<CallbackShared>>,
    engine: Arc<OutputState>,
) {
    let source_rate = decoder.info().sample_rate;
    let mut resampler = if source_rate != output_rate {
        match SincResampler::new(source_rate, output_rate) {
            Ok(r) => Some(r),
            Err(e) => {
                tracing::error!(error = %e, "failed to create Sinc resampler");
                None
            }
        }
    } else {
        None
    };

    let mut decoded_buf = Vec::<f32>::with_capacity(DECODE_CHUNK_FRAMES * CHANNELS);
    let mut resampled_buf = Vec::<f32>::with_capacity(DECODE_CHUNK_FRAMES * CHANNELS * 2);
    let mut eof_sent = false;
    let mut end_notified = false;

    loop {
        if ctrl.stop.load(Ordering::Acquire) {
            break;
        }

        // Check pending seek request.
        let seek_req = ctrl
            .seek_target_frame
            .lock()
            .ok()
            .and_then(|mut g| g.take());
        if let Some((target_frame, _resume)) = seek_req {
            if let Err(e) = decoder.seek_to_frame(target_frame) {
                tracing::warn!(error = %e, target_frame, "seek failed");
            }
            if let Some(r) = resampler.as_mut() {
                r.reset();
            }
            if let Some(sh) = &shared {
                sh.producer_eof.store(false, Ordering::Release);
            }
            eof_sent = false;
            end_notified = false;
        }

        // Check if natural EOF was heard by the output callback.
        if eof_sent && !end_notified {
            if let Some(sh) = &shared {
                if sh.natural_eof_reached.load(Ordering::Acquire)
                    && sh.active_generation.load(Ordering::Acquire) == gen
                {
                    end_notified = true;
                    if let Ok(guard) = engine.on_end.lock() {
                        if let Some(cb) = guard.as_ref() {
                            cb();
                        }
                    }
                }
            }
            // Park until stopped or seeked.
            let g = ctrl.wake_mu.lock().unwrap();
            if !ctrl.stop.load(Ordering::Acquire)
                && ctrl.seek_target_frame.lock().unwrap().is_none()
            {
                let _ = ctrl.wake.wait_timeout(g, Duration::from_millis(25));
            }
            continue;
        }

        // Wait if ringbuf doesn't have enough room.
        if pcm_prod.vacant_len() < DECODE_CHUNK_FRAMES * CHANNELS * 2 {
            let g = ctrl.wake_mu.lock().unwrap();
            if !ctrl.stop.load(Ordering::Acquire)
                && ctrl.seek_target_frame.lock().unwrap().is_none()
            {
                let _ = ctrl.wake.wait_timeout(g, Duration::from_millis(10));
            }
            continue;
        }

        match decoder.decode_next(&mut decoded_buf) {
            Ok(DecodeOutcome::Frames { frame_pos, frames }) => {
                if frames == 0 {
                    continue;
                }
                spectrum.feed(frame_pos as i64, &decoded_buf);

                let out_slice: &[f32] = if let Some(r) = resampler.as_mut() {
                    resampled_buf.clear();
                    if let Err(e) = r.process_interleaved(&decoded_buf, &mut resampled_buf) {
                        tracing::warn!(error = %e, "resampler error");
                        continue;
                    }
                    &resampled_buf
                } else {
                    &decoded_buf
                };

                push_all_blocking(&mut pcm_prod, out_slice, &ctrl);
            }
            Ok(DecodeOutcome::Eof) => {
                if let Some(r) = resampler.as_mut() {
                    resampled_buf.clear();
                    let _ = r.flush(&mut resampled_buf);
                    if !resampled_buf.is_empty() {
                        push_all_blocking(&mut pcm_prod, &resampled_buf, &ctrl);
                    }
                }
                if let Some(sh) = &shared {
                    if sh.producer_generation.load(Ordering::Acquire) == gen {
                        sh.producer_eof.store(true, Ordering::Release);
                    }
                }
                eof_sent = true;
            }
            Err(e) => {
                tracing::warn!(error = %e, "decoder stream error");
                if let Some(sh) = &shared {
                    if sh.producer_generation.load(Ordering::Acquire) == gen {
                        sh.producer_eof.store(true, Ordering::Release);
                    }
                }
                eof_sent = true;
            }
        }
    }
}

fn push_all_blocking(prod: &mut PcmProd, mut data: &[f32], ctrl: &DecoderControl) {
    while !data.is_empty() && !ctrl.stop.load(Ordering::Acquire) {
        if ctrl
            .seek_target_frame
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false)
        {
            return;
        }
        let pushed = prod.push_slice(data);
        data = &data[pushed..];
        if !data.is_empty() {
            let g = ctrl.wake_mu.lock().unwrap();
            let _ = ctrl.wake.wait_timeout(g, Duration::from_millis(5));
        }
    }
}

struct OpenSession {
    device: Box<dyn AudioDevice>,
    callback: AudioCallback,
    handle: CallbackHandle,
    wanted_rate: u32,
    actual_rate: u32,
    scratch: Vec<f32>,
    idle_since: Option<Instant>,
}

fn output_thread_loop(
    config: AudioOutputConfig,
    factory: Arc<dyn AudioDeviceFactory>,
    msg_rx: std::sync::mpsc::Receiver<OutputThreadMsg>,
    shared_slot: Arc<Mutex<Option<Arc<CallbackShared>>>>,
    output_rate_atomic: Arc<std::sync::atomic::AtomicU32>,
) {
    let mut session: Option<OpenSession> = None;

    loop {
        // Drain control messages without blocking when a device is open and active.
        let msg = if session.is_some() {
            msg_rx.try_recv().ok()
        } else {
            msg_rx.recv().ok()
        };

        if let Some(m) = msg {
            match m {
                OutputThreadMsg::EnsureOpen {
                    wanted_rate,
                    reopen_if_rate_differs,
                    reply,
                } => {
                    let res = handle_ensure_open(
                        &mut session,
                        &config,
                        &*factory,
                        wanted_rate,
                        reopen_if_rate_differs,
                        &shared_slot,
                        &output_rate_atomic,
                    );
                    let (lock, cv) = &*reply;
                    *lock.lock().unwrap() = Some(res);
                    cv.notify_all();
                }
                OutputThreadMsg::SendCommand(cmd) => {
                    if let Some(sess) = session.as_mut() {
                        sess.idle_since = None;
                        let _ = sess.handle.try_send(cmd);
                    }
                }
                OutputThreadMsg::Shutdown { fade, done } => {
                    let res = handle_shutdown(&mut session, fade, &shared_slot, &output_rate_atomic);
                    let (lock, cv) = &*done;
                    *lock.lock().unwrap() = Some(res);
                    cv.notify_all();
                    return;
                }
            }
            continue;
        } else if session.is_none() {
            // Channel closed.
            return;
        }

        if let Some(sess) = session.as_mut() {
            sess.handle.collect_retired();
            let padding = sess.device.current_padding_frames();
            sess.handle
                .shared
                .device_padding_frames
                .store(padding, Ordering::Release);

            let cb = &mut sess.callback;
            let mut report = None;
            let write_res = sess.device.write_frames_with(&mut sess.scratch, &mut |buf| {
                let r = cb.render(buf);
                report = Some(r);
                r.frames_written
            });

            match write_res {
                Ok(DeviceWriteStatus::Ok) => {
                    if let Some(rep) = report {
                        if rep.has_audible_audio
                            || sess.handle.shared.playing_state.load(Ordering::Acquire)
                        {
                            sess.idle_since = None;
                        } else {
                            let idle_start = sess.idle_since.get_or_insert_with(Instant::now);
                            if idle_start.elapsed() >= IDLE_CLOSE_TIMEOUT {
                                close_session(&mut session, &shared_slot, &output_rate_atomic);
                            }
                        }
                    }
                }
                Ok(DeviceWriteStatus::DefaultDeviceChanged | DeviceWriteStatus::DeviceLost) => {
                    let wanted = sess.wanted_rate;
                    close_session(&mut session, &shared_slot, &output_rate_atomic);
                    let _ = open_new_session(
                        &mut session,
                        &config,
                        &*factory,
                        wanted,
                        &shared_slot,
                        &output_rate_atomic,
                    );
                }
                Err(e) => {
                    tracing::warn!(error = %e, "audio device write error");
                    close_session(&mut session, &shared_slot, &output_rate_atomic);
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }
}

fn handle_ensure_open(
    session: &mut Option<OpenSession>,
    config: &AudioOutputConfig,
    factory: &dyn AudioDeviceFactory,
    wanted_rate: u32,
    reopen_if_rate_differs: bool,
    shared_slot: &Mutex<Option<Arc<CallbackShared>>>,
    output_rate_atomic: &std::sync::atomic::AtomicU32,
) -> Result<u32> {
    let wanted = clamp_sample_rate(wanted_rate);
    if let Some(sess) = session.as_mut() {
        let need_reopen = reopen_if_rate_differs && sess.wanted_rate != wanted;
        if !need_reopen {
            sess.idle_since = None;
            return Ok(sess.actual_rate);
        }
        // Finish a short 5ms anti-pop tail and drain before changing output rate.
        let _ = sess.handle.try_send(CallbackCommand::BeginShutdown {
            fade_out_frames: 0,
        });
        let cb = &mut sess.callback;
        let _ = sess.device.write_frames_with(&mut sess.scratch, &mut |buf| {
            cb.render(buf).frames_written
        });
        let _ = sess.device.drain(Duration::from_millis(500));
        close_session(session, shared_slot, output_rate_atomic);
    }

    open_new_session(session, config, factory, wanted, shared_slot, output_rate_atomic)
}

fn open_new_session(
    session: &mut Option<OpenSession>,
    config: &AudioOutputConfig,
    factory: &dyn AudioDeviceFactory,
    wanted_rate: u32,
    shared_slot: &Mutex<Option<Arc<CallbackShared>>>,
    output_rate_atomic: &std::sync::atomic::AtomicU32,
) -> Result<u32> {
    let device = factory.open_device(wanted_rate, config)?;
    let fmt = device.format();
    let actual_rate = fmt.sample_rate.max(8000);
    let scratch_len = (fmt.block_frames as usize).max(actual_rate as usize / 50) * CHANNELS;
    let (callback, handle) = AudioCallback::new_pair(actual_rate);

    if let Ok(mut guard) = shared_slot.lock() {
        *guard = Some(Arc::clone(&handle.shared));
    }
    output_rate_atomic.store(actual_rate, Ordering::Release);

    *session = Some(OpenSession {
        device,
        callback,
        handle,
        wanted_rate,
        actual_rate,
        scratch: vec![0.0; scratch_len],
        idle_since: None,
    });
    Ok(actual_rate)
}

fn close_session(
    session: &mut Option<OpenSession>,
    shared_slot: &Mutex<Option<Arc<CallbackShared>>>,
    output_rate_atomic: &std::sync::atomic::AtomicU32,
) {
    if let Some(mut sess) = session.take() {
        sess.handle.collect_retired();
        sess.device.close();
    }
    output_rate_atomic.store(0, Ordering::Release);
    if let Ok(mut guard) = shared_slot.lock() {
        *guard = None;
    }
}

fn handle_shutdown(
    session: &mut Option<OpenSession>,
    fade: Duration,
    shared_slot: &Mutex<Option<Arc<CallbackShared>>>,
    output_rate_atomic: &std::sync::atomic::AtomicU32,
) -> Result<()> {
    let Some(sess) = session.as_mut() else {
        return Ok(());
    };

    let fade_frames = duration_to_frames(fade, sess.actual_rate);
    let _ = sess.handle.try_send(CallbackCommand::BeginShutdown {
        fade_out_frames: fade_frames,
    });

    let deadline = Instant::now() + fade + Duration::from_millis(800);
    let mut had_audio = false;

    while !sess.handle.shared.shutdown_rendered.load(Ordering::Acquire) {
        if Instant::now() >= deadline {
            break;
        }
        let cb = &mut sess.callback;
        let mut shutdown_done = false;
        let write_res = sess.device.write_frames_with(&mut sess.scratch, &mut |buf| {
            let r = cb.render(buf);
            had_audio |= r.has_audible_audio;
            shutdown_done = r.shutdown_complete;
            r.frames_written
        });
        if write_res.is_err() || shutdown_done {
            break;
        }
    }

    if had_audio {
        let _ = sess.device.drain(Duration::from_millis(500));
    }
    close_session(session, shared_slot, output_rate_atomic);
    Ok(())
}

pub fn default_fade_duration() -> Duration {
    DEFAULT_FADE_DURATION
}
