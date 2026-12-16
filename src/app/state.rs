use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use rusqlite::Connection;

use crate::registry::Site;

/// Shared app state managed by Tauri.
pub struct AppState {
    pub conn: Mutex<Connection>,
    #[allow(dead_code)] // read by the site switcher (step 2.4)
    pub sites: HashMap<String, Site>,
    #[allow(dead_code)] // used for the download dir and cookie jar (Phase 4)
    pub data_dir: PathBuf,
}
