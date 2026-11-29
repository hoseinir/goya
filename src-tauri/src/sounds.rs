//! Short start/stop/error sounds (non-blocking).
#[derive(Clone, Copy)]
pub enum Sound {
    Start,
    Stop,
    Error,
}

#[cfg(target_os = "macos")]
pub fn play(s: Sound) {
    let file = match s {
        Sound::Start => "/System/Library/Sounds/Tink.aiff",
        Sound::Stop => "/System/Library/Sounds/Pop.aiff",
        Sound::Error => "/System/Library/Sounds/Basso.aiff",
    };
    let _ = std::process::Command::new("/usr/bin/afplay").args(["-v", "0.35", file]).spawn();
}

#[cfg(target_os = "windows")]
pub fn play(s: Sound) {
    use windows_sys::Win32::System::Diagnostics::Debug::MessageBeep;
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONASTERISK, MB_ICONHAND, MB_OK};
    let kind = match s {
        Sound::Start => MB_ICONASTERISK,
        Sound::Stop => MB_OK,
        Sound::Error => MB_ICONHAND,
    };
    std::thread::spawn(move || unsafe {
        MessageBeep(kind);
    });
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn play(_s: Sound) {}
