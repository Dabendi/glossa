//! Shared data contracts for Glossa-RS across core, providers, platform, and UI layers.

use serde::{Deserialize, Serialize};

pub const APP_NAME: &str = "Glossa";
pub const APP_VERSION: &str = "0.1.0";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum LangCode {
    #[default]
    Auto,
    Zh,
    En,
}

impl LangCode {
    pub fn as_str(&self) -> &'static str {
        match self {
            LangCode::Auto => "auto",
            LangCode::Zh => "zh",
            LangCode::En => "en",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    Light,
    Dark,
}

impl ThemeMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "dark" => ThemeMode::Dark,
            _ => ThemeMode::Light,
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            ThemeMode::Light => ThemeMode::Dark,
            ThemeMode::Dark => ThemeMode::Light,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LanguagePair {
    pub source: LangCode,
    pub target: LangCode,
}

impl LanguagePair {
    pub fn new(source: LangCode, target: LangCode) -> Self {
        Self { source, target }
    }

    pub fn badge_label(&self) -> String {
        let s = if self.source == LangCode::Zh { "中文" } else { "EN" };
        let t = if self.target == LangCode::Zh { "中文" } else { "EN" };
        format!("{s} → {t}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectionEvent {
    pub text: String,
    pub screen_x: i32,
    pub screen_y: i32,
    pub trigger: String, // "mouse" | "hotkey"
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExampleSentence {
    pub source: String,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct YoudaoDictResult {
    pub query: String,
    pub headword: String,
    pub us_phonetic: String,
    pub uk_phonetic: String,
    pub us_audio_url: String,
    pub uk_audio_url: String,
    pub definitions: Vec<String>,
    pub web_translations: Vec<String>,
    pub exam_tags: Vec<String>,
    pub word_forms: Vec<(String, String)>,
    pub examples: Vec<ExampleSentence>,
    pub sentence_translation: String,
    pub source_mode: String, // "free" | "openapi"
    pub error: Option<String>,
    pub elapsed_ms: u64,
}

impl YoudaoDictResult {
    pub fn new(query: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            source_mode: "free".to_string(),
            ..Default::default()
        }
    }

    pub fn has_dictionary_content(&self) -> bool {
        !self.definitions.is_empty()
            || !self.us_phonetic.is_empty()
            || !self.uk_phonetic.is_empty()
            || !self.web_translations.is_empty()
    }

    pub fn primary_copy_text(&self) -> String {
        if !self.sentence_translation.is_empty() {
            return self.sentence_translation.clone();
        }
        if !self.definitions.is_empty() {
            return self.definitions.join("\n");
        }
        if !self.web_translations.is_empty() {
            return self.web_translations.join("; ");
        }
        String::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FreeServiceKind {
    Google,
    Bing,
    MyMemory,
}

impl FreeServiceKind {
    pub const ALL: [FreeServiceKind; 3] = [
        FreeServiceKind::Google,
        FreeServiceKind::Bing,
        FreeServiceKind::MyMemory,
    ];

    pub fn id(self) -> &'static str {
        match self {
            FreeServiceKind::Google => "google",
            FreeServiceKind::Bing => "bing",
            FreeServiceKind::MyMemory => "mymemory",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            FreeServiceKind::Google => "Google Translate",
            FreeServiceKind::Bing => "Bing Translator",
            FreeServiceKind::MyMemory => "MyMemory",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            FreeServiceKind::Google => "Google",
            FreeServiceKind::Bing => "Bing",
            FreeServiceKind::MyMemory => "MyMemory",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TranslationService {
    DeepSeek,
    Youdao,
    Google,
    Bing,
    MyMemory,
}

impl TranslationService {
    pub const ALL: [TranslationService; 5] = [
        TranslationService::DeepSeek,
        TranslationService::Youdao,
        TranslationService::Google,
        TranslationService::Bing,
        TranslationService::MyMemory,
    ];

    pub fn display_name(self) -> &'static str {
        match self {
            TranslationService::DeepSeek => "DeepSeek",
            TranslationService::Youdao => "Youdao Dictionary",
            TranslationService::Google => "Google Translate",
            TranslationService::Bing => "Bing Translator",
            TranslationService::MyMemory => "MyMemory",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            TranslationService::DeepSeek => "DeepSeek",
            TranslationService::Youdao => "Youdao",
            TranslationService::Google => "Google",
            TranslationService::Bing => "Bing",
            TranslationService::MyMemory => "MyMemory",
        }
    }

    pub fn is_free(self) -> bool {
        !matches!(self, TranslationService::DeepSeek)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            TranslationService::DeepSeek => "deepseek",
            TranslationService::Youdao => "youdao",
            TranslationService::Google => "google",
            TranslationService::Bing => "bing",
            TranslationService::MyMemory => "mymemory",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "google" => TranslationService::Google,
            "youdao" => TranslationService::Youdao,
            "bing" => TranslationService::Bing,
            "mymemory" => TranslationService::MyMemory,
            _ => TranslationService::DeepSeek,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LiveAudioSource {
    #[default]
    SystemAudio,
    Microphone,
}

impl LiveAudioSource {
    pub fn as_str(self) -> &'static str {
        match self {
            LiveAudioSource::SystemAudio => "system_audio",
            LiveAudioSource::Microphone => "microphone",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "microphone" | "mic" => LiveAudioSource::Microphone,
            _ => LiveAudioSource::SystemAudio,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            LiveAudioSource::SystemAudio => "System Audio (YouTube / Desktop)",
            LiveAudioSource::Microphone => "Microphone",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            LiveAudioSource::SystemAudio => "System Audio",
            LiveAudioSource::Microphone => "Mic",
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            LiveAudioSource::SystemAudio => LiveAudioSource::Microphone,
            LiveAudioSource::Microphone => LiveAudioSource::SystemAudio,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SpeechEngineKind {
    #[default]
    LocalMoonshineTiny,
    LocalMoonshineBase,
    CloudOpenAi,
}

impl SpeechEngineKind {
    pub const ALL: [SpeechEngineKind; 3] = [
        SpeechEngineKind::LocalMoonshineTiny,
        SpeechEngineKind::LocalMoonshineBase,
        SpeechEngineKind::CloudOpenAi,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            SpeechEngineKind::LocalMoonshineTiny => "local_moonshine_tiny",
            SpeechEngineKind::LocalMoonshineBase => "local_moonshine_base",
            SpeechEngineKind::CloudOpenAi => "cloud_openai",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "local_moonshine_base" | "moonshine_base" | "base" => {
                SpeechEngineKind::LocalMoonshineBase
            }
            "cloud_openai" | "cloud" | "openai" | "groq" => SpeechEngineKind::CloudOpenAi,
            _ => SpeechEngineKind::LocalMoonshineTiny,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            SpeechEngineKind::LocalMoonshineTiny => "Local Moonshine Tiny (~108 MB, fastest)",
            SpeechEngineKind::LocalMoonshineBase => "Local Moonshine Base (~247 MB, higher accuracy)",
            SpeechEngineKind::CloudOpenAi => "Cloud STT API (Groq / OpenAI)",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            SpeechEngineKind::LocalMoonshineTiny => "Moonshine Tiny",
            SpeechEngineKind::LocalMoonshineBase => "Moonshine Base",
            SpeechEngineKind::CloudOpenAi => "Cloud STT",
        }
    }

    pub fn is_local(self) -> bool {
        !matches!(self, SpeechEngineKind::CloudOpenAi)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LiveSpeechRuntimeState {
    #[default]
    Stopped,
    Downloading,
    LoadingModel,
    Listening,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SimpleTranslateResult {
    pub query: String,
    pub translation: String,
    pub engine: String,
    pub error: Option<String>,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DeepSeekResult {
    pub query: String,
    pub translation: String,
    pub model: String,
    pub error: Option<String>,
    pub elapsed_ms: u64,
    pub is_streaming: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NaturalEnglishVariant {
    pub style: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct NaturalEnglishResult {
    pub query: String,
    pub variants: Vec<NaturalEnglishVariant>,
    pub raw_text: String,
    pub model: String,
    pub error: Option<String>,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct OcrResult {
    pub zh_lines: Vec<String>,
    pub en_lines: Vec<String>,
    pub text: String,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RgbaImageData {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>, // RGBA8 row-major, len == width * height * 4
}

impl RgbaImageData {
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Self {
        Self {
            width,
            height,
            pixels,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.width == 0
            || self.height == 0
            || self.pixels.len() < (self.width as usize) * (self.height as usize) * 4
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    pub deepseek_api_key: String,
    pub deepseek_base_url: String,
    pub deepseek_model: String,
    pub youdao_app_key: String,
    pub youdao_app_secret: String,
    pub enable_hover_icon: bool,
    pub hover_dwell_ms: u32,
    pub auto_start: bool,
    pub theme: ThemeMode,
    pub enable_deepseek: bool,
    pub enable_youdao: bool,
    pub enable_google: bool,
    pub enable_bing: bool,
    pub enable_mymemory: bool,
    pub hotkey_display: String,
    pub screenshot_hotkey_display: String,
    pub font_size: u32,
    pub auto_translate_screenshot: bool,
    pub pin_by_default: bool,
    pub popover_width: u32,
    pub popover_height: u32, // 0 = auto-fit height until user resizes vertically
    // Live speech transcription & auto-translation (OFF by default: 0 MB RAM / 0% CPU until enabled)
    pub enable_live_speech: bool,
    pub live_speech_auto_listen: bool,
    pub live_speech_source: LiveAudioSource,
    pub live_speech_engine: SpeechEngineKind,
    pub live_speech_translator: TranslationService,
    pub live_speech_subtitle_bar: bool,
    pub live_speech_hotkey_display: String,
    pub stt_api_key: String,
    pub stt_base_url: String,
    pub stt_model: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EnabledServices {
    pub deepseek: bool,
    pub youdao: bool,
    pub google: bool,
    pub bing: bool,
    pub mymemory: bool,
}

impl EnabledServices {
    pub fn is_enabled(&self, service: TranslationService) -> bool {
        match service {
            TranslationService::DeepSeek => self.deepseek,
            TranslationService::Youdao => self.youdao,
            TranslationService::Google => self.google,
            TranslationService::Bing => self.bing,
            TranslationService::MyMemory => self.mymemory,
        }
    }

    pub fn is_free_enabled(&self, kind: FreeServiceKind) -> bool {
        match kind {
            FreeServiceKind::Google => self.google,
            FreeServiceKind::Bing => self.bing,
            FreeServiceKind::MyMemory => self.mymemory,
        }
    }

    pub fn enabled_count(&self) -> usize {
        (self.deepseek as usize)
            + (self.youdao as usize)
            + (self.google as usize)
            + (self.bing as usize)
            + (self.mymemory as usize)
    }
}

impl AppConfig {
    pub fn enabled_services(&self) -> EnabledServices {
        EnabledServices {
            deepseek: self.enable_deepseek,
            youdao: self.enable_youdao,
            google: self.enable_google,
            bing: self.enable_bing,
            mymemory: self.enable_mymemory,
        }
    }

    pub fn is_service_enabled(&self, service: TranslationService) -> bool {
        self.enabled_services().is_enabled(service)
    }

    pub fn set_service_enabled(&mut self, service: TranslationService, enabled: bool) {
        match service {
            TranslationService::DeepSeek => self.enable_deepseek = enabled,
            TranslationService::Youdao => self.enable_youdao = enabled,
            TranslationService::Google => self.enable_google = enabled,
            TranslationService::Bing => self.enable_bing = enabled,
            TranslationService::MyMemory => self.enable_mymemory = enabled,
        }
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            deepseek_api_key: String::new(),
            deepseek_base_url: "https://api.deepseek.com".to_string(),
            deepseek_model: "deepseek-chat".to_string(),
            youdao_app_key: String::new(),
            youdao_app_secret: String::new(),
            enable_hover_icon: true,
            hover_dwell_ms: 150,
            auto_start: false,
            theme: ThemeMode::Light,
            enable_deepseek: true,
            enable_youdao: true,
            enable_google: true,
            enable_bing: false,
            enable_mymemory: false,
            hotkey_display: "Ctrl+Alt+D".to_string(),
            screenshot_hotkey_display: "Ctrl+Alt+S".to_string(),
            font_size: 14,
            auto_translate_screenshot: true,
            pin_by_default: false,
            popover_width: 436,
            popover_height: 0,
            enable_live_speech: false,
            live_speech_auto_listen: true,
            live_speech_source: LiveAudioSource::SystemAudio,
            live_speech_engine: SpeechEngineKind::LocalMoonshineTiny,
            live_speech_translator: TranslationService::DeepSeek,
            live_speech_subtitle_bar: false,
            live_speech_hotkey_display: "Ctrl+Alt+L".to_string(),
            stt_api_key: String::new(),
            stt_base_url: "https://api.groq.com/openai/v1".to_string(),
            stt_model: "whisper-large-v3-turbo".to_string(),
        }
    }
}

/// UI commands emitted by controller / platform / tray to the GUI loop.
#[derive(Debug, Clone)]
pub enum AppEvent {
    MouseSelectionCaptured {
        text: String,
        physical_x: i32,
        physical_y: i32,
    },
    HoverTriggered {
        text: String,
        physical_x: i32,
        physical_y: i32,
    },
    HoverNaturalTriggered {
        text: String,
        physical_x: i32,
        physical_y: i32,
    },
    HotkeyTriggered {
        text: Option<String>,
        physical_x: i32,
        physical_y: i32,
    },
    ScreenshotHotkeyTriggered,
    LiveSpeechHotkeyTriggered,
    DismissHoverRequested,
    DismissOutsideClick {
        physical_x: i32,
        physical_y: i32,
    },
    OcrDone {
        request_id: u64,
        result: OcrResult,
        physical_x: i32,
        physical_y: i32,
    },
    DeepSeekChunk {
        request_id: u64,
        chunk: String,
    },
    DeepSeekDone {
        request_id: u64,
        result: DeepSeekResult,
    },
    NaturalEnglishChunk {
        request_id: u64,
        chunk: String,
    },
    NaturalEnglishDone {
        request_id: u64,
        result: NaturalEnglishResult,
    },
    ExplainSentenceChunk {
        request_id: u64,
        chunk: String,
    },
    ExplainSentenceDone {
        request_id: u64,
        explanation: String,
        error: Option<String>,
        elapsed_ms: u64,
    },
    YoudaoDone {
        request_id: u64,
        result: YoudaoDictResult,
    },
    FreeServiceDone {
        request_id: u64,
        service: FreeServiceKind,
        result: SimpleTranslateResult,
    },
    LiveSpeechDownloadProgress {
        engine: SpeechEngineKind,
        downloaded_bytes: u64,
        total_bytes: u64,
    },
    LiveSpeechModelReady {
        engine: SpeechEngineKind,
    },
    LiveSpeechModelDownloadFailed {
        engine: SpeechEngineKind,
        error: String,
    },
    LiveSpeechStatusChanged {
        state: LiveSpeechRuntimeState,
        message: String,
    },
    LiveSpeechAudioLevel(f32),
    LiveSpeechInterim {
        segment_id: u64,
        english: String,
    },
    LiveSpeechFinal {
        segment_id: u64,
        english: String,
        elapsed_ms: u64,
    },
    LiveSpeechInterimTranslationDone {
        segment_id: u64,
        english: String,
        translation: String,
    },
    LiveSpeechTranslationChunk {
        segment_id: u64,
        chunk: String,
    },
    LiveSpeechTranslationDone {
        segment_id: u64,
        translation: String,
        engine_label: String,
        error: Option<String>,
        elapsed_ms: u64,
    },
    LiveSpeechSegmentIgnored {
        segment_id: u64,
    },
    LiveSpeechExplainChunk {
        segment_id: u64,
        chunk: String,
    },
    LiveSpeechExplainDone {
        segment_id: u64,
        explanation: String,
        error: Option<String>,
        elapsed_ms: u64,
    },
    TrayOpen,
    TrayScreenshot,
    TrayToggleLiveSpeech,
    TrayToggleHover(bool),
    TrayToggleAutoScreenshot(bool),
    TrayToggleAutostart(bool),
    TrayToggleTheme,
    TrayOpenSettings,
    TrayQuit,
}
