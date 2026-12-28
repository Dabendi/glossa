//! Free Google Translate provider (`translate.googleapis.com/translate_a/single`, zero API key).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::models::{LangCode, LanguagePair, SimpleTranslateResult};

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) \
    AppleWebKit/537.36 (KHTML, like Gecko) \
    Chrome/126.0.0.0 Safari/537.36";
const GOOGLE_TRANSLATE_URL: &str = "https://translate.googleapis.com/translate_a/single";

#[inline]
fn is_cancelled(cancel: &Option<Arc<AtomicBool>>) -> bool {
    cancel
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::Relaxed))
}

fn google_lang_code(code: LangCode) -> &'static str {
    match code {
        LangCode::Zh => "zh-CN",
        LangCode::En => "en",
        LangCode::Auto => "auto",
    }
}

/// Extract concatenated translated segments from a Google `translate_a/single` JSON payload.
pub fn parse_google_response(data: &Value) -> Option<String> {
    let segments = data.as_array()?.first()?.as_array()?;
    let mut out = String::new();
    for seg in segments {
        if let Some(chunk) = seg.as_array().and_then(|arr| arr.first()).and_then(Value::as_str) {
            out.push_str(chunk);
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Free Google Translate client using `translate.googleapis.com` (no API key required).
#[derive(Clone)]
pub struct GoogleTranslator {
    client: reqwest::Client,
    endpoint_url: String,
}

impl GoogleTranslator {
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
            endpoint_url: GOOGLE_TRANSLATE_URL.to_string(),
        }
    }

    #[cfg(test)]
    fn with_endpoint(endpoint_url: impl Into<String>, timeout_secs: u64) -> Self {
        let mut s = Self::new(timeout_secs);
        s.endpoint_url = endpoint_url.into();
        s
    }

    /// Warm up DNS + TLS connection pool to Google Translate on startup.
    pub async fn prewarm(&self) {
        let _ = self
            .client
            .head(&self.endpoint_url)
            .timeout(Duration::from_secs(4))
            .send()
            .await;
    }

    /// Translate `text` using the specified language pair.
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
            engine: "Google Free".to_string(),
            ..Default::default()
        };

        if cleaned.is_empty() || is_cancelled(&cancel) {
            result.elapsed_ms = t0.elapsed().as_millis() as u64;
            return result;
        }

        let sl = google_lang_code(pair.source);
        let tl = if pair.target == LangCode::En {
            "en"
        } else {
            "zh-CN"
        };

        let url = format!(
            "{}?client=gtx&sl={}&tl={}&dt=t",
            self.endpoint_url, sl, tl
        );
        let form_body = format!("q={}", urlencoding::encode(cleaned));

        let resp = match self
            .client
            .post(&url)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded; charset=utf-8",
            )
            .body(form_body)
            .send()
            .await
        {
            Ok(r) => r,
            Err(err) => {
                if !is_cancelled(&cancel) {
                    result.error = Some(if err.is_timeout() {
                        "Google Translate timed out. Please try again.".to_string()
                    } else if err.is_connect() {
                        "Could not connect to Google Translate. Check your network or proxy."
                            .to_string()
                    } else {
                        format!("Google Translate network error: {err}")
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
                "Google Translate rate limit reached. Please wait a moment.".to_string()
            } else {
                format!("Google Translate returned HTTP {status}.")
            });
            result.elapsed_ms = t0.elapsed().as_millis() as u64;
            return result;
        }

        let data: Value = match resp.json().await {
            Ok(v) => v,
            Err(_) => {
                result.error = Some("Google Translate returned an unexpected response.".to_string());
                result.elapsed_ms = t0.elapsed().as_millis() as u64;
                return result;
            }
        };

        match parse_google_response(&data) {
            Some(translated) => result.translation = translated,
            None => {
                result.error = Some("Google Translate returned an empty translation.".to_string());
            }
        }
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
    fn parse_google_response_joins_multiline_segments() {
        let payload = serde_json::json!([
            [
                ["你好世界。\n", "Hello world.\n", null, null, 10],
                ["这是一个测试。", "This is a test.", null, null, 3]
            ],
            null,
            "en"
        ]);
        assert_eq!(
            parse_google_response(&payload).as_deref(),
            Some("你好世界。\n这是一个测试。")
        );
        assert_eq!(parse_google_response(&serde_json::json!([])), None);
    }

    #[tokio::test]
    async fn translate_uses_post_and_parses_mock_response() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = socket.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            assert!(req.starts_with("POST /translate_a/single?client=gtx&sl=en&tl=zh-CN&dt=t"));
            assert!(req.contains("q=Hello"));

            let body = r#"[[["你好","Hello",null,null,10]],null,"en"]"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(resp.as_bytes()).await.unwrap();
        });

        let client = GoogleTranslator::with_endpoint(format!("http://{addr}/translate_a/single"), 5);
        let res = client
            .translate("Hello", LanguagePair::new(LangCode::En, LangCode::Zh), None)
            .await;
        server.await.unwrap();

        assert!(res.error.is_none(), "unexpected error: {:?}", res.error);
        assert_eq!(res.translation, "你好");
        assert_eq!(res.engine, "Google Free");
    }
}
