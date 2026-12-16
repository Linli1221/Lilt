use thiserror::Error;

/// Shared error type across all Lilt crates.
#[derive(Debug, Error)]
pub enum LiltError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("network error: {0}")]
    Network(String),

    #[error("QQ Music protocol error (module={module}, method={method}, code={code}, subcode={subcode})")]
    Protocol {
        code: i64,
        subcode: i64,
        module: String,
        method: String,
    },

    #[error("authentication required: {0}")]
    AuthRequired(String),

    #[error("track unavailable: {0}")]
    Unavailable(String),

    #[error("operation not supported: {0}")]
    Unsupported(String),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("operation cancelled")]
    Cancelled,

    #[error("audio error: {0}")]
    Audio(String),

    #[error("update error: {0}")]
    Update(String),

    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, LiltError>;
