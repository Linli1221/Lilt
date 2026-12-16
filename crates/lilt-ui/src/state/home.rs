use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, FixedOffset, NaiveDate, TimeZone, Utc};
use gpui::Context;
use lilt_core::cache::{MAX_CACHED_SQUARE_CATS, PageCacheLru};
use lilt_core::{
    CategoryGroup, CategoryInfo, MusicApi, Playlist, SongShelf, SquareTab, Track,
};

use crate::state::app_model::spawn_tokio;
use crate::state::library::PagedState;

pub const SQUARE_TAB_RECOMMEND_ID: i64 = -1;
pub const SQUARE_TAB_EDITORIAL_ID: i64 = -2;
pub const SQUARE_OFFICIAL_CAT_ID: i64 = 3317;
const SQUARE_FEED_SIZE: usize = 40;
const SQUARE_CATEGORY_SIZE: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SquareTabKey {
    pub id: i64,
    pub ai: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SongShelfPager {
    pub page: usize,
    pub size: usize,
    pub total: usize,
}

impl SongShelfPager {
    pub fn layout(&mut self, total: usize, size: usize) {
        let size = size.max(1);
        if self.size == size && self.total == total {
            return;
        }
        let anchor = self.start();
        self.size = size;
        self.total = total;
        let max_page = self.pages().saturating_sub(1);
        self.page = (anchor / size).min(max_page);
    }

    pub fn pages(&self) -> usize {
        if self.size == 0 || self.total == 0 {
            return 0;
        }
        self.total.div_ceil(self.size)
    }

    pub fn start(&self) -> usize {
        self.page
            .saturating_mul(self.size)
            .min(self.total.saturating_sub(self.size))
    }

    pub fn move_page(&mut self, delta: isize) -> bool {
        let max_p = self.pages().saturating_sub(1) as isize;
        let next = (self.page as isize + delta).clamp(0, max_p) as usize;
        if next == self.page {
            return false;
        }
        self.page = next;
        true
    }
}

#[derive(Debug, Clone, Default)]
pub struct SquareCategoryData {
    pub title_id: i64,
    pub items: Vec<Playlist>,
    pub seen: HashSet<i64>,
    pub fetched: usize,
    pub total: usize,
    pub last_id: String,
    pub page_num: usize,
    pub page: PagedState,
}

pub struct SquareState {
    pub gen: u64,
    pub tabs: Vec<SquareTab>,
    pub tabs_loading: bool,
    pub tabs_error: Option<String>,
    pub groups: Vec<CategoryGroup>,
    pub tags_loading: bool,
    pub tags_error: Option<String>,
    pub tags_open: bool,

    pub active_id: i64,
    pub active_name: String,
    pub active_ai: bool,
    pub title_id: i64,

    pub feed_head: Vec<Playlist>,
    pub feed_items: Vec<Playlist>,
    feed_seen: HashSet<i64>,
    head_seen: HashSet<i64>,
    pub feed_from: usize,
    pub feed_limit: usize,
    pub feed_page: PagedState,

    pub cats: PageCacheLru<SquareTabKey, SquareCategoryData>,
    pub basics: HashMap<i64, CategoryInfo>,
    pub basic_loading: HashSet<i64>,
}

impl Default for SquareState {
    fn default() -> Self {
        Self {
            gen: 0,
            tabs: Vec::new(),
            tabs_loading: false,
            tabs_error: None,
            groups: Vec::new(),
            tags_loading: false,
            tags_error: None,
            tags_open: false,
            active_id: SQUARE_TAB_RECOMMEND_ID,
            active_name: "推荐".into(),
            active_ai: false,
            title_id: SQUARE_TAB_RECOMMEND_ID,
            feed_head: Vec::new(),
            feed_items: Vec::new(),
            feed_seen: HashSet::new(),
            head_seen: HashSet::new(),
            feed_from: 0,
            feed_limit: 0,
            feed_page: PagedState::default(),
            cats: PageCacheLru::new(MAX_CACHED_SQUARE_CATS),
            basics: HashMap::new(),
            basic_loading: HashSet::new(),
        }
    }
}

pub struct HomeEntity {
    api: Arc<dyn MusicApi>,
    pub daily: Vec<Track>,
    pub featured: Vec<Playlist>,
    pub charts: Vec<Playlist>,
    pub rec_playlists: Vec<Playlist>,
    pub song_shelves: Vec<SongShelf>,
    pub shelf_pagers: Vec<SongShelfPager>,
    pub shelves_loading: bool,
    pub shelves_error: Option<String>,
    pub loading: bool,
    pub error: Option<String>,
    pub home_gen: u64,
    pub home_at: Option<DateTime<Utc>>,
    pub signed_in: bool,
    pub square: SquareState,
}

impl HomeEntity {
    pub fn new(api: Arc<dyn MusicApi>) -> Self {
        Self {
            api,
            daily: Vec::new(),
            featured: Vec::new(),
            charts: Vec::new(),
            rec_playlists: Vec::new(),
            song_shelves: Vec::new(),
            shelf_pagers: Vec::new(),
            shelves_loading: false,
            shelves_error: None,
            loading: false,
            error: None,
            home_gen: 0,
            home_at: None,
            signed_in: false,
            square: SquareState::default(),
        }
    }

    pub fn ensure_home_loaded(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        if self.featured.is_empty() && self.charts.is_empty() {
            self.load_home(cx);
        }
    }

    pub fn freshen_home(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            self.ensure_home_loaded(cx);
            return;
        }
        match self.home_at {
            None => self.load_home(cx),
            Some(at) if daily_renewed(at, Utc::now()) => self.load_home(cx),
            _ => {}
        }
    }

    pub fn on_account_changed(&mut self, signed_in: bool, cx: &mut Context<Self>) {
        self.signed_in = signed_in;
        self.rec_playlists.clear();
        self.song_shelves.clear();
        self.shelf_pagers.clear();
        self.daily.clear();
        self.home_at = None;
        self.square = SquareState {
            gen: self.square.gen + 1,
            ..SquareState::default()
        };
        self.load_home(cx);
    }

    pub fn load_home(&mut self, cx: &mut Context<Self>) {
        self.home_gen += 1;
        let gen = self.home_gen;
        self.loading = true;
        self.error = None;
        self.load_song_shelves(cx);

        let api = Arc::clone(&self.api);
        let signed_in = self.signed_in;
        let rx = spawn_tokio(async move {
            let (feat_res, charts_res, daily_res, rec_res) = tokio::join!(
                api.featured_playlists(30),
                api.charts(),
                api.daily_recommend(),
                async {
                    if signed_in {
                        Some(api.recommended_playlists().await)
                    } else {
                        None
                    }
                }
            );
            (feat_res, charts_res, daily_res, rec_res)
        });

        cx.spawn(async move |this, cx| {
            let Ok((feat_res, charts_res, daily_res, rec_res)) = rx.recv().await else {
                return;
            };
            let _ = this.update(cx, |home, cx| {
                if home.home_gen != gen {
                    return;
                }
                home.loading = false;
                let mut any_catalogue_ok = false;
                if let Ok(list) = feat_res {
                    home.featured = list;
                    any_catalogue_ok = true;
                }
                if let Ok(list) = charts_res {
                    home.charts = list;
                    any_catalogue_ok = true;
                }
                if let Ok(songs) = daily_res {
                    home.daily = songs;
                }
                if let Some(Ok(recs)) = rec_res {
                    home.rec_playlists = recs;
                }
                if any_catalogue_ok {
                    home.home_at = Some(Utc::now());
                    home.error = None;
                } else if home.featured.is_empty() && home.charts.is_empty() {
                    home.error = Some("无法连接 QQ 音乐，请检查网络".into());
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn load_song_shelves(&mut self, cx: &mut Context<Self>) {
        if !self.signed_in || self.shelves_loading {
            return;
        }
        self.shelves_loading = true;
        self.shelves_error = None;
        let gen = self.home_gen;
        cx.notify();

        let api = Arc::clone(&self.api);
        let rx = spawn_tokio(async move { api.recommended_song_shelves().await });
        cx.spawn(async move |this, cx| {
            let Ok(res) = rx.recv().await else {
                return;
            };
            let _ = this.update(cx, |home, cx| {
                if home.home_gen != gen {
                    return;
                }
                home.shelves_loading = false;
                match res {
                    Ok(shelves) => {
                        home.shelf_pagers = vec![SongShelfPager::default(); shelves.len()];
                        home.song_shelves = shelves;
                        home.shelves_error = None;
                    }
                    Err(_) => {
                        home.shelves_error = Some("歌曲推荐加载失败".into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn move_shelf_page(&mut self, shelf_idx: usize, delta: isize, cx: &mut Context<Self>) {
        if let Some(pager) = self.shelf_pagers.get_mut(shelf_idx) {
            if pager.move_page(delta) {
                cx.notify();
            }
        }
    }

    // --- Playlist Plaza (Square) ---

    pub fn load_square(&mut self, cx: &mut Context<Self>) {
        self.load_square_tabs(cx);
        self.load_square_all_tags(cx);
        self.load_square_category_basic(SQUARE_OFFICIAL_CAT_ID, cx);
        if self.square.active_id < 0 {
            if !self.square.feed_page.loaded && !self.square.feed_page.loading {
                self.load_more_square_feed(cx);
            }
        } else {
            let title_id = self.square.title_id;
            let key = SquareTabKey {
                id: self.square.active_id,
                ai: self.square.active_ai,
            };
            self.load_square_category_basic(title_id, cx);
            self.ensure_square_category_loaded(key, title_id, cx);
        }
    }

    pub fn select_square_category(
        &mut self,
        cat_id: i64,
        title_id: i64,
        name: String,
        ai: bool,
        cx: &mut Context<Self>,
    ) {
        self.square.tags_open = false;
        if cat_id <= 0 {
            let id = if cat_id == 0 {
                SQUARE_TAB_RECOMMEND_ID
            } else {
                cat_id
            };
            let label = if id == SQUARE_TAB_RECOMMEND_ID {
                "推荐".to_string()
            } else if id == SQUARE_TAB_EDITORIAL_ID && name.is_empty() {
                "编辑精选".to_string()
            } else {
                name
            };
            self.square.active_id = id;
            self.square.title_id = id;
            self.square.active_name = label;
            self.square.active_ai = false;
            if !self.square.feed_page.loaded && !self.square.feed_page.loading {
                self.load_more_square_feed(cx);
            }
            cx.notify();
            return;
        }
        let eff_title_id = if title_id <= 0 { cat_id } else { title_id };
        self.square.active_id = cat_id;
        self.square.title_id = eff_title_id;
        self.square.active_name = name;
        self.square.active_ai = ai;
        self.load_square_category_basic(eff_title_id, cx);
        self.ensure_square_category_loaded(SquareTabKey { id: cat_id, ai }, eff_title_id, cx);
        cx.notify();
    }

    fn load_square_tabs(&mut self, cx: &mut Context<Self>) {
        if !self.square.tabs.is_empty() || self.square.tabs_loading {
            return;
        }
        self.square.tabs_loading = true;
        self.square.tabs_error = None;
        let gen = self.square.gen;
        let api = Arc::clone(&self.api);
        let rx = spawn_tokio(async move { api.playlist_square_tabs().await });
        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.recv().await {
                let _ = this.update(cx, |home, cx| {
                    if home.square.gen != gen {
                        return;
                    }
                    home.square.tabs_loading = false;
                    match res {
                        Ok(tabs) => home.square.tabs = tabs,
                        Err(_) => home.square.tabs_error = Some("分类标签加载失败".into()),
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn load_square_all_tags(&mut self, cx: &mut Context<Self>) {
        if !self.square.groups.is_empty() || self.square.tags_loading {
            return;
        }
        self.square.tags_loading = true;
        self.square.tags_error = None;
        let gen = self.square.gen;
        let api = Arc::clone(&self.api);
        let rx = spawn_tokio(async move { api.playlist_all_tags().await });
        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.recv().await {
                let _ = this.update(cx, |home, cx| {
                    if home.square.gen != gen {
                        return;
                    }
                    home.square.tags_loading = false;
                    match res {
                        Ok(groups) => home.square.groups = groups,
                        Err(_) => home.square.tags_error = Some("全部分类加载失败".into()),
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn load_square_category_basic(&mut self, title_id: i64, cx: &mut Context<Self>) {
        if title_id <= 0
            || self.square.basics.contains_key(&title_id)
            || self.square.basic_loading.contains(&title_id)
        {
            return;
        }
        self.square.basic_loading.insert(title_id);
        let gen = self.square.gen;
        let api = Arc::clone(&self.api);
        let rx = spawn_tokio(async move { api.category_basic(title_id).await });
        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.recv().await {
                let _ = this.update(cx, |home, cx| {
                    if home.square.gen != gen {
                        return;
                    }
                    home.square.basic_loading.remove(&title_id);
                    if let Ok(info) = res {
                        home.square.basics.insert(title_id, info);
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub fn load_more_square_feed(&mut self, cx: &mut Context<Self>) {
        if self.square.feed_page.loading {
            return;
        }
        self.square.feed_page.loading = true;
        self.square.feed_page.error = None;
        let gen = self.square.gen;
        let from = self.square.feed_from;
        let include_head = from == 0;
        let api = Arc::clone(&self.api);
        let rx = spawn_tokio(async move {
            api.playlist_square_feed(from, SQUARE_FEED_SIZE, include_head)
                .await
        });
        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.recv().await {
                let _ = this.update(cx, |home, cx| {
                    if home.square.gen != gen {
                        return;
                    }
                    home.square.feed_page.loading = false;
                    match res {
                        Ok(page) => {
                            if include_head {
                                for pl in page.head {
                                    if pl.id > 0 && home.square.head_seen.insert(pl.id) {
                                        home.square.feed_head.push(pl);
                                    }
                                }
                            }
                            let item_count = page.items.len();
                            for pl in page.items {
                                if pl.id > 0 && home.square.feed_seen.insert(pl.id) {
                                    home.square.feed_items.push(pl);
                                }
                            }
                            home.square.feed_from = from + item_count;
                            if page.limit > 0 {
                                home.square.feed_limit = page.limit;
                            }
                            home.square.feed_page.loaded = true;
                            home.square.feed_page.more = page.has_more
                                && item_count > 0
                                && (home.square.feed_limit == 0
                                    || home.square.feed_from < home.square.feed_limit);
                        }
                        Err(_) => {
                            home.square.feed_page.error = Some("歌单加载失败".into());
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn ensure_square_category_loaded(
        &mut self,
        key: SquareTabKey,
        title_id: i64,
        cx: &mut Context<Self>,
    ) {
        if self.square.cats.get(&key).is_none() {
            let active = SquareTabKey {
                id: self.square.active_id,
                ai: self.square.active_ai,
            };
            self.square.cats.insert(
                key,
                SquareCategoryData {
                    title_id,
                    ..SquareCategoryData::default()
                },
                Some(&active),
            );
        }
        let needs_load = self
            .square
            .cats
            .peek(&key)
            .is_some_and(|c| !c.page.loaded && !c.page.loading);
        if needs_load {
            self.load_more_square_category(key, cx);
        }
    }

    pub fn load_more_square_category(&mut self, key: SquareTabKey, cx: &mut Context<Self>) {
        let Some(cat) = self.square.cats.get(&key) else {
            return;
        };
        if cat.page.loading {
            return;
        }
        let title_id = if cat.title_id > 0 {
            cat.title_id
        } else {
            key.id
        };
        let page_num = cat.page_num;
        let last_id = cat.last_id.clone();

        if let Some(cat_mut) = self.square.cats.get(&key) {
            // mutating via peek? PageCacheLru doesn't expose get_mut, let's re-insert or keep a wrapper.
            let mut updated = cat_mut.clone();
            updated.page.loading = true;
            updated.page.error = None;
            let active = SquareTabKey {
                id: self.square.active_id,
                ai: self.square.active_ai,
            };
            self.square.cats.insert(key, updated, Some(&active));
        }

        let gen = self.square.gen;
        let api = Arc::clone(&self.api);
        let rx = spawn_tokio(async move {
            api.category_playlists(
                key.id,
                title_id,
                page_num,
                &last_id,
                SQUARE_CATEGORY_SIZE,
                key.ai,
            )
            .await
        });

        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.recv().await {
                let _ = this.update(cx, |home, cx| {
                    if home.square.gen != gen {
                        return;
                    }
                    let Some(mut cat) = home.square.cats.peek(&key).cloned() else {
                        return;
                    };
                    cat.page.loading = false;
                    match res {
                        Ok(page) => {
                            let mut added = 0usize;
                            let raw_len = page.items.len();
                            for pl in page.items {
                                if pl.id > 0 && cat.seen.insert(pl.id) {
                                    cat.items.push(pl);
                                    added += 1;
                                }
                            }
                            cat.fetched += raw_len;
                            if page.total > 0 {
                                cat.total = page.total;
                            }
                            cat.page.loaded = true;
                            if key.ai {
                                cat.page_num = page_num + 1;
                                cat.page.more = page.has_more && added > 0;
                            } else {
                                cat.last_id = page.last_id;
                                cat.page.more = page.has_more
                                    && added > 0
                                    && (cat.total == 0 || cat.fetched < cat.total);
                            }
                        }
                        Err(_) => {
                            cat.page.error = Some("歌单加载失败".into());
                        }
                    }
                    let active = SquareTabKey {
                        id: home.square.active_id,
                        ai: home.square.active_ai,
                    };
                    home.square.cats.insert(key, cat, Some(&active));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn square_display_tabs(&self) -> Vec<SquareTab> {
        let mut rec = SquareTab {
            id: SQUARE_TAB_RECOMMEND_ID,
            name: "推荐".into(),
            kind: 1,
            from: String::new(),
        };
        let mut official = SquareTab {
            id: SQUARE_OFFICIAL_CAT_ID,
            name: "官方歌单".into(),
            kind: 3,
            from: String::new(),
        };
        let editorial = SquareTab {
            id: SQUARE_TAB_EDITORIAL_ID,
            name: "编辑精选".into(),
            kind: 1,
            from: String::new(),
        };

        let mut child_ids = HashSet::new();
        let mut child_names = HashSet::new();
        if let Some(info) = self.square.basics.get(&SQUARE_OFFICIAL_CAT_ID) {
            for ch in &info.children {
                if ch.id != SQUARE_OFFICIAL_CAT_ID {
                    child_ids.insert(ch.id);
                    child_names.insert(ch.name.as_str());
                }
            }
        }

        let mut rest = Vec::new();
        for tab in &self.square.tabs {
            if tab.is_recommend() {
                if !tab.name.is_empty() {
                    rec.name = tab.name.clone();
                }
            } else if tab.id == SQUARE_OFFICIAL_CAT_ID {
                official = tab.clone();
            } else if tab.id == SQUARE_TAB_EDITORIAL_ID
                || child_ids.contains(&tab.id)
                || child_names.contains(tab.name.as_str())
            {
                // skipped / folded
            } else {
                rest.push(tab.clone());
            }
        }

        let mut out = Vec::with_capacity(3 + rest.len());
        out.push(rec);
        out.push(official);
        out.push(editorial);
        out.extend(rest);
        out
    }
}

pub fn daily_renewed(loaded: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    let beijing = FixedOffset::east_opt(8 * 3600).unwrap();
    let now_bj = now.with_timezone(&beijing);
    let midnight_bj: NaiveDate = now_bj.date_naive();
    let midnight = beijing
        .from_local_datetime(&midnight_bj.and_hms_opt(0, 0, 0).unwrap())
        .unwrap()
        .with_timezone(&Utc);
    loaded < midnight
}
