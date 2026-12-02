//! Global shortcut: keyboard keys/combos AND extra mouse buttons (Middle/Back/Forward = Mouse3/4/5).
//! macOS: CGEventTap (keyboard + other-mouse only, auto re-enables if macOS disables it).
//! Windows: rdev::grab (low-level keyboard/mouse hooks).
//!
//! Smart Mouse Push-to-Talk: when a single mouse button (e.g. Middle Mouse / Back / Forward) is
//! bound in `ptt` (Hold) mode:
//!   - Short click (< 220 ms): re-emits the native mouse click so normal behavior (e.g. opening
//!     browser links in a new tab or going Back) keeps working seamlessly!
//!   - Hold (>= 220 ms): triggers voice recording (our 300 ms audio pre-roll captures anything
//!     already spoken!) and stops on release.
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HotkeyEvent {
    Down,
    Up,
    /// Esc while recording
    Cancel,
    /// Another key was pressed while a modifier-only shortcut was held (user was typing Option+key)
    Interrupt,
}

pub const MODIFIERS: &[&str] = &[
    "ShiftLeft", "ShiftRight", "ControlLeft", "ControlRight", "Alt", "AltGr", "MetaLeft", "MetaRight", "Function",
    "CapsLock",
];

const MOUSE_HOLD_MS: u64 = 220;
/// A second "down" for a key that is still marked pressed is an auto-repeat only if it arrives
/// soon after the previous one; otherwise its key-up was lost (Ctrl+Alt+Del, Win+L, UAC prompt,
/// sleep) and it must count as a fresh press — or the shortcut would stop working until restart.
const STALE_KEY: Duration = Duration::from_millis(1200);

fn is_modifier(name: &str) -> bool {
    MODIFIERS.contains(&name)
}

fn is_single_mouse(combo: &[String]) -> bool {
    combo.len() == 1 && combo[0].starts_with("Mouse")
}

struct PendingMouse {
    name: String,
    pos: (f64, f64),
    seq: u64,
}

#[derive(Default)]
struct HkState {
    combo: Vec<String>,
    mode: String,
    pressed: HashSet<String>,
    last_seen: HashMap<String, Instant>,
    active: bool,
    capturing: bool,
    captured: Vec<String>,
    /// engine sets this so Esc is only swallowed while recording/processing
    busy: bool,
    tx: Option<Sender<HotkeyEvent>>,
    on_capture: Option<Box<dyn Fn(Vec<String>) + Send>>,
    hold_seq: u64,
    pending_mouse: Option<PendingMouse>,
}

static STATE: Lazy<Mutex<HkState>> = Lazy::new(|| Mutex::new(HkState::default()));

pub fn set_combo(combo: Vec<String>) {
    let mut s = STATE.lock();
    s.combo = combo;
    s.active = false;
    s.pending_mouse = None;
}

pub fn set_mode(mode: &str) {
    let mut s = STATE.lock();
    s.mode = mode.to_string();
    s.pending_mouse = None;
}

pub fn set_busy(b: bool) {
    STATE.lock().busy = b;
}

pub fn start_capture(cb: impl Fn(Vec<String>) + Send + 'static) {
    let mut s = STATE.lock();
    s.capturing = true;
    s.captured.clear();
    s.on_capture = Some(Box::new(cb));
}

pub fn cancel_capture() {
    let mut s = STATE.lock();
    s.capturing = false;
    s.captured.clear();
    s.on_capture = None;
}

/// Core state machine. Returns true if the event should be swallowed.
fn handle(name: String, down: bool, mouse_pos: Option<(f64, f64)>) -> bool {
    let mut s = STATE.lock();
    if s.capturing {
        if down {
            if name == "Escape" && s.captured.is_empty() {
                s.capturing = false;
                let cb = s.on_capture.take();
                drop(s);
                if let Some(cb) = cb {
                    std::thread::spawn(move || cb(vec![]));
                }
                return true;
            }
            if !s.captured.contains(&name) {
                s.captured.push(name);
            }
        } else if !s.captured.is_empty() {
            let mut c = std::mem::take(&mut s.captured);
            c.sort_by_key(|k| if is_modifier(k) { 0 } else { 1 });
            s.capturing = false;
            let cb = s.on_capture.take();
            drop(s);
            if let Some(cb) = cb {
                std::thread::spawn(move || cb(c));
            }
        }
        return true;
    }

    // Smart mouse Push-to-Talk: short click passes through, hold (>= 220ms) starts recording.
    if s.mode == "ptt" && is_single_mouse(&s.combo) && s.combo[0] == name {
        if down {
            if s.active || s.pending_mouse.is_some() {
                return true;
            }
            s.hold_seq = s.hold_seq.wrapping_add(1);
            let seq = s.hold_seq;
            let pos = mouse_pos.unwrap_or((0.0, 0.0));
            s.pending_mouse = Some(PendingMouse { name, pos, seq });
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(MOUSE_HOLD_MS));
                let mut st = STATE.lock();
                if st.pending_mouse.as_ref().map(|p| p.seq) == Some(seq) {
                    st.pending_mouse = None;
                    st.active = true;
                    if let Some(tx) = &st.tx {
                        let _ = tx.send(HotkeyEvent::Down);
                    }
                }
            });
            return true;
        } else {
            if let Some(pm) = s.pending_mouse.take() {
                // Released before MOUSE_HOLD_MS: replay a normal native mouse click!
                let btn = pm.name;
                let pos = pm.pos;
                drop(s);
                std::thread::spawn(move || platform::replay_mouse_click(&btn, pos));
                return true;
            }
            if s.active {
                s.active = false;
                if let Some(tx) = &s.tx {
                    let _ = tx.send(HotkeyEvent::Up);
                }
                return true;
            }
            return false;
        }
    }

    let send = |s: &HkState, e: HotkeyEvent| {
        if let Some(tx) = &s.tx {
            let _ = tx.send(e);
        }
    };

    if down {
        if name == "Escape" && s.busy {
            send(&s, HotkeyEvent::Cancel);
            return true;
        }
        let now = Instant::now();
        let stale = s.pressed.contains(&name)
            && s.last_seen.get(&name).is_none_or(|t| now.duration_since(*t) > STALE_KEY);
        if stale {
            s.pressed.remove(&name);
        }
        s.last_seen.insert(name.clone(), now);
        // Drop modifiers whose key-up we never saw (they are never swallowed, so the OS state is exact).
        s.pressed.retain(|k| k == &name || !is_modifier(k) || platform::still_down(k));
        let repeat = !s.pressed.insert(name.clone());
        let in_combo = s.combo.contains(&name);
        if repeat {
            return s.active && in_combo && !is_modifier(&name);
        }
        if !s.active && in_combo && !s.combo.is_empty() && s.combo.iter().all(|k| s.pressed.contains(k)) {
            s.active = true;
            send(&s, HotkeyEvent::Down);
            return !is_modifier(&name);
        }
        if s.active && !in_combo && s.combo.iter().all(|k| is_modifier(k)) && !is_modifier(&name) {
            send(&s, HotkeyEvent::Interrupt);
        }
        false
    } else {
        s.pressed.remove(&name);
        s.last_seen.remove(&name);
        if s.active && s.combo.contains(&name) {
            s.active = false;
            let mask_menu = matches!(name.as_str(), "Alt" | "AltGr" | "MetaLeft" | "MetaRight");
            send(&s, HotkeyEvent::Up);
            #[cfg(target_os = "windows")]
            if mask_menu {
                drop(s);
                platform::mask_alt_or_win_menu();
                return false;
            }
            #[cfg(not(target_os = "windows"))]
            let _ = mask_menu;
            return !is_modifier(&name);
        }
        false
    }
}

pub fn start(tx: Sender<HotkeyEvent>) {
    STATE.lock().tx = Some(tx);
    std::thread::Builder::new()
        .name("goya-hotkey".into())
        .spawn(|| loop {
            match platform::run() {
                Ok(()) => log::warn!("hotkey loop exited, restarting"),
                Err(e) => log::debug!("hotkey tap not available yet: {e}"),
            }
            std::thread::sleep(Duration::from_secs(2));
        })
        .expect("hotkey thread");
}

pub fn is_running() -> bool {
    platform::RUNNING.load(std::sync::atomic::Ordering::SeqCst)
}

#[cfg(target_os = "macos")]
mod platform {
    use super::handle;
    use core_foundation::base::TCFType;
    use core_foundation::runloop::{kCFRunLoopCommonModes, CFRunLoop};
    use core_graphics::event::{
        CGEvent, CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventType,
        CGMouseButton, EventField,
    };
    use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
    use core_graphics::geometry::CGPoint;
    use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

    pub static RUNNING: AtomicBool = AtomicBool::new(false);
    static TAP_PORT: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
    const GOYA_MAGIC: i64 = 0x474F_5941;

    extern "C" {
        fn CGEventTapEnable(tap: *mut std::ffi::c_void, enable: bool);
    }

    fn modifier_down(keycode: u16, flags: u64) -> Option<bool> {
        let bit = match keycode {
            59 => 0x0000_0001,
            62 => 0x0000_2000,
            56 => 0x0000_0002,
            60 => 0x0000_0004,
            55 => 0x0000_0008,
            54 => 0x0000_0010,
            58 => 0x0000_0020,
            61 => 0x0000_0040,
            63 => 0x0080_0000,
            57 => 0x0001_0000,
            _ => return None,
        };
        Some(flags & bit != 0)
    }

    fn mouse_name(n: i64) -> Option<String> {
        match n {
            2 => Some("Mouse3".into()),
            3 => Some("Mouse4".into()),
            4 => Some("Mouse5".into()),
            n if n > 4 => Some(format!("Mouse{}", n + 1)),
            _ => None,
        }
    }

    fn mouse_number(name: &str) -> Option<i64> {
        match name {
            "Mouse3" => Some(2),
            "Mouse4" => Some(3),
            "Mouse5" => Some(4),
            s if s.starts_with("Mouse") => s[5..].parse::<i64>().ok().map(|n| n - 1),
            _ => None,
        }
    }

    /// macOS key-up events are reliable for modifiers (flagsChanged); keep the tracked state.
    pub fn still_down(_name: &str) -> bool {
        true
    }

    pub fn replay_mouse_click(name: &str, pos: (f64, f64)) {
        let Some(num) = mouse_number(name) else { return };
        let Ok(src) = CGEventSource::new(CGEventSourceStateID::HIDSystemState) else { return };
        let pt = CGPoint::new(pos.0, pos.1);
        let Ok(down) = CGEvent::new_mouse_event(src.clone(), CGEventType::OtherMouseDown, pt, CGMouseButton::Center) else { return };
        down.set_integer_value_field(EventField::MOUSE_EVENT_BUTTON_NUMBER, num);
        down.set_integer_value_field(EventField::EVENT_SOURCE_USER_DATA, GOYA_MAGIC);
        let Ok(up) = CGEvent::new_mouse_event(src, CGEventType::OtherMouseUp, pt, CGMouseButton::Center) else { return };
        up.set_integer_value_field(EventField::MOUSE_EVENT_BUTTON_NUMBER, num);
        up.set_integer_value_field(EventField::EVENT_SOURCE_USER_DATA, GOYA_MAGIC);
        down.post(CGEventTapLocation::HID);
        std::thread::sleep(std::time::Duration::from_millis(12));
        up.post(CGEventTapLocation::HID);
    }

    pub fn run() -> Result<(), String> {
        let tap = CGEventTap::new(
            CGEventTapLocation::Session,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::Default,
            vec![
                CGEventType::KeyDown,
                CGEventType::KeyUp,
                CGEventType::FlagsChanged,
                CGEventType::OtherMouseDown,
                CGEventType::OtherMouseUp,
            ],
            |_proxy, etype, event| {
                // Pass through our own re-injected short clicks untouched
                if event.get_integer_value_field(EventField::EVENT_SOURCE_USER_DATA) == GOYA_MAGIC {
                    return None;
                }
                let mut mpos = None;
                let (name, down) = match etype {
                    CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput => {
                        let p = TAP_PORT.load(Ordering::SeqCst);
                        if !p.is_null() {
                            unsafe { CGEventTapEnable(p, true) };
                        }
                        log::warn!("event tap re-enabled");
                        return None;
                    }
                    CGEventType::KeyDown | CGEventType::KeyUp => {
                        let code = event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE) as u16;
                        (format!("{:?}", rdev::key_from_code(code)), matches!(etype, CGEventType::KeyDown))
                    }
                    CGEventType::FlagsChanged => {
                        let code = event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE) as u16;
                        let Some(down) = modifier_down(code, event.get_flags().bits()) else { return None };
                        (format!("{:?}", rdev::key_from_code(code)), down)
                    }
                    CGEventType::OtherMouseDown | CGEventType::OtherMouseUp => {
                        let n = event.get_integer_value_field(EventField::MOUSE_EVENT_BUTTON_NUMBER);
                        let Some(name) = mouse_name(n) else { return None };
                        let loc = event.location();
                        mpos = Some((loc.x, loc.y));
                        (name, matches!(etype, CGEventType::OtherMouseDown))
                    }
                    _ => return None,
                };
                if handle(name, down, mpos) {
                    event.set_type(CGEventType::Null);
                }
                None
            },
        )
        .map_err(|_| "CGEventTapCreate failed (Accessibility permission?)".to_string())?;

        unsafe {
            let src = tap.mach_port.create_runloop_source(0).map_err(|_| "runloop source")?;
            CFRunLoop::get_current().add_source(&src, kCFRunLoopCommonModes);
            TAP_PORT.store(tap.mach_port.as_concrete_TypeRef() as *mut _, Ordering::SeqCst);
            tap.enable();
            RUNNING.store(true, Ordering::SeqCst);
            log::info!("hotkey tap running");
            CFRunLoop::run_current();
        }
        RUNNING.store(false, Ordering::SeqCst);
        TAP_PORT.store(std::ptr::null_mut(), Ordering::SeqCst);
        Ok(())
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use super::handle;
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
        MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP,
        MOUSEINPUT,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetMessageW, KillTimer, SetTimer, SetWindowsHookExW,
        TranslateMessage, UnhookWindowsHookEx, HC_ACTION, HHOOK, WM_TIMER, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, MSG, MSLLHOOKSTRUCT,
        WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
        WM_SYSKEYDOWN, WM_SYSKEYUP, WM_XBUTTONDOWN, WM_XBUTTONUP,
    };

    pub static RUNNING: AtomicBool = AtomicBool::new(false);
    const GOYA_MAGIC: usize = 0x474F_5941;

    fn vk_to_name(vk: u32, scan: u32, flags: u32) -> Option<String> {
        let extended = (flags & LLKHF_EXTENDED) != 0;
        let name: &'static str = match vk {
            0x08 => "Backspace",
            0x09 => "Tab",
            0x0D => if extended { "KpReturn" } else { "Return" },
            0x10 => if scan == 0x36 { "ShiftRight" } else { "ShiftLeft" },
            0x11 => if extended { "ControlRight" } else { "ControlLeft" },
            0x12 => if extended { "AltGr" } else { "Alt" },
            0x13 => "Pause",
            0x14 => "CapsLock",
            0x1B => "Escape",
            0x20 => "Space",
            0x21 => "PageUp",
            0x22 => "PageDown",
            0x23 => "End",
            0x24 => "Home",
            0x25 => "LeftArrow",
            0x26 => "UpArrow",
            0x27 => "RightArrow",
            0x28 => "DownArrow",
            0x2C => "PrintScreen",
            0x2D => "Insert",
            0x2E => "Delete",
            0x30 => "Num0",
            0x31 => "Num1",
            0x32 => "Num2",
            0x33 => "Num3",
            0x34 => "Num4",
            0x35 => "Num5",
            0x36 => "Num6",
            0x37 => "Num7",
            0x38 => "Num8",
            0x39 => "Num9",
            0x41 => "KeyA",
            0x42 => "KeyB",
            0x43 => "KeyC",
            0x44 => "KeyD",
            0x45 => "KeyE",
            0x46 => "KeyF",
            0x47 => "KeyG",
            0x48 => "KeyH",
            0x49 => "KeyI",
            0x4A => "KeyJ",
            0x4B => "KeyK",
            0x4C => "KeyL",
            0x4D => "KeyM",
            0x4E => "KeyN",
            0x4F => "KeyO",
            0x50 => "KeyP",
            0x51 => "KeyQ",
            0x52 => "KeyR",
            0x53 => "KeyS",
            0x54 => "KeyT",
            0x55 => "KeyU",
            0x56 => "KeyV",
            0x57 => "KeyW",
            0x58 => "KeyX",
            0x59 => "KeyY",
            0x5A => "KeyZ",
            0x5B => "MetaLeft",
            0x5C => "MetaRight",
            0x5D => "Apps",
            0x60 => "Kp0",
            0x61 => "Kp1",
            0x62 => "Kp2",
            0x63 => "Kp3",
            0x64 => "Kp4",
            0x65 => "Kp5",
            0x66 => "Kp6",
            0x67 => "Kp7",
            0x68 => "Kp8",
            0x69 => "Kp9",
            0x6A => "KpMultiply",
            0x6B => "KpPlus",
            0x6D => "KpMinus",
            0x6E => "KpDecimal",
            0x6F => "KpDivide",
            0x70 => "F1",
            0x71 => "F2",
            0x72 => "F3",
            0x73 => "F4",
            0x74 => "F5",
            0x75 => "F6",
            0x76 => "F7",
            0x77 => "F8",
            0x78 => "F9",
            0x79 => "F10",
            0x7A => "F11",
            0x7B => "F12",
            0x7C => "F13",
            0x7D => "F14",
            0x7E => "F15",
            0x7F => "F16",
            0x80 => "F17",
            0x81 => "F18",
            0x82 => "F19",
            0x83 => "F20",
            0x84 => "F21",
            0x85 => "F22",
            0x86 => "F23",
            0x87 => "F24",
            0x90 => "NumLock",
            0x91 => "ScrollLock",
            0xA0 => "ShiftLeft",
            0xA1 => "ShiftRight",
            0xA2 => "ControlLeft",
            0xA3 => "ControlRight",
            0xA4 => "Alt",
            0xA5 => "AltGr",
            0xBA => "SemiColon",
            0xBB => "Equal",
            0xBC => "Comma",
            0xBD => "Minus",
            0xBE => "Dot",
            0xBF => "Slash",
            0xC0 => "BackQuote",
            0xDB => "LeftBracket",
            0xDC => "BackSlash",
            0xDD => "RightBracket",
            0xDE => "Quote",
            0xE2 => "IntlBackslash",
            _ => return None,
        };
        Some(name.to_string())
    }

    unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code == HC_ACTION as i32 {
            let msg = wparam as u32;
            let down = match msg {
                WM_KEYDOWN | WM_SYSKEYDOWN => true,
                WM_KEYUP | WM_SYSKEYUP => false,
                _ => return CallNextHookEx(null_mut(), code, wparam, lparam),
            };
            let kb = &*(lparam as *const KBDLLHOOKSTRUCT);
            if kb.dwExtraInfo == GOYA_MAGIC {
                return CallNextHookEx(null_mut(), code, wparam, lparam);
            }
            // On Persian / international Windows layouts, pressing Right Alt (AltGr) synthesizes
            // a fake Left Control event (scanCode 0x21D or extended flag). Real Left Control never has either.
            if kb.vkCode == 0xA2 && ((kb.scanCode & 0x200) != 0 || (kb.flags & LLKHF_EXTENDED) != 0) {
                return CallNextHookEx(null_mut(), code, wparam, lparam);
            }
            if let Some(name) = vk_to_name(kb.vkCode, kb.scanCode, kb.flags) {
                if handle(name, down, None) {
                    return 1;
                }
            }
        }
        CallNextHookEx(null_mut(), code, wparam, lparam)
    }

    unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code == HC_ACTION as i32 {
            let msg = wparam as u32;
            // Fast-path: ignore mouse move, wheel, left & right clicks immediately so Windows never drops the hook
            let (name, down) = match msg {
                WM_MBUTTONDOWN => (Some("Mouse3"), true),
                WM_MBUTTONUP => (Some("Mouse3"), false),
                WM_XBUTTONDOWN | WM_XBUTTONUP => {
                    let ms = &*(lparam as *const MSLLHOOKSTRUCT);
                    if ms.dwExtraInfo == GOYA_MAGIC {
                        return CallNextHookEx(null_mut(), code, wparam, lparam);
                    }
                    let xbtn = (ms.mouseData >> 16) & 0xFFFF;
                    let n = match xbtn {
                        1 => Some("Mouse4"),
                        2 => Some("Mouse5"),
                        _ => None,
                    };
                    (n, msg == WM_XBUTTONDOWN)
                }
                _ => return CallNextHookEx(null_mut(), code, wparam, lparam),
            };
            if let Some(btn_name) = name {
                let ms = &*(lparam as *const MSLLHOOKSTRUCT);
                if ms.dwExtraInfo == GOYA_MAGIC {
                    return CallNextHookEx(null_mut(), code, wparam, lparam);
                }
                if handle(btn_name.to_string(), down, Some((ms.pt.x as f64, ms.pt.y as f64))) {
                    return 1;
                }
            }
        }
        CallNextHookEx(null_mut(), code, wparam, lparam)
    }

    /// Prevents Windows from focusing the active window's Menu Bar (Alt/AltGr) or opening the
    /// Start Menu (Win) when a solo modifier key is released after dictation (AutoHotkey #MenuMaskKey).
    pub fn mask_alt_or_win_menu() {
        const VK_MENU_MASK: u16 = 0xE8; // unassigned VK
        let make = |up: bool| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_MENU_MASK,
                    wScan: 0,
                    dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                    time: 0,
                    dwExtraInfo: GOYA_MAGIC,
                },
            },
        };
        let inputs = [make(false), make(true)];
        unsafe {
            SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            );
        }
    }

    /// Physical state of a key per Windows (used to drop modifiers whose key-up we missed).
    pub fn still_down(name: &str) -> bool {
        use std::collections::HashMap;
        use std::sync::OnceLock;
        static MAP: OnceLock<HashMap<String, i32>> = OnceLock::new();
        let map = MAP.get_or_init(|| {
            let mut m = HashMap::new();
            // Walk high→low so side-specific VKs (0xA0..0xA5) win over generic ones (0x10..0x12).
            for vk in (1u32..=0xFE).rev() {
                for (scan, flags) in [(0u32, 0u32), (0x36, 0), (0, LLKHF_EXTENDED)] {
                    if let Some(n) = vk_to_name(vk, scan, flags) {
                        m.entry(n).or_insert(vk as i32);
                    }
                }
            }
            m.insert("Mouse3".into(), 0x04);
            m.insert("Mouse4".into(), 0x05);
            m.insert("Mouse5".into(), 0x06);
            m
        });
        match map.get(name) {
            Some(&vk) => unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 },
            None => true,
        }
    }

    pub fn replay_mouse_click(name: &str, _pos: (f64, f64)) {
        let (down_flag, up_flag, data) = match name {
            "Mouse3" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0u32),
            "Mouse4" => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, 1u32), // XBUTTON1
            "Mouse5" => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, 2u32), // XBUTTON2
            _ => return,
        };
        let make = |flags: u32| INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: data,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: GOYA_MAGIC,
                },
            },
        };
        let down = [make(down_flag)];
        let up = [make(up_flag)];
        unsafe {
            SendInput(1, down.as_ptr(), std::mem::size_of::<INPUT>() as i32);
        }
        std::thread::sleep(std::time::Duration::from_millis(12));
        unsafe {
            SendInput(1, up.as_ptr(), std::mem::size_of::<INPUT>() as i32);
        }
    }

    unsafe fn install() -> Result<(HHOOK, HHOOK), String> {
        let hmod = GetModuleHandleW(std::ptr::null());
        let kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), hmod, 0);
        if kb.is_null() {
            return Err("SetWindowsHookExW(WH_KEYBOARD_LL) failed".into());
        }
        let ms = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), hmod, 0);
        if ms.is_null() {
            UnhookWindowsHookEx(kb);
            return Err("SetWindowsHookExW(WH_MOUSE_LL) failed".into());
        }
        Ok((kb, ms))
    }

    /// Windows silently removes a low-level hook that once exceeded LowLevelHooksTimeout
    /// (system under load, resume from sleep) and never tells the app — the shortcut just dies.
    /// Re-installing it periodically while idle makes that self-healing.
    const REHOOK_MS: u32 = 3 * 60 * 1000;

    fn idle() -> bool {
        let s = super::STATE.lock();
        !s.active && !s.busy && !s.capturing && s.pending_mouse.is_none()
    }

    pub fn run() -> Result<(), String> {
        unsafe {
            let (mut kb_hook, mut ms_hook) = install()?;
            RUNNING.store(true, Ordering::SeqCst);
            log::info!("Windows native keyboard + mouse hooks running");
            let timer = SetTimer(null_mut(), 0, REHOOK_MS, None);

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                if msg.message == WM_TIMER && msg.hwnd.is_null() {
                    if idle() {
                        // Install the new hooks first so no key event is ever unobserved.
                        if let Ok((kb, ms)) = install() {
                            UnhookWindowsHookEx(kb_hook);
                            UnhookWindowsHookEx(ms_hook);
                            kb_hook = kb;
                            ms_hook = ms;
                        }
                    }
                    continue;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            if timer != 0 {
                KillTimer(null_mut(), timer);
            }
            UnhookWindowsHookEx(kb_hook);
            UnhookWindowsHookEx(ms_hook);
            RUNNING.store(false, Ordering::SeqCst);
        }
        Ok(())
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod platform {
    use super::handle;
    use rdev::{Button, Event, EventType};
    use std::sync::atomic::{AtomicBool, Ordering};

    pub static RUNNING: AtomicBool = AtomicBool::new(false);
    static REPLAYING: AtomicBool = AtomicBool::new(false);

    fn mouse_name(b: Button) -> Option<String> {
        match b {
            Button::Middle => Some("Mouse3".into()),
            Button::Unknown(1) => Some("Mouse4".into()),
            Button::Unknown(2) => Some("Mouse5".into()),
            _ => None,
        }
    }

    pub fn still_down(_name: &str) -> bool {
        true
    }

    pub fn replay_mouse_click(name: &str, _pos: (f64, f64)) {
        let btn = match name {
            "Mouse3" => Button::Middle,
            "Mouse4" => Button::Unknown(1),
            "Mouse5" => Button::Unknown(2),
            _ => return,
        };
        REPLAYING.store(true, Ordering::SeqCst);
        let _ = rdev::simulate(&EventType::ButtonPress(btn));
        std::thread::sleep(std::time::Duration::from_millis(12));
        let _ = rdev::simulate(&EventType::ButtonRelease(btn));
        std::thread::sleep(std::time::Duration::from_millis(25));
        REPLAYING.store(false, Ordering::SeqCst);
    }

    pub fn run() -> Result<(), String> {
        RUNNING.store(true, Ordering::SeqCst);
        let r = rdev::grab(|ev: Event| {
            if REPLAYING.load(Ordering::SeqCst) {
                return Some(ev);
            }
            let (name, down) = match ev.event_type {
                EventType::KeyPress(k) => (format!("{k:?}"), true),
                EventType::KeyRelease(k) => (format!("{k:?}"), false),
                EventType::ButtonPress(b) => match mouse_name(b) {
                    Some(n) => (n, true),
                    None => return Some(ev),
                },
                EventType::ButtonRelease(b) => match mouse_name(b) {
                    Some(n) => (n, false),
                    None => return Some(ev),
                },
                _ => return Some(ev),
            };
            if handle(name, down, None) {
                None
            } else {
                Some(ev)
            }
        });
        RUNNING.store(false, Ordering::SeqCst);
        r.map_err(|e| format!("{e:?}"))
    }
}
