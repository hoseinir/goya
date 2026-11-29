//! Short start/stop/error sounds (non-blocking).
//! Uses macOS Tink / Pop / Basso sounds on both macOS and Windows (soft volume, identical feel).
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
    use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
    static START_WAV: &[u8] = include_bytes!("../sounds/start.wav");
    static STOP_WAV: &[u8] = include_bytes!("../sounds/stop.wav");
    static ERROR_WAV: &[u8] = include_bytes!("../sounds/error.wav");
    let data = match s {
        Sound::Start => START_WAV,
        Sound::Stop => STOP_WAV,
        Sound::Error => ERROR_WAV,
    };
    unsafe {
        // SND_MEMORY | SND_ASYNC plays directly from static &'static [u8] memory with 0ms latency
        PlaySoundW(
            data.as_ptr() as *const u16,
            std::ptr::null_mut(),
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
        );
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn play(_s: Sound) {}
