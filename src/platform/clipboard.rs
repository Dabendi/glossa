//! Win32 clipboard text & DIB image access, safe Ctrl+C selection capture, and image fingerprinting.

use core::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_C, VK_D, VK_LCONTROL, VK_LMENU,
    VK_LSHIFT, VK_LWIN, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN,
};

use crate::models::RgbaImageData;

const CF_TEXT: u32 = 1;
const CF_BITMAP: u32 = 2;
const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const CF_DIBV5: u32 = 17;

const DIB_BI_RGB: u32 = 0;
const DIB_BI_BITFIELDS: u32 = 3;

const MIN_IMAGE_DIM: u32 = 8;
const MAX_IMAGE_DIM: u32 = 32_768;

const FULL_HASH_THRESHOLD_BYTES: usize = 65_536;
const EDGE_SAMPLE_BYTES: usize = 16_384;
const MID_SAMPLE_COUNT: usize = 32;
const MID_SAMPLE_CHUNK_BYTES: usize = 1_024;

static CAPTURE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static CAPTURING: AtomicBool = AtomicBool::new(false);
static CF_EXCLUDE_HISTORY: OnceLock<u32> = OnceLock::new();
static CF_CAN_INCLUDE_HISTORY: OnceLock<u32> = OnceLock::new();

fn capture_lock() -> &'static Mutex<()> {
    CAPTURE_LOCK.get_or_init(|| Mutex::new(()))
}

fn register_format(name: &str) -> u32 {
    let wide: Vec<u16> = name.encode_utf16().chain(core::iter::once(0)).collect();
    unsafe { RegisterClipboardFormatW(PCWSTR(wide.as_ptr())) }
}

fn cf_exclude_history() -> u32 {
    *CF_EXCLUDE_HISTORY
        .get_or_init(|| register_format("ExcludeClipboardContentFromMonitorProcessing"))
}

fn cf_can_include_history() -> u32 {
    *CF_CAN_INCLUDE_HISTORY.get_or_init(|| register_format("CanIncludeInClipboardHistory"))
}

struct CapturingGuard;

impl CapturingGuard {
    fn enter() -> Self {
        CAPTURING.store(true, Ordering::SeqCst);
        Self
    }
}

impl Drop for CapturingGuard {
    fn drop(&mut self) {
        CAPTURING.store(false, Ordering::SeqCst);
    }
}

struct ClipboardGuard;

impl ClipboardGuard {
    fn open(retries: usize, retry_delay_ms: u64) -> Option<Self> {
        let attempts = retries.max(1);
        let delay = Duration::from_millis(retry_delay_ms);
        for idx in 0..attempts {
            if unsafe { OpenClipboard(HWND::default()) }.is_ok() {
                return Some(Self);
            }
            if idx + 1 < attempts && retry_delay_ms > 0 {
                thread::sleep(delay);
            }
        }
        None
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

struct GlobalLockGuard(HGLOBAL);

impl Drop for GlobalLockGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = GlobalUnlock(self.0);
        }
    }
}

/// Return `true` while `capture_selected_text` is actively using the clipboard.
pub fn is_capturing() -> bool {
    CAPTURING.load(Ordering::SeqCst)
}

/// Return the current Windows clipboard sequence number.
pub fn get_clipboard_sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

/// Return `true` if the Windows clipboard contains an image or file-drop payload (e.g. WeChat image copy).
fn has_clipboard_image_or_file() -> bool {
    unsafe {
        IsClipboardFormatAvailable(CF_DIB).is_ok()
            || IsClipboardFormatAvailable(CF_DIBV5).is_ok()
            || IsClipboardFormatAvailable(CF_BITMAP).is_ok()
            || IsClipboardFormatAvailable(CF_HDROP).is_ok()
    }
}

/// Return `true` if the Windows clipboard currently contains a DIB or DIBV5 image.
pub fn has_clipboard_image() -> bool {
    unsafe {
        IsClipboardFormatAvailable(CF_DIB).is_ok() || IsClipboardFormatAvailable(CF_DIBV5).is_ok()
    }
}

/// Lock-free check whether the Windows clipboard contains text formats.
pub fn has_clipboard_text() -> bool {
    unsafe {
        IsClipboardFormatAvailable(CF_UNICODETEXT).is_ok()
            || IsClipboardFormatAvailable(CF_TEXT).is_ok()
    }
}

/// Read `CF_UNICODETEXT` from the Windows clipboard, returning `None` if unavailable.
pub fn get_clipboard_text(retries: usize, retry_delay_ms: u64) -> Option<String> {
    let _clip = ClipboardGuard::open(retries, retry_delay_ms)?;
    unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT).is_err() {
            return None;
        }
        let handle = GetClipboardData(CF_UNICODETEXT).ok()?;
        if handle.is_invalid() {
            return None;
        }
        let hglobal = HGLOBAL(handle.0);
        let ptr = GlobalLock(hglobal);
        if ptr.is_null() {
            return None;
        }
        let _unlock = GlobalLockGuard(hglobal);
        let size_bytes = GlobalSize(hglobal);
        if size_bytes < 2 {
            return None;
        }
        let units = core::slice::from_raw_parts(ptr as *const u16, size_bytes / 2);
        let end = units.iter().position(|&c| c == 0).unwrap_or(units.len());
        Some(String::from_utf16_lossy(&units[..end]))
    }
}

unsafe fn set_dword_clipboard_format(fmt: u32, value: u32) {
    if fmt == 0 {
        return;
    }
    let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, 4) else {
        return;
    };
    let ptr = GlobalLock(hmem);
    if ptr.is_null() {
        let _ = GlobalFree(hmem);
        return;
    }
    let bytes = value.to_ne_bytes();
    core::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, 4);
    let _ = GlobalUnlock(hmem);
    if SetClipboardData(fmt, HANDLE(hmem.0)).is_err() {
        let _ = GlobalFree(hmem);
    }
}

/// Write `text` as `CF_UNICODETEXT` to the Windows clipboard.
///
/// When `exclude_from_history` is `true`, sets Windows Clipboard History exclusion formats
/// (`ExcludeClipboardContentFromMonitorProcessing` and `CanIncludeInClipboardHistory` = 0).
pub fn set_clipboard_text(
    text: &str,
    retries: usize,
    retry_delay_ms: u64,
    exclude_from_history: bool,
) -> bool {
    let encoded: Vec<u16> = text.encode_utf16().chain(core::iter::once(0)).collect();
    let byte_len = encoded.len() * 2;

    let Some(_clip) = ClipboardGuard::open(retries, retry_delay_ms) else {
        return false;
    };

    unsafe {
        if EmptyClipboard().is_err() {
            return false;
        }
        let Ok(hglobal) = GlobalAlloc(GMEM_MOVEABLE, byte_len) else {
            return false;
        };
        let ptr = GlobalLock(hglobal);
        if ptr.is_null() {
            let _ = GlobalFree(hglobal);
            return false;
        }
        core::ptr::copy_nonoverlapping(encoded.as_ptr() as *const u8, ptr as *mut u8, byte_len);
        let _ = GlobalUnlock(hglobal);

        if SetClipboardData(CF_UNICODETEXT, HANDLE(hglobal.0)).is_err() {
            let _ = GlobalFree(hglobal);
            return false;
        }

        if exclude_from_history {
            set_dword_clipboard_format(cf_exclude_history(), 0);
            set_dword_clipboard_format(cf_can_include_history(), 0);
        }
        true
    }
}

fn is_extended_vk(vk: VIRTUAL_KEY) -> bool {
    matches!(vk, VK_RMENU | VK_RCONTROL | VK_LWIN | VK_RWIN)
}

fn make_key_input(vk: VIRTUAL_KEY, key_up: bool) -> INPUT {
    let mut flags = if key_up {
        KEYEVENTF_KEYUP
    } else {
        KEYBD_EVENT_FLAGS(0)
    };
    if is_extended_vk(vk) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send_inputs(inputs: &[INPUT]) -> u32 {
    if inputs.is_empty() {
        return 0;
    }
    unsafe { SendInput(inputs, core::mem::size_of::<INPUT>() as i32) }
}

/// Synthesize `Ctrl+C` via `SendInput`, releasing conflicting held modifier keys first.
pub fn send_ctrl_c(release_modifiers: bool) {
    let keys_to_check: &[VIRTUAL_KEY] = if release_modifiers {
        &[
            VK_D, VK_LMENU, VK_RMENU, VK_LSHIFT, VK_RSHIFT, VK_LWIN, VK_RWIN,
        ]
    } else {
        &[VK_LMENU, VK_RMENU, VK_LSHIFT, VK_RSHIFT, VK_LWIN, VK_RWIN]
    };

    let mut releases = Vec::new();
    for &vk in keys_to_check {
        let state = unsafe { GetAsyncKeyState(vk.0 as i32) };
        if (state as u16) & 0x8000 != 0 {
            releases.push(make_key_input(vk, true));
        }
    }
    if !releases.is_empty() {
        send_inputs(&releases);
        thread::sleep(Duration::from_millis(15));
    }

    let sequence = [
        make_key_input(VK_LCONTROL, false),
        make_key_input(VK_C, false),
        make_key_input(VK_C, true),
        make_key_input(VK_LCONTROL, true),
    ];
    send_inputs(&sequence);
}

#[inline]
pub(crate) fn should_abort_capture_for_image(has_image: bool, has_text: bool) -> bool {
    has_image && !has_text
}

#[inline]
pub(crate) fn should_revert_accidental_image_copy(
    had_image_before: bool,
    is_hotkey_capture: bool,
    has_image_now: bool,
    has_text_now: bool,
) -> bool {
    !had_image_before && !is_hotkey_capture && has_image_now && !has_text_now
}

#[inline]
pub(crate) fn should_restore_previous_text(
    has_prev_text: bool,
    captured_text: bool,
    has_image_now: bool,
) -> bool {
    has_prev_text && captured_text && !has_image_now
}

fn clear_clipboard_silent(retries: usize, delay_ms: u64) {
    for _ in 0..retries.max(1) {
        if unsafe { OpenClipboard(HWND::default()) }.is_ok() {
            let _ = unsafe { EmptyClipboard() };
            let _ = unsafe { CloseClipboard() };
            return;
        }
        thread::sleep(Duration::from_millis(delay_ms));
    }
}

/// Capture currently selected text via `Ctrl+C` while preserving prior clipboard text
/// and never clobbering clipboard images (e.g. screenshots from Snipaste / Win+Shift+S).
pub fn capture_selected_text(
    release_modifiers: bool,
    wait_ms: u64,
    max_length: usize,
) -> Option<String> {
    let _lock = capture_lock().lock().unwrap_or_else(|e| e.into_inner());
    let _flag = CapturingGuard::enter();

    let seq_before = get_clipboard_sequence();
    let had_image_before = has_clipboard_image() && !has_clipboard_text();
    let prev_text = if !had_image_before
        && unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT).is_ok() }
    {
        get_clipboard_text(5, 15)
    } else {
        None
    };

    send_ctrl_c(release_modifiers);

    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    let mut changed = false;
    while Instant::now() < deadline {
        if get_clipboard_sequence() != seq_before {
            changed = true;
            break;
        }
        thread::sleep(Duration::from_millis(8));
    }
    if !changed && get_clipboard_sequence() != seq_before {
        changed = true;
    }

    if !changed {
        return None;
    }

    let has_image_now = has_clipboard_image_or_file();
    let has_text_now = has_clipboard_text();

    // If our own hover-selection Ctrl+C accidentally copied an image (e.g. from an image viewer
    // like WeChat Image Preview) when there was NO image on the clipboard beforehand, revert it
    // immediately so the user's clipboard is never polluted.
    if should_revert_accidental_image_copy(
        had_image_before,
        release_modifiers,
        has_image_now,
        has_text_now,
    ) {
        if let Some(prev) = prev_text {
            set_clipboard_text(&prev, 5, 15, true);
        } else {
            clear_clipboard_silent(5, 15);
        }
        return None;
    }

    // Abort immediately if a pre-existing or screenshot image is on the clipboard.
    if should_abort_capture_for_image(has_image_now, has_text_now) {
        return None;
    }

    let captured = get_clipboard_text(5, 15);

    // Only restore previous text if we genuinely captured text and no image is present.
    if should_restore_previous_text(
        prev_text.is_some(),
        captured.is_some(),
        has_clipboard_image(),
    ) {
        if let Some(prev) = prev_text {
            thread::sleep(Duration::from_millis(5));
            if !has_clipboard_image() {
                set_clipboard_text(&prev, 5, 15, true);
            }
        }
    }

    let captured = captured?;
    let trimmed = captured.trim();
    if trimmed.is_empty() {
        return None;
    }

    if max_length > 0 && trimmed.chars().count() > max_length {
        Some(trimmed.chars().take(max_length).collect())
    } else {
        Some(trimmed.to_string())
    }
}

#[inline]
fn read_u16_le(buf: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([buf[offset], buf[offset + 1]])
}

#[inline]
fn read_u32_le(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}

#[inline]
fn read_i32_le(buf: &[u8], offset: usize) -> i32 {
    i32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}

#[inline]
fn extract_masked_channel(pixel: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let max_val = mask >> shift;
    let val = (pixel & mask) >> shift;
    if max_val == 255 {
        val as u8
    } else if max_val > 0 {
        ((val as u64 * 255 + (max_val as u64 / 2)) / max_val as u64) as u8
    } else {
        0
    }
}

/// Decode raw Win32 `CF_DIB` / `CF_DIBV5` bytes into `RgbaImageData`.
///
/// Supports 24-bit and 32-bit `BI_RGB` and 32-bit `BI_BITFIELDS`, both bottom-up and top-down.
/// Returns `None` if the header is malformed or dimensions are smaller than 8x8.
pub(crate) fn decode_dib_to_rgba(dib: &[u8]) -> Option<RgbaImageData> {
    if dib.len() < 40 {
        return None;
    }

    let bi_size = read_u32_le(dib, 0) as usize;
    if bi_size < 40 || bi_size > dib.len() {
        return None;
    }

    let bi_width = read_i32_le(dib, 4);
    let bi_height = read_i32_le(dib, 8);
    let bi_bit_count = read_u16_le(dib, 14);
    let bi_compression = read_u32_le(dib, 16);
    let bi_clr_used = read_u32_le(dib, 32) as usize;

    if bi_width <= 0 || bi_height == 0 {
        return None;
    }

    let width = bi_width as u32;
    let top_down = bi_height < 0;
    let height = bi_height.unsigned_abs();

    if width < MIN_IMAGE_DIM
        || height < MIN_IMAGE_DIM
        || width > MAX_IMAGE_DIM
        || height > MAX_IMAGE_DIM
    {
        return None;
    }

    let w_usize = width as usize;
    let h_usize = height as usize;
    let color_table_bytes = bi_clr_used.checked_mul(4)?;
    let out_len = w_usize.checked_mul(h_usize)?.checked_mul(4)?;

    match (bi_bit_count, bi_compression) {
        (24, DIB_BI_RGB) => {
            let pixel_offset = bi_size.checked_add(color_table_bytes)?;
            let src_stride = w_usize.checked_mul(3)?.checked_add(3)? & !3;
            let required = pixel_offset.checked_add(src_stride.checked_mul(h_usize)?)?;
            if required > dib.len() {
                return None;
            }

            let mut pixels = vec![0u8; out_len];
            for y in 0..h_usize {
                let src_y = if top_down { y } else { h_usize - 1 - y };
                let src_row = &dib[pixel_offset + src_y * src_stride..];
                let dst_row = &mut pixels[y * w_usize * 4..(y + 1) * w_usize * 4];
                for x in 0..w_usize {
                    let s = x * 3;
                    let d = x * 4;
                    dst_row[d] = src_row[s + 2];
                    dst_row[d + 1] = src_row[s + 1];
                    dst_row[d + 2] = src_row[s];
                    dst_row[d + 3] = 255;
                }
            }
            Some(RgbaImageData::new(width, height, pixels))
        }
        (32, DIB_BI_RGB) => {
            let pixel_offset = bi_size.checked_add(color_table_bytes)?;
            let src_stride = w_usize.checked_mul(4)?;
            let required = pixel_offset.checked_add(src_stride.checked_mul(h_usize)?)?;
            if required > dib.len() {
                return None;
            }

            let mut pixels = vec![0u8; out_len];
            let mut any_nonzero_alpha = false;
            for y in 0..h_usize {
                let src_y = if top_down { y } else { h_usize - 1 - y };
                let src_row = &dib[pixel_offset + src_y * src_stride..];
                let dst_row = &mut pixels[y * w_usize * 4..(y + 1) * w_usize * 4];
                for x in 0..w_usize {
                    let o = x * 4;
                    let a = src_row[o + 3];
                    if a != 0 {
                        any_nonzero_alpha = true;
                    }
                    dst_row[o] = src_row[o + 2];
                    dst_row[o + 1] = src_row[o + 1];
                    dst_row[o + 2] = src_row[o];
                    dst_row[o + 3] = a;
                }
            }
            if !any_nonzero_alpha {
                for px in pixels.chunks_exact_mut(4) {
                    px[3] = 255;
                }
            }
            Some(RgbaImageData::new(width, height, pixels))
        }
        (32, DIB_BI_BITFIELDS) => {
            let (r_mask, g_mask, b_mask, a_mask, pixel_offset) = if bi_size == 40 {
                if dib.len() < 52 {
                    return None;
                }
                let r = read_u32_le(dib, 40);
                let g = read_u32_le(dib, 44);
                let b = read_u32_le(dib, 48);
                let offset = 52usize.checked_add(color_table_bytes)?;
                (r, g, b, 0u32, offset)
            } else if bi_size >= 52 {
                let r = read_u32_le(dib, 40);
                let g = read_u32_le(dib, 44);
                let b = read_u32_le(dib, 48);
                let a = if bi_size >= 56 {
                    read_u32_le(dib, 52)
                } else {
                    0u32
                };
                let offset = bi_size.checked_add(color_table_bytes)?;
                (r, g, b, a, offset)
            } else {
                return None;
            };

            let src_stride = w_usize.checked_mul(4)?;
            let required = pixel_offset.checked_add(src_stride.checked_mul(h_usize)?)?;
            if required > dib.len() {
                return None;
            }

            let mut pixels = vec![0u8; out_len];
            let mut any_nonzero_alpha = false;
            for y in 0..h_usize {
                let src_y = if top_down { y } else { h_usize - 1 - y };
                let src_row = &dib[pixel_offset + src_y * src_stride..];
                let dst_row = &mut pixels[y * w_usize * 4..(y + 1) * w_usize * 4];
                for x in 0..w_usize {
                    let o = x * 4;
                    let raw = read_u32_le(src_row, o);
                    let r = extract_masked_channel(raw, r_mask);
                    let g = extract_masked_channel(raw, g_mask);
                    let b = extract_masked_channel(raw, b_mask);
                    let a = if a_mask == 0 {
                        255
                    } else {
                        let alpha = extract_masked_channel(raw, a_mask);
                        if alpha != 0 {
                            any_nonzero_alpha = true;
                        }
                        alpha
                    };
                    dst_row[o] = r;
                    dst_row[o + 1] = g;
                    dst_row[o + 2] = b;
                    dst_row[o + 3] = a;
                }
            }
            if a_mask != 0 && !any_nonzero_alpha {
                for px in pixels.chunks_exact_mut(4) {
                    px[3] = 255;
                }
            }
            Some(RgbaImageData::new(width, height, pixels))
        }
        _ => None,
    }
}

fn try_read_clipboard_dib_format(fmt: u32) -> Option<RgbaImageData> {
    unsafe {
        if IsClipboardFormatAvailable(fmt).is_err() {
            return None;
        }
        let handle = GetClipboardData(fmt).ok()?;
        if handle.is_invalid() {
            return None;
        }
        let hglobal = HGLOBAL(handle.0);
        let ptr: *const c_void = GlobalLock(hglobal);
        if ptr.is_null() {
            return None;
        }
        let _unlock = GlobalLockGuard(hglobal);
        let size_bytes = GlobalSize(hglobal);
        if size_bytes < 40 {
            return None;
        }
        let slice = core::slice::from_raw_parts(ptr as *const u8, size_bytes);
        decode_dib_to_rgba(slice)
    }
}

/// Read a `CF_DIBV5` or `CF_DIB` image from the Windows clipboard and decode into RGBA8.
///
/// Returns `None` if the clipboard contains no image, is busy, fails to decode, or is smaller than 8x8.
/// Always closes `OpenClipboard` via RAII (`ClipboardGuard`) on all return paths.
pub fn grab_clipboard_image() -> Option<RgbaImageData> {
    if !has_clipboard_image() {
        return None;
    }
    let _clip = ClipboardGuard::open(2, 5)?;
    try_read_clipboard_dib_format(CF_DIBV5).or_else(|| try_read_clipboard_dib_format(CF_DIB))
}

/// Compute a fast, deterministic SHA-256 fingerprint for an `RgbaImageData`.
///
/// Hashes header `"{w}x{h}:rgba8:{len}:"` plus all bytes when `<= 65536`, or the first 16 KB,
/// 32 evenly spaced 1 KB interior slices, and the last 16 KB for larger screenshots.
pub fn image_fingerprint(img: &RgbaImageData) -> String {
    if img.is_empty() {
        return String::new();
    }

    let mut hasher = Sha256::new();
    let header = format!("{}x{}:rgba8:{}:", img.width, img.height, img.pixels.len());
    hasher.update(header.as_bytes());

    let buf = &img.pixels;
    let total = buf.len();
    if total <= FULL_HASH_THRESHOLD_BYTES {
        hasher.update(buf);
    } else {
        hasher.update(&buf[..EDGE_SAMPLE_BYTES]);
        let middle_start = EDGE_SAMPLE_BYTES;
        let middle_end = total - EDGE_SAMPLE_BYTES;
        let span = middle_end.saturating_sub(middle_start);
        if span > 0 {
            let step = (span / MID_SAMPLE_COUNT).max(1);
            for idx in 0..MID_SAMPLE_COUNT {
                let offset = middle_start + idx * step;
                if offset >= middle_end {
                    break;
                }
                let end = (offset + MID_SAMPLE_CHUNK_BYTES).min(middle_end);
                hasher.update(&buf[offset..end]);
            }
        }
        hasher.update(&buf[total - EDGE_SAMPLE_BYTES..]);
    }

    hex::encode(hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn input_struct_size_matches_win32_abi() {
        #[cfg(target_pointer_width = "64")]
        assert_eq!(core::mem::size_of::<INPUT>(), 40);
        #[cfg(target_pointer_width = "32")]
        assert_eq!(core::mem::size_of::<INPUT>(), 28);
    }

    #[test]
    fn clipboard_sequence_and_format_probes_work() {
        let _seq = get_clipboard_sequence();
        let _has_img = has_clipboard_image();
        let _has_txt = has_clipboard_text();
        assert!(!is_capturing());
    }

    #[test]
    fn clipboard_unicode_round_trip() {
        let had_text = unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT).is_ok() };
        let original = if had_text {
            get_clipboard_text(5, 15)
        } else {
            None
        };
        let sample = format!("Glossa 划词翻译 test — {}", Uuid::new_v4().simple());

        assert!(set_clipboard_text(&sample, 5, 15, true));
        assert_eq!(get_clipboard_text(5, 15).as_deref(), Some(sample.as_str()));

        if let Some(prev) = original {
            let _ = set_clipboard_text(&prev, 5, 15, true);
        }
    }

    fn build_dib_header(
        bi_size: u32,
        width: i32,
        height: i32,
        bit_count: u16,
        compression: u32,
    ) -> Vec<u8> {
        let mut buf = vec![0u8; bi_size as usize];
        buf[0..4].copy_from_slice(&bi_size.to_le_bytes());
        buf[4..8].copy_from_slice(&width.to_le_bytes());
        buf[8..12].copy_from_slice(&height.to_le_bytes());
        buf[12..14].copy_from_slice(&1u16.to_le_bytes());
        buf[14..16].copy_from_slice(&bit_count.to_le_bytes());
        buf[16..20].copy_from_slice(&compression.to_le_bytes());
        buf
    }

    #[test]
    fn decode_dib_24bit_bottom_up_and_top_down() {
        // 9x8 image so row stride has padding: 9 * 3 = 27 -> padded to 28 bytes
        let w = 9usize;
        let h = 8usize;
        let stride = (w * 3 + 3) & !3;

        // Bottom-up (height = +8): row 0 in DIB is bottom row (y = 7 in RGBA).
        let mut dib = build_dib_header(40, w as i32, h as i32, 24, DIB_BI_RGB);
        let mut data = vec![0u8; stride * h];
        // Put red pixel (B=0, G=0, R=255) at top-left in final image => src row h-1, x=0.
        data[(h - 1) * stride] = 10; // B
        data[(h - 1) * stride + 1] = 20; // G
        data[(h - 1) * stride + 2] = 30; // R
        dib.extend_from_slice(&data);

        let decoded = decode_dib_to_rgba(&dib).expect("24-bit DIB should decode");
        assert_eq!(decoded.width, 9);
        assert_eq!(decoded.height, 8);
        assert_eq!(&decoded.pixels[0..4], &[30, 20, 10, 255]);

        // Top-down (height = -8): row 0 in DIB is top row (y = 0 in RGBA).
        let mut td_dib = build_dib_header(40, w as i32, -(h as i32), 24, DIB_BI_RGB);
        let mut td_data = vec![0u8; stride * h];
        td_data[0] = 5; // B
        td_data[1] = 15; // G
        td_data[2] = 25; // R
        td_dib.extend_from_slice(&td_data);

        let decoded_td = decode_dib_to_rgba(&td_dib).expect("top-down 24-bit DIB should decode");
        assert_eq!(&decoded_td.pixels[0..4], &[25, 15, 5, 255]);
    }

    #[test]
    fn decode_dib_32bit_rgb_and_bitfields_and_rejects_tiny() {
        // Tiny 4x4 should be rejected (< 8x8)
        let mut tiny = build_dib_header(40, 4, -4, 32, DIB_BI_RGB);
        tiny.extend(vec![0u8; 4 * 4 * 4]);
        assert!(decode_dib_to_rgba(&tiny).is_none());

        // 32-bit BI_RGB with zero alpha (BGRX) -> opaque alpha 255
        let mut rgb32 = build_dib_header(40, 8, -8, 32, DIB_BI_RGB);
        for _ in 0..(8 * 8) {
            rgb32.extend_from_slice(&[10, 20, 30, 0]);
        }
        let decoded = decode_dib_to_rgba(&rgb32).expect("32-bit BI_RGB should decode");
        assert_eq!(&decoded.pixels[0..4], &[30, 20, 10, 255]);

        // 32-bit DIBV5 BI_BITFIELDS (124-byte header) with explicit masks
        let mut v5 = build_dib_header(124, 8, -8, 32, DIB_BI_BITFIELDS);
        v5[40..44].copy_from_slice(&0x00FF_0000u32.to_le_bytes()); // R
        v5[44..48].copy_from_slice(&0x0000_FF00u32.to_le_bytes()); // G
        v5[48..52].copy_from_slice(&0x0000_00FFu32.to_le_bytes()); // B
        v5[52..56].copy_from_slice(&0xFF00_0000u32.to_le_bytes()); // A
        let px: u32 = 0x80_11_22_33; // A=0x80, R=0x11, G=0x22, B=0x33
        for _ in 0..(8 * 8) {
            v5.extend_from_slice(&px.to_le_bytes());
        }
        let decoded_v5 = decode_dib_to_rgba(&v5).expect("32-bit V5 BI_BITFIELDS should decode");
        assert_eq!(&decoded_v5.pixels[0..4], &[0x11, 0x22, 0x33, 0x80]);
    }

    #[test]
    fn capture_safety_guards_never_clobber_clipboard_images() {
        // Image-only clipboard after seq change -> must abort without touching clipboard.
        assert!(should_abort_capture_for_image(true, false));
        assert!(!should_abort_capture_for_image(false, true));
        assert!(!should_abort_capture_for_image(false, false));
        assert!(!should_abort_capture_for_image(true, true));

        // Restore only when prev_text existed, new text was captured, and no image is present.
        assert!(should_restore_previous_text(true, true, false));
        assert!(!should_restore_previous_text(true, false, false));
        assert!(!should_restore_previous_text(true, false, true));
        assert!(!should_restore_previous_text(true, true, true));
        assert!(!should_restore_previous_text(false, true, false));

        // Accidental image copy from hover-selection Ctrl+C is reverted ONLY when no image existed
        // beforehand and it was not a hotkey capture (preserves pre-existing screenshots).
        assert!(should_revert_accidental_image_copy(false, false, true, false));
        assert!(!should_revert_accidental_image_copy(true, false, true, false));
        assert!(!should_revert_accidental_image_copy(false, true, true, false));
        assert!(!should_revert_accidental_image_copy(false, false, false, true));
        assert!(!should_revert_accidental_image_copy(false, false, true, true));
    }

    #[test]
    fn decode_dib_rejects_malformed_and_handles_v1_bitfields() {
        // Too short (< 40 bytes)
        assert!(decode_dib_to_rgba(&[0u8; 20]).is_none());

        // Invalid bi_size > buffer length
        let bad_header = build_dib_header(124, 8, -8, 32, DIB_BI_RGB);
        assert!(decode_dib_to_rgba(&bad_header[..40]).is_none());

        // 40-byte BITMAPINFOHEADER with BI_BITFIELDS (3 DWORD masks right after header)
        let mut v1_bf = build_dib_header(40, 8, -8, 32, DIB_BI_BITFIELDS);
        v1_bf.extend_from_slice(&0x00FF_0000u32.to_le_bytes()); // R
        v1_bf.extend_from_slice(&0x0000_FF00u32.to_le_bytes()); // G
        v1_bf.extend_from_slice(&0x0000_00FFu32.to_le_bytes()); // B
        let px: u32 = 0x00_AA_BB_CC;
        for _ in 0..(8 * 8) {
            v1_bf.extend_from_slice(&px.to_le_bytes());
        }
        let decoded = decode_dib_to_rgba(&v1_bf).expect("40-byte BI_BITFIELDS should decode");
        assert_eq!(&decoded.pixels[0..4], &[0xAA, 0xBB, 0xCC, 255]);
    }

    #[test]
    fn image_fingerprint_small_large_and_empty() {
        let empty = RgbaImageData::new(0, 0, Vec::new());
        assert_eq!(image_fingerprint(&empty), "");

        // Small image (<= 64 KB)
        let small_a = RgbaImageData::new(32, 32, vec![42u8; 32 * 32 * 4]);
        let mut small_b_pixels = small_a.pixels.clone();
        small_b_pixels[100] = 99;
        let small_b = RgbaImageData::new(32, 32, small_b_pixels);

        let fp_a = image_fingerprint(&small_a);
        assert_eq!(fp_a.len(), 64);
        assert_eq!(fp_a, image_fingerprint(&small_a));
        assert_ne!(fp_a, image_fingerprint(&small_b));

        // Large image (> 64 KB): 600x300x4 = 720 KB
        let large_a = RgbaImageData::new(600, 300, vec![240u8; 600 * 300 * 4]);
        let mut large_b_pixels = large_a.pixels.clone();
        // Paint a visible block near the center
        for y in 120..180 {
            for x in 250..370 {
                let idx = (y * 600 + x) * 4;
                large_b_pixels[idx] = 20;
                large_b_pixels[idx + 1] = 30;
                large_b_pixels[idx + 2] = 40;
                large_b_pixels[idx + 3] = 255;
            }
        }
        let large_b = RgbaImageData::new(600, 300, large_b_pixels);
        assert_eq!(image_fingerprint(&large_a), image_fingerprint(&large_a));
        assert_ne!(image_fingerprint(&large_a), image_fingerprint(&large_b));
    }
}
