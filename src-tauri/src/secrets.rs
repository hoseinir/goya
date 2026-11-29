//! API keys storage:
//! - When compiled with admin-locked keys (`admin_keys.json` or `GOYA_LOCK_KEYS=1`), keys are
//!   obfuscated at compile time inside the binary and CANNOT be viewed or modified from the UI
//!   or OS Credential Manager/Keychain.
//! - Otherwise (admin/unlocked mode), keys live in macOS Keychain / Windows Credential Manager
//!   via `keyring` and are cached in memory after first read.
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use std::collections::HashMap;

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/embedded_keys.rs"));
}

const SERVICE: &str = "com.goya.app";
static CACHE: Lazy<Mutex<HashMap<String, Option<String>>>> = Lazy::new(|| Mutex::new(HashMap::new()));

pub fn is_locked() -> bool {
    embedded::KEYS_LOCKED
}

pub fn default_provider() -> &'static str {
    embedded::DEFAULT_PROVIDER
}

pub fn is_configured(name: &str) -> bool {
    get(name).is_some()
}

pub fn get(name: &str) -> Option<String> {
    if is_locked() {
        return embedded::get_embedded(name);
    }
    if let Some(v) = CACHE.lock().get(name) {
        return v.clone();
    }
    let v = keyring::Entry::new(SERVICE, name)
        .ok()
        .and_then(|e| e.get_password().ok())
        .filter(|s| !s.is_empty())
        .or_else(|| embedded::get_embedded(name));
    CACHE.lock().insert(name.to_string(), v.clone());
    v
}

pub fn set(name: &str, value: &str) -> anyhow::Result<()> {
    if is_locked() {
        anyhow::bail!("تغییر کلید API توسط ادمین قفل شده است");
    }
    let entry = keyring::Entry::new(SERVICE, name)?;
    let value = value.trim();
    if value.is_empty() {
        let _ = entry.delete_credential();
        CACHE.lock().insert(name.to_string(), None);
    } else {
        entry.set_password(value)?;
        CACHE.lock().insert(name.to_string(), Some(value.to_string()));
    }
    Ok(())
}

/// Masked preview for the UI, e.g. "sk-…a1b2". Hidden completely when locked by admin.
pub fn preview(name: &str) -> Option<String> {
    if is_locked() {
        return None;
    }
    get(name).map(|k| {
        let tail: String = k.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
        let head: String = k.chars().take(5).collect();
        format!("{head}…{tail}")
    })
}
