//! Free Microsoft Bing Translator provider (`bing.com/translator` + `/ttranslatev3`, zero API key).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use regex::Regex;
use serde_json::Value;
use tokio::sync::Mutex;

use crate::models::{LangCode, LanguagePair, SimpleTranslateResult};

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) \
    AppleWebKit/537.36 (KHTML, like Gecko) \
    Chrome/126.0.0.0 Safari/537.36";
const BING_TRANSLATOR_URL: &str = "https://www.bing.com/translator";
const TOKEN_REFRESH_MARGIN: Duration = Duration::from_secs(60);
const MAX_TOKEN_LIFETIME: Duration = Duration::from_secs(25 * 60);

fn ig_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"IG:"([A-Za-z0-9]+)""#).expect("valid IG regex"))
}

fn iid_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"data-iid="([^"]+)""#).expect("valid IID regex"))
}

fn abuse_params_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"params_AbusePreventionHelper\s*=\s*\[(\d+)\s*,\s*"([^"]+)"(?:\s*,\s*(\d+))?"#)
            .expect("valid abuse helper regex")
    })
}

#[inline]
fn is_cancelled(cancel: &Option<Arc<AtomicBool>>) -> bool {
    cancel
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::Relaxed))
}

fn encode_form(params: &[(&str, &str)]) -> String {
    params
        .iter()
        .map(|(k, v)| format!("{}={}", urlencoding::encode(k), urlencoding::encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn bing_lang_code(code: LangCode) -> &'static str {
    match code {
        LangCode::Zh => "zh-Hans",
        LangCode::En => "en",
        LangCode::Auto => "auto-detect",
    }
}

#[derive(Debug, Clone)]
struct BingSessionToken {
    base_origin: String,
    ig: String,
    iid: String,
    key: String,
    token: String,
    cookies: String,
    expires_at: Instant,
    call_count: u32,
}

impl BingSessionToken {
    fn is_valid(&self) -> bool {
        Instant::now() + TOKEN_REFRESH_MARGIN < self.expires_at
    }
}

/// Extract `(ig, iid, key, token, lifetime_ms)` from the Bing Translator HTML page.
pub fn parse_bing_page_tokens(html: &str) -> Option<(String, String, String, String, u64)> {
    let ig = ig_re().captures(html)?.get(1)?.as_str().to_string();
    let iid = iid_re()
        .captures(html)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
        .unwrap_or_else(|| "translator.5028".to_string());
    let caps = abuse_params_re().captures(html)?;
    let key = caps.get(1)?.as_str().to_string();
    let token = caps.get(2)?.as_str().to_string();
    let lifetime_ms = caps
        .get(3)
        .and_then(|m| m.as_str().parse::<u64>().ok())
        .unwrap_or(1_800_000);
    Some((ig, iid, key, token, lifetime_ms))
}

/// Parse translated text from Bing `/ttranslatev3` JSON response.
///
/// Returns `Ok(Some(text))` on success, `Ok(None)` if empty, or `Err(should_refresh_token)` on error.
pub fn parse_bing_translate_response(data: &Value) -> Result<Option<String>, bool> {
    if let Some(arr) = data.as_array() {
        let text = arr
            .first()
            .and_then(|item| item.get("translations"))
            .and_then(Value::as_array)
            .and_then(|trs| trs.first())
            .and_then(|tr| tr.get("text"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        return Ok(text);
    }

    // Error object such as `{"statusCode": 205}` or `{"ShowCaptcha": true}`
    let needs_refresh = data
        .get("statusCode")
        .and_then(Value::as_i64)
        .is_some_and(|code| code == 205 || code == 401 || code == 403);
    Err(needs_refresh)
}

fn collect_cookies(headers: &reqwest::header::HeaderMap) -> String {
    let mut parts: Vec<String> = Vec::new();
    for val in headers.get_all(reqwest::header::SET_COOKIE) {
        if let Ok(s) = val.to_str() {
            if let Some(pair) = s.split(';').next() {
                let trimmed = pair.trim();
                if !trimmed.is_empty() {
                    parts.push(trimmed.to_string());
                }
            }
        }
    }
    parts.join("; ")
}

fn extract_origin(url: &reqwest::Url) -> String {
    let scheme = url.scheme();
    let host = url.host_str().unwrap_or("www.bing.com");
    match url.port() {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    }
}

/// Free Microsoft Bing Translator client with cached web session tokens (no API key required).
#[derive(Clone)]
pub struct BingTranslator {
    client: reqwest::Client,
    page_url: String,
    session: Arc<Mutex<Option<BingSessionToken>>>,
}

impl BingTranslator {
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
            page_url: BING_TRANSLATOR_URL.to_string(),
            session: Arc::new(Mutex::new(None)),
        }
    }

    #[cfg(test)]
    fn with_page_url(page_url: impl Into<String>, timeout_secs: u64) -> Self {
        let mut s = Self::new(timeout_secs);
        s.page_url = page_url.into();
        s
    }

    async fn fetch_fresh_session(&self) -> Result<BingSessionToken, String> {
        let resp = self
            .client
            .get(&self.page_url)
            .header(reqwest::header::ACCEPT_LANGUAGE, "en-US,en;q=0.9,zh-CN;q=0.8")
            .send()
            .await
            .map_err(|err| {
                if err.is_timeout() {
                    "Bing Translator timed out while initializing session.".to_string()
                } else if err.is_connect() {
                    "Could not connect to Bing Translator. Check your internet connection."
                        .to_string()
                } else {
                    format!("Bing Translator session error: {err}")
                }
            })?;

        if !resp.status().is_success() {
            return Err(format!(
                "Bing Translator page returned HTTP {}.",
                resp.status().as_u16()
            ));
        }

        let base_origin = extract_origin(resp.url());
        let cookies = collect_cookies(resp.headers());
        let html = resp
            .text()
            .await
            .map_err(|err| format!("Failed to read Bing Translator page: {err}"))?;

        let (ig, iid, key, token, lifetime_ms) = parse_bing_page_tokens(&html).ok_or_else(|| {
            "Could not extract Bing Translator session token. Service format may have changed."
                .to_string()
        })?;

        let ttl = Duration::from_millis(lifetime_ms).min(MAX_TOKEN_LIFETIME);
        Ok(BingSessionToken {
            base_origin,
            ig,
            iid,
            key,
            token,
            cookies,
            expires_at: Instant::now() + ttl,
            call_count: 0,
        })
    }

    async fn acquire_session(&self, force_refresh: bool) -> Result<BingSessionToken, String> {
        let mut guard = self.session.lock().await;
        if !force_refresh {
            if let Some(tok) = guard.as_mut() {
                if tok.is_valid() {
                    tok.call_count = tok.call_count.saturating_add(1).max(1);
                    return Ok(tok.clone());
                }
            }
        }

        let mut fresh = self.fetch_fresh_session().await?;
        fresh.call_count = 1;
        *guard = Some(fresh.clone());
        Ok(fresh)
    }

    async fn invalidate_session(&self) {
        let mut guard = self.session.lock().await;
        *guard = None;
    }

    /// Prewarm Bing Translator session token on startup so first translation is fast.
    pub async fn prewarm(&self) {
        let _ = self.acquire_session(false).await;
    }

    /// Translate `text` using Bing Translator.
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
            engine: "Bing Free".to_string(),
            ..Default::default()
        };

        if cleaned.is_empty() || is_cancelled(&cancel) {
            result.elapsed_ms = t0.elapsed().as_millis() as u64;
            return result;
        }

        let from_lang = bing_lang_code(pair.source);
        let to_lang = if pair.target == LangCode::En {
            "en"
        } else {
            "zh-Hans"
        };

        for attempt in 0..2 {
            if is_cancelled(&cancel) {
                break;
            }
            let session = match self.acquire_session(attempt > 0).await {
                Ok(s) => s,
                Err(msg) => {
                    result.error = Some(msg);
                    break;
                }
            };
            if is_cancelled(&cancel) {
                break;
            }

            let post_url = format!(
                "{}/ttranslatev3?isVertical=1&IG={}&IID={}.{}",
                session.base_origin, session.ig, session.iid, session.call_count
            );
            let form_body = encode_form(&[
                ("fromLang", from_lang),
                ("to", to_lang),
                ("text", cleaned),
                ("token", &session.token),
                ("key", &session.key),
            ]);

            let mut req = self
                .client
                .post(&post_url)
                .header(
                    reqwest::header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded",
                )
                .header(
                    reqwest::header::REFERER,
                    format!("{}/translator", session.base_origin),
                )
                .body(form_body);

            if !session.cookies.is_empty() {
                req = req.header(reqwest::header::COOKIE, &session.cookies);
            }

            let resp = match req.send().await {
                Ok(r) => r,
                Err(err) => {
                    if !is_cancelled(&cancel) {
                        result.error = Some(if err.is_timeout() {
                            "Bing Translator request timed out. Please try again.".to_string()
                        } else if err.is_connect() {
                            "Could not connect to Bing Translator. Check your internet connection."
                                .to_string()
                        } else {
                            format!("Bing Translator network error: {err}")
                        });
                    }
                    break;
                }
            };

            if is_cancelled(&cancel) {
                break;
            }

            let status = resp.status().as_u16();
            if status != 200 {
                if attempt == 0 && matches!(status, 401 | 403) {
                    self.invalidate_session().await;
                    continue;
                }
                result.error = Some(if status == 429 {
                    "Bing Translator rate limit reached. Please wait a moment.".to_string()
                } else {
                    format!("Bing Translator returned HTTP {status}.")
                });
                break;
            }

            let data: Value = match resp.json().await {
                Ok(v) => v,
                Err(_) => {
                    if attempt == 0 {
                        self.invalidate_session().await;
                        continue;
                    }
                    result.error =
                        Some("Bing Translator returned an unexpected response.".to_string());
                    break;
                }
            };

            match parse_bing_translate_response(&data) {
                Ok(Some(translated)) => {
                    result.translation = translated;
                    result.error = None;
                    break;
                }
                Ok(None) => {
                    result.error =
                        Some("Bing Translator returned an empty translation.".to_string());
                    break;
                }
                Err(should_refresh) => {
                    if attempt == 0 && should_refresh {
                        self.invalidate_session().await;
                        continue;
                    }
                    result.error =
                        Some("Bing Translator temporarily declined this request.".to_string());
                    break;
                }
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
    fn parse_bing_page_tokens_extracts_all_fields() {
        let html = r#"
            <script>var _G={IG:"ABC123DEF456"};</script>
            <div data-iid="translator.5028"></div>
            <script>var params_AbusePreventionHelper = [1735400000000,"tok_secret_xyz",3600000];</script>
        "#;
        let parsed = parse_bing_page_tokens(html).expect("tokens");
        assert_eq!(parsed.0, "ABC123DEF456");
        assert_eq!(parsed.1, "translator.5028");
        assert_eq!(parsed.2, "1735400000000");
        assert_eq!(parsed.3, "tok_secret_xyz");
        assert_eq!(parsed.4, 3_600_000);
    }

    #[test]
    fn parse_bing_translate_response_handles_success_and_refresh_errors() {
        let ok = serde_json::json!([{"translations": [{"text": "你好，世界。", "to": "zh-Hans"}]}]);
        assert_eq!(
            parse_bing_translate_response(&ok),
            Ok(Some("你好，世界。".to_string()))
        );

        let expired = serde_json::json!({"statusCode": 205});
        assert_eq!(parse_bing_translate_response(&expired), Err(true));
    }

    #[tokio::test]
    async fn translate_fetches_session_and_caches_token_across_calls() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            // Request 1: GET /translator
            {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                assert!(req.starts_with("GET /translator"));
                let html = r#"IG:"IGTEST99" data-iid="translator.5028" params_AbusePreventionHelper = [12345,"TOK99",3600000]"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nSet-Cookie: MUID=abc123; path=/\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    html.len(),
                    html
                );
                s.write_all(resp.as_bytes()).await.unwrap();
            }
            // Request 2: POST /ttranslatev3 (first call)
            {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                assert!(req.starts_with("POST /ttranslatev3?isVertical=1&IG=IGTEST99&IID=translator.5028.1"));
                assert!(req.contains("token=TOK99"));
                let body = r#"[{"translations":[{"text":"你好","to":"zh-Hans"}]}]"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                s.write_all(resp.as_bytes()).await.unwrap();
            }
            // Request 3: POST /ttranslatev3 (second call reuses cached token with IID .2!)
            {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                assert!(req.starts_with("POST /ttranslatev3?isVertical=1&IG=IGTEST99&IID=translator.5028.2"));
                let body = r#"[{"translations":[{"text":"Hello","to":"en"}]}]"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                s.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let client = BingTranslator::with_page_url(format!("http://{addr}/translator"), 5);
        let r1 = client
            .translate("Hello", LanguagePair::new(LangCode::En, LangCode::Zh), None)
            .await;
        let r2 = client
            .translate("你好", LanguagePair::new(LangCode::Zh, LangCode::En), None)
            .await;
        server.await.unwrap();

        assert_eq!(r1.error, None);
        assert_eq!(r1.translation, "你好");
        assert_eq!(r2.error, None);
        assert_eq!(r2.translation, "Hello");
    }
}
