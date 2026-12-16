use std::sync::Arc;

use gpui::{Hsla, RenderImage, Rgba};
use image::{Delay, Frame, GenericImageView, RgbaImage};
use smallvec::smallvec;

/// RGBA color in 0..=255 sRGB channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct RgbaColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl RgbaColor {
    pub const WHITE: Self = Self::rgb(255, 255, 255);
    pub const BLACK: Self = Self::rgb(0, 0, 0);
    pub const TRANSPARENT: Self = Self::rgba(0, 0, 0, 0);

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub fn with_alpha(self, alpha: f32) -> Self {
        let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        Self { a, ..self }
    }

    pub fn mix(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let lerp_u8 = |a: u8, b: u8| -> u8 {
            ((a as f32) + ((b as f32) - (a as f32)) * t)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        Self {
            r: lerp_u8(self.r, other.r),
            g: lerp_u8(self.g, other.g),
            b: lerp_u8(self.b, other.b),
            a: lerp_u8(self.a, other.a),
        }
    }

    pub fn to_f32_array(self) -> [f32; 4] {
        [
            self.r as f32 / 255.0,
            self.g as f32 / 255.0,
            self.b as f32 / 255.0,
            self.a as f32 / 255.0,
        ]
    }

    pub fn to_gpui_rgba(self) -> Rgba {
        Rgba {
            r: self.r as f32 / 255.0,
            g: self.g as f32 / 255.0,
            b: self.b as f32 / 255.0,
            a: self.a as f32 / 255.0,
        }
    }

    pub fn to_hsla(self) -> Hsla {
        self.to_gpui_rgba().into()
    }
}

/// Radix Colors constants matching `internal/app/radix.go`.
pub mod radix {
    use super::RgbaColor;

    pub const INK: RgbaColor = RgbaColor::rgb(0x00, 0x00, 0x00);
    pub const PAPER: RgbaColor = RgbaColor::rgb(0xff, 0xff, 0xff);
    pub const GRAY_DARK_2: RgbaColor = RgbaColor::rgb(0x19, 0x19, 0x19);
    pub const SAGE_DARK_1: RgbaColor = RgbaColor::rgb(0x10, 0x12, 0x11);
    pub const SAGE_DARK_9: RgbaColor = RgbaColor::rgb(0x63, 0x70, 0x6b);
}

/// Converts normalized RGB `[0.0, 1.0]` to `(hue_deg [0, 360), sat [0, 1], val [0, 1])`.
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
        ((g - b) / d % 6.0) * 60.0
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

/// Converts `(hue_deg, sat, val)` to an opaque `RgbaColor`.
pub fn hsv_to_rgb(h: f64, s: f64, v: f64) -> RgbaColor {
    let h = h.rem_euclid(360.0);
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let (r, g, b) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    let m = v - c;
    RgbaColor::rgb(
        ((r + m) * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
        ((g + m) * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
        ((b + m) * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
    )
}

/// Top and foot gradient colors for frosted/flow backdrops (`backdropColors` in `backdrop.go`).
pub fn backdrop_colors(tint: RgbaColor) -> (RgbaColor, RgbaColor) {
    let (h, mut s, _) = rgb_to_hsv(
        tint.r as f64 / 255.0,
        tint.g as f64 / 255.0,
        tint.b as f64 / 255.0,
    );
    if s > 0.12 {
        s = (s * 1.3).clamp(0.45, 0.66);
    }
    (
        hsv_to_rgb(h, s, 0.35),
        hsv_to_rgb(h, (s * 1.05).min(0.70), 0.24),
    )
}

/// Deep and fog colors for fog backdrop (`fogColors` in `backdrop.go`).
pub fn fog_colors(tint: RgbaColor) -> (RgbaColor, RgbaColor) {
    let (h, mut s, _) = rgb_to_hsv(
        tint.r as f64 / 255.0,
        tint.g as f64 / 255.0,
        tint.b as f64 / 255.0,
    );
    if s > 0.12 {
        s = (s * 1.3).clamp(0.60, 0.85);
    }
    (hsv_to_rgb(h, s, 0.30), hsv_to_rgb(h, s * 0.60, 0.72))
}

/// Computes `coverRect` overscan (`1.08x` cover) matching `coverRect` in `backdrop.go`.
pub fn cover_rect(target_w: f32, target_h: f32, img_w: f32, img_h: f32) -> [f32; 4] {
    if img_w <= 0.0 || img_h <= 0.0 {
        return [0.0, 0.0, 0.0, 0.0];
    }
    let s = 1.08 * (target_w / img_w).max(target_h / img_h);
    let w = img_w * s;
    let h = img_h * s;
    [(target_w - w) * 0.5, (target_h - h) * 0.5, w, h]
}

/// Downsamples an image into an `n x n` RGBA buffer via block averaging (`shrink` in `artwork.go`).
pub fn shrink_rgba(img: &image::DynamicImage, n: u32) -> RgbaImage {
    let (bw, bh) = img.dimensions();
    let n = n.max(1);
    let mut out = RgbaImage::new(n, n);
    if bw == 0 || bh == 0 {
        return out;
    }
    let rgba = img.to_rgba8();
    for y in 0..n {
        let y0 = (y * bh) / n;
        let y1 = (((y + 1) * bh) / n).max(y0 + 1).min(bh);
        let y_step = ((y1 - y0) / 4).max(1);
        for x in 0..n {
            let x0 = (x * bw) / n;
            let x1 = (((x + 1) * bw) / n).max(x0 + 1).min(bw);
            let x_step = ((x1 - x0) / 4).max(1);
            let (mut r, mut g, mut b, mut cnt) = (0u32, 0u32, 0u32, 0u32);
            let mut yy = y0;
            while yy < y1 {
                let mut xx = x0;
                while xx < x1 {
                    let px = rgba.get_pixel(xx, yy).0;
                    r += px[0] as u32;
                    g += px[1] as u32;
                    b += px[2] as u32;
                    cnt += 1;
                    xx += x_step;
                }
                yy += y_step;
            }
            let cnt = cnt.max(1);
            out.put_pixel(
                x,
                y,
                image::Rgba([(r / cnt) as u8, (g / cnt) as u8, (b / cnt) as u8, 255]),
            );
        }
    }
    out
}

/// Extracts the most vivid dominant color (`dominantColor` in `artwork.go`).
pub fn dominant_color(img: &image::DynamicImage) -> RgbaColor {
    let small = shrink_rgba(img, 24);
    const BUCKETS: usize = 18;
    let mut weight = [0.0f64; BUCKETS];
    let mut sum = [[0.0f64; 3]; BUCKETS];
    let mut gray = [0.0f64; 3];
    let raw = small.as_raw();
    let count = (raw.len() / 4).max(1);
    for chunk in raw.chunks_exact(4) {
        let r = chunk[0] as f64 / 255.0;
        let g = chunk[1] as f64 / 255.0;
        let b = chunk[2] as f64 / 255.0;
        let (h, s, v) = rgb_to_hsv(r, g, b);
        gray[0] += r;
        gray[1] += g;
        gray[2] += b;
        if s < 0.15 || v < 0.15 {
            continue;
        }
        let w = s * s * v;
        let k = ((h / 360.0 * BUCKETS as f64) as usize) % BUCKETS;
        weight[k] += w;
        sum[k][0] += r * w;
        sum[k][1] += g * w;
        sum[k][2] += b * w;
    }
    let mut best = 0usize;
    for k in 1..BUCKETS {
        if weight[k] > weight[best] {
            best = k;
        }
    }
    if weight[best] < 2.0 {
        let n = count as f64;
        return RgbaColor::rgb(
            (gray[0] / n * 255.0) as u8,
            (gray[1] / n * 255.0) as u8,
            (gray[2] / n * 255.0) as u8,
        );
    }
    let w = weight[best];
    RgbaColor::rgb(
        (sum[best][0] / w * 255.0) as u8,
        (sum[best][1] / w * 255.0) as u8,
        (sum[best][2] / w * 255.0) as u8,
    )
}

pub const BACKDROP_BLUR_SIZE: usize = 96;

/// Softens cover artwork to a `96x96` RGBA buffer for backdrop shaders (`blurImage` in `artwork.go`).
pub fn blur_cover_rgba(img: &image::DynamicImage) -> (u32, u32, Vec<u8>) {
    let n = BACKDROP_BLUR_SIZE;
    let small = shrink_rgba(img, n as u32);
    let raw = small.as_raw();
    let mut px = vec![[0.0f64; 3]; n * n];
    let mut tmp = vec![[0.0f64; 3]; n * n];

    for (i, chunk) in raw.chunks_exact(4).enumerate() {
        let (r, g, b) = (chunk[0] as f64, chunk[1] as f64, chunk[2] as f64);
        let l = 0.3 * r + 0.59 * g + 0.11 * b;
        px[i] = [l + (r - l) * 1.25, l + (g - l) * 1.25, l + (b - l) * 1.25];
    }

    for _ in 0..3 {
        box_blur(&mut px, &mut tmp, n, 7);
    }

    let mut out = vec![255u8; n * n * 4];
    for (i, p) in px.iter().enumerate() {
        out[4 * i] = p[0].round().clamp(0.0, 255.0) as u8;
        out[4 * i + 1] = p[1].round().clamp(0.0, 255.0) as u8;
        out[4 * i + 2] = p[2].round().clamp(0.0, 255.0) as u8;
        out[4 * i + 3] = 255;
    }
    (n as u32, n as u32, out)
}

fn box_blur(px: &mut [[f64; 3]], tmp: &mut [[f64; 3]], n: usize, radius: isize) {
    let d = (2 * radius + 1) as f64;
    let clamp_idx = |v: isize| -> usize { v.clamp(0, n as isize - 1) as usize };
    for y in 0..n {
        for x in 0..n {
            let mut sum = [0.0f64; 3];
            for k in -radius..=radius {
                let p = px[y * n + clamp_idx(x as isize + k)];
                sum[0] += p[0];
                sum[1] += p[1];
                sum[2] += p[2];
            }
            tmp[y * n + x] = [sum[0] / d, sum[1] / d, sum[2] / d];
        }
    }
    for y in 0..n {
        for x in 0..n {
            let mut sum = [0.0f64; 3];
            for k in -radius..=radius {
                let p = tmp[clamp_idx(y as isize + k) * n + x];
                sum[0] += p[0];
                sum[1] += p[1];
                sum[2] += p[2];
            }
            px[y * n + x] = [sum[0] / d, sum[1] / d, sum[2] / d];
        }
    }
}

/// Wraps premultiplied/opaque BGRA pixels into a GPUI `RenderImage`.
pub fn bgra_to_render_image(width: u32, height: u32, bgra: Vec<u8>) -> Option<Arc<RenderImage>> {
    let buffer = RgbaImage::from_raw(width, height, bgra)?;
    let frame = Frame::from_parts(buffer, 0, 0, Delay::from_numer_denom_ms(0, 1));
    Some(Arc::new(RenderImage::new(smallvec![frame])))
}

/// Decodes encoded cover bytes into an RGBA image, swapping R/B into BGRA for GPUI `RenderImage`.
pub fn decode_cover_to_render_image(
    bytes: &[u8],
) -> Option<(Arc<RenderImage>, image::DynamicImage)> {
    let dyn_img = image::load_from_memory(bytes).ok()?;
    let (w, h) = dyn_img.dimensions();
    let (target_w, target_h) = if w.max(h) > 600 {
        let scale = 600.0 / w.max(h) as f32;
        (
            ((w as f32 * scale).round() as u32).max(1),
            ((h as f32 * scale).round() as u32).max(1),
        )
    } else {
        (w.max(1), h.max(1))
    };
    let resized = if target_w != w || target_h != h {
        dyn_img.resize_exact(target_w, target_h, image::imageops::FilterType::Triangle)
    } else {
        dyn_img.clone()
    };
    let mut bgra = resized.to_rgba8().into_raw();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    let render_img = bgra_to_render_image(target_w, target_h, bgra)?;
    Some((render_img, dyn_img))
}
