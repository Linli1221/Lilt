use thiserror::Error;

/// Errors returned by `lilt-audio` decoding, resampling, and output operations.
#[derive(Debug, Error)]
pub enum AudioError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("unsupported audio format or codec: {0}")]
    Unsupported(String),

    #[error("decode error: {0}")]
    Decode(String),

    #[error("seek error: {0}")]
    Seek(String),

    #[error("resampler error: {0}")]
    Resampler(String),

    #[error("audio device error: {0}")]
    Device(String),

    #[error("audio output has been shut down")]
    ShutDown,
}

impl From<AudioError> for lilt_core::LiltError {
    fn from(err: AudioError) -> Self {
        match err {
            AudioError::Io(e) => lilt_core::LiltError::Io(e),
            other => lilt_core::LiltError::Audio(other.to_string()),
        }
    }
}

pub type Result<T> = std::result::Result<T, AudioError>;
