//! Free MyMemory Translation provider (`api.mymemory.translated.net/get`, zero API key).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::models::{LangCode, LanguagePair, SimpleTranslateResult};

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) \
    AppleWebKit/537.36 (KHTML, like Gecko) \
    Chrome/126.0.0.0 Safari/537.36";
const MYMEMORY_URL: &str = "https://api.mymemory.translated.net/get";
/// Keep each MyMemory request comfortably under its 500-byte UTF-8 per-query limit.
const MYMEMORY_MAX_CHUNK_BYTES: usize = 420;

#[inline]
fn is_cancelled(cancel: &Option<Arc<AtomicBool>>) -> bool {
    cancel
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::Relaxed))
}

fn mymemory_lang_code(code: LangCode) -> &'static str {
    match code {
        LangCode::Zh => "zh-CN",
        LangCode::En | LangCode::Auto => "en",
    }
}

/// Split `text` into UTF-8 chunks of at most `max_bytes` bytes, preferring line and word
/// boundaries so long passages translate cleanly within MyMemory's 500-byte query limit.
pub fn split_text_for_mymemory(text: &str, max_bytes: usize) -> Vec<String> {
    let limit = max_bytes.max(32);
    if text.len() <= limit {
        return vec![text.to_string()];
    }

    let mut chunks: Vec<String> = Vec::new();
    let mut current = String::new();

    for line in text.lines() {
        let trimmed_line = line.trim();
        if trimmed_line.is_empty() {
            continue;
        }
        let sep_len = if current.is_empty() { 0 } else { 1 };
        if current.len() + sep_len + trimmed_line.len() <= limit {
            if !current.is_empty() {
                current.push('\n');
            }
            current.push_str(trimmed_line);
            continue;
        }

        if !current.is_empty() {
            chunks.push(std::mem::take(&mut current));
        }

        if trimmed_line.len() <= limit {
            current.push_str(trimmed_line);
            continue;
        }

        // Single line exceeds limit: split on whitespace or char boundaries.
        let mut piece = String::new();
        for token in trimmed_line.split_inclusive(|c: char| {
            c.is_whitespace() || matches!(c, '.' | '!' | '?' | '。' | '！' | '？' | ';' | '；')
        }) {
            if token.len() > limit {
                if !piece.is_empty() {
                    chunks.push(std::mem::take(&mut piece).trim().to_string());
                }
                let mut sub = String::new();
                for ch in token.chars() {
                    if sub.len() + ch.len_utf8() > limit && !sub.is_empty() {
                        chunks.push(std::mem::take(&mut sub));
                    }
                    sub.push(ch);
                }
                if !sub.is_empty() {
                    piece = sub;
                }
            } else if piece.len() + token.len() > limit {
                if !piece.is_empty() {
                    chunks.push(std::mem::take(&mut piece).trim().to_string());
                }
                piece.push_str(token);
            } else {
                piece.push_str(token);
            }
        }
        if !piece.trim().is_empty() {
            current = piece.trim().to_string();
        }
    }

    if !current.is_empty() {
        chunks.push(current);
    }

    if chunks.is_empty() {
        vec![text.to_string()]
    } else {
        chunks
    }
}

/// Parse translated text or friendly error from a MyMemory JSON response.
pub fn parse_mymemory_response(data: &Value) -> Result<String, String> {
    if data
        .get("quotaFinished")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Err("MyMemory free daily quota reached.".to_string());
    }

    let status_code = data
        .get("responseStatus")
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
        })
        .unwrap_or(200);

    if status_code == 429 {
        return Err("MyMemory rate limit reached. Please wait a moment.".to_string());
    }
    if status_code != 200 {
        let details = data
            .get("responseDetails")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("request failed");
        return Err(format!("MyMemory error ({status_code}): {details}"));
    }

    let raw = data
        .get("responseData")
        .and_then(|rd| rd.get("translatedText"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();

    if raw.is_empty() {
        return Err("MyMemory returned an empty translation.".to_string());
    }

    let decoded = html_escape::decode_html_entities(raw).trim().to_string();
    Ok(decoded)
}

/// Free MyMemory REST API translator (zero API key, auto-chunking for long text).
#[derive(Clone)]
pub struct MyMemoryTranslator {
    client: reqwest::Client,
    endpoint_url: String,
}

impl MyMemoryTranslator {
    pub fn new(timeout_secs: u64) -> Self {
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(Duration::from_secs(6))
            .timeout(Duration::from_secs(timeout_secs.max(1)))
            .pool_max_idle_per_host(4)
            .pool_idle_timeout(Duration::from_secs(90))
            .tcp_nodelay(true)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Self {
            client,
            endpoint_url: MYMEMORY_URL.to_string(),
        }
    }

    #[cfg(test)]
    fn with_endpoint(endpoint_url: impl Into<String>, timeout_secs: u64) -> Self {
        let mut s = Self::new(timeout_secs);
        s.endpoint_url = endpoint_url.into();
        s
    }

    /// Warm up TLS connection pool to MyMemory on startup.
    pub async fn prewarm(&self) {
        let _ = self
            .client
            .head(&self.endpoint_url)
            .timeout(Duration::from_secs(4))
            .send()
            .await;
    }

    /// Translate `text` using MyMemory, automatically splitting texts longer than 420 bytes.
    pub async fn translate(
        &self,
        text: &str,
        pair: LanguagePair,
        cancel: Option<Arc<AtomicBool>>,
    ) -> SimpleTranslateResult {
        let t0 = Instant::now();
        let cleaned = text.trim();
        let mut result = SimpleTranslateResult {
            query: cleaned.to_string(),
            engine: "MyMemory Free".to_string(),
            ..Default::default()
        };

        if cleaned.is_empty() || is_cancelled(&cancel) {
            result.elapsed_ms = t0.elapsed().as_millis() as u64;
            return result;
        }

        let from = mymemory_lang_code(pair.source);
        let to = if pair.target == LangCode::En {
            "en"
        } else {
            "zh-CN"
        };
        let langpair = format!("{from}|{to}");

        let chunks = split_text_for_mymemory(cleaned, MYMEMORY_MAX_CHUNK_BYTES);
        let mut translated_parts: Vec<String> = Vec::with_capacity(chunks.len());

        for chunk in chunks {
            if is_cancelled(&cancel) {
                result.elapsed_ms = t0.elapsed().as_millis() as u64;
                return result;
            }

            let url = format!(
                "{}?q={}&langpair={}",
                self.endpoint_url,
                urlencoding::encode(&chunk),
                urlencoding::encode(&langpair)
            );

            let resp = match self.client.get(&url).send().await {
                Ok(r) => r,
                Err(err) => {
                    if !is_cancelled(&cancel) {
                        result.error = Some(if err.is_timeout() {
                            "MyMemory request timed out. Please try again.".to_string()
                        } else if err.is_connect() {
                            "Could not connect to MyMemory. Check your internet connection."
                                .to_string()
                        } else {
                            format!("MyMemory network error: {err}")
                        });
                    }
                    result.elapsed_ms = t0.elapsed().as_millis() as u64;
                    return result;
                }
            };

            if is_cancelled(&cancel) {
                result.elapsed_ms = t0.elapsed().as_millis() as u64;
                return result;
            }

            let status = resp.status().as_u16();
            if status != 200 {
                result.error = Some(if status == 429 {
                    "MyMemory rate limit reached. Please wait a moment.".to_string()
                } else {
                    format!("MyMemory returned HTTP {status}.")
                });
                result.elapsed_ms = t0.elapsed().as_millis() as u64;
                return result;
            }

            let data: Value = match resp.json().await {
                Ok(v) => v,
                Err(_) => {
                    result.error = Some("MyMemory returned an unexpected response.".to_string());
                    result.elapsed_ms = t0.elapsed().as_millis() as u64;
                    return result;
                }
            };

            match parse_mymemory_response(&data) {
                Ok(part) => translated_parts.push(part),
                Err(err_msg) => {
                    result.error = Some(err_msg);
                    result.elapsed_ms = t0.elapsed().as_millis() as u64;
                    return result;
                }
            }
        }

        result.translation = translated_parts.join("\n");
        result.elapsed_ms = t0.elapsed().as_millis() as u64;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn split_text_for_mymemory_respects_utf8_byte_limit() {
        let short = "Hello world";
        assert_eq!(split_text_for_mymemory(short, 420), vec!["Hello world"]);

        let long_cjk = "这是一段用于测试分段逻辑的中文句子。".repeat(12);
        let chunks = split_text_for_mymemory(&long_cjk, 100);
        assert!(chunks.len() > 1);
        for c in &chunks {
            assert!(c.len() <= 100, "chunk exceeded limit: {} bytes", c.len());
        }
    }

    #[test]
    fn parse_mymemory_response_decodes_entities_and_handles_quota() {
        let ok = serde_json::json!({
            "responseData": {"translatedText": "Tom &amp; Jerry"},
            "quotaFinished": false,
            "responseStatus": 200
        });
        assert_eq!(
            parse_mymemory_response(&ok),
            Ok("Tom & Jerry".to_string())
        );

        let quota = serde_json::json!({
            "responseData": {"translatedText": ""},
            "quotaFinished": true,
            "responseStatus": 429
        });
        assert!(parse_mymemory_response(&quota).is_err());
    }

    #[tokio::test]
    async fn translate_calls_endpoint_and_returns_translation() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            assert!(req.starts_with("GET /get?q=Hello"));
            assert!(req.contains("langpair=en%7Czh-CN"));

            let body = r#"{"responseData":{"translatedText":"你好"},"quotaFinished":false,"responseStatus":200}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            s.write_all(resp.as_bytes()).await.unwrap();
        });

        let client = MyMemoryTranslator::with_endpoint(format!("http://{addr}/get"), 5);
        let res = client
            .translate("Hello", LanguagePair::new(LangCode::En, LangCode::Zh), None)
            .await;
        server.await.unwrap();

        assert_eq!(res.error, None);
        assert_eq!(res.translation, "你好");
        assert_eq!(res.engine, "MyMemory Free");
    }
}
