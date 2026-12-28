//! What Mapsmith remembers between runs.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

#[derive(Default)]
pub struct Settings {
    pub recent: Vec<String>,
    pub save_to: Option<PathBuf>,
    /// Folders shown on top, for each folder that's been open.
    pub layers: HashMap<String, Vec<PathBuf>>,
    pub detail: f32,
    pub textures: usize,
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
            layers: j["layers"].as_object().into_iter().flatten().map(|(k, v)| (k.clone(), v.as_array().into_iter().flatten().filter_map(|p| p.as_str().map(PathBuf::from)).collect())).collect(),
            detail: j["detail"].as_f64().unwrap_or(1.0).clamp(0.2, 5.0) as f32,
            textures: j["textures"].as_u64().filter(|n| [256, 512, 1024, 4096].contains(n)).unwrap_or(1024) as usize,
        }
    }
    /// Forgetting is no reason to interrupt anyone, so failures are ignored.
    pub fn save(&self) {
        if let Some(f) = folder() {
            let _ = fs::create_dir_all(&f);
            let _ = fs::write(f.join("settings.json"), json!({ "recent": self.recent, "save_to": self.save_to, "layers": self.layers, "detail": self.detail, "textures": self.textures }).to_string());
        }
    }
    pub fn opened(&mut self, path: String) {
        self.recent.retain(|p| *p != path);
        self.recent.insert(0, path);
        self.recent.truncate(6);
        self.save();
    }
}
