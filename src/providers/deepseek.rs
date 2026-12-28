//! DeepSeek streaming translation provider built on a persistent `reqwest::Client`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde_json::Value;

use crate::lang::is_dictionary_query;
use crate::models::{DeepSeekResult, LangCode, LanguagePair};

const DEFAULT_BASE_URL: &str = "https://api.deepseek.com";
const DEFAULT_MODEL: &str = "deepseek-chat";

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

    /// Stream a translation from DeepSeek, invoking `on_chunk` for each text delta.
    pub async fn translate_stream<F>(
        &self,
        text: &str,
        pair: LanguagePair,
        mut on_chunk: Option<F>,
        cancel: Option<Arc<AtomicBool>>,
    ) -> DeepSeekResult
    where
        F: FnMut(&str) + Send,
    {
        let start = Instant::now();
        if text.trim().is_empty() || is_cancelled(&cancel) {
            return DeepSeekResult {
                query: text.to_string(),
                translation: String::new(),
                model: self.model.clone(),
                error: None,
                elapsed_ms: 0,
                is_streaming: false,
            };
        }

        if self.api_key.is_empty() {
            return DeepSeekResult {
                query: text.to_string(),
                translation: String::new(),
                model: self.model.clone(),
                error: Some(
                    "DeepSeek API key is not configured. Set DEEPSEEK_API_KEY in Settings or .env."
                        .to_string(),
                ),
                elapsed_ms: 0,
                is_streaming: false,
            };
        }

        let url = format!("{}/chat/completions", self.base_url);
        let payload = serde_json::json!({
            "model": self.model,
            "messages": [
                {"role": "system", "content": build_system_prompt(text, pair)},
                {"role": "user", "content": text},
            ],
            "stream": true,
            "temperature": 0.2,
        });

        let mut output = String::new();
        let mut error: Option<String> = None;

        let response = match self
            .client
            .post(&url)
            .header(reqwest::header::AUTHORIZATION, format!("Bearer {}", self.api_key))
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
                return DeepSeekResult {
                    query: text.to_string(),
                    translation: String::new(),
                    model: self.model.clone(),
                    error,
                    elapsed_ms: start.elapsed().as_millis() as u64,
                    is_streaming: false,
                };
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

        DeepSeekResult {
            query: text.to_string(),
            translation: output.trim().to_string(),
            model: self.model.clone(),
            error,
            elapsed_ms: start.elapsed().as_millis() as u64,
            is_streaming: false,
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

    fn read_http_request(stream: &mut std::net::TcpStream) {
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
    }

    fn spawn_mock_server(response_chunks: Vec<Vec<u8>>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock listener");
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                read_http_request(&mut stream);
                for chunk in response_chunks {
                    let _ = stream.write_all(&chunk);
                    let _ = stream.flush();
                }
            }
        });
        format!("http://{addr}")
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
}
