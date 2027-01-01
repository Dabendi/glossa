//! DeepSeek streaming translation provider built on a persistent `reqwest::Client`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde_json::Value;

use crate::lang::is_dictionary_query;
use crate::models::{
    DeepSeekResult, LangCode, LanguagePair, NaturalEnglishResult, NaturalEnglishVariant,
};

const DEFAULT_BASE_URL: &str = "https://api.deepseek.com";
const DEFAULT_MODEL: &str = "deepseek-chat";

/// Sentinel output emitted by DeepSeek live speech translation when ASR input is non-English noise.
pub const LIVE_SPEECH_IGNORE_TOKEN: &str = "[IGNORE]";

/// Final result from a real-time English-to-Chinese live speech translation call.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LiveDeepSeekResult {
    pub query: String,
    pub translation: String,
    pub ignored: bool,
    pub model: String,
    pub error: Option<String>,
    pub elapsed_ms: u64,
}

/// Final result from a streaming English sentence explanation call.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExplainSentenceResult {
    pub query: String,
    pub explanation: String,
    pub model: String,
    pub error: Option<String>,
    pub elapsed_ms: u64,
}

/// Parsed Server-Sent Events (SSE) line outcome for DeepSeek streaming responses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SseEvent {
    Delta(String),
    Done,
    Ignore,
}

fn lang_name(lang: LangCode) -> &'static str {
    if lang == LangCode::Zh {
        "Chinese"
    } else {
        "English"
    }
}

/// Build the system prompt tailored for either dictionary lookup or full-sentence translation.
pub fn build_system_prompt(text: &str, pair: LanguagePair) -> String {
    let src = lang_name(pair.source);
    let tgt = lang_name(pair.target);
    if is_dictionary_query(text) {
        format!(
            "You are a concise, accurate {src}-to-{tgt} dictionary and translator. \
             Give the natural primary {tgt} translation(s) of the input word or short phrase, \
             adding brief nuance only when genuinely helpful. \
             No filler, greetings, or preamble."
        )
    } else {
        format!(
            "You are a professional {src}-to-{tgt} translator. \
             Translate the user's text accurately, fluently, and idiomatically into {tgt}, \
             preserving original tone, meaning, and technical terms. \
             Output ONLY the translation with no commentary or quotes."
        )
    }
}

/// Build the system prompt for rewriting an English sentence into multiple natural registers.
pub fn build_natural_english_prompt() -> &'static str {
    "You are a native English editor. Rewrite the user's English sentence into 3 natural, \
     idiomatic English versions across different registers while preserving the exact meaning:\n\
     - Casual: relaxed everyday spoken English\n\
     - Natural: clear, idiomatic standard English\n\
     - Professional: polished workplace or formal English\n\
     Output ONLY 3 lines in this exact format, with no numbering, bullets, markdown, quotes, or extra commentary:\n\
     Casual: <sentence>\n\
     Natural: <sentence>\n\
     Professional: <sentence>"
}

/// Build the system prompt for real-time English-to-Chinese live speech subtitles with an
/// `[IGNORE]` guardrail against non-English or garbled ASR noise.
pub fn build_live_english_translate_prompt() -> &'static str {
    "You are a real-time English-to-Chinese subtitle translator for spoken audio (e.g., YouTube videos).\n\
     Translate natural spoken English into concise, idiomatic Simplified Chinese.\n\
     CRITICAL RULE: The input comes from an English-only speech recognizer. If the input is NOT genuine, \
     meaningful spoken English — for example, Chinese/pinyin text, non-English/Chinese speech garbled \
     into nonsensical unrelated English words, or meaningless background noise fragments — output ONLY \
     [IGNORE] and nothing else.\n\
     Otherwise, output ONLY the Chinese translation with no commentary, quotes, or prefix."
}

/// Strip leading whitespace and optional wrapping quotes/backticks around a sentinel response.
fn strip_sentinel_wrappers(text: &str) -> &str {
    text.trim()
        .trim_matches(|c| matches!(c, '"' | '\'' | '`' | '“' | '”'))
        .trim()
}

/// Return `true` if a live speech translation response explicitly signals `[IGNORE]`
/// (empty or cancelled streams are NOT treated as ignore).
pub fn is_live_ignore_response(text: &str) -> bool {
    let cleaned = strip_sentinel_wrappers(text);
    !cleaned.is_empty() && cleaned.to_ascii_lowercase().starts_with("[ignore]")
}

/// Build the system prompt for explaining an English sentence to a Chinese learner.
pub fn build_explain_sentence_prompt() -> &'static str {
    "You are a clear, concise English teacher helping a Chinese learner understand an English sentence \
     they just encountered (e.g. in a video or article).\n\
     Explain in Simplified Chinese using this clean, scannable format (no markdown tables, no greetings, no filler):\n\
     【句意】用通俗自然的中文讲清这句话在语境中的核心含义。\n\
     【关键词与表达】挑出难词、短语、习语或地道口语表达，解释含义和用法（若都是基础词可省略此项）。\n\
     【句式与语法】简明点出关键句型、省略、从句或语气 nuance（若结构简单可省略或一句话带过）。\n\
     Keep it concise and easy to read (typically 80–180 Chinese characters unless the sentence is complex)."
}

fn strip_list_prefix(line: &str) -> &str {
    let s = line.trim_start();
    if let Some(rest) = s
        .strip_prefix("- ")
        .or_else(|| s.strip_prefix("* "))
        .or_else(|| s.strip_prefix("• "))
    {
        return rest.trim_start();
    }

    // Handle numbered list prefixes such as "1. ", "2) ", "3: "
    let digit_end = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digit_end > 0 && digit_end <= 2 {
        let after_digits = &s[digit_end..];
        if let Some(rest) = after_digits
            .strip_prefix('.')
            .or_else(|| after_digits.strip_prefix(')'))
        {
            if rest.starts_with(char::is_whitespace) {
                return rest.trim_start();
            }
        }
    }

    s
}

fn normalize_variant_style(raw_label: &str) -> Option<&'static str> {
    let cleaned: String = raw_label
        .chars()
        .filter(|c| !matches!(c, '*' | '_' | '`' | '[' | ']' | '"' | '\''))
        .collect();
    match cleaned.trim().to_ascii_lowercase().as_str() {
        "casual" | "everyday" | "conversational" | "informal" | "colloquial" => Some("Casual"),
        "natural" | "standard" | "idiomatic" | "neutral" | "native" => Some("Natural"),
        "professional" | "formal" | "business" | "polished" | "polite" => Some("Professional"),
        "concise" | "brief" | "short" => Some("Concise"),
        _ => None,
    }
}

fn clean_variant_body(raw_body: &str) -> String {
    let mut s = raw_body.trim();
    // Strip stray leading markdown closing asterisks like "**Casual:** text" -> "* text" if any
    s = s.trim_start_matches('*').trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        let inner = &s[1..s.len() - 1];
        if !inner.contains('"') {
            s = inner.trim();
        }
    } else if s.starts_with('“') && s.ends_with('”') {
        let inner = &s['“'.len_utf8()..s.len() - '”'.len_utf8()];
        if !inner.contains('“') && !inner.contains('”') {
            s = inner.trim();
        }
    }
    s.to_string()
}

/// Parse styled natural English variants (e.g. `Casual: ...`, `Natural: ...`, `Professional: ...`)
/// from complete or partially streamed DeepSeek output.
pub fn parse_natural_english_variants(raw: &str) -> Vec<NaturalEnglishVariant> {
    let mut variants = Vec::new();
    for raw_line in raw.lines() {
        let line = strip_list_prefix(raw_line.trim());
        if line.is_empty() {
            continue;
        }
        let colon_pos = line.find([':', '：']);
        let Some(pos) = colon_pos else {
            continue;
        };
        if pos == 0 || pos > 32 {
            continue;
        }
        let sep_len = if line[pos..].starts_with('：') {
            '：'.len_utf8()
        } else {
            1
        };
        let label = &line[..pos];
        let body = &line[pos + sep_len..];
        let Some(style) = normalize_variant_style(label) else {
            continue;
        };
        let text = clean_variant_body(body);
        if !text.is_empty() {
            variants.push(NaturalEnglishVariant {
                style: style.to_string(),
                text,
            });
        }
    }
    variants
}

/// Parse a single SSE line from a DeepSeek Chat Completions stream.
pub fn parse_sse_line(line: &str) -> SseEvent {
    let stripped = line.trim();
    if stripped.is_empty() || stripped.starts_with(':') {
        return SseEvent::Ignore;
    }
    let Some(rest) = stripped.strip_prefix("data:") else {
        return SseEvent::Ignore;
    };
    let data_str = rest.trim();
    if data_str.is_empty() {
        return SseEvent::Ignore;
    }
    if data_str == "[DONE]" {
        return SseEvent::Done;
    }

    let Ok(event) = serde_json::from_str::<Value>(data_str) else {
        return SseEvent::Ignore;
    };

    let delta_text = event
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|choice| choice.get("delta"))
        .and_then(|delta| delta.get("content"))
        .and_then(Value::as_str);

    match delta_text {
        Some(text) if !text.is_empty() => SseEvent::Delta(text.to_string()),
        _ => SseEvent::Ignore,
    }
}

#[inline]
fn is_cancelled(cancel: &Option<Arc<AtomicBool>>) -> bool {
    cancel
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::Relaxed))
}

/// Persistent-connection streaming translator for the DeepSeek Chat Completions API.
#[derive(Clone)]
pub struct DeepSeekTranslator {
    api_key: String,
    base_url: String,
    model: String,
    client: reqwest::Client,
}

impl DeepSeekTranslator {
    pub fn new(api_key: String, base_url: String, model: String, timeout_secs: u64) -> Self {
        let clean_key = api_key.trim().to_string();
        let clean_base = {
            let trimmed = base_url.trim().trim_end_matches('/');
            if trimmed.is_empty() {
                DEFAULT_BASE_URL.to_string()
            } else {
                trimmed.to_string()
            }
        };
        let clean_model = {
            let trimmed = model.trim();
            if trimmed.is_empty() {
                DEFAULT_MODEL.to_string()
            } else {
                trimmed.to_string()
            }
        };

        let read_timeout = Duration::from_secs(timeout_secs.max(1));
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(read_timeout)
            .pool_max_idle_per_host(4)
            .pool_idle_timeout(Duration::from_secs(90))
            .tcp_nodelay(true)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Self {
            api_key: clean_key,
            base_url: clean_base,
            model: clean_model,
            client,
        }
    }

    /// Redact any occurrence of the configured API key from an error message.
    pub fn sanitize_error(&self, message: &str) -> String {
        if !self.api_key.is_empty() && message.contains(&self.api_key) {
            message.replace(&self.api_key, "[REDACTED]")
        } else {
            message.to_string()
        }
    }

    /// Map an HTTP error status code and optional body preview to a user-friendly, sanitized message.
    pub fn friendly_http_error(&self, status_code: u16, body_preview: &str) -> String {
        match status_code {
            401 => {
                "DeepSeek API authentication failed (401). Please check your DEEPSEEK_API_KEY."
                    .to_string()
            }
            402 => {
                "DeepSeek account has insufficient balance (402). Please check your DeepSeek billing."
                    .to_string()
            }
            404 => {
                "DeepSeek endpoint or model was not found (404). Check DEEPSEEK_BASE_URL and DEEPSEEK_MODEL."
                    .to_string()
            }
            429 => {
                "DeepSeek rate limit exceeded (429). Please wait a moment and try again."
                    .to_string()
            }
            code if code >= 500 => format!(
                "DeepSeek service is temporarily unavailable (HTTP {code}). Please try again shortly."
            ),
            code => {
                let mut detail = String::new();
                if !body_preview.is_empty() {
                    if let Ok(parsed) = serde_json::from_str::<Value>(body_preview) {
                        if let Some(msg) = parsed
                            .get("error")
                            .and_then(|e| e.get("message"))
                            .and_then(Value::as_str)
                        {
                            if !msg.is_empty() {
                                detail = format!(": {msg}");
                            }
                        }
                    }
                }
                self.sanitize_error(&format!("DeepSeek request failed (HTTP {code}){detail}."))
            }
        }
    }

    fn classify_reqwest_error(&self, err: &reqwest::Error) -> String {
        if err.is_timeout() {
            "DeepSeek request timed out. Please check your network connection and try again."
                .to_string()
        } else if err.is_connect() {
            "Could not connect to DeepSeek API. Check your internet connection or proxy settings."
                .to_string()
        } else {
            self.sanitize_error(&format!("DeepSeek network error: {err}"))
        }
    }

    async fn chat_completion_stream<F>(
        &self,
        system_prompt: &str,
        user_text: &str,
        temperature: f64,
        mut on_chunk: Option<F>,
        cancel: Option<Arc<AtomicBool>>,
    ) -> (String, Option<String>, u64)
    where
        F: FnMut(&str) + Send,
    {
        let start = Instant::now();
        if user_text.trim().is_empty() || is_cancelled(&cancel) {
            return (String::new(), None, 0);
        }

        if self.api_key.is_empty() {
            return (
                String::new(),
                Some(
                    "DeepSeek API key is not configured. Set DEEPSEEK_API_KEY in Settings or .env."
                        .to_string(),
                ),
                0,
            );
        }

        let url = format!("{}/chat/completions", self.base_url);
        let payload = serde_json::json!({
            "model": self.model,
            "messages": [
                {"role": "system", "content": system_prompt},
                {"role": "user", "content": user_text},
            ],
            "stream": true,
            "temperature": temperature,
        });

        let mut output = String::new();
        let mut error: Option<String> = None;

        let response = match self
            .client
            .post(&url)
            .header(
                reqwest::header::AUTHORIZATION,
                format!("Bearer {}", self.api_key),
            )
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(reqwest::header::ACCEPT, "text/event-stream")
            .json(&payload)
            .send()
            .await
        {
            Ok(resp) => resp,
            Err(err) => {
                if !is_cancelled(&cancel) {
                    error = Some(self.classify_reqwest_error(&err));
                }
                return (String::new(), error, start.elapsed().as_millis() as u64);
            }
        };

        let status = response.status().as_u16();
        if status >= 400 {
            let body_text = response.text().await.unwrap_or_default();
            let preview: String = body_text.chars().take(512).collect();
            error = Some(self.friendly_http_error(status, &preview));
        } else {
            let content_type = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();

            if content_type.contains("application/json") {
                match response.text().await {
                    Ok(raw) => match serde_json::from_str::<Value>(&raw) {
                        Ok(parsed) => {
                            if let Some(content) = parsed
                                .get("choices")
                                .and_then(Value::as_array)
                                .and_then(|arr| arr.first())
                                .and_then(|choice| choice.get("message"))
                                .and_then(|msg| msg.get("content"))
                                .and_then(Value::as_str)
                            {
                                if !content.is_empty() && !is_cancelled(&cancel) {
                                    output.push_str(content);
                                    if let Some(ref mut cb) = on_chunk {
                                        cb(content);
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            error = Some(
                                self.sanitize_error(&format!("DeepSeek translation failed: {err}")),
                            );
                        }
                    },
                    Err(err) => {
                        if !is_cancelled(&cancel) {
                            error = Some(self.classify_reqwest_error(&err));
                        }
                    }
                }
            } else {
                let mut stream = response.bytes_stream();
                let mut buf: Vec<u8> = Vec::with_capacity(1024);
                let mut done = false;

                while let Some(chunk_res) = stream.next().await {
                    if is_cancelled(&cancel) {
                        break;
                    }
                    match chunk_res {
                        Ok(bytes) => {
                            buf.extend_from_slice(&bytes);
                            while let Some(newline_pos) = buf.iter().position(|&b| b == b'\n') {
                                if is_cancelled(&cancel) {
                                    done = true;
                                    break;
                                }
                                let mut line_bytes: Vec<u8> = buf.drain(..=newline_pos).collect();
                                if line_bytes.last() == Some(&b'\n') {
                                    line_bytes.pop();
                                }
                                if line_bytes.last() == Some(&b'\r') {
                                    line_bytes.pop();
                                }
                                let line = String::from_utf8_lossy(&line_bytes);
                                match parse_sse_line(&line) {
                                    SseEvent::Delta(delta) => {
                                        output.push_str(&delta);
                                        if let Some(ref mut cb) = on_chunk {
                                            cb(&delta);
                                        }
                                    }
                                    SseEvent::Done => {
                                        done = true;
                                        break;
                                    }
                                    SseEvent::Ignore => {}
                                }
                            }
                            if done {
                                break;
                            }
                        }
                        Err(err) => {
                            if !is_cancelled(&cancel) {
                                error = Some(self.classify_reqwest_error(&err));
                            }
                            break;
                        }
                    }
                }

                // Flush trailing buffered line if the stream closed without a final newline.
                if !done && error.is_none() && !is_cancelled(&cancel) && !buf.is_empty() {
                    let line = String::from_utf8_lossy(&buf);
                    if let SseEvent::Delta(delta) = parse_sse_line(&line) {
                        output.push_str(&delta);
                        if let Some(ref mut cb) = on_chunk {
                            cb(&delta);
                        }
                    }
                }
            }
        }

        (
            output.trim().to_string(),
            error,
            start.elapsed().as_millis() as u64,
        )
    }

    /// Stream a translation from DeepSeek, invoking `on_chunk` for each text delta.
    pub async fn translate_stream<F>(
        &self,
        text: &str,
        pair: LanguagePair,
        on_chunk: Option<F>,
        cancel: Option<Arc<AtomicBool>>,
    ) -> DeepSeekResult
    where
        F: FnMut(&str) + Send,
    {
        let system_prompt = build_system_prompt(text, pair);
        let (translation, error, elapsed_ms) = self
            .chat_completion_stream(&system_prompt, text, 0.2, on_chunk, cancel)
            .await;

        DeepSeekResult {
            query: text.to_string(),
            translation,
            model: self.model.clone(),
            error,
            elapsed_ms,
            is_streaming: false,
        }
    }

    /// Stream natural English rewrites (Casual / Natural / Professional) for a selected English sentence.
    pub async fn natural_english_stream<F>(
        &self,
        text: &str,
        on_chunk: Option<F>,
        cancel: Option<Arc<AtomicBool>>,
    ) -> NaturalEnglishResult
    where
        F: FnMut(&str) + Send,
    {
        let (raw_text, error, elapsed_ms) = self
            .chat_completion_stream(
                build_natural_english_prompt(),
                text,
                0.4,
                on_chunk,
                cancel,
            )
            .await;

        let variants = if error.is_none() {
            parse_natural_english_variants(&raw_text)
        } else {
            Vec::new()
        };

        NaturalEnglishResult {
            query: text.to_string(),
            variants,
            raw_text,
            model: self.model.clone(),
            error,
            elapsed_ms,
        }
    }

    /// Stream a real-time English-to-Chinese live speech translation, gating out `[IGNORE]`
    /// responses without adding latency to genuine Chinese translations.
    pub async fn translate_live_english_stream<F>(
        &self,
        text: &str,
        mut on_chunk: Option<F>,
        cancel: Option<Arc<AtomicBool>>,
    ) -> LiveDeepSeekResult
    where
        F: FnMut(&str) + Send,
    {
        let mut buffering = true;
        let mut pending = String::new();

        let (raw, error, elapsed_ms) = {
            let gated_cb = |delta: &str| {
                if !buffering {
                    if let Some(ref mut cb) = on_chunk {
                        cb(delta);
                    }
                    return;
                }

                pending.push_str(delta);
                let trimmed = pending
                    .trim_start()
                    .trim_start_matches(|c| matches!(c, '"' | '\'' | '`' | '“'));
                if trimmed.is_empty() {
                    return;
                }

                let lower = trimmed.to_ascii_lowercase();
                let target = "[ignore]";
                let could_be_ignore = target.starts_with(&lower) || lower.starts_with(target);
                if !could_be_ignore {
                    buffering = false;
                    if let Some(ref mut cb) = on_chunk {
                        cb(&pending);
                    }
                    pending.clear();
                }
            };

            self.chat_completion_stream(
                build_live_english_translate_prompt(),
                text,
                0.15,
                Some(gated_cb),
                cancel.clone(),
            )
            .await
        };

        if error.is_some() || is_cancelled(&cancel) {
            return LiveDeepSeekResult {
                query: text.to_string(),
                translation: raw,
                ignored: false,
                model: self.model.clone(),
                error,
                elapsed_ms,
            };
        }

        if is_live_ignore_response(&raw) {
            return LiveDeepSeekResult {
                query: text.to_string(),
                translation: String::new(),
                ignored: true,
                model: self.model.clone(),
                error: None,
                elapsed_ms,
            };
        }

        if buffering && !pending.is_empty() {
            if let Some(ref mut cb) = on_chunk {
                cb(&pending);
            }
        }

        LiveDeepSeekResult {
            query: text.to_string(),
            translation: raw,
            ignored: false,
            model: self.model.clone(),
            error: None,
            elapsed_ms,
        }
    }

    /// Stream a concise Chinese explanation of an English sentence for learners.
    pub async fn explain_sentence_stream<F>(
        &self,
        sentence: &str,
        translation_hint: Option<&str>,
        on_chunk: Option<F>,
        cancel: Option<Arc<AtomicBool>>,
    ) -> ExplainSentenceResult
    where
        F: FnMut(&str) + Send,
    {
        let trimmed_sentence = sentence.trim();
        if trimmed_sentence.is_empty() {
            return ExplainSentenceResult {
                query: sentence.to_string(),
                explanation: String::new(),
                model: self.model.clone(),
                error: None,
                elapsed_ms: 0,
            };
        }

        let user_msg = match translation_hint.map(str::trim).filter(|h| !h.is_empty()) {
            Some(h) => format!("English sentence: {trimmed_sentence}\nCurrent translation: {h}"),
            None => trimmed_sentence.to_string(),
        };

        let (explanation, error, elapsed_ms) = self
            .chat_completion_stream(
                build_explain_sentence_prompt(),
                &user_msg,
                0.3,
                on_chunk,
                cancel,
            )
            .await;

        ExplainSentenceResult {
            query: sentence.to_string(),
            explanation,
            model: self.model.clone(),
            error,
            elapsed_ms,
        }
    }

    /// Warm up DNS, TCP, and TLS connection pooling to the DeepSeek endpoint in the background.
    ///
    /// Uses a lightweight `HEAD` request with a 3-second timeout and ignores all errors.
    pub async fn prewarm(&self) {
        if self.api_key.is_empty() {
            return;
        }
        let _ = self
            .client
            .head(&self.base_url)
            .timeout(Duration::from_secs(3))
            .send()
            .await;
    }

    /// Non-streaming convenience wrapper around `translate_stream`.
    pub async fn translate(
        &self,
        text: &str,
        pair: LanguagePair,
        cancel: Option<Arc<AtomicBool>>,
    ) -> DeepSeekResult {
        self.translate_stream::<fn(&str)>(text, pair, None, cancel)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    fn read_http_request(stream: &mut std::net::TcpStream) -> String {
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

    fn spawn_mock_server(response_chunks: Vec<Vec<u8>>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock listener");
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = read_http_request(&mut stream);
                for chunk in response_chunks {
                    let _ = stream.write_all(&chunk);
                    let _ = stream.flush();
                }
            }
        });
        format!("http://{addr}")
    }

    fn spawn_mock_server_capturing_request(
        response_chunks: Vec<Vec<u8>>,
    ) -> (String, std::sync::mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock listener");
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let req = read_http_request(&mut stream);
                let _ = tx.send(req);
                for chunk in response_chunks {
                    let _ = stream.write_all(&chunk);
                    let _ = stream.flush();
                }
            }
        });
        (format!("http://{addr}"), rx)
    }

    fn make_local_translator(api_key: &str, base_url: String) -> DeepSeekTranslator {
        let mut ds = DeepSeekTranslator::new(
            api_key.to_string(),
            base_url,
            "deepseek-chat".to_string(),
            10,
        );
        ds.client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        ds
    }

    #[test]
    fn parse_sse_line_variants() {
        assert_eq!(
            parse_sse_line(r#"data: {"choices":[{"delta":{"content":"你好"}}]}"#),
            SseEvent::Delta("你好".to_string())
        );
        assert_eq!(parse_sse_line("data: [DONE]"), SseEvent::Done);
        assert_eq!(parse_sse_line(""), SseEvent::Ignore);
        assert_eq!(parse_sse_line(": keep-alive"), SseEvent::Ignore);
        assert_eq!(parse_sse_line("event: message"), SseEvent::Ignore);
        assert_eq!(parse_sse_line("data: "), SseEvent::Ignore);
        assert_eq!(parse_sse_line("data: {not json}"), SseEvent::Ignore);
        assert_eq!(
            parse_sse_line(r#"data: {"choices":[{"delta":{"content":""}}]}"#),
            SseEvent::Ignore
        );
    }

    #[test]
    fn build_system_prompt_dict_vs_sentence() {
        let dict_prompt = build_system_prompt("serendipity", LanguagePair::new(LangCode::En, LangCode::Zh));
        assert!(dict_prompt.contains("English-to-Chinese dictionary"));

        let sent_prompt = build_system_prompt(
            "This is a complete English sentence with several words.",
            LanguagePair::new(LangCode::En, LangCode::Zh),
        );
        assert!(sent_prompt.contains("professional English-to-Chinese translator"));

        let zh_prompt = build_system_prompt("人工智能", LanguagePair::new(LangCode::Zh, LangCode::En));
        assert!(zh_prompt.contains("Chinese-to-English dictionary"));
    }

    #[test]
    fn sanitize_and_friendly_http_errors() {
        let secret = "sk-super-secret-value-99999";
        let ds = DeepSeekTranslator::new(
            secret.to_string(),
            DEFAULT_BASE_URL.to_string(),
            DEFAULT_MODEL.to_string(),
            15,
        );

        assert_eq!(
            ds.sanitize_error(&format!("Auth error with {secret}")),
            "Auth error with [REDACTED]"
        );
        assert!(ds.friendly_http_error(401, "").contains("401"));
        assert!(ds.friendly_http_error(402, "").contains("402"));
        assert!(ds.friendly_http_error(404, "").contains("404"));
        assert!(ds.friendly_http_error(429, "").contains("429"));
        assert!(ds.friendly_http_error(503, "").contains("503"));

        let bad_req = ds.friendly_http_error(
            400,
            &format!(r#"{{"error":{{"message":"Bad token {secret}"}}}}"#),
        );
        assert!(bad_req.contains("HTTP 400"));
        assert!(bad_req.contains("[REDACTED]"));
        assert!(!bad_req.contains(secret));
    }

    #[tokio::test]
    async fn missing_api_key_returns_friendly_error() {
        let ds = DeepSeekTranslator::new(
            String::new(),
            DEFAULT_BASE_URL.to_string(),
            DEFAULT_MODEL.to_string(),
            10,
        );
        let res = ds
            .translate("hello", LanguagePair::new(LangCode::En, LangCode::Zh), None)
            .await;
        assert!(res.error.is_some());
        assert!(res.error.unwrap().contains("DEEPSEEK_API_KEY"));
    }

    #[tokio::test]
    async fn error_never_leaks_api_key() {
        let secret = "sk-super-secret-value-99999";
        let body = format!(r#"{{"error":{{"message":"Invalid token {secret}"}}}}"#);
        let raw_resp = format!(
            "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let base_url = spawn_mock_server(vec![raw_resp.into_bytes()]);
        let ds = make_local_translator(secret, base_url);

        let res = ds
            .translate("hello", LanguagePair::new(LangCode::En, LangCode::Zh), None)
            .await;
        let err = res.error.expect("expected 401 error");
        assert!(!err.contains(secret));
        assert!(err.contains("401"));
    }

    #[tokio::test]
    async fn sse_stream_parsing_and_multibyte_split() {
        let sse_body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"，世界\"}}]}\n\n",
            "data: [DONE]\n\n"
        );
        let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
        // Intentionally split the UTF-8 body mid-character (inside "你") to verify byte line-buffering.
        let body_bytes = sse_body.as_bytes();
        let split_at = 41; // byte 40..43 is UTF-8 for "你"
        let base_url = spawn_mock_server(vec![
            headers.as_bytes().to_vec(),
            body_bytes[..split_at].to_vec(),
            body_bytes[split_at..].to_vec(),
        ]);

        let ds = make_local_translator("sk-mock", base_url);
        let mut received: Vec<String> = Vec::new();
        let res = ds
            .translate_stream(
                "Hello, world",
                LanguagePair::new(LangCode::En, LangCode::Zh),
                Some(|chunk: &str| received.push(chunk.to_string())),
                None,
            )
            .await;

        assert!(res.error.is_none(), "unexpected error: {:?}", res.error);
        assert_eq!(received, vec!["你好", "，世界"]);
        assert_eq!(res.translation, "你好，世界");
    }

    #[tokio::test]
    async fn json_non_stream_fallback() {
        let body = r#"{"choices":[{"message":{"content":"世界你好"}}]}"#;
        let raw_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let base_url = spawn_mock_server(vec![raw_resp.into_bytes()]);
        let ds = make_local_translator("sk-mock", base_url);

        let mut received: Vec<String> = Vec::new();
        let res = ds
            .translate_stream(
                "Hello world",
                LanguagePair::new(LangCode::En, LangCode::Zh),
                Some(|chunk: &str| received.push(chunk.to_string())),
                None,
            )
            .await;

        assert!(res.error.is_none());
        assert_eq!(received, vec!["世界你好"]);
        assert_eq!(res.translation, "世界你好");
    }

    #[tokio::test]
    async fn cancel_flag_aborts_sse_stream_cleanly() {
        let sse_body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"第一\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"第二\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"第三\"}}]}\n\n",
            "data: [DONE]\n\n"
        );
        let raw_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{sse_body}"
        );
        let base_url = spawn_mock_server(vec![raw_resp.into_bytes()]);
        let ds = make_local_translator("sk-mock", base_url);

        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_in_cb = Arc::clone(&cancel);
        let chunk_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let chunk_count_in_cb = Arc::clone(&chunk_count);

        let res = ds
            .translate_stream(
                "Hello world",
                LanguagePair::new(LangCode::En, LangCode::Zh),
                Some(move |_chunk: &str| {
                    chunk_count_in_cb.fetch_add(1, Ordering::Relaxed);
                    cancel_in_cb.store(true, Ordering::Relaxed);
                }),
                Some(cancel),
            )
            .await;

        assert!(res.error.is_none());
        assert_eq!(chunk_count.load(Ordering::Relaxed), 1);
        assert_eq!(res.translation, "第一");
    }

    #[tokio::test]
    async fn prewarm_succeeds_silently_against_mock_server() {
        let raw_resp = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let base_url = spawn_mock_server(vec![raw_resp.as_bytes().to_vec()]);
        let ds = make_local_translator("sk-mock", base_url);
        ds.prewarm().await;
    }

    #[test]
    fn parse_natural_english_variants_handles_clean_and_markdown_formats() {
        let clean = "Casual: Hey, got time to chat later?\n\
                     Natural: Do you have some time to talk later?\n\
                     Professional: Would you be available to speak later today?";
        let parsed = parse_natural_english_variants(clean);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].style, "Casual");
        assert_eq!(parsed[0].text, "Hey, got time to chat later?");
        assert_eq!(parsed[1].style, "Natural");
        assert_eq!(parsed[1].text, "Do you have some time to talk later?");
        assert_eq!(parsed[2].style, "Professional");
        assert_eq!(
            parsed[2].text,
            "Would you be available to speak later today?"
        );

        let messy = "Here are three natural options:\n\
                     1. **Casual**: \"Let's grab a quick chat later.\"\n\
                     - **Idiomatic:** Let's catch up later.\n\
                     * Formal：Shall we connect later today?\n\
                     Note: hope this helps!";
        let parsed_messy = parse_natural_english_variants(messy);
        assert_eq!(parsed_messy.len(), 3);
        assert_eq!(parsed_messy[0].style, "Casual");
        assert_eq!(parsed_messy[0].text, "Let's grab a quick chat later.");
        assert_eq!(parsed_messy[1].style, "Natural");
        assert_eq!(parsed_messy[1].text, "Let's catch up later.");
        assert_eq!(parsed_messy[2].style, "Professional");
        assert_eq!(parsed_messy[2].text, "Shall we connect later today?");

        // Fullwidth colon label followed by an ASCII time colon in the body
        let fullwidth_with_time = "Casual：Let's meet at 3:00 PM.\n\
                                   Natural：Can we meet at 3:00 PM?\n\
                                   Professional：Would 3:00 PM work for a meeting?";
        let parsed_time = parse_natural_english_variants(fullwidth_with_time);
        assert_eq!(parsed_time.len(), 3);
        assert_eq!(parsed_time[0].style, "Casual");
        assert_eq!(parsed_time[0].text, "Let's meet at 3:00 PM.");
        assert_eq!(parsed_time[1].style, "Natural");
        assert_eq!(parsed_time[1].text, "Can we meet at 3:00 PM?");
        assert_eq!(parsed_time[2].style, "Professional");
        assert_eq!(
            parsed_time[2].text,
            "Would 3:00 PM work for a meeting?"
        );
    }

    #[tokio::test]
    async fn natural_english_stream_parses_sse_variants() {
        let sse_body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Casual: I'm really into this movie.\\n\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"Natural: I really like this movie.\\n\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"Professional: I thoroughly enjoyed this film.\"}}]}\n\n",
            "data: [DONE]\n\n"
        );
        let raw_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{sse_body}"
        );
        let base_url = spawn_mock_server(vec![raw_resp.into_bytes()]);
        let ds = make_local_translator("sk-mock", base_url);

        let mut chunks = Vec::new();
        let res = ds
            .natural_english_stream(
                "I very like this movie.",
                Some(|chunk: &str| chunks.push(chunk.to_string())),
                None,
            )
            .await;

        assert!(res.error.is_none(), "unexpected error: {:?}", res.error);
        assert_eq!(chunks.len(), 3);
        assert_eq!(res.variants.len(), 3);
        assert_eq!(res.variants[0].style, "Casual");
        assert_eq!(res.variants[1].style, "Natural");
        assert_eq!(res.variants[2].style, "Professional");
    }

    #[test]
    fn is_live_ignore_response_matches_ignore_and_empty_only() {
        assert!(is_live_ignore_response(LIVE_SPEECH_IGNORE_TOKEN));
        assert!(is_live_ignore_response("[IGNORE]"));
        assert!(is_live_ignore_response(" [ignore]. "));
        assert!(is_live_ignore_response("\"[IGNORE]\""));
        assert!(is_live_ignore_response("`[IGNORE]`"));
        // Empty strings must NOT be classified as explicit [IGNORE]
        assert!(!is_live_ignore_response(""));
        assert!(!is_live_ignore_response("   \n\t "));
        assert!(!is_live_ignore_response("你好"));
        assert!(!is_live_ignore_response("[注意] 解释"));
    }

    #[tokio::test]
    async fn translate_live_english_stream_cancelled_is_not_ignored() {
        let cancel = Arc::new(AtomicBool::new(true));
        let ds = make_local_translator("sk-mock", "http://127.0.0.1:9".to_string());
        let res = ds
            .translate_live_english_stream::<fn(&str)>("Hello world", None, Some(cancel))
            .await;
        assert!(!res.ignored);
        assert!(res.error.is_none());
    }

    #[tokio::test]
    async fn translate_live_english_stream_emits_chinese_immediately() {
        let sse_body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"，欢迎回来\"}}]}\n\n",
            "data: [DONE]\n\n"
        );
        let raw_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{sse_body}"
        );
        let base_url = spawn_mock_server(vec![raw_resp.into_bytes()]);
        let ds = make_local_translator("sk-mock", base_url);

        let mut chunks = Vec::new();
        let res = ds
            .translate_live_english_stream(
                "Hello, welcome back",
                Some(|chunk: &str| chunks.push(chunk.to_string())),
                None,
            )
            .await;

        assert!(res.error.is_none(), "unexpected error: {:?}", res.error);
        assert!(!res.ignored);
        assert_eq!(res.query, "Hello, welcome back");
        assert_eq!(res.translation, "你好，欢迎回来");
        assert_eq!(chunks, vec!["你好", "，欢迎回来"]);
    }

    #[tokio::test]
    async fn translate_live_english_stream_suppresses_split_ignore_token() {
        let sse_body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"[IG\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"NORE]\"}}]}\n\n",
            "data: [DONE]\n\n"
        );
        let raw_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{sse_body}"
        );
        let base_url = spawn_mock_server(vec![raw_resp.into_bytes()]);
        let ds = make_local_translator("sk-mock", base_url);

        let mut chunks = Vec::new();
        let res = ds
            .translate_live_english_stream(
                "garbled chinese noise",
                Some(|chunk: &str| chunks.push(chunk.to_string())),
                None,
            )
            .await;

        assert!(res.error.is_none(), "unexpected error: {:?}", res.error);
        assert!(res.ignored);
        assert!(res.translation.is_empty());
        assert!(chunks.is_empty(), "expected 0 emitted chunks, got {chunks:?}");
    }

    #[tokio::test]
    async fn translate_live_english_stream_flushes_bracket_prefix_once_diverged() {
        // Case 1: Leading "[" buffered, then diverges when "注意] " arrives.
        let sse_body_split = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"[\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"注意] \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"内容\"}}]}\n\n",
            "data: [DONE]\n\n"
        );
        let raw_resp_split = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{sse_body_split}"
        );
        let base_url_split = spawn_mock_server(vec![raw_resp_split.into_bytes()]);
        let ds_split = make_local_translator("sk-mock", base_url_split);

        let mut chunks_split = Vec::new();
        let res_split = ds_split
            .translate_live_english_stream(
                "Note: content",
                Some(|chunk: &str| chunks_split.push(chunk.to_string())),
                None,
            )
            .await;

        assert!(res_split.error.is_none());
        assert!(!res_split.ignored);
        assert_eq!(res_split.translation, "[注意] 内容");
        assert_eq!(chunks_split, vec!["[注意] ", "内容"]);

        // Case 2: Single chunk "[注意] " followed by "内容".
        let sse_body_direct = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"[注意] \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"内容\"}}]}\n\n",
            "data: [DONE]\n\n"
        );
        let raw_resp_direct = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{sse_body_direct}"
        );
        let base_url_direct = spawn_mock_server(vec![raw_resp_direct.into_bytes()]);
        let ds_direct = make_local_translator("sk-mock", base_url_direct);

        let mut chunks_direct = Vec::new();
        let res_direct = ds_direct
            .translate_live_english_stream(
                "Note: content",
                Some(|chunk: &str| chunks_direct.push(chunk.to_string())),
                None,
            )
            .await;

        assert!(res_direct.error.is_none());
        assert!(!res_direct.ignored);
        assert_eq!(res_direct.translation, "[注意] 内容");
        assert_eq!(chunks_direct, vec!["[注意] ", "内容"]);
    }

    #[tokio::test]
    async fn explain_sentence_stream_streams_with_translation_hint() {
        let sse_body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"【句意】别为小事纠结。\\n\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"【关键词与表达】sweat the small stuff：为琐事焦虑。\"}}]}\n\n",
            "data: [DONE]\n\n"
        );
        let raw_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{sse_body}"
        );
        let (base_url, req_rx) = spawn_mock_server_capturing_request(vec![raw_resp.into_bytes()]);
        let ds = make_local_translator("sk-mock", base_url);

        let mut chunks = Vec::new();
        let res = ds
            .explain_sentence_stream(
                "Don't sweat the small stuff.",
                Some("别为小事烦恼。"),
                Some(|chunk: &str| chunks.push(chunk.to_string())),
                None,
            )
            .await;

        assert!(res.error.is_none(), "unexpected error: {:?}", res.error);
        assert_eq!(res.query, "Don't sweat the small stuff.");
        assert_eq!(chunks.len(), 2);
        assert_eq!(
            res.explanation,
            "【句意】别为小事纠结。\n【关键词与表达】sweat the small stuff：为琐事焦虑。"
        );

        let captured_req = req_rx.recv().expect("captured HTTP request");
        assert!(captured_req.contains("English sentence: Don't sweat the small stuff."));
        assert!(captured_req.contains("Current translation: 别为小事烦恼。"));
    }
}
