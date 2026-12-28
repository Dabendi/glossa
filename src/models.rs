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
pub enum UiLanguage {
    #[default]
    Zh,
    En,
}

impl UiLanguage {
    pub fn as_str(&self) -> &'static str {
        match self {
            UiLanguage::Zh => "zh",
            UiLanguage::En => "en",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "en" | "en-us" | "en-gb" | "english" => UiLanguage::En,
            _ => UiLanguage::Zh,
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            UiLanguage::Zh => UiLanguage::En,
            UiLanguage::En => UiLanguage::Zh,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            UiLanguage::Zh => "简体中文",
            UiLanguage::En => "English",
        }
    }

    pub fn short_badge(self) -> &'static str {
        match self {
            UiLanguage::Zh => "中",
            UiLanguage::En => "EN",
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
    pub ui_language: UiLanguage,
    pub enable_deepseek: bool,
    pub enable_youdao: bool,
    pub enable_google: bool,
    pub enable_bing: bool,
    pub enable_mymemory: bool,
    pub hotkey_display: String,
    pub screenshot_hotkey_display: String,
    pub font_size: u32,
    pub auto_translate_screenshot: bool,
    pub popover_width: u32,
    pub popover_height: u32, // 0 = auto-fit height until user resizes vertically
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
            ui_language: UiLanguage::Zh,
            enable_deepseek: false,
            enable_youdao: true,
            enable_google: false,
            enable_bing: true,
            enable_mymemory: false,
            hotkey_display: "Ctrl+Alt+D".to_string(),
            screenshot_hotkey_display: "Ctrl+Alt+S".to_string(),
            font_size: 14,
            auto_translate_screenshot: true,
            popover_width: 436,
            popover_height: 0,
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
    HotkeyTriggered {
        text: Option<String>,
        physical_x: i32,
        physical_y: i32,
    },
    ScreenshotHotkeyTriggered,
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
    YoudaoDone {
        request_id: u64,
        result: YoudaoDictResult,
    },
    FreeServiceDone {
        request_id: u64,
        service: FreeServiceKind,
        result: SimpleTranslateResult,
    },
    TrayOpen,
    TrayScreenshot,
    TrayToggleHover(bool),
    TrayToggleAutoScreenshot(bool),
    TrayToggleAutostart(bool),
    TrayToggleTheme,
    TrayToggleUiLanguage,
    TrayOpenSettings,
    TrayQuit,
}
