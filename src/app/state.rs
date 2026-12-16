use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use rusqlite::Connection;

use crate::crawl::http::Http;
use crate::registry::Site;

/// Shared app state managed by Tauri.
pub struct AppState {
    pub conn: Mutex<Connection>,
    pub sites: HashMap<String, Site>,
    pub http: Http,
    /// Set by the cancel command; the crawl loop checks it each page.
    pub cancel: Arc<AtomicBool>,
    /// Poster bytes by asset id, so the grid does not refetch on scroll.
    pub posters: Mutex<HashMap<i64, Arc<Vec<u8>>>>,
    #[allow(dead_code)] // used for the download dir and cookie jar (Phase 4)
    pub data_dir: PathBuf,
}
