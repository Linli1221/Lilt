use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use lilt_network::default_resolver;
use reqwest::redirect::Policy;
use reqwest::Client;
use symphonia::core::io::MediaSource;

pub const STREAM_HEADER_TIMEOUT: Duration = Duration::from_secs(15);
pub const STREAM_READ_TIMEOUT: Duration = Duration::from_secs(25);
pub const MAX_MEMORY_DOWNLOAD: u64 = 64 << 20; // 64 MiB
pub const MAX_PREALLOC: usize = 32 << 20; // 32 MiB

pub type KeepOpenCallback = Box<
    dyn FnOnce(File, PathBuf, u64) -> io::Result<(Option<File>, Option<PathBuf>, bool)> + Send,
>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadStatus {
    Running = 0,
    DoneOk = 1,
    DoneErr = 2,
}

#[derive(Debug)]
pub struct DownloadError(pub String);

impl std::fmt::Display for DownloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DownloadError {}

struct DownloadState {
    file: Option<File>,
    part_path: Option<PathBuf>,
    data: Vec<u8>,
    n: u64,
    size: u64,
    done: bool,
    err: Option<io::Error>,
    aborted: bool,
    closed: bool,
    fetching: bool,
    handing: bool,
    released: bool,
}

/// Streaming audio download backed by a `.part` disk file (or temporary delete-on-close file,
/// with automatic fallback to a 64 MiB in-memory buffer when disk is unavailable).
pub struct Download {
    mu: Mutex<DownloadState>,
    cond: Condvar,
    released_cv: Condvar,
    atomic_n: AtomicU64,
    atomic_done: AtomicU8,
    expected_size: u64,
    keep_open: Mutex<Option<KeepOpenCallback>>,
    active_path: Mutex<Option<PathBuf>>,
}

impl Download {
    /// Creates a completed in-memory download from existing bytes.
    pub fn from_bytes(bytes: Vec<u8>) -> Arc<Self> {
        let len = bytes.len() as u64;
        let dl = Arc::new(Self {
            mu: Mutex::new(DownloadState {
                file: None,
                part_path: None,
                data: bytes,
                n: len,
                size: len,
                done: true,
                err: None,
                aborted: false,
                closed: false,
                fetching: false,
                handing: false,
                released: false,
            }),
            cond: Condvar::new(),
            released_cv: Condvar::new(),
            atomic_n: AtomicU64::new(len),
            atomic_done: AtomicU8::new(DownloadStatus::DoneOk as u8),
            expected_size: len,
            keep_open: Mutex::new(None),
            active_path: Mutex::new(None),
        });
        dl
    }

    /// Creates a completed file-backed download (used on cache hit).
    pub fn from_open_file(file: File, path: PathBuf, size: u64) -> Arc<Self> {
        let dl = Arc::new(Self {
            mu: Mutex::new(DownloadState {
                file: Some(file),
                part_path: None,
                data: Vec::new(),
                n: size,
                size,
                done: true,
                err: None,
                aborted: false,
                closed: false,
                fetching: false,
                handing: false,
                released: false,
            }),
            cond: Condvar::new(),
            released_cv: Condvar::new(),
            atomic_n: AtomicU64::new(size),
            atomic_done: AtomicU8::new(DownloadStatus::DoneOk as u8),
            expected_size: size,
            keep_open: Mutex::new(None),
            active_path: Mutex::new(Some(path)),
        });
        dl
    }

    /// Creates a download ready to receive chunks (or driven by [`Self::start_http`]).
    pub fn new_streaming(
        expected_size: u64,
        part: Option<(File, PathBuf)>,
        keep_open: Option<KeepOpenCallback>,
        fetching: bool,
    ) -> Arc<Self> {
        let (file, part_path, prealloc_cap) = match part {
            Some((f, p)) => (Some(f), Some(p), 0usize),
            None => (None, None, (expected_size as usize).min(MAX_PREALLOC)),
        };
        let active = part_path.clone();
        Arc::new(Self {
            mu: Mutex::new(DownloadState {
                file,
                part_path,
                data: if prealloc_cap > 0 {
                    Vec::with_capacity(prealloc_cap)
                } else {
                    Vec::new()
                },
                n: 0,
                size: expected_size,
                done: false,
                err: None,
                aborted: false,
                closed: false,
                fetching,
                handing: false,
                released: false,
            }),
            cond: Condvar::new(),
            released_cv: Condvar::new(),
            atomic_n: AtomicU64::new(0),
            atomic_done: AtomicU8::new(DownloadStatus::Running as u8),
            expected_size,
            keep_open: Mutex::new(keep_open),
            active_path: Mutex::new(active),
        })
    }

    /// Spawns an async HTTP download task on the provided Tokio runtime handle.
    pub fn start_http(
        rt: &tokio::runtime::Handle,
        client: Client,
        url: String,
        expected_size: u64,
        part: Option<(File, PathBuf)>,
        keep_open: Option<KeepOpenCallback>,
    ) -> Arc<Self> {
        let dl = Self::new_streaming(expected_size, part, keep_open, true);
        let worker_dl = Arc::clone(&dl);
        rt.spawn(async move {
            worker_dl.run_http(client, url).await;
        });
        dl
    }

    async fn run_http(self: Arc<Self>, client: Client, url: String) {
        let fetch_res = self.fetch_loop(&client, &url).await;

        let mut finish_err: Option<io::Error> = None;
        match fetch_res {
            Ok(()) => {
                let can_keep = {
                    let guard = self.mu.lock().unwrap();
                    !guard.aborted
                        && !guard.closed
                        && guard.file.is_some()
                        && guard.n > 0
                        && (guard.size == 0 || guard.n == guard.size)
                };
                if can_keep {
                    if let Some(cb) = self.keep_open.lock().unwrap().take() {
                        let (file_opt, part_opt, n) = {
                            let mut g = self.mu.lock().unwrap();
                            g.handing = true;
                            (g.file.take(), g.part_path.take(), g.n)
                        };
                        if let (Some(f), Some(p)) = (file_opt, part_opt) {
                            match cb(f, p.clone(), n) {
                                Ok((reopened, new_path, kept)) => {
                                    let mut g = self.mu.lock().unwrap();
                                    g.handing = false;
                                    g.file = reopened;
                                    if !kept {
                                        g.part_path = new_path.clone();
                                    }
                                    if g.file.is_none() {
                                        g.n = 0;
                                        self.atomic_n.store(0, Ordering::Release);
                                    }
                                    *self.active_path.lock().unwrap() = new_path;
                                }
                                Err(e) => {
                                    let mut g = self.mu.lock().unwrap();
                                    g.handing = false;
                                    g.n = 0;
                                    self.atomic_n.store(0, Ordering::Release);
                                    finish_err = Some(e);
                                }
                            }
                        } else {
                            let mut g = self.mu.lock().unwrap();
                            g.handing = false;
                        }
                        self.cond.notify_all();
                    }
                }
            }
            Err(e) => {
                finish_err = Some(e);
            }
        }

        let mut g = self.mu.lock().unwrap();
        self.mark_done_locked(&mut g, finish_err);
        g.fetching = false;
        if g.closed {
            self.release_locked(&mut g);
        }
        self.cond.notify_all();
    }

    async fn fetch_loop(&self, client: &Client, url: &str) -> io::Result<()> {
        let mut resp = tokio::time::timeout(
            STREAM_HEADER_TIMEOUT,
            client
                .get(url)
                .header(reqwest::header::USER_AGENT, "Mozilla/5.0")
                .send(),
        )
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "stream header timeout"))?
        .map_err(|e| io::Error::other(e.to_string()))?;

        if !resp.status().is_success() {
            return Err(io::Error::other(format!("HTTP {}", resp.status())));
        }

        if let Some(cl) = resp.content_length() {
            let mut g = self.mu.lock().unwrap();
            if g.file.is_none() && cl > MAX_MEMORY_DOWNLOAD {
                return Err(io::Error::new(
                    io::ErrorKind::FileTooLarge,
                    "audio exceeds the 64 MiB in-memory download limit",
                ));
            }
            if g.size == 0 {
                g.size = cl;
            }
        }

        loop {
            {
                let g = self.mu.lock().unwrap();
                if g.aborted || g.closed {
                    return Err(io::Error::new(io::ErrorKind::Interrupted, "aborted"));
                }
            }
            let chunk_res = tokio::time::timeout(STREAM_READ_TIMEOUT, resp.chunk())
                .await
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::TimedOut, "audio download stalled")
                })?;

            match chunk_res {
                Ok(Some(bytes)) => {
                    if bytes.is_empty() {
                        continue;
                    }
                    self.write_chunk(&bytes)?;
                }
                Ok(None) => return Ok(()),
                Err(e) => return Err(io::Error::other(e.to_string())),
            }
        }
    }

    /// Appends `bytes` to the disk `.part` file (falling back to memory up to 64 MiB if disk fails).
    pub fn write_chunk(&self, bytes: &[u8]) -> io::Result<()> {
        let mut g = self.mu.lock().unwrap();
        let end = g.n.saturating_add(bytes.len() as u64);

        if let Some(file) = g.file.as_mut() {
            if let Err(disk_err) = file.write_all(bytes) {
                if end > MAX_MEMORY_DOWNLOAD {
                    return Err(io::Error::new(
                        io::ErrorKind::FileTooLarge,
                        format!("audio exceeds 64 MiB memory limit after disk failure: {disk_err}"),
                    ));
                }
                self.to_memory_locked(&mut g)?;
            }
        }

        if g.file.is_none() {
            if end > MAX_MEMORY_DOWNLOAD {
                return Err(io::Error::new(
                    io::ErrorKind::FileTooLarge,
                    "audio exceeds the 64 MiB in-memory download limit",
                ));
            }
            let target_len = end as usize;
            if target_len > g.data.capacity() {
                let new_cap = (MAX_MEMORY_DOWNLOAD as usize)
                    .min(target_len.max(g.data.capacity().saturating_mul(2)));
                let needed = new_cap.saturating_sub(g.data.len());
                g.data.reserve(needed);
            }
            g.data.extend_from_slice(bytes);
        }

        g.n = end;
        self.atomic_n.store(end, Ordering::Release);
        self.cond.notify_all();
        Ok(())
    }

    fn to_memory_locked(&self, g: &mut DownloadState) -> io::Result<()> {
        let current_n = g.n as usize;
        let cap = (g.size as usize).min(MAX_PREALLOC).max(current_n);
        let mut mem = Vec::with_capacity(cap);
        if current_n > 0 {
            mem.resize(current_n, 0);
            if let Some(file) = g.file.as_mut() {
                file.seek(SeekFrom::Start(0))?;
                file.read_exact(&mut mem)?;
            }
        }
        g.file.take();
        if let Some(part) = g.part_path.take() {
            let _ = fs::remove_file(part);
        }
        *self.active_path.lock().unwrap() = None;
        g.data = mem;
        Ok(())
    }

    fn mark_done_locked(&self, g: &mut DownloadState, err: Option<io::Error>) {
        if !g.done {
            g.done = true;
            let ok = err.is_none();
            g.err = err;
            self.atomic_done.store(
                if ok {
                    DownloadStatus::DoneOk as u8
                } else {
                    DownloadStatus::DoneErr as u8
                },
                Ordering::Release,
            );
        }
    }

    fn release_locked(&self, g: &mut DownloadState) {
        g.file.take();
        if let Some(part) = g.part_path.take() {
            let _ = fs::remove_file(part);
        }
        *self.active_path.lock().unwrap() = None;
        g.data.clear();
        g.data.shrink_to_fit();
        g.n = 0;
        self.atomic_n.store(0, Ordering::Release);
        g.released = true;
        self.released_cv.notify_all();
    }

    /// Marks the download done without error (for manual/test feeds).
    pub fn finish_ok(&self) {
        let mut g = self.mu.lock().unwrap();
        self.mark_done_locked(&mut g, None);
        g.fetching = false;
        self.cond.notify_all();
    }

    /// Cancels any in-flight HTTP fetch while keeping already-downloaded bytes readable until `close()`.
    pub fn abort(&self) {
        let mut g = self.mu.lock().unwrap();
        g.aborted = true;
        self.mark_done_locked(
            &mut g,
            Some(io::Error::new(io::ErrorKind::Interrupted, "aborted")),
        );
        self.cond.notify_all();
    }

    /// Stops fetching and releases all open file handles and temporary `.part` files.
    pub fn close(&self) {
        let mut g = self.mu.lock().unwrap();
        if g.closed {
            return;
        }
        g.aborted = true;
        g.closed = true;
        self.mark_done_locked(
            &mut g,
            Some(io::Error::new(io::ErrorKind::Interrupted, "closed")),
        );
        if !g.fetching {
            self.release_locked(&mut g);
        }
        self.cond.notify_all();
    }

    /// Blocks until the underlying OS file handle is closed (up to `timeout`).
    pub fn wait_released(&self, timeout: Duration) -> bool {
        let mut g = self.mu.lock().unwrap();
        if g.released || (g.file.is_none() && !g.fetching) {
            return true;
        }
        let deadline = Instant::now() + timeout;
        while !g.released && (g.file.is_some() || g.fetching) {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (ng, res) = self.released_cv.wait_timeout(g, deadline - now).unwrap();
            g = ng;
            if res.timed_out() {
                break;
            }
        }
        g.released || (g.file.is_none() && !g.fetching)
    }

    pub fn progress(&self) -> f32 {
        if self.atomic_done.load(Ordering::Acquire) == DownloadStatus::DoneOk as u8 {
            return 1.0;
        }
        if self.expected_size == 0 {
            return 0.0;
        }
        (self.atomic_n.load(Ordering::Acquire) as f64 / self.expected_size as f64)
            .clamp(0.0, 1.0) as f32
    }

    pub fn is_done_ok(&self) -> bool {
        self.atomic_done.load(Ordering::Acquire) == DownloadStatus::DoneOk as u8
    }

    pub fn bytes_downloaded(&self) -> u64 {
        self.atomic_n.load(Ordering::Acquire)
    }

    pub fn expected_size(&self) -> u64 {
        self.expected_size
    }

    pub fn active_file_path(&self) -> Option<PathBuf> {
        self.active_path.lock().unwrap().clone()
    }

    pub fn has_memory_data(&self) -> bool {
        let g = self.mu.lock().unwrap();
        g.file.is_none() && !g.data.is_empty()
    }

    pub fn has_file(&self) -> bool {
        self.mu.lock().unwrap().file.is_some()
    }

    /// Waits until at least `target` bytes are available or the download finishes.
    pub fn wait_for(&self, target: u64) -> u64 {
        if self.atomic_n.load(Ordering::Acquire) >= target {
            return self.atomic_n.load(Ordering::Acquire);
        }
        let mut g = self.mu.lock().unwrap();
        while g.n < target && !g.done {
            g = self.cond.wait(g).unwrap();
        }
        g.n
    }

    pub fn peek(&self, offset: u64, len: usize) -> Vec<u8> {
        let mut out = vec![0u8; len];
        let mut g = self.mu.lock().unwrap();
        let got = Self::read_at_locked(&mut g, offset, &mut out).unwrap_or(0);
        out.truncate(got);
        out
    }

    fn read_at_locked(g: &mut DownloadState, offset: u64, dst: &mut [u8]) -> io::Result<usize> {
        if g.closed || g.handing || offset >= g.n {
            return Ok(0);
        }
        let avail = (g.n - offset).min(dst.len() as u64) as usize;
        if avail == 0 {
            return Ok(0);
        }
        if let Some(file) = g.file.as_mut() {
            file.seek(SeekFrom::Start(offset))?;
            file.read(&mut dst[..avail])
        } else {
            let start = offset as usize;
            if start >= g.data.len() {
                return Ok(0);
            }
            let copy_len = avail.min(g.data.len() - start);
            dst[..copy_len].copy_from_slice(&g.data[start..start + copy_len]);
            Ok(copy_len)
        }
    }

    pub fn read_blocking(&self, offset: u64, dst: &mut [u8]) -> io::Result<usize> {
        if dst.is_empty() {
            return Ok(0);
        }
        let mut g = self.mu.lock().unwrap();
        while !g.closed && (g.handing || (g.n <= offset && !g.done)) {
            g = self.cond.wait(g).unwrap();
        }
        if g.closed {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "closed"));
        }
        if g.n <= offset {
            if let Some(err) = &g.err {
                return Err(io::Error::new(err.kind(), err.to_string()));
            }
            return Ok(0);
        }
        Self::read_at_locked(&mut g, offset, dst)
    }
}

/// Symphonia `MediaSource` adapter over a streaming [`Download`].
pub struct DownloadMediaSource {
    dl: Arc<Download>,
    pos: u64,
    seek_gate: Arc<AtomicBool>,
}

impl DownloadMediaSource {
    pub fn new(dl: Arc<Download>, seek_gate: Arc<AtomicBool>) -> Self {
        Self {
            dl,
            pos: 0,
            seek_gate,
        }
    }
}

impl Read for DownloadMediaSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.dl.read_blocking(self.pos, buf)?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for DownloadMediaSource {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let new_pos = match from {
            SeekFrom::Start(offset) => offset,
            SeekFrom::Current(delta) => self
                .pos
                .checked_add_signed(delta)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before start"))?,
            SeekFrom::End(delta) => {
                let total = self.dl.wait_for(u64::MAX);
                total
                    .checked_add_signed(delta)
                    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before start"))?
            }
        };
        self.pos = new_pos;
        Ok(self.pos)
    }
}

impl MediaSource for DownloadMediaSource {
    fn is_seekable(&self) -> bool {
        self.seek_gate.load(Ordering::Acquire) || self.dl.is_done_ok()
    }

    fn byte_len(&self) -> Option<u64> {
        if self.dl.is_done_ok() {
            return Some(self.dl.bytes_downloaded());
        }
        if self.seek_gate.load(Ordering::Acquire) && self.dl.expected_size() > 0 {
            Some(self.dl.expected_size())
        } else {
            None
        }
    }
}

/// Builds a streaming HTTP client with proxy support, 15s connect timeout, and 25s read timeout
/// (with NO total request deadline so large Hi-Res FLAC downloads never time out).
pub fn build_streaming_http_client() -> Client {
    let resolver = default_resolver();
    let proxy = reqwest::Proxy::custom(move |url| resolver.resolve_url(url).ok().flatten());
    Client::builder()
        .connect_timeout(STREAM_HEADER_TIMEOUT)
        .read_timeout(STREAM_READ_TIMEOUT)
        .redirect(Policy::limited(10))
        .pool_max_idle_per_host(8)
        .proxy(proxy)
        .build()
        .expect("streaming HTTP client must build")
}

/// Creates a temporary download file that is automatically deleted by the OS when its handle closes.
pub fn temporary_download_file() -> io::Result<(File, PathBuf)> {
    let dir = std::env::temp_dir();
    static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);
    for _ in 0..16 {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("lilt-audio-{}-{seq}.part", std::process::id()));
        let res = open_temp_delete_on_close(&path);
        match res {
            Ok(file) => return Ok((file, path)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "failed to create unique temporary audio file",
    ))
}

#[cfg(target_os = "windows")]
fn open_temp_delete_on_close(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const FILE_SHARE_DELETE: u32 = 0x0000_0004;

    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
        .open(path)
}

#[cfg(not(target_os = "windows"))]
fn open_temp_delete_on_close(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)
}
