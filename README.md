# Glossa

A lightweight, high-performance Windows bilingual (Chinese ↔ English) desktop translator built in **Rust** (`eframe`/`egui` + native Win32/WinRT APIs).

Works **out of the box with free translation services** (zero API keys required), and optionally supports **DeepSeek** streaming AI translation with your own API key.

## Features

- **5 Translation & Dictionary Services (freely toggleable)**
  - **Youdao Dictionary** *(Free, enabled by default; optional OpenAPI v3)* — US/UK IPA phonetics, click-to-play pronunciation audio, part-of-speech definitions, exam tags, word forms, bilingual examples, and sentence translation.
  - **Bing Translator** *(Free, enabled by default; no API key)* — Microsoft Bing neural translation with cached web session tokens (works directly worldwide without proxy).
  - **Google Translate** *(Free, opt-in; no API key)* — Fast neural translation via POST with paragraph preservation.
  - **MyMemory** *(Free, opt-in; no API key)* — Public REST translation API with automatic UTF-8 chunking for long text.
  - **DeepSeek** *(Optional API key; auto-enabled when `DEEPSEEK_API_KEY` is set)* — Real-time SSE streaming contextual translation (`deepseek-chat` or any OpenAI-compatible model/base URL).
  - Toggle any combination of services directly from the **quick-toggle bar in the popover** or in **Settings**. Turning a service on immediately translates the active query without re-running other services.
- **Bilingual UI (简体中文 / English)**
  - Defaults to **Simplified Chinese (`简体中文`)**, with one-click switching between **简体中文** and **English** from the popover (`中/EN`), **Settings → 界面语言 / UI language**, or the system tray menu.
- **Instant Selection & Hotkey Translation**
  - **Hover trigger pill**: Select text with your mouse (drag or double-click) to summon a non-activating Win32 layered hover pill (`Translate` + `Copy`) with zero focus stealing.
  - **`Ctrl+Alt+D`**: Translate selected text anywhere on Windows (or open a ready-to-type popover).
  - **`Ctrl+Alt+S`**: Capture any screen region and translate text using in-process Windows OCR (`Windows.Media.Ocr`, zero external dependencies).
  - **Auto-translate clipboard screenshots**: Optional toggle (`Auto Shot`) to automatically OCR and translate screenshots copied to the clipboard.
- **Refined Native Windows Desktop UX**
  - Auto Chinese ↔ English detection with one-click direction cycling (`Auto` / `EN → 中文` / `中文 → EN`).
  - Porcelain Light and Obsidian Slate Dark themes, adjustable reading font size (`11–22 px`), frameless resizing, balanced multi-band layout, pin-on-top, multi-monitor DPI awareness, and native `Shell_NotifyIconW` system tray.
  - Optional launch at Windows startup (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run` via `--background`).

## Quick Start

### Prerequisites
- Windows 10 / 11 (x64)
- [Rust toolchain](https://rustup.rs/) (`stable` MSVC or `x86_64-pc-windows-gnullvm`)

### Build & Run
```powershell
git clone https://github.com/Dabendi/glossa.git
cd glossa

# Build release binary (MSVC toolchain)
cargo build --release

# Launch the translator popover
.\run_glossa.bat --open
```

> **Using the `x86_64-pc-windows-gnullvm` target?**
> ```powershell
> cargo build --release --target x86_64-pc-windows-gnullvm
> .\run_glossa.bat --open
> ```

### Configuration (Optional API Keys)
Glossa works immediately with free services (**Youdao Dictionary**, **Google Translate**, **Bing Translator**, **MyMemory**).

To enable **DeepSeek** (or optional Youdao OpenAPI v3 credentials), either:
1. Open **Settings** from the popover or system tray and enter your key, **or**
2. Copy `.env.example` to `.env` and fill in your key:
   ```env
   DEEPSEEK_API_KEY=sk-your-key-here
   DEEPSEEK_BASE_URL=https://api.deepseek.com
   DEEPSEEK_MODEL=deepseek-chat
   ```

> **Note:** `.env` and `glossa_settings.json` are gitignored so your API keys and local preferences stay private on your machine.

## CLI Flags
- `--open` — Open the translator popover immediately (default for manual launch)
- `--background` — Start silently in the Windows system tray (used for Windows startup)

## Tests
```powershell
cargo test -- --test-threads=1
```

## License
[MIT](LICENSE)
