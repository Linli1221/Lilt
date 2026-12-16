//! Root GPUI window (`LiltRootView`), keyboard shortcuts, StageView synchronization,
//! and borderless Windows `TitlebarOptions` window creation.

use std::sync::Arc;

use gpui::{
    AnyElement, App, AppContext, Bounds, Context, Entity, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyBinding, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Task, TitlebarOptions, Window, WindowBounds,
    WindowHandle, WindowOptions, actions, div, prelude::FluentBuilder, px, size, uniform_list,
};
use lilt_core::{Settings, Track};
use lilt_stage::{StageAction, StagePane, StageSlotBuilders, StageView};

use crate::components::cards::pill_button;
use crate::components::cover::cover_box;
use crate::components::overlays::render_overlays;
use crate::components::player_bar::render_player_bar;
use crate::components::sidebar::render_sidebar;
use crate::components::text_input::TextInput;
use crate::components::titlebar::render_titlebar;
use crate::icons::{ICON_HEART, ICON_HEART_FILL, ICON_PLAY, ICON_TRASH, icon};
use crate::pages::render_active_page;
use crate::state::{
    AccountEntity, AppModel, AppServices, ContextMenuState, HomeEntity, LibraryEntity,
    PlayerEntity, Route, SearchEntity, SettingsEntity,
};
use crate::theme::{Palette, radix_red};

actions!(
    lilt_ui,
    [
        TogglePlayPause,
        NextTrack,
        PrevTrack,
        FocusSearch,
        ToggleLikeCurrent,
        ToggleNowPlaying,
        NewPlaylist,
        OpenSettings,
        GoBack,
        EscapeAction,
        SelectStagePane1,
        SelectStagePane2,
        SelectStagePane3,
        SelectStagePane4,
        SelectStagePane5,
    ]
);

/// Registers desktop keyboard shortcuts on GPUI's keymap.
pub fn register_key_bindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("space", TogglePlayPause, Some("LiltRoot && !TextInput")),
        KeyBinding::new("ctrl-right", NextTrack, Some("LiltRoot")),
        KeyBinding::new("ctrl-left", PrevTrack, Some("LiltRoot")),
        KeyBinding::new("ctrl-f", FocusSearch, Some("LiltRoot")),
        KeyBinding::new("ctrl-d", ToggleLikeCurrent, Some("LiltRoot")),
        KeyBinding::new("ctrl-l", ToggleNowPlaying, Some("LiltRoot")),
        KeyBinding::new("ctrl-n", NewPlaylist, Some("LiltRoot")),
        KeyBinding::new("ctrl-,", OpenSettings, Some("LiltRoot")),
        KeyBinding::new("alt-left", GoBack, Some("LiltRoot")),
        KeyBinding::new("ctrl-[", GoBack, Some("LiltRoot")),
        KeyBinding::new("escape", EscapeAction, Some("LiltRoot")),
        KeyBinding::new("ctrl-1", SelectStagePane1, Some("LiltRoot")),
        KeyBinding::new("ctrl-2", SelectStagePane2, Some("LiltRoot")),
        KeyBinding::new("ctrl-3", SelectStagePane3, Some("LiltRoot")),
        KeyBinding::new("ctrl-4", SelectStagePane4, Some("LiltRoot")),
        KeyBinding::new("ctrl-5", SelectStagePane5, Some("LiltRoot")),
    ]);
}

/// Builds the full reactive GPUI Entity graph (`AppModel` + 6 domain entities) and starts initial loaders.
pub fn build_app_model(
    services: AppServices,
    settings: Settings,
    cx: &mut App,
) -> Entity<AppModel> {
    let account = cx.new(|_| AccountEntity::new(Arc::clone(&services.api)));
    let home = cx.new(|_| HomeEntity::new(Arc::clone(&services.api)));
    let library = cx.new(|_| LibraryEntity::new(Arc::clone(&services.api)));
    let search = cx.new(|_| SearchEntity::new(Arc::clone(&services.api)));
    let player = cx.new(|_| {
        PlayerEntity::new(
            Arc::clone(&services.audio),
            Arc::clone(&services.api),
            services.lyrics_overlay.clone(),
            services.win_shell.clone(),
        )
    });
    let settings_ent = cx.new(|_| {
        SettingsEntity::new(
            settings,
            services.paths.clone(),
            Arc::clone(&services.audio),
            services.lyrics_overlay.clone(),
            services.updater.clone(),
        )
    });

    let model = cx.new(|_| {
        AppModel::new(
            services,
            account.clone(),
            home.clone(),
            library.clone(),
            search.clone(),
            player.clone(),
            settings_ent.clone(),
        )
    });

    let model_weak_signin = model.downgrade();
    let model_weak_toast = model.downgrade();
    account.update(cx, |acc, cx| {
        acc.set_callbacks(
            Arc::new(move |cx, profile| {
                if let Some(m) = model_weak_signin.upgrade() {
                    m.update(cx, |m, cx| {
                        let signed_in = profile.is_some();
                        m.home
                            .update(cx, |h, cx| h.on_account_changed(signed_in, cx));
                        cx.notify();
                    });
                }
            }),
            Arc::new(move |cx, msg| {
                if let Some(m) = model_weak_toast.upgrade() {
                    m.update(cx, |m, cx| {
                        m.push_toast(msg);
                        cx.notify();
                    });
                }
            }),
        );
        acc.start_restore_session(cx);
    });

    let model_weak_player_toast = model.downgrade();
    player.update(cx, |p, cx| {
        p.set_on_toast(Arc::new(move |cx, msg| {
            if let Some(m) = model_weak_player_toast.upgrade() {
                m.update(cx, |m, cx| {
                    m.push_toast(msg);
                    cx.notify();
                });
            }
        }));
        p.start_watching(cx);
    });

    home.update(cx, |h, cx| h.load_home(cx));
    settings_ent.update(cx, |s, cx| s.start_watching_system_theme(cx));

    model
}

/// Root window view hosting the custom borderless titlebar, 232px sidebar, active page,
/// 84px bottom player bar, overlays, and embedded `lilt_stage::StageView`.
pub struct LiltRootView {
    pub model: Entity<AppModel>,
    pub stage: Entity<StageView>,
    pub search_input: Entity<TextInput>,
    pub name_input: Entity<TextInput>,
    pub focus_handle: FocusHandle,
    last_stage_track_id: i64,
    last_stage_cover_url: String,
    last_stage_liked: bool,
    last_stage_open: bool,
    _subscriptions: Vec<Subscription>,
}

impl LiltRootView {
    pub fn new(model: Entity<AppModel>, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let search_input = cx.new(|cx| TextInput::new("搜索歌曲、歌单、歌手", cx));
        let name_input = cx.new(|cx| TextInput::new("输入歌单名称", cx));
        let stage = cx.new(StageView::new);

        let model_for_change = model.clone();
        let model_for_submit = model.clone();
        search_input.update(cx, |input, _cx| {
            input.on_change(move |text, _window, cx| {
                let query = text.to_string();
                model_for_change.update(cx, |m, cx| {
                    m.search.update(cx, |s, cx| s.set_draft(query, cx));
                    cx.notify();
                });
            });
            input.on_submit(move |text, _window, cx| {
                let query = text.to_string();
                model_for_submit.update(cx, |m, cx| m.submit_search(query, cx));
            });
            let focus_back = focus_handle.clone();
            input.on_escape(move |window, cx| {
                focus_back.focus(window, cx);
            });
        });

        let model_for_name_change = model.clone();
        let model_for_name_submit = model.clone();
        name_input.update(cx, |input, _cx| {
            input.on_change(move |text, _window, cx| {
                let text = text.to_string();
                model_for_name_change.update(cx, |m, cx| {
                    m.name_dialog.draft = text;
                    cx.notify();
                });
            });
            input.on_submit(move |_text, _window, cx| {
                model_for_name_submit.update(cx, |m, cx| m.submit_name_dialog(cx));
            });
            let focus_back = focus_handle.clone();
            let model_esc = model.clone();
            input.on_escape(move |window, cx| {
                model_esc.update(cx, |m, cx| {
                    m.name_dialog.open = false;
                    cx.notify();
                });
                focus_back.focus(window, cx);
            });
        });

        // Wire StageView action callbacks back to AppModel / PlayerEntity / SettingsEntity.
        // Always defer via `cx.defer` so any synchronous emission from inside a `StageView`
        // listener releases `StageView`'s `EntityMap` lease before observers update `StageView`.
        let model_for_stage = model.clone();
        let stage_weak = stage.downgrade();
        stage.update(cx, |s, _cx| {
            s.set_on_action(move |action, _window, cx| {
                let model_for_stage = model_for_stage.clone();
                let stage_weak = stage_weak.clone();
                cx.defer(move |cx| {
                    model_for_stage.update(cx, |m, cx| {
                        match action {
                            StageAction::Play => {
                                let playing = m.player.read(cx).snapshot.playing;
                                if !playing {
                                    m.player.update(cx, |p, cx| p.toggle_play(cx));
                                }
                            }
                            StageAction::Pause => {
                                let playing = m.player.read(cx).snapshot.playing;
                                if playing {
                                    m.player.update(cx, |p, cx| p.toggle_play(cx));
                                }
                            }
                            StageAction::TogglePlay => {
                                m.player.update(cx, |p, cx| p.toggle_play(cx));
                            }
                            StageAction::Next => {
                                m.player.update(cx, |p, cx| p.next(cx));
                            }
                            StageAction::Prev => {
                                m.player.update(cx, |p, cx| p.previous(cx));
                            }
                            StageAction::SeekMs(ms) => {
                                m.player.update(cx, |p, cx| p.seek_ms(ms, cx));
                            }
                            StageAction::SetVolume(vol) => {
                                m.player.update(cx, |p, cx| p.set_volume(vol, cx));
                            }
                            StageAction::ToggleLike(track_id) => {
                                let track = m
                                    .player
                                    .read(cx)
                                    .snapshot
                                    .current
                                    .clone()
                                    .filter(|t| t.id == track_id);
                                if let Some(tr) = track {
                                    m.account.update(cx, |acc, cx| acc.toggle_like_track(&tr, cx));
                                }
                            }
                            StageAction::ExitRadio => {
                                m.player.update(cx, |p, cx| p.exit_radio(cx));
                            }
                            StageAction::Close => {
                                m.player.update(cx, |p, cx| {
                                    p.now_playing_open = false;
                                    cx.notify();
                                });
                                if let Some(st) = stage_weak.upgrade() {
                                    st.update(cx, |sv, cx| sv.set_open(false, cx));
                                }
                            }
                            StageAction::SelectPane(pane) => {
                                if pane == StagePane::Comments {
                                    let tid =
                                        m.player.read(cx).snapshot.current.as_ref().map(|t| t.id);
                                    if let Some(tid) = tid {
                                        m.player.update(cx, |p, cx| p.load_comments_for(tid, cx));
                                    }
                                }
                                if let Some(st) = stage_weak.upgrade() {
                                    st.update(cx, |sv, cx| sv.set_pane(pane, cx));
                                }
                            }
                            StageAction::SetStageStyle(style) => {
                                m.settings
                                    .update(cx, |set, cx| set.set_stage_style(style.as_str(), cx));
                            }
                            StageAction::SetStageSparks(sparks) => {
                                m.settings
                                    .update(cx, |set, cx| set.set_stage_sparks(sparks, cx));
                            }
                            StageAction::SetLyricsFontSize(size) => {
                                m.settings
                                    .update(cx, |set, cx| set.set_lyrics_font_size(size, cx));
                            }
                        }
                        cx.notify();
                    });
                });
            });

            s.set_slots(build_stage_slots(model.clone()));
        });

        // Bridge ArtPipeline background decode ready notifications onto GPUI main thread.
        let (art_tx, art_rx) = async_channel::unbounded::<String>();
        model.read(cx).services.art.set_on_ready(Arc::new(move |url| {
            let _ = art_tx.try_send(url);
        }));
        cx.spawn(async move |this, cx| {
            while art_rx.recv().await.is_ok() {
                while art_rx.try_recv().is_ok() {}
                let _ = this.update(cx, |view, cx| {
                    view.sync_stage_state(cx);
                    cx.notify();
                });
            }
        })
        .detach();

        // Observe all 7 domain entities for localized state sync + re-render.
        let m_read = model.read(cx);
        let account = m_read.account.clone();
        let home = m_read.home.clone();
        let library = m_read.library.clone();
        let search = m_read.search.clone();
        let player = m_read.player.clone();
        let settings = m_read.settings.clone();

        let subscriptions = vec![
            cx.observe(&model, |this, _, cx| {
                this.sync_dialog_inputs(cx);
                this.sync_stage_state(cx);
                cx.notify();
            }),
            cx.observe(&account, |this, _, cx| {
                this.sync_stage_state(cx);
                cx.notify();
            }),
            cx.observe(&home, |_, _, cx| cx.notify()),
            cx.observe(&library, |_, _, cx| cx.notify()),
            cx.observe(&search, |_, _, cx| cx.notify()),
            cx.observe(&player, |this, _, cx| {
                this.sync_stage_state(cx);
                cx.notify();
            }),
            cx.observe(&settings, |this, _, cx| {
                this.sync_input_palettes(cx);
                this.sync_stage_state(cx);
                cx.notify();
            }),
        ];

        let mut view = Self {
            model,
            stage,
            search_input,
            name_input,
            focus_handle,
            last_stage_track_id: 0,
            last_stage_cover_url: String::new(),
            last_stage_liked: false,
            last_stage_open: false,
            _subscriptions: subscriptions,
        };
        view.sync_input_palettes(cx);
        view.sync_stage_state(cx);
        view
    }

    fn sync_input_palettes(&self, cx: &mut Context<Self>) {
        let palette = self.model.read(cx).settings.read(cx).palette();
        self.search_input.update(cx, |i, _| i.set_palette(palette));
        self.name_input.update(cx, |i, _| i.set_palette(palette));
    }

    fn sync_dialog_inputs(&mut self, cx: &mut Context<Self>) {
        let (open, draft, is_rename) = {
            let m = self.model.read(cx);
            (
                m.name_dialog.open,
                m.name_dialog.draft.clone(),
                m.name_dialog.rename_playlist_id.is_some(),
            )
        };
        if open {
            self.name_input.update(cx, |input, cx| {
                if input.value != draft {
                    input.set_text(draft, cx);
                }
                input.placeholder = if is_rename {
                    "输入新的歌单名称".into()
                } else {
                    "输入歌单名称".into()
                };
            });
        }
    }

    fn sync_stage_state(&mut self, cx: &mut Context<Self>) {
        let (snapshot, lyrics, lyric_snapshot, lyrics_loaded, now_playing_open, liked, settings, art, current_track) = {
            let m = self.model.read(cx);
            let p = m.player.read(cx);
            let acc = m.account.read(cx);
            let set = m.settings.read(cx);
            let cur = p.snapshot.current.clone();
            let liked = cur.as_ref().is_some_and(|t| acc.is_liked(t.id));
            (
                p.snapshot.clone(),
                p.lyrics.clone(),
                p.lyric_snapshot.clone(),
                p.lyrics_loaded,
                p.now_playing_open,
                liked,
                set.settings.clone(),
                Arc::clone(&m.services.art),
                cur,
            )
        };

        let track_id = current_track.as_ref().map(|t| t.id).unwrap_or(0);
        let cover_url = current_track
            .as_ref()
            .map(|t| t.album.pic_url.clone())
            .unwrap_or_default();
        let cover_bytes = if !cover_url.is_empty() {
            art.get_or_request(&cover_url, 600, true, true)
                .map(|decoded| decoded.raw_bytes)
        } else {
            None
        };

        let track_changed = track_id != self.last_stage_track_id || cover_url != self.last_stage_cover_url;
        let liked_changed = liked != self.last_stage_liked;
        let open_changed = now_playing_open != self.last_stage_open;

        self.stage.update(cx, |sv, cx| {
            sv.set_playback(&snapshot, cx);
            sv.set_lyrics(&lyrics, lyric_snapshot.as_ref(), lyrics_loaded, cx);
            sv.set_settings(&settings, cx);
            if liked_changed || track_changed {
                sv.set_liked(liked, cx);
            }
            if let Some(bytes) = cover_bytes.as_ref() {
                sv.set_cover_bytes(Some(bytes.as_slice()), track_id, cx);
            } else if track_changed {
                sv.set_cover_bytes(None, track_id, cx);
            }
            if open_changed || sv.is_open() != (now_playing_open && track_id > 0) {
                sv.set_open(now_playing_open, cx);
            }
        });

        self.last_stage_track_id = track_id;
        self.last_stage_cover_url = cover_url;
        self.last_stage_liked = liked;
        self.last_stage_open = now_playing_open;
    }

    fn on_toggle_play(&mut self, _: &TogglePlayPause, _window: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| {
            m.player.update(cx, |p, cx| p.toggle_play(cx));
        });
    }

    fn on_next_track(&mut self, _: &NextTrack, _window: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| {
            m.player.update(cx, |p, cx| p.next(cx));
        });
    }

    fn on_prev_track(&mut self, _: &PrevTrack, _window: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| {
            m.player.update(cx, |p, cx| p.previous(cx));
        });
    }

    fn on_focus_search(&mut self, _: &FocusSearch, window: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| {
            m.player.update(cx, |p, _cx| p.now_playing_open = false);
            if !matches!(m.route, Route::Search { .. }) {
                let q = m.search.read(cx).submitted_query.clone();
                let tab = m.search.read(cx).active_tab;
                m.open_route(Route::Search { query: q, tab }, cx);
            }
        });
        let handle = self.search_input.read(cx).focus_handle.clone();
        handle.focus(window, cx);
        self.search_input.update(cx, |i, cx| i.select_all(cx));
    }

    fn on_toggle_like_current(
        &mut self,
        _: &ToggleLikeCurrent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.update(cx, |m, cx| m.like_current_track(cx));
    }

    fn on_toggle_now_playing(
        &mut self,
        _: &ToggleNowPlaying,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.update(cx, |m, cx| {
            m.player.update(cx, |p, cx| {
                if p.snapshot.current.is_some() {
                    p.now_playing_open = !p.now_playing_open;
                    p.queue_drawer_open = false;
                    cx.notify();
                }
            });
            cx.notify();
        });
    }

    fn on_new_playlist(&mut self, _: &NewPlaylist, _window: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| m.open_new_playlist_dialog(None, cx));
    }

    fn on_open_settings(&mut self, _: &OpenSettings, _window: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| m.switch_root(Route::Settings, cx));
    }

    fn on_go_back(&mut self, _: &GoBack, _window: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| {
            if m.player.read(cx).now_playing_open {
                m.player.update(cx, |p, cx| {
                    p.now_playing_open = false;
                    cx.notify();
                });
            } else {
                m.go_back(cx);
            }
            cx.notify();
        });
    }

    fn on_escape(&mut self, _: &EscapeAction, window: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| {
            if m.context_menu.is_some() {
                m.context_menu = None;
            } else if m.name_dialog.open {
                m.name_dialog.open = false;
            } else if m.delete_dialog.open {
                m.delete_dialog.open = false;
            } else if m.sign_out_open {
                m.sign_out_open = false;
            } else if m.account.read(cx).qr.open {
                m.account.update(cx, |acc, cx| acc.close_login(cx));
            } else if m.player.read(cx).queue_drawer_open {
                m.player.update(cx, |p, _cx| p.queue_drawer_open = false);
            } else if m.player.read(cx).volume_open {
                m.player.update(cx, |p, _cx| p.volume_open = false);
            } else if m.player.read(cx).now_playing_open {
                m.player.update(cx, |p, _cx| p.now_playing_open = false);
            } else if m.account_menu_open {
                m.account_menu_open = false;
            }
            cx.notify();
        });
        self.focus_handle.focus(window, cx);
    }

    fn select_stage_pane(&mut self, pane: StagePane, cx: &mut Context<Self>) {
        if !self.model.read(cx).player.read(cx).now_playing_open {
            return;
        }
        if pane == StagePane::Comments {
            let tid = self
                .model
                .read(cx)
                .player
                .read(cx)
                .snapshot
                .current
                .as_ref()
                .map(|t| t.id);
            if let Some(tid) = tid {
                self.model
                    .update(cx, |m, cx| m.player.update(cx, |p, cx| p.load_comments_for(tid, cx)));
            }
        }
        self.stage.update(cx, |sv, cx| sv.set_pane(pane, cx));
    }
}

impl Focusable for LiltRootView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for LiltRootView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (palette, np_open, evicted) = {
            let m = self.model.read(cx);
            let palette = m.settings.read(cx).palette();
            let np_open = m.player.read(cx).now_playing_open
                && m.player.read(cx).snapshot.current.is_some();
            let evicted = m.services.art.drain_evicted_images();
            (palette, np_open, evicted)
        };

        // Release evicted GPUI RenderImages from GPU atlas when memory budget is exceeded.
        for img in evicted {
            cx.drop_image(img, Some(window));
        }

        let titlebar = render_titlebar(&self.model, &self.search_input, palette, window, cx);
        let sidebar = render_sidebar(&self.model, palette, cx);
        let page = render_active_page(&self.model, palette, window, cx);
        let player_bar = render_player_bar(&self.model, &self.stage, palette, cx);
        let overlays = render_overlays(&self.model, &self.name_input, palette, cx);

        div()
            .id("lilt-root")
            .key_context("LiltRoot")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_toggle_play))
            .on_action(cx.listener(Self::on_next_track))
            .on_action(cx.listener(Self::on_prev_track))
            .on_action(cx.listener(Self::on_focus_search))
            .on_action(cx.listener(Self::on_toggle_like_current))
            .on_action(cx.listener(Self::on_toggle_now_playing))
            .on_action(cx.listener(Self::on_new_playlist))
            .on_action(cx.listener(Self::on_open_settings))
            .on_action(cx.listener(Self::on_go_back))
            .on_action(cx.listener(Self::on_escape))
            .on_action(cx.listener(|this, _: &SelectStagePane1, _, cx| {
                this.select_stage_pane(StagePane::Lyrics, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectStagePane2, _, cx| {
                this.select_stage_pane(StagePane::Stage, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectStagePane3, _, cx| {
                this.select_stage_pane(StagePane::Queue, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectStagePane4, _, cx| {
                this.select_stage_pane(StagePane::Wall, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectStagePane5, _, cx| {
                this.select_stage_pane(StagePane::Comments, cx);
            }))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(palette.bg)
            .text_color(palette.text)
            .overflow_hidden()
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_row()
                    .min_h_0()
                    .child(sidebar)
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .min_h_0()
                            .child(titlebar)
                            .child(div().flex_1().min_h_0().overflow_hidden().child(page)),
                    ),
            )
            .child(player_bar)
            .when(np_open, |el| {
                el.child(
                    div()
                        .id("stage-overlay-host")
                        .absolute()
                        .inset_0()
                        .child(self.stage.clone()),
                )
            })
            .child(overlays)
    }
}

fn build_stage_slots(model: Entity<AppModel>) -> StageSlotBuilders {
    let model_queue = model.clone();
    let model_wall = model.clone();
    let model_comments = model.clone();
    let model_menu = model;

    StageSlotBuilders {
        queue_pane: Some(Arc::new(move |_window, cx| {
            render_stage_queue_pane(&model_queue, cx)
        })),
        wall_pane: Some(Arc::new(move |_window, cx| {
            render_stage_wall_pane(&model_wall, cx)
        })),
        comments_pane: Some(Arc::new(move |_window, cx| {
            render_stage_comments_pane(&model_comments, cx)
        })),
        song_menu: Some(Arc::new(move |track, _window, cx| {
            render_stage_track_menu(&model_menu, track, cx)
        })),
    }
}

fn render_stage_queue_pane(model: &Entity<AppModel>, cx: &App) -> AnyElement {
    let m = model.read(cx);
    let p = m.player.read(cx);
    let queue = Arc::new(p.snapshot.queue.clone());
    let current_id = p.snapshot.current.as_ref().map(|t| t.id);
    let scroll_handle = p.queue_scroll_handle.clone();
    let art = Arc::clone(&m.services.art);
    let dark_glass = Palette::for_dark(true);
    let count = queue.len();

    if count == 0 {
        return div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(14.0))
            .text_color(dark_glass.muted)
            .child("播放列表为空")
            .into_any_element();
    }

    let model_list = model.clone();
    div()
        .flex_1()
        .flex()
        .flex_col()
        .min_h_0()
        .p(px(20.0))
        .gap(px(12.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(16.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(dark_glass.text)
                        .child(format!("播放队列 ({count})")),
                ),
        )
        .child(
            uniform_list("stage-queue-list", count, move |range, _window, _cx| {
                let mut items = Vec::with_capacity(range.len());
                for ix in range {
                    let tr = &queue[ix];
                    let active = current_id == Some(tr.id);
                    let m_play = model_list.clone();
                    let m_del = model_list.clone();
                    let list_copy = (*queue).clone();
                    let title: SharedString = tr.name.clone().into();
                    let sub: SharedString = tr.artist_names().into();
                    let pic = tr.album.pic_url.clone();

                    items.push(
                        div()
                            .id(("stage-q-row", ix))
                            .h(px(54.0))
                            .px(px(10.0))
                            .rounded(px(8.0))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .when(active, |el| el.bg(dark_glass.hover))
                            .hover(|s| s.bg(dark_glass.hover))
                            .cursor_pointer()
                            .on_click(move |_, _, cx| {
                                m_play.update(cx, |m, cx| {
                                    m.play_tracks(list_copy.clone(), ix, cx);
                                });
                            })
                            .child(cover_box(
                                &art,
                                &pic,
                                76,
                                px(38.0),
                                px(6.0),
                                false,
                                dark_glass,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(if active {
                                                dark_glass.accent
                                            } else {
                                                dark_glass.text
                                            })
                                            .truncate()
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(dark_glass.muted)
                                            .truncate()
                                            .child(sub),
                                    ),
                            )
                            .child(
                                div()
                                    .id(("stage-q-del", ix))
                                    .w(px(26.0))
                                    .h(px(26.0))
                                    .rounded(px(6.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(|s| s.bg(dark_glass.hover))
                                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(move |_, _, cx| {
                                        m_del.update(cx, |m, cx| {
                                            m.player.update(cx, |p, cx| p.remove_from_queue(ix, cx));
                                        });
                                    })
                                    .child(icon(ICON_TRASH, px(13.0), dark_glass.muted)),
                            )
                            .into_any_element(),
                    );
                }
                items
            })
            .flex_1()
            .w_full()
            .track_scroll(&scroll_handle),
        )
        .into_any_element()
}

fn render_stage_wall_pane(model: &Entity<AppModel>, cx: &App) -> AnyElement {
    let m = model.read(cx);
    let p = m.player.read(cx);
    let current = p.snapshot.current.clone();
    let picked = p.picked_up.clone();
    let dark_glass = Palette::for_dark(true);
    let model_btn = model.clone();

    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .p(px(24.0))
        .gap(px(14.0))
        .child(
            div()
                .text_size(px(16.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(dark_glass.text)
                .child("随心听 · 选歌"),
        )
        .when_some(picked, |el, pk| {
            el.child(
                div()
                    .px(px(14.0))
                    .py(px(8.0))
                    .rounded(px(10.0))
                    .bg(dark_glass.sidebar)
                    .text_size(px(13.0))
                    .text_color(dark_glass.muted)
                    .child(format!("上次听到：{}", pk.heard)),
            )
        })
        .when_some(current, |el, tr| {
            el.child(
                div()
                    .text_size(px(13.0))
                    .text_color(dark_glass.muted)
                    .child(format!("正在播放：{} — {}", tr.name, tr.artist_names())),
            )
        })
        .child(
            div()
                .id("stage-wall-fm")
                .px(px(16.0))
                .py(px(8.0))
                .rounded(px(999.0))
                .bg(dark_glass.accent)
                .text_size(px(13.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(dark_glass.text)
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(6.0))
                .on_click(move |_, _, cx| {
                    model_btn.update(cx, |m, cx| {
                        m.player.update(cx, |p, cx| p.start_personal_fm(cx));
                    });
                })
                .child(icon(ICON_PLAY, px(13.0), dark_glass.text))
                .child("开启私人漫游"),
        )
        .into_any_element()
}

fn render_stage_comments_pane(model: &Entity<AppModel>, cx: &App) -> AnyElement {
    let m = model.read(cx);
    let p = m.player.read(cx);
    let comments = &p.comments;
    let track_id = p.snapshot.current.as_ref().map(|t| t.id).unwrap_or(0);
    let dark_glass = Palette::for_dark(true);
    let model_load = model.clone();

    if comments.track_id != track_id && !comments.loading {
        let model_req = model.clone();
        return div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.0))
            .child(
                div()
                    .text_size(px(13.5))
                    .text_color(dark_glass.muted)
                    .child("查看歌曲精彩评论"),
            )
            .child(pill_button(
                "stage-comments-load",
                None,
                "加载评论",
                dark_glass.accent,
                dark_glass.on_accent,
                move |cx| {
                    model_req.update(cx, |m, cx| {
                        if track_id > 0 {
                            m.player.update(cx, |p, cx| p.load_comments_for(track_id, cx));
                        }
                    });
                },
            ))
            .into_any_element();
    }

    let mut rows: Vec<AnyElement> = Vec::new();
    if !comments.hot.is_empty() {
        rows.push(
            div()
                .text_size(px(12.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(dark_glass.accent)
                .child("精彩评论")
                .into_any_element(),
        );
        for c in &comments.hot {
            rows.push(render_comment_row(c, dark_glass));
        }
    }
    if !comments.latest.is_empty() {
        rows.push(
            div()
                .mt(px(8.0))
                .text_size(px(12.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(dark_glass.muted)
                .child(format!("最新评论 ({})", comments.total))
                .into_any_element(),
        );
        for c in &comments.latest {
            rows.push(render_comment_row(c, dark_glass));
        }
    }

    div()
        .id("stage-comments-scroll")
        .flex_1()
        .overflow_y_scroll()
        .p(px(20.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .children(rows)
        .when(comments.loading, |el| {
            el.child(
                div()
                    .py(px(12.0))
                    .text_size(px(12.5))
                    .text_color(dark_glass.muted)
                    .child("正在加载评论..."),
            )
        })
        .when(comments.more && !comments.loading, |el| {
            el.child(
                div()
                    .py(px(8.0))
                    .flex()
                    .justify_center()
                    .child(pill_button(
                        "stage-comments-more",
                        None,
                        "加载更多",
                        dark_glass.hover,
                        dark_glass.text,
                        move |cx| {
                            model_load.update(cx, |m, cx| {
                                if track_id > 0 {
                                    m.player.update(cx, |p, cx| p.load_comments_for(track_id, cx));
                                }
                            });
                        },
                    )),
            )
        })
        .into_any_element()
}

fn render_comment_row(c: &lilt_core::Comment, palette: Palette) -> AnyElement {
    let nick: SharedString = c.user.nickname.clone().into();
    let content: SharedString = c.content.clone().into();
    let likes = c.liked_count;
    div()
        .p(px(12.0))
        .rounded(px(10.0))
        .bg(palette.sidebar)
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(palette.muted)
                        .child(nick),
                )
                .when(likes > 0, |el| {
                    el.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(palette.faint)
                            .child(format!("{likes} 赞")),
                    )
                }),
        )
        .child(
            div()
                .text_size(px(13.0))
                .text_color(palette.text)
                .child(content),
        )
        .into_any_element()
}

fn render_stage_track_menu(model: &Entity<AppModel>, track: &Track, cx: &App) -> AnyElement {
    let dark_glass = Palette::for_dark(true);
    let liked = model.read(cx).account.read(cx).is_liked(track.id);
    let tr_like = track.clone();
    let tr_menu = track.clone();
    let m_like = model.clone();
    let m_menu = model.clone();

    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(
            div()
                .id("stage-slot-like")
                .w(px(30.0))
                .h(px(30.0))
                .rounded(px(999.0))
                .flex()
                .items_center()
                .justify_center()
                .hover(|s| s.bg(dark_glass.hover))
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    m_like.update(cx, |m, cx| {
                        m.account.update(cx, |acc, cx| acc.toggle_like_track(&tr_like, cx));
                    });
                })
                .child(icon(
                    if liked { ICON_HEART_FILL } else { ICON_HEART },
                    px(15.0),
                    if liked { radix_red(true, 9) } else { dark_glass.text },
                )),
        )
        .child(
            div()
                .id("stage-slot-menu")
                .px(px(10.0))
                .h(px(30.0))
                .rounded(px(999.0))
                .flex()
                .items_center()
                .justify_center()
                .hover(|s| s.bg(dark_glass.hover))
                .cursor_pointer()
                .text_size(px(12.0))
                .text_color(dark_glass.text)
                .on_click(move |ev, _, cx| {
                    m_menu.update(cx, |m, cx| {
                        m.context_menu = Some(ContextMenuState {
                            track: tr_menu.clone(),
                            playlist_id: 0,
                            queue_index: None,
                            position_x: f32::from(ev.position().x),
                            position_y: f32::from(ev.position().y),
                            submenu_add_to_playlist: false,
                            submenu_artists: false,
                        });
                        cx.notify();
                    });
                })
                .child("更多"),
        )
        .into_any_element()
}

/// Opens the borderless Windows main window (`TitlebarOptions { appears_transparent: true }`)
/// and mounts `LiltRootView`.
pub fn open_main_window(
    services: AppServices,
    settings: Settings,
    cx: &mut App,
) -> Task<anyhow::Result<WindowHandle<LiltRootView>>> {
    register_key_bindings(cx);

    let bounds = Bounds::centered(None, size(px(1180.0), px(780.0)), cx);
    let window_bounds = Some(WindowBounds::Windowed(bounds));

    let model = build_app_model(services, settings, cx);

    cx.open_window(
        WindowOptions {
            window_bounds,
            titlebar: Some(TitlebarOptions {
                title: Some("Lilt".into()),
                appears_transparent: true,
                traffic_light_position: None,
            }),
            focus: true,
            ..Default::default()
        },
        |window, cx| {
            let view = cx.new(|cx| LiltRootView::new(model, cx));
            let fh = view.read(cx).focus_handle.clone();
            fh.focus(window, cx);
            view
        },
    )
}
