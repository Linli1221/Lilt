use std::time::{Duration, Instant};

pub const SCROLL_HOVER_QUIET: Duration = Duration::from_millis(160);
pub const ROW_HOVER_REVEAL_DELAY: Duration = Duration::from_millis(120);
pub const ROW_HOVER_FADE_DURATION: Duration = Duration::from_millis(120);
pub const HEADER_REVEAL_FADE: Duration = Duration::from_millis(200);
const MOTION_THRESHOLD_SQ: f32 = 6.25;

/// Tracks auto-hiding controls (`npHeader` / overlay buttons) that fade in
/// when the pointer is inside Now Playing or a popover/focus is active, and
/// fade out smoothly when the pointer leaves.
#[derive(Debug, Clone)]
pub struct QuietHoverState {
    pointer_inside: bool,
    popover_open: bool,
    focused: bool,
    alpha: f32,
    last_step_at: Option<Instant>,
}

impl Default for QuietHoverState {
    fn default() -> Self {
        Self::new()
    }
}

impl QuietHoverState {
    pub fn new() -> Self {
        Self {
            pointer_inside: false,
            popover_open: false,
            focused: false,
            alpha: 0.0,
            last_step_at: None,
        }
    }

    pub fn set_pointer_inside(&mut self, inside: bool) {
        self.pointer_inside = inside;
    }

    pub fn set_popover_open(&mut self, open: bool) {
        self.popover_open = open;
    }

    pub fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
    }

    pub fn should_reveal(&self) -> bool {
        self.pointer_inside || self.popover_open || self.focused
    }

    pub fn alpha(&self) -> f32 {
        self.alpha
    }

    /// Advances opacity toward 1.0 or 0.0 over `HEADER_REVEAL_FADE`.
    /// Returns `true` while still animating.
    pub fn step(&mut self, now: Instant, reduce_motion: bool) -> bool {
        let target = if self.should_reveal() { 1.0 } else { 0.0 };
        if reduce_motion {
            self.alpha = target;
            self.last_step_at = None;
            return false;
        }
        let dt = match self.last_step_at {
            Some(prev) => now.saturating_duration_since(prev).as_secs_f32().min(0.05),
            None => 1.0 / 60.0,
        };
        self.last_step_at = Some(now);
        let rate = dt / HEADER_REVEAL_FADE.as_secs_f32();
        if (target - self.alpha).abs() <= rate + 0.005 {
            self.alpha = target;
            self.last_step_at = None;
            return false;
        }
        if target > self.alpha {
            self.alpha = (self.alpha + rate).min(1.0);
        } else {
            self.alpha = (self.alpha - rate).max(0.0);
        }
        true
    }
}

/// Suppresses row hover highlights while a list scrolls under a stationary pointer
/// (`scrollHoverAllowed` in `ui_quiet_hover.go`).
#[derive(Debug, Clone)]
pub struct ScrollHoverGuard {
    allowed: bool,
    last_scroll_y: f32,
    last_pointer: (f32, f32),
    frozen_pointer: (f32, f32),
    quiet_until: Option<Instant>,
}

impl Default for ScrollHoverGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl ScrollHoverGuard {
    pub fn new() -> Self {
        Self {
            allowed: true,
            last_scroll_y: 0.0,
            last_pointer: (0.0, 0.0),
            frozen_pointer: (0.0, 0.0),
            quiet_until: None,
        }
    }

    pub fn on_scroll(&mut self, now: Instant, scroll_y: f32) {
        if (scroll_y - self.last_scroll_y).abs() <= 0.5 {
            return;
        }
        self.last_scroll_y = scroll_y;
        self.frozen_pointer = self.last_pointer;
        self.allowed = false;
        self.quiet_until = Some(now + SCROLL_HOVER_QUIET);
    }

    pub fn on_pointer_move(&mut self, x: f32, y: f32) {
        self.last_pointer = (x, y);
        let dx = x - self.frozen_pointer.0;
        let dy = y - self.frozen_pointer.1;
        if dx * dx + dy * dy > MOTION_THRESHOLD_SQ {
            self.allowed = true;
            self.quiet_until = None;
        }
    }

    pub fn is_allowed(&mut self, now: Instant) -> bool {
        if !self.allowed {
            if let Some(until) = self.quiet_until {
                if now >= until {
                    self.allowed = true;
                    self.quiet_until = None;
                }
            }
        }
        self.allowed
    }
}
