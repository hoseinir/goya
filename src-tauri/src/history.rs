//! Local-only history of the last 50 transcripts (JSON in the app data folder).
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

const MAX: usize = 50;

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Timings {
    pub audio_secs: f32,
    pub trim_secs: f32,
    pub stop_ms: u64,
    pub encode_ms: u64,
    pub request_ms: u64,
    pub model_ms: Option<u64>,
    pub cleanup_ms: u64,
    pub paste_ms: u64,
    /// key released → text pasted
    pub total_ms: u64,
    pub bytes: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Entry {
    pub id: u64,
    pub ts: String,
    pub text: String,
    pub raw: String,
    pub provider: String,
    pub model: String,
    pub route: String,
    pub cost_usd: Option<f64>,
    pub fallback: bool,
    /// Set when transcription failed; the audio is kept in `failed/<id>.wav` for retry.
    pub error: Option<String>,
    pub timings: Timings,
}

pub struct History {
    path: PathBuf,
    items: Mutex<Vec<Entry>>,
}

impl History {
    pub fn load(dir: PathBuf) -> Self {
        let path = dir.join("history.json");
        let items = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        Self { path, items: Mutex::new(items) }
    }

    pub fn add(&self, e: Entry) {
        let mut items = self.items.lock();
        items.insert(0, e);
        items.truncate(MAX);
        self.save(&items);
    }

    /// Mutates one entry in place (by id) and persists.
    pub fn update(&self, id: u64, f: impl FnOnce(&mut Entry)) {
        let mut items = self.items.lock();
        if let Some(e) = items.iter_mut().find(|e| e.id == id) {
            f(e);
        }
        self.save(&items);
    }

    /// Replaces an entry (e.g. a failed one after a successful retry), keeping its position.
    pub fn replace(&self, id: u64, entry: Entry) {
        let mut items = self.items.lock();
        match items.iter().position(|e| e.id == id) {
            Some(i) => items[i] = entry,
            None => items.insert(0, entry),
        }
        items.truncate(MAX);
        self.save(&items);
    }

    fn save(&self, items: &[Entry]) {
        let _ = std::fs::write(&self.path, serde_json::to_string(items).unwrap_or_default());
    }

    pub fn list(&self) -> Vec<Entry> {
        self.items.lock().clone()
    }

    pub fn clear(&self) {
        self.items.lock().clear();
        let _ = std::fs::remove_file(&self.path);
    }
}
