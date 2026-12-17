//! Phase 8.1: registry edit and hot reload commands.

use serde::Serialize;
use tauri::{Emitter, State};

use crate::app::state::AppState;
use crate::registry::RegistryStore;

#[derive(Debug, Clone, Serialize)]
pub struct RegistryView {
    pub path: String,
    pub text: String,
    pub sites: Vec<String>,
    pub last_error: Option<String>,
    pub reloads: usize,
}

fn view(store: &RegistryStore) -> RegistryView {
    let mut sites: Vec<String> = store
        .sites()
        .values()
        .filter(|s| s.enabled)
        .map(|s| s.name.clone())
        .collect();
    sites.sort();
    RegistryView {
        path: store.path().to_string_lossy().into_owned(),
        text: store.read_raw(),
        sites,
        last_error: store.last_error().map(str::to_string),
        reloads: store.reloads(),
    }
}

/// Current registry file text and validation state. Also hot-reloads when the
/// file mtime changed on disk.
#[tauri::command]
pub fn get_registry(app: State<'_, AppState>) -> RegistryView {
    app.refresh_registry();
    let store = app.registry.lock().unwrap_or_else(|e| e.into_inner());
    view(&store)
}

/// Force a re-read of the registry file. A bad edit keeps the previous sites
/// and reports `last_error`.
#[tauri::command]
pub fn reload_registry(app: State<'_, AppState>, handle: tauri::AppHandle) -> RegistryView {
    let v = {
        let mut store = app.registry.lock().unwrap_or_else(|e| e.into_inner());
        let outcome = store.force_reload();
        match outcome {
            crate::registry::ReloadOutcome::Failed(e) => {
                tracing::warn!(error = %e, "registry reload failed; keeping previous sites");
            }
            _ => {}
        }
        view(&store)
    };
    let _ = handle.emit("registry-changed", &v);
    v
}

/// Validate, write and hot switch the registry text. Bad text is refused and
/// the file is not touched.
#[tauri::command]
pub fn save_registry(
    app: State<'_, AppState>,
    handle: tauri::AppHandle,
    text: String,
) -> Result<RegistryView, String> {
    let v = {
        let mut store = app.registry.lock().unwrap_or_else(|e| e.into_inner());
        store.save_text(&text).map_err(|e| e.to_string())?;
        view(&store)
    };
    tracing::info!(sites = v.sites.len(), path = %v.path, "registry saved and reloaded");
    let _ = handle.emit("registry-changed", &v);
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_lists_sorted_enabled_sites() {
        let dir = std::env::temp_dir().join(format!("zoltan-reg-view-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = crate::registry::ensure_in(&dir).unwrap();
        let store = RegistryStore::load(&path).unwrap();
        let v = view(&store);
        assert_eq!(v.sites, ["dropmms", "fsiblog", "sexsagar", "videmms"]);
        assert!(v.path.ends_with("sites.toml"));
        assert!(v.text.contains("[[site]]"));
        assert_eq!(v.last_error, None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
