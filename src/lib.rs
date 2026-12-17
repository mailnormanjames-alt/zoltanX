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
mod sidecar;

use std::sync::Mutex;

use tauri::Manager;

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
            let sites = registry::load(&registry_path)?;
            tracing::info!(sites = sites.len(), "registry loaded");

            // Probe sidecars on boot. Missing ones keep the download UI blocked.
            let sidecars = sidecar::probe();
            tracing::info!(
                yt_dlp = ?sidecars.yt_dlp,
                ffmpeg = ?sidecars.ffmpeg,
                "sidecars probed"
            );
            app.manage(sidecars);

            let http = crawl::http::Http::new()?;
            app.manage(AppState {
                conn: Mutex::new(conn),
                sites,
                data_dir,
                http,
                cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                posters: Mutex::new(std::collections::HashMap::new()),
                resolve_cache: Mutex::new(resolve::cache::ResolveCache::default()),
                post_details: Mutex::new(std::collections::HashMap::new()),
                limiter: std::sync::Arc::new(download::DownloadLimiter::new()),
                download_ctl: Mutex::new(std::collections::HashMap::new()),
                capture_cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app::commands::list_sites,
            app::commands::crawl_site,
            app::commands::cancel_crawl,
            app::commands::list_posts,
            app::commands::get_poster,
            app::commands::create_download,
            app::commands::get_download,
            app::commands::list_downloads,
            app::commands::set_download_state,
            app::commands::update_download_progress,
            app::commands::delete_download,
            app::media::sidecar_status,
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
            app::gallery_cmds::capture_gallery,
            app::gallery_cmds::start_gallery_download,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
