import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Settings, ThemeId, UiLang } from "../types";
import { t } from "../i18n";

type PillMode = "idle" | "recording" | "processing" | "done" | "error";

// Minimal 7-bar organic silhouette (fluid, graceful dance driven sensitively by voice energy)
const BAR_WEIGHTS = [0.44, 0.74, 1.0, 0.84, 0.95, 0.68, 0.46];

export function Pill() {
  const [mode, setMode] = useState<PillMode>("idle");
  const [detail, setDetail] = useState("");
  const [copied, setCopied] = useState(false);
  const [saved, setSaved] = useState(false);
  const [procSecs, setProcSecs] = useState(0);
  const [secs, setSecs] = useState(0);
  const [lang, setLang] = useState<UiLang>("fa");
  const [theme, setTheme] = useState<ThemeId>("glass-indigo");

  const barRefs = useRef<(HTMLSpanElement | null)[]>([]);
  const targetLevelRef = useRef<number>(0);
  const smoothLevelRef = useRef<number>(0);
  const barValsRef = useRef<number[]>(BAR_WEIGHTS.map(() => 0));
  const phaseRef = useRef<number>(0);
  const lastMeterTsRef = useRef<number>(0);

  useEffect(() => {
    invoke<Settings>("get_settings")
      .then((s) => {
        setLang(s.ui_lang || "fa");
        setTheme(s.theme || "glass-indigo");
      })
      .catch(() => {});

    const u1 = listen<{ state: PillMode; detail: string; copied?: boolean; saved?: boolean }>(
      "pill-state",
      (e) => {
      setMode(e.payload.state);
      setDetail(e.payload.detail || "");
      setCopied(!!e.payload.copied);
      setSaved(!!e.payload.saved);
      if (e.payload.state === "recording") {
        setSecs(0);
        targetLevelRef.current = 0;
        smoothLevelRef.current = 0;
        barValsRef.current = BAR_WEIGHTS.map(() => 0);
        lastMeterTsRef.current = performance.now();
      }
      },
    );
    const u2 = listen<{ level: number; secs: number }>("pill-meter", (e) => {
      targetLevelRef.current = Math.max(0, Math.min(1, Number(e.payload.level) || 0));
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

  // Silky 60fps minimal organic dance: gently breathes when quiet, fluidly blooms with voice
  useEffect(() => {
    if (mode !== "recording") return;
    let raf = 0;
    let prevTs = performance.now();
    const minH = 4;
    const maxH = 22;
    const frame = (now: number) => {
      const dt = Math.min(0.05, (now - prevTs) / 1000);
      prevTs = now;
      const stale = now - lastMeterTsRef.current > 150;
      const rawTarget = stale ? 0 : targetLevelRef.current;

      // Soft envelope tracking so speech rises responsively and fades gracefully
      const cur = smoothLevelRef.current;
      const lvl = cur + (rawTarget - cur) * (rawTarget >= cur ? 0.36 : 0.14);
      smoothLevelRef.current = lvl;

      // Phase glides smoothly — slower calm breath during silence, livelier dance while speaking
      phaseRef.current += dt * (2.6 + lvl * 9.5);
      const ph = phaseRef.current;
      const bars = barValsRef.current;

      for (let i = 0; i < BAR_WEIGHTS.length; i++) {
        const w = BAR_WEIGHTS[i];
        // Fluid dual-sine organic dance like the classic wave, scaled cleanly by real voice energy
        const dance =
          0.62 +
          0.26 * Math.sin(ph + i * 1.15) +
          0.12 * Math.sin(ph * 1.55 - i * 0.85);
        const idleBreath = 0.055 * (0.5 + 0.5 * Math.sin(ph * 0.75 + i * 0.9));
        const targetNorm = Math.min(1, idleBreath + lvl * w * dance * 1.18);

        bars[i] += (targetNorm - bars[i]) * (targetNorm >= bars[i] ? 0.38 : 0.18);
        const el = barRefs.current[i];
        if (el) {
          const scale = (minH + (maxH - minH) * Math.min(1, bars[i])) / maxH;
          el.style.transform = `scaleY(${scale.toFixed(3)})`;
          el.style.opacity = (0.56 + 0.44 * Math.min(1, lvl * 1.35 + 0.1)).toFixed(2);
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

  // Elapsed time while transcribing, so a slow request is visible instead of a silent spinner
  useEffect(() => {
    if (mode !== "processing") return;
    const start = performance.now();
    setProcSecs(0);
    const tmr = setInterval(() => setProcSecs((performance.now() - start) / 1000), 100);
    return () => clearInterval(tmr);
  }, [mode]);

  // Safety auto-dismiss so error/done pills can never remain stuck on screen
  useEffect(() => {
    if (mode !== "error" && mode !== "done") return;
    const ms = mode === "error" ? (saved ? 4800 : 2800) : copied ? 1900 : 1200;
    const tmr = setTimeout(() => setMode("idle"), ms);
    return () => clearTimeout(tmr);
  }, [mode, detail, saved, copied]);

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
              {BAR_WEIGHTS.map((_, i) => (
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
            <span className="text-col">
              <span className="label">{detail || s.pillProcessing}</span>
              {procSecs > 3 && <span className="sub">{s.pillEsc}</span>}
            </span>
            {procSecs >= 1 && <span className="timer">{procSecs.toFixed(1)}s</span>}
          </>
        )}

        {mode === "done" && (
          <>
            <span className="check">✓</span>
            <span className="text-col">
              <span className="label">{s.pillDone}</span>
              {copied && <span className="sub">{s.pillCopied}</span>}
            </span>
            {detail && <span className="timer">{detail}</span>}
          </>
        )}

        {mode === "error" && (
          <>
            <span className="err-icon">!</span>
            <span className="text-col">
              <span className="label" title={detail}>
                {detail || s.pillError}
              </span>
              {saved && <span className="sub">{s.pillSaved}</span>}
            </span>
          </>
        )}
      </div>
    </div>
  );
}
