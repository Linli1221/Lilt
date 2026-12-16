use lilt_core::DesktopLyricsPalette;

/// Parses a `#RRGGBB` or `#RRGGBBAA` color string, defaulting to `#FFFFFFFF`.
/// Mirrors `desktopLyricsColor()` in `internal/app/desktop_lyrics_color.go`.
pub fn parse_desktop_lyrics_color(raw: &str) -> u32 {
    let trimmed = raw.trim().trim_start_matches('#');
    match trimmed.len() {
        6 => {
            if let Ok(rgb) = u32::from_str_radix(trimmed, 16) {
                return 0xFF00_0000 | rgb;
            }
        }
        8 => {
            if let Ok(rgba) = u32::from_str_radix(trimmed, 16) {
                let r = (rgba >> 24) & 0xFF;
                let g = (rgba >> 16) & 0xFF;
                let b = (rgba >> 8) & 0xFF;
                let a = rgba & 0xFF;
                return (a << 24) | (r << 16) | (g << 8) | b;
            }
        }
        _ => {}
    }
    0xFFFF_FFFF
}

pub const DESKTOP_LYRICS_REST_ALPHA: f32 = 0.478;
pub const DESKTOP_LYRICS_SUNG_ALPHA: f32 = 0.95;

/// Computes the per-word ARGB color for desktop lyrics given selected `base_argb`
/// and word progress `0.0..=1.0`, matching `desktopLyricWordColor` in Go.
pub fn desktop_lyric_word_argb(base_rgb: u32, progress: f32) -> u32 {
    let p = progress.clamp(0.0, 1.0);
    let r = ((base_rgb >> 16) & 0xFF) as f32;
    let g = ((base_rgb >> 8) & 0xFF) as f32;
    let b = (base_rgb & 0xFF) as f32;

    if (base_rgb & 0x00FF_FFFF) == 0x00FF_FFFF {
        let alpha = DESKTOP_LYRICS_REST_ALPHA
            + (DESKTOP_LYRICS_SUNG_ALPHA - DESKTOP_LYRICS_REST_ALPHA) * p;
        let a = (alpha * 255.0).round() as u32;
        (a << 24) | 0x00FF_FFFF
    } else {
        let mr = (255.0 + (r - 255.0) * p).round().clamp(0.0, 255.0) as u32;
        let mg = (255.0 + (g - 255.0) * p).round().clamp(0.0, 255.0) as u32;
        let mb = (255.0 + (b - 255.0) * p).round().clamp(0.0, 255.0) as u32;
        let a = (DESKTOP_LYRICS_SUNG_ALPHA * 255.0).round() as u32;
        (a << 24) | (mr << 16) | (mg << 8) | mb
    }
}

pub fn argb_to_d2d_color(argb: u32, opacity_mul: f32) -> (f32, f32, f32, f32) {
    let a = (((argb >> 24) & 0xFF) as f32 / 255.0) * opacity_mul.clamp(0.0, 1.0);
    let r = ((argb >> 16) & 0xFF) as f32 / 255.0;
    let g = ((argb >> 8) & 0xFF) as f32 / 255.0;
    let b = (argb & 0xFF) as f32 / 255.0;
    (r, g, b, a)
}

pub fn effective_desktop_palette(
    snapshot_palette: DesktopLyricsPalette,
    settings_color: &str,
) -> DesktopLyricsPalette {
    if !settings_color.trim().is_empty() {
        let parsed = parse_desktop_lyrics_color(settings_color);
        return DesktopLyricsPalette {
            highlight_argb: parsed,
            base_argb: 0xF2FF_FFFF,
            secondary_argb: 0xD8EE_EEEE,
            shadow_argb: 0xF200_0000,
        };
    }
    if snapshot_palette.highlight_argb != 0 {
        return snapshot_palette;
    }
    DesktopLyricsPalette {
        highlight_argb: 0xFFFF_FFFF,
        base_argb: 0x7AFF_FFFF,
        secondary_argb: 0xD8EE_EEEE,
        shadow_argb: 0xF200_0000,
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use std::collections::hash_map::DefaultHasher;
    use std::ffi::c_void;
    use std::hash::{Hash, Hasher};
    use std::mem::size_of;

    use lilt_core::{LayoutCacheKey, LiltError, Result};
    use windows::core::{Interface, PCWSTR};
    use windows::Win32::Foundation::{HMODULE, HWND, POINT, RECT, SIZE};
    use windows::Win32::Graphics::Direct2D::Common::{
        D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
        D2D_RECT_F,
    };
    use windows::Win32::Graphics::Direct2D::{
        D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_CPU_READ,
        D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
        D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_GAMMA_2_2,
        D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_ROUNDED_RECT, D2D1CreateFactory,
        ID2D1Bitmap1, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1, ID2D1RenderTarget,
        ID2D1SolidColorBrush,
    };
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
    };
    use windows::Win32::Graphics::DirectComposition::{
        DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
    };
    use windows::Win32::Graphics::DirectWrite::{
        DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
        DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_MEDIUM,
        DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_HIT_TEST_METRICS, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER,
        DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_METRICS, DWRITE_WORD_WRAPPING_NO_WRAP,
        DWRITE_WORD_WRAPPING_WRAP, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
        IDWriteTextLayout,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
    };
    use windows::Win32::Graphics::Dxgi::{
        DXGI_PRESENT, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
        DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1,
    };
    use windows_numerics::Vector2;
    use windows::Win32::Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
        CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow};

    use super::argb_to_d2d_color;
    use crate::process::to_wide;

    const LAYOUT_CACHE_LIMIT: usize = 16;

    pub fn hash_str(s: &str) -> u64 {
        let mut h = DefaultHasher::new();
        s.hash(&mut h);
        h.finish()
    }

    #[inline]
    pub fn d2d_color(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
        D2D1_COLOR_F { r, g, b, a }
    }

    #[inline]
    pub fn argb_color(argb: u32, opacity_mul: f32) -> D2D1_COLOR_F {
        let (r, g, b, a) = argb_to_d2d_color(argb, opacity_mul);
        D2D1_COLOR_F { r, g, b, a }
    }

    #[derive(Clone)]
    pub struct CachedTextLayout {
        pub layout: IDWriteTextLayout,
        pub width: f32,
        pub height: f32,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub struct TextLayoutSpecKey {
        pub cache_key: LayoutCacheKey,
        pub weight: u16,
        pub wrap: bool,
        pub center_align: bool,
    }

    struct CacheEntry {
        key: TextLayoutSpecKey,
        value: CachedTextLayout,
    }

    pub struct D2DRenderContext {
        pub _d3d_device: ID3D11Device,
        pub dxgi_device: IDXGIDevice,
        pub d2d_factory: ID2D1Factory1,
        pub _d2d_device: ID2D1Device,
        pub dc: ID2D1DeviceContext,
        pub dwrite: IDWriteFactory,
        layout_cache: Vec<CacheEntry>,
    }

    impl D2DRenderContext {
        pub fn new() -> Result<Self> {
            let mut d3d_device: Option<ID3D11Device> = None;
            let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
            let hr = unsafe {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    HMODULE::default(),
                    flags,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut d3d_device),
                    None,
                    None,
                )
            };
            if hr.is_err() || d3d_device.is_none() {
                unsafe {
                    D3D11CreateDevice(
                        None,
                        D3D_DRIVER_TYPE_WARP,
                        HMODULE::default(),
                        flags,
                        None,
                        D3D11_SDK_VERSION,
                        Some(&mut d3d_device),
                        None,
                        None,
                    )
                }
                .map_err(|e| LiltError::Other(format!("D3D11CreateDevice failed: {e}")))?;
            }
            let d3d_device = d3d_device
                .ok_or_else(|| LiltError::Other("D3D11CreateDevice returned None".into()))?;
            let dxgi_device: IDXGIDevice = d3d_device
                .cast()
                .map_err(|e| LiltError::Other(format!("cast IDXGIDevice failed: {e}")))?;

            let d2d_factory: ID2D1Factory1 =
                unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }
                    .map_err(|e| LiltError::Other(format!("D2D1CreateFactory failed: {e}")))?;
            let d2d_device = unsafe { d2d_factory.CreateDevice(&dxgi_device) }
                .map_err(|e| LiltError::Other(format!("ID2D1Factory1::CreateDevice failed: {e}")))?;
            let dc = unsafe { d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE) }
                .map_err(|e| LiltError::Other(format!("CreateDeviceContext failed: {e}")))?;
            let dwrite: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }
                .map_err(|e| LiltError::Other(format!("DWriteCreateFactory failed: {e}")))?;

            Ok(Self {
                _d3d_device: d3d_device,
                dxgi_device,
                d2d_factory,
                _d2d_device: d2d_device,
                dc,
                dwrite,
                layout_cache: Vec::with_capacity(LAYOUT_CACHE_LIMIT),
            })
        }

        pub fn create_brush(&self, color: D2D1_COLOR_F) -> Result<ID2D1SolidColorBrush> {
            unsafe { self.dc.CreateSolidColorBrush(&color, None) }
                .map_err(|e| LiltError::Other(format!("CreateSolidColorBrush failed: {e}")))
        }

        pub fn create_bitmap_from_rgba(&self, rgba: &[u8], w: u32, h: u32) -> Result<ID2D1Bitmap1> {
            let mut bgra = vec![0u8; (w * h * 4) as usize];
            for i in 0..(w * h) as usize {
                let s = i * 4;
                let a = rgba[s + 3] as u32;
                bgra[s] = ((rgba[s + 2] as u32 * a + 127) / 255) as u8;
                bgra[s + 1] = ((rgba[s + 1] as u32 * a + 127) / 255) as u8;
                bgra[s + 2] = ((rgba[s] as u32 * a + 127) / 255) as u8;
                bgra[s + 3] = a as u8;
            }
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            unsafe {
                self.dc.CreateBitmap(
                    windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U {
                        width: w,
                        height: h,
                    },
                    Some(bgra.as_ptr().cast()),
                    w * 4,
                    &props,
                )
            }
            .map_err(|e| LiltError::Other(format!("CreateBitmap failed: {e}")))
        }

        pub fn get_or_shape_layout(
            &mut self,
            text: &str,
            font_family: &str,
            font_size: f32,
            weight: u16,
            dpi: u32,
            max_width: f32,
            max_height: f32,
            wrap: bool,
            center_align: bool,
        ) -> Result<CachedTextLayout> {
            let family = if font_family.trim().is_empty() {
                "Microsoft YaHei UI"
            } else {
                font_family.trim()
            };
            let cache_key = LayoutCacheKey {
                font_hash: hash_str(family),
                font_size_tenths: (font_size * 10.0).round() as u32,
                dpi,
                max_width_px: max_width.max(1.0).round() as u32,
                text_hash: hash_str(text),
            };
            let spec = TextLayoutSpecKey {
                cache_key,
                weight,
                wrap,
                center_align,
            };

            if let Some(pos) = self.layout_cache.iter().position(|e| e.key == spec) {
                let entry = self.layout_cache.remove(pos);
                let out = entry.value.clone();
                self.layout_cache.insert(0, entry);
                return Ok(out);
            }

            let family_w = to_wide(family);
            let locale_w = to_wide("zh-CN");
            let dw_weight = match weight {
                700.. => DWRITE_FONT_WEIGHT_BOLD,
                600..=699 => DWRITE_FONT_WEIGHT_SEMI_BOLD,
                500..=599 => DWRITE_FONT_WEIGHT_MEDIUM,
                _ => DWRITE_FONT_WEIGHT(weight as i32),
            };
            let format: IDWriteTextFormat = unsafe {
                self.dwrite.CreateTextFormat(
                    PCWSTR(family_w.as_ptr()),
                    None,
                    dw_weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    font_size.max(6.0),
                    PCWSTR(locale_w.as_ptr()),
                )
            }
            .map_err(|e| LiltError::Other(format!("CreateTextFormat failed: {e}")))?;

            unsafe {
                let _ = format.SetTextAlignment(if center_align {
                    DWRITE_TEXT_ALIGNMENT_CENTER
                } else {
                    DWRITE_TEXT_ALIGNMENT_LEADING
                });
                let _ = format.SetParagraphAlignment(if wrap {
                    DWRITE_PARAGRAPH_ALIGNMENT_NEAR
                } else {
                    DWRITE_PARAGRAPH_ALIGNMENT_CENTER
                });
                let _ = format.SetWordWrapping(if wrap {
                    DWRITE_WORD_WRAPPING_WRAP
                } else {
                    DWRITE_WORD_WRAPPING_NO_WRAP
                });
            }

            let text_utf16: Vec<u16> = text.encode_utf16().collect();
            let layout = unsafe {
                self.dwrite.CreateTextLayout(
                    &text_utf16,
                    &format,
                    max_width.max(1.0),
                    max_height.max(1.0),
                )
            }
            .map_err(|e| LiltError::Other(format!("CreateTextLayout failed: {e}")))?;

            let mut metrics = DWRITE_TEXT_METRICS::default();
            unsafe {
                let _ = layout.GetMetrics(&mut metrics);
            }
            let cached = CachedTextLayout {
                layout,
                width: metrics.widthIncludingTrailingWhitespace.max(metrics.width),
                height: metrics.height,
            };

            if self.layout_cache.len() >= LAYOUT_CACHE_LIMIT {
                self.layout_cache.pop();
            }
            self.layout_cache.insert(
                0,
                CacheEntry {
                    key: spec,
                    value: cached.clone(),
                },
            );
            Ok(cached)
        }

        /// Computes UTF-16 character X caret position inside a shaped single-line layout.
        pub fn caret_x(&self, layout: &IDWriteTextLayout, utf16_index: u32) -> f32 {
            let mut px = 0.0f32;
            let mut py = 0.0f32;
            let mut hit = DWRITE_HIT_TEST_METRICS::default();
            unsafe {
                let _ = layout.HitTestTextPosition(utf16_index, false, &mut px, &mut py, &mut hit);
            }
            px
        }

        /// Draws text with a horizontal karaoke gradient fill from `sung_color` to `rest_color`
        /// at normalized split `progress` (`0.0..=1.0`) across `text_rect`.
        pub fn draw_karaoke_text(
            &self,
            layout: &IDWriteTextLayout,
            origin: Vector2,
            text_width: f32,
            progress: f32,
            sung_color: D2D1_COLOR_F,
            rest_color: D2D1_COLOR_F,
            outline_color: Option<D2D1_COLOR_F>,
        ) -> Result<()> {
            if let Some(outline) = outline_color {
                let outline_brush = self.create_brush(outline)?;
                for (dx, dy) in [(-0.7, 0.0), (0.7, 0.0), (0.0, -0.7), (0.0, 0.7)] {
                    unsafe {
                        self.dc.DrawTextLayout(
                            Vector2 {
                                X: origin.X + dx,
                                Y: origin.Y + dy,
                            },
                            layout,
                            &outline_brush,
                            windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                        );
                    }
                }
            }

            let p = progress.clamp(0.0, 1.0);
            if p <= 0.001 || text_width <= 1.0 {
                let brush = self.create_brush(if p >= 0.999 { sung_color } else { rest_color })?;
                unsafe {
                    self.dc.DrawTextLayout(
                        origin,
                        layout,
                        &brush,
                        windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                    );
                }
                return Ok(());
            }
            if p >= 0.999 {
                let brush = self.create_brush(sung_color)?;
                unsafe {
                    self.dc.DrawTextLayout(
                        origin,
                        layout,
                        &brush,
                        windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                    );
                }
                return Ok(());
            }

            let soft = (4.0 / text_width).min(0.04);
            let p0 = (p - soft * 0.5).clamp(0.0, 1.0);
            let p1 = (p + soft * 0.5).clamp(p0, 1.0);
            let stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: sung_color,
                },
                D2D1_GRADIENT_STOP {
                    position: p0,
                    color: sung_color,
                },
                D2D1_GRADIENT_STOP {
                    position: p1,
                    color: rest_color,
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: rest_color,
                },
            ];
            let stop_coll = unsafe {
                ID2D1RenderTarget::CreateGradientStopCollection(
                    &self.dc,
                    &stops,
                    D2D1_GAMMA_2_2,
                    D2D1_EXTEND_MODE_CLAMP,
                )
            }
            .map_err(|e| LiltError::Other(format!("CreateGradientStopCollection failed: {e}")))?;

            let grad_props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: Vector2 {
                    X: origin.X,
                    Y: origin.Y,
                },
                endPoint: Vector2 {
                    X: origin.X + text_width,
                    Y: origin.Y,
                },
            };
            let brush = unsafe {
                self.dc
                    .CreateLinearGradientBrush(&grad_props, None, &stop_coll)
            }
            .map_err(|e| LiltError::Other(format!("CreateLinearGradientBrush failed: {e}")))?;

            unsafe {
                self.dc.DrawTextLayout(
                    origin,
                    layout,
                    &brush,
                    windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                );
            }
            Ok(())
        }

        pub fn fill_rounded_rect(
            &self,
            rect: D2D_RECT_F,
            radius: f32,
            color: D2D1_COLOR_F,
        ) -> Result<()> {
            let brush = self.create_brush(color)?;
            unsafe {
                self.dc.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect,
                        radiusX: radius,
                        radiusY: radius,
                    },
                    &brush,
                );
            }
            Ok(())
        }
    }

    /// DirectComposition + DXGI SwapChain target for premultiplied-alpha top-level windows
    /// (used by Desktop Lyrics).
    pub struct DCompSurface {
        dcomp: IDCompositionDevice,
        _target: IDCompositionTarget,
        _visual: IDCompositionVisual,
        swap_chain: IDXGISwapChain1,
        target_bitmap: Option<ID2D1Bitmap1>,
        width: u32,
        height: u32,
    }

    impl DCompSurface {
        pub fn new(ctx: &D2DRenderContext, hwnd: HWND, width: u32, height: u32) -> Result<Self> {
            let w = width.max(1);
            let h = height.max(1);

            let dcomp: IDCompositionDevice = unsafe { DCompositionCreateDevice(&ctx.dxgi_device) }
                .map_err(|e| LiltError::Other(format!("DCompositionCreateDevice failed: {e}")))?;
            let target = unsafe { dcomp.CreateTargetForHwnd(hwnd, true) }
                .map_err(|e| LiltError::Other(format!("CreateTargetForHwnd failed: {e}")))?;
            let visual = unsafe { dcomp.CreateVisual() }
                .map_err(|e| LiltError::Other(format!("CreateVisual failed: {e}")))?;

            let adapter = unsafe { ctx.dxgi_device.GetAdapter() }
                .map_err(|e| LiltError::Other(format!("GetAdapter failed: {e}")))?;
            let factory: IDXGIFactory2 = unsafe { adapter.GetParent() }
                .map_err(|e| LiltError::Other(format!("GetParent IDXGIFactory2 failed: {e}")))?;

            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: windows::Win32::Graphics::Dxgi::DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: 0,
            };

            let swap_chain =
                unsafe { factory.CreateSwapChainForComposition(&ctx.dxgi_device, &desc, None) }
                    .map_err(|e| {
                        LiltError::Other(format!("CreateSwapChainForComposition failed: {e}"))
                    })?;

            unsafe {
                visual
                    .SetContent(&swap_chain)
                    .map_err(|e| LiltError::Other(format!("SetContent failed: {e}")))?;
                target
                    .SetRoot(&visual)
                    .map_err(|e| LiltError::Other(format!("SetRoot failed: {e}")))?;
            }

            let mut s = Self {
                dcomp,
                _target: target,
                _visual: visual,
                swap_chain,
                target_bitmap: None,
                width: w,
                height: h,
            };
            s.bind_backbuffer(ctx)?;
            Ok(s)
        }

        fn bind_backbuffer(&mut self, ctx: &D2DRenderContext) -> Result<()> {
            let surface: IDXGISurface = unsafe { self.swap_chain.GetBuffer(0) }
                .map_err(|e| LiltError::Other(format!("SwapChain::GetBuffer failed: {e}")))?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let bmp = unsafe { ctx.dc.CreateBitmapFromDxgiSurface(&surface, Some(&props)) }
                .map_err(|e| {
                    LiltError::Other(format!("CreateBitmapFromDxgiSurface failed: {e}"))
                })?;
            self.target_bitmap = Some(bmp);
            Ok(())
        }

        pub fn resize(&mut self, ctx: &D2DRenderContext, width: u32, height: u32) -> Result<()> {
            let w = width.max(1);
            let h = height.max(1);
            if w == self.width && h == self.height && self.target_bitmap.is_some() {
                return Ok(());
            }
            unsafe {
                ctx.dc.SetTarget(None);
            }
            self.target_bitmap = None;
            unsafe {
                self.swap_chain
                    .ResizeBuffers(2, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SWAP_CHAIN_FLAG(0))
            }
            .map_err(|e| LiltError::Other(format!("ResizeBuffers failed: {e}")))?;
            self.width = w;
            self.height = h;
            self.bind_backbuffer(ctx)
        }

        pub fn begin_draw(&self, ctx: &D2DRenderContext) -> Result<()> {
            let bmp = self
                .target_bitmap
                .as_ref()
                .ok_or_else(|| LiltError::Other("DCompSurface missing target_bitmap".into()))?;
            unsafe {
                ctx.dc.SetTarget(bmp);
                ctx.dc.BeginDraw();
                ctx.dc.Clear(Some(&D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.0,
                }));
            }
            Ok(())
        }

        pub fn end_draw_and_commit(&self, ctx: &D2DRenderContext) -> Result<()> {
            unsafe {
                ctx.dc
                    .EndDraw(None, None)
                    .map_err(|e| LiltError::Other(format!("D2D EndDraw failed: {e}")))?;
                ctx.dc.SetTarget(None);
                self.swap_chain
                    .Present(1, DXGI_PRESENT(0))
                    .ok()
                    .map_err(|e| LiltError::Other(format!("SwapChain Present failed: {e}")))?;
                self.dcomp
                    .Commit()
                    .map_err(|e| LiltError::Other(format!("DComp Commit failed: {e}")))?;
            }
            Ok(())
        }
    }

    /// Offscreen Direct2D 1.1 target -> CPU staging readback -> `UpdateLayeredWindow`
    /// for `WS_EX_LAYERED` `WS_CHILD` Explorer taskbar windows (and DComp fallback).
    pub struct LayeredD2DSurface {
        render_target: Option<ID2D1Bitmap1>,
        staging: Option<ID2D1Bitmap1>,
        width: u32,
        height: u32,
    }

    impl LayeredD2DSurface {
        pub fn new(ctx: &D2DRenderContext, width: u32, height: u32) -> Result<Self> {
            let mut s = Self {
                render_target: None,
                staging: None,
                width: 0,
                height: 0,
            };
            s.resize(ctx, width, height)?;
            Ok(s)
        }

        pub fn resize(&mut self, ctx: &D2DRenderContext, width: u32, height: u32) -> Result<()> {
            let w = width.max(1);
            let h = height.max(1);
            if w == self.width && h == self.height && self.render_target.is_some() {
                return Ok(());
            }
            unsafe {
                ctx.dc.SetTarget(None);
            }
            let size = windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U {
                width: w,
                height: h,
            };
            let rt_props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let rt = unsafe { ctx.dc.CreateBitmap(size, None, 0, &rt_props) }
                .map_err(|e| LiltError::Other(format!("CreateBitmap RT failed: {e}")))?;

            let st_props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let st = unsafe { ctx.dc.CreateBitmap(size, None, 0, &st_props) }
                .map_err(|e| LiltError::Other(format!("CreateBitmap staging failed: {e}")))?;

            self.render_target = Some(rt);
            self.staging = Some(st);
            self.width = w;
            self.height = h;
            Ok(())
        }

        pub fn begin_draw(&self, ctx: &D2DRenderContext) -> Result<()> {
            let rt = self
                .render_target
                .as_ref()
                .ok_or_else(|| LiltError::Other("LayeredD2DSurface missing render_target".into()))?;
            unsafe {
                ctx.dc.SetTarget(rt);
                ctx.dc.BeginDraw();
                ctx.dc.Clear(Some(&D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.0,
                }));
            }
            Ok(())
        }

        pub fn end_draw_and_present(&self, ctx: &D2DRenderContext, hwnd: HWND) -> Result<()> {
            let rt = self
                .render_target
                .as_ref()
                .ok_or_else(|| LiltError::Other("missing render_target".into()))?;
            let st = self
                .staging
                .as_ref()
                .ok_or_else(|| LiltError::Other("missing staging".into()))?;
            unsafe {
                ctx.dc
                    .EndDraw(None, None)
                    .map_err(|e| LiltError::Other(format!("D2D EndDraw failed: {e}")))?;
                ctx.dc.SetTarget(None);
                st.CopyFromBitmap(None, rt, None)
                    .map_err(|e| LiltError::Other(format!("CopyFromBitmap failed: {e}")))?;
            }

            let mapped = unsafe {
                st.Map(windows::Win32::Graphics::Direct2D::D2D1_MAP_OPTIONS_READ)
            }
            .map_err(|e| LiltError::Other(format!("ID2D1Bitmap1::Map failed: {e}")))?;

            let present_res = present_bgra_to_layered_hwnd(
                hwnd,
                self.width,
                self.height,
                mapped.bits,
                mapped.pitch,
            );
            unsafe {
                let _ = st.Unmap();
            }
            present_res
        }
    }

    fn present_bgra_to_layered_hwnd(
        hwnd: HWND,
        w: u32,
        h: u32,
        src_bits: *const u8,
        src_pitch: u32,
    ) -> Result<()> {
        let screen_dc = unsafe { GetDC(None) };
        let mem_dc = unsafe { CreateCompatibleDC(Some(screen_dc)) };
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: DIB_RGB_COLORS.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut dst_bits: *mut c_void = std::ptr::null_mut();
        let dib = unsafe {
            CreateDIBSection(
                Some(screen_dc),
                &bi,
                DIB_RGB_COLORS,
                &mut dst_bits,
                None,
                0,
            )
        };
        let Ok(dib) = dib else {
            unsafe {
                let _ = DeleteDC(mem_dc);
                ReleaseDC(None, screen_dc);
            }
            return Err(LiltError::Other("CreateDIBSection failed for UpdateLayeredWindow".into()));
        };

        if !dst_bits.is_null() && !src_bits.is_null() {
            let row_bytes = (w * 4) as usize;
            for y in 0..h as usize {
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        src_bits.add(y * src_pitch as usize),
                        dst_bits.cast::<u8>().add(y * row_bytes),
                        row_bytes,
                    );
                }
            }
        }

        let old = unsafe { SelectObject(mem_dc, dib.into()) };
        let size = SIZE {
            cx: w as i32,
            cy: h as i32,
        };
        let pt_src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };

        let mut win_rect = RECT::default();
        let _ = unsafe {
            windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut win_rect)
        };
        let pt_dst = POINT {
            x: win_rect.left,
            y: win_rect.top,
        };

        let res = unsafe {
            UpdateLayeredWindow(
                hwnd,
                Some(screen_dc),
                Some(&pt_dst),
                Some(&size),
                Some(mem_dc),
                Some(&pt_src),
                windows::Win32::Foundation::COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        };

        unsafe {
            SelectObject(mem_dc, old);
            let _ = DeleteObject(dib.into());
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
        }

        res.map_err(|e| LiltError::Other(format!("UpdateLayeredWindow failed: {e}")))
    }
}

#[cfg(target_os = "windows")]
pub use imp::*;
