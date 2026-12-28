//! What Mapsmith remembers between runs.

use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;

#[derive(Default)]
pub struct Settings {
    pub recent: Vec<String>,
    pub save_to: Option<PathBuf>,
}

/// Mapsmith's own folder on this PC.
pub fn folder() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share")))?;
    Some(base.join("Mapsmith"))
}

impl Settings {
    pub fn load() -> Self {
        let j: Value = folder().and_then(|f| fs::read(f.join("settings.json")).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
        Settings {
            recent: j["recent"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).take(6).collect(),
            save_to: j["save_to"].as_str().map(PathBuf::from),
        }
    }
    /// Forgetting is no reason to interrupt anyone, so failures are ignored.
    pub fn save(&self) {
        if let Some(f) = folder() {
            let _ = fs::create_dir_all(&f);
            let _ = fs::write(f.join("settings.json"), json!({ "recent": self.recent, "save_to": self.save_to }).to_string());
        }
    }
    pub fn opened(&mut self, path: String) {
        self.recent.retain(|p| *p != path);
        self.recent.insert(0, path);
        self.recent.truncate(6);
        self.save();
    }
}
