//! QQ Music API client, QRC decryption, and Windows credential session persistence.

pub mod auth;
pub mod auth_device;
pub mod auth_response;
pub mod catalog;
pub mod client;
pub mod error;
pub mod library;
pub mod loudness;
pub mod models;
pub mod playback;
pub mod playlist_paging;
pub mod qrc;
pub mod registry;
pub mod search;
pub mod search_gate;
pub mod secret;
pub mod singleflight;
pub mod stream_format;

pub use auth::QrCheckResult;
pub use client::{ClientConfig, HttpTransport, QqMusicClient, RawHttpResponse};
pub use error::{ProtocolError, QqError, SearchCooldownError, SearchFilterError};
pub use models::{sized, Session, WechatDevice};
pub use playback::QqMusicApi;
pub use qrc::{decode_gbk_or_utf8, decode_qrc, QrcError};
pub use registry::MediaRegistry;
pub use search::{append_search_result, QqSearchSource};
pub use secret::{
    default_secret_dir, read_session_secret, session_rename_path, write_session_secret,
    MemorySecrets, SecretError, SessionSecrets,
};
#[cfg(target_os = "windows")]
pub use secret::WindowsCredentialStore;
