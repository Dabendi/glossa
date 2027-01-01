//! Configuration loading and persistence for Glossa (.env + glossa_settings.json).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::models::{
    AppConfig, LiveAudioSource, SpeechEngineKind, ThemeMode, TranslationService,
};

const DEFAULT_BASE_URL: &str = "https://api.deepseek.com";
const DEFAULT_MODEL: &str = "deepseek-chat";
const DEFAULT_STT_BASE_URL: &str = "https://api.groq.com/openai/v1";
const DEFAULT_STT_MODEL: &str = "whisper-large-v3-turbo";
const ENV_FILENAME: &str = ".env";
const SETTINGS_FILENAME: &str = "glossa_settings.json";

fn has_config_marker(dir: &Path) -> bool {
    dir.join(ENV_FILENAME).is_file() || dir.join(SETTINGS_FILENAME).is_file()
}

/// Resolve the Glossa project/config root directory.
///
/// Checks, in order:
/// 1. Current executable's parent directory
/// 2. Current executable's grandparent directory
/// 3. Current working directory
/// 4. Parent of current working directory
/// 5. Up to 4 ancestors of the executable directory (so `glossa-rs/target/release/glossa-rs.exe`
///    automatically finds `translator-dev/.env` and `glossa_settings.json` even on Windows auto-start)
///
/// Falls back to the current working directory if no marker file is found.
pub fn resolve_project_root() -> PathBuf {
    let mut candidates: Vec<PathBuf> = Vec::with_capacity(8);
    let mut seen: HashSet<PathBuf> = HashSet::new();

    let mut push_unique = |p: PathBuf| {
        if seen.insert(p.clone()) {
            candidates.push(p);
        }
    };

    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));

    if let Some(ref dir) = exe_dir {
        push_unique(dir.clone());
        if let Some(parent) = dir.parent() {
            push_unique(parent.to_path_buf());
        }
    }

    let cwd = std::env::current_dir().ok();
    if let Some(ref dir) = cwd {
        push_unique(dir.clone());
        if let Some(parent) = dir.parent() {
            push_unique(parent.to_path_buf());
        }
    }

    // Also inspect deeper ancestors of exe_dir (e.g. target/release -> target -> glossa-rs -> workspace root).
    if let Some(ref dir) = exe_dir {
        let mut cursor = dir.as_path();
        for _ in 0..4 {
            if let Some(parent) = cursor.parent() {
                push_unique(parent.to_path_buf());
                cursor = parent;
            } else {
                break;
            }
        }
    }

    for dir in candidates {
        if has_config_marker(&dir) {
            return dir;
        }
    }

    cwd.unwrap_or_else(|| PathBuf::from("."))
}

fn unquote_env_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        let inner = &trimmed[1..trimmed.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(ch);
            }
        }
        return out;
    }

    if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
        return trimmed[1..trimmed.len() - 1].to_string();
    }

    // Strip inline comment preceded by whitespace in unquoted values.
    let mut prev_ws = false;
    for (idx, ch) in trimmed.char_indices() {
        if ch == '#' && prev_ws {
            return trimmed[..idx].trim_end().to_string();
        }
        prev_ws = ch.is_whitespace();
    }

    trimmed.to_string()
}

fn parse_dotenv_str(content: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let stripped_bom = content.strip_prefix('\u{feff}').unwrap_or(content);

    for raw_line in stripped_bom.lines() {
        let mut line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("export ") {
            line = rest.trim_start();
        }
        let Some((raw_key, raw_val)) = line.split_once('=') else {
            continue;
        };
        let key = raw_key.trim();
        if key.is_empty() {
            continue;
        }
        let val = unquote_env_value(raw_val);
        map.insert(key.to_string(), val);
    }

    map
}

fn read_env_value(env_map: &HashMap<String, String>, key: &str, default: &str) -> String {
    if let Some(raw) = env_map.get(key) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Ok(os_val) = std::env::var(key) {
        let trimmed = os_val.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    default.to_string()
}

fn parse_bool(value: Option<&Value>, default: bool) -> bool {
    match value {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => true,
            "0" | "false" | "no" | "off" => false,
            _ => default,
        },
        _ => default,
    }
}

fn parse_u32(value: Option<&Value>, default: u32, minimum: u32) -> u32 {
    let parsed: Option<i64> = match value {
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                Some(i)
            } else if let Some(u) = n.as_u64() {
                Some(u.min(i64::MAX as u64) as i64)
            } else {
                n.as_f64().filter(|f| f.is_finite()).map(|f| f as i64)
            }
        }
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    };

    match parsed {
        Some(v) => {
            let clamped = v.max(minimum as i64).min(u32::MAX as i64);
            clamped as u32
        }
        None => default,
    }
}

fn parse_theme(value: Option<&Value>, default: ThemeMode) -> ThemeMode {
    match value {
        Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "light" => ThemeMode::Light,
            "dark" => ThemeMode::Dark,
            _ => default,
        },
        _ => default,
    }
}

/// Load `AppConfig` from `.env` (with `std::env::var` fallback) and `glossa_settings.json`.
pub fn load_config(env_path: Option<&Path>, settings_path: Option<&Path>) -> AppConfig {
    let root = if env_path.is_none() || settings_path.is_none() {
        Some(resolve_project_root())
    } else {
        None
    };

    let target_env = env_path
        .map(Path::to_path_buf)
        .unwrap_or_else(|| root.as_ref().unwrap().join(ENV_FILENAME));
    let target_settings = settings_path
        .map(Path::to_path_buf)
        .unwrap_or_else(|| root.as_ref().unwrap().join(SETTINGS_FILENAME));

    let env_map = if target_env.is_file() {
        fs::read_to_string(&target_env)
            .map(|content| parse_dotenv_str(&content))
            .unwrap_or_default()
    } else {
        HashMap::new()
    };

    let mut cfg = AppConfig {
        deepseek_api_key: read_env_value(&env_map, "DEEPSEEK_API_KEY", ""),
        deepseek_base_url: read_env_value(&env_map, "DEEPSEEK_BASE_URL", DEFAULT_BASE_URL),
        deepseek_model: read_env_value(&env_map, "DEEPSEEK_MODEL", DEFAULT_MODEL),
        youdao_app_key: read_env_value(&env_map, "YOUDAO_APP_KEY", ""),
        youdao_app_secret: read_env_value(&env_map, "YOUDAO_APP_SECRET", ""),
        stt_api_key: read_env_value(&env_map, "STT_API_KEY", ""),
        stt_base_url: read_env_value(&env_map, "STT_BASE_URL", DEFAULT_STT_BASE_URL),
        stt_model: read_env_value(&env_map, "STT_MODEL", DEFAULT_STT_MODEL),
        ..AppConfig::default()
    };

    if target_settings.is_file() {
        if let Ok(raw_text) = fs::read_to_string(&target_settings) {
            if let Ok(Value::Object(data)) = serde_json::from_str::<Value>(&raw_text) {
                cfg.enable_hover_icon =
                    parse_bool(data.get("enable_hover_icon"), cfg.enable_hover_icon);
                cfg.hover_dwell_ms =
                    parse_u32(data.get("hover_dwell_ms"), cfg.hover_dwell_ms, 0);
                cfg.auto_start = parse_bool(data.get("auto_start"), cfg.auto_start);
                cfg.theme = parse_theme(data.get("theme"), cfg.theme);
                cfg.enable_deepseek = parse_bool(data.get("enable_deepseek"), cfg.enable_deepseek);
                cfg.enable_youdao = parse_bool(data.get("enable_youdao"), cfg.enable_youdao);
                cfg.enable_google = parse_bool(data.get("enable_google"), cfg.enable_google);
                cfg.enable_bing = parse_bool(data.get("enable_bing"), cfg.enable_bing);
                cfg.enable_mymemory = parse_bool(data.get("enable_mymemory"), cfg.enable_mymemory);

                if let Some(Value::String(hotkey)) = data.get("hotkey_display") {
                    let trimmed = hotkey.trim();
                    if !trimmed.is_empty() {
                        cfg.hotkey_display = trimmed.to_string();
                    }
                }
                if let Some(Value::String(shot_hotkey)) = data.get("screenshot_hotkey_display") {
                    let trimmed = shot_hotkey.trim();
                    if !trimmed.is_empty() {
                        cfg.screenshot_hotkey_display = trimmed.to_string();
                    }
                }

                cfg.font_size = parse_u32(data.get("font_size"), cfg.font_size, 11).clamp(11, 22);
                cfg.auto_translate_screenshot = parse_bool(
                    data.get("auto_translate_screenshot"),
                    cfg.auto_translate_screenshot,
                );
                cfg.pin_by_default = parse_bool(data.get("pin_by_default"), cfg.pin_by_default);
                cfg.popover_width =
                    parse_u32(data.get("popover_width"), cfg.popover_width, 360).clamp(360, 1000);
                let raw_h = parse_u32(data.get("popover_height"), cfg.popover_height, 0);
                cfg.popover_height = if raw_h == 0 {
                    0
                } else {
                    raw_h.clamp(300, 900)
                };
                cfg.enable_live_speech =
                    parse_bool(data.get("enable_live_speech"), cfg.enable_live_speech);
                cfg.live_speech_auto_listen = parse_bool(
                    data.get("live_speech_auto_listen"),
                    cfg.live_speech_auto_listen,
                );
                if let Some(Value::String(src)) = data.get("live_speech_source") {
                    cfg.live_speech_source = LiveAudioSource::from_str_lossy(src);
                }
                if let Some(Value::String(eng)) = data.get("live_speech_engine") {
                    cfg.live_speech_engine = SpeechEngineKind::from_str_lossy(eng);
                }
                if let Some(Value::String(tr)) = data.get("live_speech_translator") {
                    cfg.live_speech_translator = TranslationService::from_str_lossy(tr);
                }
                cfg.live_speech_subtitle_bar = parse_bool(
                    data.get("live_speech_subtitle_bar"),
                    cfg.live_speech_subtitle_bar,
                );
                if let Some(Value::String(live_hotkey)) = data.get("live_speech_hotkey_display") {
                    let trimmed = live_hotkey.trim();
                    if !trimmed.is_empty() {
                        cfg.live_speech_hotkey_display = trimmed.to_string();
                    }
                }
            }
        }
    }

    cfg
}

fn format_env_value(value: &str) -> String {
    let needs_quotes = value
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '#' | '"' | '\'' | '\n' | '\r'));
    if !needs_quotes {
        return value.to_string();
    }

    let mut escaped = String::with_capacity(value.len() + 2);
    escaped.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            other => escaped.push(other),
        }
    }
    escaped.push('"');
    escaped
}

fn extract_line_env_key(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let (prefix, rest) = if let Some(after) = trimmed.strip_prefix("export ") {
        ("export ", after.trim_start())
    } else {
        ("", trimmed)
    };
    let (raw_key, _) = rest.split_once('=')?;
    let key = raw_key.trim();
    if key.is_empty() {
        None
    } else {
        Some((prefix, key))
    }
}

fn update_dotenv_content(existing: &str, updates: &[(&str, String)]) -> String {
    let update_map: HashMap<&str, &str> = updates.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let mut written_keys: HashSet<&str> = HashSet::new();
    let mut out_lines: Vec<String> = Vec::new();

    for raw_line in existing.lines() {
        if let Some((prefix, key)) = extract_line_env_key(raw_line) {
            if let Some(&new_val) = update_map.get(key) {
                if written_keys.insert(key) {
                    out_lines.push(format!("{prefix}{key}={}", format_env_value(new_val)));
                }
                continue;
            }
        }
        out_lines.push(raw_line.to_string());
    }

    for (key, val) in updates {
        if !written_keys.contains(key) {
            out_lines.push(format!("{key}={}", format_env_value(val)));
        }
    }

    let mut result = out_lines.join("\n");
    if !result.ends_with('\n') {
        result.push('\n');
    }
    result
}

/// Persist API credentials to `.env` (preserving comments and unrelated keys)
/// and UI preferences to `glossa_settings.json` as pretty-printed JSON.
pub fn save_config(
    cfg: &AppConfig,
    env_path: Option<&Path>,
    settings_path: Option<&Path>,
) -> io::Result<()> {
    let root = if env_path.is_none() || settings_path.is_none() {
        Some(resolve_project_root())
    } else {
        None
    };

    let target_env = env_path
        .map(Path::to_path_buf)
        .unwrap_or_else(|| root.as_ref().unwrap().join(ENV_FILENAME));
    let target_settings = settings_path
        .map(Path::to_path_buf)
        .unwrap_or_else(|| root.as_ref().unwrap().join(SETTINGS_FILENAME));

    if let Some(parent) = target_env.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let existing_env = if target_env.exists() {
        fs::read_to_string(&target_env)?
    } else {
        "# Glossa Translator Configuration\n".to_string()
    };

    let base_url = {
        let trimmed = cfg.deepseek_base_url.trim();
        if trimmed.is_empty() {
            DEFAULT_BASE_URL.to_string()
        } else {
            trimmed.to_string()
        }
    };
    let model = {
        let trimmed = cfg.deepseek_model.trim();
        if trimmed.is_empty() {
            DEFAULT_MODEL.to_string()
        } else {
            trimmed.to_string()
        }
    };

    let stt_base_url = {
        let trimmed = cfg.stt_base_url.trim();
        if trimmed.is_empty() {
            DEFAULT_STT_BASE_URL.to_string()
        } else {
            trimmed.to_string()
        }
    };
    let stt_model = {
        let trimmed = cfg.stt_model.trim();
        if trimmed.is_empty() {
            DEFAULT_STT_MODEL.to_string()
        } else {
            trimmed.to_string()
        }
    };

    let env_updates: [(&str, String); 8] = [
        ("DEEPSEEK_API_KEY", cfg.deepseek_api_key.trim().to_string()),
        ("DEEPSEEK_BASE_URL", base_url),
        ("DEEPSEEK_MODEL", model),
        ("YOUDAO_APP_KEY", cfg.youdao_app_key.trim().to_string()),
        ("YOUDAO_APP_SECRET", cfg.youdao_app_secret.trim().to_string()),
        ("STT_API_KEY", cfg.stt_api_key.trim().to_string()),
        ("STT_BASE_URL", stt_base_url),
        ("STT_MODEL", stt_model),
    ];

    let updated_env = update_dotenv_content(&existing_env, &env_updates);
    fs::write(&target_env, updated_env)?;

    if let Some(parent) = target_settings.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let clamped_height = if cfg.popover_height == 0 {
        0
    } else {
        cfg.popover_height.clamp(300, 900)
    };

    let settings_payload = serde_json::json!({
        "enable_hover_icon": cfg.enable_hover_icon,
        "hover_dwell_ms": cfg.hover_dwell_ms,
        "auto_start": cfg.auto_start,
        "theme": cfg.theme.as_str(),
        "enable_deepseek": cfg.enable_deepseek,
        "enable_youdao": cfg.enable_youdao,
        "enable_google": cfg.enable_google,
        "enable_bing": cfg.enable_bing,
        "enable_mymemory": cfg.enable_mymemory,
        "hotkey_display": cfg.hotkey_display,
        "screenshot_hotkey_display": cfg.screenshot_hotkey_display,
        "font_size": cfg.font_size.clamp(11, 22),
        "auto_translate_screenshot": cfg.auto_translate_screenshot,
        "pin_by_default": cfg.pin_by_default,
        "popover_width": cfg.popover_width.clamp(360, 1000),
        "popover_height": clamped_height,
        "enable_live_speech": cfg.enable_live_speech,
        "live_speech_auto_listen": cfg.live_speech_auto_listen,
        "live_speech_source": cfg.live_speech_source.as_str(),
        "live_speech_engine": cfg.live_speech_engine.as_str(),
        "live_speech_translator": cfg.live_speech_translator.as_str(),
        "live_speech_subtitle_bar": cfg.live_speech_subtitle_bar,
        "live_speech_hotkey_display": cfg.live_speech_hotkey_display,
    });

    let mut json_text = serde_json::to_string_pretty(&settings_payload)
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
    json_text.push('\n');
    fs::write(&target_settings, json_text)?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("{prefix}_{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&dir).expect("create temp test dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn roundtrip_preserves_env_comments_and_unrelated_keys() {
        let tmp = TempDirGuard::new("glossa_cfg_roundtrip");
        let tmp_env = tmp.path().join(".env");
        let tmp_settings = tmp.path().join("glossa_settings.json");

        fs::write(
            &tmp_env,
            "# Custom top comment\nUNRELATED_KEY=keep_me\nDEEPSEEK_API_KEY=old-key\n",
        )
        .unwrap();

        let cfg = AppConfig {
            deepseek_api_key: "sk-test-12345".to_string(),
            deepseek_base_url: "https://api.example.com".to_string(),
            deepseek_model: "deepseek-reasoner".to_string(),
            youdao_app_key: "yd-app-key".to_string(),
            youdao_app_secret: "yd-app-secret".to_string(),
            enable_hover_icon: false,
            hover_dwell_ms: 250,
            auto_start: true,
            theme: ThemeMode::Dark,
            enable_deepseek: true,
            enable_youdao: false,
            enable_google: true,
            enable_bing: true,
            enable_mymemory: false,
            hotkey_display: "Ctrl+Shift+T".to_string(),
            screenshot_hotkey_display: "Ctrl+Shift+S".to_string(),
            font_size: 16,
            auto_translate_screenshot: false,
            pin_by_default: true,
            popover_width: 520,
            popover_height: 480,
            enable_live_speech: true,
            live_speech_auto_listen: false,
            live_speech_source: LiveAudioSource::Microphone,
            live_speech_engine: SpeechEngineKind::CloudOpenAi,
            live_speech_translator: TranslationService::DeepSeek,
            live_speech_subtitle_bar: true,
            live_speech_hotkey_display: "Ctrl+Shift+L".to_string(),
            stt_api_key: "gsk-test-stt-key".to_string(),
            stt_base_url: "https://api.openai.com/v1".to_string(),
            stt_model: "gpt-4o-mini-transcribe".to_string(),
        };

        save_config(&cfg, Some(&tmp_env), Some(&tmp_settings)).unwrap();

        let raw_env = fs::read_to_string(&tmp_env).unwrap();
        assert!(raw_env.contains("# Custom top comment"));
        assert!(raw_env.contains("UNRELATED_KEY=keep_me"));
        assert!(!raw_env.contains("old-key"));

        let loaded = load_config(Some(&tmp_env), Some(&tmp_settings));
        assert_eq!(loaded, cfg);
    }

    #[test]
    fn malformed_json_and_missing_env_fallback() {
        let tmp = TempDirGuard::new("glossa_cfg_malformed");
        let tmp_env = tmp.path().join(".env");
        let tmp_settings = tmp.path().join("glossa_settings.json");

        fs::write(&tmp_settings, "{not valid json!!!").unwrap();

        let loaded = load_config(Some(&tmp_env), Some(&tmp_settings));
        assert_eq!(loaded.theme, ThemeMode::Light);
        assert!(loaded.enable_hover_icon);
        assert_eq!(loaded.hover_dwell_ms, 150);
        assert_eq!(loaded.font_size, 14);
        assert!(!loaded.pin_by_default);
        assert_eq!(loaded.popover_width, 436);
        assert_eq!(loaded.popover_height, 0);
        assert!(!loaded.enable_live_speech);
        assert_eq!(loaded.live_speech_translator, TranslationService::DeepSeek);

        // Saving creates .env if absent
        let mut to_save = AppConfig::default();
        to_save.deepseek_api_key = "sk-created".to_string();
        save_config(&to_save, Some(&tmp_env), Some(&tmp_settings)).unwrap();
        assert!(tmp_env.is_file());
        assert!(tmp_settings.is_file());
        let reloaded = load_config(Some(&tmp_env), Some(&tmp_settings));
        assert_eq!(reloaded.deepseek_api_key, "sk-created");
    }

    #[test]
    fn settings_clamping_and_string_coercion() {
        let tmp = TempDirGuard::new("glossa_cfg_clamp");
        let tmp_env = tmp.path().join(".env");
        let tmp_settings = tmp.path().join("glossa_settings.json");

        fs::write(
            &tmp_settings,
            r#"{
                "enable_hover_icon": "false",
                "hover_dwell_ms": -50,
                "theme": "DARK",
                "font_size": 99,
                "popover_width": 100,
                "popover_height": 120,
                "auto_translate_screenshot": "yes",
                "pin_by_default": "true"
            }"#,
        )
        .unwrap();

        let loaded = load_config(Some(&tmp_env), Some(&tmp_settings));
        assert!(!loaded.enable_hover_icon);
        assert_eq!(loaded.hover_dwell_ms, 0);
        assert_eq!(loaded.theme, ThemeMode::Dark);
        assert_eq!(loaded.font_size, 22);
        assert_eq!(loaded.popover_width, 360);
        assert_eq!(loaded.popover_height, 300);
        assert!(loaded.auto_translate_screenshot);
        assert!(loaded.pin_by_default);

        // Height 0 stays 0 (auto-fit)
        fs::write(&tmp_settings, r#"{"popover_height": 0, "font_size": 4, "popover_width": 5000}"#)
            .unwrap();
        let loaded2 = load_config(Some(&tmp_env), Some(&tmp_settings));
        assert_eq!(loaded2.popover_height, 0);
        assert_eq!(loaded2.font_size, 11);
        assert_eq!(loaded2.popover_width, 1000);
    }

    #[test]
    fn parse_dotenv_quotes_bom_and_comments() {
        let raw = "\u{feff}# header\n\
                   export DEEPSEEK_API_KEY=\"sk-quoted-val\"\n\
                   DEEPSEEK_MODEL='deepseek-chat'\n\
                   DEEPSEEK_BASE_URL=https://api.deepseek.com # trailing comment\n\
                   QUOTED_SPACES=\"hello \\\"world\\\"\"\n";
        let map = parse_dotenv_str(raw);
        assert_eq!(map.get("DEEPSEEK_API_KEY").map(String::as_str), Some("sk-quoted-val"));
        assert_eq!(map.get("DEEPSEEK_MODEL").map(String::as_str), Some("deepseek-chat"));
        assert_eq!(
            map.get("DEEPSEEK_BASE_URL").map(String::as_str),
            Some("https://api.deepseek.com")
        );
        assert_eq!(map.get("QUOTED_SPACES").map(String::as_str), Some("hello \"world\""));
    }
}
