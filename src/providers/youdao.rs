//! Youdao Dictionary & Sentence Translate provider (OpenAPI v3 + built-in free mode).

use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::lang::is_dictionary_query;
use crate::models::{ExampleSentence, LangCode, LanguagePair, YoudaoDictResult};

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) \
    AppleWebKit/537.36 (KHTML, like Gecko) \
    Chrome/126.0.0.0 Safari/537.36";
const JSONAPI_URL: &str = "https://dict.youdao.com/jsonapi";
const VOICE_BASE_URL: &str = "https://dict.youdao.com/dictvoice?audio=";
const MOBILE_TRANSLATE_URL: &str = "https://m.youdao.com/translate";
const OPENAPI_URL: &str = "https://openapi.youdao.com/api";

fn whitespace_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+").expect("valid whitespace regex"))
}

#[inline]
fn is_cancelled(cancel: &Option<Arc<AtomicBool>>) -> bool {
    cancel
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::Relaxed))
}

fn strip_html(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let cleaned = strip_tags_fast(text);
    let unescaped = html_escape::decode_html_entities(&cleaned);
    whitespace_re()
        .replace_all(&unescaped, " ")
        .trim()
        .to_string()
}

fn value_to_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        other => other.to_string(),
    }
}

fn value_to_non_empty_string(v: &Value) -> Option<String> {
    let s = value_to_string(v);
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn encode_form(params: &[(&str, &str)]) -> String {
    params
        .iter()
        .map(|(k, v)| format!("{}={}", urlencoding::encode(k), urlencoding::encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Compute Youdao OpenAPI v3 input truncation for SHA-256 signing.
///
/// Counts Unicode scalar values (`chars().count()`) to match Youdao / Python `len(q)`.
pub fn truncate_openapi_query(q: &str) -> String {
    let chars: Vec<char> = q.chars().collect();
    let len = chars.len();
    if len <= 20 {
        q.to_string()
    } else {
        let prefix: String = chars[..10].iter().collect();
        let suffix: String = chars[len - 10..].iter().collect();
        format!("{prefix}{len}{suffix}")
    }
}

fn percent_encode_voice_param(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        // Match Python urllib.parse.quote(speech, safe="=&?/:+%")
        let is_safe = b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'_' | b'.' | b'-' | b'~' | b'=' | b'&' | b'?' | b'/' | b':' | b'+' | b'%'
            );
        if is_safe {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn build_voice_url(speech_param: &str) -> String {
    let speech = speech_param.trim();
    if speech.is_empty() {
        return String::new();
    }
    if speech.starts_with("http://") || speech.starts_with("https://") {
        return speech.to_string();
    }
    format!("{VOICE_BASE_URL}{}", percent_encode_voice_param(speech))
}

fn extract_return_phrase(word_entry: &Value) -> String {
    let Some(item) = word_entry
        .get("return-phrase")
        .and_then(|rp| rp.get("l"))
        .and_then(|l_obj| l_obj.get("i"))
    else {
        return String::new();
    };

    match item {
        Value::String(s) => s.trim().to_string(),
        Value::Array(arr) => {
            let mut joined = String::new();
            for part in arr {
                if let Some(s) = part.as_str() {
                    joined.push_str(s);
                }
            }
            joined.trim().to_string()
        }
        _ => String::new(),
    }
}

fn parse_ce_tokens(l_obj: &Value, headword: &str) -> String {
    let mut tokens: Vec<&str> = Vec::new();
    if let Some(raw_i) = l_obj.get("i") {
        match raw_i {
            Value::String(s) => tokens.push(s.as_str()),
            Value::Array(arr) => {
                for item in arr {
                    match item {
                        Value::String(s) => tokens.push(s.as_str()),
                        Value::Object(map) => {
                            if let Some(Value::String(tv)) = map.get("#text") {
                                tokens.push(tv.as_str());
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    let joined = tokens.concat();
    let unescaped = html_escape::decode_html_entities(&joined);
    let main = whitespace_re()
        .replace_all(&unescaped, " ")
        .trim()
        .to_string();
    if main.is_empty() {
        return String::new();
    }

    if let Some(tran) = l_obj.get("#tran").and_then(Value::as_str) {
        let tran_unesc = html_escape::decode_html_entities(tran);
        let tran_clean = whitespace_re()
            .replace_all(&tran_unesc, " ")
            .trim()
            .to_string();
        if !tran_clean.is_empty()
            && tran_clean.chars().count() <= 32
            && tran_clean != headword
            && tran_clean != main
        {
            return format!("{main} ({tran_clean})");
        }
    }

    main
}

fn strip_tags_fast(input: &str) -> String {
    if !input.contains('<') {
        return input.to_string();
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut pos = 0;
    while pos < bytes.len() {
        if let Some(rel_lt) = bytes[pos..].iter().position(|&b| b == b'<') {
            let lt = pos + rel_lt;
            out.push_str(&input[pos..lt]);
            if let Some(rel_gt) = bytes[lt + 1..].iter().position(|&b| b == b'>') {
                if rel_gt == 0 {
                    // Empty "<>" does not match `<[^>]+>` in Python; preserve it
                    out.push_str("<>");
                    pos = lt + 2;
                } else {
                    pos = lt + 1 + rel_gt + 1;
                }
            } else {
                // Unclosed '<': preserve remainder verbatim (matches Python `<[^>]+>`)
                out.push_str(&input[lt..]);
                break;
            }
        } else {
            out.push_str(&input[pos..]);
            break;
        }
    }
    out
}

fn find_ascii_ci(haystack: &[u8], needle_lower: &[u8], from: usize) -> Option<usize> {
    if needle_lower.is_empty() || from + needle_lower.len() > haystack.len() {
        return None;
    }
    let first = needle_lower[0];
    let mut i = from;
    let end = haystack.len() - needle_lower.len();
    while i <= end {
        if haystack[i].to_ascii_lowercase() == first {
            let mut matched = true;
            for j in 1..needle_lower.len() {
                if haystack[i + j].to_ascii_lowercase() != needle_lower[j] {
                    matched = false;
                    break;
                }
            }
            if matched {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// Extract translated lines from `m.youdao.com/translate` HTML.
pub fn parse_mobile_translate_html(html_text: &str) -> String {
    if html_text.is_empty() {
        return String::new();
    }
    let bytes = html_text.as_bytes();
    let mut pos = 0;
    let mut ul_body: Option<&str> = None;

    while let Some(ul_start) = find_ascii_ci(bytes, b"<ul", pos) {
        let Some(gt_rel) = bytes[ul_start..].iter().position(|&b| b == b'>') else {
            break;
        };
        let open_tag_end = ul_start + gt_rel;
        let tag_bytes = &bytes[ul_start..open_tag_end];
        if find_ascii_ci(tag_bytes, b"id=\"translateresult\"", 0).is_some()
            || find_ascii_ci(tag_bytes, b"id='translateresult'", 0).is_some()
        {
            if let Some(close_ul) = find_ascii_ci(bytes, b"</ul>", open_tag_end + 1) {
                ul_body = Some(&html_text[open_tag_end + 1..close_ul]);
            }
            break;
        }
        pos = open_tag_end + 1;
    }

    let Some(body) = ul_body else {
        return String::new();
    };

    let body_bytes = body.as_bytes();
    let mut lines: Vec<String> = Vec::new();
    let mut cur = 0;

    while let Some(li_start) = find_ascii_ci(body_bytes, b"<li", cur) {
        let Some(gt_rel) = body_bytes[li_start..].iter().position(|&b| b == b'>') else {
            break;
        };
        let content_start = li_start + gt_rel + 1;
        let Some(li_end) = find_ascii_ci(body_bytes, b"</li>", content_start) else {
            break;
        };
        let raw_item = &body[content_start..li_end];
        let no_tags = strip_tags_fast(raw_item);
        let unescaped = html_escape::decode_html_entities(&no_tags);
        let cleaned_lines: Vec<&str> = unescaped
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        if !cleaned_lines.is_empty() {
            lines.push(cleaned_lines.join("\n"));
        }
        cur = li_end + 5;
    }

    lines.join("\n").trim().to_string()
}

fn parse_ec_section(data: &Value, result: &mut YoudaoDictResult) {
    let Some(ec) = data.get("ec").and_then(Value::as_object) else {
        return;
    };

    if let Some(exam_type) = ec.get("exam_type").and_then(Value::as_array) {
        result.exam_tags = exam_type
            .iter()
            .map(|tag| value_to_string(tag).trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
    }

    let Some(w0) = ec
        .get("word")
        .and_then(Value::as_array)
        .and_then(|words| words.first())
        .filter(|w| w.is_object())
    else {
        return;
    };

    let headword = extract_return_phrase(w0);
    if !headword.is_empty() && result.headword.is_empty() {
        result.headword = headword;
    }

    if let Some(usphone) = w0.get("usphone").and_then(Value::as_str) {
        let trimmed = usphone.trim();
        if !trimmed.is_empty() {
            result.us_phonetic = trimmed.to_string();
        }
    }

    if let Some(ukphone) = w0.get("ukphone").and_then(Value::as_str) {
        let trimmed = ukphone.trim();
        if !trimmed.is_empty() {
            result.uk_phonetic = trimmed.to_string();
        }
    }

    if let Some(usspeech) = w0.get("usspeech").and_then(Value::as_str) {
        if !usspeech.trim().is_empty() {
            result.us_audio_url = build_voice_url(usspeech);
        }
    }

    if let Some(ukspeech) = w0.get("ukspeech").and_then(Value::as_str) {
        if !ukspeech.trim().is_empty() {
            result.uk_audio_url = build_voice_url(ukspeech);
        }
    }

    if let Some(trs) = w0.get("trs").and_then(Value::as_array) {
        for tr_wrap in trs {
            let Some(tr_list) = tr_wrap.get("tr").and_then(Value::as_array) else {
                continue;
            };
            for tr_item in tr_list {
                let Some(l_obj) = tr_item.get("l").and_then(Value::as_object) else {
                    continue;
                };
                let text_def = match l_obj.get("i") {
                    Some(Value::Array(arr)) => {
                        let mut joined = String::new();
                        for x in arr {
                            if let Some(s) = x.as_str() {
                                joined.push_str(s);
                            }
                        }
                        joined.trim().to_string()
                    }
                    Some(Value::String(s)) => s.trim().to_string(),
                    _ => String::new(),
                };
                if !text_def.is_empty() {
                    let unescaped = html_escape::decode_html_entities(&text_def).into_owned();
                    if !result.definitions.contains(&unescaped) {
                        result.definitions.push(unescaped);
                    }
                }
            }
        }
    }

    if let Some(wfs) = w0.get("wfs").and_then(Value::as_array) {
        let mut forms: Vec<(String, String)> = Vec::new();
        for wf_wrap in wfs {
            let Some(wf) = wf_wrap.get("wf").and_then(Value::as_object) else {
                continue;
            };
            let name = wf
                .get("name")
                .map(|v| value_to_string(v).trim().to_string())
                .unwrap_or_default();
            let val = wf
                .get("value")
                .map(|v| value_to_string(v).trim().to_string())
                .unwrap_or_default();
            if !name.is_empty() && !val.is_empty() {
                forms.push((name, val));
            }
        }
        result.word_forms = forms;
    }
}

fn parse_ce_section(data: &Value, query: &str, result: &mut YoudaoDictResult) {
    let Some(ce) = data.get("ce").and_then(Value::as_object) else {
        return;
    };

    let Some(w0) = ce
        .get("word")
        .and_then(Value::as_array)
        .and_then(|words| words.first())
        .filter(|w| w.is_object())
    else {
        return;
    };

    let headword = extract_return_phrase(w0);
    if !headword.is_empty() && result.headword.is_empty() {
        result.headword = headword;
    }

    let ref_headword = if result.headword.is_empty() {
        query
    } else {
        result.headword.as_str()
    };

    if let Some(trs) = w0.get("trs").and_then(Value::as_array) {
        for tr_wrap in trs {
            let Some(tr_list) = tr_wrap.get("tr").and_then(Value::as_array) else {
                continue;
            };
            for tr_item in tr_list {
                let Some(l_obj) = tr_item.get("l").filter(|v| v.is_object()) else {
                    continue;
                };
                let entry = parse_ce_tokens(l_obj, ref_headword);
                if !entry.is_empty() && !result.definitions.contains(&entry) {
                    result.definitions.push(entry);
                }
            }
        }
    }
}

/// Parse a `https://dict.youdao.com/jsonapi` JSON payload into a `YoudaoDictResult`.
pub fn parse_jsonapi_response(
    query: &str,
    data: &Value,
    pair: LanguagePair,
) -> YoudaoDictResult {
    let mut result = YoudaoDictResult::new(query);
    if !data.is_object() {
        return result;
    }

    // Prefer CE for Chinese queries and EC for English queries, with graceful fallback.
    if pair.source == LangCode::Zh {
        parse_ce_section(data, query, &mut result);
        if result.definitions.is_empty() {
            parse_ec_section(data, &mut result);
        }
    } else {
        parse_ec_section(data, &mut result);
        if result.definitions.is_empty() {
            parse_ce_section(data, query, &mut result);
        }
    }

    // Web translations (top 3 concise entries, preferring @same == "true")
    if let Some(wt_list) = data
        .get("web_trans")
        .and_then(|wt| wt.get("web-translation"))
        .and_then(Value::as_array)
    {
        let primary_wt = wt_list
            .iter()
            .find(|item| {
                item.as_object()
                    .and_then(|obj| obj.get("@same"))
                    .and_then(Value::as_str)
                    == Some("true")
            })
            .or_else(|| wt_list.first().filter(|item| item.is_object()));

        if let Some(trans_list) = primary_wt
            .and_then(|wt| wt.get("trans"))
            .and_then(Value::as_array)
        {
            for t in trans_list {
                let Some(val_raw) = t.get("value").map(value_to_string) else {
                    continue;
                };
                let val = strip_html(&val_raw);
                if !val.is_empty() && !result.web_translations.contains(&val) {
                    result.web_translations.push(val);
                    if result.web_translations.len() >= 3 {
                        break;
                    }
                }
            }
        }
    }

    // Bilingual example sentences (top 3)
    if let Some(pairs) = data
        .get("blng_sents_part")
        .and_then(|b| b.get("sentence-pair"))
        .and_then(Value::as_array)
    {
        for item in pairs {
            if !item.is_object() {
                continue;
            }
            let src_raw = item
                .get("sentence")
                .and_then(value_to_non_empty_string)
                .or_else(|| item.get("sentence-eng").and_then(value_to_non_empty_string))
                .unwrap_or_default();
            let tgt_raw = item
                .get("sentence-translation")
                .map(value_to_string)
                .unwrap_or_default();
            let src_clean = strip_html(&src_raw);
            let tgt_clean = strip_html(&tgt_raw);
            if !src_clean.is_empty() && !tgt_clean.is_empty() {
                result.examples.push(ExampleSentence {
                    source: src_clean,
                    target: tgt_clean,
                });
                if result.examples.len() >= 3 {
                    break;
                }
            }
        }
    }

    if result.headword.is_empty() && result.has_dictionary_content() {
        result.headword = query.trim().to_string();
    }

    result
}

/// Youdao dictionary and sentence translator supporting OpenAPI v3 and built-in free endpoints.
#[derive(Clone)]
pub struct YoudaoTranslator {
    app_key: String,
    app_secret: String,
    client: reqwest::Client,
    openapi_url: String,
    jsonapi_url: String,
    mobile_translate_url: String,
}

impl YoudaoTranslator {
    pub fn new(app_key: String, app_secret: String, timeout_secs: u64) -> Self {
        let read_timeout = Duration::from_secs(timeout_secs.max(1));
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(Duration::from_secs(6))
            .timeout(read_timeout)
            .pool_max_idle_per_host(4)
            .pool_idle_timeout(Duration::from_secs(90))
            .tcp_nodelay(true)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Self {
            app_key: app_key.trim().to_string(),
            app_secret: app_secret.trim().to_string(),
            client,
            openapi_url: OPENAPI_URL.to_string(),
            jsonapi_url: JSONAPI_URL.to_string(),
            mobile_translate_url: MOBILE_TRANSLATE_URL.to_string(),
        }
    }

    async fn lookup_openapi(
        &self,
        text: &str,
        pair: LanguagePair,
        cancel: &Option<Arc<AtomicBool>>,
    ) -> Option<YoudaoDictResult> {
        if is_cancelled(cancel) {
            return None;
        }

        let salt = uuid::Uuid::new_v4().to_string();
        let curtime = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            .to_string();
        let sign_input = format!(
            "{}{}{}{}{}",
            self.app_key,
            truncate_openapi_query(text),
            salt,
            curtime,
            self.app_secret
        );
        let mut hasher = Sha256::new();
        hasher.update(sign_input.as_bytes());
        let sign = hex::encode(hasher.finalize());

        let from_lang = if pair.source == LangCode::Zh {
            "zh-CHS"
        } else {
            "en"
        };
        let to_lang = if pair.target == LangCode::En {
            "en"
        } else {
            "zh-CHS"
        };

        let form_body = encode_form(&[
            ("q", text),
            ("from", from_lang),
            ("to", to_lang),
            ("appKey", &self.app_key),
            ("salt", &salt),
            ("sign", &sign),
            ("signType", "v3"),
            ("curtime", &curtime),
        ]);

        let resp = self
            .client
            .post(&self.openapi_url)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(form_body)
            .send()
            .await
            .ok()?;

        if resp.status().as_u16() != 200 {
            return None;
        }

        let data: Value = resp.json().await.ok()?;
        let error_code_ok = data
            .get("errorCode")
            .map(|v| value_to_string(v) == "0")
            .unwrap_or(false);
        if !error_code_ok {
            return None;
        }

        let mut result = YoudaoDictResult {
            query: text.to_string(),
            headword: text.trim().to_string(),
            source_mode: "openapi".to_string(),
            ..Default::default()
        };

        if let Some(translations) = data.get("translation").and_then(Value::as_array) {
            let joined: Vec<String> = translations
                .iter()
                .map(|t| value_to_string(t).trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if !joined.is_empty() {
                result.sentence_translation = joined.join("\n");
            }
        }

        if let Some(basic) = data.get("basic").and_then(Value::as_object) {
            if let Some(us_p) = basic.get("us-phonetic").and_then(Value::as_str) {
                let trimmed = us_p.trim();
                if !trimmed.is_empty() {
                    result.us_phonetic = trimmed.to_string();
                }
            }
            if let Some(uk_p) = basic.get("uk-phonetic").and_then(Value::as_str) {
                let trimmed = uk_p.trim();
                if !trimmed.is_empty() {
                    result.uk_phonetic = trimmed.to_string();
                }
            }
            if let Some(us_speech) = basic.get("us-speech").and_then(Value::as_str) {
                if !us_speech.trim().is_empty() {
                    result.us_audio_url = build_voice_url(us_speech);
                }
            }
            if let Some(uk_speech) = basic.get("uk-speech").and_then(Value::as_str) {
                if !uk_speech.trim().is_empty() {
                    result.uk_audio_url = build_voice_url(uk_speech);
                }
            }
            if let Some(explains) = basic.get("explains").and_then(Value::as_array) {
                result.definitions = explains
                    .iter()
                    .map(|e| value_to_string(e).trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            if let Some(exam_type) = basic.get("exam_type").and_then(Value::as_array) {
                result.exam_tags = exam_type
                    .iter()
                    .map(|tag| value_to_string(tag).trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            if let Some(wfs) = basic.get("wfs").and_then(Value::as_array) {
                let mut forms: Vec<(String, String)> = Vec::new();
                for item in wfs {
                    let Some(wf) = item.get("wf").and_then(Value::as_object) else {
                        continue;
                    };
                    let name = wf
                        .get("name")
                        .map(|v| value_to_string(v).trim().to_string())
                        .unwrap_or_default();
                    let val = wf
                        .get("value")
                        .map(|v| value_to_string(v).trim().to_string())
                        .unwrap_or_default();
                    if !name.is_empty() && !val.is_empty() {
                        forms.push((name, val));
                    }
                }
                result.word_forms = forms;
            }
        }

        if let Some(first_web) = data
            .get("web")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(Value::as_object)
        {
            if let Some(values) = first_web.get("value").and_then(Value::as_array) {
                result.web_translations = values
                    .iter()
                    .map(|v| value_to_string(v).trim().to_string())
                    .filter(|s| !s.is_empty())
                    .take(3)
                    .collect();
            }
        }

        Some(result)
    }

    async fn fetch_mobile_sentence(
        &self,
        text: &str,
        pair: LanguagePair,
        cancel: &Option<Arc<AtomicBool>>,
    ) -> (String, Option<String>) {
        if is_cancelled(cancel) {
            return (String::new(), None);
        }

        let trans_type = if pair.source == LangCode::Zh {
            "ZH_CN2EN"
        } else {
            "EN2ZH_CN"
        };
        let form_body = encode_form(&[("inputtext", text), ("type", trans_type)]);

        let resp = match self
            .client
            .post(&self.mobile_translate_url)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(form_body)
            .send()
            .await
        {
            Ok(r) => r,
            Err(err) => {
                let msg = if err.is_timeout() {
                    "Youdao request timed out. Please try again.".to_string()
                } else if err.is_connect() {
                    "Could not connect to Youdao. Check your internet connection.".to_string()
                } else {
                    format!("Youdao network error: {err}")
                };
                return (String::new(), Some(msg));
            }
        };

        let status = resp.status().as_u16();
        if status >= 400 {
            return (
                String::new(),
                Some(format!("Youdao sentence translation failed (HTTP {status}).")),
            );
        }

        match resp.text().await {
            Ok(html_body) => {
                let translated = parse_mobile_translate_html(&html_body);
                if translated.is_empty() {
                    (
                        String::new(),
                        Some("Youdao returned an empty translation.".to_string()),
                    )
                } else {
                    (translated, None)
                }
            }
            Err(err) => (String::new(), Some(format!("Youdao network error: {err}"))),
        }
    }

    /// Look up a word/phrase or translate a sentence using Youdao.
    pub async fn lookup(
        &self,
        text: &str,
        pair: LanguagePair,
        cancel: Option<Arc<AtomicBool>>,
    ) -> YoudaoDictResult {
        let start = Instant::now();
        let stripped = text.trim();
        if stripped.is_empty() || is_cancelled(&cancel) {
            return YoudaoDictResult::new(text);
        }

        // 1. Try official OpenAPI v3 if credentials are configured.
        if !self.app_key.is_empty() && !self.app_secret.is_empty() {
            if let Some(mut openapi_res) = self.lookup_openapi(stripped, pair, &cancel).await {
                openapi_res.query = text.to_string();
                openapi_res.elapsed_ms = start.elapsed().as_millis() as u64;
                return openapi_res;
            }
        }

        if is_cancelled(&cancel) {
            let mut res = YoudaoDictResult::new(text);
            res.elapsed_ms = start.elapsed().as_millis() as u64;
            return res;
        }

        // 2. Built-in free Youdao mode.
        if is_dictionary_query(stripped) {
            let mut result = YoudaoDictResult::new(text);
            let mut dict_error: Option<String> = None;

            let query_url = format!("{}?q={}", self.jsonapi_url, urlencoding::encode(stripped));
            match self.client.get(&query_url).send().await {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    if status >= 400 {
                        dict_error =
                            Some(format!("Youdao dictionary request failed (HTTP {status})."));
                    } else {
                        match resp.json::<Value>().await {
                            Ok(data) => {
                                result = parse_jsonapi_response(text, &data, pair);
                            }
                            Err(err) => {
                                dict_error = Some(format!("Youdao dictionary error: {err}"));
                            }
                        }
                    }
                }
                Err(err) => {
                    dict_error = Some(if err.is_timeout() {
                        "Youdao dictionary request timed out.".to_string()
                    } else if err.is_connect() {
                        "Could not connect to Youdao dictionary. Check your internet connection."
                            .to_string()
                    } else {
                        format!("Youdao dictionary error: {err}")
                    });
                }
            }

            if is_cancelled(&cancel) {
                result.elapsed_ms = start.elapsed().as_millis() as u64;
                return result;
            }

            // If neither EC nor CE definitions were found, also fetch mobile sentence translation.
            if result.definitions.is_empty() {
                let (sent_text, sent_err) =
                    self.fetch_mobile_sentence(stripped, pair, &cancel).await;
                if !sent_text.is_empty() {
                    result.sentence_translation = sent_text;
                } else if !result.has_dictionary_content() {
                    result.error = dict_error.or(sent_err);
                }
            } else if dict_error.is_some() {
                result.error = dict_error;
            }

            result.elapsed_ms = start.elapsed().as_millis() as u64;
            return result;
        }

        // Longer sentences/paragraphs -> mobile sentence translation directly.
        let (sent_text, sent_err) = self.fetch_mobile_sentence(stripped, pair, &cancel).await;
        YoudaoDictResult {
            query: text.to_string(),
            sentence_translation: sent_text,
            source_mode: "free".to_string(),
            error: sent_err,
            elapsed_ms: start.elapsed().as_millis() as u64,
            ..Default::default()
        }
    }

    /// Warm up DNS, TCP, and TLS connection pooling to Youdao in the background.
    ///
    /// Uses a lightweight `HEAD` request with a 3-second timeout and ignores all errors.
    pub async fn prewarm(&self) {
        let target = if !self.app_key.is_empty() && !self.app_secret.is_empty() {
            &self.openapi_url
        } else {
            &self.jsonapi_url
        };
        let _ = self
            .client
            .head(target)
            .timeout(Duration::from_secs(3))
            .send()
            .await;
    }

    /// Safely download pronunciation audio bytes from Youdao.
    pub async fn download_audio(&self, url: &str) -> Option<Vec<u8>> {
        if url.is_empty() || (!url.starts_with("http://") && !url.starts_with("https://")) {
            return None;
        }
        let resp = self.client.get(url).send().await.ok()?;
        if resp.status().as_u16() != 200 {
            return None;
        }
        let bytes = resp.bytes().await.ok()?;
        if bytes.is_empty() {
            None
        } else {
            Some(bytes.to_vec())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    fn read_http_request_head(stream: &mut std::net::TcpStream) -> String {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let mut req_buf = Vec::new();
        let mut tmp = [0u8; 1024];
        let mut header_end: Option<usize> = None;
        let mut content_length: usize = 0;

        loop {
            match stream.read(&mut tmp) {
                Ok(0) => break,
                Ok(n) => {
                    req_buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = req_buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let headers_str = String::from_utf8_lossy(&req_buf[..pos]);
                            for line in headers_str.lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        content_length = v.trim().parse::<usize>().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(end) = header_end {
                        if req_buf.len() >= end + content_length {
                            break;
                        }
                    }
                }
                Err(_) => break,
            }
        }
        String::from_utf8_lossy(&req_buf).into_owned()
    }

    #[test]
    fn truncate_openapi_query_unicode_and_ascii() {
        assert_eq!(truncate_openapi_query("hello"), "hello");
        assert_eq!(truncate_openapi_query("12345678901234567890"), "12345678901234567890");
        assert_eq!(
            truncate_openapi_query("1234567890Xabcdefghij"),
            "123456789021abcdefghij"
        );

        // 20 Chinese characters -> unchanged (60 UTF-8 bytes, but 20 Unicode scalar values)
        let zh20 = "一二三四五六七八九十甲乙丙丁戊己庚辛壬癸";
        assert_eq!(zh20.chars().count(), 20);
        assert_eq!(truncate_openapi_query(zh20), zh20);

        // 21 Chinese characters -> first 10 + "21" + last 10
        let zh21 = "一二三四五六七八九十中甲乙丙丁戊己庚辛壬癸";
        assert_eq!(zh21.chars().count(), 21);
        assert_eq!(
            truncate_openapi_query(zh21),
            "一二三四五六七八九十21甲乙丙丁戊己庚辛壬癸"
        );
    }

    #[test]
    fn parse_jsonapi_ec_and_examples() {
        let sample = serde_json::json!({
            "ec": {
                "exam_type": ["GRE", "SAT"],
                "word": [
                    {
                        "usphone": "ˌserənˈdɪpəti",
                        "ukphone": "ˌserənˈdɪpəti",
                        "usspeech": "serendipity&type=2",
                        "ukspeech": "serendipity&type=1",
                        "return-phrase": {"l": {"i": "serendipity"}},
                        "trs": [{"tr": [{"l": {"i": ["n. 意外发现美好事物的运气"]}}]}],
                        "wfs": [{"wf": {"name": "复数", "value": "serendipities"}}]
                    }
                ]
            },
            "web_trans": {
                "web-translation": [
                    {
                        "@same": "false",
                        "trans": [{"value": "不应优先使用"}]
                    },
                    {
                        "@same": "true",
                        "trans": [
                            {"value": "意外发现"},
                            {"value": "机缘巧合"},
                            {"value": "缘分"},
                            {"value": "第四条应被截断"}
                        ]
                    }
                ]
            },
            "blng_sents_part": {
                "sentence-pair": [
                    {
                        "sentence-eng": "It was pure <b>serendipity</b> &amp; luck.",
                        "sentence-translation": "这纯粹是<b>机缘巧合</b>。"
                    }
                ]
            }
        });

        let res = parse_jsonapi_response(
            "serendipity",
            &sample,
            LanguagePair::new(LangCode::En, LangCode::Zh),
        );
        assert_eq!(res.headword, "serendipity");
        assert_eq!(res.us_phonetic, "ˌserənˈdɪpəti");
        assert_eq!(res.uk_phonetic, "ˌserənˈdɪpəti");
        assert_eq!(
            res.us_audio_url,
            "https://dict.youdao.com/dictvoice?audio=serendipity&type=2"
        );
        assert_eq!(
            res.uk_audio_url,
            "https://dict.youdao.com/dictvoice?audio=serendipity&type=1"
        );
        assert_eq!(res.definitions, vec!["n. 意外发现美好事物的运气"]);
        assert_eq!(res.exam_tags, vec!["GRE", "SAT"]);
        assert_eq!(
            res.word_forms,
            vec![("复数".to_string(), "serendipities".to_string())]
        );
        assert_eq!(res.web_translations, vec!["意外发现", "机缘巧合", "缘分"]);
        assert_eq!(res.examples.len(), 1);
        assert_eq!(res.examples[0].source, "It was pure serendipity & luck.");
        assert_eq!(res.examples[0].target, "这纯粹是机缘巧合。");
    }

    #[test]
    fn parse_jsonapi_ce_with_tran_length_limit() {
        let sample = serde_json::json!({
            "ce": {
                "word": [
                    {
                        "return-phrase": {"l": {"i": "人工智能"}},
                        "trs": [
                            {
                                "tr": [
                                    {
                                        "l": {
                                            "i": [
                                                "",
                                                {"#text": "artificial"},
                                                " ",
                                                {"#text": "intelligence"}
                                            ],
                                            "#tran": "这是一个非常非常长的百科全书式解释，应该被省略掉以保持词条简洁清晰明了。"
                                        }
                                    }
                                ]
                            },
                            {
                                "tr": [
                                    {
                                        "l": {
                                            "i": ["", {"#text": "AI"}],
                                            "#tran": "缩写"
                                        }
                                    }
                                ]
                            }
                        ]
                    }
                ]
            }
        });

        let res = parse_jsonapi_response(
            "人工智能",
            &sample,
            LanguagePair::new(LangCode::Zh, LangCode::En),
        );
        assert_eq!(res.headword, "人工智能");
        assert_eq!(res.definitions, vec!["artificial intelligence", "AI (缩写)"]);
    }

    #[test]
    fn parse_mobile_translate_html_multiline_and_entities() {
        let html_doc = concat!(
            "<html><body><ul id=\"translateResult\">\n",
            "  <li>Hello &amp; welcome.\nHow are you?</li>\n",
            "  <li><b>Second</b> line</li>\n",
            "</ul></body></html>"
        );
        assert_eq!(
            parse_mobile_translate_html(html_doc),
            "Hello & welcome.\nHow are you?\nSecond line"
        );
        assert_eq!(parse_mobile_translate_html("<html><body>no list</body></html>"), "");
    }

    #[test]
    fn build_voice_url_preserves_params_and_encodes_spaces() {
        assert_eq!(
            build_voice_url("machine learning&type=2"),
            "https://dict.youdao.com/dictvoice?audio=machine%20learning&type=2"
        );
        assert_eq!(
            build_voice_url("https://cdn.example.com/audio.mp3"),
            "https://cdn.example.com/audio.mp3"
        );
        assert_eq!(build_voice_url("   "), "");
    }

    #[tokio::test]
    async fn openapi_error_falls_back_to_free_jsonapi() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock youdao server");
        let addr = listener.local_addr().unwrap();

        thread::spawn(move || {
            for _ in 0..2 {
                if let Ok((mut stream, _)) = listener.accept() {
                    let req = read_http_request_head(&mut stream);
                    let body = if req.starts_with("POST /openapi") {
                        r#"{"errorCode":"108"}"#.to_string()
                    } else if req.starts_with("GET /jsonapi") {
                        r#"{"ec":{"word":[{"return-phrase":{"l":{"i":"test"}},"trs":[{"tr":[{"l":{"i":["n. 测试"]}}]}]}]}}"#
                            .to_string()
                    } else {
                        String::new()
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
            }
        });

        let mut yd = YoudaoTranslator::new("fake_key".to_string(), "fake_secret".to_string(), 8);
        yd.client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(8))
            .build()
            .unwrap();
        yd.openapi_url = format!("http://{addr}/openapi");
        yd.jsonapi_url = format!("http://{addr}/jsonapi");
        yd.mobile_translate_url = format!("http://{addr}/translate");

        let res = yd
            .lookup("test", LanguagePair::new(LangCode::En, LangCode::Zh), None)
            .await;
        assert!(res.error.is_none(), "unexpected error: {:?}", res.error);
        assert_eq!(res.source_mode, "free");
        assert_eq!(res.definitions, vec!["n. 测试"]);
    }

    #[tokio::test]
    async fn long_sentence_uses_mobile_translate_and_download_audio_validates_url() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock mobile server");
        let addr = listener.local_addr().unwrap();

        thread::spawn(move || {
            for _ in 0..2 {
                if let Ok((mut stream, _)) = listener.accept() {
                    let req = read_http_request_head(&mut stream);
                    if req.starts_with("POST /translate") {
                        let body = r#"<html><body><ul id="translateResult"><li>这是一个较长的测试句子。</li></ul></body></html>"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    } else if req.starts_with("GET /audio") {
                        let audio = b"ID3fake-mp3-bytes";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            audio.len()
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.write_all(audio);
                    }
                    let _ = stream.flush();
                }
            }
        });

        let mut yd = YoudaoTranslator::new(String::new(), String::new(), 8);
        yd.client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(8))
            .build()
            .unwrap();
        yd.mobile_translate_url = format!("http://{addr}/translate");

        let res = yd
            .lookup(
                "This is a longer sentence that goes straight to mobile translate.",
                LanguagePair::new(LangCode::En, LangCode::Zh),
                None,
            )
            .await;
        assert!(res.error.is_none());
        assert_eq!(res.sentence_translation, "这是一个较长的测试句子。");

        assert!(yd.download_audio("").await.is_none());
        assert!(yd.download_audio("ftp://example.com/a.mp3").await.is_none());
        let audio = yd.download_audio(&format!("http://{addr}/audio")).await;
        assert_eq!(audio.as_deref(), Some(b"ID3fake-mp3-bytes".as_slice()));
    }

    #[tokio::test]
    async fn prewarm_succeeds_silently_against_mock_server() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock prewarm server");
        let addr = listener.local_addr().unwrap();

        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = read_http_request_head(&mut stream);
                let resp = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let mut yd = YoudaoTranslator::new(String::new(), String::new(), 8);
        yd.client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(8))
            .build()
            .unwrap();
        yd.jsonapi_url = format!("http://{addr}/jsonapi");
        yd.prewarm().await;
    }
}
