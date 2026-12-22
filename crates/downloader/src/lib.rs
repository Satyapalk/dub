//! Hongguo (hongguoduanju.com) client for ai-dub:
//!  * `site`: the public website APIs (browse dashboard, player page tokens, fallback play-info, covers)
//!  * `helper`: the `scripts/hongguo.mjs` Node bridge (openhongguo SDK for search / series / episodes / playback model)
//!  * `client`: orchestration — series bundle, playback resolution (SDK → web fallback → external resolver),
//!    resumable MP4 downloads with CENC decryption.

pub mod client;
pub mod helper;
pub mod site;

pub use client::{
    download_episode, fetch_cover, fetch_series_bundle, resolve_playback, DownloadOutcome, Hongguo,
    PlaybackResolution, ResolveError,
};
pub use site::{browse, BrowseItem, BrowsePage, ContentTab, CONTENT_TABS};
