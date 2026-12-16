use std::sync::Arc;
use std::time::Instant;

use gpui::RenderImage;

use crate::transition::{lerp, rubberband};

/// Interactive Now Playing cover state: pointer 3D tilt/glare, horizontal
/// drag/swipe-to-skip, and breathing scale (`ui_cover.go`).
#[derive(Debug, Clone)]
pub struct CoverInteractionState {
    pub track_id: i64,
    pub queue_index: usize,
    pub offset_x: f32,
    pub target_x: f32,
    pub swipe_acc: f32,
    pub hovered: bool,
    pub held: bool,
    pub pointer: (f32, f32),
    pub breathe_scale: f32,
    pub glare_alpha: f32,
    pub image: Option<Arc<RenderImage>>,
    last_step_at: Option<Instant>,
}

impl Default for CoverInteractionState {
    fn default() -> Self {
        Self::new()
    }
}

impl CoverInteractionState {
    pub fn new() -> Self {
        Self {
            track_id: 0,
            queue_index: 0,
            offset_x: 0.0,
            target_x: 0.0,
            swipe_acc: 0.0,
            hovered: false,
            held: false,
            pointer: (0.0, 0.0),
            breathe_scale: 0.88,
            glare_alpha: 0.0,
            image: None,
            last_step_at: None,
        }
    }

    pub fn on_drag_start(&mut self) {
        self.held = true;
    }

    pub fn on_drag_move(&mut self, dx: f32, cover_size: f32) {
        if !self.held {
            return;
        }
        self.offset_x = rubberband(dx, -cover_size * 0.5, cover_size * 0.5, cover_size.max(1.0));
    }

    /// Releases cover drag; returns `Some(1)` for Next, `Some(-1)` for Previous, or `None` to spring back.
    pub fn on_drag_end(&mut self, cover_size: f32) -> Option<i32> {
        self.held = false;
        let threshold = cover_size * 0.4;
        let dir = if self.offset_x < -threshold {
            Some(1)
        } else if self.offset_x > threshold {
            Some(-1)
        } else {
            None
        };
        self.target_x = 0.0;
        self.offset_x = 0.0;
        dir
    }

    pub fn step(
        &mut self,
        now: Instant,
        playing: bool,
        np_settled: bool,
        reduce_motion: bool,
    ) -> bool {
        let over = self.hovered && np_settled;
        let mut target_scale = lerp(0.88, 1.0, if playing { 1.0 } else { 0.0 });
        if over {
            target_scale *= 1.02;
        }
        let target_glare = if over && !reduce_motion { 1.0 } else { 0.0 };

        if reduce_motion {
            self.breathe_scale = 1.0;
            self.glare_alpha = 0.0;
            self.offset_x = 0.0;
            self.last_step_at = None;
            return false;
        }

        let dt = match self.last_step_at {
            Some(prev) => now.saturating_duration_since(prev).as_secs_f32().min(0.05),
            None => 1.0 / 60.0,
        };
        self.last_step_at = Some(now);

        let k = (8.0 * dt).min(1.0);
        self.breathe_scale += (target_scale - self.breathe_scale) * k;
        self.glare_alpha += (target_glare - self.glare_alpha) * k;

        let active = (target_scale - self.breathe_scale).abs() > 0.002
            || (target_glare - self.glare_alpha).abs() > 0.01;
        if !active {
            self.breathe_scale = target_scale;
            self.glare_alpha = target_glare;
            self.last_step_at = None;
        }
        active
    }
}

/// Computes queue step direction around wrap-around (`stepDir` in `ui_cover.go`).
pub fn step_dir(from: usize, to: usize, len: usize) -> i32 {
    if len > 2 && from == len - 1 && to == 0 {
        1
    } else if len > 2 && from == 0 && to == len - 1 {
        -1
    } else if to < from {
        -1
    } else {
        1
    }
}
