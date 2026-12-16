use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::Context;
use lilt_core::cache::{MAX_CACHED_SEARCHES, PageCacheLru};
use lilt_core::{
    HotSearchItem, MusicApi, Playlist, SearchResult, SearchSource, Suggestions, Track,
};

use crate::state::app_model::{Route, SearchTab, spawn_tokio};
use crate::state::library::PagedState;

const SEARCH_LIMIT: usize = 20;
const SUGGEST_DEBOUNCE: Duration = Duration::from_millis(220);
const HOT_SEARCH_TTL: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SearchKey {
    pub query: String,
    pub tab: SearchTab,
}

#[derive(Debug, Clone)]
pub struct SuggestItem {
    pub key: String,
    pub name: String,
    pub detail: String,
    pub kind_label: &'static str,
    pub target: Route,
    pub track: Option<Track>,
}

#[derive(Debug, Clone, Default)]
pub struct SuggestState {
    pub query: String,
    pub items: Vec<SuggestItem>,
    pub loading: bool,
    pub failed: bool,
    pub gen: u64,
    pub popup_open: bool,
}

#[derive(Debug, Clone, Default)]
pub struct HotSearchState {
    pub items: Vec<HotSearchItem>,
    pub loading: bool,
    pub loaded: bool,
    pub fetched_at: Option<Instant>,
    pub narrow_hot_selected: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SearchData {
    pub res: SearchResult,
    pub page: PagedState,
    pub smart: Option<Suggestions>,
    pub sources: HashMap<i64, Vec<(i64, String)>>,
    pub pinned: Option<Track>,
    pub gen: u64,
}

impl SearchData {
    pub fn display_songs(&self) -> Vec<Track> {
        let Some(ref t) = self.pinned else {
            return self.res.songs.clone();
        };
        if let Some(pos) = self.res.songs.iter().position(|s| {
            (t.id > 0 && s.id == t.id) || (!t.mid.is_empty() && s.mid == t.mid)
        }) {
            let mut out = self.res.songs.clone();
            let item = out.remove(pos);
            out.insert(0, item);
            return out;
        }
        if t.id <= 0 {
            return self.res.songs.clone();
        }
        let mut out = Vec::with_capacity(1 + self.res.songs.len());
        out.push(t.clone());
        out.extend(self.res.songs.iter().cloned());
        out
    }
}

pub struct SearchEntity {
    api: Arc<dyn MusicApi>,
    pub draft_query: String,
    pub submitted_query: String,
    pub active_tab: SearchTab,
    pub searches: PageCacheLru<SearchKey, SearchData>,
    pub suggestions: SuggestState,
    pub hot: HotSearchState,
    request_gen: u64,
}

impl SearchEntity {
    pub fn new(api: Arc<dyn MusicApi>) -> Self {
        Self {
            api,
            draft_query: String::new(),
            submitted_query: String::new(),
            active_tab: SearchTab::Overview,
            searches: PageCacheLru::new(MAX_CACHED_SEARCHES),
            suggestions: SuggestState::default(),
            hot: HotSearchState::default(),
            request_gen: 0,
        }
    }

    pub fn set_draft(&mut self, draft: String, cx: &mut Context<Self>) {
        self.draft_query = draft.clone();
        let trimmed = draft.trim().to_string();
        if trimmed.is_empty() {
            self.dismiss_suggestions(cx);
            return;
        }
        self.suggestions.popup_open = true;
        self.request_suggestions(trimmed, cx);
        cx.notify();
    }

    pub fn dismiss_suggestions(&mut self, cx: &mut Context<Self>) {
        self.suggestions.gen += 1;
        self.suggestions.query.clear();
        self.suggestions.items.clear();
        self.suggestions.loading = false;
        self.suggestions.popup_open = false;
        cx.notify();
    }

    fn request_suggestions(&mut self, query: String, cx: &mut Context<Self>) {
        if self.suggestions.query == query && (self.suggestions.loading || !self.suggestions.items.is_empty()) {
            return;
        }
        self.suggestions.gen += 1;
        let gen = self.suggestions.gen;
        self.suggestions.query = query.clone();
        self.suggestions.loading = true;
        self.suggestions.failed = false;

        let api = Arc::clone(&self.api);
        let q_clone = query.clone();
        let rx = spawn_tokio(async move {
            tokio::time::sleep(SUGGEST_DEBOUNCE).await;
            api.search_suggest(&q_clone).await
        });

        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.recv().await else {
                return;
            };
            let _ = this.update(cx, |s, cx| {
                if s.suggestions.gen != gen || s.suggestions.query != query {
                    return;
                }
                s.suggestions.loading = false;
                match res {
                    Ok(sug) => {
                        s.suggestions.failed = false;
                        s.suggestions.items = build_suggestion_list(&sug);
                    }
                    Err(_) => {
                        s.suggestions.failed = true;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn load_hot_searches(&mut self, cx: &mut Context<Self>) {
        if self.hot.loading {
            return;
        }
        if self.hot.loaded
            && !self.hot.items.is_empty()
            && self
                .hot
                .fetched_at
                .is_some_and(|t| t.elapsed() < HOT_SEARCH_TTL)
        {
            return;
        }
        self.hot.loading = true;
        cx.notify();

        let api = Arc::clone(&self.api);
        let rx = spawn_tokio(async move { api.hot_search().await });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.recv().await else {
                return;
            };
            let _ = this.update(cx, |s, cx| {
                s.hot.loading = false;
                if let Ok(items) = res {
                    if !items.is_empty() {
                        s.hot.items = items;
                        s.hot.loaded = true;
                        s.hot.fetched_at = Some(Instant::now());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn load_search(
        &mut self,
        query: &str,
        tab: SearchTab,
        again: bool,
        signed_in: bool,
        mine_playlists: &[Playlist],
        cx: &mut Context<Self>,
    ) {
        let q = query.trim().to_string();
        if q.is_empty() {
            self.load_hot_searches(cx);
            return;
        }

        if tab == SearchTab::Overview {
            self.load_search(&q, SearchTab::Songs, again, signed_in, mine_playlists, cx);
            let songs_key = SearchKey {
                query: q.clone(),
                tab: SearchTab::Songs,
            };
            let need_smart = self
                .searches
                .peek(&songs_key)
                .is_some_and(|d| d.smart.is_none());
            if need_smart {
                let api = Arc::clone(&self.api);
                let q_clone = q.clone();
                let rx = spawn_tokio(async move { api.search_suggest(&q_clone).await });
                cx.spawn(async move |this, cx| {
                    if let Ok(Ok(sug)) = rx.recv().await {
                        let _ = this.update(cx, |s, cx| {
                            if let Some(mut d) = s.searches.peek(&songs_key).cloned() {
                                d.smart = Some(sug);
                                s.searches.insert(songs_key.clone(), d, Some(&songs_key));
                                cx.notify();
                            }
                        });
                    }
                })
                .detach();
            }
            if signed_in {
                self.load_search(&q, SearchTab::Mine, again, signed_in, mine_playlists, cx);
            }
            return;
        }

        let key = SearchKey {
            query: q.clone(),
            tab,
        };

        if tab == SearchTab::Mine {
            let (songs, sources) = match_mine_playlists(mine_playlists, &q);
            let mut data = SearchData::default();
            data.res = SearchResult {
                songs,
                total: 0,
                ..SearchResult::default()
            };
            data.res.total = data.res.songs.len();
            data.sources = sources;
            data.page.loaded = true;
            self.searches.insert(key.clone(), data, Some(&key));
            cx.notify();
            return;
        }

        if !again {
            if let Some(existing) = self.searches.get(&key) {
                if existing.page.loading || existing.page.loaded {
                    return;
                }
            }
        }

        self.request_gen += 1;
        let gen = self.request_gen;
        let mut data = SearchData::default();
        data.gen = gen;
        data.page.loading = true;
        self.searches.insert(key.clone(), data, Some(&key));
        self.fetch_more_page(key, gen, 0, SearchSource::Auto, cx);
    }

    pub fn load_more_results(&mut self, query: &str, tab: SearchTab, cx: &mut Context<Self>) {
        let key = SearchKey {
            query: query.to_string(),
            tab,
        };
        let Some(mut d) = self.searches.peek(&key).cloned() else {
            return;
        };
        if d.page.loading || tab == SearchTab::Mine || tab == SearchTab::Overview {
            return;
        }
        let offset = if d.res.next_offset > 0 {
            d.res.next_offset
        } else {
            d.res.len()
        };
        let source = d.res.source;
        d.page.loading = true;
        d.page.error = None;
        let gen = d.gen;
        self.searches.insert(key.clone(), d, Some(&key));
        self.fetch_more_page(key, gen, offset, source, cx);
    }

    fn fetch_more_page(
        &mut self,
        key: SearchKey,
        gen: u64,
        offset: usize,
        source: SearchSource,
        cx: &mut Context<Self>,
    ) {
        let Some(kind) = key.tab.to_search_type() else {
            return;
        };
        let query = key.query.clone();
        let api = Arc::clone(&self.api);
        let rx = spawn_tokio(async move {
            api.search_page(&query, kind, SEARCH_LIMIT, offset, source)
                .await
        });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.recv().await else {
                return;
            };
            let _ = this.update(cx, |s, cx| {
                let Some(mut d) = s.searches.peek(&key).cloned() else {
                    return;
                };
                if d.gen != gen {
                    return;
                }
                d.page.loading = false;
                match res {
                    Ok(page) => {
                        let before = d.res.len();
                        let page_len = page.len();
                        d.res.songs.extend(page.songs);
                        d.res.albums.extend(page.albums);
                        d.res.artists.extend(page.artists);
                        d.res.playlists.extend(page.playlists);
                        d.res.users.extend(page.users);
                        d.res.source = page.source;
                        d.res.next_offset = page.next_offset;
                        d.res.next_page = page.next_page;
                        if page.total > 0 {
                            d.res.total = page.total;
                        }
                        d.page.loaded = true;
                        let next_off = if d.res.next_offset > 0 {
                            d.res.next_offset
                        } else {
                            d.res.len()
                        };
                        if page.next_page != 0 {
                            d.page.more = page.next_page > 0 && page_len > 0 && d.res.len() > before;
                        } else {
                            d.page.more = page_len > 0 && next_off < d.res.total;
                        }
                    }
                    Err(e) => {
                        d.page.error = Some(format!("搜索失败: {e}"));
                    }
                }
                s.searches.insert(key.clone(), d, Some(&key));
                cx.notify();
            });
        })
        .detach();
    }

    pub fn pin_suggested_track(&mut self, query: &str, track: Track, cx: &mut Context<Self>) {
        let key = SearchKey {
            query: query.to_string(),
            tab: SearchTab::Songs,
        };
        if let Some(mut d) = self.searches.peek(&key).cloned() {
            d.pinned = Some(track);
            self.searches.insert(key.clone(), d, Some(&key));
            cx.notify();
        }
    }
}

pub fn build_suggestion_list(res: &Suggestions) -> Vec<SuggestItem> {
    let mut by_kind: HashMap<&str, Vec<SuggestItem>> = HashMap::new();
    for t in &res.songs {
        if t.id <= 0 && t.mid.is_empty() {
            continue;
        }
        by_kind.entry("songs").or_default().push(SuggestItem {
            key: format!("song:{}:{}", t.id, t.mid),
            name: t.name.clone(),
            detail: t.artist_names(),
            kind_label: "单曲",
            target: Route::Search {
                query: t.name.clone(),
                tab: SearchTab::Songs,
            },
            track: Some(t.clone()),
        });
    }
    for ar in &res.artists {
        if ar.id <= 0 {
            continue;
        }
        by_kind.entry("artists").or_default().push(SuggestItem {
            key: format!("artist:{}", ar.id),
            name: ar.name.clone(),
            detail: String::new(),
            kind_label: "歌手",
            target: Route::Artist {
                id: ar.id,
                tab: Default::default(),
            },
            track: None,
        });
    }
    for al in &res.albums {
        if al.album.id <= 0 {
            continue;
        }
        by_kind.entry("albums").or_default().push(SuggestItem {
            key: format!("album:{}", al.album.id),
            name: al.album.name.clone(),
            detail: al.artist_names(),
            kind_label: "专辑",
            target: Route::Album { id: al.album.id },
            track: None,
        });
    }
    for pl in &res.playlists {
        by_kind.entry("playlists").or_default().push(SuggestItem {
            key: format!("playlist:{}", pl.id),
            name: pl.name.clone(),
            detail: pl.creator.nickname.clone(),
            kind_label: "歌单",
            target: Route::Playlist { id: pl.id, tab: 0 },
            track: None,
        });
    }

    let mut out = Vec::new();
    for kind in res
        .order
        .iter()
        .map(|s| s.as_str())
        .chain(["songs", "artists", "albums", "playlists"])
    {
        if let Some(items) = by_kind.remove(kind) {
            out.extend(items);
        }
    }
    out.truncate(10);
    out
}

pub fn match_mine_playlists(
    lists: &[Playlist],
    query: &str,
) -> (Vec<Track>, HashMap<i64, Vec<(i64, String)>>) {
    let words: Vec<String> = query
        .split_whitespace()
        .map(|w| w.to_lowercase())
        .collect();
    if words.is_empty() {
        return (Vec::new(), HashMap::new());
    }
    let mut sources: HashMap<i64, Vec<(i64, String)>> = HashMap::new();
    let mut seen_tracks = HashSet::new();
    let mut songs = Vec::new();
    for pl in lists {
        for t in &pl.tracks {
            let mut haystack = String::with_capacity(64);
            haystack.push_str(&t.name);
            for al in &t.alias {
                haystack.push('\n');
                haystack.push_str(al);
            }
            for ar in &t.artists {
                haystack.push('\n');
                haystack.push_str(&ar.name);
            }
            haystack.push('\n');
            haystack.push_str(&t.album.name);
            let lower = haystack.to_lowercase();
            if words.iter().all(|w| lower.contains(w)) {
                let entry = sources.entry(t.id).or_default();
                if entry.last().is_none_or(|(pid, _)| *pid != pl.id) {
                    entry.push((pl.id, pl.name.clone()));
                }
                if seen_tracks.insert(t.id) {
                    songs.push(t.clone());
                }
            }
        }
    }
    (songs, sources)
}
