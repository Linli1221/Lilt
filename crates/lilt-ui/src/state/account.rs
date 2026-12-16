use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use gpui::{Context, RenderImage};
use lilt_core::{
    AlbumProfile, Membership, MusicApi, Playlist, Profile, QrLoginKind, QrLoginState, Track,
};

use crate::artwork::decode_bytes_to_render_image;
use crate::state::app_model::spawn_tokio;
use crate::state::library::PagedState;

const LIKED_ALBUMS_LIMIT: usize = 30;

#[derive(Debug, Clone, Default)]
pub struct AccountRestoreState {
    pub gen: u64,
    pub loading: bool,
    pub failed: bool,
    pub error: Option<String>,
}

#[derive(Clone, Default)]
pub struct QrLoginStateModel {
    pub open: bool,
    pub gen: u64,
    pub kind: Option<QrLoginKind>,
    pub token: String,
    pub code_image: Option<Arc<RenderImage>>,
    pub status: Option<QrLoginState>,
    pub scanner_name: String,
    pub scanner_avatar: String,
    pub error: Option<String>,
    pub finished: bool,
}

impl QrLoginStateModel {
    pub fn is_wechat(&self) -> bool {
        self.kind == Some(QrLoginKind::Wechat)
    }
}

#[derive(Debug, Clone, Default)]
pub struct LikedAlbumsState {
    pub albums: Vec<AlbumProfile>,
    pub page: PagedState,
}

pub struct AccountEntity {
    api: Arc<dyn MusicApi>,
    pub profile: Option<Profile>,
    pub membership: Membership,
    pub restore: AccountRestoreState,
    pub qr: QrLoginStateModel,
    pub mine: Vec<Playlist>,
    pub saved: Vec<Playlist>,
    pub liked_ids: HashSet<i64>,
    pub liked_albums: LikedAlbumsState,
    on_signed_in: Option<Arc<dyn Fn(&mut gpui::App, Option<Profile>) + Send + Sync>>,
    on_toast: Option<Arc<dyn Fn(&mut gpui::App, String) + Send + Sync>>,
}

impl AccountEntity {
    pub fn new(api: Arc<dyn MusicApi>) -> Self {
        Self {
            api,
            profile: None,
            membership: Membership::Unknown,
            restore: AccountRestoreState::default(),
            qr: QrLoginStateModel::default(),
            mine: Vec::new(),
            saved: Vec::new(),
            liked_ids: HashSet::new(),
            liked_albums: LikedAlbumsState::default(),
            on_signed_in: None,
            on_toast: None,
        }
    }

    pub fn set_callbacks(
        &mut self,
        on_signed_in: Arc<dyn Fn(&mut gpui::App, Option<Profile>) + Send + Sync>,
        on_toast: Arc<dyn Fn(&mut gpui::App, String) + Send + Sync>,
    ) {
        self.on_signed_in = Some(on_signed_in);
        self.on_toast = Some(on_toast);
    }

    pub fn is_liked(&self, track_id: i64) -> bool {
        self.liked_ids.contains(&track_id)
    }

    pub fn liked_playlist_id(&self) -> Option<i64> {
        self.mine
            .iter()
            .find(|p| p.special_type == 5)
            .map(|p| p.id)
    }

    pub fn is_liked_playlist(&self, id: i64) -> bool {
        id > 0 && self.liked_playlist_id() == Some(id)
    }

    pub fn editable_playlist(&self, id: i64) -> Option<&Playlist> {
        self.mine
            .iter()
            .find(|p| p.id == id && p.special_type != 5)
    }

    pub fn saved_playlist(&self, id: i64) -> Option<&Playlist> {
        self.saved.iter().find(|p| p.id == id)
    }

    pub fn start_restore_session(&mut self, cx: &mut Context<Self>) {
        if self.restore.loading {
            return;
        }
        self.restore.gen += 1;
        let gen = self.restore.gen;
        self.restore.loading = true;
        self.restore.failed = false;
        self.restore.error = None;
        cx.notify();

        let api = Arc::clone(&self.api);
        let rx = spawn_tokio(async move { api.restore_session().await });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.recv().await else {
                return;
            };
            let _ = this.update(cx, |acc, cx| {
                if acc.restore.gen != gen {
                    return;
                }
                acc.restore.loading = false;
                match result {
                    Ok(prof) => {
                        acc.apply_signed_in(prof, cx);
                    }
                    Err(e) => {
                        acc.restore.failed = true;
                        acc.restore.error = Some(e.to_string());
                        acc.apply_signed_in(None, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn apply_signed_in(&mut self, profile: Option<Profile>, cx: &mut Context<Self>) {
        self.profile = profile.clone();
        self.mine.clear();
        self.saved.clear();
        self.liked_ids.clear();
        self.liked_albums = LikedAlbumsState::default();
        self.membership = Membership::Unknown;

        if let Some(ref prof) = profile {
            self.load_user_library(prof.user_id, cx);
            self.load_membership(cx);
        }
        if let Some(cb) = self.on_signed_in.clone() {
            cx.defer(move |cx| cb(cx, profile));
        }
        cx.notify();
    }

    pub fn load_membership(&mut self, cx: &mut Context<Self>) {
        let api = Arc::clone(&self.api);
        let rx = spawn_tokio(async move { api.user_membership().await });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(level)) = rx.recv().await {
                let _ = this.update(cx, |acc, cx| {
                    acc.membership = level;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn load_user_library(&mut self, uid: i64, cx: &mut Context<Self>) {
        let api = Arc::clone(&self.api);
        let rx_pl = spawn_tokio(async move { api.user_playlists(uid).await });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok((mine, saved))) = rx_pl.recv().await {
                let _ = this.update(cx, |acc, cx| {
                    if acc.profile.as_ref().is_some_and(|p| p.user_id == uid) {
                        acc.mine = mine;
                        acc.saved = saved;
                        cx.notify();
                    }
                });
            }
        })
        .detach();

        let api2 = Arc::clone(&self.api);
        let rx_liked = spawn_tokio(async move { api2.liked_song_ids(uid).await });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(ids)) = rx_liked.recv().await {
                let _ = this.update(cx, |acc, cx| {
                    if acc.profile.as_ref().is_some_and(|p| p.user_id == uid) {
                        acc.liked_ids = ids.into_iter().collect();
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub fn open_login(&mut self, wechat: bool, cx: &mut Context<Self>) {
        let kind = if wechat {
            QrLoginKind::Wechat
        } else {
            QrLoginKind::Qq
        };
        self.qr.gen += 1;
        let gen = self.qr.gen;
        self.qr = QrLoginStateModel {
            open: true,
            gen,
            kind: Some(kind),
            token: String::new(),
            code_image: None,
            status: Some(QrLoginState::Pending),
            scanner_name: String::new(),
            scanner_avatar: String::new(),
            error: None,
            finished: false,
        };
        cx.notify();

        let api = Arc::clone(&self.api);
        let rx = spawn_tokio(async move { api.start_qr_login(kind).await });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.recv().await else {
                return;
            };
            let _ = this.update(cx, |acc, cx| {
                if acc.qr.gen != gen || !acc.qr.open {
                    return;
                }
                match res {
                    Ok(challenge) => {
                        acc.qr.token = challenge.token.clone();
                        if !challenge.png_bytes.is_empty() {
                            match decode_bytes_to_render_image(&challenge.png_bytes) {
                                Ok(img) => acc.qr.code_image = Some(img),
                                Err(e) => {
                                    acc.qr.error = Some(format!("二维码解码失败: {e}"));
                                    cx.notify();
                                    return;
                                }
                            }
                        }
                        acc.qr.status = Some(QrLoginState::Pending);
                        acc.start_poll_qr(gen, challenge.token, cx);
                    }
                    Err(e) => {
                        acc.qr.error = Some(e.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start_poll_qr(&mut self, gen: u64, token: String, cx: &mut Context<Self>) {
        let api = Arc::clone(&self.api);
        let rx = spawn_tokio(async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            api.poll_qr_login(&token).await
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.recv().await else {
                return;
            };
            let _ = this.update(cx, |acc, cx| {
                if acc.qr.gen != gen || !acc.qr.open {
                    return;
                }
                match res {
                    Ok(poll) => {
                        if !poll.nickname.is_empty() {
                            acc.qr.scanner_name = poll.nickname;
                        }
                        if !poll.avatar_url.is_empty() {
                            acc.qr.scanner_avatar = poll.avatar_url;
                        }
                        acc.qr.status = poll.state;
                        match poll.state {
                            Some(QrLoginState::Confirmed) => {
                                if let Some(prof) = poll.profile {
                                    acc.qr.finished = true;
                                    acc.apply_signed_in(Some(prof), cx);
                                    let close_gen = gen;
                                    let rx_close = spawn_tokio(async move {
                                        tokio::time::sleep(Duration::from_millis(1200)).await;
                                    });
                                    cx.spawn(async move |this, cx| {
                                        let _ = rx_close.recv().await;
                                        let _ = this.update(cx, |acc, cx| {
                                            if acc.qr.gen == close_gen {
                                                acc.qr.open = false;
                                                cx.notify();
                                            }
                                        });
                                    })
                                    .detach();
                                } else {
                                    acc.qr.error = Some("未能获取 QQ 音乐账号，请刷新二维码".into());
                                }
                            }
                            Some(QrLoginState::Expired) => {}
                            Some(QrLoginState::Refused) => {
                                acc.qr.error = Some(if poll.message.is_empty() {
                                    "登录已拒绝".into()
                                } else {
                                    poll.message
                                });
                            }
                            _ => {
                                let tok = acc.qr.token.clone();
                                acc.start_poll_qr(gen, tok, cx);
                            }
                        }
                    }
                    Err(e) => {
                        acc.qr.error = Some(e.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn close_login(&mut self, cx: &mut Context<Self>) {
        self.qr.open = false;
        self.qr.gen += 1;
        cx.notify();
    }

    pub fn sign_out(&mut self, cx: &mut Context<Self>) {
        self.qr.gen += 1;
        self.qr.open = false;
        let api = Arc::clone(&self.api);
        let _ = spawn_tokio(async move {
            let _ = api.logout().await;
        });
        self.apply_signed_in(None, cx);
    }

    pub fn toggle_like_track(&mut self, track: &Track, cx: &mut Context<Self>) {
        if self.profile.is_none() {
            self.open_login(false, cx);
            return;
        }
        let track_id = track.id;
        let like = !self.liked_ids.contains(&track_id);
        if like {
            self.liked_ids.insert(track_id);
        } else {
            self.liked_ids.remove(&track_id);
        }
        cx.notify();

        let api = Arc::clone(&self.api);
        let rx = spawn_tokio(async move { api.like_song(track_id, like).await });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.recv().await else {
                return;
            };
            let _ = this.update(cx, |acc, cx| {
                if res.is_err() {
                    if like {
                        acc.liked_ids.remove(&track_id);
                    } else {
                        acc.liked_ids.insert(track_id);
                    }
                    if let Some(cb) = acc.on_toast.clone() {
                        cx.defer(move |cx| cb(cx, "操作失败，请稍后再试".into()));
                    }
                } else {
                    let msg = if like {
                        "已添加到我喜欢的音乐"
                    } else {
                        "已取消喜欢"
                    };
                    if let Some(cb) = acc.on_toast.clone() {
                        let m = msg.to_string();
                        cx.defer(move |cx| cb(cx, m));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn load_liked_albums(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.profile.is_none() || self.liked_albums.page.loading {
            return;
        }
        if force {
            self.liked_albums = LikedAlbumsState::default();
        } else if self.liked_albums.page.loaded && !self.liked_albums.page.more {
            return;
        }
        self.liked_albums.page.loading = true;
        self.liked_albums.page.error = None;
        let offset = self.liked_albums.albums.len();
        cx.notify();

        let api = Arc::clone(&self.api);
        let rx = spawn_tokio(async move { api.liked_albums(LIKED_ALBUMS_LIMIT, offset).await });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.recv().await else {
                return;
            };
            let _ = this.update(cx, |acc, cx| {
                acc.liked_albums.page.loading = false;
                match res {
                    Ok((items, more)) => {
                        let got = !items.is_empty();
                        acc.liked_albums.albums.extend(items);
                        acc.liked_albums.page.loaded = true;
                        acc.liked_albums.page.more = more && got;
                    }
                    Err(_) => {
                        acc.liked_albums.page.error = Some("收藏专辑加载失败".into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
