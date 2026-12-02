import { useEffect, useState, useCallback, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  checkAccessibilityPermission,
  requestAccessibilityPermission,
  checkInputMonitoringPermission,
  requestInputMonitoringPermission,
} from "tauri-plugin-macos-permissions-api";
import {
  Settings,
  HistoryEntry,
  ModelInfo,
  LocalModel,
  CompareTarget,
  CompareResult,
  KeyPreviews,
  UiLang,
  ThemeId,
  formatShortcut,
} from "../types";
import { t, THEMES } from "../i18n";
import { IconGeneral, IconModels, IconOffline, IconCompare, IconNetwork, IconHistory } from "./icons";

type Tab = "general" | "models" | "offline" | "compare" | "network" | "history";

const DEFAULT_OPENAI: ModelInfo[] = [
  { id: "gpt-transcribe", name: "GPT Transcribe", kind: "transcription", price: "$0.0045/min" },
  { id: "gpt-4o-transcribe", name: "GPT-4o Transcribe", kind: "transcription", price: "$0.006/min" },
  { id: "gpt-4o-mini-transcribe", name: "GPT-4o Mini Transcribe", kind: "transcription", price: "$0.003/min" },
  { id: "whisper-1", name: "Whisper 1", kind: "transcription", price: "$0.006/min" },
];

const DEFAULT_OPENROUTER: ModelInfo[] = [
  { id: "google/gemini-3.8-flash", name: "Gemini 3.8 Flash ★", kind: "chat", price: "$0.82/M" },
  { id: "google/gemini-3.5-flash-lite", name: "Gemini 3.5 Flash Lite (Fast & Cheap)", kind: "chat", price: "$0.30/M" },
  { id: "google/gemini-3.7-flash", name: "Gemini 3.7 Flash", kind: "chat", price: "$0.75/M" },
  { id: "google/gemini-3.1-flash-lite", name: "Gemini 3.1 Flash Lite", kind: "chat", price: "$0.50/M" },
  { id: "google/gemini-2.5-flash-lite", name: "Gemini 2.5 Flash Lite", kind: "chat", price: "$0.30/M" },
  { id: "google/gemini-3.5-transcribe", name: "Gemini 3.5 Transcribe", kind: "transcription", price: "STT" },
  { id: "elevenlabs/scribe-v2", name: "ElevenLabs Scribe v2", kind: "transcription", price: "STT" },
  { id: "openai/whisper-large-v3-turbo", name: "OpenAI Whisper v3 Turbo", kind: "transcription", price: "Ultra-Cheap" },
  { id: "openai/whisper-large-v3", name: "OpenAI Whisper v3", kind: "transcription", price: "Cheap" },
  { id: "mistralai/voxtral-mini-transcribe-3-0", name: "Mistral Voxtral Mini 3", kind: "transcription", price: "STT" },
  { id: "qwen/qwen3.8-omni-flash", name: "Qwen 3.8 Omni Flash", kind: "chat", price: "$0.15/M" },
  { id: "openai/gpt-4o-mini-transcribe", name: "OpenAI GPT-4o Mini Transcribe", kind: "transcription", price: "ZDR off" },
  { id: "openai/gpt-4o-transcribe", name: "OpenAI GPT-4o Transcribe", kind: "transcription", price: "ZDR off" },
  { id: "openai/gpt-audio-mini", name: "OpenAI GPT Audio Mini", kind: "chat", price: "ZDR off" },
];

const MAX_COMPARE_MODELS = 8;

const TOP6_COMPARE_PRESET: CompareTarget[] = [
  { provider: "openrouter", model: "google/gemini-3.8-flash", kind: "chat" },
  { provider: "openrouter", model: "google/gemini-3.5-flash-lite", kind: "chat" },
  { provider: "openrouter", model: "google/gemini-3.7-flash", kind: "chat" },
  { provider: "openrouter", model: "google/gemini-3.5-transcribe", kind: "transcription" },
  { provider: "openrouter", model: "elevenlabs/scribe-v2", kind: "transcription" },
  { provider: "openrouter", model: "openai/whisper-large-v3-turbo", kind: "transcription" },
];

function Switch({ on, onChange }: { on: boolean; onChange: (v: boolean) => void }) {
  return <button type="button" className={`switch ${on ? "on" : ""}`} onClick={() => onChange(!on)} />;
}

const MODIFIER_NAMES = new Set([
  "ShiftLeft",
  "ShiftRight",
  "ControlLeft",
  "ControlRight",
  "Alt",
  "AltGr",
  "MetaLeft",
  "MetaRight",
  "Function",
  "CapsLock",
]);

function domCodeToKeyName(code: string): string | null {
  const map: Record<string, string> = {
    AltLeft: "Alt",
    AltRight: "AltGr",
    ControlLeft: "ControlLeft",
    ControlRight: "ControlRight",
    ShiftLeft: "ShiftLeft",
    ShiftRight: "ShiftRight",
    MetaLeft: "MetaLeft",
    MetaRight: "MetaRight",
    CapsLock: "CapsLock",
    Space: "Space",
    Enter: "Return",
    NumpadEnter: "KpReturn",
    Tab: "Tab",
    Escape: "Escape",
    Backspace: "Backspace",
    Backquote: "BackQuote",
    Minus: "Minus",
    Equal: "Equal",
    BracketLeft: "LeftBracket",
    BracketRight: "RightBracket",
    Backslash: "BackSlash",
    Semicolon: "SemiColon",
    Quote: "Quote",
    Comma: "Comma",
    Period: "Dot",
    Slash: "Slash",
    IntlBackslash: "IntlBackslash",
    Insert: "Insert",
    Delete: "Delete",
    Home: "Home",
    End: "End",
    PageUp: "PageUp",
    PageDown: "PageDown",
    ArrowUp: "UpArrow",
    ArrowDown: "DownArrow",
    ArrowLeft: "LeftArrow",
    ArrowRight: "RightArrow",
    Pause: "Pause",
    ScrollLock: "ScrollLock",
    PrintScreen: "PrintScreen",
    NumLock: "NumLock",
    ContextMenu: "Apps",
  };
  if (map[code]) return map[code];
  if (/^Key[A-Z]$/.test(code)) return code;
  if (/^Digit[0-9]$/.test(code)) return "Num" + code.slice(5);
  if (/^F([1-9]|1[0-9]|2[0-4])$/.test(code)) return code;
  if (/^Numpad[0-9]$/.test(code)) return "Kp" + code.slice(6);
  return null;
}

/** "google/gemini-3.8-flash" → "gemini-3.8-flash" */
function shortModel(m: string) {
  return m.includes("/") ? m.slice(m.indexOf("/") + 1) : m;
}

export function App() {
  const [tab, setTab] = useState<Tab>("general");
  const [settings, setSettings] = useState<Settings | null>(null);
  const [status, setStatus] = useState<{ hotkey_running: boolean; active_route: string | null; platform: string }>({
    hotkey_running: false,
    active_route: null,
    platform: "macos",
  });
  const [perms, setPerms] = useState<{ mic: string; acc: boolean; input: boolean }>({
    mic: "authorized",
    acc: true,
    input: true,
  });
  const [mics, setMics] = useState<string[]>([]);
  const [micLevel, setMicLevel] = useState<number>(0);
  const [capturing, setCapturing] = useState(false);
  const settingsRef = useRef<Settings | null>(null);
  const platformRef = useRef<string>("macos");
  settingsRef.current = settings;
  platformRef.current = status.platform;

  // Keys
  const [keyPreviews, setKeyPreviews] = useState<KeyPreviews>({
    locked: false,
    openai: null,
    openrouter: null,
    openai_configured: false,
    openrouter_configured: false,
  });
  const [openaiKeyInput, setOpenaiKeyInput] = useState("");
  const [openrouterKeyInput, setOpenrouterKeyInput] = useState("");
  const [keyMsg, setKeyMsg] = useState("");

  // Models
  const [openaiModels, setOpenaiModels] = useState<ModelInfo[]>(DEFAULT_OPENAI);
  const [openrouterModels, setOpenrouterModels] = useState<ModelInfo[]>(DEFAULT_OPENROUTER);
  const [loadingModels, setLoadingModels] = useState(false);

  // Offline
  const [localModels, setLocalModels] = useState<LocalModel[]>([]);
  const [localBin, setLocalBin] = useState<{ has_binary: boolean; binary_path: string | null }>({
    has_binary: false,
    binary_path: null,
  });
  const [dlState, setDlState] = useState<{
    id: string | null;
    pct: number;
    downloaded: number;
    total: number;
    error?: string;
  }>({ id: null, pct: 0, downloaded: 0, total: 0 });

  // Network
  const [netResults, setNetResults] = useState<any[]>([]);
  const [testingNet, setTestingNet] = useState(false);

  // History
  const [history, setHistory] = useState<HistoryEntry[]>([]);
  const [copiedId, setCopiedId] = useState<number | null>(null);
  const [retryingId, setRetryingId] = useState<number | null>(null);
  const [retryErr, setRetryErr] = useState<Record<number, string>>({});

  // Compare
  const [compareRec, setCompareRec] = useState(false);
  const [hasAudio, setHasAudio] = useState(false);
  const [lastRecSecs, setLastRecSecs] = useState<number | null>(null);
  const [compareBusy, setCompareBusy] = useState(false);
  const [compareErr, setCompareErr] = useState("");
  const [compareResults, setCompareResults] = useState<CompareResult[]>([]);
  const [compareTargets, setCompareTargets] = useState<CompareTarget[]>([
    { provider: "openrouter", model: "google/gemini-3.8-flash", kind: "chat" },
    { provider: "openrouter", model: "google/gemini-3.5-flash-lite", kind: "chat" },
    { provider: "openrouter", model: "elevenlabs/scribe-v2", kind: "transcription" },
    { provider: "openrouter", model: "openai/whisper-large-v3-turbo", kind: "transcription" },
  ]);

  const refreshPerms = useCallback(async (platform?: string) => {
    if (platform && platform !== "macos") return;
    try {
      const [mic, acc, input] = await Promise.all([
        invoke<string>("check_mic_permission"),
        checkAccessibilityPermission(),
        checkInputMonitoringPermission(),
      ]);
      setPerms({ mic, acc, input });
    } catch {
      // non-macOS
    }
  }, []);

  const [loadError, setLoadError] = useState<string | null>(null);

  const refreshAll = useCallback(async (attempt = 0) => {
    try {
      const s = await invoke<Settings>("get_settings");
      const [st, kp, m, lm, lb, h, ha] = await Promise.all([
        invoke<any>("get_status").catch(() => ({ hotkey_running: false, active_route: null, platform: "windows" })),
        invoke<KeyPreviews>("get_api_key_previews").catch(() => ({
          locked: false,
          openai: null,
          openrouter: null,
          openai_configured: false,
          openrouter_configured: false,
        })),
        invoke<string[]>("list_microphones").catch(() => []),
        invoke<LocalModel[]>("list_local_models").catch(() => []),
        invoke<any>("local_engine_status").catch(() => ({ has_binary: false, binary_path: null })),
        invoke<HistoryEntry[]>("get_history").catch(() => []),
        invoke<boolean>("has_last_audio").catch(() => false),
      ]);
      setLoadError(null);
      setSettings(s);
      setStatus(st);
      setKeyPreviews(kp);
      setMics(m);
      setLocalModels(lm);
      setLocalBin(lb);
      setHistory(h);
      setHasAudio(ha);
      refreshPerms(st.platform);
    } catch (e: any) {
      if (attempt < 10) {
        setTimeout(() => refreshAll(attempt + 1), 250);
      } else {
        setLoadError(String(e));
      }
    }
  }, [refreshPerms]);

  // The settings window is only hidden on close, so React keeps running for the whole app
  // lifetime. Track visibility and skip background polling while hidden — listing microphones
  // runs on the audio thread and could delay the start of a dictation.
  const visibleRef = useRef(true);
  useEffect(() => {
    const win = getCurrentWindow();
    const check = () => win.isVisible().then((v) => (visibleRef.current = v)).catch(() => {});
    check();
    const onFocus = () => {
      visibleRef.current = true;
    };
    window.addEventListener("focus", onFocus);
    const tmr = setInterval(check, 2000);
    return () => {
      clearInterval(tmr);
      window.removeEventListener("focus", onFocus);
    };
  }, []);

  useEffect(() => {
    refreshAll();
    const timer = setInterval(async () => {
      if (!visibleRef.current) return;
      const [st, list] = await Promise.all([
        invoke<any>("get_status").catch(() => null),
        invoke<string[]>("list_microphones").catch(() => null),
      ]);
      if (st) {
        setStatus(st);
        refreshPerms(st.platform);
      }
      if (list) {
        setMics(list);
        if (list.length > 0 && settingsRef.current?.mic_always_on) {
          const lvl = await invoke<{ open: boolean; callbacks: number }>("get_mic_level").catch(() => null);
          if (lvl && (!lvl.open || lvl.callbacks === 0)) {
            invoke("ensure_mic_open").catch(() => {});
          }
        }
      }
    }, 3000);
    return () => clearInterval(timer);
  }, [refreshAll, refreshPerms]);

  useEffect(() => {
    if (tab !== "general") return;
    const tmr = setInterval(async () => {
      if (!visibleRef.current) return;
      const m = await invoke<{ level: number; open: boolean }>("get_mic_level").catch(() => null);
      if (m) setMicLevel(m.open ? m.level : 0);
    }, 120);
    return () => clearInterval(tmr);
  }, [tab]);

  // Apply theme & language direction to <html>
  const uiLang: UiLang = settings?.ui_lang === "en" ? "en" : "fa";
  const theme: ThemeId = (settings?.theme as ThemeId) || "glass-indigo";

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    document.documentElement.dataset.platform = status.platform || "macos";
    document.documentElement.dir = uiLang === "en" ? "ltr" : "rtl";
    document.documentElement.lang = uiLang;
  }, [theme, uiLang, status.platform]);

  const update = useCallback(async (patch: Partial<Settings>) => {
    const cur = settingsRef.current;
    if (!cur) return;
    const next = { ...cur, ...patch };
    settingsRef.current = next;
    setSettings(next);
    try {
      await invoke("save_settings", { settings: next });
    } catch (e) {
      console.error("save_settings failed:", e);
    }
  }, []);

  // Register global Tauri listeners ONCE so shortcut capture events are never dropped mid-render
  useEffect(() => {
    const u1 = listen<string[]>("shortcut-captured", (e) => {
      setCapturing(false);
      if (e.payload && e.payload.length > 0) {
        update({ shortcut: e.payload });
      }
    });
    const u2 = listen<HistoryEntry>("history-updated", (e) => {
      setHistory((prev) => [e.payload, ...prev].slice(0, 50));
      setHasAudio(true);
    });
    const u3 = listen<any>("model-download-progress", (e) => {
      const p = e.payload;
      if (p.status === "downloading") {
        setDlState({ id: p.id, pct: p.pct || 0, downloaded: p.downloaded || 0, total: p.total || 0 });
      } else if (p.status === "done") {
        setDlState({ id: null, pct: 0, downloaded: 0, total: 0 });
        invoke<LocalModel[]>("list_local_models").then(setLocalModels).catch(() => {});
      } else if (p.status === "error") {
        setDlState({ id: null, pct: 0, downloaded: 0, total: 0, error: p.error });
      } else {
        setDlState({ id: null, pct: 0, downloaded: 0, total: 0 });
      }
    });
    const u4 = listen("perms-changed", () => {
      refreshPerms(platformRef.current);
    });
    const u5 = listen("history-changed", () => {
      invoke<HistoryEntry[]>("get_history").then(setHistory).catch(() => {});
    });
    return () => {
      u1.then((f) => f());
      u2.then((f) => f());
      u3.then((f) => f());
      u4.then((f) => f());
      u5.then((f) => f());
    };
  }, [refreshPerms, update]);

  // Direct DOM keyboard capture fallback while capturing (only when OS hook isn't active,
  // avoiding races with Win32 WH_KEYBOARD_LL and Persian AltGr synthetic ControlLeft events)
  useEffect(() => {
    if (!capturing || status.hotkey_running) return;
    const held: string[] = [];
    const onDown = (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopPropagation();
      const name = domCodeToKeyName(e.code);
      if (!name) return;
      if (name === "Escape" && held.length === 0) {
        setCapturing(false);
        invoke("cancel_shortcut_capture").catch(() => {});
        return;
      }
      if (!held.includes(name)) held.push(name);
    };
    const onUp = (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopPropagation();
      if (held.length === 0) return;
      let filtered = [...held];
      if (platformRef.current === "windows" && filtered.includes("AltGr")) {
        filtered = filtered.filter((k) => k !== "ControlLeft");
      }
      const combo = filtered.sort((a, b) => (MODIFIER_NAMES.has(a) ? 0 : 1) - (MODIFIER_NAMES.has(b) ? 0 : 1));
      held.length = 0;
      setCapturing(false);
      invoke("cancel_shortcut_capture").catch(() => {});
      update({ shortcut: combo });
    };
    window.addEventListener("keydown", onDown, true);
    window.addEventListener("keyup", onUp, true);
    return () => {
      window.removeEventListener("keydown", onDown, true);
      window.removeEventListener("keyup", onUp, true);
    };
  }, [capturing, status.hotkey_running, update]);

  if (!settings) {
    return (
      <div
        style={{
          width: "100%",
          height: "100%",
          display: "flex",
          flexDirection: "column",
          alignItems: "center",
          justifyContent: "center",
          gap: 12,
          background: "#161822",
          color: "#f3f5fa",
          padding: 24,
          textAlign: "center",
        }}
      >
        <div style={{ fontSize: 16, fontWeight: 700 }}>گویا</div>
        {loadError ? (
          <>
            <div style={{ fontSize: 12.5, color: "#f87171", direction: "ltr", maxWidth: 480 }}>{loadError}</div>
            <button className="btn btn-primary btn-sm" onClick={() => refreshAll(0)}>
              تلاش مجدد
            </button>
          </>
        ) : (
          <div style={{ fontSize: 13, color: "rgba(243,245,250,0.65)" }}>در حال بارگذاری…</div>
        )}
      </div>
    );
  }
  const s = t(uiLang);

  const saveKey = async (provider: "openai" | "openrouter", val: string) => {
    try {
      const prev = await invoke<string | null>("set_api_key", { provider, key: val });
      setKeyPreviews((k) => ({ ...k, [provider]: prev }));
      if (provider === "openai") setOpenaiKeyInput("");
      else setOpenrouterKeyInput("");
      setKeyMsg(val.trim() ? s.keySaved : s.keyCleared);
      setTimeout(() => setKeyMsg(""), 2500);
    } catch (e: any) {
      setKeyMsg(`${e}`);
    }
  };

  const refreshModels = async (provider: "openai" | "openrouter") => {
    setLoadingModels(true);
    try {
      const list = await invoke<ModelInfo[]>("list_models", { provider });
      if (list.length > 0) {
        if (provider === "openai") setOpenaiModels(list);
        else setOpenrouterModels(list);
      }
    } catch (e) {
      console.error(e);
    } finally {
      setLoadingModels(false);
    }
  };

  const runNetTest = async () => {
    setTestingNet(true);
    try {
      const res = await invoke<any[]>("test_network");
      setNetResults(res);
    } finally {
      setTestingNet(false);
    }
  };

  const toggleCompareRecord = async () => {
    setCompareErr("");
    if (!compareRec) {
      try {
        await invoke("compare_start_record");
        setCompareRec(true);
      } catch (e: any) {
        setCompareErr(String(e));
      }
    } else {
      setCompareRec(false);
      try {
        const secs = await invoke<number>("compare_stop_record");
        setLastRecSecs(secs);
        setHasAudio(true);
      } catch (e: any) {
        setCompareErr(String(e));
      }
    }
  };

  const runCompare = async () => {
    setCompareErr("");
    setCompareBusy(true);
    setCompareResults([]);
    try {
      const res = await invoke<CompareResult[]>("compare_run", { targets: compareTargets });
      setCompareResults(res);
    } catch (e: any) {
      setCompareErr(String(e));
    } finally {
      setCompareBusy(false);
    }
  };

  const needsPerms = status.platform === "macos" && (perms.mic !== "authorized" || !perms.acc);
  const isMouseShortcut = settings.shortcut.length === 1 && settings.shortcut[0].startsWith("Mouse");
  const keysLocked = keyPreviews.locked;
  const isWin = status.platform === "windows";

  const navItems: { id: Tab; label: string; icon: JSX.Element }[] = [
    { id: "general", label: s.navGeneral, icon: <IconGeneral /> },
    { id: "models", label: keysLocked ? s.navModelsLocked : s.navModels, icon: <IconModels /> },
    { id: "offline", label: s.navOffline, icon: <IconOffline /> },
    { id: "compare", label: s.navCompare, icon: <IconCompare /> },
    { id: "network", label: s.navNetwork, icon: <IconNetwork /> },
    { id: "history", label: s.navHistory, icon: <IconHistory /> },
  ];

  return (
    <div className="app-shell">
      <aside className="sidebar">
        <div className="brand">
          <div className="brand-mark">{s.brandMark}</div>
          <div>
            <div className="brand-title">{s.brandName}</div>
            <div className="brand-sub">{s.brandSub}</div>
          </div>
        </div>

        {navItems.map((n) => (
          <button
            key={n.id}
            className={`nav-item ${tab === n.id ? "active" : ""}`}
            onClick={() => setTab(n.id)}
          >
            <span>{n.icon}</span>
            <span>{n.label}</span>
          </button>
        ))}

        <div className="sidebar-footer">
          <div className="status-line">
            <span className={`dot ${status.hotkey_running ? "ok" : "warn"}`} />
            <span>
              {status.hotkey_running
                ? s.hotkeyActive
                : status.platform === "macos"
                ? s.hotkeyNeedsPerm
                : s.hotkeyStarting}
            </span>
          </div>
          {status.active_route && (
            <div style={{ marginTop: 4, fontSize: 11, color: "var(--text-dim)" }}>
              {s.routeLabel} {status.active_route}
            </div>
          )}
        </div>
      </aside>

      <main className="content">
        <div className="titlebar-drag" />
        <div className="scroll">
          {/* ================= GENERAL ================= */}
          {tab === "general" && (
            <>
              <div className="page-title">{s.generalTitle}</div>
              <div className="page-sub">{s.generalSub}</div>

              {status.platform === "macos" && (
                <div className={`card ${needsPerms || !perms.input ? "" : "card-compact"}`}>
                  <div className="card-title">
                    <span>{s.permsCard}</span>
                    {!needsPerms ? (
                      <span className="badge badge-ok">{s.permsAllOk}</span>
                    ) : (
                      <span className="badge badge-warn">{s.permsNeeds}</span>
                    )}
                  </div>
                  {(needsPerms || !perms.input) && (
                  <>
                  <div className="row">
                    <div className="row-info">
                      <div className="row-label">{s.permMic}</div>
                      <div className="row-desc">
                        {perms.mic === "denied" || perms.mic === "restricted" ? s.permMicDenied : s.permMicDesc}
                      </div>
                    </div>
                    {perms.mic === "authorized" ? (
                      <span className="badge badge-ok">{s.permActive}</span>
                    ) : (
                      <button
                        className="btn btn-primary btn-sm"
                        onClick={async () => {
                          await invoke("request_mic_permission");
                          setTimeout(() => refreshPerms(status.platform), 800);
                        }}
                      >
                        {perms.mic === "denied" || perms.mic === "restricted" ? s.permOpenSettings : s.permGrant}
                      </button>
                    )}
                  </div>
                  <div className="row">
                    <div className="row-info">
                      <div className="row-label">{s.permAcc}</div>
                      <div className="row-desc">{s.permAccDesc}</div>
                    </div>
                    {perms.acc ? (
                      <span className="badge badge-ok">{s.permActive}</span>
                    ) : (
                      <button className="btn btn-primary btn-sm" onClick={() => requestAccessibilityPermission()}>
                        {s.permOpenSettings}
                      </button>
                    )}
                  </div>
                  <div className="row">
                    <div className="row-info">
                      <div className="row-label">{s.permInput}</div>
                      <div className="row-desc">{s.permInputDesc}</div>
                    </div>
                    {perms.input ? (
                      <span className="badge badge-ok">{s.permActive}</span>
                    ) : (
                      <button className="btn btn-sm" onClick={() => requestInputMonitoringPermission()}>
                        {s.permOpenSettings}
                      </button>
                    )}
                  </div>
                  </>
                  )}
                </div>
              )}

              <div className="card">
                <div className="card-title">{s.shortcutCard}</div>
                <div className="row" style={{ flexDirection: "column", alignItems: "stretch", gap: 10 }}>
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12 }}>
                    <div className="row-info">
                      <div className="row-label">{s.shortcutKeyLabel}</div>
                      <div className="row-desc">{s.shortcutKeyDesc}</div>
                    </div>
                    <div className="flex-row">
                      <button
                        type="button"
                        className={`kbd-btn ${capturing ? "capturing" : ""}`}
                        onKeyDown={(e) => {
                          if (capturing) {
                            e.preventDefault();
                            e.stopPropagation();
                          }
                        }}
                        onClick={(e) => {
                          e.currentTarget.blur();
                          if (capturing) {
                            setCapturing(false);
                            invoke("cancel_shortcut_capture");
                          } else {
                            setCapturing(true);
                            invoke("start_shortcut_capture");
                          }
                        }}
                      >
                        {capturing ? s.shortcutCapturing : formatShortcut(settings.shortcut, uiLang, status.platform)}
                      </button>
                    </div>
                  </div>
                  <div className="flex-row" style={{ flexWrap: "wrap", gap: 6 }}>
                    {(
                      [
                        [["AltGr"], isWin ? (uiLang === "en" ? "Right Alt" : "Alt راست") : (uiLang === "en" ? "Right Option" : "Option راست")],
                        [["ControlRight"], isWin ? (uiLang === "en" ? "Right Ctrl" : "Ctrl راست") : (uiLang === "en" ? "Right Ctrl" : "Control راست")],
                        [["F8"], "F8"],
                        [["BackQuote"], "` (~)"],
                        [["Mouse3"], uiLang === "en" ? "Middle Mouse" : "کلیک وسط موس"],
                        [["Mouse4"], uiLang === "en" ? "Mouse Back" : "دکمه Back موس"],
                      ] as [string[], string][]
                    ).map(([combo, label]) => {
                      const active =
                        settings.shortcut.length === combo.length &&
                        settings.shortcut.every((k, i) => k === combo[i]);
                      return (
                        <button
                          key={combo.join("+")}
                          type="button"
                          className={`btn btn-sm ${active ? "btn-primary" : ""}`}
                          onClick={() => {
                            if (capturing) {
                              setCapturing(false);
                              invoke("cancel_shortcut_capture");
                            }
                            update({ shortcut: combo });
                          }}
                        >
                          {label}
                        </button>
                      );
                    })}
                  </div>
                </div>

                <div className="row">
                  <div className="row-info">
                    <div className="row-label">{s.modeLabel}</div>
                    <div className="row-desc">
                      {isMouseShortcut && settings.mode === "ptt"
                        ? uiLang === "en"
                          ? "Smart Mouse Hold: short click works normally (e.g. open new tab), holding starts voice typing!"
                          : "حالت هوشمند موس: کلیک کوتاه کار عادی خودش (مثل باز کردن تب جدید) رو انجام می‌ده و نگه داشتن ضبط رو شروع می‌کنه!"
                        : s.modeDesc}
                    </div>
                  </div>
                  <div className="segmented">
                    {[
                      ["ptt", s.modePtt],
                      ["hybrid", s.modeHybrid],
                      ["toggle", s.modeToggle],
                    ].map(([id, label]) => (
                      <button
                        key={id}
                        className={settings.mode === id ? "active" : ""}
                        onClick={() => update({ mode: id as Settings["mode"] })}
                      >
                        {label}
                      </button>
                    ))}
                  </div>
                </div>
              </div>

              <div className="card">
                <div className="card-title">{s.micCard}</div>
                <div className="row" style={{ flexDirection: "column", alignItems: "stretch", gap: 8 }}>
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12 }}>
                    <div className="row-info">
                      <div className="row-label">{s.micDevice}</div>
                    </div>
                    <div className="flex-row">
                      <select
                        value={settings.mic_device || ""}
                        onChange={(e) => update({ mic_device: e.target.value || null })}
                      >
                        <option value="">{s.micDefault}</option>
                        {mics.map((m) => (
                          <option key={m} value={m}>
                            {m}
                          </option>
                        ))}
                      </select>
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={async () => {
                          const list = await invoke<string[]>("list_microphones").catch(() => []);
                          setMics(list);
                        }}
                      >
                        {s.refresh}
                      </button>
                    </div>
                  </div>
                  <div className="progress-track" style={{ marginTop: 0, height: 5 }} title="Live microphone input level">
                    <div
                      className="progress-fill"
                      style={{
                        width: `${Math.min(100, Math.round(micLevel * 100))}%`,
                        background: micLevel > 0.08 ? "var(--green)" : "var(--accent)",
                        transition: "width 90ms linear",
                      }}
                    />
                  </div>
                </div>

                <div className="row">
                  <div className="row-info">
                    <div className="row-label">{s.micAlwaysOn}</div>
                    <div className="row-desc">{isWin ? s.micAlwaysOnDescWin : s.micAlwaysOnDesc}</div>
                  </div>
                  <Switch on={settings.mic_always_on} onChange={(v) => update({ mic_always_on: v })} />
                </div>

                <div className="row">
                  <div className="row-info">
                    <div className="row-label">{s.autoPaste}</div>
                    <div className="row-desc">{s.autoPasteDesc}</div>
                  </div>
                  <Switch on={settings.auto_paste} onChange={(v) => update({ auto_paste: v })} />
                </div>

                <div className="row">
                  <div className="row-info">
                    <div className="row-label">{s.sounds}</div>
                  </div>
                  <Switch on={settings.sounds} onChange={(v) => update({ sounds: v })} />
                </div>

                <div className="row">
                  <div className="row-info">
                    <div className="row-label">{s.autostart}</div>
                  </div>
                  <Switch on={settings.autostart} onChange={(v) => update({ autostart: v })} />
                </div>
              </div>
              {/* Appearance & Language */}
              <div className="card">
                <div className="card-title">{s.appearanceCard}</div>
                <div className="row">
                  <div className="row-info">
                    <div className="row-label">{s.uiLangLabel}</div>
                    <div className="row-desc">{s.uiLangDesc}</div>
                  </div>
                  <div className="segmented">
                    <button className={uiLang === "fa" ? "active" : ""} onClick={() => update({ ui_lang: "fa" })}>
                      فارسی
                    </button>
                    <button className={uiLang === "en" ? "active" : ""} onClick={() => update({ ui_lang: "en" })}>
                      English
                    </button>
                  </div>
                </div>

                <div className="row" style={{ flexDirection: "column", alignItems: "stretch" }}>
                  <div className="row-info">
                    <div className="row-label">{s.themeLabel}</div>
                    <div className="row-desc">{s.themeDesc}</div>
                  </div>
                  <div className="theme-grid">
                    {THEMES.map((th) => (
                      <button
                        key={th.id}
                        type="button"
                        className={`theme-swatch ${theme === th.id ? "active" : ""}`}
                        onClick={() => update({ theme: th.id })}
                      >
                        <span className="swatch-preview" style={{ background: th.bg }}>
                          <span className="swatch-dot" style={{ background: th.accent }} />
                        </span>
                        <span>{uiLang === "en" ? th.en : th.fa}</span>
                      </button>
                    ))}
                  </div>
                </div>
              </div>

            </>
          )}

          {/* ================= MODELS & KEYS ================= */}
          {tab === "models" && (
            <>
              <div className="page-title">{keysLocked ? s.modelsTitleLocked : s.modelsTitle}</div>
              <div className="page-sub">{keysLocked ? s.modelsSubLocked : s.modelsSub}</div>

              <div className="card">
                <div className="card-title">{s.providerCard}</div>
                <div className="row">
                  <div className="row-info">
                    <div className="row-label">{s.providerLabel}</div>
                  </div>
                  <div className="segmented">
                    {[
                      ["openai", s.provOpenai, !keysLocked || keyPreviews.openai_configured],
                      ["openrouter", s.provOpenrouter, !keysLocked || keyPreviews.openrouter_configured],
                      ["local", s.provLocal, true],
                    ].map(([id, label, enabled]) => (
                      <button
                        key={id as string}
                        className={settings.provider === id ? "active" : ""}
                        disabled={!enabled}
                        onClick={() => update({ provider: id as Settings["provider"] })}
                      >
                        {label as string}
                      </button>
                    ))}
                  </div>
                </div>

                {settings.provider === "openai" && (
                  <div className="row">
                    <div className="row-info">
                      <div className="row-label">{s.openaiModel}</div>
                      <div className="row-desc">{s.openaiModelDesc}</div>
                    </div>
                    <div className="flex-row">
                      <select
                        className="ltr"
                        value={settings.openai_model}
                        onChange={(e) => update({ openai_model: e.target.value })}
                      >
                        {openaiModels.map((m) => (
                          <option key={m.id} value={m.id}>
                            {m.id} {m.price ? `(${m.price})` : ""}
                          </option>
                        ))}
                      </select>
                      <button
                        className="btn btn-sm"
                        disabled={loadingModels}
                        onClick={() => refreshModels("openai")}
                      >
                        {loadingModels ? "…" : s.refresh}
                      </button>
                    </div>
                  </div>
                )}

                {settings.provider === "openrouter" && (
                  <div className="row">
                    <div className="row-info">
                      <div className="row-label">{s.openrouterModel}</div>
                      <div className="row-desc">{s.openrouterModelDesc}</div>
                    </div>
                    <div className="flex-row">
                      <select
                        className="ltr"
                        value={settings.openrouter_model}
                        onChange={(e) => {
                          const found = openrouterModels.find((m) => m.id === e.target.value);
                          update({
                            openrouter_model: e.target.value,
                            openrouter_kind: found?.kind || "chat",
                          });
                        }}
                      >
                        {!openrouterModels.some((m) => m.id === settings.openrouter_model) && (
                          <option value={settings.openrouter_model}>{settings.openrouter_model}</option>
                        )}
                        {openrouterModels.map((m) => (
                          <option key={m.id} value={m.id}>
                            {m.name || m.id} {m.price ? `(${m.price})` : `[${m.kind === "transcription" ? "STT" : "Audio"}]`}
                          </option>
                        ))}
                      </select>
                      <button
                        className="btn btn-sm"
                        disabled={loadingModels}
                        onClick={() => refreshModels("openrouter")}
                      >
                        {loadingModels ? "…" : s.refresh}
                      </button>
                    </div>
                  </div>
                )}

                <div className="row">
                  <div className="row-info">
                    <div className="row-label">{s.dictLangLabel}</div>
                    <div className="row-desc">{s.dictLangDesc}</div>
                  </div>
                  <select value={settings.language} onChange={(e) => update({ language: e.target.value })}>
                    <option value="fa">{s.dictLangFa}</option>
                    <option value="auto">{s.dictLangAuto}</option>
                    <option value="en">{s.dictLangEn}</option>
                  </select>
                </div>
              </div>

              {keysLocked ? (
                <div className="card">
                  <div className="card-title">
                    <span>{s.keysLockedCard}</span>
                    <span className="badge badge-info">{s.keysLockedBadge}</span>
                  </div>
                  <div className="row">
                    <div className="row-info">
                      <div className="row-desc">{s.keysLockedDesc}</div>
                    </div>
                  </div>
                  <div className="row">
                    <div className="row-info">
                      <div className="row-label">OpenAI</div>
                    </div>
                    <span className={`badge ${keyPreviews.openai_configured ? "badge-ok" : "badge-warn"}`}>
                      {keyPreviews.openai_configured ? s.providerReady : s.providerDisabled}
                    </span>
                  </div>
                  <div className="row">
                    <div className="row-info">
                      <div className="row-label">OpenRouter</div>
                    </div>
                    <span className={`badge ${keyPreviews.openrouter_configured ? "badge-ok" : "badge-warn"}`}>
                      {keyPreviews.openrouter_configured ? s.providerReady : s.providerDisabled}
                    </span>
                  </div>
                </div>
              ) : (
                <div className="card">
                  <div className="card-title">
                    <span>{s.keysCard}</span>
                    {keyMsg && <span className="badge badge-ok">{keyMsg}</span>}
                  </div>

                  <div className="row">
                    <div className="row-info">
                      <div className="row-label">OpenAI API Key</div>
                      <div className="row-desc">
                        {keyPreviews.openai ? (
                          <>
                            {s.savedPrefix} <span className="ltr">{keyPreviews.openai}</span>
                          </>
                        ) : (
                          s.notSet
                        )}
                      </div>
                    </div>
                    <div className="flex-row">
                      <input
                        type="password"
                        className="ltr"
                        style={{ width: 205 }}
                        placeholder="sk-..."
                        value={openaiKeyInput}
                        onChange={(e) => setOpenaiKeyInput(e.target.value)}
                      />
                      <button
                        className="btn btn-primary btn-sm"
                        disabled={!openaiKeyInput.trim()}
                        onClick={() => saveKey("openai", openaiKeyInput)}
                      >
                        {s.save}
                      </button>
                      {keyPreviews.openai && (
                        <button className="btn btn-danger btn-sm" onClick={() => saveKey("openai", "")}>
                          {s.del}
                        </button>
                      )}
                    </div>
                  </div>

                  <div className="row">
                    <div className="row-info">
                      <div className="row-label">OpenRouter API Key</div>
                      <div className="row-desc">
                        {keyPreviews.openrouter ? (
                          <>
                            {s.savedPrefix} <span className="ltr">{keyPreviews.openrouter}</span>
                          </>
                        ) : (
                          s.notSet
                        )}
                      </div>
                    </div>
                    <div className="flex-row">
                      <input
                        type="password"
                        className="ltr"
                        style={{ width: 205 }}
                        placeholder="sk-or-v1-..."
                        value={openrouterKeyInput}
                        onChange={(e) => setOpenrouterKeyInput(e.target.value)}
                      />
                      <button
                        className="btn btn-primary btn-sm"
                        disabled={!openrouterKeyInput.trim()}
                        onClick={() => saveKey("openrouter", openrouterKeyInput)}
                      >
                        {s.save}
                      </button>
                      {keyPreviews.openrouter && (
                        <button className="btn btn-danger btn-sm" onClick={() => saveKey("openrouter", "")}>
                          {s.del}
                        </button>
                      )}
                    </div>
                  </div>
                </div>
              )}

              <div className="card">
                <div className="card-title">{s.qualityCard}</div>
                <div style={{ marginBottom: 10 }}>
                  <div className="row-label" style={{ marginBottom: 5 }}>
                    {s.vocabLabel}
                  </div>
                  <textarea
                    value={settings.vocabulary}
                    onChange={(e) => update({ vocabulary: e.target.value })}
                    placeholder="ChatGPT, Claude, Cursor, CapCut, ElevenLabs, Seedance"
                  />
                </div>

                <div className="row">
                  <div className="row-info">
                    <div className="row-label">{s.digitsLabel}</div>
                  </div>
                  <div className="segmented">
                    <button
                      className={settings.digits === "latin" ? "active" : ""}
                      onClick={() => update({ digits: "latin" })}
                    >
                      {s.digitsLatin}
                    </button>
                    <button
                      className={settings.digits === "persian" ? "active" : ""}
                      onClick={() => update({ digits: "persian" })}
                    >
                      {s.digitsPersian}
                    </button>
                  </div>
                </div>

                <div className="row">
                  <div className="row-info">
                    <div className="row-label">{s.fixRtl}</div>
                    <div className="row-desc">{s.fixRtlDesc}</div>
                  </div>
                  <Switch on={settings.fix_rtl} onChange={(v) => update({ fix_rtl: v })} />
                </div>

                <div className="row">
                  <div className="row-info">
                    <div className="row-label">{s.cleanupLabel}</div>
                    <div className="row-desc">{s.cleanupDesc}</div>
                  </div>
                  <Switch on={settings.cleanup_enabled} onChange={(v) => update({ cleanup_enabled: v })} />
                </div>

                {settings.cleanup_enabled && (
                  <div className="row">
                    <div className="row-info">
                      <div className="row-label">{s.cleanupModel}</div>
                    </div>
                    <div className="flex-row">
                      <select
                        value={settings.cleanup_provider}
                        onChange={(e) => {
                          const p = e.target.value as "openai" | "openrouter";
                          update({
                            cleanup_provider: p,
                            cleanup_model: p === "openrouter" ? "google/gemini-3.5-flash-lite" : "gpt-4.1-nano",
                          });
                        }}
                      >
                        <option value="openai" disabled={keysLocked && !keyPreviews.openai_configured}>
                          OpenAI
                        </option>
                        <option value="openrouter" disabled={keysLocked && !keyPreviews.openrouter_configured}>
                          OpenRouter
                        </option>
                      </select>
                      <input
                        type="text"
                        className="ltr"
                        style={{ width: 170 }}
                        value={settings.cleanup_model}
                        onChange={(e) => update({ cleanup_model: e.target.value })}
                      />
                    </div>
                  </div>
                )}
              </div>
            </>
          )}

          {/* ================= OFFLINE ================= */}
          {tab === "offline" && (
            <>
              <div className="page-title">{s.offlineTitle}</div>
              <div className="page-sub">{s.offlineSub}</div>

              <div className="alert alert-info">{s.offlineNote}</div>

              <div className="card">
                <div className="row">
                  <div className="row-info">
                    <div className="row-label">{s.offlineEngine}</div>
                    <div className="row-desc ltr">{localBin.binary_path || s.offlineMissing}</div>
                  </div>
                  <span className={`badge ${localBin.has_binary ? "badge-ok" : "badge-warn"}`}>
                    {localBin.has_binary ? s.offlineReady : s.offlineNotInstalled}
                  </span>
                </div>

                <div className="row">
                  <div className="row-info">
                    <div className="row-label">{s.fallbackLabel}</div>
                    <div className="row-desc">{s.fallbackDesc}</div>
                  </div>
                  <Switch on={settings.fallback_offline} onChange={(v) => update({ fallback_offline: v })} />
                </div>
              </div>

              {dlState.error && (
                <div className="alert alert-warn">
                  {s.dlError} {dlState.error}
                </div>
              )}

              <div className="card">
                <div className="card-title">{s.dlModelsCard}</div>
                {localModels.map((m) => {
                  const isDownloading = dlState.id === m.id;
                  const isSelected = settings.local_model === m.id;
                  return (
                    <div key={m.id} className="row" style={{ flexDirection: "column", alignItems: "stretch" }}>
                      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12 }}>
                        <div className="row-info">
                          <div className="row-label">
                            {m.name}{" "}
                            <span style={{ color: "var(--text-muted)", fontWeight: 400, fontSize: 12 }}>
                              ({m.size_mb} MB)
                            </span>
                            {isSelected && m.installed && (
                              <span className="badge badge-info" style={{ marginInlineStart: 8 }}>
                                {s.selected}
                              </span>
                            )}
                          </div>
                          <div className="row-desc">{m.note}</div>
                        </div>
                        <div className="flex-row">
                          {m.installed ? (
                            <>
                              {!isSelected && (
                                <button
                                  className="btn btn-primary btn-sm"
                                  onClick={() => update({ local_model: m.id })}
                                >
                                  {s.select}
                                </button>
                              )}
                              <button
                                className="btn btn-danger btn-sm"
                                onClick={async () => {
                                  await invoke("delete_local_model", { id: m.id });
                                  setLocalModels(await invoke("list_local_models"));
                                }}
                              >
                                {s.del}
                              </button>
                            </>
                          ) : isDownloading ? (
                            <button
                              className="btn btn-danger btn-sm"
                              onClick={() => invoke("cancel_local_download")}
                            >
                              {s.cancel} ({Math.round(dlState.pct)}%)
                            </button>
                          ) : (
                            <button
                              className="btn btn-primary btn-sm"
                              disabled={dlState.id !== null}
                              onClick={() => invoke("download_local_model", { id: m.id })}
                            >
                              {s.download}
                            </button>
                          )}
                        </div>
                      </div>
                      {isDownloading && (
                        <div className="progress-track">
                          <div className="progress-fill" style={{ width: `${dlState.pct}%` }} />
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            </>
          )}

          {/* ================= COMPARE ================= */}
          {tab === "compare" && (
            <>
              <div className="page-title">{s.compareTitle}</div>
              <div className="page-sub">{s.compareSub}</div>

              <div className="card">
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10 }}>
                  <div className="flex-row">
                    <button
                      className={`btn ${compareRec ? "btn-danger" : "btn-primary"}`}
                      onClick={toggleCompareRecord}
                    >
                      {compareRec ? s.stopRec : s.startRec}
                    </button>
                    <button
                      className="btn"
                      disabled={!hasAudio || compareRec || compareBusy}
                      onClick={runCompare}
                    >
                      {compareBusy ? s.comparing : s.runCompare}
                    </button>
                  </div>
                  <div style={{ fontSize: 12, color: "var(--text-muted)" }}>
                    {lastRecSecs
                      ? s.audioReadySecs(lastRecSecs.toFixed(1))
                      : hasAudio
                      ? s.lastAudioReady
                      : s.noAudioYet}
                  </div>
                </div>

                <div style={{ marginTop: 12, display: "flex", flexDirection: "column", gap: 8 }}>
                  {compareTargets.map((tItem, idx) => (
                    <div key={idx} className="flex-row">
                      <span style={{ fontSize: 12, color: "var(--text-muted)", width: 54 }}>
                        {s.modelN(idx + 1)}
                      </span>
                      <select
                        style={{ minWidth: 130 }}
                        value={tItem.provider}
                        onChange={(e) => {
                          const p = e.target.value as CompareTarget["provider"];
                          const next = [...compareTargets];
                          next[idx] =
                            p === "openai"
                              ? { provider: "openai", model: "gpt-transcribe", kind: "transcription" }
                              : p === "openrouter"
                              ? { provider: "openrouter", model: "google/gemini-3.8-flash", kind: "chat" }
                              : { provider: "local", model: settings.local_model, kind: "transcription" };
                          setCompareTargets(next);
                        }}
                      >
                        <option value="openrouter" disabled={keysLocked && !keyPreviews.openrouter_configured}>
                          OpenRouter
                        </option>
                        <option value="openai" disabled={keysLocked && !keyPreviews.openai_configured}>
                          OpenAI
                        </option>
                        <option value="local">{s.offlineOpt}</option>
                      </select>

                      {tItem.provider === "openai" && (
                        <select
                          className="ltr"
                          value={tItem.model}
                          onChange={(e) => {
                            const next = [...compareTargets];
                            next[idx] = { ...tItem, model: e.target.value };
                            setCompareTargets(next);
                          }}
                        >
                          {openaiModels.map((m) => (
                            <option key={m.id} value={m.id}>
                              {m.name || m.id} {m.price ? `(${m.price})` : ""}
                            </option>
                          ))}
                        </select>
                      )}

                      {tItem.provider === "openrouter" && (
                        <select
                          className="ltr"
                          value={tItem.model}
                          onChange={(e) => {
                            const found = openrouterModels.find((m) => m.id === e.target.value);
                            const next = [...compareTargets];
                            next[idx] = { ...tItem, model: e.target.value, kind: found?.kind || "chat" };
                            setCompareTargets(next);
                          }}
                        >
                          {openrouterModels.map((m) => (
                            <option key={m.id} value={m.id}>
                              {m.name || m.id} {m.price ? `(${m.price})` : ""}
                            </option>
                          ))}
                        </select>
                      )}

                      {tItem.provider === "local" && (
                        <select
                          className="ltr"
                          value={tItem.model}
                          onChange={(e) => {
                            const next = [...compareTargets];
                            next[idx] = { ...tItem, model: e.target.value };
                            setCompareTargets(next);
                          }}
                        >
                          {localModels.map((m) => (
                            <option key={m.id} value={m.id}>
                              {m.id} {m.installed ? "✓" : s.notInstalledTag}
                            </option>
                          ))}
                        </select>
                      )}

                      {compareTargets.length > 2 && (
                        <button
                          type="button"
                          className="btn btn-sm btn-danger"
                          title="Remove"
                          onClick={() => setCompareTargets((prev) => prev.filter((_, i) => i !== idx))}
                        >
                          ×
                        </button>
                      )}
                    </div>
                  ))}

                  <div className="flex-row" style={{ marginTop: 4, gap: 8, flexWrap: "wrap" }}>
                    {compareTargets.length < MAX_COMPARE_MODELS && (
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={() => {
                          const used = new Set(compareTargets.map((x) => `${x.provider}:${x.model}`));
                          const nextOr = openrouterModels.find((m) => !used.has(`openrouter:${m.id}`));
                          const fallback: CompareTarget = nextOr
                            ? { provider: "openrouter", model: nextOr.id, kind: nextOr.kind }
                            : { provider: "openrouter", model: "google/gemini-3.8-flash", kind: "chat" };
                          setCompareTargets((prev) => [...prev, fallback]);
                        }}
                      >
                        {s.addModel} ({compareTargets.length}/{MAX_COMPARE_MODELS})
                      </button>
                    )}
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={() => {
                        const preset = [...TOP6_COMPARE_PRESET];
                        if (!keysLocked && keyPreviews.openai) {
                          preset.push({ provider: "openai", model: "gpt-transcribe", kind: "transcription" });
                        }
                        setCompareTargets(preset.slice(0, MAX_COMPARE_MODELS));
                      }}
                    >
                      {s.top6Preset}
                    </button>
                  </div>
                </div>
              </div>

              {compareErr && <div className="alert alert-warn">{compareErr}</div>}

              {compareResults.length > 0 && (
                <div className="compare-grid">
                  {compareResults.map((r, i) => (
                    <div key={i} className="compare-card">
                      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                        <span className="ltr" style={{ fontWeight: 600, fontSize: 12 }}>
                          {r.model}
                        </span>
                        <span className="badge badge-info">{r.provider}</span>
                      </div>

                      {r.error ? (
                        <div className="compare-text" style={{ color: "var(--red)" }}>
                          {r.error}
                        </div>
                      ) : (
                        <>
                          <div className="compare-text">{r.text || "—"}</div>
                          <div
                            style={{
                              fontSize: 11.5,
                              color: "var(--text-muted)",
                              display: "flex",
                              justifyContent: "space-between",
                            }}
                          >
                            <span>⏱ {(r.ms / 1000).toFixed(2)}s</span>
                            <span>{r.cost_usd !== null ? `💰 ~$${r.cost_usd.toFixed(5)}` : s.costUnknown}</span>
                          </div>
                          <button
                            className="btn btn-sm"
                            onClick={() => {
                              if (r.provider === "openai") {
                                update({ provider: "openai", openai_model: r.model });
                              } else if (r.provider === "openrouter") {
                                const found = openrouterModels.find((m) => m.id === r.model);
                                update({
                                  provider: "openrouter",
                                  openrouter_model: r.model,
                                  openrouter_kind: found?.kind || "chat",
                                });
                              } else {
                                update({ provider: "local", local_model: r.model });
                              }
                            }}
                          >
                            {s.choosePrimary}
                          </button>
                        </>
                      )}
                    </div>
                  ))}
                </div>
              )}
            </>
          )}

          {/* ================= NETWORK ================= */}
          {tab === "network" && (
            <>
              <div className="page-title">{s.netTitle}</div>
              <div className="page-sub">{s.netSub}</div>

              <div className="alert alert-info">
                <strong>{s.netInfoTitle}</strong>
                <br />
                {s.netInfo1}
                <br />
                {s.netInfo2}
                <br />
                {s.netInfo3}
              </div>

              <div className="card">
                <div className="row">
                  <div className="row-info">
                    <div className="row-label">{s.netMode}</div>
                  </div>
                  <div className="segmented">
                    {[
                      ["auto", s.netAuto],
                      ["system", s.netSystem],
                      ["direct", s.netDirect],
                      ["manual", s.netManual],
                    ].map(([id, label]) => (
                      <button
                        key={id}
                        className={settings.network.mode === id ? "active" : ""}
                        onClick={() =>
                          update({ network: { ...settings.network, mode: id as Settings["network"]["mode"] } })
                        }
                      >
                        {label}
                      </button>
                    ))}
                  </div>
                </div>

                {settings.network.mode === "manual" && (
                  <div className="row">
                    <div className="row-info">
                      <div className="row-label">{s.proxyAddr}</div>
                      <div className="row-desc ltr">{s.proxyExample}</div>
                    </div>
                    <input
                      type="text"
                      className="ltr"
                      style={{ width: 250 }}
                      placeholder="socks5://127.0.0.1:10808"
                      value={settings.network.proxy_url}
                      onChange={(e) =>
                        update({ network: { ...settings.network, proxy_url: e.target.value } })
                      }
                    />
                  </div>
                )}

                <div className="row">
                  <div className="row-info">
                    <div className="row-label">{s.netTestLabel}</div>
                    <div className="row-desc">{s.netTestDesc}</div>
                  </div>
                  <button className="btn btn-primary btn-sm" disabled={testingNet} onClick={runNetTest}>
                    {testingNet ? s.testing : s.testConn}
                  </button>
                </div>

                {netResults.length > 0 && (
                  <div style={{ marginTop: 10 }}>
                    {netResults.map((r, i) => (
                      <div key={i} className="row" style={{ fontSize: 12 }}>
                        <div style={{ fontWeight: 600 }}>{r.route}</div>
                        <div className="flex-row">
                          <span className={`badge ${r.openai?.ok ? "badge-ok" : "badge-err"}`}>
                            OpenAI: {r.openai?.ok ? `${r.openai.ms}ms` : r.openai?.msg}
                          </span>
                          <span className={`badge ${r.openrouter?.ok ? "badge-ok" : "badge-err"}`}>
                            OpenRouter: {r.openrouter?.ok ? `${r.openrouter.ms}ms` : r.openrouter?.msg}
                          </span>
                        </div>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            </>
          )}

          {/* ================= HISTORY ================= */}
          {tab === "history" && (
            <>
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: 14 }}>
                <div>
                  <div className="page-title">{s.historyTitle}</div>
                  <div className="page-sub" style={{ marginBottom: 0 }}>
                    {s.historySub}
                  </div>
                </div>
                {history.length > 0 && (
                  <button
                    className="btn btn-danger btn-sm"
                    onClick={async () => {
                      await invoke("clear_history");
                      setHistory([]);
                    }}
                  >
                    {s.clearAll}
                  </button>
                )}
              </div>

              {history.length === 0 ? (
                <div className="card" style={{ textAlign: "center", padding: 36, color: "var(--text-muted)" }}>
                  {s.historyEmpty(formatShortcut(settings.shortcut, uiLang, status.platform))}
                </div>
              ) : (
                <>
                  {(() => {
                    const ok = history.filter((h) => !h.error && h.timings?.total_ms > 0);
                    if (ok.length === 0) return null;
                    const by = new Map<string, number[]>();
                    ok.forEach((h) => by.set(h.model, [...(by.get(h.model) || []), h.timings.total_ms]));
                    const median = (v: number[]) => {
                      const x = [...v].sort((p, q) => p - q);
                      return x[Math.floor(x.length / 2)];
                    };
                    const rows = [...by.entries()]
                      .map(([m, v]) => ({ m, n: v.length, med: median(v) }))
                      .sort((p, q) => q.n - p.n);
                    const maxMed = Math.max(...rows.map((r) => r.med));
                    return (
                      <div className="card stats-card">
                        <div className="card-title">{s.statsTitle}</div>
                        {rows.map((r) => (
                          <div key={r.m} className="stat-row">
                            <span className="stat-model en" title={r.m}>
                              {shortModel(r.m)}
                            </span>
                            <span className="stat-bar">
                              <span style={{ width: `${Math.max(6, (r.med / maxMed) * 100)}%` }} />
                            </span>
                            <span className="stat-val en">{(r.med / 1000).toFixed(1)}s</span>
                            <span className="stat-n">{s.statsRuns(r.n)}</span>
                          </div>
                        ))}
                      </div>
                    );
                  })()}
                {history.map((h) => (
                  <div key={`${h.id}-${h.ts}`} className={`history-item ${h.error ? "failed" : ""}`}>
                    {h.error ? (
                      <div className="history-error">
                        <span className="badge badge-warn">{s.failedBadge}</span>{" "}
                        <span dir="auto">{h.error}</span>
                        {retryErr[h.id] && <div className="history-retry-err">{retryErr[h.id]}</div>}
                      </div>
                    ) : (
                      <div className="history-text" dir="auto">
                        {h.text}
                      </div>
                    )}
                    <div className="history-meta">
                      <div className="flex-row" style={{ flexWrap: "wrap", gap: 6 }}>
                        <span className="en">{h.ts}</span>
                        <span className="dot-sep" />
                        <span className="en" title={h.model}>
                          {shortModel(h.model)}
                        </span>
                        {!h.error && h.timings?.total_ms > 0 && (
                          <span
                            className="time-chip en"
                            title={`${s.encLbl} ${h.timings.encode_ms}ms · ${s.reqLbl} ${h.timings.request_ms}ms · ${s.pasteLbl} ${h.timings.paste_ms}ms · ${h.route}`}
                          >
                            {(h.timings.total_ms / 1000).toFixed(1)}s
                          </span>
                        )}
                        {h.fallback && <span className="badge badge-warn">{s.offlineOpt}</span>}
                      </div>
                      {h.error ? (
                        <button
                          className="btn btn-primary btn-sm"
                          disabled={retryingId === h.id}
                          onClick={async () => {
                            setRetryingId(h.id);
                            setRetryErr((m) => ({ ...m, [h.id]: "" }));
                            try {
                              await invoke("retry_history_entry", { id: h.id });
                            } catch (e: any) {
                              setRetryErr((m) => ({ ...m, [h.id]: String(e) }));
                            } finally {
                              setTimeout(() => setRetryingId(null), 1500);
                            }
                          }}
                        >
                          {retryingId === h.id ? s.retrying : s.retry}
                        </button>
                      ) : (
                        <button
                          className="btn btn-sm btn-ghost"
                          onClick={async () => {
                            await invoke("copy_text", { text: h.text });
                            setCopiedId(h.id);
                            setTimeout(() => setCopiedId(null), 1500);
                          }}
                        >
                          {copiedId === h.id ? s.copied : s.copy}
                        </button>
                      )}
                    </div>
                  </div>
                ))}
                </>
              )}
            </>
          )}
        </div>
      </main>
    </div>
  );
}
