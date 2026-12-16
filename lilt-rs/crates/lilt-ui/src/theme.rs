//! Radix Colors palette and Windows system theme watching (`AppsUseLightTheme`).

use std::sync::Arc;

use gpui::{Hsla, Rgba};
use lilt_core::AppearanceMode;

/// Official sRGB hex values from Radix Colors (MIT © WorkOS).
/// Steps 1–2: backgrounds, 3–5: controls, 6–8: borders, 9–10: solid accents, 11–12: text.
pub const RADIX_GRAY_LIGHT: [u32; 12] = [
    0xfcfcfc, 0xf9f9f9, 0xf0f0f0, 0xe8e8e8, 0xe0e0e0, 0xd9d9d9, 0xcecece, 0xbbbbbb, 0x8d8d8d,
    0x838383, 0x646464, 0x202020,
];
pub const RADIX_GRAY_DARK: [u32; 12] = [
    0x111111, 0x191919, 0x222222, 0x2a2a2a, 0x313131, 0x3a3a3a, 0x484848, 0x606060, 0x6e6e6e,
    0x7b7b7b, 0xb4b4b4, 0xeeeeee,
];

pub const RADIX_SAGE_LIGHT: [u32; 12] = [
    0xfbfdfc, 0xf7f9f8, 0xeef1f0, 0xe6e9e8, 0xdfe2e0, 0xd7dad9, 0xcbcfcd, 0xb8bcba, 0x868e8b,
    0x7c8481, 0x5f6563, 0x1a211e,
];
pub const RADIX_SAGE_DARK: [u32; 12] = [
    0x101211, 0x171918, 0x202221, 0x272a29, 0x2e3130, 0x373b39, 0x444947, 0x5b625f, 0x63706b,
    0x717d79, 0xadb5b2, 0xeceeed,
];

pub const RADIX_GREEN_LIGHT: [u32; 12] = [
    0xfbfefc, 0xf4fbf6, 0xe6f6eb, 0xd6f1df, 0xc4e8d1, 0xadddc0, 0x8eceaa, 0x5bb98b, 0x30a46c,
    0x2b9a66, 0x218358, 0x193b2d,
];
pub const RADIX_GREEN_DARK: [u32; 12] = [
    0x0e1512, 0x121b17, 0x132d21, 0x113b29, 0x174933, 0x20573e, 0x28684a, 0x2f7c57, 0x30a46c,
    0x33b074, 0x3dd68c, 0xb1f1cb,
];

pub const RADIX_RED_LIGHT: [u32; 12] = [
    0xfffcfc, 0xfff7f7, 0xfeebec, 0xffdbdc, 0xffcdce, 0xfdbdbe, 0xf4a9aa, 0xeb8e90, 0xe5484d,
    0xdc3e42, 0xce2c31, 0x641723,
];
pub const RADIX_RED_DARK: [u32; 12] = [
    0x191111, 0x201314, 0x3b1219, 0x500f1c, 0x611623, 0x72232d, 0x8c333a, 0xb54548, 0xe5484d,
    0xec5d5e, 0xff9592, 0xffd1d9,
];

pub const RADIX_AMBER_LIGHT: [u32; 12] = [
    0xfefdfb, 0xfefbe9, 0xfff7c2, 0xffee9c, 0xfbe577, 0xf3d673, 0xe9c162, 0xe2a336, 0xffc53d,
    0xffba18, 0xab6400, 0x4f3422,
];
pub const RADIX_AMBER_DARK: [u32; 12] = [
    0x16120c, 0x1d180f, 0x302008, 0x3f2700, 0x4d3000, 0x5c3d05, 0x714f19, 0x8f6424, 0xffc53d,
    0xffd60a, 0xffca16, 0xffe7b3,
];

pub const RADIX_ALPHA: [f32; 12] = [
    0.05, 0.1, 0.15, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 0.95,
];

pub const RADIX_INK_HEX: u32 = 0x000000;
pub const RADIX_PAPER_HEX: u32 = 0xffffff;

/// Step 9 decorative colors.
pub const RADIX_PINK_9_HEX: u32 = 0xd6409f;
pub const RADIX_ORANGE_9_HEX: u32 = 0xf76b15;
pub const RADIX_PURPLE_9_HEX: u32 = 0x8e4ec6;
pub const RADIX_CYAN_9_HEX: u32 = 0x00a2c7;
pub const RADIX_BLUE_9_HEX: u32 = 0x0090ff;

/// Soft text colors for lyrics over the desktop, from the dark scales.
pub const RADIX_BLUE_DARK_12_HEX: u32 = 0xc2e6ff;
pub const RADIX_IRIS_DARK_12_HEX: u32 = 0xe0dffe;
pub const RADIX_PINK_DARK_12_HEX: u32 = 0xfdd1ea;

#[inline]
pub fn hex_hsla(hex: u32) -> Hsla {
    Rgba {
        r: ((hex >> 16) & 0xff) as f32 / 255.0,
        g: ((hex >> 8) & 0xff) as f32 / 255.0,
        b: (hex & 0xff) as f32 / 255.0,
        a: 1.0,
    }
    .into()
}

#[inline]
pub fn radix_ink() -> Hsla {
    hex_hsla(RADIX_INK_HEX)
}

#[inline]
pub fn radix_paper() -> Hsla {
    hex_hsla(RADIX_PAPER_HEX)
}

#[inline]
pub fn radix_gray(dark: bool, step: usize) -> Hsla {
    let idx = step.clamp(1, 12) - 1;
    hex_hsla(if dark { RADIX_GRAY_DARK[idx] } else { RADIX_GRAY_LIGHT[idx] })
}

#[inline]
pub fn radix_sage(dark: bool, step: usize) -> Hsla {
    let idx = step.clamp(1, 12) - 1;
    hex_hsla(if dark { RADIX_SAGE_DARK[idx] } else { RADIX_SAGE_LIGHT[idx] })
}

#[inline]
pub fn radix_green(dark: bool, step: usize) -> Hsla {
    let idx = step.clamp(1, 12) - 1;
    hex_hsla(if dark { RADIX_GREEN_DARK[idx] } else { RADIX_GREEN_LIGHT[idx] })
}

#[inline]
pub fn radix_red(dark: bool, step: usize) -> Hsla {
    let idx = step.clamp(1, 12) - 1;
    hex_hsla(if dark { RADIX_RED_DARK[idx] } else { RADIX_RED_LIGHT[idx] })
}

#[inline]
pub fn radix_amber(dark: bool, step: usize) -> Hsla {
    let idx = step.clamp(1, 12) - 1;
    hex_hsla(if dark { RADIX_AMBER_DARK[idx] } else { RADIX_AMBER_LIGHT[idx] })
}

#[inline]
pub fn radix_black(step: usize) -> Hsla {
    let idx = step.clamp(1, 12) - 1;
    radix_ink().opacity(RADIX_ALPHA[idx])
}

#[inline]
pub fn radix_white(step: usize) -> Hsla {
    let idx = step.clamp(1, 12) - 1;
    radix_paper().opacity(RADIX_ALPHA[idx])
}

#[inline]
pub fn radix_pink_9() -> Hsla {
    hex_hsla(RADIX_PINK_9_HEX)
}
#[inline]
pub fn radix_orange_9() -> Hsla {
    hex_hsla(RADIX_ORANGE_9_HEX)
}
#[inline]
pub fn radix_purple_9() -> Hsla {
    hex_hsla(RADIX_PURPLE_9_HEX)
}
#[inline]
pub fn radix_cyan_9() -> Hsla {
    hex_hsla(RADIX_CYAN_9_HEX)
}
#[inline]
pub fn radix_blue_9() -> Hsla {
    hex_hsla(RADIX_BLUE_9_HEX)
}

#[derive(Debug, Clone, Copy)]
pub struct SidebarPalette {
    pub hover_fill: Hsla,
    pub selected_bg: Hsla,
    pub account_open_bg: Hsla,
    pub divider: Hsla,
}

#[derive(Debug, Clone, Copy)]
pub struct PopoverColors {
    pub fill: Hsla,
    pub edge: Hsla,
    pub track: Hsla,
    pub knob: Hsla,
}

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub bg: Hsla,
    pub sidebar: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub faint: Hsla,
    pub hairline: Hsla,
    pub hover: Hsla,
    pub press: Hsla,
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub accent_text: Hsla,
    pub on_accent: Hsla,
    pub card_shade: Hsla,
    pub danger: Hsla,
    pub danger_bg: Hsla,
    pub danger_hover: Hsla,
    pub amber: Hsla,
    pub amber_bg: Hsla,
    pub popover: PopoverColors,
}

impl Palette {
    pub fn for_dark(dark: bool) -> Self {
        let card_shade = if dark { radix_black(7) } else { radix_black(3) };
        Self {
            dark,
            bg: radix_sage(dark, 1),
            sidebar: radix_sage(dark, 2),
            text: radix_sage(dark, 12),
            muted: radix_sage(dark, 11),
            faint: radix_sage(dark, 11),
            hairline: radix_sage(dark, 6),
            hover: radix_sage(dark, 3),
            press: radix_sage(dark, 5),
            accent: radix_green(dark, 9),
            accent_hover: radix_green(dark, 10),
            accent_text: radix_green(dark, 11),
            on_accent: radix_paper(),
            card_shade,
            danger: radix_red(dark, 11),
            danger_bg: radix_red(dark, 3),
            danger_hover: radix_red(dark, 4),
            amber: radix_amber(dark, 11),
            amber_bg: radix_amber(dark, 3),
            popover: PopoverColors {
                fill: radix_sage(dark, 2),
                edge: radix_sage(dark, 6),
                track: radix_sage(dark, 5),
                knob: radix_paper(),
            },
        }
    }

    pub fn sidebar_colors(&self, material: &str) -> SidebarPalette {
        let solid = material == "solid";
        let acrylic = material.is_empty() || material == "acrylic";
        if !self.dark {
            if solid {
                SidebarPalette {
                    hover_fill: radix_ink().opacity(0.05),
                    selected_bg: radix_ink().opacity(0.095),
                    account_open_bg: radix_ink().opacity(0.065),
                    divider: radix_ink().opacity(0.08),
                }
            } else if acrylic {
                SidebarPalette {
                    hover_fill: radix_ink().opacity(0.065),
                    selected_bg: radix_ink().opacity(0.11),
                    account_open_bg: radix_ink().opacity(0.075),
                    divider: radix_ink().opacity(0.07),
                }
            } else {
                SidebarPalette {
                    hover_fill: radix_ink().opacity(0.055),
                    selected_bg: radix_ink().opacity(0.10),
                    account_open_bg: radix_ink().opacity(0.07),
                    divider: radix_ink().opacity(0.07),
                }
            }
        } else if solid {
            SidebarPalette {
                hover_fill: radix_paper().opacity(0.065),
                selected_bg: radix_paper().opacity(0.115),
                account_open_bg: radix_paper().opacity(0.08),
                divider: radix_paper().opacity(0.08),
            }
        } else if acrylic {
            SidebarPalette {
                hover_fill: radix_paper().opacity(0.075),
                selected_bg: radix_paper().opacity(0.125),
                account_open_bg: radix_paper().opacity(0.09),
                divider: radix_paper().opacity(0.075),
            }
        } else {
            SidebarPalette {
                hover_fill: radix_paper().opacity(0.07),
                selected_bg: radix_paper().opacity(0.12),
                account_open_bg: radix_paper().opacity(0.085),
                divider: radix_paper().opacity(0.075),
            }
        }
    }
}

pub fn resolve_dark_theme(mode: AppearanceMode, system_dark: bool) -> bool {
    match mode {
        AppearanceMode::Light => false,
        AppearanceMode::Dark => true,
        AppearanceMode::System => system_dark,
    }
}

/// Reads Windows `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\AppsUseLightTheme`.
/// Returns `true` when dark theme should be used (`AppsUseLightTheme == 0`).
#[cfg(target_os = "windows")]
pub fn read_windows_apps_use_dark_theme() -> bool {
    use windows_registry::CURRENT_USER;
    let Ok(key) = CURRENT_USER.open(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
    else {
        return false;
    };
    let Ok(val) = key.get_u32("AppsUseLightTheme") else {
        return false;
    };
    val == 0
}

#[cfg(not(target_os = "windows"))]
pub fn read_windows_apps_use_dark_theme() -> bool {
    false
}

/// Watches the Windows `AppsUseLightTheme` registry key using `RegNotifyChangeKeyValue`
/// on a lightweight background thread and invokes `on_change(is_dark)` whenever it changes.
/// Dropping the returned guard stops the watcher thread cleanly.
#[cfg(target_os = "windows")]
pub fn spawn_windows_theme_watcher(
    on_change: Arc<dyn Fn(bool) + Send + Sync>,
) -> ThemeWatcherGuard {
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_NOTIFY, REG_NOTIFY_CHANGE_LAST_SET, RegCloseKey,
        RegNotifyChangeKeyValue, RegOpenKeyExW,
    };
    use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects};
    use windows::core::w;

    let stopped = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stopped);

    // Create a manual-reset event to signal shutdown cleanly.
    let stop_event_raw = unsafe { CreateEventW(None, true, false, None) }
        .map(|h| h.0 as usize)
        .unwrap_or(0);

    std::thread::Builder::new()
        .name("lilt-theme-watch".into())
        .spawn(move || {
            use windows::Win32::Foundation::HANDLE;
            let stop_event = HANDLE(stop_event_raw as *mut _);
            let mut hkey = HKEY::default();
            let subkey = w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
            let open_res = unsafe {
                RegOpenKeyExW(HKEY_CURRENT_USER, subkey, Some(0), KEY_NOTIFY, &mut hkey)
            };
            if open_res.is_err() {
                if !stop_event.is_invalid() {
                    unsafe {
                        let _ = CloseHandle(stop_event);
                    }
                }
                return;
            }
            let reg_event = match unsafe { CreateEventW(None, false, false, None) } {
                Ok(h) => h,
                Err(_) => {
                    unsafe {
                        let _ = RegCloseKey(hkey);
                    }
                    if !stop_event.is_invalid() {
                        unsafe {
                            let _ = CloseHandle(stop_event);
                        }
                    }
                    return;
                }
            };

            let mut last_dark = read_windows_apps_use_dark_theme();
            while !stop_flag.load(Ordering::Relaxed) {
                let notify_res = unsafe {
                    RegNotifyChangeKeyValue(
                        hkey,
                        false,
                        REG_NOTIFY_CHANGE_LAST_SET,
                        Some(reg_event),
                        true,
                    )
                };
                if notify_res.is_err() {
                    break;
                }
                let handles = if !stop_event.is_invalid() {
                    [reg_event, stop_event]
                } else {
                    [reg_event, reg_event]
                };
                let wait = unsafe { WaitForMultipleObjects(&handles, false, u32::MAX) };
                if stop_flag.load(Ordering::Relaxed) {
                    break;
                }
                if wait == WAIT_OBJECT_0 {
                    let now_dark = read_windows_apps_use_dark_theme();
                    if now_dark != last_dark {
                        last_dark = now_dark;
                        on_change(now_dark);
                    }
                } else {
                    break;
                }
            }

            unsafe {
                let _ = CloseHandle(reg_event);
                let _ = RegCloseKey(hkey);
                if !stop_event.is_invalid() {
                    let _ = CloseHandle(stop_event);
                }
            }
        })
        .ok();

    ThemeWatcherGuard {
        stopped,
        #[cfg(target_os = "windows")]
        stop_event_raw,
        #[cfg(target_os = "windows")]
        signal_stop: Box::new(move || {
            use windows::Win32::Foundation::HANDLE;
            if stop_event_raw != 0 {
                unsafe {
                    let _ = SetEvent(HANDLE(stop_event_raw as *mut _));
                }
            }
        }),
    }
}

#[cfg(not(target_os = "windows"))]
pub fn spawn_windows_theme_watcher(
    _on_change: Arc<dyn Fn(bool) + Send + Sync>,
) -> ThemeWatcherGuard {
    ThemeWatcherGuard {
        stopped: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    }
}

pub struct ThemeWatcherGuard {
    stopped: Arc<std::sync::atomic::AtomicBool>,
    #[cfg(target_os = "windows")]
    #[allow(dead_code)]
    stop_event_raw: usize,
    #[cfg(target_os = "windows")]
    signal_stop: Box<dyn Fn() + Send + Sync>,
}

impl Drop for ThemeWatcherGuard {
    fn drop(&mut self) {
        self.stopped.store(true, std::sync::atomic::Ordering::Relaxed);
        #[cfg(target_os = "windows")]
        (self.signal_stop)();
    }
}
