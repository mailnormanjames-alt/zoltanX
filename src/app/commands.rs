use tauri::State;

use crate::app::state::AppState;
use crate::db::downloads::{self, Download, DownloadState};

fn lock<'a>(app: &'a State<'_, AppState>) -> Result<std::sync::MutexGuard<'a, rusqlite::Connection>, String> {
    app.conn
        .lock()
        .map_err(|_| "database lock poisoned".to_string())
}

/// CRUD stubs for the `downloads` table. No transfer starts here (step 4.x).

#[tauri::command]
pub fn create_download(
    app: State<'_, AppState>,
    asset_id: i64,
    path: String,
) -> Result<Download, String> {
    let conn = lock(&app)?;
    downloads::create(&conn, asset_id, &path).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_download(app: State<'_, AppState>, id: i64) -> Result<Option<Download>, String> {
    let conn = lock(&app)?;
    downloads::get(&conn, id).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn list_downloads(app: State<'_, AppState>) -> Result<Vec<Download>, String> {
    let conn = lock(&app)?;
    downloads::list(&conn).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn set_download_state(
    app: State<'_, AppState>,
    id: i64,
    state: String,
    reason: Option<String>,
) -> Result<bool, String> {
    let state = DownloadState::parse(&state).map_err(|e| e.to_string())?;
    let conn = lock(&app)?;
    downloads::set_state(&conn, id, state, reason.as_deref()).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn update_download_progress(
    app: State<'_, AppState>,
    id: i64,
    bytes_done: i64,
    bytes_total: Option<i64>,
) -> Result<bool, String> {
    let conn = lock(&app)?;
    downloads::update_progress(&conn, id, bytes_done, bytes_total).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn delete_download(app: State<'_, AppState>, id: i64) -> Result<bool, String> {
    let conn = lock(&app)?;
    downloads::delete(&conn, id).map_err(|e| e.to_string())
}
