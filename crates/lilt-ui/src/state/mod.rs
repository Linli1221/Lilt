//! GPUI Entity state layer split into focused reactive domains (`AppModel`, `AccountEntity`,
//! `HomeEntity`, `LibraryEntity`, `SearchEntity`, `PlayerEntity`, `SettingsEntity`).

pub mod account;
pub mod actions;
pub mod app_model;
pub mod home;
pub mod library;
pub mod player;
pub mod search;
pub mod settings;

pub use account::{AccountEntity, AccountRestoreState, QrLoginStateModel};
pub use app_model::{
    AppModel, AppServices, ContextMenuState, DeleteDialogState, NameDialogState,
    PageScrollCache, Route, RouteKey, SearchTab, ArtistTab, PurchasedTab, tokio_handle,
};
pub use home::{HomeEntity, SongShelfPager, SquareCategoryData, SquareState, SquareTabKey};
pub use library::{AlbumData, ArtistData, LibraryEntity, PagedState, PurchasedData, UserData};
pub use player::{CommentsState, PickedUpState, PlayerEntity};
pub use search::{HotSearchState, SearchData, SearchEntity, SuggestItem, SuggestState};
pub use settings::{CacheMigrationPhase, CacheMigrationState, SettingsEntity};
