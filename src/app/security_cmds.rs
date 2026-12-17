//! Security UI backend (adapted for this app): startup password lock,
//! secure delete of selected downloaded files, clear history.

use std::path::{Path, PathBuf};

use serde::Serialize;
use tauri::{Emitter, State};

use crate::app::state::AppState;
use crate::security;

#[derive(Debug, Clone, Serialize)]
pub struct SecurityStatus {
    pub locked: bool,
    pub path: String,
    pub error: Option<String>,
}

/// Startup check: is there a password hash in `<app data>/security.json`?
/// A malformed file fails closed (`locked: true` with `error`).
#[tauri::command]
pub fn security_status(app: State<'_, AppState>) -> SecurityStatus {
    let path = security::config_path(&app.data_dir);
    match security::load_config(&path) {
        Ok(cfg) => SecurityStatus {
            locked: cfg.is_some(),
            path: path.to_string_lossy().into_owned(),
            error: None,
        },
        Err(e) => SecurityStatus {
            locked: true,
            path: path.to_string_lossy().into_owned(),
            error: Some(e),
        },
    }
}

/// Check a password against `security.json`. Never throws on a wrong password.
#[tauri::command]
pub fn unlock(app: State<'_, AppState>, password: String) -> Result<bool, String> {
    let path = security::config_path(&app.data_dir);
    match security::load_config(&path)? {
        Some(cfg) => Ok(security::verify_password(&cfg, &password)),
        None => Ok(true),
    }
}

/// Set or change the startup password. When a lock exists the current
/// password must match. The hash goes to `<app data>/security.json`.
#[tauri::command]
pub fn set_password(
    app: State<'_, AppState>,
    current: Option<String>,
    new_password: String,
) -> Result<(), String> {
    if new_password.trim().is_empty() {
        return Err("password cannot be empty".into());
    }
    let path = security::config_path(&app.data_dir);
    if let Some(cfg) = security::load_config(&path)? {
        let cur = current.unwrap_or_default();
        if !security::verify_password(&cfg, &cur) {
            return Err("current password is wrong".into());
        }
    }
    let cfg = security::create_config(&new_password);
    security::save_config(&path, &cfg)?;
    tracing::info!(path = %path.display(), "startup password saved");
    Ok(())
}

/// Remove the lock. Requires the current password when one exists.
#[tauri::command]
pub fn clear_password(app: State<'_, AppState>, current: String) -> Result<(), String> {
    let path = security::config_path(&app.data_dir);
    if let Some(cfg) = security::load_config(&path)? {
        if !security::verify_password(&cfg, &current) {
            return Err("current password is wrong".into());
        }
    }
    security::remove_config(&path)?;
    tracing::info!(path = %path.display(), "startup password removed");
    Ok(())
}

/// Overwrite and delete every downloaded file of the selected assets, then
/// delete the asset rows (downloads rows cascade). Returns the number of
/// files wiped from disk. Missing files are skipped, not counted.
pub fn secure_delete_assets(
    conn: &rusqlite::Connection,
    ids: &[i64],
) -> Result<usize, String> {
    let mut wiped = 0usize;
    for id in ids {
        let paths: Vec<String> = {
            let mut stmt = conn
                .prepare("SELECT path FROM downloads WHERE asset_id = ?1")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([id], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(|e| e.to_string())?);
            }
            out
        };
        for p in paths {
            let base = PathBuf::from(&p);
            if security::wipe_file(&base)? {
                wiped += 1;
            }
            let part = crate::download::writer::part_path(Path::new(&p));
            if security::wipe_file(&part)? {
                wiped += 1;
            }
        }
        conn.execute("DELETE FROM assets WHERE id = ?1", [id])
            .map_err(|e| e.to_string())?;
    }
    Ok(wiped)
}

/// Secure delete command. `asset_ids` are strings from the UI.
#[tauri::command]
pub fn secure_delete_selected(
    app: State<'_, AppState>,
    handle: tauri::AppHandle,
    asset_ids: Vec<String>,
) -> Result<usize, String> {
    let mut ids: Vec<i64> = Vec::new();
    for raw in &asset_ids {
        let id: i64 = raw
            .trim()
            .parse()
            .map_err(|_| format!("bad asset id: {raw}"))?;
        ids.push(id);
    }
    let wiped = {
        let conn = app
            .conn
            .lock()
            .map_err(|_| "database lock poisoned".to_string())?;
        secure_delete_assets(&conn, &ids)?
    };
    tracing::info!(assets = ids.len(), wiped, "secure delete done");
    let _ = handle.emit("downloads-changed", ());
    Ok(wiped)
}

/// Clear history: remove finished, failed and rejected download rows. Active,
/// paused and queued rows stay in the queue.
#[tauri::command]
pub fn clear_activity_log(
    app: State<'_, AppState>,
    handle: tauri::AppHandle,
) -> Result<usize, String> {
    let changed = {
        let conn = app
            .conn
            .lock()
            .map_err(|_| "database lock poisoned".to_string())?;
        conn.execute(
            "DELETE FROM downloads WHERE state IN ('done', 'failed', 'rejected')",
            [],
        )
        .map_err(|e| e.to_string())?
    };
    tracing::info!(cleared = changed, "download history cleared");
    let _ = handle.emit("downloads-changed", ());
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secure_delete_wipes_files_and_removes_asset_rows() {
        let dir = std::env::temp_dir().join(format!("zoltan-sec-del-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let conn = crate::db::open(&dir.join("zoltan.db")).unwrap();
        conn.execute(
            "INSERT INTO sites (name, family_json, platform, content_type)
             VALUES ('fsiblog', '[\"fsiblog.dog\"]', 'wp_tube', 'video')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO posts (site_id, url) VALUES (1, 'https://fsiblog.dog/a/')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO assets (post_id, kind, source_url, state)
             VALUES (1, 'video', 'https://fsiblog.dog/a.mp4', 'eligible')",
            [],
        )
        .unwrap();
        let file = dir.join("a.mp4");
        let part = crate::download::writer::part_path(&file);
        std::fs::write(&file, vec![1u8; 4096]).unwrap();
        std::fs::write(&part, vec![2u8; 128]).unwrap();
        conn.execute(
            "INSERT INTO downloads (asset_id, path, state) VALUES (1, ?1, 'done')",
            [file.to_string_lossy().to_string()],
        )
        .unwrap();

        let wiped = secure_delete_assets(&conn, &[1]).unwrap();
        assert_eq!(wiped, 2);
        assert!(!file.exists());
        assert!(!part.exists());
        let assets: i64 = conn
            .query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0))
            .unwrap();
        let downloads: i64 = conn
            .query_row("SELECT COUNT(*) FROM downloads", [], |r| r.get(0))
            .unwrap();
        assert_eq!((assets, downloads), (0, 0));

        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
