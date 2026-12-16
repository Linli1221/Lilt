use lilt_core::DesktopLyricsPalette;

pub const RADIX_PAPER_RGB: u32 = 0x00FF_FFFF;
pub const RADIX_PAPER_ARGB: u32 = 0xFFFF_FFFF;
pub const DESKTOP_LYRICS_REST_ALPHA: f32 = 0.478;
pub const DESKTOP_LYRICS_SUNG_ALPHA: f32 = 0.95;

pub const RADIX_GRAY_LIGHT: [&str; 12] = [
    "#fcfcfc", "#f9f9f9", "#f0f0f0", "#e8e8e8", "#e0e0e0", "#d9d9d9", "#cecece", "#bbbbbb",
    "#8d8d8d", "#838383", "#646464", "#202020",
];
pub const RADIX_GRAY_DARK: [&str; 12] = [
    "#111111", "#191919", "#222222", "#2a2a2a", "#313131", "#3a3a3a", "#484848", "#606060",
    "#6e6e6e", "#7b7b7b", "#b4b4b4", "#eeeeee",
];

pub const DESKTOP_LYRICS_PRESETS: [(&str, &str); 6] = [
    ("月白", "#ffffff"),
    ("薄荷", "#b1f1cb"),
    ("雾蓝", "#c2e6ff"),
    ("淡紫", "#e0dffe"),
    ("暖杏", "#ffe7b3"),
    ("浅粉", "#fdd1ea"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ArgbColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl ArgbColor {
    pub const PAPER: Self = Self::rgb(0xFF, 0xFF, 0xFF);
    pub const INK: Self = Self::rgb(0x00, 0x00, 0x00);

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 0xFF }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn from_argb(argb: u32) -> Self {
        Self {
            a: ((argb >> 24) & 0xFF) as u8,
            r: ((argb >> 16) & 0xFF) as u8,
            g: ((argb >> 8) & 0xFF) as u8,
            b: (argb & 0xFF) as u8,
        }
    }

    pub const fn to_argb(self) -> u32 {
        ((self.a as u32) << 24) | ((self.r as u32) << 16) | ((self.g as u32) << 8) | (self.b as u32)
    }

    pub const fn opaque(self) -> Self {
        Self { a: 0xFF, ..self }
    }

    pub fn with_alpha(self, alpha: f32) -> Self {
        let clamped = alpha.clamp(0.0, 1.0);
        Self {
            a: (clamped * 255.0).round() as u8,
            ..self
        }
    }

    pub fn mix(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let lerp_u8 = |a: u8, b: u8| -> u8 {
            (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8
        };
        Self {
            r: lerp_u8(self.r, other.r),
            g: lerp_u8(self.g, other.g),
            b: lerp_u8(self.b, other.b),
            a: lerp_u8(self.a, other.a),
        }
    }

    /// WCAG 2.1 relative luminance in `[0.0, 1.0]`.
    pub fn relative_luminance(self) -> f32 {
        fn linearize(channel: u8) -> f32 {
            let s = f32::from(channel) / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * linearize(self.r) + 0.7152 * linearize(self.g) + 0.0722 * linearize(self.b)
    }
}

/// Parses a `#RRGGBB` or `#RRGGBBAA` (with optional `#` and surrounding whitespace) color string,
/// falling back to opaque white (`#ffffff`) on invalid input (matching `desktop_lyrics_color.go`).
pub fn parse_desktop_lyrics_color(raw: &str) -> ArgbColor {
    let trimmed = raw.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if hex.len() != 6 && hex.len() != 8 {
        return ArgbColor::PAPER;
    }
    let Ok(r) = u8::from_str_radix(&hex[0..2], 16) else {
        return ArgbColor::PAPER;
    };
    let Ok(g) = u8::from_str_radix(&hex[2..4], 16) else {
        return ArgbColor::PAPER;
    };
    let Ok(b) = u8::from_str_radix(&hex[4..6], 16) else {
        return ArgbColor::PAPER;
    };
    let a = if hex.len() == 8 {
        let Ok(alpha) = u8::from_str_radix(&hex[6..8], 16) else {
            return ArgbColor::PAPER;
        };
        alpha
    } else {
        0xFF
    };
    ArgbColor::rgba(r, g, b, a)
}

/// Formats an `ArgbColor` back to settings persistence format (`""` for default opaque white).
pub fn format_desktop_lyrics_color(color: ArgbColor) -> String {
    if color == ArgbColor::PAPER {
        return String::new();
    }
    if color.a == 0xFF {
        format!("#{:02x}{:02x}{:02x}", color.r, color.g, color.b)
    } else {
        format!(
            "#{:02x}{:02x}{:02x}{:02x}",
            color.r, color.g, color.b, color.a
        )
    }
}

/// Radix neutral gray step (`1..=12`) matching `radix.go`.
pub fn radix_gray(dark: bool, step: usize) -> ArgbColor {
    let idx = step.saturating_sub(1).min(11);
    let hex = if dark {
        RADIX_GRAY_DARK[idx]
    } else {
        RADIX_GRAY_LIGHT[idx]
    };
    parse_desktop_lyrics_color(hex)
}

/// White keeps its dim-to-bright alpha treatment; colored presets/custom colors fade
/// from white to the selected color at `DESKTOP_LYRICS_SUNG_ALPHA` as each word is sung.
pub fn desktop_lyric_word_color(color: ArgbColor, progress: f32) -> ArgbColor {
    let progress = progress.clamp(0.0, 1.0);
    if color == ArgbColor::PAPER {
        let brightness = DESKTOP_LYRICS_REST_ALPHA
            + (DESKTOP_LYRICS_SUNG_ALPHA - DESKTOP_LYRICS_REST_ALPHA) * progress;
        return color.with_alpha(brightness);
    }
    ArgbColor::PAPER
        .mix(color, progress)
        .with_alpha(DESKTOP_LYRICS_SUNG_ALPHA)
}

/// Computes contrast-aware ARGB palette for desktop/taskbar lyrics overlays.
pub fn desktop_lyrics_palette(custom_color: &str, dark_backdrop: bool) -> DesktopLyricsPalette {
    let parsed = parse_desktop_lyrics_color(custom_color);
    let layer_alpha = f32::from(parsed.a) / 255.0;
    let rgb = parsed.opaque();

    let highlight = desktop_lyric_word_color(rgb, 1.0);
    let base = desktop_lyric_word_color(rgb, 0.0);
    let secondary = if dark_backdrop {
        radix_gray(true, 12)
    } else {
        radix_gray(false, 12)
    };

    // Apply custom alpha to text layers while choosing an outline/shadow that maximizes contrast.
    let highlight_with_opacity =
        highlight.with_alpha((f32::from(highlight.a) / 255.0) * layer_alpha);
    let base_with_opacity = base.with_alpha((f32::from(base.a) / 255.0) * layer_alpha);
    let secondary_with_opacity =
        secondary.with_alpha((f32::from(secondary.a) / 255.0) * layer_alpha);

    let lum = rgb.relative_luminance();
    let shadow_base = if lum < 0.18 {
        // Dark custom color gets a crisp light halo so it remains readable on any desktop.
        ArgbColor::PAPER.with_alpha(0.92 * layer_alpha)
    } else {
        ArgbColor::INK.with_alpha(0.95 * layer_alpha)
    };

    DesktopLyricsPalette {
        highlight_argb: highlight_with_opacity.to_argb(),
        base_argb: base_with_opacity.to_argb(),
        secondary_argb: secondary_with_opacity.to_argb(),
        shadow_argb: shadow_base.to_argb(),
    }
}

/// Computes WCAG contrast ratio between two opaque sRGB colors (`1.0..=21.0`).
pub fn contrast_ratio(a: ArgbColor, b: ArgbColor) -> f32 {
    let la = a.relative_luminance();
    let lb = b.relative_luminance();
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}
