use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use xfer_core::paths::lock;

const RECENT_LIMIT: usize = 8;

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    recent: Vec<String>,
    track: Option<String>,
}

/// What the app itself remembers, in `app.json` beside the daemon's journal.
pub struct Store {
    path: PathBuf,
    saved: Mutex<Saved>,
}

impl Store {
    pub fn load(dir: &std::path::Path) -> Store {
        let path = dir.join("app.json");
        let saved = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Store {
            path,
            saved: Mutex::new(saved),
        }
    }

    pub fn recent(&self) -> Vec<String> {
        lock(&self.saved).recent.clone()
    }

    pub fn remember(&self, destination: &str) -> Result<(), String> {
        let mut saved = lock(&self.saved);
        saved.recent.retain(|entry| entry != destination);
        saved.recent.insert(0, destination.to_owned());
        saved.recent.truncate(RECENT_LIMIT);
        self.write(&saved)
    }

    pub fn track(&self) -> Option<String> {
        lock(&self.saved).track.clone()
    }

    pub fn set_track(&self, track: &str) -> Result<(), String> {
        let mut saved = lock(&self.saved);
        saved.track = Some(track.to_owned());
        self.write(&saved)
    }

    fn write(&self, saved: &Saved) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(saved).map_err(|e| e.to_string())?;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let part = self.path.with_extension("json.part");
        std::fs::write(&part, bytes).map_err(|e| e.to_string())?;
        std::fs::rename(&part, &self.path).map_err(|e| e.to_string())
    }
}
