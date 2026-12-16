use std::sync::Arc;

use lilt_core::{LyricsMode, TrayCommand};

pub type TrayCommandCallback = Arc<dyn Fn(TrayCommand) + Send + Sync>;
pub type TrayUnlockCallback = Arc<dyn Fn() + Send + Sync>;

/// Pure descriptor of the tray menu items for a given state (testable without Win32 GUI).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayMenuModel {
    pub show_label: String,
    pub play_label: &'static str,
    pub lyrics_label: &'static str,
    pub lyrics_checked: bool,
    pub show_unlock_desktop: bool,
    pub unlock_enabled: bool,
    pub quit_label: String,
}

pub fn build_tray_menu_model(
    app_name: &str,
    playing: bool,
    lyrics_enabled: bool,
    lyrics_mode: LyricsMode,
    desktop_locked: bool,
) -> TrayMenuModel {
    let lyrics_label = match lyrics_mode {
        LyricsMode::Taskbar => "任务栏歌词",
        LyricsMode::Desktop => "桌面歌词",
    };
    let show_unlock_desktop = lyrics_mode == LyricsMode::Desktop;
    TrayMenuModel {
        show_label: format!("打开{app_name}"),
        play_label: if playing { "暂停" } else { "播放/暂停" },
        lyrics_label,
        lyrics_checked: lyrics_enabled,
        show_unlock_desktop,
        unlock_enabled: show_unlock_desktop && lyrics_enabled && desktop_locked,
        quit_label: format!("退出{app_name}"),
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use std::sync::mpsc;
    use std::sync::Arc;
    use std::thread::JoinHandle;

    use lilt_core::{LiltError, LyricsMode, Result, TrayCommand};
    use parking_lot::Mutex;
    use tray_icon::menu::{
        CheckMenuItem, Menu, MenuEvent, MenuEventHandler, MenuId, MenuItem, PredefinedMenuItem,
    };
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, MSG, PostThreadMessageW, TranslateMessage, WM_QUIT, WM_USER,
    };

    use super::{TrayCommandCallback, TrayUnlockCallback, build_tray_menu_model};

    const TRAY_PNG_BYTES: &[u8] = include_bytes!("../../../apps/lilt-desktop/assets/tray.png");
    const LILT_TRAY_GUID: u128 = 0x4C49_4C54_5F54_5241_595F_4943_4F4E_0001;
    const WM_TRAY_UPDATE: u32 = WM_USER + 0x51;

    enum TrayMsg {
        Update {
            playing: bool,
            lyrics_enabled: bool,
            lyrics_mode: LyricsMode,
            desktop_locked: bool,
        },
        Shutdown,
    }

    struct MenuIds {
        show: MenuId,
        play_pause: MenuId,
        next: MenuId,
        prev: MenuId,
        toggle_lyrics: MenuId,
        switch_mode: MenuId,
        unlock_desktop: MenuId,
        check_updates: MenuId,
        quit: MenuId,
    }

    fn load_tray_icon() -> Result<Icon> {
        let img = image::load_from_memory(TRAY_PNG_BYTES)
            .map_err(|e| LiltError::Other(format!("decode tray.png failed: {e}")))?
            .into_rgba8();
        let (w, h) = img.dimensions();
        Icon::from_rgba(img.into_raw(), w, h)
            .map_err(|e| LiltError::Other(format!("TrayIcon::from_rgba failed: {e}")))
    }

    pub struct TrayController {
        thread_id: u32,
        tx: mpsc::Sender<TrayMsg>,
        join: Mutex<Option<JoinHandle<()>>>,
    }

    impl TrayController {
        pub fn start(
            tooltip: &str,
            on_command: TrayCommandCallback,
            on_unlock: Option<TrayUnlockCallback>,
        ) -> Result<Self> {
            let tooltip_owned = tooltip.to_string();
            let (init_tx, init_rx) = mpsc::sync_channel::<Result<u32>>(1);
            let (msg_tx, msg_rx) = mpsc::channel::<TrayMsg>();

            let handle = std::thread::Builder::new()
                .name("lilt-tray".into())
                .spawn(move || {
                    let tid = unsafe { GetCurrentThreadId() };
                    let icon = match load_tray_icon() {
                        Ok(i) => i,
                        Err(e) => {
                            let _ = init_tx.send(Err(e));
                            return;
                        }
                    };

                    let model =
                        build_tray_menu_model(&tooltip_owned, false, false, LyricsMode::Desktop, false);

                    let item_show = MenuItem::new(&model.show_label, true, None);
                    let item_play = MenuItem::new(model.play_label, true, None);
                    let item_next = MenuItem::new("下一首", true, None);
                    let item_prev = MenuItem::new("上一首", true, None);
                    let item_lyrics =
                        CheckMenuItem::new(model.lyrics_label, true, model.lyrics_checked, None);
                    let item_switch_mode = MenuItem::new("切换歌词位置", true, None);
                    let item_unlock =
                        MenuItem::new("解锁桌面歌词", model.unlock_enabled, None);
                    let item_updates = MenuItem::new("检查更新…", true, None);
                    let item_quit = MenuItem::new(&model.quit_label, true, None);

                    let ids = Arc::new(MenuIds {
                        show: item_show.id().clone(),
                        play_pause: item_play.id().clone(),
                        next: item_next.id().clone(),
                        prev: item_prev.id().clone(),
                        toggle_lyrics: item_lyrics.id().clone(),
                        switch_mode: item_switch_mode.id().clone(),
                        unlock_desktop: item_unlock.id().clone(),
                        check_updates: item_updates.id().clone(),
                        quit: item_quit.id().clone(),
                    });

                    let menu = Menu::new();
                    let sep1 = PredefinedMenuItem::separator();
                    let sep2 = PredefinedMenuItem::separator();
                    let sep3 = PredefinedMenuItem::separator();
                    let _ = menu.append_items(&[
                        &item_show,
                        &sep1,
                        &item_play,
                        &item_next,
                        &item_prev,
                        &sep2,
                        &item_lyrics,
                        &item_switch_mode,
                        &item_unlock,
                        &sep3,
                        &item_updates,
                        &item_quit,
                    ]);

                    let tray_result = TrayIconBuilder::new()
                        .with_tooltip(&tooltip_owned)
                        .with_icon(icon)
                        .with_menu(Box::new(menu))
                        .with_menu_on_left_click(false)
                        .with_guid(LILT_TRAY_GUID)
                        .build();

                    let _tray: TrayIcon = match tray_result {
                        Ok(t) => t,
                        Err(e) => {
                            let _ = init_tx.send(Err(LiltError::Other(format!(
                                "TrayIconBuilder::build failed: {e}"
                            ))));
                            return;
                        }
                    };

                    let cmd_cb_click = Arc::clone(&on_command);
                    TrayIconEvent::set_event_handler(Some(move |ev: TrayIconEvent| {
                        if let TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        } = ev
                        {
                            cmd_cb_click(TrayCommand::ShowMainWindow);
                        }
                    }));

                    let cmd_cb_menu = Arc::clone(&on_command);
                    let ids_menu = Arc::clone(&ids);
                    let handler: MenuEventHandler = Arc::new(move |ev: MenuEvent| {
                        let id = ev.id();
                        if id == &ids_menu.show {
                            cmd_cb_menu(TrayCommand::ShowMainWindow);
                        } else if id == &ids_menu.play_pause {
                            cmd_cb_menu(TrayCommand::TogglePlay);
                        } else if id == &ids_menu.next {
                            cmd_cb_menu(TrayCommand::Next);
                        } else if id == &ids_menu.prev {
                            cmd_cb_menu(TrayCommand::Previous);
                        } else if id == &ids_menu.toggle_lyrics {
                            cmd_cb_menu(TrayCommand::ToggleLyrics);
                        } else if id == &ids_menu.switch_mode {
                            cmd_cb_menu(TrayCommand::SwitchLyricsMode);
                        } else if id == &ids_menu.unlock_desktop {
                            if let Some(unlock) = &on_unlock {
                                unlock();
                            }
                        } else if id == &ids_menu.check_updates {
                            cmd_cb_menu(TrayCommand::CheckUpdates);
                        } else if id == &ids_menu.quit {
                            cmd_cb_menu(TrayCommand::Quit);
                        }
                    });
                    MenuEvent::set_event_handler(Some(handler));

                    let _ = init_tx.send(Ok(tid));

                    let mut msg = MSG::default();
                    loop {
                        let ret = unsafe { GetMessageW(&mut msg, Some(HWND::default()), 0, 0) };
                        if ret.0 <= 0 {
                            break;
                        }
                        if msg.message == WM_TRAY_UPDATE {
                            while let Ok(action) = msg_rx.try_recv() {
                                match action {
                                    TrayMsg::Update {
                                        playing,
                                        lyrics_enabled,
                                        lyrics_mode,
                                        desktop_locked,
                                    } => {
                                        let m = build_tray_menu_model(
                                            &tooltip_owned,
                                            playing,
                                            lyrics_enabled,
                                            lyrics_mode,
                                            desktop_locked,
                                        );
                                        item_play.set_text(m.play_label);
                                        item_lyrics.set_text(m.lyrics_label);
                                        item_lyrics.set_checked(m.lyrics_checked);
                                        item_unlock.set_enabled(m.unlock_enabled);
                                    }
                                    TrayMsg::Shutdown => {
                                        TrayIconEvent::set_event_handler(None::<fn(TrayIconEvent)>);
                                        MenuEvent::set_event_handler(None::<MenuEventHandler>);
                                        return;
                                    }
                                }
                            }
                            continue;
                        }
                        unsafe {
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }

                    TrayIconEvent::set_event_handler(None::<fn(TrayIconEvent)>);
                    MenuEvent::set_event_handler(None::<MenuEventHandler>);
                })
                .map_err(|e| LiltError::Other(format!("spawn lilt-tray thread failed: {e}")))?;

            let thread_id = init_rx
                .recv()
                .map_err(|e| LiltError::Other(format!("tray init channel closed: {e}")))??;

            Ok(Self {
                thread_id,
                tx: msg_tx,
                join: Mutex::new(Some(handle)),
            })
        }

        pub fn update(
            &self,
            playing: bool,
            lyrics_enabled: bool,
            lyrics_mode: LyricsMode,
            desktop_locked: bool,
        ) {
            let _ = self.tx.send(TrayMsg::Update {
                playing,
                lyrics_enabled,
                lyrics_mode,
                desktop_locked,
            });
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, WM_TRAY_UPDATE, WPARAM(0), LPARAM(0));
            }
        }

        pub fn shutdown(&self) {
            let _ = self.tx.send(TrayMsg::Shutdown);
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, WM_TRAY_UPDATE, WPARAM(0), LPARAM(0));
                let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
            if let Some(handle) = self.join.lock().take() {
                let _ = handle.join();
            }
        }
    }

    impl Drop for TrayController {
        fn drop(&mut self) {
            self.shutdown();
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use lilt_core::{LyricsMode, Result};

    use super::{TrayCommandCallback, TrayUnlockCallback};

    pub struct TrayController;

    impl TrayController {
        pub fn start(
            _tooltip: &str,
            _on_command: TrayCommandCallback,
            _on_unlock: Option<TrayUnlockCallback>,
        ) -> Result<Self> {
            Ok(Self)
        }

        pub fn update(
            &self,
            _playing: bool,
            _lyrics_enabled: bool,
            _lyrics_mode: LyricsMode,
            _desktop_locked: bool,
        ) {
        }

        pub fn shutdown(&self) {}
    }
}

pub use imp::TrayController;
