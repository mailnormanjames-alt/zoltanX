mod db;
mod error;
mod registry;
mod sidecar;

use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            db::init(&data_dir)?;
            let registry_path = registry::ensure_in(&data_dir)?;
            let _sites = registry::load(&registry_path)?;

            // Probe sidecars on boot. Missing ones keep the download UI blocked.
            let sidecars = sidecar::probe();
            app.manage(sidecars);

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
