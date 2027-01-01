//! Optional Cloud / Custom OpenAI-compatible Speech-to-Text provider (`/audio/transcriptions`).
//!
//! Works with Groq (`whisper-large-v3-turbo`), OpenAI (`gpt-4o-mini-transcribe` / `whisper-1`),
//! SiliconFlow, or any local OpenAI-compatible Whisper server.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use reqwest::multipart::{Form, Part};
use serde_json::Value;

const DEFAULT_STT_BASE_URL: &str = "https://api.groq.com/openai/v1";
const DEFAULT_STT_MODEL: &str = "whisper-large-v3-turbo";

/// Encode 16 kHz mono `f32` PCM samples into a standard in-memory 16-bit PCM WAV file.
pub fn encode_wav_16k_mono_pcm16(samples: &[f32]) -> Vec<u8> {
    let sample_rate: u32 = 16_000;
    let num_channels: u16 = 1;
    let bits_per_sample: u16 = 16;
    let byte_rate: u32 = sample_rate * (num_channels as u32) * ((bits_per_sample / 8) as u32);
    let block_align: u16 = num_channels * (bits_per_sample / 8);
    let data_bytes: u32 = (samples.len() as u32).saturating_mul(2);
    let riff_chunk_size: u32 = 36u32.saturating_add(data_bytes);

    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_chunk_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // AudioFormat = 1 (PCM)
    out.extend_from_slice(&num_channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits_per_sample.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());

    for &s in samples {
        let clamped = s.clamp(-1.0, 1.0);
        let scaled = (clamped * 32767.0).round() as i16;
        out.extend_from_slice(&scaled.to_le_bytes());
    }
    out
}

/// Parse a Cloud STT response body (JSON or plain text), rejecting non-English language tags
/// and text that fails the English-only speech filter.
pub fn parse_cloud_stt_response(body: &str) -> String {
    let text = if let Ok(parsed) = serde_json::from_str::<Value>(body) {
        if let Some(lang) = parsed.get("language").and_then(Value::as_str) {
            let norm_lang = lang.trim().to_ascii_lowercase();
            if !norm_lang.is_empty()
                && norm_lang != "en"
                && norm_lang != "english"
                && !norm_lang.starts_with("en-")
                && !norm_lang.starts_with("en_")
            {
                return String::new();
            }
        }
        parsed
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    } else {
        body.trim().to_string()
    };

    if crate::speech::moonshine::is_valid_english_speech(&text) {
        text
    } else {
        String::new()
    }
}

/// Persistent HTTP client for OpenAI-compatible `/audio/transcriptions` endpoints.
#[derive(Clone)]
pub struct CloudSttClient {
    api_key: String,
    base_url: String,
    model: String,
    client: reqwest::Client,
}

impl CloudSttClient {
    pub fn new(api_key: String, base_url: String, model: String, timeout_secs: u64) -> Self {
        let clean_key = api_key.trim().to_string();
        let clean_base = {
            let trimmed = base_url.trim().trim_end_matches('/');
            if trimmed.is_empty() {
                DEFAULT_STT_BASE_URL.to_string()
            } else {
                trimmed.to_string()
            }
        };
        let clean_model = {
            let trimmed = model.trim();
            if trimmed.is_empty() {
                DEFAULT_STT_MODEL.to_string()
            } else {
                trimmed.to_string()
            }
        };

        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(timeout_secs.max(4)))
            .pool_max_idle_per_host(2)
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

    pub fn sanitize_error(&self, msg: &str) -> String {
        if !self.api_key.is_empty() && msg.contains(&self.api_key) {
            msg.replace(&self.api_key, "[REDACTED]")
        } else {
            msg.to_string()
        }
    }

    fn transcriptions_url(&self) -> String {
        if self.base_url.ends_with("/audio/transcriptions") {
            self.base_url.clone()
        } else {
            format!("{}/audio/transcriptions", self.base_url)
        }
    }

    /// Transcribe 16 kHz mono English audio via the configured OpenAI-compatible STT API.
    pub async fn transcribe_16k(
        &self,
        samples: &[f32],
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<String, String> {
        if samples.len() < 1_600 {
            return Ok(String::new());
        }
        if cancel
            .as_ref()
            .is_some_and(|c| c.load(Ordering::Relaxed))
        {
            return Ok(String::new());
        }

        let is_local_server = self.base_url.contains("127.0.0.1")
            || self.base_url.contains("localhost");
        if self.api_key.is_empty() && !is_local_server {
            return Err(
                "Cloud STT API key is not configured. Set STT_API_KEY in Settings or switch to Local Moonshine."
                    .to_string(),
            );
        }

        let wav = encode_wav_16k_mono_pcm16(samples);
        let file_part = Part::bytes(wav)
            .file_name("audio.wav")
            .mime_str("audio/wav")
            .map_err(|e| format!("Failed to build WAV multipart part: {e}"))?;

        // Request verbose_json for Whisper models so Groq/OpenAI include the detected "language"
        // field (used to reject non-English speech); non-Whisper models like gpt-4o-mini-transcribe
        // only support "json".
        let response_format = if self.model.to_ascii_lowercase().contains("whisper") {
            "verbose_json"
        } else {
            "json"
        };

        let form = Form::new()
            .part("file", file_part)
            .text("model", self.model.clone())
            .text("response_format", response_format)
            .text("temperature", "0");

        let mut req = self.client.post(self.transcriptions_url()).multipart(form);
        if !self.api_key.is_empty() {
            req = req.header(
                reqwest::header::AUTHORIZATION,
                format!("Bearer {}", self.api_key),
            );
        }

        let resp = req.send().await.map_err(|e| {
            if e.is_timeout() {
                "Cloud STT request timed out.".to_string()
            } else if e.is_connect() {
                "Could not connect to Cloud STT endpoint. Check URL/network.".to_string()
            } else {
                self.sanitize_error(&format!("Cloud STT network error: {e}"))
            }
        })?;

        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        if status >= 400 {
            let preview: String = body.chars().take(240).collect();
            let msg = match status {
                401 => "Cloud STT authentication failed (401). Check your STT API key.".to_string(),
                429 => "Cloud STT rate limit exceeded (429).".to_string(),
                _ => format!("Cloud STT failed (HTTP {status}): {preview}"),
            };
            return Err(self.sanitize_error(&msg));
        }

        Ok(parse_cloud_stt_response(&body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_encoder_produces_valid_riff_header_and_sample_bytes() {
        let samples = vec![0.0_f32, 0.5, -0.5, 1.0];
        let wav = encode_wav_16k_mono_pcm16(&samples);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(wav.len(), 44 + 8);
        let data_len = u32::from_le_bytes([wav[40], wav[41], wav[42], wav[43]]);
        assert_eq!(data_len, 8);
    }

    #[test]
    fn cloud_stt_redacts_api_key_from_errors() {
        let secret = "gsk_secret_123456789";
        let client = CloudSttClient::new(
            secret.to_string(),
            DEFAULT_STT_BASE_URL.to_string(),
            DEFAULT_STT_MODEL.to_string(),
            10,
        );
        let sanitized = client.sanitize_error(&format!("Bad key {secret}"));
        assert!(!sanitized.contains(secret));
        assert!(sanitized.contains("[REDACTED]"));
    }

    #[test]
    fn parse_cloud_stt_response_rejects_non_english_and_keeps_english() {
        // Non-English language tags are rejected even if text is ASCII
        assert_eq!(
            parse_cloud_stt_response(r#"{"text":"Hello there","language":"zh"}"#),
            ""
        );
        assert_eq!(
            parse_cloud_stt_response(r#"{"text":"Hello there","language":"Chinese"}"#),
            ""
        );
        assert_eq!(
            parse_cloud_stt_response(r#"{"text":"Hello there","language":"ja"}"#),
            ""
        );

        // Chinese text is rejected even without a language tag
        assert_eq!(
            parse_cloud_stt_response(r#"{"text":"大家好，欢迎回来"}"#),
            ""
        );
        assert_eq!(
            parse_cloud_stt_response(r#"{"text":"Hello 大家好"}"#),
            ""
        );

        // Known ASR silence hallucinations are rejected
        assert_eq!(
            parse_cloud_stt_response(r#"{"text":"Thank you for watching.","language":"en"}"#),
            ""
        );

        // Genuine English passes with "en", "English", or omitted language field
        assert_eq!(
            parse_cloud_stt_response(
                r#"{"text":"  Welcome back to the channel.  ","language":"en"}"#
            ),
            "Welcome back to the channel."
        );
        assert_eq!(
            parse_cloud_stt_response(
                r#"{"text":"This is real English speech.","language":"English"}"#
            ),
            "This is real English speech."
        );
        assert_eq!(
            parse_cloud_stt_response(r#"{"text":"No language field works too."}"#),
            "No language field works too."
        );
    }
}
