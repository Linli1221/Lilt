use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::Context;
use lilt_core::cache::{
    MAX_CACHED_ALBUMS, MAX_CACHED_ARTISTS, MAX_CACHED_PLAYLISTS, MAX_CACHED_USERS, PageCacheLru,
};
use lilt_core::{
    AlbumProfile, ArtistProfile, MusicApi, Playlist, Track, User,
};

use crate::state::app_model::{ArtistTab, PurchasedTab, spawn_tokio};

const PURCHASED_LIMIT: usize = 30;

#[derive(Debug, Clone, Default)]
pub struct PagedState {
    pub loaded: bool,
    pub loading: bool,
    pub more: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ArtistData {
    pub profile: Option<ArtistProfile>,
    pub loading: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct AlbumData {
    pub album: Option<AlbumProfile>,
    pub loading: bool,
    pub error: Option<String>,
    pub liked: bool,
}

#[derive(Debug, Clone, Default)]
pub struct UserData {
    pub user: Option<User>,
    pub playlists: Vec<Playlist>,
    pub loading: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct PurchasedData {
    pub songs: Vec<Track>,
    pub albums: Vec<AlbumProfile>,
    pub next_offset: usize,
    pub page: PagedState,
    seen_ids: HashSet<i64>,
}

pub struct LibraryEntity {
    api: Arc<dyn MusicApi>,
    pub playlists: PageCacheLru<i64, Playlist>,
    pub loading_playlists: HashSet<i64>,
    pub playlist_errors: HashMap<i64, String>,
    pub artists: PageCacheLru<i64, ArtistData>,
    pub albums: PageCacheLru<i64, AlbumData>,
    pub users: PageCacheLru<i64, UserData>,
    pub purchased_albums: PurchasedData,
    pub purchased_songs: PurchasedData,
    pub epoch: u64,
    on_toast: Option<Arc<dyn Fn(&mut gpui::App, String) + Send + Sync>>,
    on_play_tracks: Option<Arc<dyn Fn(&mut gpui::App, Vec<Track>, usize) + Send + Sync>>,
}

impl LibraryEntity {
    pub fn new(api: Arc<dyn MusicApi>) -> Self {
        Self {
            api,
            playlists: PageCacheLru::new(MAX_CACHED_PLAYLISTS),
            loading_playlists: HashSet::new(),
            playlist_errors: HashMap::new(),
            artists: PageCacheLru::new(MAX_CACHED_ARTISTS),
            albums: PageCacheLru::new(MAX_CACHED_ALBUMS),
            users: PageCacheLru::new(MAX_CACHED_USERS),
            purchased_albums: PurchasedData::default(),
            purchased_songs: PurchasedData::default(),
            epoch: 0,
            on_toast: None,
            on_play_tracks: None,
        }
    }

    pub fn set_callbacks(
        &mut self,
        on_toast: Arc<dyn Fn(&mut gpui::App, String) + Send + Sync>,
        on_play_tracks: Arc<dyn Fn(&mut gpui::App, Vec<Track>, usize) + Send + Sync>,
    ) {
        self.on_toast = Some(on_toast);
        self.on_play_tracks = Some(on_play_tracks);
    }

    pub fn reset_for_account(&mut self, cx: &mut Context<Self>) {
        self.epoch += 1;
        self.playlists.clear();
        self.loading_playlists.clear();
        self.playlist_errors.clear();
        self.artists.clear();
        self.albums.clear();
        self.users.clear();
        self.purchased_albums = PurchasedData::default();
        self.purchased_songs = PurchasedData::default();
        cx.notify();
    }

    pub fn load_playlist(&mut self, id: i64, then_play: bool, cx: &mut Context<Self>) {
        if let Some(pl) = self.playlists.get(&id).cloned() {
            if then_play {
                if let Some(cb) = self.on_play_tracks.clone() {
                    let tracks = pl.tracks;
                    let idx = first_playable(&tracks);
                    cx.defer(move |cx| cb(cx, tracks, idx));
                }
            }
            return;
        }
        if self.loading_playlists.contains(&id) {
            return;
        }
        self.loading_playlists.insert(id);
        self.playlist_errors.remove(&id);
        let epoch = self.epoch;
        cx.notify();

        let api = Arc::clone(&self.api);
        let rx = spawn_tokio(async move { api.playlist_detail(id).await });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.recv().await else {
                return;
            };
            let _ = this.update(cx, |lib, cx| {
                if lib.epoch != epoch {
                    return;
                }
                lib.loading_playlists.remove(&id);
                match res {
                    Ok(pl) => {
                        if then_play {
                            if let Some(cb) = lib.on_play_tracks.clone() {
                                let tracks = pl.tracks.clone();
                                let idx = first_playable(&tracks);
                                cx.defer(move |cx| cb(cx, tracks, idx));
                            }
                        }
                        lib.playlists.insert(id, pl, Some(&id));
                    }
                    Err(_) => {
                        lib.playlist_errors.insert(id, "歌单加载失败".into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn invalidate_playlist(&mut self, id: i64, cx: &mut Context<Self>) {
        self.playlists.remove(&id);
        self.playlist_errors.remove(&id);
        cx.notify();
    }

    pub fn load_artist(&mut self, id: i64, _tab: ArtistTab, cx: &mut Context<Self>) {
        if let Some(d) = self.artists.get(&id) {
            if d.profile.is_some() || d.loading {
                return;
            }
        }
        self.artists.insert(
            id,
            ArtistData {
                profile: None,
                loading: true,
                error: None,
            },
            Some(&id),
        );
        let epoch = self.epoch;
        cx.notify();

        let api = Arc::clone(&self.api);
        let rx = spawn_tokio(async move { api.artist_detail(id).await });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.recv().await else {
                return;
            };
            let _ = this.update(cx, |lib, cx| {
                if lib.epoch != epoch {
                    return;
                }
                let data = match res {
                    Ok(ap) => ArtistData {
                        profile: Some(ap),
                        loading: false,
                        error: None,
                    },
                    Err(_) => ArtistData {
                        profile: None,
                        loading: false,
                        error: Some("歌手加载失败".into()),
                    },
                };
                lib.artists.insert(id, data, Some(&id));
                cx.notify();
            });
        })
        .detach();
    }

    pub fn load_album(&mut self, id: i64, cx: &mut Context<Self>) {
        if let Some(d) = self.albums.get(&id) {
            if d.album.is_some() || d.loading {
                return;
            }
        }
        self.albums.insert(
            id,
            AlbumData {
                album: None,
                loading: true,
                error: None,
                liked: false,
            },
            Some(&id),
        );
        let epoch = self.epoch;
        cx.notify();

        let api = Arc::clone(&self.api);
        let rx = spawn_tokio(async move { api.album_detail(id).await });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.recv().await else {
                return;
            };
            let _ = this.update(cx, |lib, cx| {
                if lib.epoch != epoch {
                    return;
                }
                let data = match res {
                    Ok(al) => AlbumData {
                        album: Some(al),
                        loading: false,
                        error: None,
                        liked: false,
                    },
                    Err(_) => AlbumData {
                        album: None,
                        loading: false,
                        error: Some("专辑加载失败".into()),
                        liked: false,
                    },
                };
                lib.albums.insert(id, data, Some(&id));
                cx.notify();
            });
        })
        .detach();
    }

    pub fn toggle_album_like(&mut self, album_id: i64, cx: &mut Context<Self>) {
        let Some(mut data) = self.albums.peek(&album_id).cloned() else {
            return;
        };
        let next_like = !data.liked;
        data.liked = next_like;
        self.albums.insert(album_id, data, Some(&album_id));
        cx.notify();

        let api = Arc::clone(&self.api);
        let rx = spawn_tokio(async move { api.like_album(album_id, next_like).await });
        cx.spawn(async move |this, cx| {
            if let Ok(Err(_)) = rx.recv().await {
                let _ = this.update(cx, |lib, cx| {
                    if let Some(mut d) = lib.albums.peek(&album_id).cloned() {
                        d.liked = !next_like;
                        lib.albums.insert(album_id, d, Some(&album_id));
                    }
                    if let Some(cb) = lib.on_toast.clone() {
                        cx.defer(move |cx| cb(cx, "专辑收藏操作失败，请稍后再试".into()));
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn load_user(&mut self, id: i64, _own: bool, cx: &mut Context<Self>) {
        if let Some(d) = self.users.get(&id) {
            if d.user.is_some() || d.loading {
                return;
            }
        }
        self.users.insert(
            id,
            UserData {
                user: None,
                playlists: Vec::new(),
                loading: true,
                error: None,
            },
            Some(&id),
        );
        let epoch = self.epoch;
        cx.notify();

        let api = Arc::clone(&self.api);
        let rx = spawn_tokio(async move {
            let (u_res, p_res) = tokio::join!(api.user_detail(id), api.user_playlists(id));
            (u_res, p_res)
        });

        cx.spawn(async move |this, cx| {
            let Ok((u_res, p_res)) = rx.recv().await else {
                return;
            };
            let _ = this.update(cx, |lib, cx| {
                if lib.epoch != epoch {
                    return;
                }
                let playlists = match p_res {
                    Ok((made, _)) => made
                        .into_iter()
                        .filter(|pl| pl.creator.user_id == id && pl.privacy != 10)
                        .collect(),
                    Err(_) => Vec::new(),
                };
                let data = match u_res {
                    Ok(u) => UserData {
                        user: Some(u),
                        playlists,
                        loading: false,
                        error: None,
                    },
                    Err(_) => UserData {
                        user: None,
                        playlists,
                        loading: false,
                        error: Some("用户加载失败".into()),
                    },
                };
                lib.users.insert(id, data, Some(&id));
                cx.notify();
            });
        })
        .detach();
    }

    pub fn load_purchased(&mut self, tab: PurchasedTab, force: bool, cx: &mut Context<Self>) {
        let data = match tab {
            PurchasedTab::Albums => &mut self.purchased_albums,
            PurchasedTab::Songs => &mut self.purchased_songs,
        };
        if data.page.loading {
            return;
        }
        if force {
            *data = PurchasedData::default();
        } else if data.page.loaded && !data.page.more {
            return;
        }
        data.page.loading = true;
        data.page.error = None;
        let offset = data.next_offset;
        let epoch = self.epoch;
        cx.notify();

        let api = Arc::clone(&self.api);
        let rx = spawn_tokio(async move {
            match tab {
                PurchasedTab::Songs => api
                    .purchased_songs(PURCHASED_LIMIT, offset)
                    .await
                    .map(|(s, m)| (s, Vec::new(), m)),
                PurchasedTab::Albums => api
                    .purchased_albums(PURCHASED_LIMIT, offset)
                    .await
                    .map(|(a, m)| (Vec::new(), a, m)),
            }
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.recv().await else {
                return;
            };
            let _ = this.update(cx, |lib, cx| {
                if lib.epoch != epoch {
                    return;
                }
                let target = match tab {
                    PurchasedTab::Albums => &mut lib.purchased_albums,
                    PurchasedTab::Songs => &mut lib.purchased_songs,
                };
                target.page.loading = false;
                match res {
                    Ok((songs, albums, more)) => {
                        let raw_count = songs.len() + albums.len();
                        for t in songs {
                            if t.id == 0 || target.seen_ids.insert(t.id) {
                                target.songs.push(t);
                            }
                        }
                        for al in albums {
                            if al.album.id == 0 || target.seen_ids.insert(al.album.id) {
                                target.albums.push(al);
                            }
                        }
                        target.next_offset = offset + raw_count;
                        target.page.loaded = true;
                        target.page.more = more && raw_count > 0;
                    }
                    Err(_) => {
                        target.page.error = Some("已购音乐加载失败".into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn add_track_to_playlist(
        &mut self,
        playlist_id: i64,
        track_id: i64,
        cx: &mut Context<Self>,
    ) {
        let api = Arc::clone(&self.api);
        let rx = spawn_tokio(async move { api.add_to_playlist(playlist_id, &[track_id]).await });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.recv().await else {
                return;
            };
            let _ = this.update(cx, |lib, cx| {
                let msg = match res {
                    Ok(()) => {
                        lib.invalidate_playlist(playlist_id, cx);
                        "已添加到歌单"
                    }
                    Err(_) => "添加失败，请稍后再试",
                };
                if let Some(cb) = lib.on_toast.clone() {
                    let m = msg.to_string();
                    cx.defer(move |cx| cb(cx, m));
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn remove_track_from_playlist(
        &mut self,
        playlist_id: i64,
        track_id: i64,
        cx: &mut Context<Self>,
    ) {
        let mut prev_tracks = None;
        if let Some(mut pl) = self.playlists.peek(&playlist_id).cloned() {
            prev_tracks = Some(pl.tracks.clone());
            pl.tracks.retain(|t| t.id != track_id);
            self.playlists.insert(playlist_id, pl, Some(&playlist_id));
            cx.notify();
        }

        let api = Arc::clone(&self.api);
        let rx =
            spawn_tokio(async move { api.remove_from_playlist(playlist_id, &[track_id]).await });
        cx.spawn(async move |this, cx| {
            if let Ok(Err(_)) = rx.recv().await {
                let _ = this.update(cx, |lib, cx| {
                    if let Some(old) = prev_tracks {
                        if let Some(mut pl) = lib.playlists.peek(&playlist_id).cloned() {
                            pl.tracks = old;
                            lib.playlists.insert(playlist_id, pl, Some(&playlist_id));
                        }
                    }
                    if let Some(cb) = lib.on_toast.clone() {
                        cx.defer(move |cx| cb(cx, "移除失败，请稍后再试".into()));
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

pub fn first_playable(tracks: &[Track]) -> usize {
    tracks.iter().position(|t| t.playable()).unwrap_or(0)
}
