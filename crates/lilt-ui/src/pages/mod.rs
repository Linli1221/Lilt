pub mod catalog;
pub mod home;
pub mod personal;
pub mod settings;
pub mod square;

use gpui::{AnyElement, App, Entity, Window};

use crate::state::{AppModel, Route};
use crate::theme::Palette;

pub fn render_active_page(
    model: &Entity<AppModel>,
    palette: Palette,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let route = model.read(cx).route.clone();
    match route {
        Route::Home => home::render_home_page(model, palette, cx),
        Route::DailyRecommend => home::render_daily_page(model, palette, cx),
        Route::RecommendedPlaylists => home::render_recommended_page(model, palette, cx),
        Route::SongShelf { index, title } => {
            home::render_song_shelf_detail_page(model, index, &title, palette, cx)
        }
        Route::PlaylistPlaza => square::render_square_page(model, palette, cx),
        Route::TopCharts => square::render_charts_page(model, palette, cx),
        Route::Playlist { id, tab } => catalog::render_playlist_page(model, id, tab, palette, cx),
        Route::Artist { id, tab } => catalog::render_artist_page(model, id, tab, palette, cx),
        Route::Album { id } => catalog::render_album_page(model, id, palette, cx),
        Route::User { id } => catalog::render_user_page(model, id, palette, cx),
        Route::Purchased { tab } => personal::render_purchased_page(model, tab, palette, cx),
        Route::PersonalRoam => personal::render_fm_page(model, palette, cx),
        Route::Search { query, tab } => personal::render_search_page(model, &query, tab, palette, cx),
        Route::Settings => settings::render_settings_page(model, palette, window, cx),
    }
}
