use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{
    Async, FixedAsync, Indexing, Resampler, SincInterpolationParameters, SincInterpolationType,
    WindowFunction,
};

use crate::error::{AudioError, Result};

pub const RESAMPLE_CHUNK_FRAMES: usize = 1024;
const CHANNELS: usize = 2;

/// Zero-steady-state-allocation stereo Sinc resampler backed by `rubato::Async<f32>`.
pub struct SincResampler {
    inner: Async<f32>,
    input_rate: u32,
    output_rate: u32,
    input_buf: Vec<f32>,
    input_frames_buffered: usize,
    output_scratch: Vec<f32>,
    total_in_frames: u64,
    total_out_frames: u64,
}

impl SincResampler {
    pub fn new(input_rate: u32, output_rate: u32) -> Result<Self> {
        if input_rate == 0 || output_rate == 0 {
            return Err(AudioError::Resampler(format!(
                "invalid sample rate {input_rate} -> {output_rate}"
            )));
        }
        let ratio = output_rate as f64 / input_rate as f64;
        let params = SincInterpolationParameters {
            sinc_len: 128,
            f_cutoff: None,
            interpolation: SincInterpolationType::Cubic,
            oversampling_factor: 128,
            window: WindowFunction::BlackmanHarris2,
        };
        let inner = Async::<f32>::new_sinc(
            ratio,
            1.0,
            &params,
            RESAMPLE_CHUNK_FRAMES,
            CHANNELS,
            FixedAsync::Input,
        )
        .map_err(|e| AudioError::Resampler(e.to_string()))?;

        let max_in = inner.input_frames_max().max(RESAMPLE_CHUNK_FRAMES);
        let max_out = inner.output_frames_max().max(64);
        Ok(Self {
            inner,
            input_rate,
            output_rate,
            input_buf: vec![0.0; max_in * CHANNELS],
            input_frames_buffered: 0,
            output_scratch: vec![0.0; max_out * CHANNELS],
            total_in_frames: 0,
            total_out_frames: 0,
        })
    }

    pub fn input_rate(&self) -> u32 {
        self.input_rate
    }

    pub fn output_rate(&self) -> u32 {
        self.output_rate
    }

    pub fn ratio(&self) -> f64 {
        self.inner.resample_ratio()
    }

    pub fn output_delay_frames(&self) -> usize {
        self.inner.output_delay()
    }

    pub fn reset(&mut self) {
        self.inner.reset();
        self.input_frames_buffered = 0;
        self.input_buf.fill(0.0);
        self.total_in_frames = 0;
        self.total_out_frames = 0;
    }

    /// Feeds interleaved stereo frames at `input_rate` and appends resampled frames at `output_rate`
    /// into `dst` (caller should `dst.clear()` before calling; capacity is reused).
    pub fn process_interleaved(&mut self, src: &[f32], dst: &mut Vec<f32>) -> Result<()> {
        let mut src_offset = 0usize;
        let total_src_samples = src.len() - (src.len() % CHANNELS);
        self.total_in_frames += (total_src_samples / CHANNELS) as u64;

        while src_offset < total_src_samples {
            let needed_frames = self.inner.input_frames_next();
            let missing_frames = needed_frames.saturating_sub(self.input_frames_buffered);
            let avail_frames = (total_src_samples - src_offset) / CHANNELS;
            let take_frames = missing_frames.min(avail_frames);

            if take_frames > 0 {
                let dst_start = self.input_frames_buffered * CHANNELS;
                let count = take_frames * CHANNELS;
                self.input_buf[dst_start..dst_start + count]
                    .copy_from_slice(&src[src_offset..src_offset + count]);
                self.input_frames_buffered += take_frames;
                src_offset += count;
            }

            if self.input_frames_buffered < needed_frames {
                break;
            }

            self.run_chunk(needed_frames, None, dst)?;
            self.input_frames_buffered = 0;
        }
        Ok(())
    }

    /// Flushes any buffered partial frames and the Sinc filter delay at end-of-stream.
    pub fn flush(&mut self, dst: &mut Vec<f32>) -> Result<()> {
        let start_len = dst.len();
        if self.input_frames_buffered > 0 {
            let partial = self.input_frames_buffered;
            let needed = self.inner.input_frames_next();
            if partial < needed {
                let start = partial * CHANNELS;
                let end = needed * CHANNELS;
                self.input_buf[start..end].fill(0.0);
            }
            self.run_chunk(needed, Some(partial), dst)?;
            self.input_frames_buffered = 0;
        }

        // Pump enough zero-filled chunks to flush filter latency tail cleanly.
        let mut remaining_delay = self.inner.output_delay();
        while remaining_delay > 0 {
            let needed = self.inner.input_frames_next();
            self.input_buf[..needed * CHANNELS].fill(0.0);
            let produced = self.run_chunk(needed, Some(0), dst)?;
            if produced == 0 {
                break;
            }
            remaining_delay = remaining_delay.saturating_sub(produced);
        }

        // Trim extra chunk-alignment silence past expected resampled length + filter delay.
        let expected_total = ((self.total_in_frames as f64) * self.ratio()).round() as u64
            + (self.inner.output_delay() as u64);
        if self.total_out_frames > expected_total {
            let excess_frames = (self.total_out_frames - expected_total) as usize;
            let max_trim = (dst.len().saturating_sub(start_len)) / CHANNELS;
            let trim = excess_frames.min(max_trim);
            if trim > 0 {
                dst.truncate(dst.len() - trim * CHANNELS);
                self.total_out_frames -= trim as u64;
            }
        }
        Ok(())
    }

    fn run_chunk(
        &mut self,
        input_frames: usize,
        partial_len: Option<usize>,
        dst: &mut Vec<f32>,
    ) -> Result<usize> {
        let out_frames = self.inner.output_frames_next();
        if self.output_scratch.len() < out_frames * CHANNELS {
            self.output_scratch.resize(out_frames * CHANNELS, 0.0);
        }

        let in_adapter = InterleavedSlice::new(&self.input_buf[..input_frames * CHANNELS], CHANNELS, input_frames)
            .map_err(|e| AudioError::Resampler(e.to_string()))?;
        let mut out_adapter = InterleavedSlice::new_mut(
            &mut self.output_scratch[..out_frames * CHANNELS],
            CHANNELS,
            out_frames,
        )
        .map_err(|e| AudioError::Resampler(e.to_string()))?;

        let indexing = partial_len.map(|n| Indexing::new().partial_len(n));
        let (_consumed, produced) = self
            .inner
            .process_into_buffer(&in_adapter, &mut out_adapter, indexing.as_ref())
            .map_err(|e| AudioError::Resampler(e.to_string()))?;

        dst.extend_from_slice(&self.output_scratch[..produced * CHANNELS]);
        self.total_out_frames += produced as u64;
        Ok(produced)
    }
}
