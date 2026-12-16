//! Cross-entity business actions coordinated through `AppModel`.

use std::sync::Arc;

use gpui::Context;
use lilt_core::Track;

use crate::state::app_model::{Route, SearchTab, spawn_tokio};
use crate::state::AppModel;

impl AppModel {
    pub fn submit_search(&mut self, query: String, cx: &mut Context<Self>) {
        let q = query.trim().to_string();
        if q.is_empty() {
            self.search.update(cx, |s, cx| {
                s.draft_query.clear();
                s.dismiss_suggestions(cx);
            });
            self.switch_root(
                Route::Search {
                    query: String::new(),
                    tab: SearchTab::Overview,
                },
                cx,
            );
            return;
        }
        self.settings.update(cx, |s, _| s.remember_search(&q));
        self.search.update(cx, |s, cx| {
            s.draft_query = q.clone();
            s.dismiss_suggestions(cx);
        });
        self.switch_root(
            Route::Search {
                query: q,
                tab: SearchTab::Overview,
            },
            cx,
        );
    }

    pub fn like_current_track(&mut self, cx: &mut Context<Self>) {
        let cur = self.player.read(cx).snapshot.current.clone();
        if let Some(track) = cur {
            self.account
                .update(cx, |acc, cx| acc.toggle_like_track(&track, cx));
        }
    }

    pub fn play_playlist_by_id(&mut self, id: i64, cx: &mut Context<Self>) {
        self.library
            .update(cx, |lib, cx| lib.load_playlist(id, true, cx));
    }

    pub fn play_tracks(&mut self, tracks: Vec<Track>, start_index: usize, cx: &mut Context<Self>) {
        self.player
            .update(cx, |p, cx| p.play_queue(tracks, start_index, cx));
    }

    pub fn submit_name_dialog(&mut self, cx: &mut Context<Self>) {
        let name = self.name_dialog.draft.trim().to_string();
        if name.is_empty() || self.name_dialog.busy {
            return;
        }

        if let Some(rename_id) = self.name_dialog.rename_playlist_id {
            self.name_dialog.open = false;
            let old_name = self
                .account
                .read(cx)
                .editable_playlist(rename_id)
                .map(|p| p.name.clone());
            let Some(old) = old_name else {
                return;
            };
            if old == name {
                cx.notify();
                return;
            }
            self.set_playlist_name_local(rename_id, name.clone(), cx);

            let api = Arc::clone(&self.services.api);
            let new_name = name.clone();
            let rx = spawn_tokio(async move { api.rename_playlist(rename_id, &new_name).await });
            cx.spawn(async move |this, cx| {
                if let Ok(Err(_)) = rx.recv().await {
                    let _ = this.update(cx, |m, cx| {
                        m.set_playlist_name_local(rename_id, old, cx);
                        m.push_toast("重命名失败，请稍后再试");
                        cx.notify();
                    });
                }
            })
            .detach();
            cx.notify();
            return;
        }

        self.name_dialog.busy = true;
        let add_track = self.name_dialog.add_track.clone();
        let api = Arc::clone(&self.services.api);
        let rx = spawn_tokio(async move { api.create_playlist(&name).await });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.recv().await else {
                return;
            };
            let _ = this.update(cx, |m, cx| {
                m.name_dialog.busy = false;
                match res {
                    Ok(pl) => {
                        m.name_dialog.open = false;
                        let new_id = pl.id;
                        m.account.update(cx, |acc, cx| {
                            let insert_at = if acc.mine.first().is_some_and(|p| p.special_type == 5) {
                                1
                            } else {
                                0
                            };
                            acc.mine.insert(insert_at, pl.clone());
                            cx.notify();
                        });
                        m.library.update(cx, |lib, cx| {
                            lib.playlists.insert(new_id, pl, Some(&new_id));
                            cx.notify();
                        });
                        m.open_route(Route::Playlist { id: new_id, tab: 0 }, cx);
                        if let Some(tr) = add_track {
                            m.library.update(cx, |lib, cx| {
                                lib.add_track_to_playlist(new_id, tr.id, cx);
                            });
                        }
                    }
                    Err(_) => {
                        m.push_toast("创建歌单失败，请稍后再试");
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn set_playlist_name_local(&mut self, id: i64, name: String, cx: &mut Context<Self>) {
        self.account.update(cx, |acc, cx| {
            if let Some(pl) = acc.mine.iter_mut().find(|p| p.id == id) {
                pl.name = name.clone();
            }
            cx.notify();
        });
        self.library.update(cx, |lib, cx| {
            if let Some(mut pl) = lib.playlists.peek(&id).cloned() {
                pl.name = name;
                lib.playlists.insert(id, pl, Some(&id));
                cx.notify();
            }
        });
    }

    pub fn confirm_delete_playlist(&mut self, cx: &mut Context<Self>) {
        let id = self.delete_dialog.playlist_id;
        let saved = self.delete_dialog.is_unfavorite;
        self.delete_dialog.open = false;

        let removed = self.account.update(cx, |acc, cx| {
            let list = if saved { &mut acc.saved } else { &mut acc.mine };
            let pos = list.iter().position(|p| p.id == id)?;
            if !saved && list[pos].special_type == 5 {
                return None;
            }
            let pl = list.remove(pos);
            cx.notify();
            Some((pos, pl))
        });

        let Some((idx, pl)) = removed else {
            cx.notify();
            return;
        };

        let is_target = |r: &Route| matches!(r, Route::Playlist { id: pid, .. } if *pid == id);
        if is_target(self.root_route()) {
            self.switch_root(Route::Home, cx);
        } else {
            self.history.retain(|r| !is_target(r));
            if is_target(&self.route) {
                if !self.go_back(cx) {
                    self.switch_root(Route::Home, cx);
                }
            }
        }

        let api = Arc::clone(&self.services.api);
        let rx = spawn_tokio(async move {
            if saved {
                api.subscribe_playlist(id, false).await
            } else {
                api.delete_playlist(id).await
            }
        });

        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.recv().await else {
                return;
            };
            let _ = this.update(cx, |m, cx| {
                match res {
                    Ok(()) => {
                        m.library
                            .update(cx, |lib, cx| lib.invalidate_playlist(id, cx));
                        m.push_toast(if saved { "已取消收藏" } else { "已删除歌单" });
                    }
                    Err(_) => {
                        m.account.update(cx, |acc, cx| {
                            let list = if saved { &mut acc.saved } else { &mut acc.mine };
                            let pos = idx.min(list.len());
                            list.insert(pos, pl);
                            cx.notify();
                        });
                        m.push_toast(if saved {
                            "取消收藏失败，请稍后再试"
                        } else {
                            "删除失败，请稍后再试"
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
