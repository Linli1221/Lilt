use std::f64::consts::PI;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::{CachingCons, CachingProd, HeapRb};

pub const CHANNELS: usize = 2;
pub const DEFAULT_FADE_DURATION: Duration = Duration::from_millis(750);
pub const ANTI_POP_DIVISOR: u32 = 200; // 5 ms = 1/200 s

pub type PcmRb = HeapRb<f32>;
pub type PcmProd = CachingProd<Arc<PcmRb>>;
pub type PcmCons = CachingCons<Arc<PcmRb>>;

/// Lock-free atomic state shared between the audio callback thread and control/UI threads.
#[derive(Debug)]
pub struct CallbackShared {
    pub source_rate: AtomicU32,
    pub output_rate: AtomicU32,
    pub producer_eof: AtomicBool,
    pub producer_generation: AtomicU64,
    pub active_generation: AtomicU64,
    /// Source frames consumed from the current stream's ring buffer (at `output_rate` converted or tracked).
    /// Stored as fixed-point `frames * 1024`? No, we store `output_frames_consumed` at `output_rate`
    /// plus `seek_base_source_frames` so position calculation is exact and race-free!
    pub seek_base_source_frames: AtomicU64,
    pub output_frames_consumed: AtomicU64,
    pub pending_start_ms: AtomicU64,
    pub seek_pending_ms: AtomicU64,
    pub seek_issued_seq: AtomicU64,
    pub seek_applied_seq: AtomicU64,
    pub device_padding_frames: AtomicU32,
    pub playing_state: AtomicBool,
    pub pause_fade_completed: AtomicBool,
    pub natural_eof_reached: AtomicBool,
    pub has_audible_output: AtomicBool,
    pub shutdown_requested: AtomicBool,
    pub shutdown_rendered: AtomicBool,
    pub underruns: AtomicU64,
}

impl CallbackShared {
    pub fn new(output_rate: u32) -> Self {
        Self {
            source_rate: AtomicU32::new(output_rate),
            output_rate: AtomicU32::new(output_rate),
            producer_eof: AtomicBool::new(false),
            producer_generation: AtomicU64::new(0),
            active_generation: AtomicU64::new(0),
            seek_base_source_frames: AtomicU64::new(0),
            output_frames_consumed: AtomicU64::new(0),
            pending_start_ms: AtomicU64::new(0),
            seek_pending_ms: AtomicU64::new(0),
            seek_issued_seq: AtomicU64::new(0),
            seek_applied_seq: AtomicU64::new(0),
            device_padding_frames: AtomicU32::new(0),
            playing_state: AtomicBool::new(false),
            pause_fade_completed: AtomicBool::new(false),
            natural_eof_reached: AtomicBool::new(false),
            has_audible_output: AtomicBool::new(false),
            shutdown_requested: AtomicBool::new(false),
            shutdown_rendered: AtomicBool::new(false),
            underruns: AtomicU64::new(0),
        }
    }

    /// Computes the current audible source position in milliseconds, accounting for
    /// hardware latency (`device_padding_frames`) and resampling ratio (`source_rate / output_rate`).
    pub fn audible_position_ms(&self) -> u64 {
        if self.seek_applied_seq.load(Ordering::Acquire)
            < self.seek_issued_seq.load(Ordering::Acquire)
        {
            return self.seek_pending_ms.load(Ordering::Acquire);
        }
        if self.active_generation.load(Ordering::Acquire)
            != self.producer_generation.load(Ordering::Acquire)
        {
            return self.pending_start_ms.load(Ordering::Acquire);
        }

        let base_src = self.seek_base_source_frames.load(Ordering::Acquire);
        let out_consumed = self.output_frames_consumed.load(Ordering::Acquire);
        let padding = self.device_padding_frames.load(Ordering::Acquire) as u64;
        let out_rate = self.output_rate.load(Ordering::Acquire).max(1) as u64;
        let src_rate = self.source_rate.load(Ordering::Acquire).max(1) as u64;

        let audible_out = out_consumed.saturating_sub(padding);
        let audible_src = base_src.saturating_add(
            ((audible_out as u128) * (src_rate as u128) / (out_rate as u128)) as u64,
        );
        ((audible_src as u128) * 1000 / (src_rate as u128)) as u64
    }
}

/// Commands sent over a lock-free SPSC ring buffer to the audio callback thread.
pub enum CallbackCommand {
    SwitchStream {
        consumer: PcmCons,
        generation: u64,
        source_rate: u32,
        start_source_frame: u64,
        preroll_frames: u32,
        play_immediately: bool,
        fade_in_frames: u32,
        gain: f32,
    },
    Play {
        fade_in_frames: u32,
    },
    Pause {
        fade_out_frames: u32,
    },
    SeekFlush {
        new_source_frame: u64,
        resume_after: bool,
        fade_in_frames: u32,
        seq: u64,
    },
    SetGain {
        target_gain: f32,
        ramp_frames: u32,
    },
    BeginShutdown {
        fade_out_frames: u32,
    },
}

/// Retired consumer returned to the non-realtime control thread so the audio callback
/// thread never deallocates heap memory (`Arc<HeapRb<f32>>`).
pub struct RetiredStream {
    pub consumer: PcmCons,
}

pub struct CallbackHandle {
    pub shared: Arc<CallbackShared>,
    cmd_prod: CachingProd<Arc<HeapRb<CallbackCommand>>>,
    retire_cons: CachingCons<Arc<HeapRb<RetiredStream>>>,
}

impl CallbackHandle {
    /// Drains any retired PCM consumers on the non-realtime thread so their memory
    /// is freed off the audio thread.
    pub fn collect_retired(&mut self) {
        while let Some(retired) = self.retire_cons.try_pop() {
            drop(retired);
        }
    }

    pub fn try_send(&mut self, cmd: CallbackCommand) -> Result<(), CallbackCommand> {
        self.collect_retired();
        self.cmd_prod.try_push(cmd)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FadeMode {
    Steady,
    Ramping {
        from: u32, // fixed-point or f32 stored separately
        start_pos: u32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlayState {
    Stopped,
    Playing,
    FadingOutToPause,
    Paused,
    ShuttingDown,
    ShutdownDone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderReport {
    pub frames_written: usize,
    pub shutdown_complete: bool,
    pub natural_eof: bool,
    pub has_audible_audio: bool,
}

/// Strictly lock-free, heap-allocation-free audio callback mixer.
///
/// Must NEVER acquire mutexes, allocate on the heap, deallocate `Arc`s, or perform syscalls.
pub struct AudioCallback {
    output_rate: u32,
    shared: Arc<CallbackShared>,
    cmd_cons: CachingCons<Arc<HeapRb<CallbackCommand>>>,
    retire_prod: CachingProd<Arc<HeapRb<RetiredStream>>>,
    pcm_cons: Option<PcmCons>,

    state: PlayState,
    generation: u64,
    preroll_left: u32,

    // Gain state (volume^2 * normalization)
    current_gain: f32,
    target_gain: f32,
    gain_step: f32,
    gain_ramp_left: u32,

    // Cosine fade envelope state (0.0..=1.0)
    fade_level: f32,
    fade_from: f32,
    fade_to: f32,
    fade_pos: u32,
    fade_len: u32,
    _fade_mode: FadeMode,

    // 5ms anti-pop tail from last non-zero stereo sample
    tail_left: u32,
    tail_total: u32,
    tail_start: [f32; 2],
    last_sample: [f32; 2],

    // Audible audio tracking (used to skip shutdown fade/tail if output is already silent)
    silent_run_frames: u64,
    has_audio: bool,

    // Shutdown fade state
    shutdown_pos: u32,
    shutdown_total: u32,
    shutdown_continuous: bool,
}

impl AudioCallback {
    pub fn new_pair(output_rate: u32) -> (Self, CallbackHandle) {
        let rate = output_rate.max(8000);
        let shared = Arc::new(CallbackShared::new(rate));
        let cmd_rb = Arc::new(HeapRb::<CallbackCommand>::new(32));
        let (cmd_prod, cmd_cons) = cmd_rb.split();
        let retire_rb = Arc::new(HeapRb::<RetiredStream>::new(32));
        let (retire_prod, retire_cons) = retire_rb.split();

        let cb = Self {
            output_rate: rate,
            shared: Arc::clone(&shared),
            cmd_cons,
            retire_prod,
            pcm_cons: None,
            state: PlayState::Stopped,
            generation: 0,
            preroll_left: 0,
            current_gain: 1.0,
            target_gain: 1.0,
            gain_step: 0.0,
            gain_ramp_left: 0,
            fade_level: 1.0,
            fade_from: 1.0,
            fade_to: 1.0,
            fade_pos: 0,
            fade_len: 0,
            _fade_mode: FadeMode::Steady,
            tail_left: 0,
            tail_total: 0,
            tail_start: [0.0, 0.0],
            last_sample: [0.0, 0.0],
            silent_run_frames: 0,
            has_audio: false,
            shutdown_pos: 0,
            shutdown_total: 0,
            shutdown_continuous: false,
        };
        let handle = CallbackHandle {
            shared,
            cmd_prod,
            retire_cons,
        };
        (cb, handle)
    }

    #[inline]
    fn anti_pop_frames(&self) -> u32 {
        (self.output_rate / ANTI_POP_DIVISOR).max(1)
    }

    /// Processes pending lock-free commands, then fills `out` (interleaved stereo `f32`).
    ///
    /// Strictly lock-free and heap-allocation-free.
    pub fn render(&mut self, out: &mut [f32]) -> RenderReport {
        self.drain_commands();

        let frames = out.len() / CHANNELS;
        let used = frames * CHANNELS;
        let buf = &mut out[..used];
        buf.fill(0.0);

        if frames == 0 {
            return RenderReport {
                frames_written: 0,
                shutdown_complete: self.state == PlayState::ShutdownDone,
                natural_eof: self.shared.natural_eof_reached.load(Ordering::Acquire),
                has_audible_audio: self.has_audio,
            };
        }

        let mut frame_idx = 0usize;

        // 1. Finish any pending 5ms anti-pop tail from a previous track/seek/pause before new audio.
        while frame_idx < frames && self.tail_left > 0 {
            let k = frame_idx * CHANNELS;
            let frac = (self.tail_left.saturating_sub(1)) as f32 / (self.tail_total.max(1) as f32);
            buf[k] = self.tail_start[0] * frac;
            buf[k + 1] = self.tail_start[1] * frac;
            self.last_sample = [buf[k], buf[k + 1]];
            self.tail_left -= 1;
            frame_idx += 1;
        }

        // 2. Emit cold-start / rate-change silence pre-roll without advancing source cursor.
        while frame_idx < frames && self.preroll_left > 0 && self.state == PlayState::Playing {
            let k = frame_idx * CHANNELS;
            buf[k] = 0.0;
            buf[k + 1] = 0.0;
            self.last_sample = [0.0, 0.0];
            self.preroll_left -= 1;
            frame_idx += 1;
        }

        // 3. Render active playback / fade / shutdown frames.
        match self.state {
            PlayState::Playing | PlayState::FadingOutToPause => {
                while frame_idx < frames {
                    if self.state == PlayState::Paused {
                        break;
                    }
                    let mut sample = [0.0f32; 2];
                    let mut got_sample = false;
                    if let Some(cons) = self.pcm_cons.as_mut() {
                        if cons.occupied_len() >= CHANNELS {
                            let popped = cons.pop_slice(&mut sample);
                            if popped == CHANNELS {
                                got_sample = true;
                            }
                        }
                    }

                    if !got_sample {
                        if self.shared.producer_eof.load(Ordering::Acquire) {
                            // Natural end of track.
                            if self.last_sample[0] != 0.0 || self.last_sample[1] != 0.0 {
                                self.arm_tail(self.last_sample);
                            }
                            self.state = PlayState::Stopped;
                            self.shared.playing_state.store(false, Ordering::Release);
                            self.shared.natural_eof_reached.store(true, Ordering::Release);
                        } else {
                            self.shared.underruns.fetch_add(1, Ordering::Relaxed);
                        }
                        break;
                    }

                    self.shared
                        .output_frames_consumed
                        .fetch_add(1, Ordering::Release);

                    let gain = self.next_gain();
                    let env = self.next_fade_level();
                    let scale = gain * env;
                    let l = (sample[0] * scale).clamp(-1.0, 1.0);
                    let r = (sample[1] * scale).clamp(-1.0, 1.0);

                    let k = frame_idx * CHANNELS;
                    buf[k] = l;
                    buf[k + 1] = r;
                    self.last_sample = [l, r];
                    frame_idx += 1;

                    if self.state == PlayState::FadingOutToPause
                        && self.fade_pos >= self.fade_len
                    {
                        self.state = PlayState::Paused;
                        self.shared.playing_state.store(false, Ordering::Release);
                        self.shared
                            .pause_fade_completed
                            .store(true, Ordering::Release);
                        // Ensure zero-crossing 5ms tail if fade ended slightly non-zero.
                        if self.last_sample[0].abs() > 1e-6 || self.last_sample[1].abs() > 1e-6 {
                            self.arm_tail(self.last_sample);
                            while frame_idx < frames && self.tail_left > 0 {
                                let k2 = frame_idx * CHANNELS;
                                let frac = (self.tail_left.saturating_sub(1)) as f32
                                    / (self.tail_total.max(1) as f32);
                                buf[k2] = self.tail_start[0] * frac;
                                buf[k2 + 1] = self.tail_start[1] * frac;
                                self.last_sample = [buf[k2], buf[k2 + 1]];
                                self.tail_left -= 1;
                                frame_idx += 1;
                            }
                        } else {
                            self.last_sample = [0.0, 0.0];
                        }
                        break;
                    }
                }
            }
            PlayState::ShuttingDown => {
                if self.shutdown_continuous {
                    while frame_idx < frames && self.shutdown_pos < self.shutdown_total {
                        let mut sample = [0.0f32; 2];
                        let mut got_sample = false;
                        if let Some(cons) = self.pcm_cons.as_mut() {
                            if cons.occupied_len() >= CHANNELS {
                                got_sample = cons.pop_slice(&mut sample) == CHANNELS;
                            }
                        }
                        if !got_sample {
                            if self.last_sample[0] != 0.0 || self.last_sample[1] != 0.0 {
                                self.arm_tail(self.last_sample);
                                while frame_idx < frames && self.tail_left > 0 {
                                    let k = frame_idx * CHANNELS;
                                    let frac = (self.tail_left.saturating_sub(1)) as f32
                                        / (self.tail_total.max(1) as f32);
                                    buf[k] = self.tail_start[0] * frac;
                                    buf[k + 1] = self.tail_start[1] * frac;
                                    self.last_sample = [buf[k], buf[k + 1]];
                                    self.tail_left -= 1;
                                    frame_idx += 1;
                                }
                            }
                            self.shutdown_pos = self.shutdown_total;
                            break;
                        }

                        self.shared
                            .output_frames_consumed
                            .fetch_add(1, Ordering::Release);
                        let gain = self.next_gain();
                        let t = ((self.shutdown_pos + 1) as f64) / (self.shutdown_total as f64);
                        let cos_env = (0.5 + 0.5 * (PI * t).cos()) as f32;
                        let scale = gain * self.fade_level * cos_env;

                        let l = (sample[0] * scale).clamp(-1.0, 1.0);
                        let r = (sample[1] * scale).clamp(-1.0, 1.0);
                        let k = frame_idx * CHANNELS;
                        buf[k] = l;
                        buf[k + 1] = r;
                        self.last_sample = [l, r];
                        self.shutdown_pos += 1;
                        frame_idx += 1;
                    }
                    if self.shutdown_pos >= self.shutdown_total {
                        self.state = PlayState::ShutdownDone;
                        self.shared.shutdown_rendered.store(true, Ordering::Release);
                    }
                } else if self.tail_left == 0 {
                    self.state = PlayState::ShutdownDone;
                    self.shared.shutdown_rendered.store(true, Ordering::Release);
                }
            }
            PlayState::Stopped | PlayState::Paused | PlayState::ShutdownDone => {
                if self.tail_left == 0 {
                    self.last_sample = [0.0, 0.0];
                }
            }
        }

        self.update_audibility(buf);

        RenderReport {
            frames_written: frames,
            shutdown_complete: self.state == PlayState::ShutdownDone,
            natural_eof: self.shared.natural_eof_reached.load(Ordering::Acquire),
            has_audible_audio: self.has_audio,
        }
    }

    fn drain_commands(&mut self) {
        while let Some(cmd) = self.cmd_cons.try_pop() {
            match cmd {
                CallbackCommand::SwitchStream {
                    consumer,
                    generation,
                    source_rate,
                    start_source_frame,
                    preroll_frames,
                    play_immediately,
                    fade_in_frames,
                    gain,
                } => {
                    if self.state == PlayState::ShuttingDown
                        || self.state == PlayState::ShutdownDone
                    {
                        let _ = self.retire_prod.try_push(RetiredStream { consumer });
                        continue;
                    }
                    if let Some(old) = self.pcm_cons.take() {
                        let _ = self.retire_prod.try_push(RetiredStream { consumer: old });
                    }
                    // Isolate old audio tail with a 5ms anti-pop ramp if non-silent.
                    if self.has_audio
                        && (self.last_sample[0] != 0.0 || self.last_sample[1] != 0.0)
                    {
                        self.arm_tail(self.last_sample);
                    }
                    self.pcm_cons = Some(consumer);
                    self.generation = generation;
                    self.shared.active_generation.store(generation, Ordering::Release);
                    self.shared.source_rate.store(source_rate, Ordering::Release);
                    self.shared
                        .seek_base_source_frames
                        .store(start_source_frame, Ordering::Release);
                    self.shared.output_frames_consumed.store(0, Ordering::Release);
                    self.shared.natural_eof_reached.store(false, Ordering::Release);
                    self.shared
                        .pause_fade_completed
                        .store(false, Ordering::Release);
                    self.preroll_left = preroll_frames;

                    self.current_gain = gain;
                    self.target_gain = gain;
                    self.gain_ramp_left = 0;

                    if play_immediately {
                        self.state = PlayState::Playing;
                        self.shared.playing_state.store(true, Ordering::Release);
                        if fade_in_frames > 0 {
                            self.fade_level = 0.0;
                            self.arm_fade(1.0, fade_in_frames);
                        } else {
                            self.fade_level = 1.0;
                            self.fade_from = 1.0;
                            self.fade_to = 1.0;
                            self.fade_pos = 0;
                            self.fade_len = 0;
                        }
                    } else {
                        self.state = PlayState::Paused;
                        self.shared.playing_state.store(false, Ordering::Release);
                        self.fade_level = 0.0;
                        self.fade_from = 0.0;
                        self.fade_to = 0.0;
                        self.fade_pos = 0;
                        self.fade_len = 0;
                    }
                }
                CallbackCommand::Play { fade_in_frames } => {
                    if self.state == PlayState::ShuttingDown
                        || self.state == PlayState::ShutdownDone
                    {
                        continue;
                    }
                    if self.pcm_cons.is_some() {
                        self.state = PlayState::Playing;
                        self.shared.playing_state.store(true, Ordering::Release);
                        self.shared
                            .pause_fade_completed
                            .store(false, Ordering::Release);
                        self.shared.natural_eof_reached.store(false, Ordering::Release);
                        if fade_in_frames > 0 {
                            self.arm_fade(1.0, fade_in_frames);
                        } else {
                            let ramp = if self.fade_level < 1.0 {
                                self.anti_pop_frames()
                            } else {
                                0
                            };
                            self.arm_fade(1.0, ramp);
                        }
                    }
                }
                CallbackCommand::Pause { fade_out_frames } => {
                    if self.state == PlayState::ShuttingDown
                        || self.state == PlayState::ShutdownDone
                    {
                        continue;
                    }
                    if fade_out_frames > 0 && self.state == PlayState::Playing {
                        self.state = PlayState::FadingOutToPause;
                        self.arm_fade(0.0, fade_out_frames);
                    } else {
                        if self.last_sample[0] != 0.0 || self.last_sample[1] != 0.0 {
                            self.arm_tail(self.last_sample);
                        }
                        self.state = PlayState::Paused;
                        self.shared.playing_state.store(false, Ordering::Release);
                        self.shared
                            .pause_fade_completed
                            .store(true, Ordering::Release);
                        self.fade_level = 0.0;
                        self.fade_pos = 0;
                        self.fade_len = 0;
                    }
                }
                CallbackCommand::SeekFlush {
                    new_source_frame,
                    resume_after,
                    fade_in_frames,
                    seq,
                } => {
                    if let Some(cons) = self.pcm_cons.as_mut() {
                        cons.clear();
                    }
                    if self.last_sample[0] != 0.0 || self.last_sample[1] != 0.0 {
                        self.arm_tail(self.last_sample);
                    }
                    self.shared
                        .seek_base_source_frames
                        .store(new_source_frame, Ordering::Release);
                    self.shared.output_frames_consumed.store(0, Ordering::Release);
                    self.shared.natural_eof_reached.store(false, Ordering::Release);
                    self.shared.seek_applied_seq.store(seq, Ordering::Release);

                    if resume_after {
                        self.state = PlayState::Playing;
                        self.shared.playing_state.store(true, Ordering::Release);
                        let ramp = if fade_in_frames > 0 {
                            self.fade_level = 0.0;
                            fade_in_frames
                        } else {
                            self.fade_level = 0.0;
                            self.anti_pop_frames()
                        };
                        self.arm_fade(1.0, ramp);
                    } else {
                        self.state = PlayState::Paused;
                        self.shared.playing_state.store(false, Ordering::Release);
                        self.fade_level = 0.0;
                        self.fade_pos = 0;
                        self.fade_len = 0;
                    }
                }
                CallbackCommand::SetGain {
                    target_gain,
                    ramp_frames,
                } => {
                    self.target_gain = target_gain;
                    if ramp_frames == 0 || (self.current_gain - target_gain).abs() < 1e-7 {
                        self.current_gain = target_gain;
                        self.gain_step = 0.0;
                        self.gain_ramp_left = 0;
                    } else {
                        self.gain_ramp_left = ramp_frames;
                        self.gain_step = (target_gain - self.current_gain) / (ramp_frames as f32);
                    }
                }
                CallbackCommand::BeginShutdown { fade_out_frames } => {
                    if self.state == PlayState::ShuttingDown
                        || self.state == PlayState::ShutdownDone
                    {
                        continue;
                    }
                    self.shared.shutdown_requested.store(true, Ordering::Release);
                    self.shared.playing_state.store(false, Ordering::Release);

                    if !self.has_audio {
                        self.state = PlayState::ShutdownDone;
                        self.shared.shutdown_rendered.store(true, Ordering::Release);
                        continue;
                    }

                    if fade_out_frames > 0
                        && (self.state == PlayState::Playing
                            || self.state == PlayState::FadingOutToPause)
                        && self.preroll_left == 0
                    {
                        self.state = PlayState::ShuttingDown;
                        self.shutdown_continuous = true;
                        self.shutdown_pos = 0;
                        self.shutdown_total = fade_out_frames;
                    } else {
                        if self.last_sample[0] != 0.0 || self.last_sample[1] != 0.0 {
                            self.arm_tail(self.last_sample);
                        }
                        self.state = PlayState::ShuttingDown;
                        self.shutdown_continuous = false;
                        self.shutdown_pos = 0;
                        self.shutdown_total = 0;
                    }
                }
            }
        }
    }

    #[inline]
    fn arm_tail(&mut self, start: [f32; 2]) {
        self.tail_start = start;
        self.tail_total = self.anti_pop_frames();
        self.tail_left = self.tail_total;
    }

    #[inline]
    fn arm_fade(&mut self, to: f32, max_frames: u32) {
        let from = self.fade_level;
        let span = (to - from).abs();
        let scaled = ((max_frames as f64) * (span as f64)).round() as u32;
        if scaled == 0 || span < 1e-6 {
            self.fade_level = to;
            self.fade_from = to;
            self.fade_to = to;
            self.fade_pos = 0;
            self.fade_len = 0;
            self._fade_mode = FadeMode::Steady;
            return;
        }
        self.fade_from = from;
        self.fade_to = to;
        self.fade_pos = 0;
        self.fade_len = scaled;
        self._fade_mode = FadeMode::Ramping {
            from: 0,
            start_pos: 0,
        };
    }

    #[inline]
    fn next_fade_level(&mut self) -> f32 {
        if self.fade_len == 0 || self.fade_pos >= self.fade_len {
            self.fade_level = self.fade_to;
            return self.fade_level;
        }
        self.fade_pos += 1;
        let t = (self.fade_pos as f64) / (self.fade_len as f64);
        let ease = (0.5 - 0.5 * (PI * t).cos()) as f32;
        self.fade_level = self.fade_from + (self.fade_to - self.fade_from) * ease;
        self.fade_level
    }

    #[inline]
    fn next_gain(&mut self) -> f32 {
        if self.gain_ramp_left == 0 {
            return self.current_gain;
        }
        self.gain_ramp_left -= 1;
        if self.gain_ramp_left == 0 {
            self.current_gain = self.target_gain;
        } else {
            self.current_gain += self.gain_step;
        }
        self.current_gain
    }

    fn update_audibility(&mut self, buf: &[f32]) {
        let mut any_nonzero = false;
        let mut trailing_silent = 0u64;
        for frame in buf.chunks_exact(CHANNELS).rev() {
            if frame[0] != 0.0 || frame[1] != 0.0 {
                any_nonzero = true;
                break;
            }
            trailing_silent += 1;
        }

        let frames = (buf.len() / CHANNELS) as u64;
        if any_nonzero {
            self.has_audio = true;
            self.silent_run_frames = trailing_silent;
        } else {
            self.silent_run_frames = self.silent_run_frames.saturating_add(frames);
        }

        // Once 250ms of silence have passed, no audible tail remains in device buffers.
        let lookahead_frames = (self.output_rate as u64 / 4).max(1);
        if self.silent_run_frames >= lookahead_frames {
            self.has_audio = false;
        }
        self.shared
            .has_audible_output
            .store(self.has_audio, Ordering::Release);
    }
}
