use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use xfer_core::protocol::{Command, Reply};

use crate::bridge::Bridge;
use crate::launch;
use crate::store::Store;
use crate::update::{self, AppInfo, UpdateOffer};

async fn blocking<T, F>(work: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn xfer_request(
    app: AppHandle,
    bridge: State<'_, Arc<Bridge>>,
    cmd: Command,
) -> Result<Reply, String> {
    if matches!(
        cmd,
        Command::Hello { .. } | Command::Subscribe | Command::Shutdown
    ) {
        return Err("The window cannot send this command".to_owned());
    }
    let first_list = matches!(cmd, Command::ListJobs);
    let bridge = Arc::clone(&bridge);
    let reply = blocking(move || bridge.request(&cmd)).await?;
    if first_list {
        launch::release(&app);
    }
    Ok(reply)
}

#[tauri::command]
pub async fn pick_folder(app: AppHandle) -> Result<Option<String>, String> {
    blocking(move || {
        let picked = app.dialog().file().blocking_pick_folder();
        picked
            .map(|path| {
                path.into_path()
                    .map(|path| path.to_string_lossy().into_owned())
                    .map_err(|e| e.to_string())
            })
            .transpose()
    })
    .await
}

#[tauri::command]
pub fn recent_destinations(store: State<'_, Store>) -> Vec<String> {
    store.recent()
}

#[tauri::command]
pub fn remember_destination(store: State<'_, Store>, path: String) -> Result<(), String> {
    store.remember(&path)
}

#[derive(Serialize)]
pub struct HookView {
    name: String,
    installed: bool,
    detail: String,
}

#[tauri::command]
pub async fn integration_status(bridge: State<'_, Arc<Bridge>>) -> Result<Vec<HookView>, String> {
    let bridge = Arc::clone(&bridge);
    blocking(move || {
        Ok(xfer_integrate::status(bridge.xfer_exe())
            .into_iter()
            .map(|hook| HookView {
                name: hook.name,
                installed: hook.installed,
                detail: hook.detail,
            })
            .collect())
    })
    .await
}

#[tauri::command]
pub async fn integration_install(bridge: State<'_, Arc<Bridge>>) -> Result<(), String> {
    let bridge = Arc::clone(&bridge);
    blocking(move || xfer_integrate::install(bridge.xfer_exe()).map_err(|e| e.to_string())).await
}

#[tauri::command]
pub async fn integration_uninstall() -> Result<(), String> {
    blocking(|| xfer_integrate::uninstall().map_err(|e| e.to_string())).await
}

#[tauri::command]
pub fn app_info(app: AppHandle) -> AppInfo {
    update::info(&app)
}

#[tauri::command]
pub fn set_update_track(app: AppHandle, track: String) -> Result<(), String> {
    update::set_track(&app, &track)
}

#[tauri::command]
pub async fn update_check(app: AppHandle) -> Result<Option<UpdateOffer>, String> {
    update::check(&app).await
}

#[tauri::command]
pub async fn update_install(app: AppHandle) -> Result<(), String> {
    update::install(&app).await
}
