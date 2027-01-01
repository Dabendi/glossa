//! Fast, deterministic CJK vs English language detection and query classification.

use crate::models::{LangCode, LanguagePair};

#[inline]
fn is_cjk_ideograph(ch: char) -> bool {
    let code = ch as u32;
    (0x4E00..=0x9FFF).contains(&code)
        || (0x3400..=0x4DBF).contains(&code)
        || (0xF900..=0xFAFF).contains(&code)
}

#[inline]
fn is_ascii_latin(ch: char) -> bool {
    ch.is_ascii_alphabetic()
}

#[inline]
fn is_zh_sentence_punct(ch: char) -> bool {
    matches!(ch, '。' | '！' | '？')
}

#[inline]
fn opposite_lang(lang: LangCode) -> LangCode {
    if lang == LangCode::Zh {
        LangCode::En
    } else {
        LangCode::Zh
    }
}

/// Detect whether text is primarily Chinese (`LangCode::Zh`) or English (`LangCode::En`).
pub fn detect_language(text: &str) -> LangCode {
    let mut cjk_count: usize = 0;
    let mut latin_count: usize = 0;

    for ch in text.chars() {
        if is_cjk_ideograph(ch) {
            cjk_count += 1;
        } else if is_ascii_latin(ch) {
            latin_count += 1;
        }
    }

    if cjk_count >= 1 && (latin_count == 0 || (cjk_count as f64) >= (latin_count as f64) * 0.25) {
        LangCode::Zh
    } else {
        LangCode::En
    }
}

/// Resolve source and target languages, guaranteeing `source != target`.
pub fn resolve_language_pair(
    text: &str,
    override_source: LangCode,
    override_target: LangCode,
) -> LanguagePair {
    if override_source == LangCode::Auto && override_target == LangCode::Auto {
        let source = detect_language(text);
        return LanguagePair::new(source, opposite_lang(source));
    }

    if override_source != LangCode::Auto && override_target == LangCode::Auto {
        return LanguagePair::new(override_source, opposite_lang(override_source));
    }

    if override_source == LangCode::Auto && override_target != LangCode::Auto {
        return LanguagePair::new(opposite_lang(override_target), override_target);
    }

    // Both explicitly specified; enforce source != target.
    let source = override_source;
    let target = if override_target != source {
        override_target
    } else {
        opposite_lang(source)
    };
    LanguagePair::new(source, target)
}

/// Return `true` if text looks like a word or short phrase suited for dictionary lookup.
pub fn is_dictionary_query(text: &str) -> bool {
    let stripped = text.trim();
    if stripped.is_empty() {
        return false;
    }
    if stripped.contains('\n') || stripped.contains('\r') {
        return false;
    }

    let char_len = stripped.chars().count();
    if char_len > 48 {
        return false;
    }

    let lang = detect_language(stripped);
    if lang == LangCode::Zh {
        if char_len > 8 {
            return false;
        }
        if stripped.chars().any(is_zh_sentence_punct) {
            return false;
        }
        return true;
    }

    let words = stripped.split_whitespace().count();
    (1..=4).contains(&words)
}

/// Return `true` when `text` is an English sentence/expression being translated into Chinese,
/// eligible for generating natural English rewrites.
pub fn is_english_sentence_query(text: &str, pair: Option<LanguagePair>) -> bool {
    let Some(pair) = pair else {
        return false;
    };
    if pair.source != LangCode::En || pair.target != LangCode::Zh {
        return false;
    }

    let stripped = text.trim();
    if stripped.is_empty() || detect_language(stripped) != LangCode::En {
        return false;
    }

    let mut token_count = 0usize;
    let mut has_ascii_alpha = false;
    for token in stripped.split_whitespace() {
        token_count += 1;
        if token.chars().any(is_ascii_latin) {
            has_ascii_alpha = true;
        }
    }

    token_count >= 2 && has_ascii_alpha
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_language_pure_and_mixed() {
        assert_eq!(detect_language("Hello world"), LangCode::En);
        assert_eq!(detect_language("serendipity"), LangCode::En);
        assert_eq!(detect_language("人工智能"), LangCode::Zh);
        assert_eq!(detect_language("你好世界"), LangCode::Zh);

        // Mixed ZH+EN strings
        assert_eq!(detect_language("用 Python 写代码"), LangCode::Zh);
        assert_eq!(detect_language("API 密钥"), LangCode::Zh);
        assert_eq!(
            detect_language("This is an English paragraph with a single 词 inside."),
            LangCode::En
        );

        // Exact 0.25 threshold: 1 CJK + 4 Latin -> 1 >= 4 * 0.25 -> Zh; 1 CJK + 5 Latin -> En
        assert_eq!(detect_language("abcd中"), LangCode::Zh);
        assert_eq!(detect_language("abcde中"), LangCode::En);

        // Extension A & Compatibility Ideographs
        assert_eq!(detect_language("\u{3400}"), LangCode::Zh);
        assert_eq!(detect_language("\u{F900}"), LangCode::Zh);

        // Punctuation / numbers / empty
        assert_eq!(detect_language(""), LangCode::En);
        assert_eq!(detect_language("12345 !!! ---"), LangCode::En);
        assert_eq!(detect_language("你好！123"), LangCode::Zh);
    }

    #[test]
    fn resolve_language_pair_auto_and_overrides() {
        let p_en = resolve_language_pair("Hello world", LangCode::Auto, LangCode::Auto);
        assert_eq!(p_en, LanguagePair::new(LangCode::En, LangCode::Zh));
        assert_eq!(p_en.badge_label(), "EN → 中文");

        let p_zh = resolve_language_pair("用 Python 写代码", LangCode::Auto, LangCode::Auto);
        assert_eq!(p_zh, LanguagePair::new(LangCode::Zh, LangCode::En));
        assert_eq!(p_zh.badge_label(), "中文 → EN");

        // Explicit overrides
        assert_eq!(
            resolve_language_pair("hello", LangCode::Zh, LangCode::Auto),
            LanguagePair::new(LangCode::Zh, LangCode::En)
        );
        assert_eq!(
            resolve_language_pair("你好", LangCode::Auto, LangCode::Zh),
            LanguagePair::new(LangCode::En, LangCode::Zh)
        );

        // Same source and target forced to differ
        assert_eq!(
            resolve_language_pair("hello", LangCode::En, LangCode::En),
            LanguagePair::new(LangCode::En, LangCode::Zh)
        );
        assert_eq!(
            resolve_language_pair("你好", LangCode::Zh, LangCode::Zh),
            LanguagePair::new(LangCode::Zh, LangCode::En)
        );
    }

    #[test]
    fn is_dictionary_query_boundaries() {
        // Dictionary queries
        assert!(is_dictionary_query("serendipity"));
        assert!(is_dictionary_query("  machine learning  "));
        assert!(is_dictionary_query("take it for granted"));
        assert!(is_dictionary_query("人工智能"));
        assert!(is_dictionary_query("API 密钥"));
        assert!(is_dictionary_query("一二三四五六七八")); // exactly 8 ZH chars
        assert!(is_dictionary_query(&"a".repeat(48))); // exactly 48 EN chars, 1 word

        // Non-dictionary queries
        assert!(!is_dictionary_query(""));
        assert!(!is_dictionary_query("   "));
        assert!(!is_dictionary_query("hello\nworld"));
        assert!(!is_dictionary_query("hello\rworld"));
        assert!(!is_dictionary_query(&"a".repeat(49)));
        assert!(!is_dictionary_query("this has five separate words"));
        assert!(!is_dictionary_query("今天天气真不错！"));
        assert!(!is_dictionary_query("你好吗？"));
        assert!(!is_dictionary_query("人工智能正在改变世界。"));
        assert!(!is_dictionary_query("这是一个超过八个汉字的短语"));
        assert!(!is_dictionary_query("一二三四五六七八九")); // 9 ZH chars
    }

    #[test]
    fn is_english_sentence_query_checks_pair_and_words() {
        let en_zh = Some(LanguagePair::new(LangCode::En, LangCode::Zh));
        let zh_en = Some(LanguagePair::new(LangCode::Zh, LangCode::En));

        assert!(is_english_sentence_query("That makes sense.", en_zh));
        assert!(is_english_sentence_query("I very like this movie.", en_zh));
        assert!(is_english_sentence_query("I'm 25.", en_zh));
        assert!(is_english_sentence_query("Line one.\nLine two.", en_zh));

        // Single words, empty, non-English, or wrong direction are excluded
        assert!(!is_english_sentence_query("serendipity", en_zh));
        assert!(!is_english_sentence_query("", en_zh));
        assert!(!is_english_sentence_query("   ", en_zh));
        assert!(!is_english_sentence_query("123 456", en_zh));
        assert!(!is_english_sentence_query("你好 世界", en_zh));
        assert!(!is_english_sentence_query("用 Python 写代码", en_zh));
        assert!(!is_english_sentence_query("That makes sense.", zh_en));
        assert!(!is_english_sentence_query("That makes sense.", None));
    }
}
