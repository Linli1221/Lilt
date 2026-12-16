use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::RenderImage;
use lilt_core::BackdropStyle;

use crate::color::{
    backdrop_colors, blur_cover_rgba, cover_rect, dominant_color, fog_colors, radix, RgbaColor,
};
use crate::d3d11_pipeline::{D3d11BackdropRenderer, D3d11Error, ShaderKind, ShaderParams};

/// Target frame interval for animated backdrops (30 fps).
pub const BACKDROP_FRAME_INTERVAL: Duration = Duration::from_nanos(33_333_333);
const BACKDROP_DUE_SLOP: Duration = Duration::from_millis(2);
/// Crossfade duration when changing tracks.
pub const BACKDROP_FADE_DURATION: Duration = Duration::from_millis(700);
/// Maximum simultaneous outgoing fade textures on rapid track skips.
pub const MAX_BACKDROP_TRAILS: usize = 2;

#[derive(Debug, Clone)]
pub struct BackdropTrail {
    pub image: Arc<RenderImage>,
    pub fade_started_at: Instant,
}

impl BackdropTrail {
    /// Cubic ease-out remaining weight in `[0.0, 1.0]`. Returns `0.0` once expired.
    pub fn remaining(&self, now: Instant) -> f32 {
        let elapsed = now.saturating_duration_since(self.fade_started_at);
        let frac = (elapsed.as_secs_f32() / BACKDROP_FADE_DURATION.as_secs_f32()).clamp(0.0, 1.0);
        let k = 1.0 - frac;
        k * k * k
    }
}

#[derive(Debug, Clone)]
pub struct BackdropLayer {
    pub image: Arc<RenderImage>,
    pub alpha: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameUpdateOutcome {
    pub redrawn: bool,
    pub animating: bool,
    pub fading: bool,
}

/// Manages offscreen D3D11 backdrop synthesis, 30fps drift/bass smoothing,
/// pause deceleration & freeze, and independent outgoing-track fade-outs.
pub struct BackdropController {
    style: BackdropStyle,
    current: Option<Arc<RenderImage>>,
    trails: Vec<BackdropTrail>,
    retired_images: Vec<Arc<RenderImage>>,
    track_id: i64,
    cover_key: u64,
    tint: RgbaColor,
    cover_blurred: Option<(u32, u32, Vec<u8>)>,
    target_size: (u32, u32),
    drift_secs: f64,
    speed: f64,
    last_step_at: Option<Instant>,
    last_render_at: Option<Instant>,
    bass_level: f32,
    last_bass_at: Option<Instant>,
    reduce_motion: bool,
    redraw_count: u64,
    renderer: Option<D3d11BackdropRenderer>,
    renderer_init_failed: bool,
}

impl Default for BackdropController {
    fn default() -> Self {
        Self::new()
    }
}

impl BackdropController {
    pub fn new() -> Self {
        Self {
            style: BackdropStyle::Frosted,
            current: None,
            trails: Vec::new(),
            retired_images: Vec::new(),
            track_id: 0,
            cover_key: 0,
            tint: radix::SAGE_DARK_9,
            cover_blurred: None,
            target_size: (0, 0),
            drift_secs: 0.0,
            speed: 0.0,
            last_step_at: None,
            last_render_at: None,
            bass_level: 0.0,
            last_bass_at: None,
            reduce_motion: false,
            redraw_count: 0,
            renderer: None,
            renderer_init_failed: false,
        }
    }

    pub fn style(&self) -> BackdropStyle {
        self.style
    }

    pub fn set_style(&mut self, style: BackdropStyle) {
        if self.style == style {
            return;
        }
        self.style = style;
        if let Some(old) = self.current.take() {
            self.retired_images.push(old);
        }
        self.clear_fades();
        self.drift_secs = 0.0;
        self.speed = 0.0;
        self.last_step_at = None;
        self.last_render_at = None;
        self.bass_level = 0.0;
        self.last_bass_at = None;
    }

    pub fn set_reduce_motion(&mut self, reduce_motion: bool) {
        self.reduce_motion = reduce_motion;
    }

    pub fn tint(&self) -> RgbaColor {
        self.tint
    }

    pub fn speed(&self) -> f64 {
        self.speed
    }

    pub fn drift_secs(&self) -> f64 {
        self.drift_secs
    }

    pub fn bass_level(&self) -> f32 {
        self.bass_level
    }

    pub fn redraw_count(&self) -> u64 {
        self.redraw_count
    }

    pub fn active_trail_count(&self) -> usize {
        self.trails.len()
    }

    pub fn has_current_image(&self) -> bool {
        self.current.is_some()
    }

    pub fn current_image(&self) -> Option<&Arc<RenderImage>> {
        self.current.as_ref()
    }

    pub fn target_size(&self) -> (u32, u32) {
        self.target_size
    }

    pub fn has_allocated_gpu_targets(&self) -> bool {
        self.renderer
            .as_ref()
            .is_some_and(D3d11BackdropRenderer::has_allocated_targets)
    }

    pub fn dxgi_trim_calls(&self) -> u64 {
        self.renderer
            .as_ref()
            .map_or(0, D3d11BackdropRenderer::trim_calls)
    }

    /// Computes offscreen target dimensions:
    /// - `Frosted` (`backdropSource`): 1:1 physical pixels for dither & 1px grain fidelity.
    /// - `Flow` / `Fog` (`flowSource` / `fogSource`): half-res offscreen target.
    pub fn canvas_size(
        logical_w: f32,
        logical_h: f32,
        scale_factor: f32,
        style: BackdropStyle,
    ) -> (u32, u32) {
        let scale = scale_factor.max(1.0);
        let phys_w = (logical_w.max(1.0) * scale).ceil() as u32;
        let phys_h = (logical_h.max(1.0) * scale).ceil() as u32;
        match style {
            BackdropStyle::Frosted => (phys_w.max(1), phys_h.max(1)),
            BackdropStyle::Flow | BackdropStyle::Fog => ((phys_w / 2).max(1), (phys_h / 2).max(1)),
        }
    }

    /// Updates track and optional decoded cover image, triggering an independent
    /// fade-out of the previous track's texture when `track_id` or `cover_key` changes.
    pub fn set_track_cover(
        &mut self,
        now: Instant,
        track_id: i64,
        cover_image: Option<&image::DynamicImage>,
        raw_bytes: Option<&[u8]>,
    ) {
        let new_key = match raw_bytes {
            Some(bytes) if !bytes.is_empty() => {
                let mut h = DefaultHasher::new();
                bytes.hash(&mut h);
                h.finish().max(1)
            }
            _ => 0,
        };

        let track_changed = self.track_id != track_id;
        let cover_changed = self.cover_key != new_key;
        if !track_changed && !cover_changed {
            return;
        }

        if let Some(img) = cover_image {
            let tint = dominant_color(img);
            let blurred = blur_cover_rgba(img);
            self.tint = tint;
            self.cover_blurred = Some(blurred);
        } else if track_changed {
            self.tint = radix::SAGE_DARK_9;
            self.cover_blurred = None;
            if let Some(r) = &mut self.renderer {
                r.clear_cover();
            }
        }

        if track_changed || cover_changed {
            if self.current.is_some() {
                self.start_fade(now);
            }
            self.track_id = track_id;
            self.cover_key = new_key;
        }
    }

    /// Sets blurred cover & tint directly (useful for tests or pre-blurred artwork).
    pub fn set_preblurred_cover(
        &mut self,
        now: Instant,
        track_id: i64,
        cover_key: u64,
        tint: RgbaColor,
        blurred: Option<(u32, u32, Vec<u8>)>,
    ) {
        if self.track_id == track_id && self.cover_key == cover_key && self.tint == tint {
            return;
        }
        if self.current.is_some() {
            self.start_fade(now);
        }
        self.track_id = track_id;
        self.cover_key = cover_key;
        self.tint = tint;
        self.cover_blurred = blurred;
        if self.cover_blurred.is_none() {
            if let Some(r) = &mut self.renderer {
                r.clear_cover();
            }
        }
    }

    fn start_fade(&mut self, now: Instant) {
        let Some(img) = self.current.take() else {
            return;
        };
        if self.trails.len() >= MAX_BACKDROP_TRAILS {
            let evicted = self.trails.remove(0);
            self.retired_images.push(evicted.image);
        }
        self.trails.push(BackdropTrail {
            image: img,
            fade_started_at: now,
        });
    }

    fn clear_fades(&mut self) {
        for trail in self.trails.drain(..) {
            self.retired_images.push(trail.image);
        }
    }

    /// Prunes trails whose alpha has reached zero, queuing their `RenderImage`s
    /// for immediate atlas release.
    pub fn prune_fade(&mut self, now: Instant) {
        if self.trails.is_empty() {
            return;
        }
        let mut keep = Vec::with_capacity(self.trails.len());
        for trail in self.trails.drain(..) {
            if trail.remaining(now) <= 0.0 {
                self.retired_images.push(trail.image);
            } else {
                keep.push(trail);
            }
        }
        self.trails = keep;
    }

    /// Advances drift and bass smoothing. Returns `true` while motion is active.
    /// When paused, smoothly decelerates to `0.0` and freezes with zero redraws.
    pub fn step_motion(&mut self, now: Instant, playing: bool, bass_energy: f32) -> bool {
        let animate = !self.reduce_motion && self.style != BackdropStyle::Frosted;
        if !animate {
            self.speed = 0.0;
            self.bass_level = 0.0;
            self.last_step_at = None;
            self.last_bass_at = None;
            return false;
        }

        match self.style {
            BackdropStyle::Frosted => false,
            BackdropStyle::Flow => {
                if self.cover_blurred.is_none() {
                    self.speed = 0.0;
                    self.last_step_at = None;
                    return false;
                }
                self.step_drift(now, playing);
                self.speed > 0.0
            }
            BackdropStyle::Fog => {
                self.step_drift(now, playing);
                self.step_bass(now, bass_energy, playing);
                self.speed > 0.0 || self.bass_level > 0.004
            }
        }
    }

    fn step_drift(&mut self, now: Instant, playing: bool) {
        let dt = match self.last_step_at {
            Some(prev) => {
                let s = now.saturating_duration_since(prev).as_secs_f64();
                if s > 0.2 {
                    1.0 / 30.0
                } else {
                    s
                }
            }
            None => 1.0 / 30.0,
        };
        self.last_step_at = Some(now);
        let target = if playing { 1.0 } else { 0.0 };
        self.speed += (target - self.speed) * (2.5 * dt).min(1.0);
        if (target - self.speed).abs() < 0.005 {
            self.speed = target;
        }
        self.drift_secs += self.speed * dt;
    }

    fn step_bass(&mut self, now: Instant, target_bass: f32, live: bool) {
        let dt = match self.last_bass_at {
            Some(prev) => {
                let s = now.saturating_duration_since(prev).as_secs_f32();
                if s > 0.2 {
                    0.016
                } else {
                    s
                }
            }
            None => 0.016,
        };
        self.last_bass_at = Some(now);
        let target = if live {
            target_bass.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let k = if target >= self.bass_level { 18.0 } else { 6.0 };
        self.bass_level += (target - self.bass_level) * (k * dt).min(1.0);
        if !live && self.bass_level < 0.001 {
            self.bass_level = 0.0;
        }
    }

    /// Updates animation state, prunes expired trails, and runs an offscreen D3D11
    /// render only when needed (initial frame, size/track/style change, or 30fps due while moving).
    pub fn update_frame(
        &mut self,
        now: Instant,
        logical_w: f32,
        logical_h: f32,
        scale_factor: f32,
        playing: bool,
        bass_energy: f32,
    ) -> Result<FrameUpdateOutcome, D3d11Error> {
        self.prune_fade(now);

        let (tw, th) = Self::canvas_size(logical_w, logical_h, scale_factor, self.style);
        if self.target_size != (tw, th) {
            self.target_size = (tw, th);
            if let Some(old) = self.current.take() {
                self.retired_images.push(old);
            }
            self.clear_fades();
        }

        let moving = self.step_motion(now, playing, bass_energy);
        let due = self.last_render_at.is_none_or(|last| {
            now.saturating_duration_since(last) >= BACKDROP_FRAME_INTERVAL - BACKDROP_DUE_SLOP
        });

        let mut redrawn = false;
        if self.current.is_none() || (moving && due) {
            self.render_current_target(now, tw, th)?;
            redrawn = true;
        }

        Ok(FrameUpdateOutcome {
            redrawn,
            animating: moving,
            fading: !self.trails.is_empty(),
        })
    }

    fn render_current_target(
        &mut self,
        now: Instant,
        width: u32,
        height: u32,
    ) -> Result<(), D3d11Error> {
        if self.renderer.is_none() {
            if self.renderer_init_failed {
                return Ok(());
            }
            match D3d11BackdropRenderer::new() {
                Ok(r) => self.renderer = Some(r),
                Err(err) => {
                    self.renderer_init_failed = true;
                    return Err(err);
                }
            }
        }
        let renderer = self.renderer.as_mut().expect("renderer initialized");

        if let Some((cw, ch, rgba)) = &self.cover_blurred {
            renderer.upload_cover_rgba(self.cover_key.max(1), *cw, *ch, rgba)?;
        } else {
            renderer.clear_cover();
        }

        let (top, foot) = backdrop_colors(self.tint);
        let (deep, fog) = fog_colors(self.tint);
        let shade = radix::INK.with_alpha(0.22);
        let base = radix::GRAY_DARK_2;

        let cover_rect_px = match &self.cover_blurred {
            Some((cw, ch, _)) => cover_rect(width as f32, height as f32, *cw as f32, *ch as f32),
            None => [0.0; 4],
        };

        let params = ShaderParams {
            top: top.to_f32_array(),
            foot: foot.to_f32_array(),
            shade: shade.to_f32_array(),
            cover_rect: cover_rect_px,
            base_and_time: [
                base.r as f32 / 255.0,
                base.g as f32 / 255.0,
                base.b as f32 / 255.0,
                self.drift_secs as f32,
            ],
            fog_deep: deep.to_f32_array(),
            fog_color: fog.to_f32_array(),
            rect_size: [width as f32, height as f32],
            image0_size: match &self.cover_blurred {
                Some((cw, ch, _)) => [*cw as f32, *ch as f32],
                None => [0.0, 0.0],
            },
            bass: self.bass_level.min(1.0),
            _pad: [0.0; 3],
        };

        let kind = match self.style {
            BackdropStyle::Frosted => ShaderKind::Backdrop,
            BackdropStyle::Flow => ShaderKind::Flow,
            BackdropStyle::Fog => ShaderKind::Fog,
        };

        let image = renderer.render_to_render_image(kind, width, height, &params)?;
        if let Some(prev) = self.current.replace(image) {
            self.retired_images.push(prev);
        }
        self.last_render_at = Some(now);
        self.redraw_count += 1;
        Ok(())
    }

    /// Computes source-over weighted layers (matching `paintBackdropLayers` in `backdrop.go`).
    pub fn paint_layers(&self, now: Instant, strip_opacity: f32) -> Vec<BackdropLayer> {
        let opacity = strip_opacity.clamp(0.0, 1.0);
        if opacity <= 0.0 {
            return Vec::new();
        }
        let mut raw_layers: Vec<(&Arc<RenderImage>, f32)> =
            Vec::with_capacity(self.trails.len() + 1);
        let mut remaining_weight = 1.0f32;
        let mut current_ref = self.current.as_ref();

        for trail in self.trails.iter().rev() {
            let remain = trail.remaining(now);
            if let Some(img) = current_ref {
                raw_layers.push((img, remaining_weight * (1.0 - remain)));
            }
            current_ref = Some(&trail.image);
            remaining_weight *= remain;
        }
        if let Some(img) = current_ref {
            raw_layers.push((img, remaining_weight));
        }

        let mut out = Vec::with_capacity(raw_layers.len());
        let mut acc = 1.0 - opacity;
        for (img, layer_weight) in raw_layers {
            let weight = opacity * layer_weight;
            if weight <= 0.0 {
                continue;
            }
            acc += weight;
            let alpha = (weight / acc).min(1.0);
            out.push(BackdropLayer {
                image: Arc::clone(img),
                alpha,
            });
        }
        out
    }

    /// Drains retired `RenderImage`s so the caller can drop them via `cx.drop_image`.
    pub fn drain_retired_images(&mut self) -> Vec<Arc<RenderImage>> {
        std::mem::take(&mut self.retired_images)
    }

    /// Releases offscreen GPU render targets, clears cached backdrop `RenderImage`s,
    /// and invokes `IDXGIDevice3::Trim()`. Returns all images to drop from GPUI's atlas.
    pub fn release_and_trim(&mut self) -> Vec<Arc<RenderImage>> {
        if let Some(img) = self.current.take() {
            self.retired_images.push(img);
        }
        self.clear_fades();
        self.last_render_at = None;
        self.last_step_at = None;
        self.speed = 0.0;
        self.bass_level = 0.0;
        if let Some(r) = &mut self.renderer {
            r.release_render_targets();
            r.trim_dxgi();
        }
        self.drain_retired_images()
    }
}
