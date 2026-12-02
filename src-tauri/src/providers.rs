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
    if low.contains("zdr") || low.contains("guardrail restrictions") {
        return ProviderError::Api(
            "OpenRouter: این مدل به‌دلیل فعال بودن ZDR در تنظیمات حریم خصوصی OpenRouter مسدود است (openrouter.ai/settings/privacy)".into(),
        );
    }
    if status.as_u16() == 404 && (low.contains("no longer available") || low.contains("no provider serves")) {
        return ProviderError::Api(
            "OpenRouter: این مدل دیگر در دسترس نیست — از تنظیمات مدل جدیدتری انتخاب کنید".into(),
        );
    }
    if status.as_u16() == 429 || status.is_server_error() {
        return ProviderError::Transient(format!("{provider} ({status}): {msg}"));
    }
    ProviderError::Api(format!("{provider} ({status}): {msg}"))
}

fn timeout_for(secs: f32) -> Duration {
    Duration::from_secs_f32(15.0 + secs * 0.5)
}

/// How long to wait before firing a duplicate (hedged) request. Measured Gemini 3 Flash latency
/// is ~3 s for short clips and ~4 s for 37 s clips, so anything well past that is a stuck
/// upstream/provider and a fresh request usually wins.
fn hedge_after(secs: f32) -> Duration {
    // ≈1.3× the healthy median (short ≈2.5 s, 37 s clip ≈4.5 s). A duplicate costs ~$0.0002.
    Duration::from_secs_f32((3.2 + secs * 0.08).min(9.0))
}

async fn transcribe_once(
    net: &Net,
    s: &Settings,
    provider: &str,
    model: &str,
    kind: &str,
    audio: &Audio,
    hedge: bool,
) -> Result<Transcript, ProviderError> {
    match provider {
        "openai" => openai_transcribe(net, s, model, audio).await,
        "openrouter" if kind == "transcription" => openrouter_stt(net, s, model, audio).await,
        "openrouter" => openrouter_chat_audio(net, s, model, audio, hedge).await,
        other => Err(ProviderError::Api(format!("provider ناشناخته: {other}"))),
    }
}

/// Runs one request; if it hasn't answered within `hedge_after`, starts an identical second
/// request in parallel and returns whichever succeeds first. Cuts the 15–45 s tail latencies.
async fn transcribe_hedged(
    net: &Net,
    s: &Settings,
    provider: &str,
    model: &str,
    kind: &str,
    audio: &Audio,
) -> Result<Transcript, ProviderError> {
    let first = transcribe_once(net, s, provider, model, kind, audio, false);
    tokio::pin!(first);
    tokio::select! {
        r = &mut first => return r,
        _ = tokio::time::sleep(hedge_after(audio.secs)) => {}
    }
    log::warn!(
        "no answer from {provider}/{model} after {:.1}s — sending hedged backup request",
        hedge_after(audio.secs).as_secs_f32()
    );
    let second = transcribe_once(net, s, provider, model, kind, audio, true);
    tokio::pin!(second);
    tokio::select! {
        r = &mut first => match r {
            Ok(tr) => Ok(tr),
            Err(_) => second.await.map(|mut tr| { tr.route = format!("{} (hedge)", tr.route); tr }),
        },
        r = &mut second => match r {
            Ok(mut tr) => { tr.route = format!("{} (hedge)", tr.route); Ok(tr) }
            Err(_) => first.await,
        },
    }
}

pub async fn transcribe(
    net: &Net,
    s: &Settings,
    provider: &str,
    model: &str,
    kind: &str,
    audio: &Audio,
) -> Result<Transcript, ProviderError> {
    // Hard overall budget so route fallbacks × retries × hedges can never hang for minutes;
    // on expiry the engine can still fall back to offline.
    let budget = timeout_for(audio.secs).mul_f32(1.6);
    let work = async {
        let mut last_err = None;
        for attempt in 0..3u64 {
            match transcribe_hedged(net, s, provider, model, kind, audio).await {
                Ok(tr) => return Ok(tr),
                Err(ProviderError::Transient(e)) if attempt < 2 => {
                    log::warn!("transient API error (attempt {}): {e} — retrying…", attempt + 1);
                    last_err = Some(ProviderError::Transient(e));
                    // 429 "could not verify credits" / 502 empty response need a real pause
                    tokio::time::sleep(Duration::from_millis(500 + 900 * attempt)).await;
                }
                Err(e) => return Err(e),
            }
        }
        Err(last_err.unwrap_or_else(|| ProviderError::Api("خطای نامشخص".into())))
    };
    match tokio::time::timeout(budget, work).await {
        Ok(r) => r,
        Err(_) => {
            log::warn!("transcription budget of {:.0}s exceeded", budget.as_secs_f32());
            Err(ProviderError::Network(format!(
                "پاسخی در {:.0} ثانیه نیامد — اینترنت/VPN را چک کنید",
                budget.as_secs_f32()
            )))
        }
    }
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
    // WAV is universally supported by all OpenRouter STT endpoints (Gemini, ElevenLabs, Whisper, Voxtral, OpenAI)
    let b64 = base64::engine::general_purpose::STANDARD.encode(&audio.wav);
    let mut body = json!({
        "model": model,
        "input_audio": { "data": b64, "format": "wav" },
        "temperature": 0,
    });
    if !s.language.is_empty() && s.language != "auto" {
        body["language"] = json!(s.language);
    }
    if !prompt.is_empty() {
        body["prompt"] = json!(prompt);
    }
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
    if v["error"]["message"].as_str().is_some() {
        return Err(api_error("OpenRouter", reqwest::StatusCode::BAD_REQUEST, &text_body));
    }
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

/// How we ask the model not to "think" before transcribing. Thinking adds 1.5–5 s and hundreds of
/// tokens for zero transcription benefit.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Reasoning {
    /// `{"enabled": false}` — works on Gemini 2.x Flash.
    Disable,
    /// `{"effort": "minimal"}` — Gemini 3.x (thinking can't be disabled there: 400 "Reasoning is mandatory").
    Minimal,
    Low,
    /// Don't send the field at all.
    Omit,
}

impl Reasoning {
    fn json(self) -> Option<Value> {
        match self {
            Reasoning::Disable => Some(json!({ "enabled": false })),
            Reasoning::Minimal => Some(json!({ "effort": "minimal" })),
            Reasoning::Low => Some(json!({ "effort": "low" })),
            Reasoning::Omit => None,
        }
    }
    fn next(self) -> Option<Reasoning> {
        match self {
            Reasoning::Disable => Some(Reasoning::Minimal),
            Reasoning::Minimal => Some(Reasoning::Low),
            Reasoning::Low => Some(Reasoning::Omit),
            Reasoning::Omit => None,
        }
    }
}

/// Remembers which reasoning setting each model accepted, so a rejected setting costs a 400
/// round-trip (and a full re-upload) only once per app run instead of on every dictation.
static REASONING_OK: once_cell::sync::Lazy<parking_lot::Mutex<std::collections::HashMap<String, Reasoning>>> =
    once_cell::sync::Lazy::new(Default::default);

fn initial_reasoning(model: &str) -> Reasoning {
    if let Some(r) = REASONING_OK.lock().get(model) {
        return *r;
    }
    if !model.starts_with("google/gemini") {
        Reasoning::Omit
    } else if model.starts_with("google/gemini-2") {
        Reasoning::Disable
    } else {
        Reasoning::Minimal
    }
}

/// OpenRouter provider routing. The first request lets OpenRouter pick the lowest-latency
/// endpoint. The hedged backup is pinned to a *different* upstream (Google AI Studio for Gemini),
/// because a stall is usually provider-side: measured 2026-12-02, Vertex showed 54–83 % 30-min
/// uptime and 3.3–8.3 s swings while AI Studio stayed at 100 %. Same model, uncorrelated failure.
fn provider_routing(model: &str, hedge: bool) -> Value {
    if hedge && model.starts_with("google/") {
        json!({ "order": ["google-ai-studio", "google-vertex"], "allow_fallbacks": true })
    } else {
        json!({ "sort": "latency", "allow_fallbacks": true })
    }
}

async fn openrouter_chat_audio(
    net: &Net,
    s: &Settings,
    model: &str,
    audio: &Audio,
    hedge: bool,
) -> Result<Transcript, ProviderError> {
    let key = secrets::get("openrouter").ok_or(ProviderError::NoKey("OpenRouter".into()))?;
    // OpenAI chat audio models (gpt-audio, gpt-audio-mini) only accept wav/mp3 and reject flac.
    let prefer_wav = model.starts_with("openai/");
    let make_body = |reasoning: Reasoning, use_wav: bool| {
        let (raw, fmt) = if use_wav {
            (&audio.wav, "wav")
        } else {
            (&audio.flac, "flac")
        };
        let b64 = base64::engine::general_purpose::STANDARD.encode(raw);
        let mut body = json!({
            "model": model,
            "temperature": 0,
            "usage": { "include": true },
            "provider": provider_routing(model, hedge),
            "messages": [
                { "role": "system", "content": chat_transcribe_instructions(s) },
                { "role": "user", "content": [
                    { "type": "text", "text": "Transcribe the complete audio verbatim from start to end." },
                    { "type": "input_audio", "input_audio": { "data": b64, "format": fmt } }
                ]}
            ]
        });
        if let Some(r) = reasoning.json() {
            body["reasoning"] = r;
        }
        body
    };

    let t = Instant::now();
    let mut use_wav = prefer_wav;
    let mut reasoning = initial_reasoning(model);
    let mut attempt = 0;
    let (resp, text_body) = loop {
        let body = make_body(reasoning, use_wav);
        let resp = net
            .send(s, timeout_for(audio.secs), |c| {
                openrouter_headers(c.post(format!("{OPENROUTER_BASE}/chat/completions")), &key).json(&body)
            })
            .await?;
        let text_body = resp.text();
        if resp.status.as_u16() != 400 || attempt >= 3 {
            break (resp, text_body);
        }
        // Some models reject a reasoning setting or `flac` with 400; adjust and retry (logged —
        // each retry re-uploads the whole clip).
        let low = text_body.to_lowercase();
        let next_reason = if low.contains("reason") { reasoning.next() } else { None };
        let retry_wav = !use_wav && (low.contains("flac") || low.contains("format") || low.contains("audio"));
        if next_reason.is_none() && !retry_wav {
            break (resp, text_body);
        }
        log::warn!(
            "{model} rejected request (reasoning={reasoning:?}, wav={use_wav}): {} — retrying",
            text_body.chars().take(160).collect::<String>()
        );
        if let Some(r) = next_reason {
            reasoning = r;
        }
        if retry_wav {
            use_wav = true;
        }
        attempt += 1;
    };
    if resp.status.is_success() {
        REASONING_OK.lock().insert(model.to_string(), reasoning);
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
        return Err(api_error("OpenRouter", reqwest::StatusCode::BAD_REQUEST, &text_body));
    }
    if let Some(rt) = v["usage"]["completion_tokens_details"]["reasoning_tokens"].as_u64().filter(|n| *n > 0) {
        log::warn!("{model} spent {rt} reasoning tokens (reasoning={reasoning:?}) — slower than necessary");
    }
    let msg_content = &v["choices"][0]["message"]["content"];
    let text = if let Some(s) = msg_content.as_str() {
        s.trim().to_string()
    } else if let Some(arr) = msg_content.as_array() {
        arr.iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("")
            .trim()
            .to_string()
    } else {
        String::new()
    };
    let upstream = v["provider"].as_str().unwrap_or_default();
    Ok(Transcript {
        text,
        request_ms: t.elapsed().as_millis() as u64,
        model_ms: None,
        route: if upstream.is_empty() { resp.route.label } else { format!("{} → {upstream}", resp.route.label) },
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
    let model = if key_name == "openrouter" && !s.cleanup_model.contains('/') {
        "google/gemini-3.5-flash-lite"
    } else {
        s.cleanup_model.as_str()
    };
    let mut body = json!({
        "model": model,
        "temperature": 0,
        "messages": [
            { "role": "system", "content": "You lightly clean up Persian dictation transcripts so they read like a real human typed them in chat. Only: (1) remove filler sounds like اِ، اوم، امم، ااا, (2) remove accidental immediate word repetitions, (3) keep punctuation very light and natural (avoid semicolons ؛, em-dashes —, guillemets «», and unnecessary commas/periods). NEVER use tanwin or diacritics (write مثلا، صرفا، واقعا — never مثلاً، صرفاً). Keep colloquial Persian wording and half-spaces (نیم‌فاصله) intact; do NOT formalize, rephrase, translate, reorder, or replace words. Keep English words in Latin script. Output only the cleaned text." },
            { "role": "user", "content": text }
        ]
    });
    if key_name == "openrouter" {
        if let Some(r) = initial_reasoning(model).json() {
            body["reasoning"] = r;
        }
    }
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
    [
        ("gpt-transcribe", "GPT Transcribe (جدیدترین و دقیق)"),
        ("gpt-4o-transcribe", "GPT-4o Transcribe (دقت بالا)"),
        ("gpt-4o-mini-transcribe", "GPT-4o Mini Transcribe (سریع و ارزان)"),
        ("whisper-1", "Whisper 1 (کلاسیک)"),
    ]
    .iter()
    .map(|(id, name)| ModelInfo {
        id: (*id).to_string(),
        name: (*name).to_string(),
        kind: "transcription".into(),
        price: openai_price_per_min(id).map(|p| format!("${p}/min")),
    })
    .collect()
}

/// Curated, verified, ordered OpenRouter models optimized for Persian + English voice typing.
/// Ordered from best overall quality -> best value/speed -> top dedicated STT -> Whisper/GPT.
pub fn curated_openrouter_models() -> Vec<ModelInfo> {
    [
        ("google/gemini-3.8-flash", "Gemini 3.8 Flash", "chat", Some("$0.82/M")),
        ("google/gemini-3.5-flash-lite", "Gemini 3.5 Flash Lite", "chat", Some("$0.30/M")),
        ("google/gemini-3.7-flash", "Gemini 3.7 Flash", "chat", Some("$0.75/M")),
        ("google/gemini-3.1-flash-lite", "Gemini 3.1 Flash Lite", "chat", Some("$0.50/M")),
        ("google/gemini-2.5-flash-lite", "Gemini 2.5 Flash Lite", "chat", Some("$0.30/M")),
        ("google/gemini-3.5-transcribe", "Gemini 3.5 Transcribe", "transcription", Some("STT")),
        ("elevenlabs/scribe-v2", "ElevenLabs Scribe v2", "transcription", Some("STT")),
        ("openai/whisper-large-v3-turbo", "OpenAI Whisper v3 Turbo", "transcription", Some("فوق‌العاده ارزان")),
        ("openai/whisper-large-v3", "OpenAI Whisper v3", "transcription", Some("ارزان")),
        ("mistralai/voxtral-mini-transcribe-3-0", "Mistral Voxtral Mini 3", "transcription", Some("STT")),
        ("qwen/qwen3.8-omni-flash", "Qwen 3.8 Omni Flash", "chat", Some("$0.15/M")),
        ("openai/gpt-4o-mini-transcribe", "OpenAI GPT-4o Mini Transcribe", "transcription", Some("ZDR off")),
        ("openai/gpt-4o-transcribe", "OpenAI GPT-4o Transcribe", "transcription", Some("ZDR off")),
        ("openai/gpt-audio-mini", "OpenAI GPT Audio Mini", "chat", Some("ZDR off")),
    ]
    .iter()
    .map(|(id, name, kind, price)| ModelInfo {
        id: (*id).to_string(),
        name: (*name).to_string(),
        kind: (*kind).to_string(),
        price: price.map(String::from),
    })
    .collect()
}

pub async fn list_models(net: &Net, s: &Settings, provider: &str) -> Result<Vec<ModelInfo>, ProviderError> {
    match provider {
        "openai" => {
            // Return only clean, verified OpenAI transcription models (skip dated snapshots / diarize / realtime)
            let mut out = default_openai_models();
            if let Some(key) = secrets::get("openai") {
                if let Ok(resp) = net
                    .send(s, Duration::from_secs(10), |c| c.get(format!("{OPENAI_BASE}/models")).bearer_auth(&key))
                    .await
                {
                    if resp.status.is_success() {
                        let v: Value = serde_json::from_str(&resp.text()).unwrap_or_default();
                        let live: std::collections::HashSet<String> = v["data"]
                            .as_array()
                            .cloned()
                            .unwrap_or_default()
                            .into_iter()
                            .filter_map(|m| m["id"].as_str().map(String::from))
                            .collect();
                        if !live.is_empty() {
                            out.retain(|m| live.contains(&m.id));
                        }
                    }
                }
            }
            if out.is_empty() {
                out = default_openai_models();
            }
            Ok(out)
        }
        "openrouter" => {
            let mut live_prices: std::collections::HashMap<String, Option<String>> = std::collections::HashMap::new();
            let mut live_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
            let mut newer_gemini_flash: Vec<ModelInfo> = Vec::new();

            for (q, kind) in [("output_modalities=transcription", "transcription"), ("input_modalities=audio", "chat")] {
                let Ok(resp) = net
                    .send(s, Duration::from_secs(12), |c| c.get(format!("{OPENROUTER_BASE}/models?{q}")))
                    .await
                else {
                    continue;
                };
                if !resp.status.is_success() {
                    continue;
                }
                let v: Value = serde_json::from_str(&resp.text()).unwrap_or_default();
                for m in v["data"].as_array().cloned().unwrap_or_default() {
                    let id = m["id"].as_str().unwrap_or_default().to_string();
                    if id.is_empty() || id.contains(":batch") || id.contains("-tts") || id.starts_with('~') {
                        continue;
                    }
                    if kind == "chat" {
                        let outs = m["architecture"]["output_modalities"].to_string();
                        let ins = m["architecture"]["input_modalities"].to_string();
                        if !ins.contains("audio") || !outs.contains("text") {
                            continue;
                        }
                    }
                    let p = &m["pricing"];
                    let price = p["audio"]
                        .as_str()
                        .or(p["prompt"].as_str())
                        .and_then(|x| x.parse::<f64>().ok())
                        .filter(|x| *x > 0.0)
                        .map(|x| format!("${:.2}/M", x * 1e6));
                    live_ids.insert(id.clone());
                    live_prices.insert(id.clone(), price.clone());

                    // Auto-surface any brand-new future Google Gemini Flash audio model (non-preview/batch)
                    if kind == "chat"
                        && id.starts_with("google/gemini-")
                        && id.contains("-flash")
                        && !id.contains("preview")
                        && !curated_openrouter_models().iter().any(|c| c.id == id)
                    {
                        newer_gemini_flash.push(ModelInfo {
                            id: id.clone(),
                            name: m["name"].as_str().unwrap_or(&id).replace("Google: ", ""),
                            kind: "chat".into(),
                            price,
                        });
                    }
                }
            }

            let mut out: Vec<ModelInfo> = Vec::new();
            // Add any brand-new future Gemini Flash releases right at the top
            for m in newer_gemini_flash {
                if !out.iter().any(|x| x.id == m.id) {
                    out.push(m);
                }
            }
            for mut m in curated_openrouter_models() {
                // If we successfully queried OpenRouter, drop any model that OpenRouter has retired
                if !live_ids.is_empty() && !live_ids.contains(&m.id) {
                    continue;
                }
                if let Some(Some(p)) = live_prices.get(&m.id) {
                    if m.kind == "chat" && !m.id.starts_with("openai/gpt-audio") {
                        m.price = Some(p.clone());
                    }
                }
                out.push(m);
            }
            if out.is_empty() {
                out = curated_openrouter_models();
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

#[cfg(test)]
mod live_tests {
    use super::*;

    /// Live latency check against OpenRouter (uses the build's API key, costs a fraction of a cent).
    /// GOYA_BENCH_DIR=<dir with short.flac/short.wav/long.flac/long.wav> cargo test live_gemini -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn live_gemini() {
        let dir = std::env::var("GOYA_BENCH_DIR").expect("GOYA_BENCH_DIR");
        let net = Net::default();
        let s = Settings::default();
        let model = std::env::var("GOYA_BENCH_MODEL").unwrap_or_else(|_| "google/gemini-3.8-flash".into());
        for clip in ["short", "long", "short", "long"] {
            let flac = std::fs::read(format!("{dir}/{clip}.flac")).unwrap();
            let wav = std::fs::read(format!("{dir}/{clip}.wav")).unwrap();
            let secs = (wav.len() as f32 - 44.0) / 32000.0;
            let a = Audio { flac, wav, secs };
            let t = Instant::now();
            let r = transcribe(&net, &s, "openrouter", &model, "chat", &a).await;
            match r {
                Ok(tr) => println!("{clip} {secs:.1}s audio -> {} ms total (req {} ms): {:?}", t.elapsed().as_millis(), tr.request_ms, tr.text.chars().take(50).collect::<String>()),
                Err(e) => println!("{clip}: ERROR {e}"),
            }
            println!("  reasoning cache: {:?}", REASONING_OK.lock().get(&model));
        }
    }
}
