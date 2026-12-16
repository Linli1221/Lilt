use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, OnceLock};

use gpui::{Entity, ScrollHandle, UniformListScrollHandle};
use lilt_core::{
    AppPaths, AudioEngine, LyricsOverlayBridge, MusicApi, SearchType, Track, UpdaterService,
    WinShellBridge,
};

use crate::artwork::ArtPipeline;
use crate::state::{
    AccountEntity, HomeEntity, LibraryEntity, PlayerEntity, SearchEntity, SettingsEntity,
};

pub const MAX_NAV_HISTORY: usize = 64;
pub const MAX_CACHED_SCROLL_HANDLES: usize = 32;

/// Shared Tokio runtime handle for running `MusicApi` / `AudioEngine` / `UpdaterService`
/// async futures safely from GPUI contexts (including headless `#[gpui::test]`).
pub fn tokio_handle() -> tokio::runtime::Handle {
    if let Ok(h) = tokio::runtime::Handle::try_current() {
        return h;
    }
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("lilt-ui-tokio")
            .build()
            .expect("create lilt-ui tokio runtime")
    })
    .handle()
    .clone()
}

pub fn spawn_tokio<F, T>(fut: F) -> async_channel::Receiver<T>
where
    F: std::future::Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let (tx, rx) = async_channel::bounded(1);
    tokio_handle().spawn(async move {
        let res = fut.await;
        let _ = tx.send(res).await;
    });
    rx
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ArtistTab {
    #[default]
    Hot,
    Latest,
    Albums,
    Events,
}

impl ArtistTab {
    pub fn label(self) -> &'static str {
        match self {
            Self::Hot => "热门歌曲",
            Self::Latest => "最新歌曲",
            Self::Albums => "专辑",
            Self::Events => "动态",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PurchasedTab {
    #[default]
    Albums,
    Songs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SearchTab {
    #[default]
    Overview,
    Songs,
    Artists,
    Albums,
    Playlists,
    Mine,
}

impl SearchTab {
    pub fn label(self) -> &'static str {
        match self {
            Self::Overview => "综合",
            Self::Songs => "单曲",
            Self::Artists => "歌手",
            Self::Albums => "专辑",
            Self::Playlists => "歌单",
            Self::Mine => "我的歌单",
        }
    }

    pub fn to_search_type(self) -> Option<SearchType> {
        match self {
            Self::Songs => Some(SearchType::Songs),
            Self::Artists => Some(SearchType::Artists),
            Self::Albums => Some(SearchType::Albums),
            Self::Playlists => Some(SearchType::Playlists),
            Self::Overview | Self::Mine => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum Route {
    #[default]
    Home,
    DailyRecommend,
    RecommendedPlaylists,
    SongShelf {
        index: usize,
        title: String,
    },
    PlaylistPlaza,
    TopCharts,
    Playlist {
        id: i64,
        tab: usize,
    },
    Artist {
        id: i64,
        tab: ArtistTab,
    },
    Album {
        id: i64,
    },
    User {
        id: i64,
    },
    Purchased {
        tab: PurchasedTab,
    },
    PersonalRoam,
    Search {
        query: String,
        tab: SearchTab,
    },
    Settings,
}

impl Route {
    pub fn page_key(&self) -> RouteKey {
        RouteKey(self.clone())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RouteKey(pub Route);

/// LRU-bounded cache of per-Route `UniformListScrollHandle` and page `ScrollHandle`
/// so navigating Back restores exact list scroll offsets without unbounded growth.
#[derive(Debug)]
pub struct PageScrollCache {
    limit: usize,
    order: VecDeque<RouteKey>,
    list_handles: HashMap<RouteKey, UniformListScrollHandle>,
    scroll_handles: HashMap<RouteKey, ScrollHandle>,
    header_heights: HashMap<RouteKey, f32>,
}

impl Default for PageScrollCache {
    fn default() -> Self {
        Self::new(MAX_CACHED_SCROLL_HANDLES)
    }
}

impl PageScrollCache {
    pub fn new(limit: usize) -> Self {
        Self {
            limit: limit.max(1),
            order: VecDeque::new(),
            list_handles: HashMap::new(),
            scroll_handles: HashMap::new(),
            header_heights: HashMap::new(),
        }
    }

    pub fn list_handle(&mut self, route: &Route) -> UniformListScrollHandle {
        let key = RouteKey(route.clone());
        self.touch(&key);
        let handle = self
            .list_handles
            .entry(key)
            .or_insert_with(UniformListScrollHandle::new)
            .clone();
        self.evict_excess();
        handle
    }

    pub fn scroll_handle(&mut self, route: &Route) -> ScrollHandle {
        let key = RouteKey(route.clone());
        self.touch(&key);
        let handle = self
            .scroll_handles
            .entry(key)
            .or_insert_with(ScrollHandle::new)
            .clone();
        self.evict_excess();
        handle
    }

    pub fn header_height(&self, route: &Route) -> f32 {
        self.header_heights
            .get(&RouteKey(route.clone()))
            .copied()
            .unwrap_or(0.0)
    }

    pub fn set_header_height(&mut self, route: &Route, h: f32) {
        self.header_heights.insert(RouteKey(route.clone()), h);
    }

    pub fn remove_route(&mut self, route: &Route) {
        let key = RouteKey(route.clone());
        self.order.retain(|k| k != &key);
        self.list_handles.remove(&key);
        self.scroll_handles.remove(&key);
        self.header_heights.remove(&key);
    }

    pub fn prune_except(&mut self, keep: &[Route]) {
        self.order.retain(|k| keep.iter().any(|r| &k.0 == r));
        self.list_handles
            .retain(|k, _| keep.iter().any(|r| &k.0 == r));
        self.scroll_handles
            .retain(|k, _| keep.iter().any(|r| &k.0 == r));
        self.header_heights
            .retain(|k, _| keep.iter().any(|r| &k.0 == r));
    }

    pub fn clear(&mut self) {
        self.order.clear();
        self.list_handles.clear();
        self.scroll_handles.clear();
        self.header_heights.clear();
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    fn touch(&mut self, key: &RouteKey) {
        self.order.retain(|k| k != key);
        self.order.push_back(key.clone());
    }

    fn evict_excess(&mut self) {
        while self.order.len() > self.limit {
            if let Some(oldest) = self.order.pop_front() {
                self.list_handles.remove(&oldest);
                self.scroll_handles.remove(&oldest);
                self.header_heights.remove(&oldest);
            }
        }
    }
}

#[derive(Clone)]
pub struct AppServices {
    pub api: Arc<dyn MusicApi>,
    pub audio: Arc<dyn AudioEngine>,
    pub lyrics_overlay: Option<Arc<dyn LyricsOverlayBridge>>,
    pub win_shell: Option<Arc<dyn WinShellBridge>>,
    pub updater: Option<Arc<dyn UpdaterService>>,
    pub paths: AppPaths,
    pub art: Arc<ArtPipeline>,
}

#[derive(Debug, Clone, Default)]
pub struct NameDialogState {
    pub open: bool,
    pub draft: String,
    pub rename_playlist_id: Option<i64>,
    pub add_track: Option<Track>,
    pub busy: bool,
}

#[derive(Debug, Clone, Default)]
pub struct DeleteDialogState {
    pub open: bool,
    pub playlist_id: i64,
    pub playlist_name: String,
    pub is_unfavorite: bool,
}

#[derive(Debug, Clone)]
pub struct ContextMenuState {
    pub track: Track,
    pub playlist_id: i64,
    pub queue_index: Option<usize>,
    pub position_x: f32,
    pub position_y: f32,
    pub submenu_add_to_playlist: bool,
    pub submenu_artists: bool,
}

/// Top-level coordinator entity owning navigation, dialogs, scroll memory, and service handles.
pub struct AppModel {
    pub services: AppServices,
    pub account: Entity<AccountEntity>,
    pub home: Entity<HomeEntity>,
    pub library: Entity<LibraryEntity>,
    pub search: Entity<SearchEntity>,
    pub player: Entity<PlayerEntity>,
    pub settings: Entity<SettingsEntity>,

    pub route: Route,
    pub history: Vec<Route>,
    pub scroll_cache: PageScrollCache,
    pub nav_scroll: ScrollHandle,
    pub mine_collapsed: bool,
    pub saved_collapsed: bool,

    pub toast: Option<String>,
    pub toast_seq: u64,
    pub name_dialog: NameDialogState,
    pub delete_dialog: DeleteDialogState,
    pub sign_out_open: bool,
    pub account_menu_open: bool,
    pub context_menu: Option<ContextMenuState>,
}

impl AppModel {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        services: AppServices,
        account: Entity<AccountEntity>,
        home: Entity<HomeEntity>,
        library: Entity<LibraryEntity>,
        search: Entity<SearchEntity>,
        player: Entity<PlayerEntity>,
        settings: Entity<SettingsEntity>,
    ) -> Self {
        Self {
            services,
            account,
            home,
            library,
            search,
            player,
            settings,
            route: Route::Home,
            history: Vec::new(),
            scroll_cache: PageScrollCache::new(MAX_CACHED_SCROLL_HANDLES),
            nav_scroll: ScrollHandle::new(),
            mine_collapsed: false,
            saved_collapsed: false,
            toast: None,
            toast_seq: 0,
            name_dialog: NameDialogState::default(),
            delete_dialog: DeleteDialogState::default(),
            sign_out_open: false,
            account_menu_open: false,
            context_menu: None,
        }
    }

    pub fn root_route(&self) -> &Route {
        self.history.first().unwrap_or(&self.route)
    }

    pub fn can_go_back(&self) -> bool {
        !self.history.is_empty()
    }

    pub fn push_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some(msg.into());
        self.toast_seq = self.toast_seq.wrapping_add(1);
    }

    pub fn clear_toast(&mut self) {
        self.toast = None;
    }

    pub fn list_scroll_handle(&mut self, route: &Route) -> UniformListScrollHandle {
        self.scroll_cache.list_handle(route)
    }

    pub fn page_scroll_handle(&mut self, route: &Route) -> ScrollHandle {
        self.scroll_cache.scroll_handle(route)
    }

    pub fn switch_root(&mut self, route: Route, cx: &mut gpui::Context<Self>) {
        self.close_transient_overlays(cx);
        if self.history.is_empty() && self.route == route {
            cx.notify();
            return;
        }
        self.history.clear();
        self.scroll_cache.clear();
        self.set_route(route, cx);
    }

    pub fn open_route(&mut self, route: Route, cx: &mut gpui::Context<Self>) {
        self.close_transient_overlays(cx);
        if self.route == route {
            cx.notify();
            return;
        }
        let prev = std::mem::replace(&mut self.route, route.clone());
        self.history.push(prev);
        if self.history.len() > MAX_NAV_HISTORY {
            // Preserve the sidebar root at index 0, drop oldest detail at index 1.
            self.history.remove(1);
        }
        self.on_route_changed(cx);
    }

    pub fn replace_route_tab(&mut self, route: Route, cx: &mut gpui::Context<Self>) {
        self.close_transient_overlays(cx);
        self.route = route;
        self.on_route_changed(cx);
    }

    pub fn go_back(&mut self, cx: &mut gpui::Context<Self>) -> bool {
        let now_playing_open = self.player.read(cx).now_playing_open;
        if now_playing_open {
            self.player.update(cx, |p, cx| {
                p.now_playing_open = false;
                cx.notify();
            });
            cx.notify();
            return true;
        }
        let Some(prev) = self.history.pop() else {
            return false;
        };
        self.close_transient_overlays(cx);
        self.set_route(prev, cx);
        true
    }

    fn set_route(&mut self, route: Route, cx: &mut gpui::Context<Self>) {
        self.route = route;
        self.on_route_changed(cx);
    }

    fn on_route_changed(&mut self, cx: &mut gpui::Context<Self>) {
        self.services.art.advance_route_epoch();
        let mut keep = Vec::with_capacity(1 + self.history.len());
        keep.push(self.route.clone());
        keep.extend(self.history.iter().cloned());
        self.scroll_cache.prune_except(&keep);
        self.trigger_route_load(cx);
        cx.notify();
    }

    fn close_transient_overlays(&mut self, cx: &mut gpui::Context<Self>) {
        self.context_menu = None;
        self.account_menu_open = false;
        self.player.update(cx, |p, cx| {
            if p.now_playing_open || p.queue_drawer_open || p.volume_open {
                p.now_playing_open = false;
                p.queue_drawer_open = false;
                p.volume_open = false;
                cx.notify();
            }
        });
    }

    pub fn trigger_route_load(&mut self, cx: &mut gpui::Context<Self>) {
        let route = self.route.clone();
        match route {
            Route::Home | Route::DailyRecommend | Route::RecommendedPlaylists => {
                self.home.update(cx, |h, cx| h.freshen_home(cx));
            }
            Route::TopCharts => {
                self.home.update(cx, |h, cx| h.ensure_home_loaded(cx));
            }
            Route::PlaylistPlaza => {
                self.home.update(cx, |h, cx| h.load_square(cx));
            }
            Route::Playlist { id, tab } => {
                let is_liked = self.account.read(cx).is_liked_playlist(id);
                self.library
                    .update(cx, |lib, cx| lib.load_playlist(id, false, cx));
                if is_liked && tab == 1 {
                    self.account
                        .update(cx, |acc, cx| acc.load_liked_albums(false, cx));
                }
            }
            Route::Artist { id, tab } => {
                self.library
                    .update(cx, |lib, cx| lib.load_artist(id, tab, cx));
            }
            Route::Album { id } => {
                self.library.update(cx, |lib, cx| lib.load_album(id, cx));
            }
            Route::User { id } => {
                let own = self
                    .account
                    .read(cx)
                    .profile
                    .as_ref()
                    .is_some_and(|p| p.user_id == id);
                self.library
                    .update(cx, |lib, cx| lib.load_user(id, own, cx));
            }
            Route::Purchased { tab } => {
                let signed_in = self.account.read(cx).profile.is_some();
                if signed_in {
                    self.library
                        .update(cx, |lib, cx| lib.load_purchased(tab, false, cx));
                }
            }
            Route::Search { query, tab } => {
                let mine = self.account.read(cx).mine.clone();
                let signed_in = self.account.read(cx).profile.is_some();
                self.search.update(cx, |s, cx| {
                    s.submitted_query = query.clone();
                    s.active_tab = tab;
                    if query.is_empty() {
                        s.load_hot_searches(cx);
                    } else {
                        s.load_search(&query, tab, false, signed_in, &mine, cx);
                    }
                });
            }
            Route::Settings => {
                self.settings.update(cx, |s, cx| s.measure_cache(cx));
            }
            Route::SongShelf { .. } | Route::PersonalRoam => {}
        }
    }

    pub fn open_new_playlist_dialog(&mut self, add_track: Option<Track>, cx: &mut gpui::Context<Self>) {
        if self.account.read(cx).profile.is_none() {
            self.account.update(cx, |acc, cx| acc.open_login(false, cx));
            cx.notify();
            return;
        }
        self.name_dialog = NameDialogState {
            open: true,
            draft: String::new(),
            rename_playlist_id: None,
            add_track,
            busy: false,
        };
        cx.notify();
    }

    pub fn open_rename_playlist_dialog(
        &mut self,
        playlist_id: i64,
        current_name: String,
        cx: &mut gpui::Context<Self>,
    ) {
        self.name_dialog = NameDialogState {
            open: true,
            draft: current_name,
            rename_playlist_id: Some(playlist_id),
            add_track: None,
            busy: false,
        };
        cx.notify();
    }

    pub fn open_delete_playlist_dialog(
        &mut self,
        playlist_id: i64,
        playlist_name: String,
        is_unfavorite: bool,
        cx: &mut gpui::Context<Self>,
    ) {
        self.delete_dialog = DeleteDialogState {
            open: true,
            playlist_id,
            playlist_name,
            is_unfavorite,
        };
        cx.notify();
    }
}
