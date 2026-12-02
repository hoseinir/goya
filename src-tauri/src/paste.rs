//! Clipboard + simulated paste (Cmd+V / Ctrl+V).
//! On macOS we post Cmd+V directly to the frontmost application's PID (instead of global HID)
//! so global hotkey apps like Raycast Clipboard History never intercept it.
pub fn set_clipboard(text: &str) -> Result<(), String> {
    let mut last_err = String::new();
    for attempt in 0..5 {
        match arboard::Clipboard::new().and_then(|mut cb| cb.set_text(text.to_string())) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = e.to_string();
                if attempt < 4 {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
            }
        }
    }
    Err(last_err)
}

#[cfg(target_os = "macos")]
fn frontmost_pid() -> Option<i32> {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};
    unsafe {
        let cls = AnyClass::get(c"NSWorkspace")?;
        let ws: *mut AnyObject = msg_send![cls, sharedWorkspace];
        if ws.is_null() {
            return None;
        }
        let app: *mut AnyObject = msg_send![ws, frontmostApplication];
        if app.is_null() {
            return None;
        }
        let pid: i32 = msg_send![app, processIdentifier];
        (pid > 0).then_some(pid)
    }
}

#[cfg(target_os = "macos")]
pub fn paste() -> Result<(), String> {
    use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation};
    use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
    const KEY_V: u16 = 9; // physical V key; Cmd layer works with Persian layouts too
    let src = CGEventSource::new(CGEventSourceStateID::Private).map_err(|_| "event source")?;
    let down = CGEvent::new_keyboard_event(src.clone(), KEY_V, true).map_err(|_| "key down")?;
    down.set_flags(CGEventFlags::CGEventFlagCommand);
    let up = CGEvent::new_keyboard_event(src, KEY_V, false).map_err(|_| "key up")?;
    up.set_flags(CGEventFlags::CGEventFlagCommand);
    if let Some(pid) = frontmost_pid() {
        down.post_to_pid(pid);
        std::thread::sleep(std::time::Duration::from_millis(8));
        up.post_to_pid(pid);
    } else {
        down.post(CGEventTapLocation::HID);
        std::thread::sleep(std::time::Duration::from_millis(8));
        up.post(CGEventTapLocation::HID);
    }
    Ok(())
}

#[cfg(target_os = "windows")]
pub fn paste() -> Result<(), String> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
        MAPVK_VK_TO_VSC, VK_CONTROL, VK_V,
    };
    const GOYA_MAGIC: usize = 0x474F_5941;
    let ctrl_scan = unsafe { MapVirtualKeyW(VK_CONTROL as u32, MAPVK_VK_TO_VSC) as u16 };
    let v_scan = unsafe { MapVirtualKeyW(VK_V as u32, MAPVK_VK_TO_VSC) as u16 };
    let make = |vk: u16, scan: u16, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: GOYA_MAGIC,
            },
        },
    };
    let down = [
        make(VK_CONTROL, ctrl_scan, false),
        make(VK_V, v_scan, false),
    ];
    let up = [
        make(VK_V, v_scan, true),
        make(VK_CONTROL, ctrl_scan, true),
    ];
    let sz = std::mem::size_of::<INPUT>() as i32;
    let sent1 = unsafe { SendInput(down.len() as u32, down.as_ptr(), sz) };
    std::thread::sleep(std::time::Duration::from_millis(18));
    let sent2 = unsafe { SendInput(up.len() as u32, up.as_ptr(), sz) };
    if sent1 != down.len() as u32 || sent2 != up.len() as u32 {
        return Err("SendInput failed for Ctrl+V".into());
    }
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn paste() -> Result<(), String> {
    Err("auto-paste not supported on this platform".into())
}
