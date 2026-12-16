mod db;
mod error;
mod logging;
mod registry;
mod sidecar;

use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            logging::init(&data_dir)?;
            tracing::info!(version = env!("CARGO_PKG_VERSION"), "zoltan boot");

            db::init(&data_dir)?;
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

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
