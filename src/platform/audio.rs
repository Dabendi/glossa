//! Lightweight Windows MCI audio player with bounded MP3 disk cache.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::Mutex;
use std::thread::{self, JoinHandle};
use std::time::SystemTime;

use sha2::{Digest, Sha256};
use uuid::Uuid;
use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::Media::Multimedia::mciSendStringW;

const AUDIO_CACHE_DIR_NAME: &str = "glossa_audio_cache";
const MAX_CACHED_MP3_FILES: usize = 40;
const MCI_ALIAS: &str = "glossa_audio";

enum AudioCommand {
    PlayBytes { url: String, bytes: Vec<u8> },
    PlayFile(PathBuf),
    Stop,
    Shutdown,
}

struct WorkerHandle {
    tx: Option<Sender<AudioCommand>>,
    join: Option<JoinHandle<()>>,
}

/// Plays pronunciation MP3 clips via Win32 MCI on a dedicated thread-affine worker.
pub struct AudioPlayer {
    cache_dir: PathBuf,
    worker: Mutex<WorkerHandle>,
}

impl AudioPlayer {
    pub fn new() -> Self {
        let cache_dir = std::env::temp_dir().join(AUDIO_CACHE_DIR_NAME);
        Self::with_cache_dir(cache_dir)
    }

    pub fn with_cache_dir(cache_dir: PathBuf) -> Self {
        let worker_dir = cache_dir.clone();
        let (tx, rx) = mpsc::channel::<AudioCommand>();
        let join = thread::Builder::new()
            .name("GlossaMciAudio".to_string())
            .spawn(move || audio_worker_loop(worker_dir, rx))
            .ok();

        Self {
            cache_dir,
            worker: Mutex::new(WorkerHandle {
                tx: join.as_ref().map(|_| tx),
                join,
            }),
        }
    }

    /// Cache `bytes` atomically under `%TEMP%/glossa_audio_cache/<sha256_16>.mp3` and play it.
    pub fn play_mp3_bytes(&self, url: &str, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if let Ok(guard) = self.worker.lock() {
            if let Some(tx) = &guard.tx {
                let _ = tx.send(AudioCommand::PlayBytes {
                    url: url.to_string(),
                    bytes: bytes.to_vec(),
                });
            }
        }
    }

    /// Play a local audio file immediately, stopping any previously playing clip.
    pub fn play_file(&self, path: &Path) {
        if let Ok(guard) = self.worker.lock() {
            if let Some(tx) = &guard.tx {
                let _ = tx.send(AudioCommand::PlayFile(path.to_path_buf()));
            }
        }
    }

    /// Stop any active MCI playback and close the alias.
    pub fn stop(&self) {
        if let Ok(guard) = self.worker.lock() {
            if let Some(tx) = &guard.tx {
                let _ = tx.send(AudioCommand::Stop);
            }
        }
    }

    /// Return the cached MP3 file path if `url` is already present and non-empty on disk.
    pub fn cached_file_for_url(&self, url: &str) -> Option<PathBuf> {
        if url.is_empty() {
            return None;
        }
        let path = self.cache_dir.join(cache_filename_for_url(url));
        match fs::metadata(&path) {
            Ok(meta) if meta.is_file() && meta.len() > 0 => Some(path),
            _ => None,
        }
    }

    /// Return the audio cache directory path.
    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }
}

impl Default for AudioPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        let join = {
            let mut guard = self.worker.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(tx) = guard.tx.take() {
                let _ = tx.send(AudioCommand::Shutdown);
            }
            guard.join.take()
        };
        if let Some(handle) = join {
            let _ = handle.join();
        }
    }
}

fn audio_worker_loop(cache_dir: PathBuf, rx: mpsc::Receiver<AudioCommand>) {
    while let Ok(cmd) = rx.recv() {
        match cmd {
            AudioCommand::PlayBytes { url, bytes } => {
                mci_close();
                if let Some(path) = write_mp3_to_cache(&cache_dir, &url, &bytes) {
                    prune_audio_cache(&cache_dir, MAX_CACHED_MP3_FILES, Some(&path));
                    mci_play_file(&path);
                }
            }
            AudioCommand::PlayFile(path) => {
                mci_close();
                mci_play_file(&path);
            }
            AudioCommand::Stop => {
                mci_close();
            }
            AudioCommand::Shutdown => {
                mci_close();
                break;
            }
        }
    }
    mci_close();
}

fn cache_filename_for_url(url: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(url.as_bytes());
    let digest = hex::encode(hasher.finalize());
    format!("{}.mp3", &digest[..16])
}

fn write_mp3_to_cache(cache_dir: &Path, url: &str, bytes: &[u8]) -> Option<PathBuf> {
    if bytes.is_empty() {
        return None;
    }
    fs::create_dir_all(cache_dir).ok()?;
    let target = cache_dir.join(cache_filename_for_url(url));

    let tmp_name = format!(
        ".tmp_{}_{}.mp3",
        std::process::id(),
        Uuid::new_v4().simple()
    );
    let tmp_path = cache_dir.join(tmp_name);
    if fs::write(&tmp_path, bytes).is_err() {
        let _ = fs::remove_file(&tmp_path);
        return None;
    }

    if fs::rename(&tmp_path, &target).is_err() {
        // On Windows `rename` fails when the target file already exists.
        let _ = fs::remove_file(&target);
        if fs::rename(&tmp_path, &target).is_err() {
            let _ = fs::remove_file(&tmp_path);
            // Fall back to direct write if target couldn't be replaced atomically.
            if fs::write(&target, bytes).is_err() {
                return None;
            }
        }
    }
    Some(target)
}

fn prune_audio_cache(cache_dir: &Path, max_files: usize, keep_path: Option<&Path>) {
    let Ok(entries) = fs::read_dir(cache_dir) else {
        return;
    };

    let mut mp3_files: Vec<(PathBuf, SystemTime)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("mp3"))
            .unwrap_or(false)
        {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if name.starts_with(".tmp_") {
                    continue;
                }
            }
            let modified = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            mp3_files.push((path, modified));
        }
    }

    if mp3_files.len() <= max_files {
        return;
    }

    mp3_files.sort_by(|a, b| b.1.cmp(&a.1));
    for (stale_path, _) in mp3_files.into_iter().skip(max_files) {
        if let Some(keep) = keep_path {
            if stale_path == keep {
                continue;
            }
        }
        let _ = fs::remove_file(stale_path);
    }
}

fn send_mci(command: &str) -> u32 {
    let wide: Vec<u16> = command.encode_utf16().chain(core::iter::once(0)).collect();
    unsafe { mciSendStringW(PCWSTR(wide.as_ptr()), None, HWND::default()) }
}

fn mci_close() {
    let _ = send_mci(&format!("close {MCI_ALIAS}"));
}

fn mci_play_file(path: &Path) {
    if !path.is_file() {
        return;
    }
    let path_str = path.to_string_lossy();
    let open_cmd = format!("open \"{path_str}\" type mpegvideo alias {MCI_ALIAS}");
    if send_mci(&open_cmd) == 0 {
        let _ = send_mci(&format!("play {MCI_ALIAS}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_filename_is_deterministic_16_hex_chars() {
        let a = cache_filename_for_url("https://dict.youdao.com/dictvoice?audio=hello&type=2");
        let b = cache_filename_for_url("https://dict.youdao.com/dictvoice?audio=hello&type=2");
        let c = cache_filename_for_url("https://dict.youdao.com/dictvoice?audio=world&type=2");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert!(a.ends_with(".mp3"));
        assert_eq!(a.len(), 20);
    }

    #[test]
    fn write_and_prune_audio_cache_limits_to_40_files() {
        let dir = std::env::temp_dir().join(format!("glossa_rs_audio_test_{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();

        let mut last_path = None;
        for i in 0..45 {
            let url = format!("https://example.test/audio/{i}");
            let saved = write_mp3_to_cache(&dir, &url, b"ID3-fake-mp3-data").unwrap();
            assert!(saved.is_file());
            last_path = Some(saved);
        }

        prune_audio_cache(&dir, MAX_CACHED_MP3_FILES, last_path.as_deref());

        let count = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("mp3"))
            .count();
        assert_eq!(count, MAX_CACHED_MP3_FILES);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn audio_player_constructs_and_drops_cleanly() {
        let dir = std::env::temp_dir().join(format!("glossa_rs_audio_drop_{}", Uuid::new_v4().simple()));
        let player = AudioPlayer::with_cache_dir(dir.clone());
        assert_eq!(player.cache_dir(), dir.as_path());
        player.stop();
        drop(player);
        let _ = fs::remove_dir_all(&dir);
    }
}
