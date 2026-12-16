//! Memory baseline probe (`mem-before.json`-compatible) using Windows `GetProcessMemoryInfo`.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use lilt_core::{Album, Artist, LyricLine, Playlist, Settings, Track};
use serde::{Deserialize, Serialize};

const MEMORY_GATE_STAGES: &[&str] = &[
    "home-idle",
    "nav-idle",
    "np-closed-idle",
    "hidden",
    "restored",
];

#[derive(Debug, Clone, Default)]
pub struct MemoryProbeOptions {
    pub heavy: bool,
    pub save_path: Option<PathBuf>,
    pub compare_path: Option<PathBuf>,
    pub max_delta_mb: f64,
    pub heap_profile: Option<PathBuf>,
    pub settle_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemorySample {
    pub stage: String,
    #[serde(rename = "workingSetMB")]
    pub working_set_mb: f64,
    #[serde(rename = "privateMB")]
    pub private_mb: f64,
    #[serde(rename = "hasOS")]
    pub has_os: bool,
    #[serde(rename = "heapAllocMB")]
    pub heap_alloc_mb: f64,
    #[serde(rename = "heapInuseMB")]
    pub heap_inuse_mb: f64,
    #[serde(rename = "heapSysMB")]
    pub heap_sys_mb: f64,
    #[serde(rename = "sysMB")]
    pub sys_mb: f64,
    #[serde(rename = "numGC")]
    pub num_gc: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryReport {
    #[serde(rename = "mygoVersion", default, skip_serializing_if = "String::is_empty")]
    pub mygo_version: String,
    pub os: String,
    pub arch: String,
    pub mode: String,
    #[serde(rename = "recordedAt")]
    pub recorded_at: DateTime<Utc>,
    pub samples: Vec<MemorySample>,
}

fn host_os() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

fn host_arch() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64"
    } else if cfg!(target_arch = "x86_64") {
        "amd64"
    } else {
        std::env::consts::ARCH
    }
}

#[cfg(target_os = "windows")]
fn process_memory_mb() -> (f64, f64, bool) {
    use windows::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;

    unsafe {
        let mut pmc = PROCESS_MEMORY_COUNTERS_EX {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        let proc = GetCurrentProcess();
        let ok = GetProcessMemoryInfo(
            proc,
            (&mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
            pmc.cb,
        );
        if ok.is_err() {
            return (0.0, 0.0, false);
        }
        const MB: f64 = 1024.0 * 1024.0;
        (
            pmc.WorkingSetSize as f64 / MB,
            pmc.PrivateUsage as f64 / MB,
            true,
        )
    }
}

#[cfg(not(target_os = "windows"))]
fn process_memory_mb() -> (f64, f64, bool) {
    (0.0, 0.0, false)
}

fn capture_memory_sample(stage: &str, estimated_alloc_bytes: usize) -> MemorySample {
    let (ws, priv_mb, has_os) = process_memory_mb();
    let alloc_mb = estimated_alloc_bytes as f64 / (1024.0 * 1024.0);
    MemorySample {
        stage: stage.to_string(),
        working_set_mb: ws,
        private_mb: priv_mb,
        has_os,
        heap_alloc_mb: alloc_mb,
        heap_inuse_mb: alloc_mb,
        heap_sys_mb: alloc_mb,
        sys_mb: ws,
        num_gc: 0,
    }
}

fn print_memory_sample(s: &MemorySample) {
    if s.has_os {
        println!(
            "{:<16} WS={:6.1}MB Priv={:6.1}MB | HeapAlloc={:5.1}MB Sys={:5.1}MB",
            s.stage, s.working_set_mb, s.private_mb, s.heap_alloc_mb, s.sys_mb
        );
    } else {
        println!(
            "{:<16} HeapAlloc={:5.1}MB Sys={:5.1}MB",
            s.stage, s.heap_alloc_mb, s.sys_mb
        );
    }
}

#[cfg(target_os = "windows")]
mod probe_win {
    use windows::core::w;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, PeekMessageW,
        RegisterClassW, ShowWindow, TranslateMessage, MSG, PM_REMOVE, SW_HIDE, SW_SHOWNOACTIVATE,
        WINDOW_EX_STYLE, WNDCLASSW, WS_OVERLAPPEDWINDOW,
    };

    pub struct ProbeWindow {
        hwnd: HWND,
    }

    impl ProbeWindow {
        pub fn new() -> anyhow::Result<Self> {
            unsafe {
                let hinst = GetModuleHandleW(None)?;
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(wnd_proc),
                    hInstance: hinst.into(),
                    lpszClassName: w!("LiltMemoryProbeWin"),
                    ..Default::default()
                };
                RegisterClassW(&wc);
                let hwnd = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("LiltMemoryProbeWin"),
                    w!("Lilt Memory Probe"),
                    WS_OVERLAPPEDWINDOW,
                    100,
                    100,
                    1180,
                    780,
                    None,
                    None,
                    Some(hinst.into()),
                    None,
                )?;
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                pump();
                Ok(Self { hwnd })
            }
        }

        pub fn hide(&self) {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
                pump();
            }
        }

        pub fn show(&self) {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                pump();
            }
        }
    }

    impl Drop for ProbeWindow {
        fn drop(&mut self) {
            unsafe {
                let _ = DestroyWindow(self.hwnd);
                pump();
            }
        }
    }

    fn pump() {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

#[cfg(not(target_os = "windows"))]
mod probe_win {
    pub struct ProbeWindow;
    impl ProbeWindow {
        pub fn new() -> anyhow::Result<Self> {
            Ok(Self)
        }
        pub fn hide(&self) {}
        pub fn show(&self) {}
    }
}

struct ProbeState {
    _settings: Settings,
    _tracks: Vec<Track>,
    _playlists: Vec<Playlist>,
    _lyrics: Vec<LyricLine>,
    cover_buffers: Vec<Vec<u8>>,
    stage_buffers: Vec<Vec<u8>>,
}

impl ProbeState {
    fn populate(heavy: bool) -> Self {
        let (normal_covers, oversized_covers) = if heavy { (40, 24) } else { (24, 6) };
        let mut tracks = Vec::with_capacity(60);
        for i in 0..60usize {
            tracks.push(Track {
                id: 1000 + i as i64,
                name: format!("测试歌曲 {i:02} - 晴天与春日影"),
                duration_ms: 220_000,
                artists: vec![Artist {
                    id: (i + 1) as i64,
                    name: format!("歌手 {}", i % 10),
                    ..Default::default()
                }],
                album: Album {
                    id: (i + 1) as i64,
                    name: format!("专辑 {}", i % 12),
                    pic_url: format!("https://example.test/cover-{:02}.jpg", i % normal_covers),
                    ..Default::default()
                },
                ..Default::default()
            });
        }

        let mut playlists = Vec::with_capacity(oversized_covers.max(16));
        for i in 0..oversized_covers.max(16) {
            playlists.push(Playlist {
                id: 500 + i as i64,
                name: format!("推荐歌单 {i:02} 深夜听歌"),
                cover_url: format!("https://example.test/playlist-{:02}.jpg", i % oversized_covers),
                track_count: 40,
                tracks: if i == 0 { tracks.clone() } else { Vec::new() },
                ..Default::default()
            });
        }

        let mut lyrics = Vec::with_capacity(80);
        for i in 0..80usize {
            lyrics.push(LyricLine {
                at_ms: (i as u64) * 3000,
                end_ms: (i as u64 + 1) * 3000,
                text: format!("这是第 {i:02} 行歌词测试内容，包含中文和 English Words 123"),
                translation: format!("This is translated lyric line {i:02} for memory measurement"),
                ..Default::default()
            });
        }

        // Simulate decoded cover thumbnails (scaled target pixels, not full 1600x1600)
        let mut cover_buffers = Vec::with_capacity(normal_covers + oversized_covers);
        for i in 0..normal_covers {
            cover_buffers.push(vec![(i & 0xff) as u8; 240 * 240 * 4]);
        }
        for i in 0..oversized_covers {
            cover_buffers.push(vec![((100 + i) & 0xff) as u8; 240 * 240 * 4]);
        }

        Self {
            _settings: Settings::default(),
            _tracks: tracks,
            _playlists: playlists,
            _lyrics: lyrics,
            cover_buffers,
            stage_buffers: Vec::new(),
        }
    }

    fn estimated_bytes(&self) -> usize {
        let covers: usize = self.cover_buffers.iter().map(Vec::len).sum();
        let stage: usize = self.stage_buffers.iter().map(Vec::len).sum();
        covers + stage
    }
}

pub fn validate_memory_samples(report: &MemoryReport) -> Result<()> {
    let mut seen = HashSet::new();
    for s in &report.samples {
        if !seen.insert(s.stage.as_str()) {
            bail!("duplicate stage {:?}", s.stage);
        }
    }
    for &stage in MEMORY_GATE_STAGES {
        if !seen.contains(stage) {
            bail!("missing stage {:?}", stage);
        }
    }
    Ok(())
}

pub fn load_memory_baseline(opts: &MemoryProbeOptions, cur: &MemoryReport) -> Result<MemoryReport> {
    let path = opts
        .compare_path
        .as_ref()
        .context("compare_path missing")?;
    if !path.exists() {
        bail!("baseline {} does not exist", path.display());
    }
    let canon_base = fs::canonicalize(path)?;
    for out_opt in [&opts.save_path, &opts.heap_profile] {
        if let Some(out) = out_opt {
            if let Ok(canon_out) = fs::canonicalize(out) {
                if canon_out == canon_base {
                    bail!(
                        "output {} would overwrite baseline {}",
                        out.display(),
                        path.display()
                    );
                }
            }
        }
    }

    let raw = fs::read_to_string(path)
        .with_context(|| format!("reading baseline {}", path.display()))?;
    let base: MemoryReport =
        serde_json::from_str(&raw).with_context(|| format!("parsing {}", path.display()))?;
    if base.os != cur.os || base.arch != cur.arch || base.mode != cur.mode {
        bail!(
            "incompatible baseline {}: got {}/{} {:?}, want {}/{} {:?}",
            path.display(),
            base.os,
            base.arch,
            base.mode,
            cur.os,
            cur.arch,
            cur.mode
        );
    }
    validate_memory_samples(&base)
        .with_context(|| format!("invalid baseline {}", path.display()))?;
    Ok(base)
}

pub fn compare_memory_report(
    base_path: &Path,
    base: &MemoryReport,
    cur: &MemoryReport,
    max_delta_mb: f64,
) -> Result<()> {
    let by_stage: BTreeMap<&str, &MemorySample> = base
        .samples
        .iter()
        .map(|s| (s.stage.as_str(), s))
        .collect();
    println!(
        "\nComparison vs {} ({} -> {}, mode={}):",
        base_path.display(),
        base.mygo_version,
        cur.mygo_version,
        cur.mode
    );
    let mut failed = Vec::new();
    for s in &cur.samples {
        let Some(prev) = by_stage.get(s.stage.as_str()) else {
            continue;
        };
        let d_heap = s.heap_alloc_mb - prev.heap_alloc_mb;
        if s.has_os && prev.has_os {
            let d_priv = s.private_mb - prev.private_mb;
            let d_ws = s.working_set_mb - prev.working_set_mb;
            println!(
                "{:<16} Priv: {:6.1} -> {:6.1} ({:+5.1}MB) | WS: {:6.1} -> {:6.1} ({:+5.1}MB) | Heap: {:5.1} -> {:5.1} ({:+5.1}MB)",
                s.stage,
                prev.private_mb,
                s.private_mb,
                d_priv,
                prev.working_set_mb,
                s.working_set_mb,
                d_ws,
                prev.heap_alloc_mb,
                s.heap_alloc_mb,
                d_heap
            );
            if max_delta_mb > 0.0
                && MEMORY_GATE_STAGES.contains(&s.stage.as_str())
                && d_priv > max_delta_mb
            {
                failed.push(format!(
                    "{} Private {:+.1}MB (> {:.1}MB)",
                    s.stage, d_priv, max_delta_mb
                ));
            }
        } else {
            println!(
                "{:<16} Heap: {:5.1} -> {:5.1} ({:+5.1}MB)",
                s.stage, prev.heap_alloc_mb, s.heap_alloc_mb, d_heap
            );
            if max_delta_mb > 0.0
                && MEMORY_GATE_STAGES.contains(&s.stage.as_str())
                && d_heap > max_delta_mb
            {
                failed.push(format!(
                    "{} Heap {:+.1}MB (> {:.1}MB)",
                    s.stage, d_heap, max_delta_mb
                ));
            }
        }
    }
    if !failed.is_empty() {
        bail!(
            "memory regression exceeded threshold: {}",
            failed.join("; ")
        );
    }
    Ok(())
}

fn save_memory_report(path: &Path, report: &MemoryReport) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let mut raw = serde_json::to_string_pretty(report)?;
    raw.push('\n');
    fs::write(path, raw)?;
    Ok(())
}

pub fn run_memory_probe(opts: &MemoryProbeOptions) -> Result<()> {
    let mode = if opts.heavy { "heavy" } else { "standard" };
    let mut report = MemoryReport {
        mygo_version: format!("lilt-rs-{}", env!("CARGO_PKG_VERSION")),
        os: host_os().to_string(),
        arch: host_arch().to_string(),
        mode: mode.to_string(),
        recorded_at: Utc::now(),
        samples: Vec::new(),
    };

    let base = if opts.compare_path.is_some() {
        Some(load_memory_baseline(opts, &report)?)
    } else {
        None
    };

    let settle = Duration::from_millis(opts.settle_ms);
    let mut record = |stage: &str, bytes: usize| {
        let sample = capture_memory_sample(stage, bytes);
        print_memory_sample(&sample);
        report.samples.push(sample);
    };

    record("start", 0);
    let mut state = ProbeState::populate(opts.heavy);
    record("populate", state.estimated_bytes());

    let win = probe_win::ProbeWindow::new()?;
    std::thread::sleep(settle);
    record("home", state.estimated_bytes());
    std::thread::sleep(settle);
    record("home-idle", state.estimated_bytes());

    std::thread::sleep(settle);
    record("nav", state.estimated_bytes());
    std::thread::sleep(settle);
    record("nav-idle", state.estimated_bytes());

    // Simulate Now Playing stage offscreen target allocation & release
    state.stage_buffers.push(vec![1u8; 640 * 360 * 4]);
    std::thread::sleep(settle);
    record("np-open", state.estimated_bytes());

    state.stage_buffers.push(vec![2u8; 640 * 360 * 4]);
    std::thread::sleep(settle);
    record("np-stage", state.estimated_bytes());

    state.stage_buffers.clear();
    state.stage_buffers.shrink_to_fit();
    std::thread::sleep(settle);
    record("np-closed", state.estimated_bytes());
    std::thread::sleep(settle);
    record("np-closed-idle", state.estimated_bytes());

    win.hide();
    std::thread::sleep(settle);
    record("hidden", state.estimated_bytes());

    win.show();
    std::thread::sleep(settle);
    record("restored", state.estimated_bytes());
    drop(win);

    if let Some(hp) = &opts.heap_profile {
        save_memory_report(hp, &report)?;
    }

    validate_memory_samples(&report)?;
    if let Some(save_path) = &opts.save_path {
        save_memory_report(save_path, &report)?;
        println!("\nsaved memory baseline to {}", save_path.display());
    }
    if let (Some(cmp_path), Some(base_report)) = (&opts.compare_path, &base) {
        compare_memory_report(cmp_path, base_report, &report, opts.max_delta_mb)?;
    }
    Ok(())
}

fn parse_args() -> Result<MemoryProbeOptions> {
    let mut opts = MemoryProbeOptions {
        settle_ms: 100,
        ..Default::default()
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let norm = arg.strip_prefix("--").or_else(|| arg.strip_prefix('-')).unwrap_or(arg);
        match norm {
            "heavy" => opts.heavy = true,
            "save" => {
                i += 1;
                opts.save_path = Some(PathBuf::from(
                    args.get(i).context("missing value for -save")?,
                ));
            }
            "compare" => {
                i += 1;
                opts.compare_path = Some(PathBuf::from(
                    args.get(i).context("missing value for -compare")?,
                ));
            }
            "max-delta" => {
                i += 1;
                let v = args.get(i).context("missing value for -max-delta")?;
                opts.max_delta_mb = v.parse().context("invalid -max-delta")?;
            }
            "heap-profile" => {
                i += 1;
                opts.heap_profile = Some(PathBuf::from(
                    args.get(i).context("missing value for -heap-profile")?,
                ));
            }
            "settle-ms" => {
                i += 1;
                let v = args.get(i).context("missing value for -settle-ms")?;
                opts.settle_ms = v.parse().context("invalid -settle-ms")?;
            }
            "h" | "help" => {
                println!(
                    "Usage: check-memory [-heavy] [-save path] [-compare path] [-max-delta mb] [-heap-profile path] [-settle-ms ms]"
                );
                std::process::exit(0);
            }
            other => bail!("unknown flag '-{other}'"),
        }
        i += 1;
    }
    Ok(opts)
}

fn main() -> Result<()> {
    let opts = parse_args()?;
    run_memory_probe(&opts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_report() -> MemoryReport {
        MemoryReport {
            mygo_version: "lilt-rs-0.7.0".into(),
            os: "windows".into(),
            arch: "amd64".into(),
            mode: "standard".into(),
            recorded_at: Utc::now(),
            samples: MEMORY_GATE_STAGES
                .iter()
                .map(|stage| MemorySample {
                    stage: (*stage).to_string(),
                    working_set_mb: 120.0,
                    private_mb: 100.0,
                    has_os: true,
                    heap_alloc_mb: 10.0,
                    heap_inuse_mb: 10.0,
                    heap_sys_mb: 10.0,
                    sys_mb: 120.0,
                    num_gc: 0,
                })
                .collect(),
        }
    }

    #[test]
    fn validates_and_compares_memory_baselines() {
        let dir = tempfile::tempdir().unwrap();
        let base_path = dir.path().join("base.json");
        let mut base = test_report();
        save_memory_report(&base_path, &base).unwrap();

        let mut cur = test_report();
        let opts = MemoryProbeOptions {
            compare_path: Some(base_path.clone()),
            save_path: Some(dir.path().join("after.json")),
            ..Default::default()
        };
        let loaded = load_memory_baseline(&opts, &cur).unwrap();
        cur.samples[4].private_mb += 20.0;
        compare_memory_report(&base_path, &loaded, &cur, 20.0).unwrap();

        cur.samples[4].private_mb += 1.0;
        assert!(compare_memory_report(&base_path, &loaded, &cur, 20.0).is_err());

        // Prevent overwriting baseline
        let overwrite_opts = MemoryProbeOptions {
            compare_path: Some(base_path.clone()),
            save_path: Some(base_path.clone()),
            ..Default::default()
        };
        assert!(load_memory_baseline(&overwrite_opts, &cur).is_err());

        // Missing stage rejected
        base.samples.pop();
        save_memory_report(&base_path, &base).unwrap();
        assert!(load_memory_baseline(&opts, &cur).is_err());
    }
}
