//! Native in-process offline Windows OCR engine backed by `Windows.Media.Ocr.OcrEngine`.

use std::fs;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use image::imageops::{resize, FilterType};
use image::RgbaImage;
use regex::Regex;
use windows::core::HSTRING;
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

use crate::models::{OcrResult, RgbaImageData};

const UPSCALE_MAX_WIDTH: u32 = 1200;
const UPSCALE_MAX_HEIGHT: u32 = 400;
const MAX_SCALED_DIMENSION: u32 = 8000;
const BORDER_PADDING_PX: u32 = 16;
const OCR_TIMEOUT: Duration = Duration::from_secs(15);

#[inline]
fn is_cjk_char(ch: char) -> bool {
    ('\u{4e00}'..='\u{9fff}').contains(&ch)
}

#[inline]
fn is_cjk_punct(ch: char) -> bool {
    matches!(
        ch,
        '\u{3000}'..='\u{303f}'
            | '\u{ff01}'..='\u{ff0f}'
            | '\u{ff1a}'..='\u{ff20}'
            | '\u{ff3b}'..='\u{ff40}'
            | '\u{ff5b}'..='\u{ff65}'
            | '\u{2014}'
            | '\u{2018}'
            | '\u{2019}'
            | '\u{201c}'
            | '\u{201d}'
            | '\u{2026}'
    )
}

#[inline]
fn is_cjk_or_punct(ch: char) -> bool {
    is_cjk_char(ch) || is_cjk_punct(ch)
}

fn clean_zh_line(line: &str) -> String {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let chars: Vec<char> = trimmed.chars().collect();
    let mut out = String::with_capacity(trimmed.len());
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        if ch == ' ' || ch == '\t' {
            let start = i;
            while i < chars.len() && (chars[i] == ' ' || chars[i] == '\t') {
                i += 1;
            }
            let prev = if start > 0 { Some(chars[start - 1]) } else { None };
            let next = if i < chars.len() { Some(chars[i]) } else { None };
            match (prev, next) {
                (Some(p), Some(n)) if is_cjk_or_punct(p) && is_cjk_or_punct(n) => {
                    // Drop spurious spaces inserted by Windows zh-Hans-CN OCR between CJK/punct.
                }
                (Some(_), Some(_)) => {
                    out.push(' ');
                }
                _ => {}
            }
        } else {
            out.push(ch);
            i += 1;
        }
    }

    out.trim().to_string()
}

fn join_zh_lines(lines: &[String]) -> String {
    let cleaned: Vec<String> = lines
        .iter()
        .map(|l| clean_zh_line(l))
        .filter(|l| !l.is_empty())
        .collect();
    if cleaned.is_empty() {
        return String::new();
    }

    let mut result = cleaned[0].clone();
    for nxt in &cleaned[1..] {
        let last_ch = result.chars().last();
        let first_ch = nxt.chars().next();
        if let (Some(l), Some(f)) = (last_ch, first_ch) {
            if is_cjk_or_punct(l) && is_cjk_or_punct(f) {
                result.push_str(nxt);
                continue;
            }
        }
        result.push(' ');
        result.push_str(nxt);
    }
    result.trim().to_string()
}

fn inline_hyphen_wrap_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"([A-Za-z])-[ \t]*\r?\n[ \t]*([A-Za-z])").unwrap())
}

fn multi_space_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[ \t]{2,}").unwrap())
}

fn ends_with_word_hyphen(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 2 && bytes[bytes.len() - 1] == b'-' && bytes[bytes.len() - 2].is_ascii_alphabetic()
}

fn starts_with_ascii_letter(s: &str) -> bool {
    s.as_bytes()
        .first()
        .map(|b| b.is_ascii_alphabetic())
        .unwrap_or(false)
}

fn join_en_lines(lines: &[String]) -> String {
    let hyphen_re = inline_hyphen_wrap_re();
    let space_re = multi_space_re();

    let mut expanded: Vec<String> = Vec::new();
    for raw in lines {
        if raw.is_empty() {
            continue;
        }
        let fixed = hyphen_re.replace_all(raw, "$1-$2");
        for part in fixed.lines() {
            let collapsed = space_re.replace_all(part.trim(), " ");
            if !collapsed.is_empty() {
                expanded.push(collapsed.into_owned());
            }
        }
    }

    if expanded.is_empty() {
        return String::new();
    }

    let mut result = expanded[0].clone();
    for nxt in &expanded[1..] {
        if ends_with_word_hyphen(&result) && starts_with_ascii_letter(nxt) {
            result.push_str(nxt);
        } else {
            result.push(' ');
            result.push_str(nxt);
        }
    }
    result.trim().to_string()
}

/// Select and clean bilingual Windows OCR output lines.
///
/// If `zh_lines` contains at least 2 CJK characters making up >= 15% of non-space characters,
/// `zh_lines` is selected and spurious inter-CJK spaces are stripped while preserving Latin
/// word spacing. Otherwise `en_lines` is selected (falling back to `zh_lines` if empty) with
/// hyphenated line wraps joined cleanly.
pub fn clean_ocr_lines(zh_lines: &[String], en_lines: &[String]) -> String {
    let zh_list: Vec<String> = zh_lines
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let en_list: Vec<String> = en_lines
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    if zh_list.is_empty() && en_list.is_empty() {
        return String::new();
    }

    let mut non_space_count: usize = 0;
    let mut cjk_count: usize = 0;
    for line in &zh_list {
        for ch in line.chars() {
            if !ch.is_whitespace() {
                non_space_count += 1;
                if is_cjk_char(ch) {
                    cjk_count += 1;
                }
            }
        }
    }

    let cjk_ratio = if non_space_count > 0 {
        cjk_count as f64 / non_space_count as f64
    } else {
        0.0
    };

    if cjk_count >= 2 && cjk_ratio >= 0.15 {
        return join_zh_lines(&zh_list);
    }

    let selected = if !en_list.is_empty() {
        &en_list
    } else {
        &zh_list
    };
    join_en_lines(selected)
}

fn sample_border_color(width: u32, height: u32, pixels: &[u8]) -> [u8; 4] {
    let coords = [
        (0u32, 0u32),
        (width - 1, 0),
        (0, height - 1),
        (width - 1, height - 1),
    ];
    let mut sum_r: u32 = 0;
    let mut sum_g: u32 = 0;
    let mut sum_b: u32 = 0;
    let mut count: u32 = 0;

    for (x, y) in coords {
        let idx = ((y as usize) * (width as usize) + (x as usize)) * 4;
        if idx + 3 < pixels.len() && pixels[idx + 3] >= 128 {
            sum_r += pixels[idx] as u32;
            sum_g += pixels[idx + 1] as u32;
            sum_b += pixels[idx + 2] as u32;
            count += 1;
        }
    }

    if count == 0 {
        [255, 255, 255, 255]
    } else {
        [
            (sum_r / count) as u8,
            (sum_g / count) as u8,
            (sum_b / count) as u8,
            255,
        ]
    }
}

fn upscale_2x_bilinear_rgba(width: u32, height: u32, src: &[u8]) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let dw = w * 2;
    let dh = h * 2;
    let mut dst = vec![0u8; dw * dh * 4];

    for y in 0..h {
        let y1 = (y + 1).min(h - 1);
        let row0 = &src[y * w * 4..(y + 1) * w * 4];
        let row1 = &src[y1 * w * 4..(y1 + 1) * w * 4];
        let out_row0_off = (y * 2) * dw * 4;
        let out_row1_off = (y * 2 + 1) * dw * 4;

        for x in 0..w {
            let x1 = (x + 1).min(w - 1);
            let i00 = x * 4;
            let i10 = x1 * 4;

            let p00 = [row0[i00], row0[i00 + 1], row0[i00 + 2], row0[i00 + 3]];
            let p10 = [row0[i10], row0[i10 + 1], row0[i10 + 2], row0[i10 + 3]];
            let p01 = [row1[i00], row1[i00 + 1], row1[i00 + 2], row1[i00 + 3]];
            let p11 = [row1[i10], row1[i10 + 1], row1[i10 + 2], row1[i10 + 3]];

            let dx0 = (x * 2) * 4;
            let dx1 = dx0 + 4;

            // (2x, 2y)
            dst[out_row0_off + dx0..out_row0_off + dx0 + 4].copy_from_slice(&p00);
            // (2x+1, 2y)
            for c in 0..4 {
                dst[out_row0_off + dx1 + c] = ((p00[c] as u16 + p10[c] as u16 + 1) >> 1) as u8;
            }
            // (2x, 2y+1)
            for c in 0..4 {
                dst[out_row1_off + dx0 + c] = ((p00[c] as u16 + p01[c] as u16 + 1) >> 1) as u8;
            }
            // (2x+1, 2y+1)
            for c in 0..4 {
                dst[out_row1_off + dx1 + c] = ((p00[c] as u16
                    + p10[c] as u16
                    + p01[c] as u16
                    + p11[c] as u16
                    + 2)
                    >> 2) as u8;
            }
        }
    }
    dst
}

/// Upscale small UI screenshots 2x smoothly (fast bilinear) and pad 16px on all sides
/// using the averaged opaque 4-corner border color.
pub fn preprocess_rgba_image(img: &RgbaImageData) -> RgbaImageData {
    if img.is_empty() {
        return RgbaImageData::new(0, 0, Vec::new());
    }

    let expected_len = (img.width as usize) * (img.height as usize) * 4;
    let src_bytes = &img.pixels[..expected_len];

    let (work_w, work_h, work_pixels) = if (img.width < UPSCALE_MAX_WIDTH
        || img.height < UPSCALE_MAX_HEIGHT)
        && (img.width.saturating_mul(2)).max(img.height.saturating_mul(2)) <= MAX_SCALED_DIMENSION
    {
        let target_w = img.width * 2;
        let target_h = img.height * 2;
        let resized = upscale_2x_bilinear_rgba(img.width, img.height, src_bytes);
        (target_w, target_h, resized)
    } else {
        (img.width, img.height, src_bytes.to_vec())
    };

    let bg = sample_border_color(work_w, work_h, &work_pixels);
    let pad = BORDER_PADDING_PX;
    let out_w = work_w + pad * 2;
    let out_h = work_h + pad * 2;
    let out_w_usize = out_w as usize;
    let work_w_usize = work_w as usize;
    let pad_usize = pad as usize;

    let mut padded = vec![0u8; (out_w as usize) * (out_h as usize) * 4];
    for px in padded.chunks_exact_mut(4) {
        px.copy_from_slice(&bg);
    }

    for y in 0..(work_h as usize) {
        let src_row = &work_pixels[y * work_w_usize * 4..(y + 1) * work_w_usize * 4];
        let dst_y = y + pad_usize;
        let dst_start = (dst_y * out_w_usize + pad_usize) * 4;
        let dst_row = &mut padded[dst_start..dst_start + work_w_usize * 4];
        for (dst_px, src_px) in dst_row.chunks_exact_mut(4).zip(src_row.chunks_exact(4)) {
            let a = src_px[3] as u16;
            if a == 255 {
                dst_px[0] = src_px[0];
                dst_px[1] = src_px[1];
                dst_px[2] = src_px[2];
                dst_px[3] = 255;
            } else if a > 0 {
                let inv = 255 - a;
                dst_px[0] = ((src_px[0] as u16 * a + bg[0] as u16 * inv) / 255) as u8;
                dst_px[1] = ((src_px[1] as u16 * a + bg[1] as u16 * inv) / 255) as u8;
                dst_px[2] = ((src_px[2] as u16 * a + bg[2] as u16 * inv) / 255) as u8;
                dst_px[3] = 255;
            }
        }
    }

    RgbaImageData::new(out_w, out_h, padded)
}

enum WorkerCommand {
    Recognize {
        image: RgbaImageData,
        reply: SyncSender<OcrResult>,
    },
    Shutdown,
}

struct WorkerState {
    tx: Option<Sender<WorkerCommand>>,
    join: Option<JoinHandle<()>>,
}

/// Thread-safe native in-process Windows OCR engine backed by a persistent MTA worker thread.
pub struct WindowsOcrEngine {
    worker: Mutex<WorkerState>,
}

impl WindowsOcrEngine {
    pub fn new() -> Self {
        // Lazily spawn the WinRT MTA worker on first recognize call to minimize idle RAM.
        Self {
            worker: Mutex::new(WorkerState {
                tx: None,
                join: None,
            }),
        }
    }

    fn ensure_worker_started(&self) -> Option<Sender<WorkerCommand>> {
        let mut guard = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tx) = &guard.tx {
            return Some(tx.clone());
        }

        let (tx, rx) = mpsc::channel::<WorkerCommand>();
        let join = thread::Builder::new()
            .name("GlossaWinRtOcrWorker".to_string())
            .spawn(move || ocr_worker_loop(rx))
            .ok()?;

        guard.tx = Some(tx.clone());
        guard.join = Some(join);
        Some(tx)
    }

    /// Recognize bilingual text from an RGBA8 image.
    pub fn recognize_rgba(&self, img: &RgbaImageData) -> OcrResult {
        if img.is_empty() {
            return OcrResult {
                error: "Empty or invalid image".to_string(),
                ..Default::default()
            };
        }

        let processed = preprocess_rgba_image(img);
        let Some(tx) = self.ensure_worker_started() else {
            return OcrResult {
                error: "Failed to start Windows OCR worker thread".to_string(),
                ..Default::default()
            };
        };

        let (reply_tx, reply_rx) = mpsc::sync_channel::<OcrResult>(1);
        if tx
            .send(WorkerCommand::Recognize {
                image: processed,
                reply: reply_tx,
            })
            .is_err()
        {
            // Worker exited unexpectedly; clear handle and retry once.
            {
                let mut guard = self.worker.lock().unwrap_or_else(|e| e.into_inner());
                guard.tx = None;
                if let Some(h) = guard.join.take() {
                    let _ = h.join();
                }
            }
            let Some(tx_retry) = self.ensure_worker_started() else {
                return OcrResult {
                    error: "OCR worker failed to restart".to_string(),
                    ..Default::default()
                };
            };
            let (retry_tx, retry_rx) = mpsc::sync_channel::<OcrResult>(1);
            if tx_retry
                .send(WorkerCommand::Recognize {
                    image: preprocess_rgba_image(img),
                    reply: retry_tx,
                })
                .is_err()
            {
                return OcrResult {
                    error: "OCR worker failed to accept request".to_string(),
                    ..Default::default()
                };
            }
            return match retry_rx.recv_timeout(OCR_TIMEOUT) {
                Ok(res) => res,
                Err(_) => OcrResult {
                    error: "OCR worker timed out".to_string(),
                    ..Default::default()
                },
            };
        }

        match reply_rx.recv_timeout(OCR_TIMEOUT) {
            Ok(res) => res,
            Err(_) => OcrResult {
                error: "OCR worker timed out".to_string(),
                ..Default::default()
            },
        }
    }

    /// Decode PNG/BMP image bytes in memory and run native Windows OCR.
    pub fn recognize_png_bytes(&self, bytes: &[u8]) -> OcrResult {
        if bytes.is_empty() {
            return OcrResult {
                error: "Empty or invalid image".to_string(),
                ..Default::default()
            };
        }

        let decoded = match image::load_from_memory(bytes) {
            Ok(img) => img.to_rgba8(),
            Err(err) => {
                return OcrResult {
                    error: format!("Failed to decode image bytes: {err}"),
                    ..Default::default()
                };
            }
        };
        let (w, h) = decoded.dimensions();
        if w == 0 || h == 0 {
            return OcrResult {
                error: "Empty or invalid image".to_string(),
                ..Default::default()
            };
        }
        let rgba = RgbaImageData::new(w, h, decoded.into_raw());
        self.recognize_rgba(&rgba)
    }

    /// Read an image file from disk and run native Windows OCR.
    pub fn recognize_path(&self, path: &Path) -> OcrResult {
        if path.as_os_str().is_empty() || !path.is_file() {
            return OcrResult {
                error: "Image file not found".to_string(),
                ..Default::default()
            };
        }
        match fs::read(path) {
            Ok(bytes) => self.recognize_png_bytes(&bytes),
            Err(err) => OcrResult {
                error: format!("Failed to read image file: {err}"),
                ..Default::default()
            },
        }
    }

    /// Shut down the persistent OCR worker thread cleanly.
    pub fn close(&self) {
        let join = {
            let mut guard = self.worker.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(tx) = guard.tx.take() {
                let _ = tx.send(WorkerCommand::Shutdown);
            }
            guard.join.take()
        };
        if let Some(handle) = join {
            let _ = handle.join();
        }
    }
}

impl Default for WindowsOcrEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for WindowsOcrEngine {
    fn drop(&mut self) {
        self.close();
    }
}

struct ComMtaGuard(bool);

impl ComMtaGuard {
    fn init() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self(hr.is_ok())
    }
}

impl Drop for ComMtaGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn try_create_ocr_engine(tag: &str) -> Option<OcrEngine> {
    let lang = Language::CreateLanguage(&HSTRING::from(tag)).ok()?;
    if OcrEngine::IsLanguageSupported(&lang).ok()? {
        OcrEngine::TryCreateFromLanguage(&lang).ok()
    } else {
        None
    }
}

fn init_bilingual_engines() -> (Option<OcrEngine>, Option<OcrEngine>) {
    let mut zh_engine = try_create_ocr_engine("zh-Hans-CN");
    let mut en_engine = try_create_ocr_engine("en-US");

    if zh_engine.is_none() || en_engine.is_none() {
        if let Ok(langs) = OcrEngine::AvailableRecognizerLanguages() {
            let count = langs.Size().unwrap_or(0);
            for i in 0..count {
                let Ok(lang) = langs.GetAt(i) else {
                    continue;
                };
                let tag = lang
                    .LanguageTag()
                    .map(|h| h.to_string_lossy().to_ascii_lowercase())
                    .unwrap_or_default();

                if zh_engine.is_none() && tag.starts_with("zh") {
                    if let Ok(eng) = OcrEngine::TryCreateFromLanguage(&lang) {
                        zh_engine = Some(eng);
                    }
                } else if en_engine.is_none() && tag.starts_with("en") {
                    if let Ok(eng) = OcrEngine::TryCreateFromLanguage(&lang) {
                        en_engine = Some(eng);
                    }
                }

                if zh_engine.is_some() && en_engine.is_some() {
                    break;
                }
            }
        }
    }

    if zh_engine.is_none() || en_engine.is_none() {
        if let Ok(fallback) = OcrEngine::TryCreateFromUserProfileLanguages() {
            let tag = fallback
                .RecognizerLanguage()
                .and_then(|l| l.LanguageTag())
                .map(|h| h.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();

            if zh_engine.is_none() && tag.starts_with("zh") {
                zh_engine = Some(fallback);
            } else if en_engine.is_none() && !tag.starts_with("zh") {
                en_engine = Some(fallback);
            } else if zh_engine.is_none() && en_engine.is_none() {
                en_engine = Some(fallback);
            }
        }
    }

    (zh_engine, en_engine)
}

fn clamp_to_ocr_max_dimension(img: RgbaImageData) -> RgbaImageData {
    let max_dim = OcrEngine::MaxImageDimension().unwrap_or(2600).max(256);
    if img.width <= max_dim && img.height <= max_dim {
        return img;
    }
    let scale = (max_dim as f64 / img.width as f64).min(max_dim as f64 / img.height as f64);
    let new_w = ((img.width as f64 * scale).floor() as u32).max(1);
    let new_h = ((img.height as f64 * scale).floor() as u32).max(1);
    if let Some(buf) = RgbaImage::from_raw(img.width, img.height, img.pixels.clone()) {
        let resized = resize(&buf, new_w, new_h, FilterType::Triangle);
        RgbaImageData::new(new_w, new_h, resized.into_raw())
    } else {
        img
    }
}

fn recognize_with_engine(engine: &OcrEngine, bitmap: &SoftwareBitmap) -> windows::core::Result<Vec<String>> {
    let res = engine.RecognizeAsync(bitmap)?.get()?;
    let lines = res.Lines()?;
    let count = lines.Size()?;
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        if let Ok(line) = lines.GetAt(i) {
            if let Ok(text) = line.Text() {
                out.push(text.to_string_lossy());
            }
        }
    }
    Ok(out)
}

fn run_winrt_ocr(
    zh_engine: Option<&OcrEngine>,
    en_engine: Option<&OcrEngine>,
    img: RgbaImageData,
) -> OcrResult {
    if zh_engine.is_none() && en_engine.is_none() {
        return OcrResult {
            error: "No Windows OCR language pack available".to_string(),
            ..Default::default()
        };
    }

    let img = clamp_to_ocr_max_dimension(img);
    let mut bgra = Vec::with_capacity(img.pixels.len());
    for px in img.pixels.chunks_exact(4) {
        bgra.push(px[2]); // B
        bgra.push(px[1]); // G
        bgra.push(px[0]); // R
        bgra.push(255); // A (opaque)
    }

    let bitmap = (|| -> windows::core::Result<SoftwareBitmap> {
        let writer = DataWriter::new()?;
        writer.WriteBytes(&bgra)?;
        let buffer = writer.DetachBuffer()?;
        SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
            &buffer,
            BitmapPixelFormat::Bgra8,
            img.width as i32,
            img.height as i32,
            BitmapAlphaMode::Premultiplied,
        )
    })();

    let bitmap = match bitmap {
        Ok(b) => b,
        Err(err) => {
            return OcrResult {
                error: format!("Failed to construct WinRT SoftwareBitmap: {err}"),
                ..Default::default()
            };
        }
    };

    let mut zh_lines = Vec::new();
    let mut en_lines = Vec::new();
    let mut err_msg = String::new();

    if let Some(eng) = zh_engine {
        match recognize_with_engine(eng, &bitmap) {
            Ok(lines) => zh_lines = lines,
            Err(err) => err_msg = err.to_string(),
        }
    }
    if let Some(eng) = en_engine {
        match recognize_with_engine(eng, &bitmap) {
            Ok(lines) => en_lines = lines,
            Err(err) => {
                if err_msg.is_empty() {
                    err_msg = err.to_string();
                }
            }
        }
    }

    let _ = bitmap.Close();

    let text = clean_ocr_lines(&zh_lines, &en_lines);
    let error = if text.is_empty() {
        err_msg
    } else {
        String::new()
    };
    OcrResult {
        zh_lines,
        en_lines,
        text,
        error,
    }
}

fn ocr_worker_loop(rx: Receiver<WorkerCommand>) {
    let _com = ComMtaGuard::init();
    let (zh_engine, en_engine) = init_bilingual_engines();

    while let Ok(cmd) = rx.recv() {
        match cmd {
            WorkerCommand::Recognize { image, reply } => {
                let result = run_winrt_ocr(zh_engine.as_ref(), en_engine.as_ref(), image);
                let _ = reply.send(result);
            }
            WorkerCommand::Shutdown => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    #[test]
    fn clean_ocr_lines_cjk_space_removal() {
        assert_eq!(
            clean_ocr_lines(&s(&["找 到 原 因 了"]), &s(&["zhao dao"])),
            "找到原因了"
        );
        assert_eq!(
            clean_ocr_lines(&s(&["轻 量 快 速 的 桌 面 翻 译 软 件"]), &[]),
            "轻量快速的桌面翻译软件"
        );
    }

    #[test]
    fn clean_ocr_lines_mixed_cjk_and_latin_preserves_latin_spacing() {
        assert_eq!(
            clean_ocr_lines(&s(&["启 动 pythonw.exe 进 程"]), &s(&["pythonw.exe"])),
            "启动 pythonw.exe 进程"
        );
        assert_eq!(
            clean_ocr_lines(&s(&["shell 命 令"]), &s(&["shell"])),
            "shell 命令"
        );
        assert_eq!(
            clean_ocr_lines(&s(&["找 到 原 因 了 ， 很 好 ！"]), &[]),
            "找到原因了，很好！"
        );
    }

    #[test]
    fn clean_ocr_lines_english_hyphen_wrap_and_newlines() {
        assert_eq!(
            clean_ocr_lines(&[], &s(&["This is a one-", "shot example."])),
            "This is a one-shot example."
        );
        assert_eq!(clean_ocr_lines(&[], &s(&["one-\nshot"])), "one-shot");
        assert_eq!(clean_ocr_lines(&[], &s(&["one-\r\nshot"])), "one-shot");
        assert_eq!(
            clean_ocr_lines(
                &s(&["Lightweight and fast"]),
                &s(&["Lightweight and fast", "Windows desktop translator"])
            ),
            "Lightweight and fast Windows desktop translator"
        );
    }

    #[test]
    fn clean_ocr_lines_fallback_and_empty() {
        assert_eq!(
            clean_ocr_lines(&s(&["Fallback English text"]), &[]),
            "Fallback English text"
        );
        assert_eq!(clean_ocr_lines(&[], &[]), "");
        assert_eq!(clean_ocr_lines(&s(&["   ", ""]), &s(&["\t"])), "");
    }

    #[test]
    fn preprocess_rgba_image_upscales_small_and_pads_16px() {
        // 100x50 (< 1200x400) -> 200x100 + 32px padding = 232x132
        let mut pixels = Vec::with_capacity(100 * 50 * 4);
        for _ in 0..(100 * 50) {
            pixels.extend_from_slice(&[240, 244, 248, 255]);
        }
        let img = RgbaImageData::new(100, 50, pixels);
        let processed = preprocess_rgba_image(&img);
        assert_eq!(processed.width, 232);
        assert_eq!(processed.height, 132);
        // Top-left border pixel matches sampled corner color.
        assert_eq!(&processed.pixels[0..4], &[240, 244, 248, 255]);

        // Large image (1300x500) should NOT be upscaled, only padded (+32px).
        let large = RgbaImageData::new(1300, 500, vec![255u8; 1300 * 500 * 4]);
        let processed_large = preprocess_rgba_image(&large);
        assert_eq!(processed_large.width, 1332);
        assert_eq!(processed_large.height, 532);
    }

    #[test]
    fn windows_ocr_engine_handles_empty_and_invalid_inputs() {
        let engine = WindowsOcrEngine::new();

        let empty_rgba = RgbaImageData::new(0, 0, Vec::new());
        let r1 = engine.recognize_rgba(&empty_rgba);
        assert!(r1.text.is_empty());
        assert!(!r1.error.is_empty());

        let r2 = engine.recognize_png_bytes(b"");
        assert!(r2.text.is_empty());
        assert!(!r2.error.is_empty());

        let r3 = engine.recognize_png_bytes(b"not-a-valid-png");
        assert!(r3.text.is_empty());
        assert!(!r3.error.is_empty());

        let missing = std::env::temp_dir().join("does_not_exist_glossa_rs.png");
        let r4 = engine.recognize_path(&missing);
        assert!(r4.text.is_empty());
        assert!(!r4.error.is_empty());

        engine.close();
    }
}
