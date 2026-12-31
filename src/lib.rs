mod app;
mod capture;
mod constants;
#[allow(dead_code)] // used by the crawl command in Phase 1
mod crawl;
mod db;
mod download;
mod error;
mod logging;
mod registry;
mod resolve;
mod security;
mod sidecar;

use std::sync::Mutex;

use tauri::{Emitter, Manager};

use app::state::AppState;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            logging::init(&data_dir)?;
            tracing::info!(version = env!("CARGO_PKG_VERSION"), "zoltan boot");

            let conn = db::init(&data_dir)?;
            // Step 4.7: active rows with a .part return to paused on restart.
            let paused = db::downloads::pause_active(&conn)?;
            if paused > 0 {
                tracing::info!(paused, "active downloads set to paused on boot");
            }
            let registry_path = registry::ensure_in(&data_dir)?;
            let registry_store = registry::RegistryStore::load(&registry_path)?;
            tracing::info!(
                sites = registry_store.len(),
                path = %registry_path.display(),
                "registry loaded"
            );

            // Probe sidecars on boot. Missing ones keep the download UI blocked.
            let sidecars = sidecar::probe();
            tracing::info!(
                yt_dlp = ?sidecars.yt_dlp,
                ffmpeg = ?sidecars.ffmpeg,
                "sidecars probed"
            );
            app.manage(Mutex::new(sidecars));

            let http = crawl::http::Http::new()?;
            app.manage(AppState {
                conn: Mutex::new(conn),
                registry: Mutex::new(registry_store),
                data_dir,
                http,
                cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                posters: Mutex::new(std::collections::HashMap::new()),
                resolve_cache: Mutex::new(resolve::cache::ResolveCache::default()),
                post_details: Mutex::new(std::collections::HashMap::new()),
                limiter: std::sync::Arc::new(download::DownloadLimiter::new()),
                download_ctl: Mutex::new(std::collections::HashMap::new()),
                capture_cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                yt_check: Mutex::new(app::state::YtCheck::default()),
            });

            // Step 9.1/9.3: recover queued downloads and watch low-disk pauses.
            app::media::recover_queue(app.handle().clone());
            app::media::spawn_space_watcher(app.handle().clone());

            // Step 8.3: launch-time yt-dlp version check, off the UI thread.
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let st = handle.state::<AppState>();
                match sidecar::fetch_latest_yt_dlp(&st.http).await {
                    Ok(latest) => {
                        if let Ok(mut c) = st.yt_check.lock() {
                            c.latest = Some(latest.clone());
                            c.error = None;
                            c.checked = true;
                        }
                        tracing::info!(%latest, "yt-dlp latest version checked at launch");
                    }
                    Err(e) => {
                        if let Ok(mut c) = st.yt_check.lock() {
                            c.error = Some(e.to_string());
                            c.checked = true;
                        }
                        tracing::warn!(error = %e, "yt-dlp launch version check failed");
                    }
                }
                let _ = handle.emit("yt-check-done", ());
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app::commands::list_sites,
            app::commands::crawl_site,
            app::commands::cancel_crawl,
            app::commands::crawl_resume_info,
            app::commands::list_posts,
            app::commands::get_poster,
            app::commands::create_download,
            app::commands::get_download,
            app::commands::list_downloads,
            app::commands::set_download_state,
            app::commands::update_download_progress,
            app::commands::delete_download,
            app::media::sidecar_status,
            app::media::check_yt_dlp_update,
            app::media::update_yt_dlp,
            app::media::resolve_post,
            app::media::get_image,
            app::media::start_download,
            app::media::pause_download,
            app::media::cancel_download,
            app::media::resume_download,
            app::media::cleanup_parts,
            app::capture_cmds::open_capture_window,
            app::capture_cmds::capture_page,
            app::capture_cmds::cancel_capture,
            app::capture_cmds::export_capture_cookies,
            app::capture_cmds::intercept_video_url,
            app::gallery_cmds::capture_gallery,
            app::gallery_cmds::start_gallery_download,
            app::registry_cmds::get_registry,
            app::registry_cmds::reload_registry,
            app::registry_cmds::save_registry,
            app::security_cmds::security_status,
            app::security_cmds::unlock,
            app::security_cmds::set_password,
            app::security_cmds::clear_password,
            app::security_cmds::secure_delete_selected,
            app::security_cmds::clear_activity_log,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
