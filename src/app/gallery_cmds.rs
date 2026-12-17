//! Phase 7 commands: gallery image-set capture over plain HTTP (7.1) and
//! native fetch downloads with the shared jar, referer and `.part` writer
//! (7.2), with the full filter rules (7.3).

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use serde::Serialize;
use tauri::{Emitter, Manager, State};

use crate::app::media::DownloadCtl;
use crate::app::state::AppState;
use crate::capture::gallery as gallery_capture;
use crate::capture::gallery::GalleryImage;
use crate::capture::gallery::GallerySet;
use crate::db::downloads::{self, Download, DownloadState};
use crate::db::posts;
use crate::download::gallery as gallery_dl;
use crate::download::gallery::ImageFail;
use crate::download::runner;
use crate::download::writer;

/// Result of one gallery image-set capture.
#[derive(Debug, Clone, Serialize)]
pub struct GalleryCaptureOutcome {
    pub stored: bool,
    pub post_id: Option<i64>,
    pub site: Option<String>,
    pub url: String,
    pub title: Option<String>,
    pub author: Option<String>,
    pub posted_at: Option<String>,
    pub images: Vec<GalleryImage>,
}

fn bad_url(url: &str) -> Result<(), String> {
    let u = url.trim();
    if u.is_empty() || !(u.starts_with("http://") || u.starts_with("https://")) {
        return Err("only http and https URLs are allowed".into());
    }
    Ok(())
}

/// Step 7.1: fetch a gallery page over plain HTTP, parse its `ImageGallery`
/// JSON-LD set, apply the URL filter and store the post when the selected
/// site is a `gallery` registry entry.
#[tauri::command]
pub async fn capture_gallery(
    app: State<'_, AppState>,
    url: String,
    site: Option<String>,
) -> Result<GalleryCaptureOutcome, String> {
    let target = url.trim().to_string();
    bad_url(&target)?;
    let reg_site = site
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .and_then(|name| app.site(name));
    let family: Vec<String> = reg_site
        .as_ref()
        .filter(|s| s.platform == "gallery")
        .map(|s| s.family.clone())
        .unwrap_or_default();
    let set = if family.is_empty() {
        gallery_capture::fetch_gallery_set(&app.http, &target).await
    } else {
        gallery_capture::fetch_gallery_set_family(&app.http, &target, &family).await
    }
    .map_err(|e| e.to_string())?;

    let mut stored = false;
    let mut post_id = None;
    if let Some(reg) = reg_site.as_ref() {
        if reg.platform == "gallery" {
            let conn = app
                .conn
                .lock()
                .map_err(|_| "database lock poisoned".to_string())?;
            match gallery_capture::store_gallery_set(&conn, reg, &set) {
                Ok(id) => {
                    stored = true;
                    post_id = Some(id);
                }
                Err(e) => tracing::warn!(error = %e, "gallery store failed"),
            }
        }
    }
    tracing::info!(
        site = ?site,
        stored,
        images = set.images.len(),
        "gallery capture done"
    );
    Ok(GalleryCaptureOutcome {
        stored,
        post_id,
        site,
        url: set.url,
        title: set.title,
        author: set.author,
        posted_at: set.posted_at,
        images: set.images,
    })
}

/// One image download job on the native fetch path.
#[derive(Debug, Clone)]
pub struct ImageJob {
    pub id: i64,
    pub url: String,
    pub referer: String,
    pub final_path: PathBuf,
    pub asset_id: i64,
    pub host: String,
}

fn set_db_state(app: &AppState, id: i64, state: DownloadState, reason: Option<&str>) {
    if let Ok(conn) = app.conn.lock() {
        let _ = downloads::set_state(&conn, id, state, reason);
    }
}

fn clear_ctl(app: &AppState, id: i64) {
    if let Ok(mut m) = app.download_ctl.lock() {
        m.remove(&id);
    }
}

/// Replace the inline asset rows of one post with `set` and return the new
/// asset ids in image order.
fn replace_and_list_assets(
    conn: &rusqlite::Connection,
    post_id: i64,
    set: &GallerySet,
) -> Result<Vec<i64>, String> {
    conn.execute(
        "UPDATE posts SET
            title = COALESCE(?2, title),
            author = COALESCE(?3, author),
            posted_at = COALESCE(?4, posted_at)
         WHERE id = ?1",
        rusqlite::params![post_id, set.title, set.author, set.posted_at],
    )
    .map_err(|e| e.to_string())?;
    gallery_capture::replace_inline_assets(conn, post_id, &set.images)
        .map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare("SELECT id FROM assets WHERE post_id = ?1 AND kind = 'inline' ORDER BY id")
        .map_err(|e| e.to_string())?;
    let ids = stmt
        .query_map([post_id], |r| r.get::<_, i64>(0))
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(ids)
}

/// Step 7.2: download every eligible image of a gallery post with the shared
/// cookie jar and post referer, through the `.part` writer. Rejected images
/// get a `rejected` download row with their filter reason and no request.
/// Returns the queued rows in set order.
#[tauri::command]
pub async fn start_gallery_download(
    app: State<'_, AppState>,
    handle: tauri::AppHandle,
    post_id: i64,
) -> Result<Vec<Download>, String> {
    let (post_url, post_title, site_name, platform) = {
        let conn = app
            .conn
            .lock()
            .map_err(|_| "database lock poisoned".to_string())?;
        conn.query_row(
            "SELECT p.url, p.title, s.name, s.platform
             FROM posts p JOIN sites s ON s.id = p.site_id
             WHERE p.id = ?1",
            [post_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        )
        .map_err(|e| e.to_string())?
    };
    if platform != "gallery" {
        return Err("post is not a gallery post".into());
    }
    let site = app
        .site(&site_name)
        .ok_or_else(|| format!("site {site_name} is not in the registry"))?;

    let set = gallery_capture::fetch_gallery_set_family(&app.http, &post_url, &site.family)
        .await
        .map_err(|e| e.to_string())?;

    let dir = runner::default_download_dir(&app.data_dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    match crate::download::check_space(&dir, None).map_err(|e| e.to_string())? {
        crate::download::SpaceVerdict::Enough => {}
        crate::download::SpaceVerdict::Insufficient { free, needed } => {
            return Err(format!(
                "insufficient space (need {needed} free {free})"
            ));
        }
    }
    let title = set
        .title
        .clone()
        .or(post_title)
        .unwrap_or_else(|| "gallery".into());
    let folder = dir.join(gallery_dl::slugify(&title));
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;

    let mut rows: Vec<Download> = Vec::new();
    let mut jobs: Vec<ImageJob> = Vec::new();
    {
        let conn = app
            .conn
            .lock()
            .map_err(|_| "database lock poisoned".to_string())?;
        posts::ensure_site(&conn, &site).map_err(|e| e.to_string())?;
        let asset_ids = replace_and_list_assets(&conn, post_id, &set)?;
        if asset_ids.len() != set.images.len() {
            return Err("gallery asset rows do not match the image set".into());
        }
        for (idx, img) in set.images.iter().enumerate() {
            let asset_id = asset_ids[idx];
            let path = gallery_dl::plan_item_path(&folder, idx, &img.url);
            let path_str = path.to_string_lossy().into_owned();
            let row = downloads::create(&conn, asset_id, &path_str).map_err(|e| e.to_string())?;
            if img.state == "rejected" {
                downloads::set_state(
                    &conn,
                    row.id,
                    DownloadState::Rejected,
                    img.reason.as_deref(),
                )
                .map_err(|e| e.to_string())?;
                let row = downloads::get(&conn, row.id)
                    .map_err(|e| e.to_string())?
                    .unwrap_or(row);
                rows.push(row);
                continue;
            }
            let host = reqwest::Url::parse(&img.url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_string))
                .unwrap_or_else(|| "unknown".into());
            jobs.push(ImageJob {
                id: row.id,
                url: img.url.clone(),
                referer: set.url.clone(),
                final_path: path,
                asset_id,
                host,
            });
            rows.push(row);
        }
    }

    for job in jobs {
        if let Ok(mut m) = app.download_ctl.lock() {
            m.insert(job.id, Arc::new(DownloadCtl::default()));
        }
        spawn_image_job(handle.clone(), job);
    }
    let _ = handle.emit("downloads-changed", ());
    Ok(rows)
}

/// Run one native fetch image job: limiter, `.part` writer, verify, then
/// rename or delete. Progress and state go to the DB and the UI events.
pub fn spawn_image_job(handle: tauri::AppHandle, job: ImageJob) {
    tauri::async_runtime::spawn(async move {
        let app = handle.state::<AppState>();
        let ctl = app
            .download_ctl
            .lock()
            .ok()
            .and_then(|m| m.get(&job.id).cloned());
        let Some(ctl) = ctl else { return };

        let permit = match app.limiter.acquire(&job.host).await {
            Ok(p) => p,
            Err(e) => {
                set_db_state(&app, job.id, DownloadState::Failed, Some(&e.to_string()));
                clear_ctl(&app, job.id);
                let _ = handle.emit("downloads-changed", ());
                return;
            }
        };
        if ctl.cancel.load(Ordering::Relaxed) {
            set_db_state(&app, job.id, DownloadState::Failed, Some("cancelled"));
            clear_ctl(&app, job.id);
            let _ = handle.emit("downloads-changed", ());
            return;
        }
        if ctl.pause.load(Ordering::Relaxed) {
            set_db_state(&app, job.id, DownloadState::Paused, None);
            clear_ctl(&app, job.id);
            let _ = handle.emit("downloads-changed", ());
            return;
        }

        set_db_state(&app, job.id, DownloadState::Active, None);
        let _ = handle.emit("downloads-changed", ());

        let res = gallery_dl::download_image(
            &app.http,
            &job.url,
            &job.referer,
            &job.final_path,
            Some(&ctl.cancel),
            Some(&ctl.pause),
        )
        .await;

        match res {
            Ok(len) => {
                tracing::info!(
                    download = job.id,
                    host = %job.host,
                    bytes = len,
                    "image asset saved"
                );
                let dims = std::fs::read(&job.final_path)
                    .ok()
                    .and_then(|b| crate::capture::filter::image_dims(&b));
                if let Ok(conn) = app.conn.lock() {
                    let _ = conn.execute(
                        "UPDATE assets SET state = 'eligible', reason = NULL, w = ?2, h = ?3 WHERE id = ?1",
                        rusqlite::params![
                            job.asset_id,
                            dims.map(|d| d.0 as i64),
                            dims.map(|d| d.1 as i64)
                        ],
                    );
                    let _ = downloads::update_progress(&conn, job.id, len as i64, Some(len as i64));
                }
                set_db_state(&app, job.id, DownloadState::Done, None);
                let _ = handle.emit(
                    "download-progress",
                    serde_json::json!({
                        "id": job.id,
                        "bytes_done": len,
                        "bytes_total": len,
                        "percent": 100.0,
                        "speed": null,
                        "eta": null
                    }),
                );
            }
            Err(ImageFail::Rejected(reason)) => {
                writer::delete_part(&job.final_path);
                if let Ok(conn) = app.conn.lock() {
                    let _ = conn.execute(
                        "UPDATE assets SET state = 'rejected', reason = ?2 WHERE id = ?1",
                        rusqlite::params![job.asset_id, reason],
                    );
                }
                set_db_state(&app, job.id, DownloadState::Rejected, Some(&reason));
            }
            Err(ImageFail::Cancelled) => {
                set_db_state(&app, job.id, DownloadState::Failed, Some("cancelled"));
            }
            Err(ImageFail::Paused) => {
                let len = writer::part_len(&job.final_path) as i64;
                if let Ok(conn) = app.conn.lock() {
                    let _ = downloads::update_progress(&conn, job.id, len, None);
                }
                set_db_state(&app, job.id, DownloadState::Paused, None);
            }
            Err(ImageFail::PausedDisk) => {
                let len = writer::part_len(&job.final_path) as i64;
                if let Ok(conn) = app.conn.lock() {
                    let _ = downloads::update_progress(&conn, job.id, len, None);
                }
                set_db_state(
                    &app,
                    job.id,
                    DownloadState::Paused,
                    Some("insufficient space"),
                );
            }
            Err(ImageFail::Failed(msg)) => {
                let reason = crate::app::media::normalize_reason(&msg);
                if reason == "insufficient space" {
                    let len = writer::part_len(&job.final_path) as i64;
                    if let Ok(conn) = app.conn.lock() {
                        let _ = downloads::update_progress(&conn, job.id, len, None);
                    }
                    set_db_state(&app, job.id, DownloadState::Paused, Some(&reason));
                } else {
                    writer::delete_part(&job.final_path);
                    set_db_state(&app, job.id, DownloadState::Failed, Some(&reason));
                }
            }
        }
        clear_ctl(&app, job.id);
        drop(permit);
        let _ = handle.emit("downloads-changed", ());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bad_gallery_urls_are_refused() {
        assert!(bad_url("https://sexsagar.com/gallery/x/").is_ok());
        assert!(bad_url("http://127.0.0.1/g/").is_ok());
        assert!(bad_url("file:///C:/x").is_err());
        assert!(bad_url("javascript:alert(1)").is_err());
        assert!(bad_url("  ").is_err());
    }
}
