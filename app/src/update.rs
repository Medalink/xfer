use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fleet_updater::{Track, UpdaterConfig};
use serde::Serialize;
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::Update;
use xfer_core::client::Client;
use xfer_core::paths::lock;
use xfer_core::protocol::Command;

use crate::bridge::Bridge;
use crate::store::Store;

const BASE_ENV: &str = "XFER_UPDATE_BASE";
const DAEMON_EXIT_WAIT: Duration = Duration::from_secs(10);

/// The update the last check found, kept for `update_install`.
#[derive(Default)]
pub struct Offered(Mutex<Option<Update>>);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    version: String,
    track: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateOffer {
    version: String,
    notes: String,
}

fn config() -> UpdaterConfig {
    UpdaterConfig {
        base_env: BASE_ENV,
        feed_base: "https://github.com/Medalink/xfer/releases".to_owned(),
        beta_channel: "beta-channel".to_owned(),
        notes_drop_prefixes: &["Install:", "Commit:", "Beta of ", "Promoted from "],
    }
}

fn track(app: &AppHandle) -> Track {
    let saved = app.state::<Store>().track();
    Track::resolve(saved.as_deref(), &fleet_updater::version(app))
}

pub fn info(app: &AppHandle) -> AppInfo {
    AppInfo {
        version: fleet_updater::version(app).to_string(),
        track: track(app).key(),
    }
}

pub fn set_track(app: &AppHandle, key: &str) -> Result<(), String> {
    Track::parse(key).ok_or_else(|| format!("unknown update track \"{key}\""))?;
    app.state::<Store>().set_track(key)
}

fn can_verify(app: &AppHandle) -> bool {
    app.config()
        .plugins
        .0
        .get("updater")
        .and_then(|updater| updater.get("pubkey"))
        .and_then(serde_json::Value::as_str)
        .is_some_and(|key| !key.trim().is_empty())
}

/// The newer build on the chosen track, or nothing: placeholder `0.0.0-dev` builds and builds without a signing key
/// never reach the feed, so a development run neither fails nor nags.
pub async fn check(app: &AppHandle) -> Result<Option<UpdateOffer>, String> {
    let version = fleet_updater::version(app);
    if !fleet_updater::enabled(&version, BASE_ENV) || !can_verify(app) {
        return Ok(None);
    }
    let found = fleet_updater::check(app, &config(), track(app), &version).await?;
    let offer = found.update.as_ref().map(|update| UpdateOffer {
        version: update.version.clone(),
        notes: found.notes.clone(),
    });
    *lock(&app.state::<Offered>().0) = found.update;
    Ok(offer)
}

/// Stops the daemon so the installer can replace `xfer` too, installs, and restarts the app, which starts the
/// daemon again and resumes every job.
pub async fn install(app: &AppHandle) -> Result<(), String> {
    let update = lock(&app.state::<Offered>().0)
        .take()
        .ok_or_else(|| "There is no update to install".to_owned())?;
    let bridge = Arc::clone(&app.state::<Arc<Bridge>>());
    bridge.halt();
    tauri::async_runtime::spawn_blocking(stop_daemon)
        .await
        .map_err(|e| e.to_string())?;
    match update.download_and_install(|_, _| {}, || {}).await {
        Ok(()) => app.restart(),
        Err(err) => {
            bridge.resume();
            *lock(&app.state::<Offered>().0) = Some(update);
            Err(err.to_string())
        }
    }
}

fn stop_daemon() {
    let Ok(mut client) = Client::connect() else {
        return;
    };
    let _ = client.request(Command::Shutdown);
    drop(client);
    let started = Instant::now();
    while started.elapsed() < DAEMON_EXIT_WAIT && Client::connect().is_ok() {
        std::thread::sleep(Duration::from_millis(100));
    }
}
