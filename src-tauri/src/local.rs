//! Offline speech-to-text via whisper.cpp (`whisper-cli`, compiled with Metal on macOS).
//! Handles model catalog, resumable/progress download through `Net` (respecting proxy/VPN),
//! and local transcription.
use futures_util::StreamExt;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

use crate::net::Net;
use crate::providers::{build_prompt, Transcript};
use crate::settings::Settings;
use crate::vad;

#[derive(Serialize, Clone, Debug)]
pub struct LocalModel {
    pub id: String,
    pub name: String,
    pub filename: String,
    pub url: String,
    pub size_mb: u64,
    pub note: String,
    pub installed: bool,
    pub size_on_disk_mb: u64,
}

pub fn catalog() -> Vec<(&'static str, &'static str, &'static str, &'static str, u64, &'static str)> {
    vec![
        (
            "large-v3-turbo",
            "Whisper Large v3 Turbo (Q5)",
            "ggml-large-v3-turbo-q5_0.bin",
            "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin",
            574,
            "سریع‌ترین مدل با کیفیت خوب برای فارسی (پیشنهادی آفلاین)",
        ),
        (
            "large-v3",
            "Whisper Large v3 (Q5)",
            "ggml-large-v3-q5_0.bin",
            "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-q5_0.bin",
            1080,
            "دقیق‌ترین مدل آفلاین برای فارسی، ولی کندتر و سنگین‌تر",
        ),
        (
            "medium",
            "Whisper Medium (Q5)",
            "ggml-medium-q5_0.bin",
            "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-medium-q5_0.bin",
            539,
            "سبک‌تر ولی برای فارسی ضعیف‌تر از large-v3-turbo",
        ),
    ]
}

pub fn models_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("models")
}

pub fn model_path(data_dir: &Path, id: &str) -> Option<PathBuf> {
    let (_, _, filename, _, _, _) = catalog().into_iter().find(|m| m.0 == id)?;
    Some(models_dir(data_dir).join(filename))
}

pub fn list_models(data_dir: &Path) -> Vec<LocalModel> {
    let dir = models_dir(data_dir);
    catalog()
        .into_iter()
        .map(|(id, name, filename, url, size_mb, note)| {
            let p = dir.join(filename);
            let meta = std::fs::metadata(&p).ok();
            let installed = meta.as_ref().map(|m| m.len() > 10_000_000).unwrap_or(false);
            let size_on_disk_mb = meta.map(|m| m.len() / (1024 * 1024)).unwrap_or(0);
            LocalModel {
                id: id.into(),
                name: name.into(),
                filename: filename.into(),
                url: url.into(),
                size_mb,
                note: note.into(),
                installed,
                size_on_disk_mb,
            }
        })
        .collect()
}

pub fn find_whisper_cli(app: &AppHandle, data_dir: &Path) -> Option<PathBuf> {
    let bin_name = if cfg!(target_os = "windows") { "whisper-cli.exe" } else { "whisper-cli" };
    let mut candidates = Vec::new();
    if let Ok(res) = app.path().resource_dir() {
        candidates.push(res.join("bin").join(bin_name));
        candidates.push(res.join(bin_name));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("bin").join(bin_name));
            candidates.push(dir.join("resources").join("bin").join(bin_name));
            candidates.push(dir.join(bin_name));
        }
    }
    candidates.push(data_dir.join("bin").join(bin_name));
    if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
        candidates.push(PathBuf::from(&home).join(".local/bin").join(bin_name));
        #[cfg(debug_assertions)]
        candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/bin").join(bin_name));
    }
    #[cfg(not(target_os = "windows"))]
    {
        candidates.push(PathBuf::from("/opt/homebrew/bin").join(bin_name));
        candidates.push(PathBuf::from("/usr/local/bin").join(bin_name));
    }
    candidates.into_iter().find(|p| p.exists())
}

pub fn is_ready(app: &AppHandle, data_dir: &Path, model_id: &str) -> bool {
    let has_bin = find_whisper_cli(app, data_dir).is_some();
    let has_model = model_path(data_dir, model_id)
        .and_then(|p| std::fs::metadata(p).ok())
        .map(|m| m.len() > 10_000_000)
        .unwrap_or(false);
    has_bin && has_model
}

pub fn delete_model(data_dir: &Path, id: &str) -> Result<(), String> {
    let p = model_path(data_dir, id).ok_or("مدل نامعتبر")?;
    if p.exists() {
        std::fs::remove_file(&p).map_err(|e| e.to_string())?;
    }
    let tmp = p.with_extension("part");
    if tmp.exists() {
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(())
}

/// Download a GGML model with progress events (`model-download-progress`).
pub async fn download_model(
    app: AppHandle,
    net: &Net,
    s: &Settings,
    data_dir: &Path,
    id: &str,
    cancel_flag: Arc<AtomicBool>,
) -> Result<(), String> {
    let (_, _, filename, url, _, _) = catalog().into_iter().find(|m| m.0 == id).ok_or("مدل نامعتبر")?;
    let dir = models_dir(data_dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let final_path = dir.join(filename);
    let part_path = final_path.with_extension("part");

    // Pick a working client via Net candidates
    let mut last_err = String::new();
    for route in net.candidates(s) {
        let mut builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .tcp_keepalive(Duration::from_secs(30));
        if route.key.starts_with("proxy:") {
            let p = route.key.trim_start_matches("proxy:");
            if let Ok(pr) = reqwest::Proxy::all(p) {
                builder = builder.no_proxy().proxy(pr);
            }
        } else if route.key == "direct" {
            builder = builder.no_proxy();
        }
        let Ok(client) = builder.build() else { continue };
        let resp = match client.get(url).send().await {
            Ok(r) if r.status().is_success() => r,
            Ok(r) => {
                last_err = format!("{}: HTTP {}", route.label, r.status());
                continue;
            }
            Err(e) => {
                last_err = format!("{}: {e}", route.label);
                continue;
            }
        };

        let total = resp.content_length().unwrap_or(0);
        let mut file = tokio::fs::File::create(&part_path).await.map_err(|e| e.to_string())?;
        let mut stream = resp.bytes_stream();
        let mut downloaded: u64 = 0;
        let mut last_emit = Instant::now();

        let _ = app.emit(
            "model-download-progress",
            serde_json::json!({ "id": id, "downloaded": 0, "total": total, "pct": 0.0, "status": "downloading" }),
        );

        use tokio::io::AsyncWriteExt;
        let mut failed = false;
        while let Some(chunk) = stream.next().await {
            if cancel_flag.load(Ordering::SeqCst) {
                let _ = tokio::fs::remove_file(&part_path).await;
                let _ = app.emit(
                    "model-download-progress",
                    serde_json::json!({ "id": id, "downloaded": 0, "total": total, "pct": 0.0, "status": "cancelled" }),
                );
                return Err("دانلود لغو شد".into());
            }
            match chunk {
                Ok(bytes) => {
                    if let Err(e) = file.write_all(&bytes).await {
                        last_err = e.to_string();
                        failed = true;
                        break;
                    }
                    downloaded += bytes.len() as u64;
                    if last_emit.elapsed() >= Duration::from_millis(120) {
                        let pct = if total > 0 { (downloaded as f64 / total as f64) * 100.0 } else { 0.0 };
                        let _ = app.emit(
                            "model-download-progress",
                            serde_json::json!({ "id": id, "downloaded": downloaded, "total": total, "pct": pct, "status": "downloading" }),
                        );
                        last_emit = Instant::now();
                    }
                }
                Err(e) => {
                    last_err = e.to_string();
                    failed = true;
                    break;
                }
            }
        }
        if failed {
            continue;
        }
        let _ = file.flush().await;
        drop(file);
        if final_path.exists() {
            let _ = tokio::fs::remove_file(&final_path).await;
        }
        tokio::fs::rename(&part_path, &final_path).await.map_err(|e| e.to_string())?;
        let _ = app.emit(
            "model-download-progress",
            serde_json::json!({ "id": id, "downloaded": downloaded, "total": total, "pct": 100.0, "status": "done" }),
        );
        return Ok(());
    }

    let _ = app.emit(
        "model-download-progress",
        serde_json::json!({ "id": id, "status": "error", "error": last_err }),
    );
    Err(format!("دانلود ناموفق بود: {last_err}"))
}

pub async fn transcribe(
    app: &AppHandle,
    data_dir: &Path,
    s: &Settings,
    model_id: &str,
    samples_16k: &[f32],
) -> Result<Transcript, String> {
    let bin = find_whisper_cli(app, data_dir)
        .ok_or("موتور آفلاین (whisper-cli) نصب نیست")?;
    let model = model_path(data_dir, model_id)
        .filter(|p| p.exists())
        .ok_or(format!("مدل آفلاین {model_id} دانلود نشده است"))?;

    let wav_bytes = vad::encode_wav(samples_16k).map_err(|e| e.to_string())?;
    // Unique per call: the Compare page runs several local models in parallel.
    static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = TMP_SEQ.fetch_add(1, Ordering::SeqCst);
    let tmp_wav = std::env::temp_dir().join(format!("goya-{}-{n}.wav", std::process::id()));
    std::fs::write(&tmp_wav, wav_bytes).map_err(|e| e.to_string())?;
    let tmp_wav_c = tmp_wav.clone();

    let prompt = build_prompt(s);
    let lang = if s.language.is_empty() { "fa".to_string() } else { s.language.clone() };
    let t = Instant::now();

    let output = tokio::task::spawn_blocking(move || {
        let mut cmd = std::process::Command::new(&bin);
        cmd.arg("-m")
            .arg(&model)
            .arg("-f")
            .arg(&tmp_wav_c)
            .arg("-l")
            .arg(&lang)
            .arg("--prompt")
            .arg(&prompt)
            .arg("--no-timestamps")
            .arg("--no-prints");
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        cmd.output()
    })
    .await
    .map_err(|e| format!("خطا در اجرای whisper-cli: {e}"))?
    .map_err(|e| format!("خطا در اجرای whisper-cli: {e}"))?;

    let _ = std::fs::remove_file(&tmp_wav);

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("whisper-cli خطا داد: {}", stderr.chars().take(200).collect::<String>()));
    }

    let text = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !l.starts_with('[') && *l != "[BLANK_AUDIO]")
        .collect::<Vec<_>>()
        .join(" ");

    let elapsed = t.elapsed().as_millis() as u64;
    Ok(Transcript {
        text,
        request_ms: elapsed,
        model_ms: Some(elapsed),
        route: if cfg!(target_os = "macos") { "آفلاین (Metal)".into() } else { "آفلاین (محلی)".into() },
        cost_usd: Some(0.0),
        provider: "local".into(),
        model: model_id.into(),
    })
}
