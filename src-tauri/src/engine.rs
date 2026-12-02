//! Core dictation engine: coordinates hotkey events, audio recording, VAD + FLAC encoding,
//! provider transcription (+ offline fallback), optional LLM cleanup, Persian normalization,
//! clipboard + auto-paste, history, timings, and the Compare page.
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

use crate::audio::{self, Recorder};
use crate::history::{Entry, History, Timings};
use crate::hotkey::{self, HotkeyEvent};
use crate::local;
use crate::net::Net;
use crate::normalize;
use crate::overlay;
use crate::paste;
use crate::providers::{self, Audio, ProviderError};
use crate::settings::SettingsStore;
use crate::sounds::{self, Sound};
use crate::vad;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    Idle,
    Recording,
    Processing,
}

#[derive(Deserialize, Clone, Debug)]
pub struct CompareTarget {
    pub provider: String,
    pub model: String,
    pub kind: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct CompareResult {
    pub provider: String,
    pub model: String,
    pub text: String,
    pub ms: u64,
    pub model_ms: Option<u64>,
    pub cost_usd: Option<f64>,
    pub route: String,
    pub error: Option<String>,
}

pub struct Engine {
    pub app: AppHandle,
    pub data_dir: PathBuf,
    pub settings: Arc<SettingsStore>,
    pub history: Arc<History>,
    pub net: Arc<Net>,
    pub recorder: Arc<Recorder>,
    phase: Mutex<Phase>,
    press_started: Mutex<Option<Instant>>,
    toggle_latched: AtomicBool,
    job_seq: AtomicU64,
    cancelled_seq: AtomicU64,
    pill_seq: AtomicU64,
    /// Last recorded trimmed 16kHz audio so the user can re-run it on the Compare page.
    pub last_audio: Mutex<Option<Vec<f32>>>,
    pub download_cancel: Arc<AtomicBool>,
}

impl Engine {
    pub fn new(
        app: AppHandle,
        data_dir: PathBuf,
        settings: Arc<SettingsStore>,
        history: Arc<History>,
        net: Arc<Net>,
        recorder: Arc<Recorder>,
    ) -> Arc<Self> {
        Arc::new(Self {
            app,
            data_dir,
            settings,
            history,
            net,
            recorder,
            phase: Mutex::new(Phase::Idle),
            press_started: Mutex::new(None),
            toggle_latched: AtomicBool::new(false),
            job_seq: AtomicU64::new(0),
            cancelled_seq: AtomicU64::new(0),
            pill_seq: AtomicU64::new(0),
            last_audio: Mutex::new(None),
            download_cancel: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn spawn_hotkey_loop(self: &Arc<Self>, rx: Receiver<HotkeyEvent>) {
        let eng = self.clone();
        std::thread::Builder::new()
            .name("goya-engine".into())
            .spawn(move || {
                while let Ok(ev) = rx.recv() {
                    eng.on_hotkey(ev);
                }
            })
            .expect("engine thread");
    }

    fn on_hotkey(self: &Arc<Self>, ev: HotkeyEvent) {
        let s = self.settings.get();
        let mode = s.mode.as_str();
        let phase = *self.phase.lock();

        match ev {
            HotkeyEvent::Cancel => {
                if phase != Phase::Idle {
                    self.cancel_active();
                }
            }
            HotkeyEvent::Interrupt => {
                // Modifier-only shortcut was pressed as part of another shortcut (e.g. Option+Shift).
                // If we just started (< 450 ms), cancel silently so we don't accidentally dictate.
                if phase == Phase::Recording {
                    let short = self
                        .press_started
                        .lock()
                        .map(|t| t.elapsed() < Duration::from_millis(450))
                        .unwrap_or(false);
                    if short {
                        self.cancel_active();
                    }
                }
            }
            HotkeyEvent::Down => match phase {
                Phase::Idle => {
                    *self.press_started.lock() = Some(Instant::now());
                    self.toggle_latched.store(mode == "toggle", Ordering::SeqCst);
                    self.start_recording();
                }
                Phase::Recording => {
                    if self.toggle_latched.load(Ordering::SeqCst) || mode == "toggle" {
                        self.toggle_latched.store(false, Ordering::SeqCst);
                        self.stop_and_transcribe();
                    }
                }
                Phase::Processing => {}
            },
            HotkeyEvent::Up => {
                if phase != Phase::Recording {
                    return;
                }
                match mode {
                    "ptt" => self.stop_and_transcribe(),
                    "toggle" => {} // ignore release in toggle mode
                    _ => {
                        // hybrid: quick tap (< 320 ms) latches toggle; hold stops on release
                        let held = self
                            .press_started
                            .lock()
                            .map(|t| t.elapsed())
                            .unwrap_or_default();
                        if held < Duration::from_millis(320) {
                            self.toggle_latched.store(true, Ordering::SeqCst);
                        } else {
                            self.stop_and_transcribe();
                        }
                    }
                }
            }
        }
    }

    pub fn start_recording(self: &Arc<Self>) {
        let mut p = self.phase.lock();
        if *p != Phase::Idle {
            return;
        }
        *p = Phase::Recording;
        drop(p);

        let s = self.settings.get();
        hotkey::set_busy(true);
        self.recorder.set_device(s.mic_device.clone());

        if let Err(e) = self.recorder.start() {
            log::error!("recorder start failed: {e}");
            *self.phase.lock() = Phase::Idle;
            hotkey::set_busy(false);
            self.show_pill_error(&format!("میکروفون: {e}"));
            return;
        }

        if s.sounds {
            sounds::play(Sound::Start);
        }
        self.pill_seq.fetch_add(1, Ordering::SeqCst);
        self.set_tray_recording(true);
        overlay::emit_state(&self.app, "recording", None);
        overlay::show(&self.app);

        // Pre-warm TLS connection while user is speaking so upload starts with 0 handshake overhead
        let net = self.net.clone();
        let s_warm = s.clone();
        tauri::async_runtime::spawn(async move {
            providers::warm_up(&net, &s_warm).await;
        });

        // Emit live audio meter at ~40 fps while recording for crisp voice-synced waveform
        let eng = self.clone();
        std::thread::spawn(move || {
            while *eng.phase.lock() == Phase::Recording {
                overlay::emit_meter(&eng.app, eng.recorder.level(), eng.recorder.elapsed_secs());
                std::thread::sleep(Duration::from_millis(25));
            }
        });
    }

    pub fn cancel_active(self: &Arc<Self>) {
        let seq = self.job_seq.load(Ordering::SeqCst);
        self.cancelled_seq.store(seq, Ordering::SeqCst);
        self.recorder.cancel();
        let s = self.settings.get();
        if !s.mic_always_on {
            self.recorder.close();
        }
        *self.phase.lock() = Phase::Idle;
        self.toggle_latched.store(false, Ordering::SeqCst);
        hotkey::set_busy(false);
        self.set_tray_recording(false);
        overlay::emit_state(&self.app, "idle", None);
        overlay::hide(&self.app);
    }

    pub fn stop_and_transcribe(self: &Arc<Self>) {
        let mut p = self.phase.lock();
        if *p != Phase::Recording {
            return;
        }
        *p = Phase::Processing;
        drop(p);

        let seq = self.job_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let t_total = Instant::now();
        let s = self.settings.get();

        if s.sounds {
            sounds::play(Sound::Stop);
        }
        self.set_tray_recording(false);
        overlay::emit_state(&self.app, "processing", None);

        let eng = self.clone();
        tauri::async_runtime::spawn(async move {
            // Post-roll: keep recording 280 ms after key-up so the last word/syllable
            // (and CoreAudio's internal buffer) is never cut off.
            tokio::time::sleep(Duration::from_millis(280)).await;
            if eng.is_cancelled(seq) {
                eng.recorder.cancel();
                if !s.mic_always_on {
                    eng.recorder.close();
                }
                eng.finish_idle();
                return;
            }

            let t_stop = Instant::now();
            let raw_samples = eng.recorder.stop();
            let stop_ms = t_stop.elapsed().as_millis() as u64;
            if !s.mic_always_on {
                eng.recorder.close();
            }

            let audio_secs = raw_samples.len() as f32 / audio::TARGET_RATE as f32;
            let peak = raw_samples.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            let trimmed = vad::trim_silence(&raw_samples);
            let trim_secs = trimmed.samples.len() as f32 / audio::TARGET_RATE as f32;

            if raw_samples.is_empty() {
                log::warn!("mic delivered 0 samples (callbacks={})", eng.recorder.callbacks());
                let msg = if s.ui_lang == "en" {
                    "No audio received — check microphone"
                } else {
                    "صدایی از میکروفون دریافت نشد — میکروفون را چک کنید"
                };
                eng.fail(msg);
                return;
            }

            if trimmed.voiced_secs < 0.08 || trimmed.samples.len() < (audio::TARGET_RATE as usize / 8) {
                log::info!(
                    "too short / silence only (audio={audio_secs:.2}s peak={peak:.5} voiced={:.2}s), ignoring",
                    trimmed.voiced_secs
                );
                if audio_secs >= 0.85 && peak < 0.0002 {
                    let msg = if s.ui_lang == "en" {
                        "Microphone is silent — check input device"
                    } else {
                        "میکروفون بی‌صداست — ورودی میکروفون را در تنظیمات چک کنید"
                    };
                    eng.fail(msg);
                } else {
                    eng.finish_idle();
                }
                return;
            }

            *eng.last_audio.lock() = Some(trimmed.samples.clone());

            let t_enc = Instant::now();
            let (flac, wav) = match (vad::encode_flac(&trimmed.samples), vad::encode_wav(&trimmed.samples)) {
                (Ok(f), Ok(w)) => (f, w),
                (Err(e), _) | (_, Err(e)) => {
                    eng.fail(&format!("خطای فشرده‌سازی صدا: {e}"));
                    return;
                }
            };
            let encode_ms = t_enc.elapsed().as_millis() as u64;
            let bytes = flac.len();
            let audio_payload = Audio { flac, wav, secs: trim_secs };

            if eng.is_cancelled(seq) {
                eng.finish_idle();
                return;
            }

            // Transcribe with primary provider, falling back to offline on network failure
            let mut used_fallback = false;
            let transcript_res = if s.provider == "local" {
                local::transcribe(&eng.app, &eng.data_dir, &s, &s.local_model, &trimmed.samples)
                    .await
                    .map_err(ProviderError::Api)
            } else {
                let (model, kind) = if s.provider == "openrouter" {
                    (s.openrouter_model.as_str(), s.openrouter_kind.as_str())
                } else {
                    (s.openai_model.as_str(), "transcription")
                };
                match providers::transcribe(&eng.net, &s, &s.provider, model, kind, &audio_payload).await {
                    Ok(tr) => Ok(tr),
                    Err(e) => {
                        let can_fallback = s.fallback_offline
                            && matches!(e, ProviderError::Network(_) | ProviderError::Transient(_))
                            && local::is_ready(&eng.app, &eng.data_dir, &s.local_model);
                        if can_fallback {
                            log::warn!("online failed ({e}), falling back to local {}", s.local_model);
                            let fb_lbl = if s.ui_lang == "en" { "Offline mode…" } else { "حالت آفلاین…" };
                            overlay::emit_state(&eng.app, "processing", Some(fb_lbl));
                            used_fallback = true;
                            local::transcribe(&eng.app, &eng.data_dir, &s, &s.local_model, &trimmed.samples)
                                .await
                                .map_err(ProviderError::Api)
                        } else {
                            Err(e)
                        }
                    }
                }
            };

            if eng.is_cancelled(seq) {
                eng.finish_idle();
                return;
            }

            let tr = match transcript_res {
                Ok(tr) => tr,
                Err(e) => {
                    eng.fail(&e.to_string());
                    return;
                }
            };

            let raw_text = tr.text.trim().to_string();
            if raw_text.is_empty() {
                log::warn!("provider returned empty transcript ({}/{})", tr.provider, tr.model);
                eng.finish_idle();
                return;
            }

            // Optional LLM cleanup
            let mut text = raw_text.clone();
            let mut cleanup_ms = 0u64;
            if s.cleanup_enabled && !used_fallback {
                let t_c = Instant::now();
                match providers::cleanup(&eng.net, &s, &text).await {
                    Ok(cleaned) => text = cleaned,
                    Err(e) => log::warn!("cleanup skipped: {e}"),
                }
                cleanup_ms = t_c.elapsed().as_millis() as u64;
            }

            // Persian normalization + RTL mark
            text = normalize::normalize(&text, &s.digits);
            if s.fix_rtl {
                text = normalize::fix_rtl(&text);
            }

            if eng.is_cancelled(seq) {
                eng.finish_idle();
                return;
            }

            // Clipboard + Auto-paste
            let t_paste = Instant::now();
            if let Err(e) = paste::set_clipboard(&text) {
                log::error!("clipboard error: {e}");
            }
            if s.auto_paste {
                // small yield so clipboard settles before Cmd+V (helps Electron/Telegram)
                tokio::time::sleep(Duration::from_millis(45)).await;
                if let Err(e) = paste::paste() {
                    log::error!("paste error: {e}");
                }
            }
            let paste_ms = t_paste.elapsed().as_millis() as u64;
            let total_ms = t_total.elapsed().as_millis() as u64;

            log::info!(
                "TIMINGS | audio={audio_secs:.2}s trimmed={trim_secs:.2}s ({bytes}B) | stop={stop_ms}ms enc={encode_ms}ms req={}ms model={:?}ms clean={cleanup_ms}ms paste={paste_ms}ms | TOTAL={total_ms}ms | {}/{} via {}",
                tr.request_ms, tr.model_ms, tr.provider, tr.model, tr.route
            );

            let entry = Entry {
                id: seq,
                ts: chrono::Local::now().format("%H:%M:%S").to_string(),
                text: text.clone(),
                raw: raw_text,
                provider: tr.provider,
                model: tr.model,
                route: tr.route,
                cost_usd: tr.cost_usd,
                fallback: used_fallback,
                timings: Timings {
                    audio_secs,
                    trim_secs,
                    stop_ms,
                    encode_ms,
                    request_ms: tr.request_ms,
                    model_ms: tr.model_ms,
                    cleanup_ms,
                    paste_ms,
                    total_ms,
                    bytes,
                },
            };
            eng.history.add(entry.clone());
            let _ = eng.app.emit("history-updated", &entry);

            // Show brief checkmark on pill, then hide
            *eng.phase.lock() = Phase::Idle;
            hotkey::set_busy(false);
            let pseq = eng.pill_seq.fetch_add(1, Ordering::SeqCst) + 1;
            overlay::emit_state(&eng.app, "done", Some(&format!("{:.1}s", total_ms as f32 / 1000.0)));
            tokio::time::sleep(Duration::from_millis(650)).await;
            if eng.pill_seq.load(Ordering::SeqCst) == pseq && *eng.phase.lock() == Phase::Idle {
                overlay::emit_state(&eng.app, "idle", None);
                overlay::hide(&eng.app);
            }
        });
    }

    fn is_cancelled(&self, seq: u64) -> bool {
        self.cancelled_seq.load(Ordering::SeqCst) >= seq
    }

    fn finish_idle(&self) {
        self.pill_seq.fetch_add(1, Ordering::SeqCst);
        *self.phase.lock() = Phase::Idle;
        hotkey::set_busy(false);
        self.set_tray_recording(false);
        overlay::emit_state(&self.app, "idle", None);
        overlay::hide(&self.app);
    }

    fn fail(self: &Arc<Self>, msg: &str) {
        log::error!("dictation error: {msg}");
        *self.phase.lock() = Phase::Idle;
        hotkey::set_busy(false);
        self.set_tray_recording(false);
        if self.settings.get().sounds {
            sounds::play(Sound::Error);
        }
        self.show_pill_error(msg);
    }

    fn show_pill_error(self: &Arc<Self>, msg: &str) {
        let pseq = self.pill_seq.fetch_add(1, Ordering::SeqCst) + 1;
        overlay::emit_state(&self.app, "error", Some(msg));
        overlay::show(&self.app);
        let eng = self.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(2500)).await;
            if eng.pill_seq.load(Ordering::SeqCst) == pseq && *eng.phase.lock() == Phase::Idle {
                overlay::emit_state(&eng.app, "idle", None);
                overlay::hide(&eng.app);
            }
        });
    }

    fn set_tray_recording(&self, recording: bool) {
        if let Some(tray) = self.app.tray_by_id("main") {
            #[cfg(target_os = "macos")]
            let bytes: &[u8] = if recording {
                include_bytes!("../icons/tray-rec.png")
            } else {
                include_bytes!("../icons/tray.png")
            };
            #[cfg(not(target_os = "macos"))]
            let bytes: &[u8] = if recording {
                include_bytes!("../icons/tray-win-rec.png")
            } else {
                include_bytes!("../icons/32x32.png")
            };
            if let Ok(img) = tauri::image::Image::from_bytes(bytes) {
                let _ = tray.set_icon(Some(img));
                #[cfg(target_os = "macos")]
                let _ = tray.set_icon_as_template(!recording);
            }
        }
    }

    /// Compare 2-3 models side-by-side on the same audio (either last recording or freshly recorded).
    pub async fn compare(self: &Arc<Self>, targets: Vec<CompareTarget>) -> Result<Vec<CompareResult>, String> {
        let samples = self
            .last_audio
            .lock()
            .clone()
            .ok_or("اول یک جمله ضبط کنید (از دکمه ضبط همین صفحه یا با شورتکات)")?;
        let secs = samples.len() as f32 / audio::TARGET_RATE as f32;
        let flac = vad::encode_flac(&samples).map_err(|e| e.to_string())?;
        let wav = vad::encode_wav(&samples).map_err(|e| e.to_string())?;
        let s = self.settings.get();

        let mut handles = Vec::new();
        for t in targets {
            let eng = self.clone();
            let s = s.clone();
            let flac = flac.clone();
            let wav = wav.clone();
            let samples = samples.clone();
            handles.push(tauri::async_runtime::spawn(async move {
                let res = if t.provider == "local" {
                    local::transcribe(&eng.app, &eng.data_dir, &s, &t.model, &samples)
                        .await
                        .map_err(ProviderError::Api)
                } else {
                    let a = Audio { flac, wav, secs };
                    providers::transcribe(&eng.net, &s, &t.provider, &t.model, &t.kind, &a).await
                };
                match res {
                    Ok(tr) => {
                        let norm = normalize::normalize(&tr.text, &s.digits);
                        CompareResult {
                            provider: t.provider,
                            model: t.model,
                            text: norm,
                            ms: tr.request_ms,
                            model_ms: tr.model_ms,
                            cost_usd: tr.cost_usd,
                            route: tr.route,
                            error: None,
                        }
                    }
                    Err(e) => CompareResult {
                        provider: t.provider,
                        model: t.model,
                        text: String::new(),
                        ms: 0,
                        model_ms: None,
                        cost_usd: None,
                        route: String::new(),
                        error: Some(e.to_string()),
                    },
                }
            }));
        }

        let mut out = Vec::new();
        for h in handles {
            if let Ok(r) = h.await {
                out.push(r);
            }
        }
        Ok(out)
    }
}
