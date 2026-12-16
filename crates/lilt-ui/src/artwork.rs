//! Background cover fetch + `image` + `rayon` decode pipeline -> GPUI `RenderImage`,
//! with route-epoch cancellation, animated WebP first-frame extraction, and LRU memory eviction.

use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{Hsla, RenderImage, Rgba};
use image::{DynamicImage, Frame, ImageFormat, imageops::FilterType};
use parking_lot::Mutex;
use smallvec::SmallVec;

pub const ART_LIMIT_BYTES: usize = 24 << 20;
pub const MAX_ART_DECODE_SIDE: u32 = 800;
pub const ART_RETRY_COOLDOWN: Duration = Duration::from_secs(5 * 60);
pub const ART_FAILED_LIMIT: usize = 128;
pub const ART_PENDING_LIMIT: usize = 48;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ArtKey {
    pub url: &'static str, // only used for helpers; map uses String
}

/// Optional disk cover cache hook.
pub trait CoverDiskCache: Send + Sync {
    fn lookup_cover(&self, url: &str) -> Option<Vec<u8>>;
    fn keep_cover(&self, url: &str, data: &[u8]) -> bool;
    fn drop_cover(&self, url: &str);
}

pub type ArtFetcher = Arc<dyn Fn(&str) -> anyhow::Result<Vec<u8>> + Send + Sync>;

#[derive(Clone)]
pub struct DecodedArt {
    pub image: Arc<RenderImage>,
    pub raw_bytes: Arc<Vec<u8>>,
    pub tint: Option<Hsla>,
    pub byte_size: usize,
    pub last_used: Instant,
}

#[derive(Debug, Clone, Copy)]
struct FailedArt {
    at: Instant,
}

#[derive(Debug, Clone)]
struct InFlightTask {
    epoch: u64,
    pinned: bool,
    cancelled: Arc<AtomicBool>,
}

struct CacheInner {
    entries: HashMap<String, DecodedArt>,
    lru: VecDeque<String>,
    total_bytes: usize,
    limit_bytes: usize,
    failed: HashMap<String, FailedArt>,
    in_flight: HashMap<String, InFlightTask>,
    pending_evicted_images: Vec<Arc<RenderImage>>,
}

/// Thread-safe cover artwork cache + `rayon` decode pipeline.
pub struct ArtPipeline {
    inner: Mutex<CacheInner>,
    current_epoch: Arc<AtomicU64>,
    fetcher: ArtFetcher,
    disk: Mutex<Option<Arc<dyn CoverDiskCache>>>,
    pool: rayon::ThreadPool,
    on_ready: Mutex<Option<Arc<dyn Fn(String) + Send + Sync>>>,
}

impl ArtPipeline {
    pub fn new(fetcher: ArtFetcher) -> Arc<Self> {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .thread_name(|i| format!("lilt-art-{i}"))
            .build()
            .expect("create artwork rayon pool");

        Arc::new(Self {
            inner: Mutex::new(CacheInner {
                entries: HashMap::new(),
                lru: VecDeque::new(),
                total_bytes: 0,
                limit_bytes: ART_LIMIT_BYTES,
                failed: HashMap::new(),
                in_flight: HashMap::new(),
                pending_evicted_images: Vec::new(),
            }),
            current_epoch: Arc::new(AtomicU64::new(1)),
            fetcher,
            disk: Mutex::new(None),
            pool,
            on_ready: Mutex::new(None),
        })
    }

    pub fn default_http_fetcher() -> ArtFetcher {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Arc::new(move |url: &str| {
            let client = client.clone();
            let url = url.to_string();
            crate::state::app_model::tokio_handle().block_on(async move {
                let resp = client.get(&url).send().await?.error_for_status()?;
                Ok(resp.bytes().await?.to_vec())
            })
        })
    }

    pub fn set_on_ready(&self, cb: Arc<dyn Fn(String) + Send + Sync>) {
        *self.on_ready.lock() = Some(cb);
    }

    pub fn set_disk_cache(&self, disk: Option<Arc<dyn CoverDiskCache>>) {
        *self.disk.lock() = disk;
    }

    pub fn set_limit_bytes(&self, limit: usize) {
        let mut inner = self.inner.lock();
        inner.limit_bytes = limit.max(1024);
        Self::trim_locked(&mut inner);
    }

    pub fn route_epoch(&self) -> u64 {
        self.current_epoch.load(Ordering::Relaxed)
    }

    /// Advances the route epoch and cancels any non-pinned in-flight decode/fetch tasks
    /// belonging to earlier routes.
    pub fn advance_route_epoch(&self) -> u64 {
        let next = self.current_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        let mut inner = self.inner.lock();
        inner.in_flight.retain(|_, task| {
            if !task.pinned && task.epoch != next {
                task.cancelled.store(true, Ordering::Relaxed);
                false
            } else {
                true
            }
        });
        next
    }

    /// Drains any `RenderImage` handles evicted since the last frame so the GPUI
    /// window/app can drop their GPU textures via `cx.drop_image(...)`.
    pub fn drain_evicted_images(&self) -> Vec<Arc<RenderImage>> {
        let mut inner = self.inner.lock();
        std::mem::take(&mut inner.pending_evicted_images)
    }

    pub fn clear_all(&self) {
        let mut inner = self.inner.lock();
        for (_, task) in inner.in_flight.drain() {
            task.cancelled.store(true, Ordering::Relaxed);
        }
        let evicted: Vec<_> = inner.entries.drain().map(|(_, entry)| entry.image).collect();
        inner.pending_evicted_images.extend(evicted);
        inner.lru.clear();
        inner.total_bytes = 0;
        inner.failed.clear();
    }

    pub fn stats(&self) -> (usize, usize) {
        let inner = self.inner.lock();
        (inner.entries.len(), inner.total_bytes)
    }

    /// Requests a cover at `target_px`. Returns `Some(DecodedArt)` immediately if cached,
    /// or spawns a background `rayon` decode job (bounded and cancellable by route epoch).
    pub fn get_or_request(
        self: &Arc<Self>,
        raw_url: &str,
        target_px: u32,
        need_tint: bool,
        pinned: bool,
    ) -> Option<DecodedArt> {
        if raw_url.trim().is_empty() {
            return None;
        }
        let sized_url = sized_cover_url(raw_url, target_px);
        let cache_key = cache_key(&sized_url, target_px);
        let now = Instant::now();

        {
            let mut inner = self.inner.lock();
            if let Some(fail) = inner.failed.get(&cache_key) {
                if now.saturating_duration_since(fail.at) < ART_RETRY_COOLDOWN {
                    return None;
                }
                inner.failed.remove(&cache_key);
            }

            if let Some(entry) = inner.entries.get_mut(&cache_key) {
                entry.last_used = now;
                let has_tint = entry.tint.is_some();
                let cloned = entry.clone();
                Self::touch_lru_locked(&mut inner.lru, &cache_key);
                if !need_tint || has_tint {
                    return Some(cloned);
                }
            }

            if let Some(task) = inner.in_flight.get_mut(&cache_key) {
                if pinned {
                    task.pinned = true;
                }
                return None;
            }

            if inner.in_flight.len() >= ART_PENDING_LIMIT && !pinned {
                return None;
            }

            let epoch = self.current_epoch.load(Ordering::SeqCst);
            let cancelled = Arc::new(AtomicBool::new(false));
            inner.in_flight.insert(
                cache_key.clone(),
                InFlightTask {
                    epoch,
                    pinned,
                    cancelled: Arc::clone(&cancelled),
                },
            );

            let this = Arc::clone(self);
            self.pool.spawn(move || {
                this.run_task(
                    cache_key,
                    sized_url,
                    target_px,
                    need_tint,
                    epoch,
                    pinned,
                    cancelled,
                );
            });
        }

        None
    }

    #[allow(clippy::too_many_arguments)]
    fn run_task(
        &self,
        cache_key: String,
        url: String,
        target_px: u32,
        need_tint: bool,
        epoch: u64,
        pinned: bool,
        cancelled: Arc<AtomicBool>,
    ) {
        let is_stale = || {
            cancelled.load(Ordering::Relaxed)
                || (!pinned && self.current_epoch.load(Ordering::Relaxed) != epoch)
        };

        if is_stale() {
            self.remove_in_flight(&cache_key);
            return;
        }

        let disk = self.disk.lock().clone();
        let mut bytes_opt = disk.as_ref().and_then(|d| d.lookup_cover(&url));
        let from_disk = bytes_opt.is_some();

        if bytes_opt.is_none() {
            if is_stale() {
                self.remove_in_flight(&cache_key);
                return;
            }
            match (self.fetcher)(&url) {
                Ok(b) => bytes_opt = Some(b),
                Err(_) => {
                    self.record_failure(&cache_key);
                    return;
                }
            }
        }

        if is_stale() {
            self.remove_in_flight(&cache_key);
            return;
        }

        let Some(bytes) = bytes_opt else {
            self.record_failure(&cache_key);
            return;
        };

        let decoded = match decode_cover_to_render_image(&bytes, target_px, need_tint) {
            Ok(d) => d,
            Err(_) => {
                if from_disk {
                    if let Some(d) = disk.as_ref() {
                        d.drop_cover(&url);
                    }
                    if let Ok(fresh) = (self.fetcher)(&url) {
                        match decode_cover_to_render_image(&fresh, target_px, need_tint) {
                            Ok(d) => {
                                if let Some(disk_cache) = disk.as_ref() {
                                    disk_cache.keep_cover(&url, &d.raw_bytes);
                                }
                                d
                            }
                            Err(_) => {
                                self.record_failure(&cache_key);
                                return;
                            }
                        }
                    } else {
                        self.record_failure(&cache_key);
                        return;
                    }
                } else {
                    self.record_failure(&cache_key);
                    return;
                }
            }
        };

        if !from_disk {
            if let Some(disk_cache) = disk.as_ref() {
                disk_cache.keep_cover(&url, &decoded.raw_bytes);
            }
        }

        if is_stale() {
            self.remove_in_flight(&cache_key);
            return;
        }

        {
            let mut inner = self.inner.lock();
            inner.in_flight.remove(&cache_key);
            inner.failed.remove(&cache_key);
            if let Some(old) = inner.entries.insert(cache_key.clone(), decoded) {
                inner.total_bytes = inner.total_bytes.saturating_sub(old.byte_size);
                inner.pending_evicted_images.push(old.image);
            }
            let added_size = inner
                .entries
                .get(&cache_key)
                .map(|e| e.byte_size)
                .unwrap_or(0);
            inner.total_bytes += added_size;
            Self::touch_lru_locked(&mut inner.lru, &cache_key);
            Self::trim_locked(&mut inner);
        }

        if let Some(cb) = self.on_ready.lock().clone() {
            cb(cache_key);
        }
    }

    fn remove_in_flight(&self, cache_key: &str) {
        self.inner.lock().in_flight.remove(cache_key);
    }

    fn record_failure(&self, cache_key: &str) {
        let mut inner = self.inner.lock();
        inner.in_flight.remove(cache_key);
        let now = Instant::now();
        if inner.failed.len() >= ART_FAILED_LIMIT {
            inner
                .failed
                .retain(|_, v| now.saturating_duration_since(v.at) < ART_RETRY_COOLDOWN);
            if inner.failed.len() >= ART_FAILED_LIMIT {
                if let Some(oldest_k) = inner
                    .failed
                    .iter()
                    .min_by_key(|(_, v)| v.at)
                    .map(|(k, _)| k.clone())
                {
                    inner.failed.remove(&oldest_k);
                }
            }
        }
        inner.failed.insert(cache_key.to_string(), FailedArt { at: now });
    }

    fn touch_lru_locked(lru: &mut VecDeque<String>, key: &str) {
        if let Some(pos) = lru.iter().position(|k| k == key) {
            lru.remove(pos);
        }
        lru.push_back(key.to_string());
    }

    fn trim_locked(inner: &mut CacheInner) {
        if inner.total_bytes <= inner.limit_bytes {
            return;
        }
        let target = inner.limit_bytes * 3 / 4;
        while inner.total_bytes > target {
            let Some(oldest) = inner.lru.pop_front() else {
                break;
            };
            if let Some(evicted) = inner.entries.remove(&oldest) {
                inner.total_bytes = inner.total_bytes.saturating_sub(evicted.byte_size);
                inner.pending_evicted_images.push(evicted.image);
            }
        }
    }

    #[cfg(test)]
    pub fn insert_for_test(&self, key: String, art: DecodedArt) {
        let mut inner = self.inner.lock();
        if let Some(old) = inner.entries.insert(key.clone(), art) {
            inner.total_bytes = inner.total_bytes.saturating_sub(old.byte_size);
            inner.pending_evicted_images.push(old.image);
        }
        let size = inner.entries.get(&key).map(|e| e.byte_size).unwrap_or(0);
        inner.total_bytes += size;
        Self::touch_lru_locked(&mut inner.lru, &key);
        Self::trim_locked(&mut inner);
    }

    #[cfg(test)]
    pub fn contains_key_for_test(&self, key: &str) -> bool {
        self.inner.lock().entries.contains_key(key)
    }

    #[cfg(test)]
    pub fn active_in_flight_keys(&self) -> std::collections::HashSet<String> {
        self.inner.lock().in_flight.keys().cloned().collect()
    }
}

fn cache_key(url: &str, target_px: u32) -> String {
    let side = target_px.clamp(32, MAX_ART_DECODE_SIDE);
    format!("{url}@{side}")
}

/// Resizes QQ Music / NetEase CDN cover URLs to the requested bucket.
pub fn sized_cover_url(url: &str, target_px: u32) -> String {
    if url.is_empty() {
        return String::new();
    }
    let px = target_px.clamp(60, MAX_ART_DECODE_SIDE);
    if url.contains("y.gtimg.cn/music/photo_new/") && url.contains("T002R") {
        let bucket = if px <= 150 {
            "T002R150x150"
        } else if px <= 300 {
            "T002R300x300"
        } else if px <= 500 {
            "T002R500x500"
        } else {
            "T002R800x800"
        };
        if let Some(idx) = url.find("T002R") {
            if let Some(end) = url[idx..].find('M') {
                let mut out = String::with_capacity(url.len());
                out.push_str(&url[..idx]);
                out.push_str(bucket);
                out.push_str(&url[idx + end..]);
                return out;
            }
        }
    }
    url.to_string()
}

/// Extracts the first frame of an animated WebP into a still WebP container, matching
/// Go `firstWebPFrame` in `internal/app/artwork.go`.
pub fn still_cover(bytes: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    if let Some(first) = first_webp_frame(bytes) {
        std::borrow::Cow::Owned(first)
    } else {
        std::borrow::Cow::Borrowed(bytes)
    }
}

pub fn first_webp_frame(b: &[u8]) -> Option<Vec<u8>> {
    if b.len() < 12 || &b[..4] != b"RIFF" || &b[8..12] != b"WEBP" {
        return None;
    }

    fn read_chunk(buf: &[u8]) -> Option<(&[u8; 4], &[u8], &[u8])> {
        if buf.len() < 8 {
            return None;
        }
        let name: &[u8; 4] = buf[..4].try_into().ok()?;
        let n = u32::from_le_bytes(buf[4..8].try_into().ok()?) as usize;
        if n > buf.len() - 8 {
            return None;
        }
        let end = buf.len().min(8 + n + (n & 1));
        Some((name, &buf[8..8 + n], &buf[end..]))
    }

    fn make_riff(chunks: &[&[u8]]) -> Vec<u8> {
        let body_len: usize = 4 + chunks.iter().map(|c| c.len()).sum::<usize>();
        let mut out = Vec::with_capacity(8 + body_len);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(body_len as u32).to_le_bytes());
        out.extend_from_slice(b"WEBP");
        for c in chunks {
            out.extend_from_slice(c);
        }
        out
    }

    let mut rest = &b[12..];
    while let Some((name, body, next)) = read_chunk(rest) {
        rest = next;
        if name != b"ANMF" || body.len() < 16 {
            continue;
        }
        let w = &body[6..9];
        let h = &body[9..12];
        let mut frame = &body[16..];
        let mut alpha: Option<&[u8]> = None;
        while !frame.is_empty() {
            let (cname, _, after) = read_chunk(frame)?;
            let whole = &frame[..frame.len() - after.len()];
            match cname {
                b"ALPH" => alpha = Some(whole),
                b"VP8L" => return Some(make_riff(&[whole])),
                b"VP8 " => {
                    if let Some(alph) = alpha {
                        let mut vp8x = Vec::with_capacity(18);
                        vp8x.extend_from_slice(b"VP8X");
                        vp8x.extend_from_slice(&10u32.to_le_bytes());
                        vp8x.extend_from_slice(&[0x10, 0, 0, 0]);
                        vp8x.extend_from_slice(w);
                        vp8x.extend_from_slice(h);
                        return Some(make_riff(&[&vp8x, alph, whole]));
                    }
                    return Some(make_riff(&[whole]));
                }
                _ => {}
            }
            frame = after;
        }
        return None;
    }
    None
}

/// Decodes raw image bytes (handling animated WebP -> still frame, scaling to `target_px`),
/// swaps RGBA -> BGRA for GPUI `RenderImage`, and optionally extracts the dominant color.
pub fn decode_cover_to_render_image(
    bytes: &[u8],
    target_px: u32,
    need_tint: bool,
) -> anyhow::Result<DecodedArt> {
    let still = still_cover(bytes);
    let raw_bytes = Arc::new(still.to_vec());
    let format = image::guess_format(&raw_bytes)?;
    let mut img: DynamicImage = match format {
        ImageFormat::WebP => {
            let decoder = image::codecs::webp::WebPDecoder::new(Cursor::new(&*raw_bytes))?;
            DynamicImage::from_decoder(decoder)?
        }
        _ => image::load_from_memory_with_format(&raw_bytes, format)?,
    };

    let side_cap = target_px.clamp(32, MAX_ART_DECODE_SIDE);
    if img.width() > side_cap || img.height() > side_cap {
        img = img.resize(side_cap, side_cap, FilterType::Triangle);
    }

    let rgba = img.to_rgba8();
    let tint = if need_tint {
        Some(dominant_color_from_rgba(&rgba))
    } else {
        None
    };

    let mut bgra = rgba;
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    let byte_size = raw_bytes.len() + bgra.as_raw().len();
    let render_img = Arc::new(RenderImage::new(SmallVec::from_elem(Frame::new(bgra), 1)));

    Ok(DecodedArt {
        image: render_img,
        raw_bytes,
        tint,
        byte_size,
        last_used: Instant::now(),
    })
}

/// Computes the dominant vivid color of an RGBA8 image (18 HSV buckets, matching Go `artwork.go`).
pub fn dominant_color_from_rgba(rgba: &image::RgbaImage) -> Hsla {
    let w = rgba.width().max(1);
    let h = rgba.height().max(1);
    const BUCKETS: usize = 18;
    let mut weight = [0.0f64; BUCKETS];
    let mut sum = [[0.0f64; 3]; BUCKETS];
    let mut gray = [0.0f64; 3];
    let mut count = 0usize;

    let step_x = (w / 24).max(1);
    let step_y = (h / 24).max(1);

    for y in (0..h).step_by(step_y as usize) {
        for x in (0..w).step_by(step_x as usize) {
            let p = rgba.get_pixel(x, y);
            let r = p[0] as f64 / 255.0;
            let g = p[1] as f64 / 255.0;
            let b = p[2] as f64 / 255.0;
            let (hue, sat, val) = rgb_to_hsv(r, g, b);
            gray[0] += r;
            gray[1] += g;
            gray[2] += b;
            count += 1;
            if sat < 0.15 || val < 0.15 {
                continue;
            }
            let wt = sat * sat * val;
            let k = ((hue / 360.0 * BUCKETS as f64) as usize) % BUCKETS;
            weight[k] += wt;
            sum[k][0] += r * wt;
            sum[k][1] += g * wt;
            sum[k][2] += b * wt;
        }
    }

    let best = (0..BUCKETS)
        .max_by(|&a, &b| weight[a].total_cmp(&weight[b]))
        .unwrap_or(0);
    if weight[best] < 2.0 {
        let n = count.max(1) as f64;
        return Rgba {
            r: (gray[0] / n) as f32,
            g: (gray[1] / n) as f32,
            b: (gray[2] / n) as f32,
            a: 1.0,
        }
        .into();
    }
    let wt = weight[best];
    Rgba {
        r: (sum[best][0] / wt) as f32,
        g: (sum[best][1] / wt) as f32,
        b: (sum[best][2] / wt) as f32,
        a: 1.0,
    }
    .into()
}

pub fn rgb_to_hsv(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let v = mx;
    if mx == 0.0 {
        return (0.0, 0.0, 0.0);
    }
    let d = mx - mn;
    let s = d / mx;
    let mut h = if d == 0.0 {
        0.0
    } else if (mx - r).abs() < f64::EPSILON {
        ((g - b) / d).rem_euclid(6.0) * 60.0
    } else if (mx - g).abs() < f64::EPSILON {
        ((b - r) / d + 2.0) * 60.0
    } else {
        ((r - g) / d + 4.0) * 60.0
    };
    if h < 0.0 {
        h += 360.0;
    }
    (h, s, v)
}

/// Decodes raw PNG/JPEG bytes (e.g. QR login code) into a GPUI `RenderImage`.
pub fn decode_bytes_to_render_image(bytes: &[u8]) -> anyhow::Result<Arc<RenderImage>> {
    let img = image::load_from_memory(bytes)?;
    let mut bgra = img.to_rgba8();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new(SmallVec::from_elem(
        Frame::new(bgra),
        1,
    ))))
}
