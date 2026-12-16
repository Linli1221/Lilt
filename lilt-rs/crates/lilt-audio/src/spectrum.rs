use std::f32::consts::PI as F32_PI;
use std::f64::consts::PI as F64_PI;
use std::sync::Mutex;

use lilt_core::SPECTRUM_BANDS;

pub const FFT_SIZE: usize = 1024;
const MAX_SPECTRUM_CHUNKS: usize = 2048;

#[derive(Clone, Copy, Default)]
struct Complex {
    re: f64,
    im: f64,
}

impl Complex {
    #[inline]
    fn new(re: f64, im: f64) -> Self {
        Self { re, im }
    }

    #[inline]
    fn add(self, rhs: Self) -> Self {
        Self {
            re: self.re + rhs.re,
            im: self.im + rhs.im,
        }
    }

    #[inline]
    fn sub(self, rhs: Self) -> Self {
        Self {
            re: self.re - rhs.re,
            im: self.im - rhs.im,
        }
    }

    #[inline]
    fn mul(self, rhs: Self) -> Self {
        Self {
            re: self.re * rhs.re - self.im * rhs.im,
            im: self.re * rhs.im + self.im * rhs.re,
        }
    }

    #[inline]
    fn mag(self) -> f64 {
        (self.re * self.re + self.im * self.im).sqrt()
    }
}

#[derive(Clone)]
struct SpectrumChunk {
    at: i64,
    pcm: [f32; FFT_SIZE],
    bands: [f32; SPECTRUM_BANDS],
    analyzed: bool,
}

impl Default for SpectrumChunk {
    fn default() -> Self {
        Self {
            at: -1,
            pcm: [0.0; FFT_SIZE],
            bands: [0.0; SPECTRUM_BANDS],
            analyzed: false,
        }
    }
}

struct SpectrumInner {
    chunks: Vec<SpectrumChunk>,
    epoch: u64,
    last_at: i64,
    last: [f32; SPECTRUM_BANDS],
    max_lag: i64,
    window: [f32; FFT_SIZE],
    twiddles: Vec<Complex>,
    work: Vec<Complex>,
    edges: [usize; SPECTRUM_BANDS + 1],
    acc: Vec<f32>,
    acc_at: i64,
}

/// Demand-driven, bounded-memory 1024-point FFT spectrum analyzer matching Go `stream.go`.
///
/// Decoded stereo PCM is accumulated into mono 1024-sample chunks in a bounded ring buffer.
/// No FFT work is performed unless [`SpectrumAnalyzer::levels_at`] is queried.
pub struct SpectrumAnalyzer {
    inner: Mutex<SpectrumInner>,
}

impl SpectrumAnalyzer {
    pub fn new(sample_rate: u32) -> Self {
        let rate = sample_rate.max(8000) as usize;
        let num_chunks = MAX_SPECTRUM_CHUNKS.min((rate * 2 / FFT_SIZE + 4).max(8));
        let max_lag = ((rate as i64) / (FFT_SIZE as i64) / 10 + 1).max(4);

        let mut window = [0.0f32; FFT_SIZE];
        for (i, w) in window.iter_mut().enumerate() {
            *w = (0.5 - 0.5 * (2.0 * F32_PI * i as f32 / (FFT_SIZE - 1) as f32).cos()) as f32;
        }

        let mut twiddles = Vec::with_capacity(FFT_SIZE / 2);
        for k in 0..(FFT_SIZE / 2) {
            let angle = -2.0 * F64_PI * (k as f64) / (FFT_SIZE as f64);
            twiddles.push(Complex::new(angle.cos(), angle.sin()));
        }

        let mut edges = [0usize; SPECTRUM_BANDS + 1];
        let lo = 40.0f64.ln();
        let hi = 14_000.0f64.ln();
        for (i, edge) in edges.iter_mut().enumerate() {
            let freq = (lo + (hi - lo) * (i as f64) / (SPECTRUM_BANDS as f64)).exp();
            let bin = (freq * (FFT_SIZE as f64) / (rate as f64)) as usize;
            *edge = bin.clamp(1, FFT_SIZE / 2 - 1);
        }
        for i in 1..edges.len() {
            edges[i] = edges[i].max(edges[i - 1] + 1);
        }

        Self {
            inner: Mutex::new(SpectrumInner {
                chunks: vec![SpectrumChunk::default(); num_chunks],
                epoch: 0,
                last_at: -1,
                last: [0.0; SPECTRUM_BANDS],
                max_lag,
                window,
                twiddles,
                work: vec![Complex::default(); FFT_SIZE],
                edges,
                acc: Vec::with_capacity(FFT_SIZE),
                acc_at: -1,
            }),
        }
    }

    /// Feeds interleaved stereo PCM decoded starting at `frame_pos`.
    pub fn feed(&self, mut frame_pos: i64, mut stereo: &[f32]) {
        if stereo.len() < 2 {
            return;
        }
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        if inner.acc_at < 0 || frame_pos != inner.acc_at + inner.acc.len() as i64 {
            inner.acc.clear();
            let rem = frame_pos.rem_euclid(FFT_SIZE as i64);
            let skip = (FFT_SIZE as i64 - rem) % (FFT_SIZE as i64);
            let skip_samples = (skip as usize).saturating_mul(2);
            if skip_samples >= stereo.len() {
                inner.acc_at = -1;
                return;
            }
            stereo = &stereo[skip_samples..];
            frame_pos += skip;
            inner.acc_at = frame_pos;
        }

        for pair in stereo.chunks_exact(2) {
            let mono = 0.5 * (pair[0] + pair[1]);
            inner.acc.push(mono);
            if inner.acc.len() == FFT_SIZE {
                let chunk_idx = inner.acc_at / (FFT_SIZE as i64);
                let ring_len = inner.chunks.len() as i64;
                let slot = chunk_idx.rem_euclid(ring_len) as usize;
                if inner.chunks[slot].at != chunk_idx {
                    let SpectrumInner { chunks, acc, .. } = &mut *inner;
                    chunks[slot].at = chunk_idx;
                    chunks[slot].analyzed = false;
                    chunks[slot].pcm.copy_from_slice(acc);
                }
                inner.acc_at += FFT_SIZE as i64;
                inner.acc.clear();
            }
        }
    }

    /// Invalidates cached display state on seek while preserving valid PCM chunks.
    pub fn on_seek(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.epoch = inner.epoch.wrapping_add(1);
            inner.last_at = -1;
            inner.acc_at = -1;
            inner.acc.clear();
        }
    }

    /// Returns `(bands, bass_energy, ready)` for `frame_pos`.
    pub fn levels_at(&self, frame_pos: i64) -> ([f32; SPECTRUM_BANDS], f32, bool) {
        if frame_pos < 0 {
            return ([0.0; SPECTRUM_BANDS], 0.0, false);
        }
        let Ok(mut inner) = self.inner.lock() else {
            return ([0.0; SPECTRUM_BANDS], 0.0, false);
        };
        let c = frame_pos / (FFT_SIZE as i64);
        let ring_len = inner.chunks.len() as i64;
        let slot = c.rem_euclid(ring_len) as usize;
        let inner = &mut *inner;

        if inner.chunks[slot].at != c {
            let recent = if inner.last_at >= 0
                && inner.last_at <= c
                && (c - inner.last_at) <= inner.max_lag
            {
                inner.last
            } else {
                [0.0; SPECTRUM_BANDS]
            };
            return (recent, compute_bass_energy(&recent), false);
        }

        if !inner.chunks[slot].analyzed {
            let pcm = inner.chunks[slot].pcm;
            let bands = analyze_chunk(
                &pcm,
                &inner.window,
                &inner.twiddles,
                &inner.edges,
                &mut inner.work,
            );
            inner.chunks[slot].bands = bands;
            inner.chunks[slot].analyzed = true;
        }

        let bands = inner.chunks[slot].bands;
        inner.last_at = c;
        inner.last = bands;
        (bands, compute_bass_energy(&bands), true)
    }

    pub fn chunk_capacity(&self) -> usize {
        self.inner.lock().map(|g| g.chunks.len()).unwrap_or(0)
    }
}

#[inline]
pub fn compute_bass_energy(bands: &[f32; SPECTRUM_BANDS]) -> f32 {
    (bands[0] * 0.5 + bands[1] * 0.35 + bands[2] * 0.15).clamp(0.0, 1.0)
}

fn analyze_chunk(
    pcm: &[f32; FFT_SIZE],
    window: &[f32; FFT_SIZE],
    twiddles: &[Complex],
    edges: &[usize; SPECTRUM_BANDS + 1],
    work: &mut [Complex],
) -> [f32; SPECTRUM_BANDS] {
    for i in 0..FFT_SIZE {
        work[i] = Complex::new((pcm[i] * window[i]) as f64, 0.0);
    }
    fft_radix2(work, twiddles);

    let mut bands = [0.0f32; SPECTRUM_BANDS];
    for b in 0..SPECTRUM_BANDS {
        let lo = edges[b];
        let hi = edges[b + 1].min(FFT_SIZE / 2);
        if hi <= lo {
            continue;
        }
        let mut sum = 0.0f64;
        for item in &work[lo..hi] {
            sum += item.mag();
        }
        let mut mag = sum / ((hi - lo) as f64) / ((FFT_SIZE / 4) as f64);
        mag *= 1.0 + (b as f64) / 6.0;
        let db = 20.0 * (mag + 1e-9).log10();
        bands[b] = ((db + 60.0) / 52.0).clamp(0.0, 1.0) as f32;
    }
    bands
}

fn fft_radix2(x: &mut [Complex], twiddles: &[Complex]) {
    let n = x.len();
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while (j & bit) != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            x.swap(i, j);
        }
    }

    let mut size = 2usize;
    while size <= n {
        let half = size >> 1;
        let step = n / size;
        let mut start = 0usize;
        while start < n {
            for k in 0..half {
                let a = x[start + k];
                let b = x[start + k + half].mul(twiddles[k * step]);
                x[start + k] = a.add(b);
                x[start + k + half] = a.sub(b);
            }
            start += size;
        }
        size <<= 1;
    }
}
