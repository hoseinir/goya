//! Floating pill overlay at the bottom-center of the active screen.
//! On macOS, converts the Tauri window to a non-activating NSPanel at ScreenSaver level
//! with full_screen_auxiliary + can_join_all_spaces so it always floats above full-screen
//! Spaces and every monitor without stealing focus.
#[cfg(not(target_os = "windows"))]
use tauri::LogicalPosition;
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition};

#[cfg(target_os = "macos")]
tauri_nspanel::tauri_panel! {
    panel!(PillPanel {
        config: {
            can_become_key_window: false,
            can_become_main_window: false,
            is_floating_panel: true
        }
    })
}

#[cfg(target_os = "macos")]
fn configure_panel(panel: &tauri_nspanel::PanelHandle<tauri::Wry>) {
    use tauri_nspanel::{CollectionBehavior, PanelLevel, StyleMask};
    panel.set_level(PanelLevel::ScreenSaver.value());
    panel.set_floating_panel(true);
    panel.set_hides_on_deactivate(false);
    panel.set_ignores_mouse_events(true);
    panel.set_has_shadow(false);
    panel.set_opaque(false);
    let _ = panel.add_style_mask(StyleMask::empty().nonactivating_panel().into());
    panel.set_collection_behavior(
        CollectionBehavior::new()
            .can_join_all_spaces()
            .full_screen_auxiliary()
            .ignores_cycle()
            .into(),
    );
}

#[cfg(target_os = "windows")]
fn configure_win32_overlay(win: &tauri::WebviewWindow) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, HWND_TOPMOST,
        SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    };
    if let Ok(raw) = win.hwnd() {
        let hwnd = raw.0 as HWND;
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let want = ex
                | (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_TOPMOST) as isize;
            if want != ex {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, want);
            }
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }
}

pub fn init(app: &AppHandle) {
    let Some(win) = app.get_webview_window("pill") else {
        return;
    };
    #[cfg(target_os = "macos")]
    {
        use tauri_nspanel::WebviewWindowExt;
        if let Ok(panel) = win.to_panel::<PillPanel>() {
            configure_panel(&panel);
            panel.hide();
        }
    }
    #[cfg(target_os = "windows")]
    {
        let _ = win.set_ignore_cursor_events(true);
        configure_win32_overlay(&win);
        let _ = win.hide();
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = win.set_ignore_cursor_events(true);
        let _ = win.hide();
    }
    position_bottom_center(app);
}

fn active_monitor(app: &AppHandle) -> Option<tauri::Monitor> {
    // Prefer the monitor that currently contains the mouse cursor (works across multi-monitor + fullscreen Spaces)
    if let (Ok(cursor), Ok(monitors)) = (app.cursor_position(), app.available_monitors()) {
        for m in monitors {
            let p = m.position();
            let s = m.size();
            let x0 = p.x as f64;
            let y0 = p.y as f64;
            let x1 = x0 + s.width as f64;
            let y1 = y0 + s.height as f64;
            if cursor.x >= x0 && cursor.x < x1 && cursor.y >= y0 && cursor.y < y1 {
                return Some(m);
            }
        }
    }
    app.primary_monitor().ok().flatten()
}

pub fn position_bottom_center(app: &AppHandle) {
    let Some(win) = app.get_webview_window("pill") else {
        return;
    };
    if let Some(m) = active_monitor(app) {
        let scale = m.scale_factor();
        let m_pos = m.position();
        let m_size = m.size();
        let pill_w = 440.0;
        let pill_h = 116.0;
        #[cfg(target_os = "windows")]
        {
            // Physical coordinates avoid mixed-DPI offsets on multi-monitor Windows setups.
            let pw = (pill_w * scale).round() as i32;
            let ph = (pill_h * scale).round() as i32;
            let margin = (54.0 * scale).round() as i32;
            let x = m_pos.x + (m_size.width as i32 - pw) / 2;
            let y = m_pos.y + m_size.height as i32 - ph - margin;
            let _ = win.set_position(tauri::Position::Physical(PhysicalPosition::new(x, y)));
        }
        #[cfg(not(target_os = "windows"))]
        {
            let x = m_pos.x as f64 / scale + (m_size.width as f64 / scale - pill_w) / 2.0;
            let y = m_pos.y as f64 / scale + (m_size.height as f64 / scale) - pill_h - 54.0;
            let _ = win.set_position(tauri::Position::Logical(LogicalPosition::new(x, y)));
        }
    } else {
        let _ = win.set_position(tauri::Position::Physical(PhysicalPosition::new(600, 800)));
    }
}

pub fn show(app: &AppHandle) {
    let app_clone = app.clone();
    let _ = app.run_on_main_thread(move || {
        position_bottom_center(&app_clone);
        #[cfg(target_os = "macos")]
        {
            use tauri_nspanel::ManagerExt;
            if let Ok(panel) = app_clone.get_webview_panel("pill") {
                // Re-apply behavior/level before ordering front so macOS attaches the panel
                // to the currently active full-screen Space as well.
                configure_panel(&panel);
                panel.order_front_regardless();
                return;
            }
        }
        #[cfg(target_os = "windows")]
        {
            use windows_sys::Win32::Foundation::HWND;
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                SetWindowPos, ShowWindow, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
                SWP_SHOWWINDOW, SW_SHOWNOACTIVATE,
            };
            if let Some(win) = app_clone.get_webview_window("pill") {
                configure_win32_overlay(&win);
                if let Ok(raw) = win.hwnd() {
                    let hwnd = raw.0 as HWND;
                    unsafe {
                        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                        SetWindowPos(
                            hwnd,
                            HWND_TOPMOST,
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                        );
                    }
                    return;
                }
                let _ = win.show();
            }
            return;
        }
        #[cfg(not(target_os = "windows"))]
        if let Some(win) = app_clone.get_webview_window("pill") {
            let _ = win.show();
        }
    });
}

pub fn hide(app: &AppHandle) {
    let app_clone = app.clone();
    let _ = app.run_on_main_thread(move || {
        #[cfg(target_os = "macos")]
        {
            use tauri_nspanel::ManagerExt;
            if let Ok(panel) = app_clone.get_webview_panel("pill") {
                panel.hide();
                return;
            }
        }
        if let Some(win) = app_clone.get_webview_window("pill") {
            #[cfg(target_os = "windows")]
            {
                use windows_sys::Win32::Foundation::HWND;
                use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
                if let Ok(raw) = win.hwnd() {
                    unsafe {
                        ShowWindow(raw.0 as HWND, SW_HIDE);
                    }
                }
            }
            let _ = win.hide();
        }
    });
}

pub fn emit_state(app: &AppHandle, state: &str, detail: Option<&str>) {
    let _ = app.emit(
        "pill-state",
        serde_json::json!({
            "state": state,
            "detail": detail.unwrap_or(""),
        }),
    );
}

/// Error state; `saved` = the audio was kept and can be retried (tray menu / history).
pub fn emit_error(app: &AppHandle, msg: &str, saved: bool) {
    let _ = app.emit(
        "pill-state",
        serde_json::json!({ "state": "error", "detail": msg, "saved": saved }),
    );
}

/// Done state; `copied` = text is on the clipboard, not pasted.
pub fn emit_done(app: &AppHandle, secs_label: &str, copied: bool) {
    let _ = app.emit(
        "pill-state",
        serde_json::json!({ "state": "done", "detail": secs_label, "copied": copied }),
    );
}

pub fn emit_meter(app: &AppHandle, level: f32, secs: f32) {
    // Only the pill needs the 40 fps meter; broadcasting woke the hidden settings webview too.
    let _ = app.emit_to(
        "pill",
        "pill-meter",
        serde_json::json!({
            "level": level,
            "secs": secs,
        }),
    );
}
