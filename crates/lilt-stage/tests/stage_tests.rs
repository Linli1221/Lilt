use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::TestAppContext;
use image::{DynamicImage, Rgba, RgbaImage};
use lilt_core::{BackdropStyle, LyricFrameSnapshot, LyricLine, LyricWord, PlaybackSnapshot, Track};
use lilt_stage::{
    backdrop_colors, build_line_word_highlights, classic_word, lyric_line_opacity, radix,
    rgb_to_hsv, split_parts, stage_next_wake_ms, stage_units, BackdropController,
    D3d11BackdropRenderer, NowPlayingTransition, QuietHoverState, RgbaColor, ScrollHoverGuard,
    ShaderKind, ShaderParams, StagePane, StageView, BACKDROP_FADE_DURATION,
    BACKDROP_FRAME_INTERVAL, BACKDROP_PS_CSO, FLOW_PS_CSO, FOG_PS_CSO, FULLSCREEN_VS_CSO,
    MAX_BACKDROP_TRAILS,
};

fn solid_blurred_cover(r: u8, g: u8, b: u8) -> (u32, u32, Vec<u8>) {
    let mut px = Vec::with_capacity(32 * 32 * 4);
    for _ in 0..(32 * 32) {
        px.extend_from_slice(&[r, g, b, 255]);
    }
    (32, 32, px)
}

fn gradient_blurred_cover() -> (u32, u32, Vec<u8>) {
    let mut px = Vec::with_capacity(64 * 64 * 4);
    for y in 0..64u8 {
        for x in 0..64u8 {
            px.extend_from_slice(&[x * 3, y * 3, 240u8.saturating_sub(x * 3), 255]);
        }
    }
    (64, 64, px)
}

fn bgra_mean_rgb(bgra: &[u8], w: u32, x0: u32, y0: u32, x1: u32, y1: u32) -> (f64, f64, f64) {
    let (mut r, mut g, mut b, mut cnt) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for y in y0..y1 {
        for x in x0..x1 {
            let idx = ((y * w + x) * 4) as usize;
            b += bgra[idx] as f64 / 255.0;
            g += bgra[idx + 1] as f64 / 255.0;
            r += bgra[idx + 2] as f64 / 255.0;
            cnt += 1.0;
        }
    }
    (r / cnt, g / cnt, b / cnt)
}

fn luma(r: f64, g: f64, b: f64) -> f64 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn make_params(tint: RgbaColor, drift: f32, bass: f32) -> ShaderParams {
    let (top, foot) = backdrop_colors(tint);
    ShaderParams {
        top: top.to_f32_array(),
        foot: foot.to_f32_array(),
        shade: radix::INK.with_alpha(0.22).to_f32_array(),
        cover_rect: [0.0, 0.0, 160.0, 80.0],
        base_and_time: [
            radix::GRAY_DARK_2.r as f32 / 255.0,
            radix::GRAY_DARK_2.g as f32 / 255.0,
            radix::GRAY_DARK_2.b as f32 / 255.0,
            drift,
        ],
        fog_deep: [0.08, 0.14, 0.22, 1.0],
        fog_color: [0.35, 0.55, 0.80, 1.0],
        rect_size: [160.0, 80.0],
        image0_size: [0.0, 0.0],
        bass,
        _pad: [0.0; 3],
    }
}

#[test]
fn precompiled_cso_shaders_have_valid_dxbc_headers() {
    for (name, bytes) in [
        ("fullscreen.vs.cso", FULLSCREEN_VS_CSO),
        ("backdrop.ps.cso", BACKDROP_PS_CSO),
        ("flow.ps.cso", FLOW_PS_CSO),
        ("fog.ps.cso", FOG_PS_CSO),
    ] {
        assert!(
            bytes.len() > 32,
            "{name} unexpectedly short: {}",
            bytes.len()
        );
        assert_eq!(&bytes[..4], b"DXBC", "{name} missing DXBC magic header");
    }
}

#[test]
fn d3d11_offscreen_render_backdrop_grain_and_determinism() {
    let mut renderer = D3d11BackdropRenderer::new().expect("D3D11 init failed");
    let (_, _, cover) = solid_blurred_cover(32, 32, 32);
    renderer
        .upload_cover_rgba(1, 32, 32, &cover)
        .expect("cover upload failed");

    let params = make_params(radix::GRAY_DARK_2, 0.0, 0.0);
    let first = renderer
        .render_offscreen_bgra(ShaderKind::Backdrop, 160, 80, &params)
        .expect("backdrop render failed");
    assert_eq!(first.len(), 160 * 80 * 4);
    for px in first.chunks_exact(4) {
        assert_eq!(px[3], 255, "backdrop output must be opaque");
    }

    // Triangular dither + 1px grain should produce multiple red levels across a flat dark cover.
    let y = 40usize;
    let mut levels = BTreeSet::new();
    for x in 50..110usize {
        levels.insert(first[(y * 160 + x) * 4 + 2]);
    }
    assert!(
        levels.len() >= 4,
        "flat dark cover produced only {} red levels across 1:1 physical pixels",
        levels.len()
    );

    // Deterministic across redraws.
    let second = renderer
        .render_offscreen_bgra(ShaderKind::Backdrop, 160, 80, &params)
        .expect("second render failed");
    assert_eq!(first, second, "static backdrop grain changed on redraw");
}

#[test]
fn d3d11_flow_neon_restraint_and_smooth_evolution() {
    let mut renderer = D3d11BackdropRenderer::new().expect("D3D11 init failed");

    // Pure neon green cover should be restrained (no clipped zeros, bounded luma/sat, distinct pools).
    let (_, _, green_cover) = solid_blurred_cover(0, 255, 0);
    renderer
        .upload_cover_rgba(2, 32, 32, &green_cover)
        .expect("upload green");
    let bgra = renderer
        .render_offscreen_bgra(
            ShaderKind::Flow,
            160,
            80,
            &make_params(radix::GRAY_DARK_2, 0.0, 0.0),
        )
        .expect("render green flow");

    let mut weakest = 255u8;
    let (mut peak_luma, mut peak_sat) = (0.0f64, 0.0f64);
    for px in bgra.chunks_exact(4) {
        weakest = weakest.min(px[0]).min(px[1]).min(px[2]);
        let (r, g, b) = (
            px[2] as f64 / 255.0,
            px[1] as f64 / 255.0,
            px[0] as f64 / 255.0,
        );
        let (_, sat, _) = rgb_to_hsv(r, g, b);
        peak_sat = peak_sat.max(sat);
        peak_luma = peak_luma.max(luma(r, g, b));
    }
    assert!(
        weakest > 0 && peak_luma <= 0.37 && peak_sat <= 0.80,
        "neon green restraint failed: min_channel={weakest}, peak_luma={peak_luma:.3}, peak_sat={peak_sat:.3}"
    );

    // Multicolor gradient evolves smoothly over 2.5s without large single-frame jumps.
    let (_, _, grad) = gradient_blurred_cover();
    renderer
        .upload_cover_rgba(3, 64, 64, &grad)
        .expect("upload gradient");
    let f0 = renderer
        .render_offscreen_bgra(
            ShaderKind::Flow,
            160,
            80,
            &make_params(radix::GRAY_DARK_2, 0.0, 0.0),
        )
        .unwrap();
    let f1 = renderer
        .render_offscreen_bgra(
            ShaderKind::Flow,
            160,
            80,
            &make_params(radix::GRAY_DARK_2, 1.0 / 30.0, 0.0),
        )
        .unwrap();
    let f2 = renderer
        .render_offscreen_bgra(
            ShaderKind::Flow,
            160,
            80,
            &make_params(radix::GRAY_DARK_2, 2.5, 0.0),
        )
        .unwrap();

    let mut max_step_diff = 0i32;
    let mut big_changes = 0usize;
    let mut samples = 0usize;
    for y in (0..80).step_by(4) {
        for x in (0..160).step_by(4) {
            let idx = (y * 160 + x) * 4;
            let diff = |a: &[u8], b: &[u8]| -> i32 {
                (a[idx] as i32 - b[idx] as i32).abs()
                    + (a[idx + 1] as i32 - b[idx + 1] as i32).abs()
                    + (a[idx + 2] as i32 - b[idx + 2] as i32).abs()
            };
            max_step_diff = max_step_diff.max(diff(&f0, &f1));
            if diff(&f0, &f2) >= 24 {
                big_changes += 1;
            }
            samples += 1;
        }
    }
    assert!(
        max_step_diff <= 6 && big_changes * 4 >= samples,
        "flow evolution check failed: max_step_diff={max_step_diff}, changed={big_changes}/{samples}"
    );
}

#[test]
fn d3d11_fog_responds_to_bass_energy() {
    let mut renderer = D3d11BackdropRenderer::new().expect("D3D11 init failed");
    let quiet = renderer
        .render_offscreen_bgra(
            ShaderKind::Fog,
            160,
            80,
            &make_params(RgbaColor::rgb(40, 110, 220), 1.5, 0.0),
        )
        .unwrap();
    let loud = renderer
        .render_offscreen_bgra(
            ShaderKind::Fog,
            160,
            80,
            &make_params(RgbaColor::rgb(40, 110, 220), 1.5, 1.0),
        )
        .unwrap();

    let (qr, qg, qb) = bgra_mean_rgb(&quiet, 160, 40, 20, 120, 60);
    let (lr, lg, lb) = bgra_mean_rgb(&loud, 160, 40, 20, 120, 60);
    assert!(
        luma(lr, lg, lb) > luma(qr, qg, qb) + 0.01,
        "bass energy did not brighten fog: quiet={:.3}, loud={:.3}",
        luma(qr, qg, qb),
        luma(lr, lg, lb)
    );
}

#[test]
fn backdrop_sizes_half_res_dynamic_and_1to1_frosted() {
    assert_eq!(
        BackdropController::canvas_size(800.0, 600.0, 2.0, BackdropStyle::Frosted),
        (1600, 1200)
    );
    assert_eq!(
        BackdropController::canvas_size(800.0, 600.0, 2.0, BackdropStyle::Flow),
        (800, 600)
    );
    assert_eq!(
        BackdropController::canvas_size(800.0, 600.0, 2.0, BackdropStyle::Fog),
        (800, 600)
    );
}

#[test]
fn backdrop_freezes_when_paused_with_zero_redraws() {
    for style in [BackdropStyle::Flow, BackdropStyle::Fog] {
        let mut bd = BackdropController::new();
        bd.set_style(style);
        let mut now = Instant::now();
        let (_, _, grad) = gradient_blurred_cover();
        bd.set_preblurred_cover(
            now,
            1,
            100,
            RgbaColor::rgb(90, 130, 210),
            Some((64, 64, grad)),
        );

        // Start playing: eases in and redraws at 30fps.
        let out = bd.update_frame(now, 320.0, 180.0, 1.0, true, 0.7).unwrap();
        assert!(out.redrawn);
        assert!(out.animating);
        assert_eq!(bd.target_size(), (160, 90));

        now += BACKDROP_FRAME_INTERVAL;
        let out = bd.update_frame(now, 320.0, 180.0, 1.0, true, 0.7).unwrap();
        assert!(out.redrawn);
        assert!(bd.speed() > 0.0);

        // Pause: glides smoothly to a stop over ~2-3s, then freezes completely.
        for _ in 0..150 {
            now += BACKDROP_FRAME_INTERVAL;
            bd.update_frame(now, 320.0, 180.0, 1.0, false, 0.0).unwrap();
        }
        assert_eq!(bd.speed(), 0.0);
        assert!(bd.has_current_image());

        let frozen_count = bd.redraw_count();
        let frozen_drift = bd.drift_secs();
        for _ in 0..30 {
            now += BACKDROP_FRAME_INTERVAL;
            let settled = bd.update_frame(now, 320.0, 180.0, 1.0, false, 0.0).unwrap();
            assert!(!settled.redrawn, "{style:?} redrew while paused and frozen");
            assert!(
                !settled.animating,
                "{style:?} stayed animating while frozen"
            );
        }
        assert_eq!(bd.redraw_count(), frozen_count);
        assert_eq!(bd.drift_secs(), frozen_drift);
    }
}

#[test]
fn backdrop_track_change_fades_out_and_releases_immediately_at_zero_alpha() {
    let mut bd = BackdropController::new();
    bd.set_style(BackdropStyle::Frosted);
    let mut now = Instant::now();

    bd.set_preblurred_cover(
        now,
        1,
        10,
        RgbaColor::rgb(220, 40, 40),
        Some(solid_blurred_cover(220, 40, 40)),
    );
    bd.update_frame(now, 320.0, 180.0, 1.0, false, 0.0).unwrap();
    let old_img = Arc::clone(bd.current_image().expect("initial image"));
    assert_eq!(bd.active_trail_count(), 0);

    // Switch to track 2: old texture becomes an independent fade-out trail.
    now += Duration::from_millis(50);
    bd.set_preblurred_cover(
        now,
        2,
        20,
        RgbaColor::rgb(40, 80, 230),
        Some(solid_blurred_cover(40, 80, 230)),
    );
    let mid_outcome = bd.update_frame(now, 320.0, 180.0, 1.0, false, 0.0).unwrap();
    assert!(mid_outcome.fading);
    assert_eq!(bd.active_trail_count(), 1);
    assert!(bd.drain_retired_images().is_empty());

    // Rapid skips beyond MAX_BACKDROP_TRAILS cap trails and immediately retire evicted oldest textures.
    for id in 3..=6 {
        now += Duration::from_millis(16);
        bd.set_preblurred_cover(
            now,
            id,
            (id * 10) as u64,
            RgbaColor::rgb(40, 200, 80),
            Some(solid_blurred_cover(40, 200, 80)),
        );
        bd.update_frame(now, 320.0, 180.0, 1.0, false, 0.0).unwrap();
        assert!(bd.active_trail_count() <= MAX_BACKDROP_TRAILS);
    }
    let evicted = bd.drain_retired_images();
    assert!(
        !evicted.is_empty(),
        "rapid skip should retire excess trails"
    );
    drop(evicted);
    assert_eq!(
        Arc::strong_count(&old_img),
        1,
        "evicted track 1 texture still held extra strong refs"
    );

    // Advance past BACKDROP_FADE_DURATION: remaining trails reach alpha == 0 and release immediately.
    now += BACKDROP_FADE_DURATION + Duration::from_millis(10);
    let done_outcome = bd.update_frame(now, 320.0, 180.0, 1.0, false, 0.0).unwrap();
    assert!(!done_outcome.fading);
    assert_eq!(bd.active_trail_count(), 0);
    let retired = bd.drain_retired_images();
    assert!(
        !retired.is_empty(),
        "expired fade trails must be retired immediately at alpha == 0"
    );
    assert!(bd.paint_layers(now, 1.0).len() == 1);
}

#[test]
fn backdrop_release_and_trim_frees_gpu_targets_and_calls_dxgi_trim() {
    let mut bd = BackdropController::new();
    bd.set_style(BackdropStyle::Fog);
    let now = Instant::now();
    bd.set_preblurred_cover(
        now,
        1,
        99,
        RgbaColor::rgb(120, 180, 240),
        Some(solid_blurred_cover(120, 180, 240)),
    );
    bd.update_frame(now, 640.0, 360.0, 1.0, true, 0.5).unwrap();
    assert!(bd.has_allocated_gpu_targets());
    assert!(bd.has_current_image());

    let weak_img = Arc::downgrade(bd.current_image().unwrap());
    let dropped = bd.release_and_trim();
    assert!(!dropped.is_empty());
    assert!(!bd.has_allocated_gpu_targets());
    assert!(!bd.has_current_image());
    assert_eq!(bd.active_trail_count(), 0);
    assert!(bd.dxgi_trim_calls() >= 1);
    drop(dropped);
    assert!(
        weak_img.upgrade().is_none(),
        "RenderImage leaked after release_and_trim"
    );

    // Resuming after trim recreates offscreen targets cleanly.
    bd.update_frame(now + Duration::from_secs(2), 640.0, 360.0, 1.0, true, 0.5)
        .unwrap();
    assert!(bd.has_allocated_gpu_targets());
    assert!(bd.has_current_image());
}

#[test]
fn word_by_word_lyrics_keep_stable_layout_and_tint_by_progress() {
    let line = LyricLine {
        at_ms: 1000,
        end_ms: 4000,
        text: "Hello world".into(),
        translation: "你好世界".into(),
        timed: true,
        words: vec![
            LyricWord {
                text: "Hello ".into(),
                start_ms: 1000,
                end_ms: 2000,
            },
            LyricWord {
                text: "world".into(),
                start_ms: 2000,
                end_ms: 4000,
            },
        ],
    };

    let (txt_early, hl_early) = build_line_word_highlights(&line, 1500, true, RgbaColor::WHITE);
    let (txt_late, hl_late) = build_line_word_highlights(&line, 3000, true, RgbaColor::WHITE);
    assert_eq!(txt_early.as_ref(), "Hello world");
    assert_eq!(txt_late.as_ref(), "Hello world");
    assert_eq!(hl_early.len(), 2);
    assert_eq!(hl_late.len(), 2);

    // At 1500ms, word 0 is 50% sung (~0.69 alpha), word 1 is unsung (0.38 alpha).
    let a0_early = hl_early[0].1.color.unwrap().a;
    let a1_early = hl_early[1].1.color.unwrap().a;
    assert!(a0_early > a1_early + 0.25);

    // At 3000ms, word 0 is fully sung (1.0 alpha), word 1 is 50% sung (~0.69 alpha).
    let a0_late = hl_late[0].1.color.unwrap().a;
    let a1_late = hl_late[1].1.color.unwrap().a;
    assert!(a0_late > 0.99);
    assert!(a1_late > 0.65 && a1_late < 0.73);

    assert!((lyric_line_opacity(5, Some(5)) - 1.0).abs() < 1e-5);
    assert!((lyric_line_opacity(4, Some(5)) - 0.22).abs() < 1e-5);
    assert!((lyric_line_opacity(6, Some(5)) - 0.40).abs() < 1e-5);
}

#[test]
fn stage_units_splits_and_sleep_budget() {
    let mk = |items: &[&str]| -> Vec<LyricWord> {
        items
            .iter()
            .enumerate()
            .map(|(i, s)| LyricWord {
                text: (*s).into(),
                start_ms: (i as u64) * 1000,
                end_ms: ((i as u64) + 1) * 1000,
            })
            .collect()
    };

    assert_eq!(
        stage_units(&mk(&["从", "不 ", "主", "动 ", "示", "弱"])),
        vec![[0, 2], [2, 4], [4, 6]]
    );
    assert_eq!(
        stage_units(&mk(&["Hello", ", ", "It", "’", "s ", "me"])),
        vec![[0, 2], [2, 5], [5, 6]]
    );
    assert_eq!(
        stage_units(&mk(&["曾", "经", "的", "那", "些", "发", "生", "过"])),
        vec![[0, 4], [4, 8]]
    );

    let ws = mk(&[
        "夜", "空", "中", "最", "亮", "的", "星，", "能", "否", "听", "清",
    ]);
    let units = stage_units(&ws);
    let parts = split_parts(&ws, &units, 2);
    assert_eq!(parts[0].to, 7, "should prefer splitting after 星，");

    // Stage sleeps through settled lines and stops after drift ends.
    let lines = vec![
        LyricLine {
            at_ms: 1000,
            end_ms: 20_000,
            words: vec![LyricWord {
                text: "a".into(),
                start_ms: 1000,
                end_ms: 2000,
            }],
            ..Default::default()
        },
        LyricLine {
            at_ms: 22_000,
            end_ms: 23_000,
            words: vec![LyricWord {
                text: "b".into(),
                start_ms: 22_000,
                end_ms: 23_000,
            }],
            ..Default::default()
        },
    ];
    assert_eq!(
        stage_next_wake_ms(&lines, Some(0), 10_000, 80),
        Some(12_000)
    );
    assert_eq!(stage_next_wake_ms(&lines, Some(1), 27_950, 80), Some(50));
    assert_eq!(stage_next_wake_ms(&lines, Some(1), 28_000, 80), None);

    let look = classic_word(&lines[0].words[0], Default::default(), 1100);
    assert!(look.opacity > 0.5 && look.glow > 0.0);
}

#[test]
fn transition_and_quiet_hover_behavior() {
    let mut tr = NowPlayingTransition::new();
    let mut now = Instant::now();
    tr.set_open(true);
    for _ in 0..40 {
        now += Duration::from_millis(16);
        tr.step(now, false);
    }
    assert!(tr.progress() > 0.99);

    tr.on_pointer_press(100.0, now);
    tr.on_pointer_move(400.0, 800.0, now + Duration::from_millis(30), false);
    assert!(tr.shift_y() > 0.0);
    assert!(tr.on_pointer_release(800.0, now + Duration::from_millis(40)));
    assert!(!tr.target_open());

    let mut qh = QuietHoverState::new();
    assert_eq!(qh.alpha(), 0.0);
    qh.set_pointer_inside(true);
    for _ in 0..20 {
        now += Duration::from_millis(16);
        qh.step(now, false);
    }
    assert!((qh.alpha() - 1.0).abs() < 1e-4);
    qh.set_pointer_inside(false);
    for _ in 0..20 {
        now += Duration::from_millis(16);
        qh.step(now, false);
    }
    assert_eq!(qh.alpha(), 0.0);

    let mut guard = ScrollHoverGuard::new();
    guard.on_scroll(now, 100.0);
    assert!(!guard.is_allowed(now + Duration::from_millis(50)));
    assert!(guard.is_allowed(now + Duration::from_millis(200)));
}

#[gpui::test]
fn stage_view_gpui_render_and_minimize_trim(cx: &mut TestAppContext) {
    // Encode a small valid PNG cover image in memory.
    let img = DynamicImage::ImageRgba8(RgbaImage::from_pixel(16, 16, Rgba([180, 60, 90, 255])));
    let mut png_bytes = Vec::new();
    img.write_to(
        &mut std::io::Cursor::new(&mut png_bytes),
        image::ImageFormat::Png,
    )
    .expect("encode png");

    let (view, visual_cx) = cx.add_window_view(|_, cx| StageView::new(cx));

    let track = Track {
        id: 42,
        name: "七里香".into(),
        duration_ms: 240_000,
        ..Default::default()
    };
    let lines = vec![LyricLine {
        at_ms: 1000,
        end_ms: 5000,
        text: "窗外的麻雀".into(),
        translation: "The sparrow outside".into(),
        timed: true,
        words: vec![
            LyricWord {
                text: "窗外".into(),
                start_ms: 1000,
                end_ms: 2500,
            },
            LyricWord {
                text: "的麻雀".into(),
                start_ms: 2500,
                end_ms: 5000,
            },
        ],
    }];
    let snap = LyricFrameSnapshot {
        track_id: 42,
        playing: false,
        lyrics_loaded: true,
        position_ms: 2000,
        duration_ms: 240_000,
        active_line_index: Some(0),
        current_line: Some(lines[0].clone()),
        ..Default::default()
    };

    view.update(visual_cx, |this, cx| {
        this.set_playback(
            &PlaybackSnapshot {
                current: Some(track),
                playing: false,
                position_ms: 2000,
                duration_ms: 240_000,
                ..Default::default()
            },
            cx,
        );
        this.set_cover_bytes(Some(&png_bytes), 42, cx);
        this.set_lyrics(&lines, Some(&snap), true, cx);
        this.transition.snap(true);
        this.set_pane(StagePane::Lyrics, cx);
    });
    visual_cx.run_until_parked();

    view.read_with(visual_cx, |this, _| {
        assert!(this.is_open());
        assert!(this.cover.image.is_some());
        assert!(this.backdrop.has_current_image());
        assert!(this.backdrop.has_allocated_gpu_targets());
    });

    // Switch to Stage pane and draw.
    view.update(visual_cx, |this, cx| {
        this.set_pane(StagePane::Stage, cx);
    });
    visual_cx.run_until_parked();

    // Minimize / hide to tray triggers immediate backdrop release + delayed cover drop via timer.
    view.update(visual_cx, |this, cx| {
        this.set_window_hidden(true, None, cx);
    });
    visual_cx.run_until_parked();

    // Immediately on hide, backdrop targets are released while cover remains until delayed timer fires.
    view.read_with(visual_cx, |this, _| {
        assert!(!this.backdrop.has_allocated_gpu_targets());
        assert!(!this.backdrop.has_current_image());
        assert!(this.backdrop.dxgi_trim_calls() >= 1);
        assert!(this.cover.image.is_some());
    });

    // Advance past 1s delayed trim wait without calling trim_resources() manually.
    visual_cx
        .background_executor
        .advance_clock(Duration::from_millis(1100));
    visual_cx.run_until_parked();

    view.read_with(visual_cx, |this, _| {
        assert!(!this.backdrop.has_allocated_gpu_targets());
        assert!(!this.backdrop.has_current_image());
        assert!(
            this.cover.image.is_none(),
            "delayed hide trim did not drop cover.image after 1s"
        );
        assert!(this.backdrop.dxgi_trim_calls() >= 2);
    });

    // Unhiding and hiding again within the 30s cooldown must NOT re-trigger the delayed cover drop.
    view.update(visual_cx, |this, cx| {
        this.set_window_hidden(false, None, cx);
        this.set_cover_bytes(Some(&png_bytes), 42, cx);
        this.set_window_hidden(true, None, cx);
    });
    visual_cx
        .background_executor
        .advance_clock(Duration::from_millis(1100));
    visual_cx.run_until_parked();

    view.read_with(visual_cx, |this, _| {
        assert!(
            this.cover.image.is_some(),
            "delayed trim fired inside 30s cooldown"
        );
    });
}
