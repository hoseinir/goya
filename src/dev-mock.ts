// Dev-only: lets `npm run dev` render the settings UI in a plain browser (no Tauri backend)
// for visual work. Loaded from settings/main.tsx only when import.meta.env.DEV and Tauri is absent.
const now = Date.now();
const mkEntry = (i: number, model: string, total: number, text: string, error?: string) => ({
  id: now - i * 60000,
  ts: new Date(now - i * 60000).toTimeString().slice(0, 8),
  text: error ? "" : text,
  raw: text,
  provider: "openrouter",
  model,
  route: "تنظیمات سیستم",
  cost_usd: 0.0002,
  fallback: false,
  error: error ?? null,
  timings: { audio_secs: 6, trim_secs: 5.8, stop_ms: 1, encode_ms: 3, request_ms: total - 300, model_ms: null, cleanup_ms: 0, paste_ms: 1, total_ms: total, bytes: 120000 },
});
const history = [
  mkEntry(0, "google/gemini-3.8-flash", 2100, "سلام، فردا ساعت ۱۰ جلسه داریم یادت نره"),
  mkEntry(1, "google/gemini-3.8-flash", 0, "", "OpenRouter (502 Bad Gateway): Provider returned an empty response"),
  mkEntry(2, "google/gemini-3.8-flash", 2800, "این فایل رو برای Claude بفرست و بگو نسخه جدید رو چک کنه"),
  mkEntry(3, "google/gemini-3.5-flash-lite", 1700, "ok perfect, send it to me tonight"),
  mkEntry(4, "google/gemini-3.8-flash", 2400, "مواظب باش ها، دیر نکنی"),
];
let settings: any = {
  shortcut: ["Mouse4"], mode: "ptt", provider: "openrouter", openai_model: "gpt-4o-transcribe",
  openrouter_model: "google/gemini-3.8-flash", openrouter_kind: "chat", language: "fa",
  vocabulary: "ChatGPT, Claude, Cursor", digits: "latin", fix_rtl: true, auto_paste: false, sounds: true,
  mic_device: null, mic_always_on: true, cleanup_enabled: false, cleanup_provider: "openrouter",
  cleanup_model: "google/gemini-3.5-flash-lite", network: { mode: "auto", proxy_url: "" },
  fallback_offline: true, local_model: "large-v3-turbo", autostart: true, onboarded: true,
  ui_lang: new URLSearchParams(location.search).get("lang") || "fa",
  theme: new URLSearchParams(location.search).get("theme") || "frost-white",
};
const handlers: Record<string, (a: any) => any> = {
  get_settings: () => settings,
  save_settings: (a) => { settings = a.settings; },
  get_status: () => ({ hotkey_running: true, active_route: "تنظیمات سیستم", platform: "macos" }),
  get_api_key_previews: () => ({ locked: true, openai: null, openrouter: null, openai_configured: false, openrouter_configured: true }),
  list_microphones: () => ["External Microphone", "MacBook Pro Microphone"],
  list_local_models: () => [
    { id: "large-v3-turbo", name: "Whisper Large v3 Turbo (Q5)", filename: "", url: "", size_mb: 574, note: "سریع‌ترین مدل با کیفیت خوب برای فارسی", installed: true, size_on_disk_mb: 547 },
    { id: "large-v3", name: "Whisper Large v3 (Q5)", filename: "", url: "", size_mb: 1080, note: "دقیق‌ترین مدل آفلاین", installed: false, size_on_disk_mb: 0 },
  ],
  local_engine_status: () => ({ has_binary: true, binary_path: "/Applications/Goya.app/Contents/Resources/bin/whisper-cli" }),
  get_history: () => history,
  has_last_audio: () => true,
  get_mic_level: () => ({ level: Math.random() * 0.5, open: true, callbacks: 10 }),
  check_mic_permission: () => "authorized",
  list_models: () => [],
  test_network: () => [],
  "plugin:event|listen": () => Math.floor(Math.random() * 1e6),
  "plugin:event|unlisten": () => null,
  "plugin:window|is_visible": () => true,
  "plugin:macos-permissions|check_accessibility_permission": () => true,
  "plugin:macos-permissions|check_input_monitoring_permission": () => true,
};
let cb = 0;
(window as any).__TAURI_INTERNALS__ = {
  metadata: { currentWindow: { label: "settings" }, currentWebview: { label: "settings", windowLabel: "settings" } },
  transformCallback: () => ++cb,
  invoke: async (cmd: string, args: any) => {
    const h = handlers[cmd];
    if (!h) {
      console.debug("[dev-mock] unhandled", cmd, args);
      return null;
    }
    return h(args || {});
  },
};
(window as any).__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
export {};
