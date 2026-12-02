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

/// Overwrites a secret buffer in a way the optimizer cannot elide.
pub(crate) fn wipe(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// True when a debugger / injector is attached — the embedded key is then never decrypted.
/// Only active in release builds so development and `cargo test` keep working.
pub(crate) fn hostile_environment() -> bool {
    #[cfg(debug_assertions)]
    {
        false
    }
    #[cfg(not(debug_assertions))]
    {
        platform_hostile()
    }
}

#[cfg(all(not(debug_assertions), target_os = "macos"))]
fn platform_hostile() -> bool {
    for var in ["DYLD_INSERT_LIBRARIES", "DYLD_LIBRARY_PATH", "DYLD_FRAMEWORK_PATH"] {
        if std::env::var_os(var).is_some() {
            return true;
        }
    }
    // struct kinfo_proc (648 bytes on 64-bit): kp_proc.p_flag is an i32 at offset 32; P_TRACED = 0x800.
    const P_FLAG_OFFSET: usize = 32;
    const P_TRACED: i32 = 0x0000_0800;
    unsafe {
        let mut info = [0u8; 1024];
        let mut size = info.len();
        let mut mib = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_PID, libc::getpid()];
        let rc = libc::sysctl(
            mib.as_mut_ptr(),
            4,
            info.as_mut_ptr() as *mut libc::c_void,
            &mut size,
            std::ptr::null_mut(),
            0,
        );
        if rc != 0 || size < P_FLAG_OFFSET + 4 {
            return true;
        }
        let flag = i32::from_ne_bytes(info[P_FLAG_OFFSET..P_FLAG_OFFSET + 4].try_into().unwrap());
        flag & P_TRACED != 0
    }
}

#[cfg(all(not(debug_assertions), windows))]
fn platform_hostile() -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::{CheckRemoteDebuggerPresent, IsDebuggerPresent};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    unsafe {
        if IsDebuggerPresent() != 0 {
            return true;
        }
        let mut remote = 0;
        CheckRemoteDebuggerPresent(GetCurrentProcess(), &mut remote) != 0 && remote != 0
    }
}

#[cfg(all(not(debug_assertions), not(any(target_os = "macos", windows))))]
fn platform_hostile() -> bool {
    false
}

/// Called once at startup: on macOS release builds with embedded keys, refuse debugger attachment.
pub fn harden() {
    #[cfg(all(not(debug_assertions), target_os = "macos"))]
    if is_locked() {
        unsafe {
            libc::ptrace(libc::PT_DENY_ATTACH, 0, std::ptr::null_mut(), 0);
        }
    }
}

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

#[cfg(test)]
mod tests {
    /// Round-trips the sealed key against admin_keys.json without ever printing it.
    #[test]
    fn embedded_key_round_trips() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/admin_keys.json");
        let Ok(raw) = std::fs::read_to_string(path) else { return };
        let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
        for name in ["openai", "openrouter"] {
            let want = v.get(format!("{name}_api_key")).and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
            let got = super::embedded::get_embedded(name).unwrap_or_default();
            assert!(want == got, "embedded {name} key does not round-trip");
        }
    }
}
