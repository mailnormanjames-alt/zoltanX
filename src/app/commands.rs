use std::sync::atomic::Ordering;
use std::sync::Arc;

use serde::Serialize;
use tauri::{Emitter, State};

use crate::app::state::AppState;
use crate::capture::filter;
use crate::crawl::paginate::{self, PageProgress};
use crate::db::downloads::{self, Download, DownloadState};

fn lock<'a>(
    app: &'a State<'_, AppState>,
) -> Result<std::sync::MutexGuard<'a, rusqlite::Connection>, String> {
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

/// Browse pane commands (Phase 2).

#[derive(Debug, Clone, Serialize)]
pub struct CrawlReport {
    pub pages: usize,
    pub new_posts: usize,
    pub assets: usize,
    pub stop: String,
    /// Step 8.2: selector drift warnings raised during this crawl.
    pub warnings: Vec<paginate::DriftWarning>,
}

#[tauri::command]
pub fn list_sites(app: State<'_, AppState>) -> Vec<String> {
    app.enabled_site_names()
}

#[tauri::command]
pub async fn crawl_site(
    app: State<'_, AppState>,
    handle: tauri::AppHandle,
    name: String,
    max_pages: Option<usize>,
) -> Result<CrawlReport, String> {
    let site = app
        .site(&name)
        .ok_or_else(|| format!("unknown site: {name}"))?;
    app.cancel.store(false, Ordering::Relaxed);
    let emit = |p: PageProgress| {
        let _ = handle.emit("crawl-progress", &p);
    };
    let outcome = paginate::crawl_site(
        &app.http,
        &app.conn,
        &site,
        max_pages.unwrap_or(10),
        Some(&app.cancel),
        Some(&emit),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(CrawlReport {
        pages: outcome.pages,
        new_posts: outcome.new_posts,
        assets: outcome.assets,
        stop: format!("{:?}", outcome.stop).to_lowercase(),
        warnings: outcome.warnings,
    })
}

#[tauri::command]
pub fn cancel_crawl(app: State<'_, AppState>) -> bool {
    app.cancel.store(true, Ordering::Relaxed);
    true
}

/// Step 9.1: saved crawl cursors for the UI resume line.
#[derive(Debug, Clone, Serialize)]
pub struct CrawlResume {
    pub site: String,
    pub page: usize,
}

#[tauri::command]
pub fn crawl_resume_info(app: State<'_, AppState>) -> Vec<CrawlResume> {
    let conn = match app.conn.lock() {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };
    paginate::list_cursors(&conn)
        .into_iter()
        .map(|(site, page)| CrawlResume { site, page })
        .collect()
}

/// One row for the poster grid.
#[derive(Debug, Clone, Serialize)]
pub struct PostRow {
    pub id: i64,
    pub url: String,
    pub title: Option<String>,
    pub duration: Option<i64>,
    pub views: Option<i64>,
    pub asset_id: Option<i64>,
    pub poster_url: Option<String>,
    pub state: Option<String>,
    pub reason: Option<String>,
}

#[tauri::command]
pub fn list_posts(app: State<'_, AppState>) -> Result<Vec<PostRow>, String> {
    let conn = lock(&app)?;
    let mut stmt = conn
        .prepare(
            "SELECT p.id, p.url, p.title, p.duration, p.views,
                    a.id, a.source_url, a.state, a.reason
             FROM posts p
             LEFT JOIN assets a ON a.id = (
                 SELECT MIN(id) FROM assets
                 WHERE post_id = p.id AND kind = 'poster'
             )
             ORDER BY p.id",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok(PostRow {
                id: r.get(0)?,
                url: r.get(1)?,
                title: r.get(2)?,
                duration: r.get(3)?,
                views: r.get(4)?,
                asset_id: r.get(5)?,
                poster_url: r.get(6)?,
                state: r.get(7)?,
                reason: r.get(8)?,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| e.to_string())?);
    }
    Ok(out)
}

/// Fetch poster bytes through the paced HTTP client. Never hotlinks from the
/// webview. Non-image bytes mark the asset rejected and keep it in the grid.
#[tauri::command]
pub async fn get_poster(
    app: State<'_, AppState>,
    handle: tauri::AppHandle,
    asset_id: i64,
) -> Result<tauri::ipc::Response, String> {
    if let Some(bytes) = app
        .posters
        .lock()
        .ok()
        .and_then(|m| m.get(&asset_id).cloned())
    {
        return Ok(tauri::ipc::Response::new(bytes.as_ref().clone()));
    }

    let (url, state): (String, String) = {
        let conn = lock(&app)?;
        conn.query_row(
            "SELECT source_url, state FROM assets WHERE id = ?1",
            [asset_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| e.to_string())?
    };
    if state == "rejected" {
        // Still serve bytes if they are cached, so a rejected poster is shown
        // with its badge; otherwise report the stored reason.
        let reason: Option<String> = lock(&app)
            .ok()
            .and_then(|c| {
                c.query_row("SELECT reason FROM assets WHERE id = ?1", [asset_id], |r| {
                    r.get(0)
                })
                .ok()
            });
        return Err(reason.unwrap_or_else(|| "rejected".to_string()));
    }

    let resp = app
        .http
        .get_bytes(&url, None)
        .await
        .map_err(|e| e.to_string())?;
    if resp.status != 200 {
        let reason = format!("http {}", resp.status);
        mark_rejected(&app, &handle, asset_id, &reason);
        return Err(reason);
    }
    if let Some(reason) = filter::check_bytes(&resp.bytes) {
        mark_rejected(&app, &handle, asset_id, reason);
        return Err(reason.to_string());
    }
    if let Some((w, h)) = filter::image_dims(&resp.bytes) {
        if let Some(reason) = filter::check_dims(w, h) {
            mark_rejected(&app, &handle, asset_id, reason);
            return Err(reason.to_string());
        }
    }
    let bytes = Arc::new(resp.bytes);
    if let Ok(mut m) = app.posters.lock() {
        m.insert(asset_id, bytes.clone());
    }
    Ok(tauri::ipc::Response::new(bytes.as_ref().clone()))
}

fn mark_rejected(app: &State<'_, AppState>, handle: &tauri::AppHandle, asset_id: i64, reason: &str) {
    if let Ok(conn) = app.conn.lock() {
        let _ = conn.execute(
            "UPDATE assets SET state = 'rejected', reason = ?2 WHERE id = ?1",
            rusqlite::params![asset_id, reason],
        );
    }
    let _ = handle.emit(
        "poster-updated",
        serde_json::json!({ "asset_id": asset_id, "state": "rejected", "reason": reason }),
    );
}

