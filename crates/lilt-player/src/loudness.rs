use lilt_core::{StreamInfo, VolumeBalanceMode};

/// Preamp boost (in dB) applied for each volume balance level before anti-clipping.
#[inline]
pub fn norm_preamp_db(mode: VolumeBalanceMode) -> f64 {
    match mode {
        VolumeBalanceMode::Off => 0.0,
        VolumeBalanceMode::Quiet => 1.0,
        VolumeBalanceMode::Standard => 4.0,
        VolumeBalanceMode::High => 7.0,
    }
}

/// Computes the linear normalization multiplier for `stream` under `mode`,
/// limiting gain by `1.0 / peak` when `peak > 0.0` to prevent clipping.
pub fn norm_gain(stream: Option<&StreamInfo>, mode: VolumeBalanceMode) -> f64 {
    if mode == VolumeBalanceMode::Off {
        return 1.0;
    }
    let Some(st) = stream else {
        return 1.0;
    };
    if st.gain == 0.0 && st.peak == 0.0 {
        return 1.0;
    }
    let g = 10.0f64.powf((st.gain + norm_preamp_db(mode)) / 20.0);
    if st.peak > 0.0 {
        g.min(1.0 / st.peak)
    } else {
        g
    }
}

/// Computes total linear output gain (`volume^2 * norm_gain`), matching Go `player.go`.
#[inline]
pub fn effective_gain(volume: f64, stream: Option<&StreamInfo>, mode: VolumeBalanceMode) -> f32 {
    let v = volume.clamp(0.0, 1.0);
    ((v * v) * norm_gain(stream, mode)) as f32
}

/// Returns a new `StreamInfo` copy with updated loudness without mutating any shared stream metadata.
pub fn with_loudness(info: &StreamInfo, gain: f64, peak: f64) -> StreamInfo {
    let mut copy = info.clone();
    copy.gain = gain;
    copy.peak = peak;
    copy
}
