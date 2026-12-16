//! Low-latency WASAPI audio output, symphonia decoding, rubato resampling, and cosine fading.

pub mod decoder;
pub mod engine;
pub mod error;
pub mod mixer;
pub mod resampler;
pub mod spectrum;
pub mod wasapi;

pub use decoder::{BytesMediaSource, DecodeOutcome, DecodedTrackInfo, FileMediaSource, SymphoniaDecoder};
pub use engine::{AudioOutput, OnEndCallback, SHUTDOWN_EXTRA_WAIT};
pub use error::{AudioError, Result};
pub use mixer::{
    AudioCallback, CallbackCommand, CallbackHandle, CallbackShared, RenderReport, CHANNELS,
    DEFAULT_FADE_DURATION,
};
pub use resampler::SincResampler;
pub use spectrum::{compute_bass_energy, SpectrumAnalyzer, FFT_SIZE};
pub use wasapi::{
    clamp_sample_rate, AudioDevice, AudioDeviceFactory, AudioOutputConfig, DeviceFormat,
    DeviceSampleFormat, DeviceWriteStatus, WasapiDeviceFactory, WasapiMode, DEFAULT_SAMPLE_RATE,
    MAX_SAMPLE_RATE, MIN_SAMPLE_RATE,
};
