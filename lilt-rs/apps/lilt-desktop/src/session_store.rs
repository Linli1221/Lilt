use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use lilt_core::atomic::write_json_compact_atomic;
use lilt_core::{AudioEngine, PlaybackSession};
use lilt_player::Cache;
use lilt_ui::{ArtFetcher, ArtPipeline, CoverDiskCache};
use parking_lot::Mutex;
use sha2::{Digest, Sha256};

/// Disk cover cache backed by `lilt_player::Cache` for `lilt_ui::ArtPipeline`.
pub struct PlayerCoverCache {
    cache: Arc<Cache>,
}

impl PlayerCoverCache {
    pub fn new(cache: Arc<Cache>) -> Self {
        Self { cache }
    }
}

impl CoverDiskCache for PlayerCoverCache {
    fn lookup_cover(&self, url: &str) -> Option<Vec<u8>> {
        self.cache.lookup_cover(url)
    }

    fn keep_cover(&self, url: &str, data: &[u8]) -> bool {
        self.cache.keep_cover(url, data)
    }

    fn drop_cover(&self, url: &str) {
        self.cache.drop_cover(url);
    }
}

/// Builds the shared `ArtPipeline` backed by `lilt_network::default_client()` and optional disk cache.
pub fn build_art_pipeline(
    rt_handle: tokio::runtime::Handle,
    cache: Option<Arc<Cache>>,
) -> Arc<ArtPipeline> {
    let client = lilt_network::default_client().clone();
    let fetcher: ArtFetcher = Arc::new(move |url: &str| {
        let client = client.clone();
        let url_owned = url.to_string();
        rt_handle.block_on(async move {
            let resp = client.get(&url_owned).send().await?.error_for_status()?;
            let bytes = resp.bytes().await?;
            Ok(bytes.to_vec())
        })
    });
    let pipeline = ArtPipeline::new(fetcher);
    if let Some(c) = cache {
        pipeline.set_disk_cache(Some(Arc::new(PlayerCoverCache::new(c))));
    }
    pipeline
}

/// Deduplicated atomic `session.json` writer matching Go `internal/app/session.go`.
pub struct SessionStore {
    path: PathBuf,
    last_digest: Mutex<Option<[u8; 32]>>,
}

impl SessionStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            last_digest: Mutex::new(None),
        }
    }

    /// Loads a persisted `PlaybackSession` from disk and records its digest.
    pub fn load(&self) -> Option<PlaybackSession> {
        let bytes = fs::read(&self.path).ok()?;
        let session: PlaybackSession = serde_json::from_slice(&bytes).ok()?;
        let digest = sha256_bytes(&bytes);
        let mut guard = self.last_digest.lock();
        if guard.is_none() {
            *guard = Some(digest);
        }
        Some(session)
    }

    /// Saves `session` atomically only if its serialized JSON differs from the last written digest.
    pub fn save_if_changed(&self, session: &PlaybackSession) -> lilt_core::Result<bool> {
        let encoded = serde_json::to_vec(session)?;
        let digest = sha256_bytes(&encoded);
        {
            let guard = self.last_digest.lock();
            if *guard == Some(digest) {
                return Ok(false);
            }
        }
        write_json_compact_atomic(&self.path, session)?;
        *self.last_digest.lock() = Some(digest);
        Ok(true)
    }

    /// Snapshots `audio.export_session()` and writes it if changed.
    pub fn flush_from_engine(&self, audio: &dyn AudioEngine) -> lilt_core::Result<bool> {
        let Some(session) = audio.export_session() else {
            return Ok(false);
        };
        self.save_if_changed(&session)
    }
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize().into()
}
