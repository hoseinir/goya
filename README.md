# Goya

Lightweight voice-to-text desktop app for macOS and Windows. Hold a shortcut, speak in Persian or English (or both), and the transcript gets pasted straight into whatever app you're typing in.

Built with Tauri, Rust, and React.

## Download

Grab the latest installer from the [Releases](../../releases/latest) page:

- **Windows (x64):** `Goya_0.2.0_x64-setup.exe`
- **macOS (Apple Silicon):** `Goya_0.2.0_aarch64.dmg`

### First-run notes

- **Windows:** Since the installer isn't code-signed, Windows SmartScreen will show a warning on first run. Click **More info** -> **Run anyway**.
- **macOS:** Drag Goya to Applications. If Gatekeeper blocks it, go to **System Settings -> Privacy & Security -> Open Anyway** (or run `xattr -cr /Applications/Goya.app`), then allow Microphone and Accessibility access.

## What it does

- Press-and-hold, toggle, or hybrid recording shortcut (supports keyboard keys and extra mouse buttons like Middle/Back/Forward).
- Small floating overlay pill at the bottom of the active screen that doesn't steal focus.
- Automatic Persian text cleanup (ZWNJ/half-space fixes, Arabic-to-Persian letters, punctuation, optional RTL mark) while keeping English terms intact.
- Works with OpenRouter (Gemini Flash, Whisper, etc.), OpenAI, or fully offline via `whisper.cpp` as a fallback.
- Auto-detects system VPNs and local proxies (v2rayN, Clash, Hiddify, NekoRay) without manual setup.
- Bilingual UI (Persian / English) with 6 themes and local transcript history.

## Building from source

Requires Node.js 20+, Rust, and CMake (for the offline `whisper-cli` binary).

```bash
npm install
npm run tauri build
```

For Windows:

```powershell
npm install
npm run tauri build -- --config src-tauri/tauri.windows.conf.json
```

If you want to pre-configure and lock API keys at compile time for a private/team build, copy `src-tauri/admin_keys.example.json` to `src-tauri/admin_keys.json` and fill in your keys before building. That file is gitignored.

## License

MIT
