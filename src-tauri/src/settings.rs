//! User settings (no secrets here — API keys live in the OS keychain, see secrets.rs).
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct NetworkSettings {
    /// "auto" | "direct" | "system" | "manual"
    pub mode: String,
    /// e.g. socks5://127.0.0.1:10808 or http://127.0.0.1:10809 (only for "manual")
    pub proxy_url: String,
}

impl Default for NetworkSettings {
    fn default() -> Self {
        Self { mode: "auto".into(), proxy_url: String::new() }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Settings {
    /// Key names (rdev Debug names) or "Mouse4"/"Mouse5". e.g. ["AltGr"], ["ControlLeft","Space"]
    pub shortcut: Vec<String>,
    /// "hybrid" (short tap = toggle, hold = push-to-talk) | "ptt" | "toggle"
    pub mode: String,
    /// "openai" | "openrouter" | "local"
    pub provider: String,
    pub openai_model: String,
    pub openrouter_model: String,
    /// "transcription" (STT endpoint) | "chat" (audio-input LLM such as Gemini)
    pub openrouter_kind: String,
    pub language: String,
    /// Words you say often, one per line or comma separated.
    pub vocabulary: String,
    /// "latin" | "persian"
    pub digits: String,
    /// Insert RLM when Persian text starts with a Latin word.
    pub fix_rtl: bool,
    pub auto_paste: bool,
    pub sounds: bool,
    pub mic_device: Option<String>,
    /// Keep the microphone stream open for zero-latency start (macOS shows the orange dot).
    pub mic_always_on: bool,
    pub cleanup_enabled: bool,
    /// "openai" | "openrouter"
    pub cleanup_provider: String,
    pub cleanup_model: String,
    pub network: NetworkSettings,
    pub fallback_offline: bool,
    pub local_model: String,
    pub autostart: bool,
    pub onboarded: bool,
    /// UI language: "fa" | "en"
    pub ui_lang: String,
    /// Visual theme: "glass-indigo" | "midnight-blue" | "frost-white" | "emerald-dark" | "rose-dark" | "amber-dark"
    pub theme: String,
}

impl Default for Settings {
    fn default() -> Self {
        let def_prov = crate::secrets::default_provider().to_string();
        let cleanup_prov = if def_prov == "openrouter" { "openrouter" } else { "openai" };
        let cleanup_mod = if cleanup_prov == "openrouter" {
            "google/gemini-3.5-flash-lite"
        } else {
            "gpt-4.1-nano"
        };
        Self {
            shortcut: vec!["AltGr".into()],
            mode: "ptt".into(),
            provider: def_prov,
            openai_model: "gpt-transcribe".into(),
            openrouter_model: "google/gemini-3.8-flash".into(),
            openrouter_kind: "chat".into(),
            language: "fa".into(),
            vocabulary: "ChatGPT, Claude, Cursor, CapCut, بلو وایب".into(),
            digits: "latin".into(),
            fix_rtl: true,
            auto_paste: true,
            sounds: true,
            mic_device: None,
            mic_always_on: true,
            cleanup_enabled: false,
            cleanup_provider: cleanup_prov.into(),
            cleanup_model: cleanup_mod.into(),
            network: NetworkSettings::default(),
            fallback_offline: true,
            local_model: "large-v3-turbo".into(),
            autostart: false,
            onboarded: false,
            ui_lang: "fa".into(),
            theme: "glass-indigo".into(),
        }
    }
}

pub struct SettingsStore {
    path: PathBuf,
    inner: RwLock<Settings>,
}

impl SettingsStore {
    pub fn load(dir: PathBuf) -> Self {
        let path = dir.join("settings.json");
        let mut inner: Settings = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        // Migrate retired OpenRouter models (e.g. google/gemini-2.5-flash was removed by OpenRouter)
        let mut migrated = false;
        if inner.openrouter_model == "google/gemini-2.5-flash" {
            inner.openrouter_model = "google/gemini-3.8-flash".into();
            inner.openrouter_kind = "chat".into();
            migrated = true;
        }
        // If API keys are admin-locked and saved provider has no embedded key, switch to configured provider.
        if crate::secrets::is_locked()
            && inner.provider != "local"
            && !crate::secrets::is_configured(&inner.provider)
        {
            inner.provider = crate::secrets::default_provider().into();
            migrated = true;
        }
        if crate::secrets::is_locked() && !crate::secrets::is_configured(&inner.cleanup_provider) {
            inner.cleanup_provider = crate::secrets::default_provider().into();
            if inner.cleanup_provider == "openrouter" && !inner.cleanup_model.contains('/') {
                inner.cleanup_model = "google/gemini-3.5-flash-lite".into();
            }
            migrated = true;
        }
        let store = Self { path, inner: RwLock::new(inner.clone()) };
        if migrated {
            let _ = store.set(inner);
        }
        store
    }

    pub fn get(&self) -> Settings {
        self.inner.read().clone()
    }

    pub fn set(&self, s: Settings) -> anyhow::Result<()> {
        if let Some(p) = self.path.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::write(&self.path, serde_json::to_string_pretty(&s)?)?;
        *self.inner.write() = s;
        Ok(())
    }
}
