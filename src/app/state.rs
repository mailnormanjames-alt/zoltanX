use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use rusqlite::Connection;
use serde::Serialize;

use crate::app::media::{DownloadCtl, PostDetail};
use crate::crawl::http::Http;
use crate::download::DownloadLimiter;
use crate::registry::{RegistryStore, ReloadOutcome, Site};
use crate::resolve::cache::ResolveCache;

/// Launch-time yt-dlp version check result (step 8.3).
#[derive(Debug, Clone, Default, Serialize)]
pub struct YtCheck {
    pub latest: Option<String>,
    pub error: Option<String>,
    pub checked: bool,
}

/// Shared app state managed by Tauri.
pub struct AppState {
    pub conn: Mutex<Connection>,
    /// Registry with hot reload (step 8.1).
    pub registry: Mutex<RegistryStore>,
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
    /// Latest yt-dlp release check (step 8.3).
    pub yt_check: Mutex<YtCheck>,
}

impl AppState {
    /// Check the registry file mtime and hot reload when it changed (8.1).
    pub fn refresh_registry(&self) -> ReloadOutcome {
        let mut store = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        let out = store.refresh();
        match &out {
            ReloadOutcome::Reloaded { sites } => {
                tracing::info!(sites, "registry hot reloaded");
            }
            ReloadOutcome::Failed(e) => {
                tracing::warn!(error = %e, "registry reload failed; keeping previous sites");
            }
            ReloadOutcome::Unchanged => {}
        }
        out
    }

    /// One site from the registry, after a hot-reload check.
    pub fn site(&self, name: &str) -> Option<Site> {
        self.refresh_registry();
        let store = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        store.get(name).cloned()
    }

    /// Enabled site names, sorted, after a hot-reload check.
    pub fn enabled_site_names(&self) -> Vec<String> {
        self.refresh_registry();
        let store = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        let mut names: Vec<String> = store
            .sites()
            .values()
            .filter(|s| s.enabled)
            .map(|s| s.name.clone())
            .collect();
        names.sort();
        names
    }
}
