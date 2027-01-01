//! Virtual desktop screen capture and monitor work-area clamping helpers.

use core::ffi::c_void;

use windows::core::{s, w};
use windows::Win32::Foundation::{HANDLE, HWND, POINT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW,
    MonitorFromPoint, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS,
    HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST, SRCCOPY,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use crate::models::RgbaImageData;

const DIB_BI_RGB: u32 = 0;
const CLAMP_MARGIN_PX: i32 = 10;
pub const HOVER_PILL_BASE_WIDTH_PX: f32 = 74.0;
pub const HOVER_PILL_THREE_BTN_WIDTH_PX: f32 = 108.0;
pub const HOVER_PILL_BASE_HEIGHT_PX: f32 = 42.0;
pub const HOVER_PILL_BASE_LOGICAL_PX: f32 = HOVER_PILL_BASE_HEIGHT_PX;
pub const HOVER_PILL_BASE_OFFSET_Y: f32 = 10.0;

/// Best-effort process-wide Per-Monitor-V2 DPI awareness (idempotent; safe before `winit`).
pub fn ensure_per_monitor_dpi_aware_process() {
    use std::sync::OnceLock;

    type SetProcessDpiAwarenessContextFn = unsafe extern "system" fn(*mut c_void) -> i32;
    static FN_PTR: OnceLock<Option<SetProcessDpiAwarenessContextFn>> = OnceLock::new();
    let Some(func) = *FN_PTR.get_or_init(|| unsafe {
        let hmod = LoadLibraryW(w!("user32.dll")).ok()?;
        let proc = GetProcAddress(hmod, s!("SetProcessDpiAwarenessContext"))?;
        Some(core::mem::transmute::<_, SetProcessDpiAwarenessContextFn>(proc))
    }) else {
        return;
    };
    unsafe {
        // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 = -4, fallback PER_MONITOR_AWARE = -3
        if func(-4isize as *mut c_void) == 0 {
            let _ = func(-3isize as *mut c_void);
        }
    }
}

/// Best-effort per-thread Per-Monitor-V2 DPI awareness for Win32 hook & layered-window threads.
pub fn ensure_per_monitor_dpi_aware_thread() {
    use std::sync::OnceLock;

    type SetThreadDpiAwarenessContextFn = unsafe extern "system" fn(*mut c_void) -> *mut c_void;
    static FN_PTR: OnceLock<Option<SetThreadDpiAwarenessContextFn>> = OnceLock::new();
    let Some(func) = *FN_PTR.get_or_init(|| unsafe {
        let hmod = LoadLibraryW(w!("user32.dll")).ok()?;
        let proc = GetProcAddress(hmod, s!("SetThreadDpiAwarenessContext"))?;
        Some(core::mem::transmute::<_, SetThreadDpiAwarenessContextFn>(proc))
    }) else {
        return;
    };
    unsafe {
        if func(-4isize as *mut c_void).is_null() {
            let _ = func(-3isize as *mut c_void);
        }
    }
}

/// Full multi-monitor virtual desktop screenshot in RGBA8 format.
#[derive(Debug, Clone)]
pub struct VirtualDesktopCapture {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub image: RgbaImageData,
}

struct ScreenDcGuard(HDC);

impl Drop for ScreenDcGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = ReleaseDC(HWND::default(), self.0);
            }
        }
    }
}

struct MemDcGuard(HDC);

impl Drop for MemDcGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteDC(self.0);
            }
        }
    }
}

struct BitmapGuard(HBITMAP);

impl Drop for BitmapGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(self.0 .0));
            }
        }
    }
}

struct SelectGuard {
    dc: HDC,
    prev: HGDIOBJ,
}

impl Drop for SelectGuard {
    fn drop(&mut self) {
        if !self.dc.is_invalid() && !self.prev.is_invalid() {
            unsafe {
                let _ = SelectObject(self.dc, self.prev);
            }
        }
    }
}

/// Capture the entire Windows virtual desktop across all monitors into RGBA8 pixels.
pub fn capture_virtual_desktop() -> Option<VirtualDesktopCapture> {
    let left = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let top = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let width = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) };
    let height = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) };

    if width <= 0 || height <= 0 {
        return None;
    }

    let screen_dc = unsafe { GetDC(HWND::default()) };
    if screen_dc.is_invalid() {
        return None;
    }
    let _screen_guard = ScreenDcGuard(screen_dc);

    let mem_dc = unsafe { CreateCompatibleDC(screen_dc) };
    if mem_dc.is_invalid() {
        return None;
    }
    let _mem_guard = MemDcGuard(mem_dc);

    let mut bmi = BITMAPINFO::default();
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: core::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width,
        biHeight: -height, // negative => top-down DIB
        biPlanes: 1,
        biBitCount: 32,
        biCompression: DIB_BI_RGB,
        ..Default::default()
    };

    let mut bits_ptr: *mut c_void = core::ptr::null_mut();
    let hbitmap = unsafe {
        CreateDIBSection(
            mem_dc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits_ptr,
            HANDLE::default(),
            0,
        )
        .ok()?
    };
    if hbitmap.is_invalid() || bits_ptr.is_null() {
        return None;
    }
    let _bitmap_guard = BitmapGuard(hbitmap);

    let prev_obj = unsafe { SelectObject(mem_dc, HGDIOBJ(hbitmap.0)) };
    let _select_guard = SelectGuard {
        dc: mem_dc,
        prev: prev_obj,
    };

    unsafe {
        BitBlt(mem_dc, 0, 0, width, height, screen_dc, left, top, SRCCOPY).ok()?;
    }

    let w_u32 = width as u32;
    let h_u32 = height as u32;
    let byte_len = (w_u32 as usize).checked_mul(h_u32 as usize)?.checked_mul(4)?;
    let src = unsafe { core::slice::from_raw_parts(bits_ptr as *const u8, byte_len) };

    let mut pixels = vec![0u8; byte_len];
    for (dst_px, src_px) in pixels.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
        dst_px[0] = src_px[2]; // R
        dst_px[1] = src_px[1]; // G
        dst_px[2] = src_px[0]; // B
        dst_px[3] = 255; // A
    }

    Some(VirtualDesktopCapture {
        left,
        top,
        width: w_u32,
        height: h_u32,
        image: RgbaImageData::new(w_u32, h_u32, pixels),
    })
}

/// Return the work-area rectangle `(left, top, right, bottom)` for the monitor nearest `(px, py)`.
pub fn monitor_work_area_for_point(px: i32, py: i32) -> (i32, i32, i32, i32) {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x: px, y: py }, MONITOR_DEFAULTTONEAREST);
        if !hmon.is_invalid() {
            let mut info = MONITORINFO {
                cbSize: core::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(hmon, &mut info).as_bool() {
                let r = info.rcWork;
                return (r.left, r.top, r.right, r.bottom);
            }
        }
        let w = GetSystemMetrics(SM_CXSCREEN).max(1920);
        let h = GetSystemMetrics(SM_CYSCREEN).max(1080);
        (0, 0, w, h)
    }
}

/// Return the effective DPI scale factor (e.g. `1.0`, `1.5`, `2.0`) for the monitor nearest `(px, py)`.
pub fn monitor_scale_factor_for_point(px: i32, py: i32) -> Option<f32> {
    use std::sync::OnceLock;

    type GetDpiForMonitorFn =
        unsafe extern "system" fn(HMONITOR, u32, *mut u32, *mut u32) -> i32;

    static FN_PTR: OnceLock<Option<GetDpiForMonitorFn>> = OnceLock::new();
    let get_dpi = (*FN_PTR.get_or_init(|| unsafe {
        let hmod = LoadLibraryW(w!("shcore.dll")).ok()?;
        let proc = GetProcAddress(hmod, s!("GetDpiForMonitor"))?;
        Some(core::mem::transmute::<_, GetDpiForMonitorFn>(proc))
    }))?;

    unsafe {
        let hmon = MonitorFromPoint(POINT { x: px, y: py }, MONITOR_DEFAULTTONEAREST);
        if hmon.is_invalid() {
            return None;
        }
        let mut dpi_x: u32 = 0;
        let mut dpi_y: u32 = 0;
        // MDT_EFFECTIVE_DPI = 0
        let hr = get_dpi(hmon, 0, &mut dpi_x, &mut dpi_y);
        if hr == 0 && dpi_x > 0 {
            Some((dpi_x as f32 / 96.0).clamp(0.5, 4.0))
        } else {
            None
        }
    }
}

/// Pure helper anchoring a window's top-left corner directly at `(px, py)` clamped inside a
/// monitor work area with a 10px margin (used to open the popover right at the float icon).
pub fn clamp_window_at_point_in_area(
    px: i32,
    py: i32,
    win_w: i32,
    win_h: i32,
    work_area: (i32, i32, i32, i32),
) -> (i32, i32) {
    let (left, top, right, bottom) = work_area;
    let w = win_w.max(1);
    let h = win_h.max(1);

    let min_x = left + CLAMP_MARGIN_PX;
    let max_x = (right - w - CLAMP_MARGIN_PX).max(min_x);
    let min_y = top + CLAMP_MARGIN_PX;
    let max_y = (bottom - h - CLAMP_MARGIN_PX).max(min_y);

    (px.clamp(min_x, max_x), py.clamp(min_y, max_y))
}

/// Anchor a window of size `(win_w, win_h)` with its top-left corner at `(px, py)`, clamped inside
/// the nearest monitor's work area with a 10px margin.
pub fn clamp_window_at_point(px: i32, py: i32, win_w: i32, win_h: i32) -> (i32, i32) {
    let work_area = monitor_work_area_for_point(px, py);
    clamp_window_at_point_in_area(px, py, win_w, win_h, work_area)
}

/// Pure helper clamping a window position near `(px, py)` inside a monitor work area with 10px margin.
pub fn clamp_window_position_in_area(
    px: i32,
    py: i32,
    win_w: i32,
    win_h: i32,
    offset_y: i32,
    prefer_above: bool,
    work_area: (i32, i32, i32, i32),
) -> (i32, i32) {
    let (left, top, right, bottom) = work_area;
    let w = win_w.max(1);
    let h = win_h.max(1);

    let min_x = left + CLAMP_MARGIN_PX;
    let max_x = (right - w - CLAMP_MARGIN_PX).max(min_x);
    let min_y = top + CLAMP_MARGIN_PX;
    let max_y = (bottom - h - CLAMP_MARGIN_PX).max(min_y);

    let x = (px - w / 2).clamp(min_x, max_x);

    let mut y = if prefer_above {
        let above = py - h - offset_y;
        if above < min_y {
            py + offset_y
        } else {
            above
        }
    } else {
        let below = py + offset_y;
        if below + h > bottom - CLAMP_MARGIN_PX {
            py - h - offset_y
        } else {
            below
        }
    };
    y = y.clamp(min_y, max_y);

    (x, y)
}

/// Position a window of size `(win_w, win_h)` near screen point `(px, py)`, clamped inside the
/// nearest monitor's work area with a 10px margin (matching Python `position_window_near_point`).
pub fn clamp_window_position(
    px: i32,
    py: i32,
    win_w: i32,
    win_h: i32,
    offset_y: i32,
    prefer_above: bool,
) -> (i32, i32) {
    let work_area = monitor_work_area_for_point(px, py);
    clamp_window_position_in_area(px, py, win_w, win_h, offset_y, prefer_above, work_area)
}

/// Pure helper computing the DPI-scaled physical `(wx, wy, width_px, height_px)` for the
/// hover capsule (2-button or 3-button) placed right next to selection anchor `(px, py)`
/// inside `work_area`.
pub fn compute_hover_pill_rect_for_buttons_in_area(
    px: i32,
    py: i32,
    scale: f32,
    work_area: (i32, i32, i32, i32),
    three_buttons: bool,
) -> (i32, i32, i32, i32) {
    let s = scale.clamp(0.75, 4.0);
    let base_w = if three_buttons {
        HOVER_PILL_THREE_BTN_WIDTH_PX
    } else {
        HOVER_PILL_BASE_WIDTH_PX
    };
    let max_w = if three_buttons { 432.0 } else { 296.0 };
    let width_px = (base_w * s).round().clamp(64.0, max_w) as i32;
    let height_px = (HOVER_PILL_BASE_HEIGHT_PX * s).round().clamp(36.0, 168.0) as i32;
    let offset_y = (HOVER_PILL_BASE_OFFSET_Y * s).round().clamp(8.0, 48.0) as i32;
    let (wx, wy) =
        clamp_window_position_in_area(px, py, width_px, height_px, offset_y, true, work_area);
    (wx, wy, width_px, height_px)
}

/// Pure helper computing the DPI-scaled physical `(wx, wy, width_px, height_px)` for the
/// two-button hover capsule (Translate + Copy) placed right next to selection anchor `(px, py)`
/// inside `work_area`.
pub fn compute_hover_pill_rect_in_area(
    px: i32,
    py: i32,
    scale: f32,
    work_area: (i32, i32, i32, i32),
) -> (i32, i32, i32, i32) {
    compute_hover_pill_rect_for_buttons_in_area(px, py, scale, work_area, false)
}

/// Compute the DPI-scaled physical `(wx, wy, width_px, height_px)` for the hover capsule
/// (2-button or 3-button) on the monitor containing `(px, py)`.
pub fn compute_hover_pill_rect_for_buttons(
    px: i32,
    py: i32,
    three_buttons: bool,
) -> (i32, i32, i32, i32) {
    let work_area = monitor_work_area_for_point(px, py);
    let scale = monitor_scale_factor_for_point(px, py).unwrap_or(1.0);
    compute_hover_pill_rect_for_buttons_in_area(px, py, scale, work_area, three_buttons)
}

/// Compute the DPI-scaled physical `(wx, wy, width_px, height_px)` for the two-button hover
/// capsule on the monitor containing `(px, py)`.
pub fn compute_hover_pill_rect(px: i32, py: i32) -> (i32, i32, i32, i32) {
    compute_hover_pill_rect_for_buttons(px, py, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_window_position_in_area_clamps_and_flips_cleanly() {
        let area = (0, 0, 1920, 1040);

        // Centered normally below cursor
        assert_eq!(
            clamp_window_position_in_area(500, 300, 400, 200, 12, false, area),
            (300, 312)
        );

        // Near bottom edge -> flips above cursor
        assert_eq!(
            clamp_window_position_in_area(500, 950, 400, 200, 12, false, area),
            (300, 738)
        );

        // Prefer above when near top edge -> flips below cursor
        assert_eq!(
            clamp_window_position_in_area(500, 80, 400, 200, 12, true, area),
            (300, 92)
        );

        // Clamps horizontally to 10px margin on left and right
        assert_eq!(
            clamp_window_position_in_area(20, 300, 400, 200, 12, false, area),
            (10, 312)
        );
        assert_eq!(
            clamp_window_position_in_area(1900, 300, 400, 200, 12, false, area),
            (1510, 312)
        );

        // Secondary monitor with negative coordinates
        let left_mon = (-1920, 0, 0, 1040);
        assert_eq!(
            clamp_window_position_in_area(-1915, 300, 400, 200, 12, false, left_mon),
            (-1910, 312)
        );
    }

    #[test]
    fn monitor_work_area_returns_valid_rect() {
        let (l, t, r, b) = monitor_work_area_for_point(100, 100);
        assert!(r > l);
        assert!(b > t);
    }

    #[test]
    fn clamp_window_at_point_in_area_anchors_at_float_icon_and_clamps() {
        let area = (0, 0, 1920, 1040);

        // Plenty of room -> exact float icon top-left
        assert_eq!(
            clamp_window_at_point_in_area(500, 300, 400, 300, area),
            (500, 300)
        );

        // Near right/bottom edges -> clamped cleanly inside work area while still covering icon
        assert_eq!(
            clamp_window_at_point_in_area(1800, 900, 400, 300, area),
            (1510, 730)
        );

        // Multi-monitor negative/offset coordinates (e.g. 2x DPI secondary monitor)
        let secondary = (-1280, 1440, 2560, 3600);
        assert_eq!(
            clamp_window_at_point_in_area(400, 1800, 1290, 1394, secondary),
            (400, 1800)
        );
        assert_eq!(
            clamp_window_at_point_in_area(1602, 2090, 1290, 1394, secondary),
            (1260, 2090)
        );
    }

    #[test]
    fn monitor_scale_factor_returns_sane_value() {
        if let Some(scale) = monitor_scale_factor_for_point(100, 100) {
            assert!((0.5..=4.0).contains(&scale));
        }
    }

    #[test]
    fn compute_hover_pill_rect_scales_and_places_next_to_selection() {
        // 1.0x primary monitor: size=74x42, offset=10 -> centered on x, bottom at y-10
        let mon0 = (0, 0, 2560, 1440);
        assert_eq!(
            compute_hover_pill_rect_in_area(1200, 700, 1.0, mon0),
            (1163, 648, 74, 42)
        );

        // 1.5x secondary monitor: size=111x63, offset=15 -> centered on x, bottom at y-15
        let mon1 = (2560, 0, 5120, 1600);
        assert_eq!(
            compute_hover_pill_rect_in_area(3000, 500, 1.5, mon1),
            (2945, 422, 111, 63)
        );

        // 2.0x 4K monitor with negative left edge: size=148x84, offset=20 -> centered on x, bottom at y-20
        let mon2 = (-1280, 1440, 2560, 3600);
        assert_eq!(
            compute_hover_pill_rect_in_area(-600, 2200, 2.0, mon2),
            (-674, 2096, 148, 84)
        );

        // Near top edge on 2.0x monitor -> flips below cursor (y + 20)
        assert_eq!(
            compute_hover_pill_rect_in_area(400, 1460, 2.0, mon2),
            (326, 1480, 148, 84)
        );

        // 3-button mode (Translate + Copy + Natural EN): 108x42 at 1.0x, 216x84 at 2.0x
        assert_eq!(
            compute_hover_pill_rect_for_buttons_in_area(1200, 700, 1.0, mon0, true),
            (1146, 648, 108, 42)
        );
        assert_eq!(
            compute_hover_pill_rect_for_buttons_in_area(-600, 2200, 2.0, mon2, true),
            (-708, 2096, 216, 84)
        );
    }
}
