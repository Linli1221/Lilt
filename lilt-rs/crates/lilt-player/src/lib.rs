//! Playback controller, streaming LRU disk cache, cache migration/move,
//! loudness normalization, and Windows SMTC integration.

pub mod cache;
pub mod cache_migration;
pub mod cache_move;
pub mod download;
pub mod loudness;
pub mod player;
pub mod smtc;

pub use cache::Cache;
pub use cache_migration::{
    same_directory, same_existing_dir, CopyCleanup, MigrationError, MigrationResult,
};
pub use cache_move::CacheMove;
pub use download::{
    build_streaming_http_client, temporary_download_file, Download, DownloadMediaSource,
    DownloadStatus, KeepOpenCallback, MAX_MEMORY_DOWNLOAD, MAX_PREALLOC, STREAM_HEADER_TIMEOUT,
    STREAM_READ_TIMEOUT,
};
pub use loudness::{effective_gain, norm_gain, norm_preamp_db, with_loudness};
pub use player::LiltPlayer;
pub use smtc::{SmtcController, SmtcMetadata, SmtcPlaybackState};
