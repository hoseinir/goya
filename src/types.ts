export type UiLang = "fa" | "en";

export type ThemeId =
  | "glass-indigo"
  | "midnight-blue"
  | "frost-white"
  | "emerald-dark"
  | "rose-dark"
  | "amber-dark";

export interface NetworkSettings {
  mode: "auto" | "direct" | "system" | "manual";
  proxy_url: string;
}

export interface Settings {
  shortcut: string[];
  mode: "hybrid" | "ptt" | "toggle";
  provider: "openai" | "openrouter" | "local";
  openai_model: string;
  openrouter_model: string;
  openrouter_kind: "transcription" | "chat";
  language: string;
  vocabulary: string;
  digits: "latin" | "persian";
  fix_rtl: boolean;
  auto_paste: boolean;
  sounds: boolean;
  mic_device: string | null;
  mic_always_on: boolean;
  cleanup_enabled: boolean;
  cleanup_provider: "openai" | "openrouter";
  cleanup_model: string;
  network: NetworkSettings;
  fallback_offline: boolean;
  local_model: string;
  autostart: boolean;
  onboarded: boolean;
  ui_lang: UiLang;
  theme: ThemeId;
}

export interface Timings {
  audio_secs: number;
  trim_secs: number;
  stop_ms: number;
  encode_ms: number;
  request_ms: number;
  model_ms: number | null;
  cleanup_ms: number;
  paste_ms: number;
  total_ms: number;
  bytes: number;
}

export interface HistoryEntry {
  id: number;
  ts: string;
  text: string;
  raw: string;
  provider: string;
  model: string;
  route: string;
  cost_usd: number | null;
  fallback: boolean;
  /** set when transcription failed; audio is saved and can be retried */
  error?: string | null;
  timings: Timings;
}

export interface ModelInfo {
  id: string;
  name: string;
  kind: "transcription" | "chat";
  price: string | null;
}

export interface LocalModel {
  id: string;
  name: string;
  filename: string;
  url: string;
  size_mb: number;
  note: string;
  installed: boolean;
  size_on_disk_mb: number;
}

export interface CompareTarget {
  provider: "openai" | "openrouter" | "local";
  model: string;
  kind: "transcription" | "chat";
}

export interface CompareResult {
  provider: string;
  model: string;
  text: string;
  ms: number;
  model_ms: number | null;
  cost_usd: number | null;
  route: string;
  error: string | null;
}

export interface KeyPreviews {
  locked: boolean;
  openai: string | null;
  openrouter: string | null;
  openai_configured: boolean;
  openrouter_configured: boolean;
}

const KEY_LABELS_FA_MAC: Record<string, string> = {
  AltGr: "Option راست ⌥",
  Alt: "Option چپ ⌥",
  ControlLeft: "Control چپ ⌃",
  ControlRight: "Control راست ⌃",
  ShiftLeft: "Shift چپ ⇧",
  ShiftRight: "Shift راست ⇧",
  MetaLeft: "Command چپ ⌘",
  MetaRight: "Command راست ⌘",
  Function: "Fn",
  CapsLock: "Caps Lock",
  Space: "Space",
  Return: "Enter",
  Tab: "Tab",
  Escape: "Esc",
  Mouse3: "کلیک وسط موس",
  Mouse4: "دکمه Back موس (4)",
  Mouse5: "دکمه Forward موس (5)",
};

const KEY_LABELS_FA_WIN: Record<string, string> = {
  ...KEY_LABELS_FA_MAC,
  AltGr: "Alt راست (AltGr)",
  Alt: "Alt چپ",
  ControlLeft: "Ctrl چپ",
  ControlRight: "Ctrl راست",
  MetaLeft: "کلید Win چپ ⊞",
  MetaRight: "کلید Win راست ⊞",
};

const KEY_LABELS_EN_MAC: Record<string, string> = {
  AltGr: "Right Option ⌥",
  Alt: "Left Option ⌥",
  ControlLeft: "Left Control ⌃",
  ControlRight: "Right Control ⌃",
  ShiftLeft: "Left Shift ⇧",
  ShiftRight: "Right Shift ⇧",
  MetaLeft: "Left Command ⌘",
  MetaRight: "Right Command ⌘",
  Function: "Fn",
  CapsLock: "Caps Lock",
  Space: "Space",
  Return: "Enter",
  Tab: "Tab",
  Escape: "Esc",
  Mouse3: "Middle Mouse",
  Mouse4: "Mouse Back (4)",
  Mouse5: "Mouse Forward (5)",
};

const KEY_LABELS_EN_WIN: Record<string, string> = {
  ...KEY_LABELS_EN_MAC,
  AltGr: "Right Alt (AltGr)",
  Alt: "Left Alt",
  ControlLeft: "Left Ctrl",
  ControlRight: "Right Ctrl",
  MetaLeft: "Left Win",
  MetaRight: "Right Win",
};

export function formatKey(k: string, lang: UiLang = "fa", platform: string = "macos"): string {
  const isWin = platform === "windows";
  const map =
    lang === "en"
      ? isWin
        ? KEY_LABELS_EN_WIN
        : KEY_LABELS_EN_MAC
      : isWin
      ? KEY_LABELS_FA_WIN
      : KEY_LABELS_FA_MAC;
  if (map[k]) return map[k];
  if (k.startsWith("Key")) return k.slice(3);
  if (k.startsWith("Num")) return k.slice(3);
  return k;
}

export function formatShortcut(combo: string[], lang: UiLang = "fa", platform: string = "macos"): string {
  if (!combo || combo.length === 0) return lang === "en" ? "Not set" : "تعیین نشده";
  return combo.map((k) => formatKey(k, lang, platform)).join(" + ");
}
