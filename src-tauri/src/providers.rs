//! Swappable speech-to-text providers.
//!  - openai      : POST api.openai.com/v1/audio/transcriptions (multipart, FLAC)
//!  - openrouter  : "transcription" models → /api/v1/audio/transcriptions (JSON, base64)
//!                  "chat" models (Gemini etc. with audio input) → /api/v1/chat/completions
//!  - local       : whisper.cpp (see local.rs)
use base64::Engine as _;
use serde::Serialize;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

use crate::net::{Net, NetError};
use crate::secrets;
use crate::settings::Settings;

pub const OPENAI_BASE: &str = "https://api.openai.com/v1";
pub const OPENROUTER_BASE: &str = "https://openrouter.ai/api/v1";

pub struct Audio {
    pub flac: Vec<u8>,
    pub wav: Vec<u8>,
    pub secs: f32,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Transcript {
    pub text: String,
    /// total request time (upload + model + download)
    pub request_ms: u64,
    /// model processing time if the server reports it (OpenAI: openai-processing-ms)
    pub model_ms: Option<u64>,
    pub route: String,
    pub cost_usd: Option<f64>,
    pub provider: String,
    pub model: String,
}

#[derive(Debug)]
pub enum ProviderError {
    /// Internet / VPN / geo-block — eligible for offline fallback.
    Network(String),
    /// Transient upstream 429 / 5xx — safe to retry immediately.
    Transient(String),
    NoKey(String),
    Api(String),
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProviderError::Network(s) => write!(f, "{s}"),
            ProviderError::Transient(s) => write!(f, "{s}"),
            ProviderError::NoKey(p) => write!(f, "کلید API برای {p} وارد نشده"),
            ProviderError::Api(s) => write!(f, "{s}"),
        }
    }
}

impl From<NetError> for ProviderError {
    fn from(e: NetError) -> Self {
        match e {
            NetError::Unreachable(_) => ProviderError::Network(e.to_string()),
            NetError::Other(s) => ProviderError::Network(s),
        }
    }
}

/// USD per minute for known OpenAI models (approximate, for the comparison page).
pub fn openai_price_per_min(model: &str) -> Option<f64> {
    Some(match model {
        "gpt-transcribe" => 0.0045,
        "gpt-4o-transcribe" => 0.006,
        "gpt-4o-mini-transcribe" => 0.003,
        "whisper-1" => 0.006,
        _ => return None,
    })
}

fn vocab_list(s: &Settings) -> Vec<String> {
    s.vocabulary
        .split(|c| c == ',' || c == '\n' || c == '،')
        .map(|w| w.trim().to_string())
        .filter(|w| !w.is_empty())
        .collect()
}

pub fn build_prompt(s: &Settings) -> String {
    let words = vocab_list(s);
    if words.is_empty() {
        String::new()
    } else {
        words.join(", ")
    }
}

fn api_error(provider: &str, status: reqwest::StatusCode, body: &str) -> ProviderError {
    let msg = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v["error"]["message"].as_str().map(String::from))
        .unwrap_or_else(|| body.chars().take(200).collect());
    let low = msg.to_lowercase();
    if status.as_u16() == 401 {
        return ProviderError::Api(format!("{provider}: کلید API نامعتبر است"));
    }
    if status.as_u16() == 402 || low.contains("insufficient_quota") || low.contains("insufficient credits") {
        return ProviderError::Api(format!("{provider}: اعتبار حساب تمام شده — {msg}"));
    }
    if status.as_u16() == 429 || status.is_server_error() {
        return ProviderError::Transient(format!("{provider} ({status}): {msg}"));
    }
    ProviderError::Api(format!("{provider} ({status}): {msg}"))
}

fn timeout_for(secs: f32) -> Duration {
    Duration::from_secs_f32(15.0 + secs * 0.5)
}

pub async fn transcribe(
    net: &Net,
    s: &Settings,
    provider: &str,
    model: &str,
    kind: &str,
    audio: &Audio,
) -> Result<Transcript, ProviderError> {
    let mut last_err = None;
    for attempt in 0..3 {
        let res = match provider {
            "openai" => openai_transcribe(net, s, model, audio).await,
            "openrouter" if kind == "transcription" => openrouter_stt(net, s, model, audio).await,
            "openrouter" => openrouter_chat_audio(net, s, model, audio).await,
            other => return Err(ProviderError::Api(format!("provider ناشناخته: {other}"))),
        };
        match res {
            Ok(tr) => return Ok(tr),
            Err(ProviderError::Transient(e)) if attempt < 2 => {
                log::warn!("transient API error (attempt {}): {e} — retrying…", attempt + 1);
                last_err = Some(ProviderError::Transient(e));
                tokio::time::sleep(Duration::from_millis(250 * (attempt as u64 + 1))).await;
            }
            Err(e) => return Err(e),
        }
    }
    Err(last_err.unwrap_or_else(|| ProviderError::Api("خطای نامشخص".into())))
}

async fn openai_transcribe(net: &Net, s: &Settings, model: &str, audio: &Audio) -> Result<Transcript, ProviderError> {
    let key = secrets::get("openai").ok_or(ProviderError::NoKey("OpenAI".into()))?;
    let prompt = build_prompt(s);
    let lang = s.language.clone();
    let t = Instant::now();
    let resp = net
        .send(s, timeout_for(audio.secs), |c| {
            let part = reqwest::multipart::Part::bytes(audio.wav.clone())
                .file_name("audio.wav")
                .mime_str("audio/wav")
                .unwrap();
            let mut form = reqwest::multipart::Form::new()
                .part("file", part)
                .text("model", model.to_string())
                .text("response_format", "json")
                .text("temperature", "0");
            if !lang.is_empty() && lang != "auto" {
                form = form.text("language", lang.clone());
            }
            if !prompt.is_empty() {
                form = form.text("prompt", prompt.clone());
            }
            c.post(format!("{OPENAI_BASE}/audio/transcriptions"))
                .bearer_auth(&key)
                .multipart(form)
        })
        .await?;
    let body = resp.text();
    if !resp.status.is_success() {
        return Err(api_error("OpenAI", resp.status, &body));
    }
    let v: Value = serde_json::from_str(&body).map_err(|e| ProviderError::Api(e.to_string()))?;
    let text = v["text"].as_str().unwrap_or_default().to_string();
    let model_ms = resp
        .headers
        .get("openai-processing-ms")
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.parse().ok());
    Ok(Transcript {
        text: strip_prompt_echo(&text, &prompt),
        request_ms: t.elapsed().as_millis() as u64,
        model_ms,
        route: resp.route.label,
        cost_usd: openai_price_per_min(model).map(|p| p * audio.secs as f64 / 60.0),
        provider: "openai".into(),
        model: model.into(),
    })
}

fn openrouter_headers(rb: reqwest::RequestBuilder, key: &str) -> reqwest::RequestBuilder {
    rb.bearer_auth(key)
        .header("HTTP-Referer", "https://github.com/goya-app")
        .header("X-Title", "Goya")
}

async fn openrouter_stt(net: &Net, s: &Settings, model: &str, audio: &Audio) -> Result<Transcript, ProviderError> {
    let key = secrets::get("openrouter").ok_or(ProviderError::NoKey("OpenRouter".into()))?;
    let prompt = build_prompt(s);
    let b64 = base64::engine::general_purpose::STANDARD.encode(&audio.flac);
    let body = json!({
        "model": model,
        "input_audio": { "data": b64, "format": "flac" },
        "language": s.language,
        "prompt": prompt,
        "temperature": 0,
    });
    let t = Instant::now();
    let resp = net
        .send(s, timeout_for(audio.secs), |c| {
            openrouter_headers(c.post(format!("{OPENROUTER_BASE}/audio/transcriptions")), &key).json(&body)
        })
        .await?;
    let text_body = resp.text();
    if !resp.status.is_success() {
        return Err(api_error("OpenRouter", resp.status, &text_body));
    }
    let v: Value = serde_json::from_str(&text_body).map_err(|e| ProviderError::Api(e.to_string()))?;
    let text = v["text"].as_str().unwrap_or_default().to_string();
    let cost = v["usage"]["cost"].as_f64();
    Ok(Transcript {
        text: strip_prompt_echo(&text, &prompt),
        request_ms: t.elapsed().as_millis() as u64,
        model_ms: None,
        route: resp.route.label,
        cost_usd: cost,
        provider: "openrouter".into(),
        model: model.into(),
    })
}

fn chat_transcribe_instructions(s: &Settings) -> String {
    let vocab = s.vocabulary.trim();
    let lang_rule = match s.language.as_str() {
        "en" => "The speaker primarily speaks English (occasionally mixing other words). Transcribe verbatim in natural, relaxed everyday English.",
        "auto" => "Auto-detect the spoken language (Persian, English, or mixed). Write Persian naturally the way a real person types in chat (keep half-space / نیم‌فاصله like می‌خوام، خانه‌ها, but NEVER use tanwin or diacritics like مثلاً/صرفاً/کسره — write مثلا، صرفا، واقعا). Keep English words/tech brands in Latin script.",
        _ => "The speaker speaks everyday colloquial Persian (Farsi) and often mixes in English words or tech/AI product names (e.g. ChatGPT, Claude, Cursor, CapCut, Gemini, ElevenLabs, Perplexity, Seedance, Veo, Sora, Midjourney, Kling, OpenAI, OpenRouter, Plus, Max, API, VPN). Keep ALL English words and product/brand names in accurate English Latin script — NEVER transliterate them into Persian or mishear them as Persian words (e.g. never write '11 لپ تاپ' for ElevenLabs or 'چت‌جی‌پی‌تی' for ChatGPT).\n- If the speaker speaks English, transcribe in natural English.\n- Write natural, human-sounding Persian exactly as a real person types in Telegram/WhatsApp/chat — NOT stiff, textbook, or AI-sounding prose.\n- Keep the speaker's exact colloquial wording and tone (e.g. می‌خوام، نمی‌شه، بگو، چطوری) — never formalize spoken words.\n- Use normal half-spaces (نیم‌فاصله, e.g. می‌خوام، برنامه‌ای، خانه‌ها).\n- NEVER use Arabic diacritics, harakat, kasra/damma, or tanwin (write مثلا، صرفا، واقعا، حتما، اصلا — NEVER مثلاً، صرفاً، واقعاً).\n- Keep punctuation light and natural like a human typing: avoid robotic over-punctuation, never use semicolons (؛), em-dashes (—), or guillemets («»), and don't force unnecessary commas or a trailing period on short casual messages.",
    };
    format!(
        "You are an ultra-accurate speech-to-text engine.\n\
Transcribe every single word from start to the very last syllable verbatim.\n\
Rules:\n\
- {lang_rule}\n\
- NEVER output timestamps (like 00:01 00:02), speaker labels, quotes, explanations, or translations.\n\
- Output ONLY the exact transcribed text. If there is genuinely no speech, output empty string.{}",
        if vocab.is_empty() { String::new() } else { format!("\nCustom vocabulary that the speaker uses often: {vocab}") }
    )
}

async fn openrouter_chat_audio(net: &Net, s: &Settings, model: &str, audio: &Audio) -> Result<Transcript, ProviderError> {
    let key = secrets::get("openrouter").ok_or(ProviderError::NoKey("OpenRouter".into()))?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&audio.flac);
    let make_body = |with_reasoning: bool| {
        let mut body = json!({
            "model": model,
            "temperature": 0,
            "usage": { "include": true },
            "provider": { "sort": "latency", "allow_fallbacks": true },
            "messages": [
                { "role": "system", "content": chat_transcribe_instructions(s) },
                { "role": "user", "content": [
                    { "type": "text", "text": "Transcribe the complete audio verbatim from start to end." },
                    { "type": "input_audio", "input_audio": { "data": b64, "format": "flac" } }
                ]}
            ]
        });
        if with_reasoning && model.contains("gemini") && model.contains("flash") {
            body["reasoning"] = json!({ "enabled": false });
        }
        body
    };

    let t = Instant::now();
    let mut body = make_body(true);
    let mut resp = net
        .send(s, timeout_for(audio.secs), |c| {
            openrouter_headers(c.post(format!("{OPENROUTER_BASE}/chat/completions")), &key).json(&body)
        })
        .await?;
    let mut text_body = resp.text();
    // Some models reject `reasoning.enabled = false` with 400; transparently retry without it.
    if resp.status.as_u16() == 400 && text_body.to_lowercase().contains("reason") {
        body = make_body(false);
        resp = net
            .send(s, timeout_for(audio.secs), |c| {
                openrouter_headers(c.post(format!("{OPENROUTER_BASE}/chat/completions")), &key).json(&body)
            })
            .await?;
        text_body = resp.text();
    }
    if !resp.status.is_success() {
        return Err(api_error("OpenRouter", resp.status, &text_body));
    }
    let v: Value = serde_json::from_str(&text_body).map_err(|e| ProviderError::Api(e.to_string()))?;
    if let Some(err) = v["error"]["message"].as_str() {
        let code = v["error"]["code"].as_u64().unwrap_or(0);
        if code == 429 || code >= 500 || err.to_lowercase().contains("provider returned error") {
            return Err(ProviderError::Transient(format!("OpenRouter: {err}")));
        }
        return Err(ProviderError::Api(format!("OpenRouter: {err}")));
    }
    let text = v["choices"][0]["message"]["content"].as_str().unwrap_or_default().trim().to_string();
    Ok(Transcript {
        text,
        request_ms: t.elapsed().as_millis() as u64,
        model_ms: None,
        route: resp.route.label,
        cost_usd: v["usage"]["cost"].as_f64(),
        provider: "openrouter".into(),
        model: model.into(),
    })
}

/// gpt-4o-*-transcribe sometimes returns the prompt itself on near-silent audio.
fn strip_prompt_echo(text: &str, prompt: &str) -> String {
    let t = text.trim();
    if !t.is_empty() && (prompt.contains(t) || t.contains("کلمه‌های انگلیسی را با حروف انگلیسی")) {
        return String::new();
    }
    t.to_string()
}

/// Optional LLM cleanup pass: punctuation, fillers, repetitions. Must not change meaning or words.
pub async fn cleanup(net: &Net, s: &Settings, text: &str) -> Result<String, ProviderError> {
    let (base, key_name, label) = match s.cleanup_provider.as_str() {
        "openrouter" => (OPENROUTER_BASE, "openrouter", "OpenRouter"),
        _ => (OPENAI_BASE, "openai", "OpenAI"),
    };
    let key = secrets::get(key_name).ok_or(ProviderError::NoKey(label.into()))?;
    let body = json!({
        "model": s.cleanup_model,
        "temperature": 0,
        "messages": [
            { "role": "system", "content": "You lightly clean up Persian dictation transcripts so they read like a real human typed them in chat. Only: (1) remove filler sounds like اِ، اوم، امم، ااا, (2) remove accidental immediate word repetitions, (3) keep punctuation very light and natural (avoid semicolons ؛, em-dashes —, guillemets «», and unnecessary commas/periods). NEVER use tanwin or diacritics (write مثلا، صرفا، واقعا — never مثلاً، صرفاً). Keep colloquial Persian wording and half-spaces (نیم‌فاصله) intact; do NOT formalize, rephrase, translate, reorder, or replace words. Keep English words in Latin script. Output only the cleaned text." },
            { "role": "user", "content": text }
        ]
    });
    let resp = net
        .send(s, Duration::from_secs(10), |c| {
            let rb = c.post(format!("{base}/chat/completions"));
            let rb = if key_name == "openrouter" { openrouter_headers(rb, &key) } else { rb.bearer_auth(&key) };
            rb.json(&body)
        })
        .await?;
    let b = resp.text();
    if !resp.status.is_success() {
        return Err(api_error(label, resp.status, &b));
    }
    let v: Value = serde_json::from_str(&b).map_err(|e| ProviderError::Api(e.to_string()))?;
    let out = v["choices"][0]["message"]["content"].as_str().unwrap_or_default().trim().to_string();
    // Safety net: if the "cleaned" text drifted too far, keep the original.
    let (a, b2) = (text.chars().count() as f32, out.chars().count() as f32);
    if out.is_empty() || b2 < a * 0.6 || b2 > a * 1.3 {
        return Ok(text.to_string());
    }
    Ok(out)
}

#[derive(Serialize, Clone, Debug)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    /// "transcription" | "chat"
    pub kind: String,
    pub price: Option<String>,
}

pub fn default_openai_models() -> Vec<ModelInfo> {
    ["gpt-4o-mini-transcribe", "gpt-4o-transcribe", "gpt-transcribe", "whisper-1"]
        .iter()
        .map(|m| ModelInfo {
            id: m.to_string(),
            name: m.to_string(),
            kind: "transcription".into(),
            price: openai_price_per_min(m).map(|p| format!("${p}/دقیقه")),
        })
        .collect()
}

pub async fn list_models(net: &Net, s: &Settings, provider: &str) -> Result<Vec<ModelInfo>, ProviderError> {
    match provider {
        "openai" => {
            let mut out = default_openai_models();
            if let Some(key) = secrets::get("openai") {
                let resp = net
                    .send(s, Duration::from_secs(10), |c| c.get(format!("{OPENAI_BASE}/models")).bearer_auth(&key))
                    .await?;
                if resp.status.is_success() {
                    let v: Value = serde_json::from_str(&resp.text()).unwrap_or_default();
                    for m in v["data"].as_array().cloned().unwrap_or_default() {
                        let id = m["id"].as_str().unwrap_or_default().to_string();
                        let ok = (id.contains("transcribe") || id.contains("whisper"))
                            && !id.contains("realtime")
                            && !id.contains("live")
                            && !id.contains("diarize");
                        if ok && !out.iter().any(|x| x.id == id) {
                            out.push(ModelInfo { id: id.clone(), name: id, kind: "transcription".into(), price: None });
                        }
                    }
                }
            }
            Ok(out)
        }
        "openrouter" => {
            let mut out = Vec::new();
            for (q, kind) in [("output_modalities=transcription", "transcription"), ("input_modalities=audio", "chat")] {
                let resp = net
                    .send(s, Duration::from_secs(12), |c| c.get(format!("{OPENROUTER_BASE}/models?{q}")))
                    .await?;
                if !resp.status.is_success() {
                    continue;
                }
                let v: Value = serde_json::from_str(&resp.text()).unwrap_or_default();
                for m in v["data"].as_array().cloned().unwrap_or_default() {
                    let id = m["id"].as_str().unwrap_or_default().to_string();
                    if id.contains(":batch") || id.contains("-tts") {
                        continue;
                    }
                    if kind == "chat" {
                        let outs = m["architecture"]["output_modalities"].to_string();
                        let ins = m["architecture"]["input_modalities"].to_string();
                        if !ins.contains("audio") || !outs.contains("text") {
                            continue;
                        }
                    }
                    if out.iter().any(|x: &ModelInfo| x.id == id) {
                        continue;
                    }
                    let p = &m["pricing"];
                    let price = p["audio"]
                        .as_str()
                        .or(p["prompt"].as_str())
                        .and_then(|x| x.parse::<f64>().ok())
                        .filter(|x| *x > 0.0)
                        .map(|x| format!("${:.2}/M توکن", x * 1e6));
                    out.push(ModelInfo {
                        id,
                        name: m["name"].as_str().unwrap_or_default().to_string(),
                        kind: kind.into(),
                        price,
                    });
                }
            }
            Ok(out)
        }
        _ => Ok(vec![]),
    }
}

/// Pre-opens the TLS connection for the active provider.
pub async fn warm_up(net: &Net, s: &Settings) {
    let url = match s.provider.as_str() {
        "openai" => format!("{OPENAI_BASE}/models"),
        "openrouter" => format!("{OPENROUTER_BASE}/models?output_modalities=transcription"),
        _ => return,
    };
    net.warm(s, &url).await;
}
