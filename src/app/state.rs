use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use rusqlite::Connection;

use crate::app::media::{DownloadCtl, PostDetail};
use crate::crawl::http::Http;
use crate::download::DownloadLimiter;
use crate::registry::Site;
use crate::resolve::cache::ResolveCache;

/// Shared app state managed by Tauri.
pub struct AppState {
    pub conn: Mutex<Connection>,
    pub sites: HashMap<String, Site>,
    pub http: Http,
    /// Set by the cancel command; the crawl loop checks it each page.
    pub cancel: Arc<AtomicBool>,
    /// Poster bytes by asset id, so the grid does not refetch on scroll.
    pub posters: Mutex<HashMap<i64, Arc<Vec<u8>>>>,
    pub data_dir: PathBuf,
    /// Resolve cache: memory only, 10 min TTL (step 3.5).
    pub resolve_cache: Mutex<ResolveCache>,
    /// Parsed post detail by post id (kept with the resolve cache).
    pub post_details: Mutex<HashMap<i64, PostDetail>>,
    /// 2 global downloads, 1 per host (step 4.5).
    pub limiter: Arc<DownloadLimiter>,
    /// Pause/cancel flags for downloads that are running now.
    pub download_ctl: Mutex<HashMap<i64, Arc<DownloadCtl>>>,
    /// Set by Esc / cancel_capture; the webview capture loop checks it.
    pub capture_cancel: Arc<AtomicBool>,
}
