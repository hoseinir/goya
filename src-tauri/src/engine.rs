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
            self.show_pill_error(&format!("میکروفون: {e}"), false);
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
                // cancel_active() already stopped the recorder and reset the UI; a new
                // recording may even have started since, so touch nothing here.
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

            if raw_samples.is_empty() {
                log::warn!("mic delivered 0 samples (callbacks={})", eng.recorder.callbacks());
                let msg = if s.ui_lang == "en" {
                    "No audio received — check microphone"
                } else {
                    "صدایی از میکروفون دریافت نشد — میکروفون را چک کنید"
                };
                eng.fail_job(seq, msg, false);
                return;
            }

            if trimmed.voiced_secs < 0.08 || trimmed.samples.len() < (audio::TARGET_RATE as usize / 8) {
                log::info!(
                    "too short / silence only (audio={audio_secs:.2}s peak={peak:.5} voiced={:.2}s), ignoring",
                    trimmed.voiced_secs
                );
                if audio_secs >= 0.85 && peak < 0.0002 {
                    // Windows delivers exact digital zeros when Settings › Privacy › Microphone
                    // blocks desktop apps — the stream opens fine, so say where to fix it.
                    let privacy_block = cfg!(target_os = "windows") && peak == 0.0;
                    let msg = match (s.ui_lang == "en", privacy_block) {
                        (true, true) => "Microphone blocked — Windows Settings › Privacy › Microphone › allow desktop apps",
                        (false, true) => "میکروفون مسدود است — تنظیمات ویندوز › Privacy › Microphone › دسترسی برنامه‌های دسکتاپ را روشن کنید",
                        (true, false) => "Microphone is silent — check input device",
                        (false, false) => "میکروفون بی‌صداست — ورودی میکروفون را در تنظیمات چک کنید",
                    };
                    eng.fail_job(seq, msg, false);
                } else {
                    eng.finish_job_idle(seq);
                }
                return;
            }

            *eng.last_audio.lock() = Some(trimmed.samples.clone());
            eng.process(seq, t_total, trimmed.samples, audio_secs, stop_ms, None, true).await;
        });
    }

    /// Re-runs a dictation whose transcription failed (audio was saved to disk).
    /// Result goes to the clipboard (never auto-pasted: the user is in the settings window / tray).
    pub fn retry_entry(self: &Arc<Self>, id: u64) -> Result<(), String> {
        let samples = read_failed_audio(&self.data_dir, id).ok_or_else(|| {
            if self.settings.get().ui_lang == "en" {
                "Saved audio for this item no longer exists".to_string()
            } else {
                "صدای ذخیره‌شدهٔ این مورد دیگر وجود ندارد".to_string()
            }
        })?;
        {
            let mut p = self.phase.lock();
            if *p != Phase::Idle {
                return Err(if self.settings.get().ui_lang == "en" {
                    "Busy — finish the current dictation first".into()
                } else {
                    "در حال ضبط/پردازش هستیم — کمی بعد دوباره امتحان کنید".into()
                });
            }
            *p = Phase::Processing;
        }
        hotkey::set_busy(true);
        let seq = self.job_seq.fetch_add(1, Ordering::SeqCst) + 1;
        self.pill_seq.fetch_add(1, Ordering::SeqCst);
        overlay::emit_state(&self.app, "processing", None);
        overlay::show(&self.app);
        let secs = samples.len() as f32 / audio::TARGET_RATE as f32;
        *self.last_audio.lock() = Some(samples.clone());
        let eng = self.clone();
        tauri::async_runtime::spawn(async move {
            eng.process(seq, Instant::now(), samples, secs, 0, Some(id), false).await;
        });
        Ok(())
    }

    /// Most recent history entry that failed and still has its audio on disk.
    pub fn last_failed_id(&self) -> Option<u64> {
        self.history
            .list()
            .into_iter()
            .find(|e| e.error.is_some() && failed_audio_path(&self.data_dir, e.id).exists())
            .map(|e| e.id)
    }

    /// Encode → transcribe (with backup model + offline fallback) → normalize → clipboard/paste → history.
    #[allow(clippy::too_many_arguments)]
    async fn process(
        self: &Arc<Self>,
        seq: u64,
        t_total: Instant,
        samples: Vec<f32>,
        audio_secs: f32,
        stop_ms: u64,
        retry_of: Option<u64>,
        allow_paste: bool,
    ) {
        let s = self.settings.get();
        let trim_secs = samples.len() as f32 / audio::TARGET_RATE as f32;

        let t_enc = Instant::now();
        let (flac, wav) = match (vad::encode_flac(&samples), vad::encode_wav(&samples)) {
            (Ok(f), Ok(w)) => (f, w),
            (Err(e), _) | (_, Err(e)) => {
                self.fail_job(seq, &format!("خطای فشرده‌سازی صدا: {e}"), false);
                return;
            }
        };
        let encode_ms = t_enc.elapsed().as_millis() as u64;
        let bytes = flac.len();
        let audio_payload = Audio { flac, wav, secs: trim_secs };

        if self.is_cancelled(seq) {
            return;
        }

        let mut used_fallback = false;
        let transcript_res = if s.provider == "local" {
            local::transcribe(&self.app, &self.data_dir, &s, &s.local_model, &samples)
                .await
                .map_err(ProviderError::Api)
        } else {
            let (model, kind) = if s.provider == "openrouter" {
                (s.openrouter_model.as_str(), s.openrouter_kind.as_str())
            } else {
                (s.openai_model.as_str(), "transcription")
            };
            let mut res = providers::transcribe(&self.net, &s, &s.provider, model, kind, &audio_payload).await;

            // Upstream provider trouble (429 / 502 / empty response) → try a backup online model once.
            if let Err(ProviderError::Transient(e)) = &res {
                if let Some((bm, bk)) = backup_model(&s.provider, model) {
                    if !self.is_cancelled(seq) {
                        log::warn!("{model} failed ({e}), trying backup model {bm}");
                        let lbl = if s.ui_lang == "en" { "Trying backup model…" } else { "امتحان با مدل پشتیبان…" };
                        overlay::emit_state(&self.app, "processing", Some(lbl));
                        res = providers::transcribe(&self.net, &s, &s.provider, bm, bk, &audio_payload).await;
                    }
                }
            }

            match res {
                Ok(tr) => Ok(tr),
                Err(e) => {
                    let can_fallback = s.fallback_offline
                        && matches!(e, ProviderError::Network(_) | ProviderError::Transient(_))
                        && local::is_ready(&self.app, &self.data_dir, &s.local_model)
                        && !self.is_cancelled(seq);
                    if can_fallback {
                        log::warn!("online failed ({e}), falling back to local {}", s.local_model);
                        let fb_lbl = if s.ui_lang == "en" { "Offline mode…" } else { "حالت آفلاین…" };
                        overlay::emit_state(&self.app, "processing", Some(fb_lbl));
                        used_fallback = true;
                        local::transcribe(&self.app, &self.data_dir, &s, &s.local_model, &samples)
                            .await
                            .map_err(ProviderError::Api)
                    } else {
                        Err(e)
                    }
                }
            }
        };

        if self.is_cancelled(seq) {
            return;
        }

        let tr = match transcript_res {
            Ok(tr) => tr,
            Err(e) => {
                let msg = e.to_string();
                // Never lose the user's voice: keep the audio so it can be retried later.
                let id = retry_of.unwrap_or_else(new_entry_id);
                let saved = save_failed_audio(&self.data_dir, id, &samples);
                if retry_of.is_some() {
                    self.history.update(id, |en| en.error = Some(msg.clone()));
                } else {
                    let (provider, model) = match s.provider.as_str() {
                        "openrouter" => (s.provider.clone(), s.openrouter_model.clone()),
                        "openai" => (s.provider.clone(), s.openai_model.clone()),
                        _ => (s.provider.clone(), s.local_model.clone()),
                    };
                    self.history.add(Entry {
                        id,
                        ts: chrono::Local::now().format("%H:%M:%S").to_string(),
                        provider,
                        model,
                        error: Some(msg.clone()),
                        timings: Timings { audio_secs, trim_secs, bytes, ..Default::default() },
                        ..Default::default()
                    });
                }
                self.prune_failed_audio();
                let _ = self.app.emit("history-changed", ());
                self.fail_job(seq, &msg, saved);
                return;
            }
        };

        let raw_text = tr.text.trim().to_string();
        if raw_text.is_empty() {
            log::warn!("provider returned empty transcript ({}/{})", tr.provider, tr.model);
            self.finish_job_idle(seq);
            return;
        }

        // Optional LLM cleanup
        let mut text = raw_text.clone();
        let mut cleanup_ms = 0u64;
        if s.cleanup_enabled && !used_fallback {
            let t_c = Instant::now();
            match providers::cleanup(&self.net, &s, &text).await {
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

        if self.is_cancelled(seq) {
            return;
        }

        // Clipboard + Auto-paste
        let t_paste = Instant::now();
        if let Err(e) = paste::set_clipboard(&text) {
            log::error!("clipboard error: {e}");
        }
        let pasted = allow_paste && s.auto_paste;
        if pasted {
            // small yield so clipboard settles before Cmd+V (helps Electron/Telegram)
            tokio::time::sleep(Duration::from_millis(45)).await;
            if let Err(e) = paste::paste() {
                log::error!("paste error: {e}");
            }
        }
        let paste_ms = t_paste.elapsed().as_millis() as u64;
        let total_ms = t_total.elapsed().as_millis() as u64;

        log::info!(
            "TIMINGS | audio={audio_secs:.2}s trimmed={trim_secs:.2}s ({bytes}B) | stop={stop_ms}ms enc={encode_ms}ms req={}ms model={:?}ms clean={cleanup_ms}ms paste={paste_ms}ms | TOTAL={total_ms}ms | {}/{} via {}{}",
            tr.request_ms, tr.model_ms, tr.provider, tr.model, tr.route,
            if retry_of.is_some() { " (retry)" } else { "" }
        );

        let entry = Entry {
            id: retry_of.unwrap_or_else(new_entry_id),
            ts: chrono::Local::now().format("%H:%M:%S").to_string(),
            text: text.clone(),
            raw: raw_text,
            provider: tr.provider,
            model: tr.model,
            route: tr.route,
            cost_usd: tr.cost_usd,
            fallback: used_fallback,
            error: None,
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
        if let Some(id) = retry_of {
            self.history.replace(id, entry.clone());
            let _ = std::fs::remove_file(failed_audio_path(&self.data_dir, id));
            let _ = self.app.emit("history-changed", ());
        } else {
            self.history.add(entry.clone());
            self.prune_failed_audio();
            let _ = self.app.emit("history-updated", &entry);
        }

        if !self.owns(seq) {
            return;
        }
        // Show brief checkmark on pill, then hide
        *self.phase.lock() = Phase::Idle;
        hotkey::set_busy(false);
        let pseq = self.pill_seq.fetch_add(1, Ordering::SeqCst) + 1;
        overlay::emit_done(&self.app, &format!("{:.1}s", total_ms as f32 / 1000.0), !pasted);
        tokio::time::sleep(Duration::from_millis(if pasted { 900 } else { 1600 })).await;
        if self.pill_seq.load(Ordering::SeqCst) == pseq && *self.phase.lock() == Phase::Idle {
            overlay::emit_state(&self.app, "idle", None);
            overlay::hide(&self.app);
        }
    }

    fn is_cancelled(&self, seq: u64) -> bool {
        self.cancelled_seq.load(Ordering::SeqCst) >= seq
    }

    /// True while job `seq` is still the one the UI/phase belong to. A job that was cancelled
    /// (Esc) and then superseded by a new recording must never reset phase or hide the pill.
    fn owns(&self, seq: u64) -> bool {
        !self.is_cancelled(seq)
            && self.job_seq.load(Ordering::SeqCst) == seq
            && *self.phase.lock() == Phase::Processing
    }

    fn finish_job_idle(&self, seq: u64) {
        if !self.owns(seq) {
            return;
        }
        self.pill_seq.fetch_add(1, Ordering::SeqCst);
        *self.phase.lock() = Phase::Idle;
        hotkey::set_busy(false);
        self.set_tray_recording(false);
        overlay::emit_state(&self.app, "idle", None);
        overlay::hide(&self.app);
    }

    fn fail_job(self: &Arc<Self>, seq: u64, msg: &str, saved: bool) {
        log::error!("dictation error: {msg}");
        if !self.owns(seq) {
            return;
        }
        *self.phase.lock() = Phase::Idle;
        hotkey::set_busy(false);
        self.set_tray_recording(false);
        if self.settings.get().sounds {
            sounds::play(Sound::Error);
        }
        self.show_pill_error(msg, saved);
    }

    fn show_pill_error(self: &Arc<Self>, msg: &str, saved: bool) {
        let pseq = self.pill_seq.fetch_add(1, Ordering::SeqCst) + 1;
        overlay::emit_error(&self.app, msg, saved);
        overlay::show(&self.app);
        let eng = self.clone();
        let ms = if saved { 4500 } else { 2500 };
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            if eng.pill_seq.load(Ordering::SeqCst) == pseq && *eng.phase.lock() == Phase::Idle {
                overlay::emit_state(&eng.app, "idle", None);
                overlay::hide(&eng.app);
            }
        });
    }

    /// Deletes saved failed-audio files whose history entry is gone (cleared / rotated out).
    fn prune_failed_audio(&self) {
        let keep: std::collections::HashSet<u64> = self.history.list().iter().map(|e| e.id).collect();
        if let Ok(rd) = std::fs::read_dir(failed_dir(&self.data_dir)) {
            for f in rd.flatten() {
                let id = f.path().file_stem().and_then(|s| s.to_str()).and_then(|s| s.parse::<u64>().ok());
                if id.map(|id| !keep.contains(&id)).unwrap_or(true) {
                    let _ = std::fs::remove_file(f.path());
                }
            }
        }
    }

    pub fn clear_failed_audio(&self) {
        let _ = std::fs::remove_dir_all(failed_dir(&self.data_dir));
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

/// Unique, restart-safe history id (ms since epoch). The old per-run counter restarted at 1.
fn new_entry_id() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = chrono::Utc::now().timestamp_millis().max(0) as u64;
    let mut prev = LAST.load(Ordering::SeqCst);
    loop {
        let next = now.max(prev + 1);
        match LAST.compare_exchange(prev, next, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return next,
            Err(p) => prev = p,
        }
    }
}

/// Backup online model used when the primary one has upstream trouble (429/502).
fn backup_model(provider: &str, primary: &str) -> Option<(&'static str, &'static str)> {
    if provider != "openrouter" {
        return None;
    }
    if primary != "google/gemini-3.5-flash-lite" {
        Some(("google/gemini-3.5-flash-lite", "chat"))
    } else {
        Some(("google/gemini-3.8-flash", "chat"))
    }
}

fn failed_dir(data_dir: &std::path::Path) -> PathBuf {
    data_dir.join("failed")
}

fn failed_audio_path(data_dir: &std::path::Path, id: u64) -> PathBuf {
    failed_dir(data_dir).join(format!("{id}.wav"))
}

fn save_failed_audio(data_dir: &std::path::Path, id: u64, samples: &[f32]) -> bool {
    let dir = failed_dir(data_dir);
    let ok = std::fs::create_dir_all(&dir).is_ok()
        && vad::encode_wav(samples)
            .ok()
            .map(|b| std::fs::write(failed_audio_path(data_dir, id), b).is_ok())
            .unwrap_or(false);
    if !ok {
        log::error!("could not save failed audio {id}");
    }
    ok
}

fn read_failed_audio(data_dir: &std::path::Path, id: u64) -> Option<Vec<f32>> {
    let r = hound::WavReader::open(failed_audio_path(data_dir, id)).ok()?;
    Some(r.into_samples::<i16>().filter_map(|s| s.ok()).map(|s| s as f32 / 32768.0).collect())
}
