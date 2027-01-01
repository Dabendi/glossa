# Glossa

A lightweight, high-performance Windows bilingual (Chinese ↔ English) desktop translator built in **Rust** (`eframe`/`egui` + native Win32/WinRT APIs).

Works **out of the box with free translation services** (zero API keys required), and optionally supports **DeepSeek** streaming AI translation with your own API key.

## Features

- **5 Translation & Dictionary Services (freely toggleable)**
  - **Youdao Dictionary** *(Free; optional OpenAPI v3)* — US/UK IPA phonetics, click-to-play pronunciation audio, part-of-speech definitions, exam tags, word forms, bilingual examples, and sentence translation.
  - **Google Translate** *(Free; no API key)* — Fast neural translation via POST with paragraph preservation.
  - **Bing Translator** *(Free; no API key)* — Microsoft Bing neural translation with cached web session tokens (works directly worldwide without proxy).
  - **MyMemory** *(Free; no API key)* — Public REST translation API with automatic UTF-8 chunking for long text.
  - **DeepSeek** *(Optional API key)* — Real-time SSE streaming contextual translation (`deepseek-chat` or any OpenAI-compatible model/base URL), **Natural English** rewrites (*Casual* / *Natural* / *Professional*, each with its own Copy button), and **DeepSeek Explain** sentence breakdowns.
  - Toggle any combination of services directly from the **quick-toggle bar in the popover** or in **Settings**. Turning a service on immediately translates the active query without re-running other services.
- **Opt-In Live Speech Transcription & Auto-Translation (`Ctrl+Alt+L`)**
  - Disabled by default (`0 MB` extra RAM / `0%` CPU until enabled).
  - Captures Windows system audio (WASAPI loopback for YouTube / desktop audio) or microphone input, using either the built-in pure-Rust **Moonshine ASR** (`candle-core` + `candle-nn`) or an optional OpenAI-compatible **Cloud STT** endpoint, with both an integrated transcript view and a floating **Subtitle Bar**.
- **Instant Selection & Hotkey Translation**
  - **Hover trigger pill**: Select text with your mouse (drag or double-click) to summon a non-activating Win32 layered hover pill (`Translate` + `Copy`) with zero focus stealing.
  - **`Ctrl+Alt+D`**: Translate selected text anywhere on Windows (or open a ready-to-type popover).
  - **`Ctrl+Alt+S`**: Capture any screen region and translate text using in-process Windows OCR (`Windows.Media.Ocr`, zero external dependencies).
  - **Auto-translate clipboard screenshots**: Optional toggle (`Auto Shot`) to automatically OCR and translate screenshots copied to the clipboard.
- **Refined Native Windows Desktop UX**
  - Auto Chinese ↔ English detection with one-click direction cycling (`Auto` / `EN → 中文` / `中文 → EN`).
  - Porcelain Light and Obsidian Slate Dark themes, adjustable reading font size (`11–22 px`), frameless resizing, balanced multi-band layout, configurable **Pin window by default** (off by default), multi-monitor DPI awareness, and native `Shell_NotifyIconW` system tray.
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
