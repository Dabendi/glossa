//! Bilingual UI string catalog for Glossa (Simplified Chinese default + English).

use crate::models::{FreeServiceKind, ThemeMode, TranslationService, UiLanguage};

/// Compact bilingual helper returning `zh` for `UiLanguage::Zh` and `en` for `UiLanguage::En`.
#[inline]
pub const fn tr(lang: UiLanguage, zh: &'static str, en: &'static str) -> &'static str {
    match lang {
        UiLanguage::Zh => zh,
        UiLanguage::En => en,
    }
}

/// Localized full display name for a translation service.
pub const fn service_display_name(service: TranslationService, lang: UiLanguage) -> &'static str {
    match service {
        TranslationService::DeepSeek => "DeepSeek",
        TranslationService::Youdao => tr(lang, "有道词典", "Youdao Dictionary"),
        TranslationService::Google => tr(lang, "谷歌翻译", "Google Translate"),
        TranslationService::Bing => tr(lang, "必应翻译", "Bing Translator"),
        TranslationService::MyMemory => "MyMemory",
    }
}

/// Localized compact pill label for a translation service.
pub const fn service_short_label(service: TranslationService, lang: UiLanguage) -> &'static str {
    match service {
        TranslationService::DeepSeek => "DeepSeek",
        TranslationService::Youdao => tr(lang, "有道", "Youdao"),
        TranslationService::Google => tr(lang, "谷歌", "Google"),
        TranslationService::Bing => tr(lang, "必应", "Bing"),
        TranslationService::MyMemory => "MyMemory",
    }
}

/// Localized full display name for a free service band.
pub const fn free_service_display_name(kind: FreeServiceKind, lang: UiLanguage) -> &'static str {
    match kind {
        FreeServiceKind::Google => service_display_name(TranslationService::Google, lang),
        FreeServiceKind::Bing => service_display_name(TranslationService::Bing, lang),
        FreeServiceKind::MyMemory => service_display_name(TranslationService::MyMemory, lang),
    }
}

/// Localized theme display name.
pub const fn theme_display_name(theme: ThemeMode, lang: UiLanguage) -> &'static str {
    match theme {
        ThemeMode::Light => tr(lang, "瓷白浅色", "Porcelain Light"),
        ThemeMode::Dark => tr(lang, "曜石深色", "Obsidian Slate"),
    }
}

/// Localized character counter text (`"12 字"` / `"12 chars"`).
pub fn char_count_label(count: usize, lang: UiLanguage) -> String {
    match lang {
        UiLanguage::Zh => format!("{count} 字"),
        UiLanguage::En => {
            if count == 1 {
                "1 char".to_owned()
            } else {
                format!("{count} chars")
            }
        }
    }
}

/// Localized bilingual examples toggle label.
pub fn examples_toggle_label(count: usize, lang: UiLanguage) -> String {
    match lang {
        UiLanguage::Zh => format!("双语例句 ({count})"),
        UiLanguage::En => format!("Bilingual examples ({count})"),
    }
}

/// Localized service toggle pill tooltip.
pub fn service_toggle_tooltip(
    service: TranslationService,
    enabled: bool,
    lang: UiLanguage,
) -> String {
    let name = service_display_name(service, lang);
    match lang {
        UiLanguage::Zh => {
            let kind = if service.is_free() { "免费" } else { "需 API 密钥" };
            let state = if enabled {
                "已开启 — 点击关闭"
            } else {
                "已关闭 — 点击开启"
            };
            format!("{name}（{kind}）：{state}")
        }
        UiLanguage::En => {
            let kind = if service.is_free() { "Free" } else { "API key" };
            let state = if enabled {
                "ON — click to disable"
            } else {
                "OFF — click to enable"
            };
            format!("{name} ({kind}): {state}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn i18n_helpers_return_chinese_and_english_variants() {
        assert_eq!(
            service_display_name(TranslationService::Youdao, UiLanguage::Zh),
            "有道词典"
        );
        assert_eq!(
            service_display_name(TranslationService::Youdao, UiLanguage::En),
            "Youdao Dictionary"
        );
        assert_eq!(
            service_display_name(TranslationService::Bing, UiLanguage::Zh),
            "必应翻译"
        );
        assert_eq!(char_count_label(1, UiLanguage::En), "1 char");
        assert_eq!(char_count_label(12, UiLanguage::Zh), "12 字");
        assert_eq!(examples_toggle_label(3, UiLanguage::Zh), "双语例句 (3)");
        assert_eq!(
            examples_toggle_label(3, UiLanguage::En),
            "Bilingual examples (3)"
        );
    }
}
