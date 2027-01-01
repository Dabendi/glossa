//! Local Moonshine ASR model storage, status inspection, and streaming downloader.
//!
//! Models are stored outside the git workspace under `%LOCALAPPDATA%\Glossa\models\<model-id>\`
//! (falling back to `%TEMP%\glossa_models\<model-id>\`), downloaded only on demand, and loaded
//! strictly while Live Speech is actively listening.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use uuid::Uuid;

use crate::models::SpeechEngineKind;

const MODEL_FILES: [&str; 3] = ["config.json", "tokenizer.json", "model.safetensors"];
const HF_PRIMARY_BASE: &str = "https://huggingface.co";
const HF_MIRROR_BASE: &str = "https://hf-mirror.com";

/// Local disk metadata for a Moonshine model variant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalModelInfo {
    pub engine: SpeechEngineKind,
    pub repo_id: &'static str,
    pub dir_name: &'static str,
    pub approx_size_mb: u64,
    pub model_dir: PathBuf,
    pub is_ready: bool,
    pub bytes_on_disk: u64,
}

impl LocalModelInfo {
    pub fn config_path(&self) -> PathBuf {
        self.model_dir.join("config.json")
    }

    pub fn tokenizer_path(&self) -> PathBuf {
        self.model_dir.join("tokenizer.json")
    }

    pub fn weights_path(&self) -> PathBuf {
        self.model_dir.join("model.safetensors")
    }
}

/// Root directory where Glossa caches downloaded local speech models.
pub fn models_root_dir() -> PathBuf {
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        let trimmed = local_app_data.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("Glossa").join("models");
        }
    }
    if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join(".glossa").join("models");
        }
    }
    std::env::temp_dir().join("glossa_models")
}

/// Return HuggingFace repository id, local folder name, and approximate size (MB) for local models.
pub fn local_model_spec(engine: SpeechEngineKind) -> Option<(&'static str, &'static str, u64)> {
    match engine {
        SpeechEngineKind::LocalMoonshineTiny => {
            Some(("UsefulSensors/moonshine-tiny", "moonshine-tiny", 108))
        }
        SpeechEngineKind::LocalMoonshineBase => {
            Some(("UsefulSensors/moonshine-base", "moonshine-base", 247))
        }
        SpeechEngineKind::CloudOpenAi => None,
    }
}

/// Inspect whether `engine`'s local model files are fully downloaded and non-empty on disk.
pub fn inspect_local_model(engine: SpeechEngineKind) -> Option<LocalModelInfo> {
    inspect_local_model_in(engine, &models_root_dir())
}

pub fn inspect_local_model_in(engine: SpeechEngineKind, root: &Path) -> Option<LocalModelInfo> {
    let (repo_id, dir_name, approx_size_mb) = local_model_spec(engine)?;
    let model_dir = root.join(dir_name);

    let mut all_present = true;
    let mut total_bytes = 0u64;
    for filename in MODEL_FILES {
        let path = model_dir.join(filename);
        match fs::metadata(&path) {
            Ok(meta) if meta.is_file() && meta.len() > 0 => {
                total_bytes = total_bytes.saturating_add(meta.len());
            }
            _ => {
                all_present = false;
            }
        }
    }

    // Sanity check: model.safetensors must be at least 20 MB (reject truncated HTML/error pages).
    let weights_ok = fs::metadata(model_dir.join("model.safetensors"))
        .map(|m| m.is_file() && m.len() >= 20 * 1024 * 1024)
        .unwrap_or(false);

    Some(LocalModelInfo {
        engine,
        repo_id,
        dir_name,
        approx_size_mb,
        model_dir,
        is_ready: all_present && weights_ok,
        bytes_on_disk: total_bytes,
    })
}

/// Delete a downloaded local speech model directory to reclaim disk space.
pub fn delete_local_model(engine: SpeechEngineKind) -> Result<(), String> {
    let Some(info) = inspect_local_model(engine) else {
        return Ok(());
    };
    if info.model_dir.exists() {
        fs::remove_dir_all(&info.model_dir)
            .map_err(|e| format!("Failed to delete model directory: {e}"))?;
    }
    Ok(())
}

fn candidate_endpoints() -> Vec<String> {
    let mut bases = Vec::with_capacity(3);
    if let Ok(custom) = std::env::var("HF_ENDPOINT") {
        let trimmed = custom.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            bases.push(trimmed.to_string());
        }
    }
    if !bases.iter().any(|b| b == HF_PRIMARY_BASE) {
        bases.push(HF_PRIMARY_BASE.to_string());
    }
    if !bases.iter().any(|b| b == HF_MIRROR_BASE) {
        bases.push(HF_MIRROR_BASE.to_string());
    }
    bases
}

/// Download all required files (`config.json`, `tokenizer.json`, `model.safetensors`) for a local
/// Moonshine model with streaming progress callbacks and automatic mirror fallback.
pub async fn ensure_local_model_downloaded<F>(
    engine: SpeechEngineKind,
    cancel: Option<Arc<AtomicBool>>,
    mut on_progress: F,
) -> Result<LocalModelInfo, String>
where
    F: FnMut(u64, u64) + Send,
{
    let Some(info) = inspect_local_model(engine) else {
        return Err("Selected engine does not use a local model.".to_string());
    };
    if info.is_ready {
        return Ok(info);
    }

    fs::create_dir_all(&info.model_dir)
        .map_err(|e| format!("Failed to create model directory {:?}: {e}", info.model_dir))?;

    let client = reqwest::Client::builder()
        .user_agent("Glossa-RS/0.1 (Windows)")
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| format!("Failed to create HTTP client for model download: {e}"))?;

    let endpoints = candidate_endpoints();
    let approx_total = info.approx_size_mb * 1024 * 1024;
    let mut completed_bytes: u64 = 0;

    for filename in MODEL_FILES {
        if is_cancelled(&cancel) {
            return Err("Model download cancelled.".to_string());
        }
        let target = info.model_dir.join(filename);
        let min_valid_len = if filename == "model.safetensors" {
            20 * 1024 * 1024
        } else {
            64
        };
        if let Ok(meta) = fs::metadata(&target) {
            if meta.is_file() && meta.len() >= min_valid_len {
                completed_bytes = completed_bytes.saturating_add(meta.len());
                on_progress(completed_bytes, approx_total.max(completed_bytes));
                continue;
            }
        }

        let mut last_err = String::new();
        let mut downloaded_ok = false;

        for base in &endpoints {
            if is_cancelled(&cancel) {
                return Err("Model download cancelled.".to_string());
            }
            let url = format!("{base}/{}/resolve/main/{filename}", info.repo_id);
            match download_single_file(
                &client,
                &url,
                &target,
                min_valid_len,
                completed_bytes,
                approx_total,
                &cancel,
                &mut on_progress,
            )
            .await
            {
                Ok(written) => {
                    completed_bytes = completed_bytes.saturating_add(written);
                    downloaded_ok = true;
                    break;
                }
                Err(err) => {
                    last_err = err;
                    if is_cancelled(&cancel) {
                        return Err("Model download cancelled.".to_string());
                    }
                }
            }
        }

        if !downloaded_ok {
            return Err(format!("Failed to download {filename}: {last_err}"));
        }
    }

    let final_info = inspect_local_model(engine)
        .ok_or_else(|| "Model metadata missing after download.".to_string())?;
    if !final_info.is_ready {
        return Err("Downloaded model files failed integrity check.".to_string());
    }
    on_progress(final_info.bytes_on_disk, final_info.bytes_on_disk);
    Ok(final_info)
}

#[allow(clippy::too_many_arguments)]
async fn download_single_file<F>(
    client: &reqwest::Client,
    url: &str,
    target: &Path,
    min_valid_len: u64,
    base_bytes: u64,
    approx_total: u64,
    cancel: &Option<Arc<AtomicBool>>,
    on_progress: &mut F,
) -> Result<u64, String>
where
    F: FnMut(u64, u64) + Send,
{
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Network error fetching {url}: {e}"))?;

    let status = resp.status();
    if !status.is_success() {
        return Err(format!("HTTP {} from {url}", status.as_u16()));
    }

    let content_len = resp.content_length().unwrap_or(0);
    let reported_total = if content_len > 0 {
        (base_bytes + content_len).max(approx_total)
    } else {
        approx_total
    };

    let tmp_path = target.with_extension(format!("tmp_{}", Uuid::new_v4().simple()));
    let mut file = fs::File::create(&tmp_path)
        .map_err(|e| format!("Failed to create temp file {:?}: {e}", tmp_path))?;

    let mut written: u64 = 0;
    let mut last_reported: u64 = 0;
    let mut stream = resp.bytes_stream();

    while let Some(chunk_res) = stream.next().await {
        if is_cancelled(cancel) {
            drop(file);
            let _ = fs::remove_file(&tmp_path);
            return Err("Model download cancelled.".to_string());
        }
        let chunk = match chunk_res {
            Ok(c) => c,
            Err(e) => {
                drop(file);
                let _ = fs::remove_file(&tmp_path);
                return Err(format!("Download interrupted: {e}"));
            }
        };
        if let Err(e) = file.write_all(&chunk) {
            drop(file);
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("Disk write error: {e}"));
        }
        written = written.saturating_add(chunk.len() as u64);
        if written.saturating_sub(last_reported) >= 256 * 1024 {
            last_reported = written;
            on_progress(base_bytes + written, reported_total.max(base_bytes + written));
        }
    }

    let _ = file.flush();
    drop(file);

    if written < min_valid_len {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "Downloaded file too small ({written} bytes < expected {min_valid_len} bytes)."
        ));
    }

    if target.exists() {
        let _ = fs::remove_file(target);
    }
    if let Err(e) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("Failed to move downloaded file into place: {e}"));
    }

    on_progress(base_bytes + written, reported_total.max(base_bytes + written));
    Ok(written)
}

#[inline]
fn is_cancelled(cancel: &Option<Arc<AtomicBool>>) -> bool {
    cancel
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_specs_and_missing_dir_inspection() {
        let tmp = std::env::temp_dir().join(format!("glossa_models_test_{}", Uuid::new_v4().simple()));
        let info = inspect_local_model_in(SpeechEngineKind::LocalMoonshineTiny, &tmp).unwrap();
        assert_eq!(info.repo_id, "UsefulSensors/moonshine-tiny");
        assert!(!info.is_ready);
        assert_eq!(info.bytes_on_disk, 0);

        let base_info = inspect_local_model_in(SpeechEngineKind::LocalMoonshineBase, &tmp).unwrap();
        assert_eq!(base_info.repo_id, "UsefulSensors/moonshine-base");
        assert!(!base_info.is_ready);

        assert!(inspect_local_model_in(SpeechEngineKind::CloudOpenAi, &tmp).is_none());
    }
}
