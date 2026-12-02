//! Smart networking for Iran: tries the right route automatically so it works whether the VPN
//! is on (system proxy / TUN), a local proxy app is running (v2rayN, Clash, Hiddify, NekoRay…),
//! or everything is off (then online fails fast and the engine falls back to offline).
//!
//! Routes in "auto" mode, in order (the last route that worked is always tried first):
//!   1. system  – OS proxy settings (what browsers use; with a TUN VPN this is effectively direct)
//!   2. local proxies detected on 127.0.0.1 (common ports of popular clients)
//!   3. direct  – no proxy at all
use parking_lot::Mutex;
use reqwest::{Client, RequestBuilder, StatusCode};
use serde::Serialize;
use std::collections::HashMap;
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use crate::settings::Settings;

#[derive(Clone, Debug, Serialize)]
pub struct Route {
    pub key: String,
    pub label: String,
    #[serde(skip)]
    proxy: Option<String>,
    #[serde(skip)]
    system: bool,
}

impl Route {
    fn direct() -> Self {
        Self { key: "direct".into(), label: "مستقیم (بدون پراکسی)".into(), proxy: None, system: false }
    }
    fn system() -> Self {
        Self { key: "system".into(), label: "تنظیمات سیستم".into(), proxy: None, system: true }
    }
    fn proxy(url: &str, label: String) -> Self {
        Self { key: format!("proxy:{url}"), label, proxy: Some(url.to_string()), system: false }
    }
}

/// (port, scheme, client name) — common local proxy ports.
const LOCAL_PORTS: &[(u16, &str, &str)] = &[
    (10808, "socks5h", "v2rayN"),
    (10809, "http", "v2rayN"),
    (7890, "http", "Clash"),
    (7897, "http", "Clash Verge"),
    (12334, "http", "Hiddify"),
    (2080, "http", "NekoRay"),
    (20171, "http", "v2rayA"),
    (20170, "socks5h", "v2rayA"),
    (1080, "socks5h", "SOCKS"),
    (8889, "http", "Proxy"),
];

pub struct NetResponse {
    pub status: StatusCode,
    pub headers: reqwest::header::HeaderMap,
    pub body: bytes::Bytes,
    pub route: Route,
    #[allow(dead_code)]
    pub elapsed: Duration,
}

impl NetResponse {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).to_string()
    }
}

#[derive(Debug)]
pub enum NetError {
    /// Every route failed to connect or was geo-blocked.
    Unreachable(String),
    Other(String),
}

impl std::fmt::Display for NetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NetError::Unreachable(s) => write!(f, "اتصال برقرار نشد: {s}"),
            NetError::Other(s) => write!(f, "{s}"),
        }
    }
}

#[derive(Default)]
pub struct Net {
    clients: Mutex<HashMap<String, Client>>,
    last_good: Mutex<Option<String>>,
}

fn port_open(port: u16) -> bool {
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    TcpStream::connect_timeout(&addr, Duration::from_millis(80)).is_ok()
}

pub fn detect_local_proxies() -> Vec<Route> {
    let handles: Vec<_> = LOCAL_PORTS
        .iter()
        .map(|(p, scheme, name)| {
            let (p, scheme, name) = (*p, *scheme, *name);
            std::thread::spawn(move || {
                port_open(p).then(|| Route::proxy(&format!("{scheme}://127.0.0.1:{p}"), format!("{name} ({p})")))
            })
        })
        .collect();
    handles.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
}

fn is_geo_block(status: StatusCode, body: &str) -> bool {
    if status == StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS {
        return true;
    }
    if status == StatusCode::FORBIDDEN {
        let b = body.to_lowercase();
        return b.contains("unsupported_country")
            || b.contains("country, region, or territory")
            || b.contains("not available in your")
            || b.contains("access denied")
            || b.contains("security policy")
            || b.contains("cloudflare")
            || b.contains("<html");
    }
    false
}

impl Net {
    pub fn candidates(&self, s: &Settings) -> Vec<Route> {
        let mut v = match s.network.mode.as_str() {
            "direct" => vec![Route::direct()],
            "system" => vec![Route::system()],
            "manual" if !s.network.proxy_url.trim().is_empty() => {
                let mut u = s.network.proxy_url.trim().to_string();
                if u.starts_with("socks5://") {
                    u = u.replacen("socks5://", "socks5h://", 1); // resolve DNS through the proxy
                }
                if !u.contains("://") {
                    u = format!("http://{u}");
                }
                vec![Route::proxy(&u, format!("دستی ({u})"))]
            }
            _ => {
                let mut v = vec![Route::system()];
                v.extend(detect_local_proxies());
                v.push(Route::direct());
                v
            }
        };
        if let Some(last) = self.last_good.lock().clone() {
            if let Some(i) = v.iter().position(|r| r.key == last) {
                let r = v.remove(i);
                v.insert(0, r);
            }
        }
        v
    }

    fn client(&self, r: &Route) -> Result<Client, String> {
        if let Some(c) = self.clients.lock().get(&r.key) {
            return Ok(c.clone());
        }
        let mut b = Client::builder()
            .connect_timeout(Duration::from_millis(2500))
            .pool_idle_timeout(Duration::from_secs(120))
            .tcp_keepalive(Duration::from_secs(30))
            .tcp_nodelay(true)
            // API keys only ever travel over TLS validated against the bundled Mozilla roots
            // (rustls + webpki-roots): a user-installed MITM root CA cannot read them.
            .https_only(true);
        if let Some(p) = &r.proxy {
            b = b.no_proxy().proxy(reqwest::Proxy::all(p).map_err(|e| e.to_string())?);
        } else if !r.system {
            b = b.no_proxy();
        }
        let c = b.build().map_err(|e| e.to_string())?;
        self.clients.lock().insert(r.key.clone(), c.clone());
        Ok(c)
    }

    /// Sends a request, transparently trying the next route on connect errors / geo-blocks.
    pub async fn send<F>(&self, s: &Settings, timeout: Duration, build: F) -> Result<NetResponse, NetError>
    where
        F: Fn(&Client) -> RequestBuilder,
    {
        let mut errors = Vec::new();
        for route in self.candidates(s) {
            let client = match self.client(&route) {
                Ok(c) => c,
                Err(e) => {
                    errors.push(format!("{}: {e}", route.label));
                    continue;
                }
            };
            let t = Instant::now();
            match build(&client).timeout(timeout).send().await {
                Ok(resp) => {
                    let status = resp.status();
                    let headers = resp.headers().clone();
                    let body = match resp.bytes().await {
                        Ok(b) => b,
                        Err(e) => {
                            errors.push(format!("{}: {e}", route.label));
                            continue;
                        }
                    };
                    let text = String::from_utf8_lossy(&body);
                    if is_geo_block(status, &text) {
                        log::warn!("route {} geo-blocked ({status})", route.label);
                        errors.push(format!("{}: ایران مسدود است (403)", route.label));
                        self.forget(&route);
                        continue;
                    }
                    *self.last_good.lock() = Some(route.key.clone());
                    return Ok(NetResponse { status, headers, body, route, elapsed: t.elapsed() });
                }
                Err(e) => {
                    let retryable = e.is_connect() || e.is_timeout() || e.is_request();
                    log::warn!("route {} failed: {e:?}", route.label);
                    self.forget(&route);
                    if !retryable {
                        return Err(NetError::Other(e.to_string()));
                    }
                    errors.push(format!("{}: {}", route.label, short_err(&e)));
                }
            }
        }
        Err(NetError::Unreachable(errors.join(" | ")))
    }

    fn forget(&self, r: &Route) {
        let mut lg = self.last_good.lock();
        if lg.as_deref() == Some(r.key.as_str()) {
            *lg = None;
        }
        // Evict failed system/proxy client so turning a Windows/macOS VPN or system proxy ON/OFF mid-session takes effect immediately
        if r.system || r.proxy.is_some() {
            self.clients.lock().remove(&r.key);
        }
    }

    /// Opens a pooled TLS connection to `url` ahead of time (called when recording starts),
    /// so the upload starts immediately when the key is released.
    pub async fn warm(&self, s: &Settings, url: &str) {
        let _ = self
            .send(s, Duration::from_secs(6), |c| c.head(url))
            .await;
    }

    /// For the settings "test connection" button.
    pub async fn test_all(&self, s: &Settings) -> Vec<serde_json::Value> {
        let mut out = Vec::new();
        for route in self.candidates(s) {
            let Ok(client) = self.client(&route) else { continue };
            let mut row = serde_json::json!({ "route": route.label });
            for (name, url) in [("openai", "https://api.openai.com/v1/models"), ("openrouter", "https://openrouter.ai/api/v1/models?output_modalities=transcription")] {
                let t = Instant::now();
                let res = client.get(url).timeout(Duration::from_secs(8)).send().await;
                let v = match res {
                    Ok(r) => {
                        let st = r.status();
                        let body = r.text().await.unwrap_or_default();
                        if is_geo_block(st, &body) {
                            serde_json::json!({ "ok": false, "msg": "مسدود (IP ایران)" })
                        } else {
                            serde_json::json!({ "ok": true, "ms": t.elapsed().as_millis() as u64 })
                        }
                    }
                    Err(e) => serde_json::json!({ "ok": false, "msg": short_err(&e) }),
                };
                row[name] = v;
            }
            out.push(row);
        }
        out
    }

    pub fn active_route_label(&self, s: &Settings) -> Option<String> {
        let lg = self.last_good.lock().clone()?;
        self.candidates(s).into_iter().find(|r| r.key == lg).map(|r| r.label)
    }
}

fn short_err(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "زمان تمام شد".into()
    } else if e.is_connect() {
        "وصل نشد".into()
    } else {
        e.to_string().chars().take(80).collect()
    }
}
