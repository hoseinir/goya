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
use std::collections::HashSet;
use std::sync::mpsc::Sender;
use std::time::Duration;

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
                if let Some(cb) = s.on_capture.take() {
                    cb(vec![]);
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
            if let Some(cb) = s.on_capture.take() {
                cb(c);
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
        if s.active && !in_combo && s.combo.iter().all(|k| is_modifier(k)) {
            send(&s, HotkeyEvent::Interrupt);
        }
        false
    } else {
        s.pressed.remove(&name);
        if s.active && s.combo.contains(&name) {
            s.active = false;
            send(&s, HotkeyEvent::Up);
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
    use rdev::{Button, Event, EventType};
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
        MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
    };

    pub static RUNNING: AtomicBool = AtomicBool::new(false);
    const GOYA_MAGIC: usize = 0x474F_5941;

    fn mouse_name(b: Button) -> Option<String> {
        match b {
            Button::Middle => Some("Mouse3".into()),
            Button::Unknown(1) => Some("Mouse4".into()),
            Button::Unknown(2) => Some("Mouse5".into()),
            _ => None,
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

    pub fn run() -> Result<(), String> {
        // Prevent rdev from calling ToUnicodeEx on every keypress (which corrupts dead keys / Persian IME on Windows)
        rdev::set_get_key_unicode(false);
        RUNNING.store(true, Ordering::SeqCst);
        let r = rdev::grab(|ev: Event| {
            // Pass through our own replayed short clicks and simulated Ctrl+V untouched
            if ev.extra_data == GOYA_MAGIC {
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
