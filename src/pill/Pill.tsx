import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Settings, ThemeId, UiLang } from "../types";
import { t } from "../i18n";

type PillMode = "idle" | "recording" | "processing" | "done" | "error";

// 9 symmetrical bars radiating from center (index 4 = live instantaneous voice energy)
const BAR_META = [
  { delay: 4, weight: 0.42 },
  { delay: 3, weight: 0.64 },
  { delay: 2, weight: 0.84 },
  { delay: 1, weight: 0.96 },
  { delay: 0, weight: 1.0 },
  { delay: 1, weight: 0.96 },
  { delay: 2, weight: 0.84 },
  { delay: 3, weight: 0.64 },
  { delay: 4, weight: 0.42 },
];

export function Pill() {
  const [mode, setMode] = useState<PillMode>("idle");
  const [detail, setDetail] = useState("");
  const [secs, setSecs] = useState(0);
  const [lang, setLang] = useState<UiLang>("fa");
  const [theme, setTheme] = useState<ThemeId>("glass-indigo");

  const barRefs = useRef<(HTMLSpanElement | null)[]>([]);
  // 5-slot real-time energy ring (index 0 = newest) fed at ~40fps from Rust audio thread
  const historyRef = useRef<number[]>([0, 0, 0, 0, 0]);
  const displayRef = useRef<number[]>(BAR_META.map(() => 0));
  const lastMeterTsRef = useRef<number>(0);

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
        historyRef.current = [0, 0, 0, 0, 0];
        displayRef.current = BAR_META.map(() => 0);
        lastMeterTsRef.current = performance.now();
      }
    });
    const u2 = listen<{ level: number; secs: number }>("pill-meter", (e) => {
      const lvl = Math.max(0, Math.min(1, Number(e.payload.level) || 0));
      const h = historyRef.current;
      // Shift outward from center so every spoken syllable ripples symmetrically
      h[4] = h[3];
      h[3] = h[2];
      h[2] = h[1];
      h[1] = h[0];
      h[0] = lvl;
      lastMeterTsRef.current = performance.now();
      setSecs(Math.floor(e.payload.secs));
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

  // 60fps GPU-composited bar interpolation directly synced with real mic energy (zero React re-renders)
  useEffect(() => {
    if (mode !== "recording") return;
    let raf = 0;
    const minScale = 4 / 22; // crisp 4px resting dots when silent
    const frame = () => {
      const stale = performance.now() - lastMeterTsRef.current > 120;
      const h = historyRef.current;
      const d = displayRef.current;
      for (let i = 0; i < BAR_META.length; i++) {
        const meta = BAR_META[i];
        const target = stale ? 0 : h[meta.delay] * meta.weight;
        // Snappy attack when voice rises, smooth organic fall when pausing
        const speed = target >= d[i] ? 0.48 : 0.22;
        d[i] += (target - d[i]) * speed;
        if (d[i] < 0.008) d[i] = 0;
        const el = barRefs.current[i];
        if (el) {
          const scale = minScale + (1 - minScale) * Math.min(1, d[i]);
          el.style.transform = `scaleY(${scale.toFixed(3)})`;
          el.style.opacity = (0.48 + 0.52 * Math.min(1, d[i] * 1.4)).toFixed(2);
        }
      }
      raf = requestAnimationFrame(frame);
    };
    raf = requestAnimationFrame(frame);
    return () => cancelAnimationFrame(raf);
  }, [mode]);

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
              {BAR_META.map((_, i) => (
                <span
                  key={i}
                  ref={(el) => {
                    barRefs.current[i] = el;
                  }}
                  className="bar"
                />
              ))}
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
