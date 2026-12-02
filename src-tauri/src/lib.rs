mod audio;
mod engine;
mod history;
mod hotkey;
mod local;
mod net;
mod normalize;
mod overlay;
mod paste;
mod providers;
mod secrets;
mod settings;
mod sounds;
mod vad;

use std::sync::atomic::Ordering;
use std::sync::mpsc::channel;
use std::sync::Arc;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tauri_plugin_autostart::ManagerExt as AutostartExt;

use crate::audio::Recorder;
use crate::engine::{CompareResult, CompareTarget, Engine};
use crate::history::{Entry, History};
use crate::local::LocalModel;
use crate::net::{Net, Route};
use crate::providers::ModelInfo;
use crate::settings::{Settings, SettingsStore};

struct AppState {
    engine: Arc<Engine>,
}

fn show_settings(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("settings") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
}

#[tauri::command]
fn get_settings(st: State<AppState>) -> Settings {
    st.engine.settings.get()
}

#[tauri::command]
fn save_settings(app: AppHandle, st: State<AppState>, settings: Settings) -> Result<(), String> {
    let prev = st.engine.settings.get();
    st.engine.settings.set(settings.clone()).map_err(|e| e.to_string())?;
    hotkey::set_combo(settings.shortcut.clone());
    hotkey::set_mode(&settings.mode);

    if prev.ui_lang != settings.ui_lang || prev.theme != settings.theme {
        let _ = app.emit(
            "ui-prefs",
            serde_json::json!({
                "ui_lang": settings.ui_lang,
                "theme": settings.theme,
            }),
        );
    }

    if prev.mic_device != settings.mic_device || prev.mic_always_on != settings.mic_always_on {
        st.engine.recorder.set_device(settings.mic_device.clone());
        if settings.mic_always_on {
            let rec = st.engine.recorder.clone();
            std::thread::spawn(move || {
                let _ = rec.ensure_open();
            });
        } else if !st.engine.recorder.is_recording() {
            st.engine.recorder.close();
        }
    }

    if prev.autostart != settings.autostart {
        let mgr = app.autolaunch();
        let res = if settings.autostart { mgr.enable() } else { mgr.disable() };
        if let Err(e) = res {
            log::warn!("autostart toggle failed: {e}");
        }
        #[cfg(target_os = "macos")]
        if settings.autostart {
            heal_macos_launch_agent();
        }
    }

    Ok(())
}

#[tauri::command]
fn get_api_key_previews() -> serde_json::Value {
    serde_json::json!({
        "locked": secrets::is_locked(),
        "openai": secrets::preview("openai"),
        "openrouter": secrets::preview("openrouter"),
        "openai_configured": secrets::is_configured("openai"),
        "openrouter_configured": secrets::is_configured("openrouter"),
    })
}

#[tauri::command]
fn set_api_key(provider: String, key: String) -> Result<Option<String>, String> {
    if secrets::is_locked() {
        return Err("تغییر کلید API توسط ادمین قفل شده است".into());
    }
    if provider != "openai" && provider != "openrouter" {
        return Err("provider نامعتبر".into());
    }
    secrets::set(&provider, &key).map_err(|e| e.to_string())?;
    Ok(secrets::preview(&provider))
}

#[tauri::command]
async fn list_microphones(st: State<'_, AppState>) -> Result<Vec<String>, String> {
    // Run on the dedicated permanent audio thread so WASAPI COM stays on one STA apartment and detects hot-plugged mics
    let rec = st.engine.recorder.clone();
    tokio::task::spawn_blocking(move || rec.list_devices())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn ensure_mic_open(st: State<'_, AppState>) -> Result<bool, String> {
    let s = st.engine.settings.get();
    if !s.mic_always_on {
        return Ok(false);
    }
    let rec = st.engine.recorder.clone();
    tokio::task::spawn_blocking(move || {
        rec.set_device(s.mic_device);
        rec.ensure_open().is_ok()
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn get_mic_level(st: State<AppState>) -> serde_json::Value {
    serde_json::json!({
        "level": st.engine.recorder.level(),
        "open": st.engine.recorder.is_open(),
        "callbacks": st.engine.recorder.callbacks(),
    })
}

#[tauri::command]
fn start_shortcut_capture(app: AppHandle) {
    hotkey::start_capture(move |combo| {
        let _ = app.emit("shortcut-captured", combo);
    });
}

#[tauri::command]
fn cancel_shortcut_capture() {
    hotkey::cancel_capture();
}

#[tauri::command]
async fn list_models(st: State<'_, AppState>, provider: String) -> Result<Vec<ModelInfo>, String> {
    let s = st.engine.settings.get();
    providers::list_models(&st.engine.net, &s, &provider)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn list_local_models(st: State<AppState>) -> Vec<LocalModel> {
    local::list_models(&st.engine.data_dir)
}

#[tauri::command]
fn local_engine_status(app: AppHandle, st: State<AppState>) -> serde_json::Value {
    let bin = local::find_whisper_cli(&app, &st.engine.data_dir);
    serde_json::json!({
        "has_binary": bin.is_some(),
        "binary_path": bin.map(|p| p.display().to_string()),
    })
}

#[tauri::command]
async fn download_local_model(app: AppHandle, st: State<'_, AppState>, id: String) -> Result<(), String> {
    let s = st.engine.settings.get();
    st.engine.download_cancel.store(false, Ordering::SeqCst);
    local::download_model(
        app,
        &st.engine.net,
        &s,
        &st.engine.data_dir,
        &id,
        st.engine.download_cancel.clone(),
    )
    .await
}

#[tauri::command]
fn cancel_local_download(st: State<AppState>) {
    st.engine.download_cancel.store(true, Ordering::SeqCst);
}

#[tauri::command]
fn delete_local_model(st: State<AppState>, id: String) -> Result<(), String> {
    local::delete_model(&st.engine.data_dir, &id)
}

#[tauri::command]
async fn test_network(st: State<'_, AppState>) -> Result<Vec<serde_json::Value>, String> {
    let s = st.engine.settings.get();
    Ok(st.engine.net.test_all(&s).await)
}

#[tauri::command]
fn detect_proxies() -> Vec<Route> {
    net::detect_local_proxies()
}

#[tauri::command]
fn get_history(st: State<AppState>) -> Vec<Entry> {
    st.engine.history.list()
}

#[tauri::command]
fn clear_history(st: State<AppState>) {
    st.engine.history.clear();
    st.engine.clear_failed_audio();
}

#[tauri::command]
fn retry_history_entry(st: State<AppState>, id: u64) -> Result<(), String> {
    st.engine.retry_entry(id)
}

#[tauri::command]
fn copy_text(text: String) -> Result<(), String> {
    paste::set_clipboard(&text)
}

#[tauri::command]
fn has_last_audio(st: State<AppState>) -> bool {
    st.engine.last_audio.lock().is_some()
}

#[tauri::command]
async fn compare_start_record(st: State<'_, AppState>) -> Result<(), String> {
    let s = st.engine.settings.get();
    let rec = st.engine.recorder.clone();
    tokio::task::spawn_blocking(move || {
        rec.set_device(s.mic_device);
        rec.start()
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn compare_stop_record(st: State<'_, AppState>) -> Result<f32, String> {
    let s = st.engine.settings.get();
    let rec = st.engine.recorder.clone();
    let samples = tokio::task::spawn_blocking(move || {
        let samples = rec.stop();
        if !s.mic_always_on {
            rec.close();
        }
        samples
    })
    .await
    .map_err(|e| e.to_string())?;
    let trimmed = vad::trim_silence(&samples);
    if trimmed.samples.len() < (audio::TARGET_RATE as usize / 5) {
        return Err("صدایی ضبط نشد".into());
    }
    let secs = trimmed.samples.len() as f32 / audio::TARGET_RATE as f32;
    *st.engine.last_audio.lock() = Some(trimmed.samples);
    Ok(secs)
}

#[tauri::command]
async fn compare_run(st: State<'_, AppState>, targets: Vec<CompareTarget>) -> Result<Vec<CompareResult>, String> {
    st.engine.compare(targets).await
}

#[tauri::command]
fn get_status(st: State<AppState>) -> serde_json::Value {
    let s = st.engine.settings.get();
    serde_json::json!({
        "hotkey_running": hotkey::is_running(),
        "active_route": st.engine.net.active_route_label(&s),
        "platform": std::env::consts::OS,
    })
}

#[cfg(target_os = "macos")]
fn mic_auth_status_raw() -> isize {
    use objc2::runtime::AnyClass;
    use objc2::msg_send;
    use objc2_foundation::NSString;
    unsafe {
        let Some(cls) = AnyClass::get(c"AVCaptureDevice") else {
            return 0;
        };
        let media = NSString::from_str("soun");
        msg_send![cls, authorizationStatusForMediaType: &*media]
    }
}

#[tauri::command]
fn check_mic_permission() -> String {
    #[cfg(target_os = "macos")]
    {
        match mic_auth_status_raw() {
            3 => "authorized".into(),
            2 => "denied".into(),
            1 => "restricted".into(),
            _ => "not_determined".into(),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        "authorized".into()
    }
}

#[tauri::command]
fn request_mic_permission(app: AppHandle, st: State<AppState>) -> Result<String, String> {
    #[cfg(target_os = "macos")]
    {
        let status = mic_auth_status_raw();
        if status == 3 {
            if st.engine.settings.get().mic_always_on {
                let rec = st.engine.recorder.clone();
                std::thread::spawn(move || {
                    let _ = rec.ensure_open();
                });
            }
            return Ok("authorized".into());
        }
        if status == 0 {
            use block2::RcBlock;
            use objc2::runtime::{AnyClass, Bool};
            use objc2::msg_send;
            use objc2_foundation::NSString;
            let rec = st.engine.recorder.clone();
            let always_on = st.engine.settings.get().mic_always_on;
            let app_c = app.clone();
            let handler = RcBlock::new(move |granted: Bool| {
                let _ = app_c.emit("perms-changed", granted.as_bool());
                if granted.as_bool() && always_on {
                    let r = rec.clone();
                    std::thread::spawn(move || {
                        let _ = r.ensure_open();
                    });
                }
            });
            unsafe {
                if let Some(cls) = AnyClass::get(c"AVCaptureDevice") {
                    let media = NSString::from_str("soun");
                    let _: () = msg_send![cls, requestAccessForMediaType: &*media, completionHandler: &*handler];
                    return Ok("requested".into());
                }
            }
        }
        // Denied or restricted: macOS won't show the popup again, so open System Settings directly
        let _ = std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")
            .spawn();
        Ok("opened_settings".into())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, st);
        Ok("authorized".into())
    }
}

#[cfg(target_os = "macos")]
fn heal_macos_launch_agent() {
    let Ok(home) = std::env::var("HOME") else {
        return;
    };
    let plist = std::path::PathBuf::from(home).join("Library/LaunchAgents/Goya.plist");
    if !plist.exists() {
        return;
    }
    // Prefer /Applications/Goya.app if present, otherwise locate the current .app bundle
    let app_bundle = if std::path::Path::new("/Applications/Goya.app").exists() {
        "/Applications/Goya.app".to_string()
    } else if let Ok(exe) = std::env::current_exe() {
        // .../Goya.app/Contents/MacOS/goya -> .../Goya.app
        exe.parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("app"))
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "/Applications/Goya.app".into())
    } else {
        "/Applications/Goya.app".into()
    };

    // Launching via `/usr/bin/open -g -a <bundle>` with AssociatedBundleIdentifiers guarantees
    // macOS launches the installed /Applications/Goya.app through LaunchServices with stable TCC permissions.
    let desired = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>Goya</string>
  <key>AssociatedBundleIdentifiers</key>
  <array>
    <string>com.goya.app</string>
  </array>
  <key>ProgramArguments</key>
  <array>
    <string>/usr/bin/open</string>
    <string>-g</string>
    <string>-a</string>
    <string>{app_bundle}</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
</dict>
</plist>
"#
    );
    if std::fs::read_to_string(&plist).ok().as_deref() != Some(&desired) {
        if let Err(e) = std::fs::write(&plist, desired) {
            log::warn!("failed to heal LaunchAgent plist: {e}");
        } else {
            log::info!("healed LaunchAgent plist to launch {app_bundle}");
        }
    }
}

struct FileLogger(parking_lot::Mutex<std::fs::File>);
impl log::Log for FileLogger {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Info && m.target().starts_with("goya")
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            use std::io::Write;
            let ts = chrono::Local::now().format("%H:%M:%S");
            if let Ok(mut f) = self.0.try_lock().ok_or(()) {
                let _ = writeln!(f, "[{ts} {}] {}", r.level(), r.args());
            }
        }
    }
    fn flush(&self) {}
}

fn init_file_logger(data_dir: &std::path::Path) {
    if let Ok(f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(data_dir.join("goya.log"))
    {
        let _ = log::set_logger(Box::leak(Box::new(FileLogger(parking_lot::Mutex::new(f)))));
        log::set_max_level(log::LevelFilter::Info);
    }
}

pub fn run() {
    secrets::harden();
    #[allow(unused_mut)]
    let mut builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_settings(app);
        }))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ));

    #[cfg(target_os = "macos")]
    {
        builder = builder
            .plugin(tauri_nspanel::init())
            .plugin(tauri_plugin_macos_permissions::init());
    }

    builder
        .setup(|app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            let data_dir = app
                .path()
                .app_data_dir()
                .unwrap_or_else(|_| std::env::temp_dir().join("goya"));
            let _ = std::fs::create_dir_all(&data_dir);
            init_file_logger(&data_dir);
            log::info!("=== Goya started ===");
            #[cfg(target_os = "macos")]
            heal_macos_launch_agent();

            let settings_store = Arc::new(SettingsStore::load(data_dir.clone()));
            let history = Arc::new(History::load(data_dir.clone()));
            let net = Arc::new(Net::default());
            let recorder = Arc::new(Recorder::new());

            let initial = settings_store.get();
            hotkey::set_combo(initial.shortcut.clone());
            hotkey::set_mode(&initial.mode);
            recorder.set_device(initial.mic_device.clone());
            #[cfg(target_os = "macos")]
            let mic_ok = mic_auth_status_raw() == 3;
            #[cfg(not(target_os = "macos"))]
            let mic_ok = true;
            if initial.mic_always_on && mic_ok {
                let rec = recorder.clone();
                std::thread::spawn(move || {
                    let _ = rec.ensure_open();
                });
            }

            let engine = Engine::new(
                app.handle().clone(),
                data_dir,
                settings_store,
                history,
                net,
                recorder,
            );

            // Manage AppState BEFORE starting hooks, tray, or showing any window so WebView2
            // invoke("get_settings") can never race ahead of state registration on Windows.
            app.manage(AppState { engine: engine.clone() });

            let (tx, rx) = channel();
            hotkey::start(tx);
            engine.spawn_hotkey_loop(rx);

            overlay::init(app.handle());

            // Tray icon + menu
            let open_item = MenuItem::with_id(app, "open", "تنظیمات گویا…", true, None::<&str>)?;
            let retry_item = MenuItem::with_id(app, "retry", "تلاش دوباره برای آخرین ضبط ناموفق", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "خروج", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open_item, &retry_item, &quit_item])?;

            #[cfg(target_os = "macos")]
            let tray_img = tauri::image::Image::from_bytes(include_bytes!("../icons/tray.png"))?;
            #[cfg(not(target_os = "macos"))]
            let tray_img = tauri::image::Image::from_bytes(include_bytes!("../icons/32x32.png"))?;
            #[allow(unused_mut)]
            let mut tray_builder = TrayIconBuilder::with_id("main")
                .icon(tray_img)
                .tooltip("گویا — تایپ صوتی فارسی")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, ev| match ev.id().as_ref() {
                    "open" => show_settings(app),
                    "retry" => {
                        if let Some(st) = app.try_state::<AppState>() {
                            let eng = st.engine.clone();
                            match eng.last_failed_id() {
                                Some(id) => {
                                    if let Err(e) = eng.retry_entry(id) {
                                        log::warn!("tray retry: {e}");
                                    }
                                }
                                None => log::info!("tray retry: nothing to retry"),
                            }
                        }
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, ev| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = ev
                    {
                        show_settings(tray.app_handle());
                    }
                });
            #[cfg(target_os = "macos")]
            {
                tray_builder = tray_builder.icon_as_template(true);
            }
            let _tray = tray_builder.build(app)?;

            // Hide settings window on close instead of quitting
            if let Some(win) = app.get_webview_window("settings") {
                let win_c = win.clone();
                let settings_c = engine.settings.clone();
                win.on_window_event(move |ev| {
                    if let WindowEvent::CloseRequested { api, .. } = ev {
                        api.prevent_close();
                        let _ = win_c.hide();
                        let mut cur = settings_c.get();
                        if !cur.onboarded {
                            cur.onboarded = true;
                            let _ = settings_c.set(cur);
                        }
                    }
                });
                // Show settings window on first launch (or until keys are ready in unlocked builds)
                let missing_keys = !secrets::is_locked()
                    && secrets::get("openai").is_none()
                    && secrets::get("openrouter").is_none();
                if !initial.onboarded || missing_keys {
                    let _ = win.show();
                    let _ = win.set_focus();
                }
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_settings,
            save_settings,
            get_api_key_previews,
            set_api_key,
            list_microphones,
            ensure_mic_open,
            get_mic_level,
            start_shortcut_capture,
            cancel_shortcut_capture,
            list_models,
            list_local_models,
            local_engine_status,
            download_local_model,
            cancel_local_download,
            delete_local_model,
            test_network,
            detect_proxies,
            get_history,
            clear_history,
            retry_history_entry,
            copy_text,
            has_last_audio,
            compare_start_record,
            compare_stop_record,
            compare_run,
            get_status,
            check_mic_permission,
            request_mic_permission,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Goya");
}
