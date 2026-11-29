import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Settings, ThemeId, UiLang } from "../types";
import { t } from "../i18n";

type PillMode = "idle" | "recording" | "processing" | "done" | "error";

const BAR_WEIGHTS = [0.42, 0.72, 1.0, 0.85, 0.95, 0.68, 0.45];

export function Pill() {
  const [mode, setMode] = useState<PillMode>("idle");
  const [detail, setDetail] = useState("");
  const [level, setLevel] = useState(0);
  const [secs, setSecs] = useState(0);
  const [tick, setTick] = useState(0);
  const [lang, setLang] = useState<UiLang>("fa");
  const [theme, setTheme] = useState<ThemeId>("glass-indigo");

  useEffect(() => {
    invoke<Settings>("get_settings")
      .then((s) => {
        setLang(s.ui_lang || "fa");
        setTheme(s.theme || "glass-indigo");
      })
      .catch(() => {});

    const u1 = listen<{ state: PillMode; detail: string }>("pill-state", (e) => {
      setMode(e.payload.state);
      setDetail(e.payload.detail || "");
      if (e.payload.state === "recording") {
        setSecs(0);
        setLevel(0.08);
      }
    });
    const u2 = listen<{ level: number; secs: number }>("pill-meter", (e) => {
      setLevel(e.payload.level);
      setSecs(e.payload.secs);
      setTick((tk) => (tk + 1) % 1000);
    });
    const u3 = listen<{ ui_lang: UiLang; theme: ThemeId }>("ui-prefs", (e) => {
      if (e.payload.ui_lang) setLang(e.payload.ui_lang);
      if (e.payload.theme) setTheme(e.payload.theme);
    });
    return () => {
      u1.then((f) => f());
      u2.then((f) => f());
      u3.then((f) => f());
    };
  }, []);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    document.documentElement.dir = lang === "en" ? "ltr" : "rtl";
    document.documentElement.lang = lang;
  }, [theme, lang]);

  // Safety auto-dismiss so error/done pills can never remain stuck on screen
  useEffect(() => {
    if (mode !== "error" && mode !== "done") return;
    const ms = mode === "error" ? 2800 : 1200;
    const tmr = setTimeout(() => setMode("idle"), ms);
    return () => clearTimeout(tmr);
  }, [mode, detail]);

  const fmtTime = (s: number) => {
    const m = Math.floor(s / 60);
    const r = Math.floor(s % 60);
    return `${m}:${r.toString().padStart(2, "0")}`;
  };

  if (mode === "idle") return null;
  const s = t(lang);

  return (
    <div className="pill-wrap">
      <div className={`pill ${mode}`}>
        {mode === "recording" && (
          <>
            <span className="rec-dot" />
            <div className="bars">
              {BAR_WEIGHTS.map((w, i) => {
                const wave = 0.7 + 0.3 * Math.sin(tick * 0.45 + i * 1.1);
                const h = Math.max(4, Math.min(22, Math.round(4 + level * 20 * w * wave)));
                return <span key={i} className="bar" style={{ height: `${h}px` }} />;
              })}
            </div>
            <span className="timer">{fmtTime(secs)}</span>
          </>
        )}

        {mode === "processing" && (
          <>
            <span className="spinner" />
            <span className="label">{detail || s.pillProcessing}</span>
          </>
        )}

        {mode === "done" && (
          <>
            <span className="check">✓</span>
            <span className="label">
              {s.pillDone} {detail ? `(${detail})` : ""}
            </span>
          </>
        )}

        {mode === "error" && (
          <>
            <span className="err-icon">!</span>
            <span className="label" title={detail}>
              {detail || s.pillError}
            </span>
          </>
        )}
      </div>
    </div>
  );
}
