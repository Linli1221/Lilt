use std::time::{Duration, Instant};

pub const NP_SPRING_DURATION: Duration = Duration::from_millis(340);
pub const NP_REDUCED_MOTION_DURATION: Duration = Duration::from_millis(200);
pub const NP_FROM_RADIUS: f32 = 8.0;
pub const PLAYER_BAR_HEIGHT: f32 = 76.0;
pub const SIDEBAR_WIDTH: f32 = 220.0;

#[derive(Debug, Clone, Copy, Default)]
pub struct StageRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Manages Now Playing expand/collapse spring progress (`0.0..=1.0`) and
/// vertical pull-down-to-dismiss gesture (`ui_np_transition.go` & `ui_nowplaying.go`).
#[derive(Debug, Clone)]
pub struct NowPlayingTransition {
    target_open: bool,
    progress: f32,
    velocity: f32,
    shift_y: f32,
    shift_vel: f32,
    held: bool,
    pull_start_y: f32,
    pull_last_y: f32,
    pull_last_at: Option<Instant>,
    pull_velocity: f32,
    pull_delta: f32,
    last_step_at: Option<Instant>,
    from_rect: StageRect,
}

impl Default for NowPlayingTransition {
    fn default() -> Self {
        Self::new()
    }
}

impl NowPlayingTransition {
    pub fn new() -> Self {
        Self {
            target_open: false,
            progress: 0.0,
            velocity: 0.0,
            shift_y: 0.0,
            shift_vel: 0.0,
            held: false,
            pull_start_y: 0.0,
            pull_last_y: 0.0,
            pull_last_at: None,
            pull_velocity: 0.0,
            pull_delta: 0.0,
            last_step_at: None,
            from_rect: StageRect::default(),
        }
    }

    pub fn set_from_rect(&mut self, rect: StageRect) {
        self.from_rect = rect;
    }

    pub fn from_rect(&self, win_w: f32, win_h: f32) -> StageRect {
        if self.from_rect.w > 0.0 {
            self.from_rect
        } else {
            let _ = win_w;
            StageRect {
                x: SIDEBAR_WIDTH + 21.0,
                y: (win_h - (PLAYER_BAR_HEIGHT + 48.0) * 0.5).max(0.0),
                w: 48.0,
                h: 48.0,
            }
        }
    }

    pub fn target_open(&self) -> bool {
        self.target_open
    }

    pub fn set_open(&mut self, open: bool) {
        if self.target_open == open {
            return;
        }
        self.target_open = open;
    }

    pub fn progress(&self) -> f32 {
        self.progress
    }

    pub fn shift_y(&self) -> f32 {
        self.shift_y
    }

    pub fn is_held(&self) -> bool {
        self.held
    }

    pub fn is_visible(&self) -> bool {
        self.target_open || self.progress > 0.001
    }

    pub fn is_at_rest(&self) -> bool {
        if self.target_open {
            self.progress >= 1.0 && self.shift_y.abs() <= 0.1 && !self.held
        } else {
            self.progress <= 0.0 && self.shift_y.abs() <= 0.1
        }
    }

    /// Snaps progress immediately (used for deterministic tests or non-animated jumps).
    pub fn snap(&mut self, open: bool) {
        self.target_open = open;
        self.progress = if open { 1.0 } else { 0.0 };
        self.velocity = 0.0;
        self.shift_y = 0.0;
        self.shift_vel = 0.0;
        self.held = false;
        self.last_step_at = None;
    }

    pub fn on_pointer_press(&mut self, y: f32, now: Instant) {
        self.held = true;
        self.pull_start_y = y;
        self.pull_last_y = y;
        self.pull_last_at = Some(now);
        self.pull_velocity = 0.0;
        self.pull_delta = 0.0;
    }

    pub fn on_pointer_move(&mut self, y: f32, win_h: f32, now: Instant, reduce_motion: bool) {
        if !self.held {
            return;
        }
        if let Some(prev) = self.pull_last_at {
            let dt = now.saturating_duration_since(prev).as_secs_f32();
            if dt > 0.0 && (y - self.pull_last_y).abs() > f32::EPSILON {
                self.pull_velocity = (y - self.pull_last_y) / dt;
                self.pull_last_y = y;
                self.pull_last_at = Some(now);
            }
        }
        self.pull_delta = y - self.pull_start_y;
        if !reduce_motion {
            self.shift_y = rubberband(self.pull_delta, 0.0, win_h.max(1.0), win_h.max(1.0));
        }
    }

    /// Returns `true` if the release triggered dismissal.
    pub fn on_pointer_release(&mut self, win_h: f32, now: Instant) -> bool {
        let h = win_h.max(1.0);
        let recent = self
            .pull_last_at
            .is_some_and(|at| now.saturating_duration_since(at) < Duration::from_millis(100));
        let dismiss = self.target_open
            && (self.pull_delta > h * 0.2
                || (self.pull_delta > 24.0 && recent && self.pull_velocity > 700.0));
        if dismiss {
            self.velocity = -self.pull_velocity.max(0.0) / h;
            self.target_open = false;
        }
        self.held = false;
        self.pull_delta = 0.0;
        dismiss
    }

    /// Advances spring/fade animation by `now`. Returns `true` if another frame is needed.
    pub fn step(&mut self, now: Instant, reduce_motion: bool) -> bool {
        let target = if self.target_open { 1.0 } else { 0.0 };
        let dt = match self.last_step_at {
            Some(prev) => now.saturating_duration_since(prev).as_secs_f32().min(0.05),
            None => 1.0 / 60.0,
        };
        self.last_step_at = Some(now);

        let mut active = false;
        if reduce_motion {
            let step = dt / NP_REDUCED_MOTION_DURATION.as_secs_f32();
            if (target - self.progress).abs() <= step + 0.005 {
                self.progress = target;
            } else {
                self.progress += (target - self.progress).signum() * step;
                active = true;
            }
            self.velocity = 0.0;
            self.shift_y = 0.0;
            self.shift_vel = 0.0;
        } else {
            // Critically damped spring matching 340ms duration (~omega = 6.64 / 0.34 = 19.5).
            let omega = 6.64 / NP_SPRING_DURATION.as_secs_f32();
            let (p, v, p_moving) = step_spring(self.progress, self.velocity, target, omega, dt);
            self.progress = p.clamp(0.0, 1.0);
            self.velocity = v;
            active |= p_moving;

            if !self.held && self.shift_y.abs() > 0.01 {
                let (sy, sv, s_moving) = step_spring(self.shift_y, self.shift_vel, 0.0, omega, dt);
                self.shift_y = sy;
                self.shift_vel = sv;
                active |= s_moving;
            } else if !self.held {
                self.shift_y = 0.0;
                self.shift_vel = 0.0;
            }
        }

        if !active {
            self.last_step_at = None;
        }
        active
    }

    /// Computes card inset rect `(x, y, w, h)` during open/close transition.
    pub fn card_rect(&self, win_w: f32, win_h: f32, reduce_motion: bool) -> StageRect {
        if reduce_motion {
            return StageRect {
                x: 0.0,
                y: 0.0,
                w: win_w,
                h: win_h,
            };
        }
        let k = 1.0 - self.progress;
        let from = self.from_rect(win_w, win_h);
        StageRect {
            x: from.x * k,
            y: from.y * k,
            w: lerp(win_w, from.w, k),
            h: lerp(win_h, from.h, k),
        }
    }

    /// Computes staggered rise opacity & vertical offset for element index `n` (`npRise` in `ui_np_transition.go`).
    pub fn rise(&self, n: usize, reduce_motion: bool) -> (f32, f32) {
        if reduce_motion {
            return (1.0, 0.0);
        }
        let from = 0.3 + 0.07 * n as f32;
        let p = smoothstep(from, from + 0.4, self.progress);
        (p, 24.0 * (1.0 - p))
    }

    /// Computes cover radius while morphing from bottom bar (`8px`) to stage (`r`).
    pub fn cover_radius(
        &self,
        r: f32,
        size: f32,
        win_w: f32,
        win_h: f32,
        reduce_motion: bool,
    ) -> f32 {
        if self.progress >= 1.0 || reduce_motion || size <= 0.0 {
            return r;
        }
        let k = 1.0 - self.progress;
        let s = lerp(1.0, self.from_rect(win_w, win_h).w / size, k).max(0.01);
        (lerp(r, NP_FROM_RADIUS, k) / s).min(size * 0.5)
    }
}

fn step_spring(pos: f32, vel: f32, target: f32, omega: f32, dt: f32) -> (f32, f32, bool) {
    let d0 = pos - target;
    if d0.abs() <= 0.002 && vel.abs() <= 0.01 {
        return (target, 0.0, false);
    }
    let e = (-omega * dt).exp();
    let c2 = vel + omega * d0;
    let d = (d0 + c2 * dt) * e;
    let v = (vel - omega * c2 * dt) * e;
    if d.abs() <= 0.002 && v.abs() <= 0.01 {
        return (target, 0.0, false);
    }
    (target + d, v, true)
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

pub fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

pub fn rubberband(val: f32, min_val: f32, max_val: f32, dim: f32) -> f32 {
    let dim = dim.max(1.0);
    let c = 0.55f32;
    if val < min_val {
        let d = min_val - val;
        min_val - (1.0 - (1.0 / ((d * c / dim) + 1.0))) * dim
    } else if val > max_val {
        let d = val - max_val;
        max_val + (1.0 - (1.0 / ((d * c / dim) + 1.0))) * dim
    } else {
        val
    }
}
