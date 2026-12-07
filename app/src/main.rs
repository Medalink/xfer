#![windows_subsystem = "windows"]

mod bridge;
mod commands;
mod launch;
mod notify;
mod store;
mod tray;
mod update;

use std::sync::Arc;

use tauri::{Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use xfer_core::paths::data_dir;

use crate::bridge::Bridge;

fn main() -> tauri::Result<()> {
    let data = data_dir()?;
    let app_exe = std::env::current_exe()?;
    let xfer_exe = app_exe.with_file_name(format!("xfer{}", std::env::consts::EXE_SUFFIX));
    let launch = launch::Launch::default();
    launch.hold(launch::opened_from(
        std::env::args_os(),
        &std::env::current_dir()?,
    ));

    let context = tauri::generate_context!();
    let mut builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, cwd| {
            launch::forward(app, args, &cwd);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init());
    if fleet_updater::is_active(context.config()) {
        builder = builder.plugin(tauri_plugin_updater::Builder::new().build());
    }
    builder
        .manage(store::Store::load(&data))
        .manage(Arc::new(Bridge::new(xfer_exe)))
        .manage(launch)
        .manage(tray::Tooltip::default())
        .manage(update::Offered::default())
        .invoke_handler(tauri::generate_handler![
            commands::xfer_request,
            commands::pick_folder,
            commands::recent_destinations,
            commands::remember_destination,
            commands::integration_status,
            commands::integration_install,
            commands::integration_uninstall,
            commands::app_info,
            commands::set_update_track,
            commands::update_check,
            commands::update_install,
        ])
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event
                && window.app_handle().state::<Arc<Bridge>>().has_unfinished()
            {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .setup(move |app| {
            let window = WebviewWindowBuilder::new(app, "main", WebviewUrl::default())
                .title("xfer")
                .inner_size(1000.0, 700.0)
                .min_inner_size(720.0, 480.0);
            #[cfg(not(target_os = "macos"))]
            let window = window.data_directory(data.join("webview"));
            window.build()?;
            tray::build(app)?;
            bridge::spawn_events(app.handle().clone());
            Ok(())
        })
        .run(context)
}
