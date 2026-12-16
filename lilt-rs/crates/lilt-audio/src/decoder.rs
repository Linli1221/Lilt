use std::io::{Cursor, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use symphonia::core::audio::GenericAudioBufferRef;
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::Timestamp;

use crate::error::{AudioError, Result};

/// Metadata describing a decoded audio stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodedTrackInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub total_frames: Option<u64>,
    pub bits_per_sample: Option<u32>,
    pub format_name: &'static str,
}

/// Outcome of a single decode step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeOutcome {
    /// Produced `frames` stereo interleaved frames (`frames * 2` `f32` samples) starting at `frame_pos`.
    Frames { frame_pos: u64, frames: usize },
    /// Reached end of stream.
    Eof,
}

/// In-memory `MediaSource` backed by `Arc<[u8]>`.
pub struct BytesMediaSource {
    cursor: Cursor<Arc<[u8]>>,
    len: u64,
}

impl BytesMediaSource {
    pub fn new(bytes: Arc<[u8]>) -> Self {
        let len = bytes.len() as u64;
        Self {
            cursor: Cursor::new(bytes),
            len,
        }
    }
}

impl Read for BytesMediaSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.cursor.read(buf)
    }
}

impl Seek for BytesMediaSource {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.cursor.seek(pos)
    }
}

impl MediaSource for BytesMediaSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.len)
    }
}

/// File-backed `MediaSource` that closes cleanly on drop.
pub struct FileMediaSource {
    file: std::fs::File,
    len: u64,
}

impl FileMediaSource {
    pub fn new(file: std::fs::File) -> Result<Self> {
        let len = file.metadata()?.len();
        Ok(Self { file, len })
    }
}

impl Read for FileMediaSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.file.read(buf)
    }
}

impl Seek for FileMediaSource {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.file.seek(pos)
    }
}

impl MediaSource for FileMediaSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.len)
    }
}

/// Symphonia-backed audio decoder supporting MP3, FLAC (including Hi-Res up to 384 kHz),
/// AAC/M4A, WAV, and PCM with zero steady-state per-packet heap allocations.
pub struct SymphoniaDecoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    info: DecodedTrackInfo,
    is_flac: bool,
    current_frame: u64,
    skip_frames: u64,
    /// Pre-allocated scratch buffer for interleaved f32 conversion before stereo extraction.
    scratch_interleaved: Vec<f32>,
}

impl SymphoniaDecoder {
    /// Opens a `MediaSource` with an optional file extension hint (`"mp3"`, `"flac"`, etc.)
    /// and optional duration hint in milliseconds (used when container headers lack total frame count).
    ///
    /// If `seek_gate` is provided, it is disabled during container probing so streaming sources do
    /// not block waiting for trailing ID3v1/APEv2 tags before playback begins, then re-enabled.
    pub fn open(
        source: Box<dyn MediaSource>,
        ext_hint: Option<&str>,
        duration_hint_ms: Option<u64>,
        seek_gate: Option<Arc<AtomicBool>>,
    ) -> Result<Self> {
        if let Some(gate) = &seek_gate {
            gate.store(false, Ordering::Release);
        }

        let mut hint = Hint::new();
        if let Some(ext) = ext_hint {
            if !ext.is_empty() {
                hint.with_extension(ext);
            }
        }

        let mss = MediaSourceStream::new(source, MediaSourceStreamOptions::default());
        let format_opts = FormatOptions::default();
        let meta_opts = MetadataOptions::default();

        let format = symphonia::default::get_probe()
            .probe(&hint, mss, format_opts, meta_opts)
            .map_err(|e| AudioError::Unsupported(e.to_string()))?;

        if let Some(gate) = &seek_gate {
            gate.store(true, Ordering::Release);
        }

        let track = format
            .default_track(TrackType::Audio)
            .ok_or_else(|| AudioError::Unsupported("no audio track found".into()))?;

        let track_id = track.id;
        let audio_params = match &track.codec_params {
            Some(symphonia::core::codecs::CodecParameters::Audio(p)) => p.clone(),
            _ => return Err(AudioError::Unsupported("missing audio codec parameters".into())),
        };

        let decoder_opts = AudioDecoderOptions::default().gapless(true).verify(false);
        let mut decoder = symphonia::default::get_codecs()
            .make_audio_decoder(&audio_params, &decoder_opts)
            .map_err(|e| AudioError::Unsupported(e.to_string()))?;

        // Read updated parameters (e.g. FLAC StreamInfo populated during decoder instantiation).
        let updated = decoder.codec_params().clone();
        let sample_rate = updated
            .sample_rate
            .or(audio_params.sample_rate)
            .ok_or_else(|| AudioError::Unsupported("missing sample rate".into()))?;
        let channels = updated
            .channels
            .as_ref()
            .or(audio_params.channels.as_ref())
            .map(|c| c.count() as u16)
            .unwrap_or(2);
        if channels == 0 || sample_rate == 0 {
            return Err(AudioError::Unsupported("invalid channel count or sample rate".into()));
        }

        let container_frames = track.num_frames.or_else(|| {
            track.duration.and_then(|dur| {
                let tb = track.time_base?;
                if tb.numer.get() == 1 && tb.denom.get() == sample_rate {
                    Some(dur.get())
                } else {
                    let t = tb.calc_duration(dur)?;
                    Some((t.as_secs_f64() * (sample_rate as f64)).round() as u64)
                }
            })
        });

        let total_frames = container_frames.or_else(|| {
            duration_hint_ms
                .filter(|&ms| ms > 0)
                .map(|ms| ms.saturating_mul(sample_rate as u64) / 1000)
        });

        let max_frames = updated
            .max_frames_per_packet
            .or(audio_params.max_frames_per_packet)
            .unwrap_or(8192) as usize;
        let scratch_len = max_frames.max(4096) * (channels as usize).max(2);

        let format_name = format.format_info().short_name;
        let is_flac = format_name.eq_ignore_ascii_case("flac");
        let bits_per_sample = updated.bits_per_sample.or(audio_params.bits_per_sample);

        // If `make_audio_decoder` didn't have `n_frames`, leave `decoder` ready.
        let _ = &mut decoder;

        Ok(Self {
            format,
            decoder,
            track_id,
            info: DecodedTrackInfo {
                sample_rate,
                channels,
                total_frames,
                bits_per_sample,
                format_name,
            },
            is_flac,
            current_frame: 0,
            skip_frames: 0,
            scratch_interleaved: Vec::with_capacity(scratch_len),
        })
    }

    pub fn info(&self) -> DecodedTrackInfo {
        self.info
    }

    pub fn current_frame(&self) -> u64 {
        self.current_frame
    }

    /// Seeks to `target_frame` (in source sample rate frames), clamping to valid bounds
    /// and discarding any preceding frames within the seeked packet so the next decoded
    /// frame aligns on `target_frame`.
    pub fn seek_to_frame(&mut self, target_frame: u64) -> Result<u64> {
        let clamped = if let Some(total) = self.info.total_frames {
            target_frame.min(total)
        } else {
            target_frame
        };

        let seeked = self
            .format
            .seek(
                SeekMode::Accurate,
                SeekTo::Timestamp {
                    ts: Timestamp::new(clamped.min(i64::MAX as u64) as i64),
                    track_id: self.track_id,
                },
            )
            .map_err(|e| AudioError::Seek(e.to_string()))?;

        self.decoder.reset();
        let actual = seeked.actual_ts.get();
        let required = seeked.required_ts.get();
        self.skip_frames = required.saturating_sub(actual).max(0) as u64;
        self.current_frame = clamped;
        Ok(self.current_frame)
    }

    /// Decodes the next packet into `stereo_out` (clearing it first while reusing its capacity).
    /// Returns [`DecodeOutcome::Frames`] with the stereo frame count and start frame index,
    /// or [`DecodeOutcome::Eof`] when the stream finishes.
    pub fn decode_next(&mut self, stereo_out: &mut Vec<f32>) -> Result<DecodeOutcome> {
        stereo_out.clear();

        loop {
            if self.is_flac {
                if let Some(total) = self.info.total_frames {
                    if total > 0 && self.current_frame >= total {
                        return Ok(DecodeOutcome::Eof);
                    }
                }
            }

            let packet = match self.format.next_packet() {
                Ok(Some(pkt)) => pkt,
                Ok(None) => return Ok(DecodeOutcome::Eof),
                Err(SymphoniaError::IoError(err))
                    if err.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(DecodeOutcome::Eof);
                }
                Err(SymphoniaError::ResetRequired) => {
                    self.decoder.reset();
                    continue;
                }
                Err(err) => {
                    // QQ FLAC files may carry trailing ID3/APE tags after the declared samples.
                    if self.is_flac {
                        if let Some(total) = self.info.total_frames {
                            if total > 0 && self.current_frame >= total {
                                return Ok(DecodeOutcome::Eof);
                            }
                        }
                    }
                    return Err(AudioError::Decode(err.to_string()));
                }
            };

            if packet.track_id != self.track_id {
                continue;
            }

            let decoded = match self.decoder.decode_ref(&packet.as_packet_ref()) {
                Ok(buf) => buf,
                Err(SymphoniaError::DecodeError(msg)) => {
                    tracing::debug!(error = msg, "skipping corrupt audio packet");
                    continue;
                }
                Err(SymphoniaError::ResetRequired) => {
                    self.decoder.reset();
                    continue;
                }
                Err(err) => return Err(AudioError::Decode(err.to_string())),
            };

            let frames = decoded.frames();
            if frames == 0 {
                continue;
            }

            let ch = decoded.num_planes().max(1);
            let drop_frames = (self.skip_frames as usize).min(frames);
            self.skip_frames -= drop_frames as u64;
            if drop_frames >= frames {
                continue;
            }

            let mut keep_frames = frames - drop_frames;
            if self.is_flac {
                if let Some(total) = self.info.total_frames {
                    if total > 0 {
                        let remaining = total.saturating_sub(self.current_frame) as usize;
                        keep_frames = keep_frames.min(remaining);
                        if keep_frames == 0 {
                            return Ok(DecodeOutcome::Eof);
                        }
                    }
                }
            }

            copy_to_stereo_f32(&decoded, ch, drop_frames, keep_frames, &mut self.scratch_interleaved, stereo_out);

            let start_pos = self.current_frame;
            self.current_frame += keep_frames as u64;
            return Ok(DecodeOutcome::Frames {
                frame_pos: start_pos,
                frames: keep_frames,
            });
        }
    }
}

fn copy_to_stereo_f32(
    buf: &GenericAudioBufferRef<'_>,
    src_channels: usize,
    drop_frames: usize,
    keep_frames: usize,
    scratch: &mut Vec<f32>,
    stereo_out: &mut Vec<f32>,
) {
    let total_frames = buf.frames();
    let needed_interleaved = total_frames * src_channels;
    if scratch.len() < needed_interleaved {
        scratch.resize(needed_interleaved, 0.0);
    }
    buf.copy_to_slice_interleaved(&mut scratch[..needed_interleaved]);

    let start_sample = drop_frames * src_channels;
    let needed_stereo = keep_frames * 2;
    stereo_out.clear();
    if stereo_out.capacity() < needed_stereo {
        stereo_out.reserve(needed_stereo - stereo_out.capacity());
    }

    match src_channels {
        1 => {
            for &s in &scratch[start_sample..start_sample + keep_frames] {
                stereo_out.push(s);
                stereo_out.push(s);
            }
        }
        2 => {
            let end_sample = start_sample + keep_frames * 2;
            stereo_out.extend_from_slice(&scratch[start_sample..end_sample]);
        }
        n => {
            for frame_idx in 0..keep_frames {
                let base = start_sample + frame_idx * n;
                stereo_out.push(scratch[base]);
                stereo_out.push(scratch[base + 1]);
            }
        }
    }
}
