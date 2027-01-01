//! Global low-level Windows mouse/keyboard hooks and hotkey manager.

use core::cell::RefCell;
use core::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::{s, w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use crate::platform::screen::ensure_per_monitor_dpi_aware_thread;
use windows::Win32::System::Threading::{
    GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetDoubleClickTime, RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS,
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, VK_CONTROL, VK_D, VK_L, VK_LWIN,
    VK_MENU, VK_RWIN, VK_S, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetAncestor, GetClassNameW, GetCursorInfo, GetCursorPos, GetForegroundWindow,
    GetMessageW, GetWindowTextW, GetWindowThreadProcessId, LoadCursorW, PeekMessageW,
    PostThreadMessageW, SendMessageTimeoutW, SetWindowsHookExW, UnhookWindowsHookEx,
    WindowFromPoint, CURSORINFO, GA_ROOT, HC_ACTION, HHOOK, HTBOTTOM, HTBOTTOMLEFT,
    HTBOTTOMRIGHT, HTCAPTION, HTCLOSE, HTHSCROLL, HTLEFT, HTMAXBUTTON, HTMINBUTTON, HTRIGHT,
    HTSYSMENU, HTTOP, HTTOPLEFT, HTTOPRIGHT, HTVSCROLL, IDC_IBEAM, KBDLLHOOKSTRUCT,
    LLKHF_INJECTED, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, SMTO_ABORTIFHUNG, WH_KEYBOARD_LL,
    WH_MOUSE_LL, WM_HOTKEY, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEWHEEL,
    WM_NCHITTEST, WM_QUIT, WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

const HOTKEY_ID: i32 = 1;
const SCREENSHOT_HOTKEY_ID: i32 = 2;
const LIVE_SPEECH_HOTKEY_ID: i32 = 3;

const EXCLUDED_WINDOW_CLASSES: &[&str] = &[
    "ConsoleWindowClass",
    "CASCADIA_HOSTING_WINDOW_CLASS",
    "mintty",
    "Alacritty",
    "WezTerm",
    "PuTTY",
    "VirtualConsoleClass",
    "kitty",
    "ghostty",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Progman",
    "WorkerW",
    "NotifyIconOverflowWindow",
    "TaskListThumbnailWnd",
];

const EXCLUDED_OVERLAY_WINDOW_CLASSES: &[&str] = &[
    "Microsoft-Windows-SnipperToolbar",
    "Microsoft-Windows-SnipperEditor",
    "Microsoft-Windows-Tablet-SnipperEditor",
    // Image viewer windows where synthetic Ctrl+C copies the displayed image to the clipboard
    "ImagePreviewWnd",
    "WeChatImagePreviewWnd",
    "Photo_Lightweight_Viewer",
];

const EXCLUDED_PROCESS_NAMES: &[&str] = &[
    "snipaste.exe",
    "screenclippinghost.exe",
    "snippingtool.exe",
    "sharex.exe",
    "pixpin.exe",
    "greenshot.exe",
    "lightshot.exe",
    "fscapture.exe",
    "flameshot.exe",
    "bandicam.exe",
    "obs64.exe",
    "mspaint.exe",
    "photoshop.exe",
    "figma.exe",
    "blender.exe",
    "mstsc.exe",
    // Dedicated image / photo viewers
    "photos.exe",
    "photosapp.exe",
    "honeyview.exe",
    "bandiview.exe",
    "i_view64.exe",
    "i_view32.exe",
    "xnviewmp.exe",
    "imageglass.exe",
    "fsviewer.exe",
    "nomacs.exe",
    "quicklook.exe",
];

const CHAT_IMAGE_VIEWER_PROCESSES: &[&str] = &[
    "weixin.exe",
    "wechat.exe",
    "qq.exe",
    "tim.exe",
    "dingtalk.exe",
    "feishu.exe",
    "lark.exe",
];

const IMAGE_VIEWER_TITLE_KEYWORDS: &[&str] = &[
    "图片查看",
    "图片和视频",
    "查看图片",
    "image viewer",
    "image preview",
    "photo viewer",
    "media viewer",
];

struct ProcessHandleGuard(HANDLE);

impl Drop for ProcessHandleGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn extract_exe_basename(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    trimmed
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(trimmed)
        .to_ascii_lowercase()
}

const TRAY_WINDOW_CLASSES: &[&str] = &[
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "NotifyIconOverflowWindow",
];

const NON_CONTENT_HIT_CODES: &[usize] = &[
    HTCAPTION as usize,
    HTSYSMENU as usize,
    HTHSCROLL as usize,
    HTVSCROLL as usize,
    HTMINBUTTON as usize,
    HTMAXBUTTON as usize,
    HTLEFT as usize,
    HTRIGHT as usize,
    HTTOP as usize,
    HTTOPLEFT as usize,
    HTTOPRIGHT as usize,
    HTBOTTOM as usize,
    HTBOTTOMLEFT as usize,
    HTBOTTOMRIGHT as usize,
    HTCLOSE as usize,
];

#[inline]
fn make_lparam(x: i32, y: i32) -> LPARAM {
    let packed = (((y as u16) as usize) << 16) | ((x as u16) as usize);
    LPARAM(packed as isize)
}

/// Return current cursor physical screen coordinates `(x, y)`.
///
/// Prefers `GetPhysicalCursorPos` (always physical pixels regardless of thread DPI awareness),
/// falling back to `GetCursorPos`.
pub fn get_cursor_pos() -> (i32, i32) {
    type GetPhysicalCursorPosFn = unsafe extern "system" fn(*mut POINT) -> i32;
    static FN_PTR: OnceLock<Option<GetPhysicalCursorPosFn>> = OnceLock::new();
    let get_phys = *FN_PTR.get_or_init(|| unsafe {
        let hmod = LoadLibraryW(w!("user32.dll")).ok()?;
        let proc = GetProcAddress(hmod, s!("GetPhysicalCursorPos"))?;
        Some(core::mem::transmute::<_, GetPhysicalCursorPosFn>(proc))
    });

    let mut pt = POINT::default();
    if let Some(f) = get_phys {
        if unsafe { f(&mut pt) } != 0 {
            return (pt.x, pt.y);
        }
    }
    if unsafe { GetCursorPos(&mut pt) }.is_ok() {
        (pt.x, pt.y)
    } else {
        (0, 0)
    }
}

/// Return the root `HWND` at screen point `(x, y)`, or `0` if none.
pub fn get_root_window_at(x: i32, y: i32) -> isize {
    unsafe {
        let hwnd = WindowFromPoint(POINT { x, y });
        if hwnd.is_invalid() || hwnd.0.is_null() {
            return 0;
        }
        let root = GetAncestor(hwnd, GA_ROOT);
        if !root.is_invalid() && !root.0.is_null() {
            root.0 as isize
        } else {
            hwnd.0 as isize
        }
    }
}

/// Thread-safe pure Win32 check whether `hwnd` belongs to the current process.
pub fn is_own_process_window(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(HWND(hwnd as *mut c_void), Some(&mut pid));
    }
    pid == std::process::id()
}

/// Return the Win32 class name of `hwnd`, or an empty string on failure.
pub fn get_window_class_name(hwnd: isize) -> String {
    if hwnd == 0 {
        return String::new();
    }
    let mut buf = [0u16; 256];
    let len = unsafe { GetClassNameW(HWND(hwnd as *mut c_void), &mut buf) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

/// Return the current foreground `HWND`, or `0` if none.
pub fn get_foreground_window() -> isize {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_invalid() || hwnd.0.is_null() {
        0
    } else {
        hwnd.0 as isize
    }
}

/// Return the lowercased executable basename (e.g. `"snipaste.exe"`) of the process owning `hwnd`,
/// or an empty string if unavailable.
pub fn get_window_process_name(hwnd: isize) -> String {
    if hwnd == 0 {
        return String::new();
    }
    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(HWND(hwnd as *mut c_void), Some(&mut pid));
    }
    if pid == 0 {
        return String::new();
    }
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
    else {
        return String::new();
    };
    if handle.is_invalid() || handle.0.is_null() {
        return String::new();
    }
    let _guard = ProcessHandleGuard(handle);

    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    };
    if ok.is_err() || len == 0 {
        return String::new();
    }
    let actual = (len as usize).min(buf.len());
    let full_path = String::from_utf16_lossy(&buf[..actual]);
    extract_exe_basename(&full_path)
}

/// Return `true` if `class_name` is one of the 15 excluded terminal/shell window classes.
pub fn is_excluded_window_class(class_name: &str) -> bool {
    EXCLUDED_WINDOW_CLASSES.contains(&class_name)
}

/// Return `true` if `process_name` (case-insensitive executable basename or full path) belongs to
/// an excluded screenshot, capture, annotation, or drawing tool.
pub fn is_excluded_process_name(process_name: &str) -> bool {
    let normalized = extract_exe_basename(process_name);
    if normalized.is_empty() {
        return false;
    }
    EXCLUDED_PROCESS_NAMES.contains(&normalized.as_str())
}

fn is_tray_window_class(class_name: &str) -> bool {
    TRAY_WINDOW_CLASSES.contains(&class_name)
}

/// Return the Win32 window title of `hwnd`, or an empty string on failure.
pub fn get_window_title(hwnd: isize) -> String {
    if hwnd == 0 {
        return String::new();
    }
    let mut buf = [0u16; 256];
    let len = unsafe { GetWindowTextW(HWND(hwnd as *mut c_void), &mut buf) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

/// Return `true` if the current global mouse cursor is the standard Windows text I-beam (`IDC_IBEAM`).
///
/// Used to distinguish genuine text selection (double-clicking a word or dragging text in chat apps)
/// from non-text clicks/double-clicks/drags (such as opening or zooming pictures in WeChat,
/// double-clicking files in Explorer, or clicking UI controls).
pub fn is_ibeam_cursor() -> bool {
    unsafe {
        let mut info = CURSORINFO {
            cbSize: core::mem::size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        if GetCursorInfo(&mut info).is_err() || info.hCursor.is_invalid() {
            return false;
        }
        let Ok(ibeam) = LoadCursorW(HINSTANCE::default(), IDC_IBEAM) else {
            return false;
        };
        info.hCursor == ibeam
    }
}

/// Return `true` if `process_name` is a chat application where non-I-beam gestures (e.g. clicking,
/// double-clicking, or panning pictures in WeChat's `Qt51514QWindowIcon` Image Viewer) must not
/// trigger synthetic `Ctrl+C`.
pub fn is_chat_app_process(process_name: &str) -> bool {
    let proc_norm = extract_exe_basename(process_name);
    CHAT_IMAGE_VIEWER_PROCESSES.contains(&proc_norm.as_str())
}

/// Pure policy check deciding whether a detected mouse gesture should trigger synthetic `Ctrl+C`.
///
/// - Double-click / triple-click gestures require an I-beam text cursor (prevents double-clicking
///   images, files, buttons, or videos from firing `Ctrl+C`).
/// - In chat apps (WeChat/Weixin, QQ, DingTalk, Feishu), drag gestures also require an I-beam
///   cursor so panning/dragging images in embedded image viewers never triggers `Ctrl+C`.
#[inline]
pub fn should_trigger_selection_capture(
    gesture: &str,
    ibeam_cursor: bool,
    in_chat_app: bool,
) -> bool {
    match gesture {
        "double_click" | "triple_click" => ibeam_cursor,
        "drag" | "shift_click" => !in_chat_app || ibeam_cursor,
        _ => false,
    }
}

/// Return `true` if a chat app's window title belongs to an image/media viewer (e.g. WeChat 4.x
/// `Qt51514QWindowIcon` titled `"图片查看"` / `"Image Viewer"`), where `Ctrl+C` copies the image.
pub fn is_excluded_image_viewer_title(process_name: &str, title: &str) -> bool {
    let proc_norm = extract_exe_basename(process_name);
    if !CHAT_IMAGE_VIEWER_PROCESSES.contains(&proc_norm.as_str()) {
        return false;
    }
    let lower = title.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    IMAGE_VIEWER_TITLE_KEYWORDS
        .iter()
        .any(|kw| lower.contains(kw))
}

/// Return `true` if `hwnd` (or its root ancestor) belongs to an excluded window class or process.
pub fn is_excluded_window(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    let cls = get_window_class_name(hwnd);
    if is_excluded_window_class(&cls) || EXCLUDED_OVERLAY_WINDOW_CLASSES.contains(&cls.as_str()) {
        return true;
    }
    let proc_name = get_window_process_name(hwnd);
    if is_excluded_process_name(&proc_name) {
        return true;
    }
    if is_excluded_image_viewer_title(&proc_name, &get_window_title(hwnd)) {
        return true;
    }
    let root = unsafe { GetAncestor(HWND(hwnd as *mut c_void), GA_ROOT) };
    let root_raw = root.0 as isize;
    if root_raw != 0 && root_raw != hwnd {
        let root_cls = get_window_class_name(root_raw);
        if is_excluded_window_class(&root_cls)
            || EXCLUDED_OVERLAY_WINDOW_CLASSES.contains(&root_cls.as_str())
        {
            return true;
        }
        let root_proc = get_window_process_name(root_raw);
        if is_excluded_process_name(&root_proc) {
            return true;
        }
        if is_excluded_image_viewer_title(&root_proc, &get_window_title(root_raw)) {
            return true;
        }
    }
    false
}

/// Return `true` if `(x, y)` hits a titlebar, border, scrollbar, or window button (`WM_NCHITTEST`).
pub fn is_non_content_hit(hwnd: isize, x: i32, y: i32) -> bool {
    if hwnd == 0 {
        return false;
    }
    let mut hit_result: usize = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            HWND(hwnd as *mut c_void),
            WM_NCHITTEST,
            WPARAM(0),
            make_lparam(x, y),
            SMTO_ABORTIFHUNG,
            35,
            Some(&mut hit_result),
        )
    };
    if ok.0 == 0 {
        return false;
    }
    NON_CONTENT_HIT_CODES.contains(&hit_result)
}

fn get_clamped_double_click_ms() -> u64 {
    let raw = unsafe { GetDoubleClickTime() } as u64;
    let effective = if raw == 0 { 500 } else { raw };
    effective.clamp(250, 600)
}

/// Pure stateful detector for drag-select, double-click, and triple-click text selection gestures.
#[derive(Debug, Clone)]
pub struct SelectionGestureDetector {
    drag_min_px: f64,
    drag_min_ms: f64,
    drag_max_ms: f64,
    double_click_max_px: f64,
    fixed_double_click_ms: Option<u64>,
    down_state: Option<(i32, i32, f64)>,
    last_click_up: Option<(i32, i32, f64)>,
    last_double_click_up: Option<(i32, i32, f64)>,
}

impl SelectionGestureDetector {
    pub fn new(
        drag_min_px: f64,
        drag_min_ms: f64,
        drag_max_ms: f64,
        double_click_max_px: f64,
        fixed_double_click_ms: Option<u64>,
    ) -> Self {
        Self {
            drag_min_px,
            drag_min_ms,
            drag_max_ms,
            double_click_max_px,
            fixed_double_click_ms,
            down_state: None,
            last_click_up: None,
            last_double_click_up: None,
        }
    }

    fn effective_double_click_ms(&self) -> f64 {
        match self.fixed_double_click_ms {
            Some(ms) => ms.clamp(250, 600) as f64,
            None => get_clamped_double_click_ms() as f64,
        }
    }

    pub fn reset_down(&mut self) {
        self.down_state = None;
    }

    pub fn reset(&mut self) {
        self.down_state = None;
        self.last_click_up = None;
        self.last_double_click_up = None;
    }

    pub fn on_lbutton_down(&mut self, x: i32, y: i32, ts_secs: f64) {
        self.down_state = Some((x, y, ts_secs));
    }

    /// Process `WM_LBUTTONUP`; returns `Some("drag")`, `Some("double_click")`, `Some("triple_click")`, or `None`.
    pub fn on_lbutton_up(&mut self, x: i32, y: i32, ts_secs: f64) -> Option<&'static str> {
        let down = self.down_state.take();

        if let Some((dx0, dy0, down_ts)) = down {
            let dist = ((x - dx0) as f64).hypot((y - dy0) as f64);
            let duration_ms = (ts_secs - down_ts) * 1000.0;
            if dist >= self.drag_min_px
                && duration_ms >= self.drag_min_ms
                && duration_ms <= self.drag_max_ms
            {
                self.last_click_up = None;
                self.last_double_click_up = None;
                return Some("drag");
            }
        }

        if let Some((px, py, prev_ts)) = self.last_double_click_up {
            let dist = ((x - px) as f64).hypot((y - py) as f64);
            let interval_ms = (ts_secs - prev_ts) * 1000.0;
            self.last_double_click_up = None;
            if dist <= self.double_click_max_px
                && interval_ms >= 0.0
                && interval_ms <= self.effective_double_click_ms()
            {
                self.last_click_up = None;
                return Some("triple_click");
            }
        }

        if let Some((px, py, prev_ts)) = self.last_click_up {
            let dist = ((x - px) as f64).hypot((y - py) as f64);
            let interval_ms = (ts_secs - prev_ts) * 1000.0;
            if dist <= self.double_click_max_px
                && interval_ms >= 0.0
                && interval_ms <= self.effective_double_click_ms()
            {
                self.last_click_up = None;
                self.last_double_click_up = Some((x, y, ts_secs));
                return Some("double_click");
            }
        }

        self.last_click_up = Some((x, y, ts_secs));
        None
    }
}

impl Default for SelectionGestureDetector {
    fn default() -> Self {
        Self::new(12.0, 40.0, 10_000.0, 8.0, None)
    }
}

/// Callback table invoked by `WindowsInputHookManager` from its dedicated dispatcher thread.
#[derive(Clone)]
pub struct HookCallbacks {
    pub on_mouse_selection: Arc<dyn Fn(i32, i32) + Send + Sync>,
    pub on_hotkey: Arc<dyn Fn(i32, i32) + Send + Sync>,
    pub on_screenshot_hotkey: Arc<dyn Fn(i32, i32) + Send + Sync>,
    pub on_live_speech_hotkey: Arc<dyn Fn(i32, i32) + Send + Sync>,
    pub on_dismiss: Arc<dyn Fn(i32, i32, &'static str) + Send + Sync>,
}

#[derive(Debug, Clone, Copy)]
enum HookEventKind {
    LButtonDown,
    LButtonUp,
    RButtonDown,
    Wheel,
    Hotkey,
    ScreenshotHotkey,
    LiveSpeechHotkey,
    Stop,
}

#[derive(Debug, Clone, Copy)]
struct RawHookEvent {
    kind: HookEventKind,
    x: i32,
    y: i32,
    ts_secs: f64,
    gen: u64,
}

struct SignalFlag {
    flag: Mutex<bool>,
    cvar: Condvar,
}

impl SignalFlag {
    fn new() -> Self {
        Self {
            flag: Mutex::new(false),
            cvar: Condvar::new(),
        }
    }

    fn clear(&self) {
        let mut guard = self.flag.lock().unwrap_or_else(|e| e.into_inner());
        *guard = false;
    }

    fn set(&self) {
        let mut guard = self.flag.lock().unwrap_or_else(|e| e.into_inner());
        *guard = true;
        self.cvar.notify_all();
    }

    fn is_set(&self) -> bool {
        *self.flag.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wait_timeout(&self, dur: Duration) -> bool {
        let guard = self.flag.lock().unwrap_or_else(|e| e.into_inner());
        if *guard {
            return true;
        }
        let (guard, _) = self
            .cvar
            .wait_timeout_while(guard, dur, |set| !*set)
            .unwrap_or_else(|e| e.into_inner());
        *guard
    }
}

struct SharedHookState {
    hover_enabled: AtomicBool,
    hotkey_active: AtomicBool,
    screenshot_hotkey_active: AtomicBool,
    live_speech_hotkey_active: AtomicBool,
    mouse_hook_installed: AtomicBool,
    hook_thread_id: AtomicU32,
    interaction_gen: Arc<AtomicU64>,
    ready: SignalFlag,
    stop: SignalFlag,
    detector_state: Mutex<DetectorState>,
}

struct DetectorState {
    detector: SelectionGestureDetector,
    own_lbutton_down: bool,
    excluded_lbutton_down: bool,
    down_root: isize,
    down_fg: isize,
    down_was_ibeam: bool,
    last_click_root: isize,
}

struct HookThreadLocal {
    tx: SyncSender<RawHookEvent>,
    interaction_gen: Arc<AtomicU64>,
    origin: Instant,
    mouse_hook: HHOOK,
    kbd_hook: HHOOK,
    hotkey_modifiers: u32,
    fallback_hotkey_vk: Option<u32>,
    fallback_screenshot_vk: Option<u32>,
    fallback_live_speech_vk: Option<u32>,
    hotkey_latched: bool,
    screenshot_latched: bool,
    live_speech_latched: bool,
}

thread_local! {
    static HOOK_TLS: RefCell<Option<HookThreadLocal>> = const { RefCell::new(None) };
}

unsafe extern "system" fn low_level_mouse_proc(
    n_code: i32,
    w_param: WPARAM,
    l_param: LPARAM,
) -> LRESULT {
    let mut mouse_hook = HHOOK::default();
    if n_code == HC_ACTION as i32 && l_param.0 != 0 {
        let kind = match w_param.0 as u32 {
            WM_LBUTTONDOWN => Some(HookEventKind::LButtonDown),
            WM_LBUTTONUP => Some(HookEventKind::LButtonUp),
            WM_RBUTTONDOWN => Some(HookEventKind::RButtonDown),
            WM_MOUSEWHEEL => Some(HookEventKind::Wheel),
            _ => None,
        };
        if let Some(kind) = kind {
            let info = &*(l_param.0 as *const MSLLHOOKSTRUCT);
            HOOK_TLS.with(|cell| {
                if let Ok(borrow) = cell.try_borrow() {
                    if let Some(tls) = borrow.as_ref() {
                        mouse_hook = tls.mouse_hook;
                        let gen = match kind {
                            HookEventKind::LButtonDown
                            | HookEventKind::RButtonDown
                            | HookEventKind::Wheel => {
                                tls.interaction_gen
                                    .fetch_add(1, Ordering::AcqRel)
                                    .wrapping_add(1)
                            }
                            _ => tls.interaction_gen.load(Ordering::Acquire),
                        };
                        let ts_secs = tls.origin.elapsed().as_secs_f64();
                        let _ = tls.tx.try_send(RawHookEvent {
                            kind,
                            x: info.pt.x,
                            y: info.pt.y,
                            ts_secs,
                            gen,
                        });
                    }
                }
            });
        }
    }
    CallNextHookEx(mouse_hook, n_code, w_param, l_param)
}

unsafe extern "system" fn low_level_keyboard_proc(
    n_code: i32,
    w_param: WPARAM,
    l_param: LPARAM,
) -> LRESULT {
    let mut kbd_hook = HHOOK::default();
    let mut swallow = false;

    if n_code == HC_ACTION as i32 && l_param.0 != 0 {
        let info = &*(l_param.0 as *const KBDLLHOOKSTRUCT);
        if (info.flags.0 & LLKHF_INJECTED.0) == 0 {
            let vk = info.vkCode;
            let msg = w_param.0 as u32;
            HOOK_TLS.with(|cell| {
                if let Ok(mut borrow) = cell.try_borrow_mut() {
                    if let Some(tls) = borrow.as_mut() {
                        kbd_hook = tls.kbd_hook;
                        let matched = if tls.fallback_hotkey_vk == Some(vk) {
                            Some((HookEventKind::Hotkey, 0u8))
                        } else if tls.fallback_screenshot_vk == Some(vk) {
                            Some((HookEventKind::ScreenshotHotkey, 1u8))
                        } else if tls.fallback_live_speech_vk == Some(vk) {
                            Some((HookEventKind::LiveSpeechHotkey, 2u8))
                        } else {
                            None
                        };

                        if let Some((kind, slot)) = matched {
                            if msg == WM_KEYUP || msg == WM_SYSKEYUP {
                                match slot {
                                    0 => tls.hotkey_latched = false,
                                    1 => tls.screenshot_latched = false,
                                    _ => tls.live_speech_latched = false,
                                }
                            } else if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
                                let mods = tls.hotkey_modifiers;
                                let need_ctrl = (mods & MOD_CONTROL.0) != 0;
                                let need_alt = (mods & MOD_ALT.0) != 0;
                                let need_shift = (mods & MOD_SHIFT.0) != 0;
                                let need_win = (mods & MOD_WIN.0) != 0;

                                let ctrl_down =
                                    (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16) & 0x8000 != 0;
                                let alt_down =
                                    (GetAsyncKeyState(VK_MENU.0 as i32) as u16) & 0x8000 != 0;
                                let shift_down =
                                    (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16) & 0x8000 != 0;
                                let win_down = ((GetAsyncKeyState(VK_LWIN.0 as i32) as u16)
                                    & 0x8000
                                    != 0)
                                    || ((GetAsyncKeyState(VK_RWIN.0 as i32) as u16) & 0x8000 != 0);

                                if ctrl_down == need_ctrl
                                    && alt_down == need_alt
                                    && shift_down == need_shift
                                    && win_down == need_win
                                {
                                    let latched = match slot {
                                        0 => &mut tls.hotkey_latched,
                                        1 => &mut tls.screenshot_latched,
                                        _ => &mut tls.live_speech_latched,
                                    };
                                    if !*latched {
                                        *latched = true;
                                        let ts_secs = tls.origin.elapsed().as_secs_f64();
                                        let _ = tls.tx.try_send(RawHookEvent {
                                            kind,
                                            x: 0,
                                            y: 0,
                                            ts_secs,
                                            gen: 0,
                                        });
                                    }
                                    swallow = true;
                                }
                            }
                        }
                    }
                }
            });
        }
    }

    if swallow {
        return LRESULT(1);
    }
    CallNextHookEx(kbd_hook, n_code, w_param, l_param)
}

/// Manages global `WH_MOUSE_LL` hook and `Ctrl+Alt+D` / `Ctrl+Alt+S` hotkeys (with `WH_KEYBOARD_LL` fallback).
pub struct WindowsInputHookManager {
    callbacks: HookCallbacks,
    hotkey_vk: u32,
    screenshot_hotkey_vk: u32,
    live_speech_hotkey_vk: Option<u32>,
    hotkey_modifiers: u32,
    shared: Arc<SharedHookState>,
    running: bool,
    event_tx: Option<SyncSender<RawHookEvent>>,
    hook_thread: Option<JoinHandle<()>>,
    dispatch_thread: Option<JoinHandle<()>>,
}

impl WindowsInputHookManager {
    pub fn new(callbacks: HookCallbacks) -> Self {
        Self::with_hotkeys(callbacks, VK_D.0 as u32, VK_S.0 as u32)
    }

    pub fn with_hotkeys(
        callbacks: HookCallbacks,
        hotkey_vk: u32,
        screenshot_hotkey_vk: u32,
    ) -> Self {
        Self::with_hotkeys_and_gen(
            callbacks,
            hotkey_vk,
            screenshot_hotkey_vk,
            Arc::new(AtomicU64::new(0)),
        )
    }

    pub fn with_hotkeys_and_gen(
        callbacks: HookCallbacks,
        hotkey_vk: u32,
        screenshot_hotkey_vk: u32,
        interaction_gen: Arc<AtomicU64>,
    ) -> Self {
        Self::with_all_hotkeys_and_gen(
            callbacks,
            hotkey_vk,
            screenshot_hotkey_vk,
            Some(VK_L.0 as u32),
            interaction_gen,
        )
    }

    pub fn with_all_hotkeys_and_gen(
        callbacks: HookCallbacks,
        hotkey_vk: u32,
        screenshot_hotkey_vk: u32,
        live_speech_hotkey_vk: Option<u32>,
        interaction_gen: Arc<AtomicU64>,
    ) -> Self {
        let default_mods = (MOD_CONTROL | MOD_ALT | MOD_NOREPEAT).0;
        Self {
            callbacks,
            hotkey_vk,
            screenshot_hotkey_vk,
            live_speech_hotkey_vk,
            hotkey_modifiers: default_mods,
            shared: Arc::new(SharedHookState {
                hover_enabled: AtomicBool::new(true),
                hotkey_active: AtomicBool::new(false),
                screenshot_hotkey_active: AtomicBool::new(false),
                live_speech_hotkey_active: AtomicBool::new(false),
                mouse_hook_installed: AtomicBool::new(false),
                hook_thread_id: AtomicU32::new(0),
                interaction_gen,
                ready: SignalFlag::new(),
                stop: SignalFlag::new(),
                detector_state: Mutex::new(DetectorState {
                    detector: SelectionGestureDetector::default(),
                    own_lbutton_down: false,
                    excluded_lbutton_down: false,
                    down_root: 0,
                    down_fg: 0,
                    down_was_ibeam: false,
                    last_click_root: 0,
                }),
            }),
            running: false,
            event_tx: None,
            hook_thread: None,
            dispatch_thread: None,
        }
    }

    pub fn interaction_gen(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.shared.interaction_gen)
    }

    pub fn is_hotkey_active(&self) -> bool {
        self.shared.hotkey_active.load(Ordering::SeqCst)
    }

    pub fn is_screenshot_hotkey_active(&self) -> bool {
        self.shared.screenshot_hotkey_active.load(Ordering::SeqCst)
    }

    pub fn is_live_speech_hotkey_active(&self) -> bool {
        self.shared.live_speech_hotkey_active.load(Ordering::SeqCst)
    }

    pub fn is_mouse_hook_installed(&self) -> bool {
        self.shared.mouse_hook_installed.load(Ordering::SeqCst)
    }

    pub fn set_hover_enabled(&self, enabled: bool) {
        self.shared.hover_enabled.store(enabled, Ordering::SeqCst);
        if !enabled {
            let mut st = self
                .shared
                .detector_state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            st.detector.reset();
        }
    }

    /// Start the Win32 message-loop hook thread and event dispatcher thread.
    pub fn start(&mut self) -> bool {
        if self.running {
            return true;
        }

        self.shared.stop.clear();
        self.shared.ready.clear();
        self.shared.hotkey_active.store(false, Ordering::SeqCst);
        self.shared
            .screenshot_hotkey_active
            .store(false, Ordering::SeqCst);
        self.shared
            .live_speech_hotkey_active
            .store(false, Ordering::SeqCst);
        self.shared
            .mouse_hook_installed
            .store(false, Ordering::SeqCst);
        self.shared.hook_thread_id.store(0, Ordering::SeqCst);

        let (tx, rx) = mpsc::sync_channel::<RawHookEvent>(256);
        self.event_tx = Some(tx.clone());

        let dispatch_shared = Arc::clone(&self.shared);
        let dispatch_callbacks = self.callbacks.clone();
        let dispatch_handle = thread::Builder::new()
            .name("GlossaInputDispatcher".to_string())
            .spawn(move || dispatch_loop(dispatch_shared, dispatch_callbacks, rx));

        let hook_shared = Arc::clone(&self.shared);
        let hotkey_vk = self.hotkey_vk;
        let screenshot_vk = self.screenshot_hotkey_vk;
        let live_speech_vk = self.live_speech_hotkey_vk;
        let hotkey_mods = self.hotkey_modifiers;
        let hook_handle = thread::Builder::new()
            .name("GlossaWin32HookLoop".to_string())
            .spawn(move || {
                hook_loop(
                    hook_shared,
                    tx,
                    hotkey_vk,
                    screenshot_vk,
                    live_speech_vk,
                    hotkey_mods,
                )
            });

        match (dispatch_handle, hook_handle) {
            (Ok(dh), Ok(hh)) => {
                self.dispatch_thread = Some(dh);
                self.hook_thread = Some(hh);
            }
            (Ok(dh), Err(_)) => {
                self.dispatch_thread = Some(dh);
                self.stop();
                return false;
            }
            (Err(_), Ok(hh)) => {
                self.hook_thread = Some(hh);
                self.stop();
                return false;
            }
            (Err(_), Err(_)) => {
                self.event_tx = None;
                return false;
            }
        }

        self.shared.ready.wait_timeout(Duration::from_secs(3));

        let started = self.is_mouse_hook_installed()
            || self.is_hotkey_active()
            || self.is_screenshot_hotkey_active();
        self.running = started;

        if !started {
            self.stop();
            return false;
        }
        true
    }

    /// Unhook, unregister hotkeys, and cleanly join background threads.
    pub fn stop(&mut self) {
        self.shared.stop.set();

        let tid = self.shared.hook_thread_id.load(Ordering::SeqCst);
        if tid != 0 {
            for _ in 0..5 {
                if unsafe { PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_ok() {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
        }

        if let Some(tx) = self.event_tx.take() {
            let _ = tx.try_send(RawHookEvent {
                kind: HookEventKind::Stop,
                x: 0,
                y: 0,
                ts_secs: 0.0,
                gen: 0,
            });
            drop(tx);
        }

        if let Some(handle) = self.hook_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.dispatch_thread.take() {
            let _ = handle.join();
        }

        self.running = false;
        self.shared.hotkey_active.store(false, Ordering::SeqCst);
        self.shared
            .screenshot_hotkey_active
            .store(false, Ordering::SeqCst);
        self.shared
            .live_speech_hotkey_active
            .store(false, Ordering::SeqCst);
        self.shared
            .mouse_hook_installed
            .store(false, Ordering::SeqCst);
        self.shared.hook_thread_id.store(0, Ordering::SeqCst);
        if let Ok(mut st) = self.shared.detector_state.lock() {
            st.detector.reset();
            st.own_lbutton_down = false;
            st.excluded_lbutton_down = false;
            st.down_root = 0;
            st.down_fg = 0;
            st.down_was_ibeam = false;
            st.last_click_root = 0;
        }
    }
}

impl Drop for WindowsInputHookManager {
    fn drop(&mut self) {
        self.stop();
    }
}

unsafe fn install_ll_hook(
    hook_id: windows::Win32::UI::WindowsAndMessaging::WINDOWS_HOOK_ID,
    proc_fn: unsafe extern "system" fn(i32, WPARAM, LPARAM) -> LRESULT,
) -> Option<HHOOK> {
    if let Ok(h) = SetWindowsHookExW(hook_id, Some(proc_fn), HINSTANCE::default(), 0) {
        if !h.is_invalid() && !h.0.is_null() {
            return Some(h);
        }
    }
    if let Ok(hmod) = GetModuleHandleW(PCWSTR::null()) {
        if let Ok(h) = SetWindowsHookExW(hook_id, Some(proc_fn), HINSTANCE(hmod.0), 0) {
            if !h.is_invalid() && !h.0.is_null() {
                return Some(h);
            }
        }
    }
    None
}

fn hook_loop(
    shared: Arc<SharedHookState>,
    tx: SyncSender<RawHookEvent>,
    hotkey_vk: u32,
    screenshot_vk: u32,
    live_speech_vk: Option<u32>,
    hotkey_mods: u32,
) {
    ensure_per_monitor_dpi_aware_thread();
    let tid = unsafe { GetCurrentThreadId() };
    shared.hook_thread_id.store(tid, Ordering::SeqCst);

    let origin = Instant::now();
    let mut msg = MSG::default();
    unsafe {
        // Force creation of the thread message queue before signaling readiness.
        let _ = PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_NOREMOVE);
    }

    let hotkey_registered = unsafe {
        RegisterHotKey(
            HWND::default(),
            HOTKEY_ID,
            HOT_KEY_MODIFIERS(hotkey_mods),
            hotkey_vk,
        )
        .is_ok()
    };

    let screenshot_registered = unsafe {
        RegisterHotKey(
            HWND::default(),
            SCREENSHOT_HOTKEY_ID,
            HOT_KEY_MODIFIERS(hotkey_mods),
            screenshot_vk,
        )
        .is_ok()
    };

    let live_speech_registered = match live_speech_vk {
        Some(vk) if vk != hotkey_vk && vk != screenshot_vk => unsafe {
            RegisterHotKey(
                HWND::default(),
                LIVE_SPEECH_HOTKEY_ID,
                HOT_KEY_MODIFIERS(hotkey_mods),
                vk,
            )
            .is_ok()
        },
        _ => false,
    };

    let fallback_hotkey_vk = if !hotkey_registered {
        Some(hotkey_vk)
    } else {
        None
    };
    let fallback_screenshot_vk = if !screenshot_registered && screenshot_vk != hotkey_vk {
        Some(screenshot_vk)
    } else {
        None
    };
    let fallback_live_speech_vk = match live_speech_vk {
        Some(vk) if !live_speech_registered && vk != hotkey_vk && vk != screenshot_vk => Some(vk),
        _ => None,
    };

    // Populate thread-local state before installing hooks so callbacks see valid state immediately.
    HOOK_TLS.with(|cell| {
        *cell.borrow_mut() = Some(HookThreadLocal {
            tx: tx.clone(),
            interaction_gen: Arc::clone(&shared.interaction_gen),
            origin,
            mouse_hook: HHOOK::default(),
            kbd_hook: HHOOK::default(),
            hotkey_modifiers: hotkey_mods,
            fallback_hotkey_vk,
            fallback_screenshot_vk,
            fallback_live_speech_vk,
            hotkey_latched: false,
            screenshot_latched: false,
            live_speech_latched: false,
        });
    });

    let kbd_hook = if fallback_hotkey_vk.is_some()
        || fallback_screenshot_vk.is_some()
        || fallback_live_speech_vk.is_some()
    {
        unsafe { install_ll_hook(WH_KEYBOARD_LL, low_level_keyboard_proc) }
    } else {
        None
    };
    if let Some(h) = kbd_hook {
        HOOK_TLS.with(|cell| {
            if let Some(tls) = cell.borrow_mut().as_mut() {
                tls.kbd_hook = h;
            }
        });
    }

    let mouse_hook = unsafe { install_ll_hook(WH_MOUSE_LL, low_level_mouse_proc) };
    if let Some(h) = mouse_hook {
        HOOK_TLS.with(|cell| {
            if let Some(tls) = cell.borrow_mut().as_mut() {
                tls.mouse_hook = h;
            }
        });
    }

    shared
        .mouse_hook_installed
        .store(mouse_hook.is_some(), Ordering::SeqCst);
    shared.hotkey_active.store(
        hotkey_registered || (kbd_hook.is_some() && fallback_hotkey_vk.is_some()),
        Ordering::SeqCst,
    );
    shared.screenshot_hotkey_active.store(
        screenshot_registered || (kbd_hook.is_some() && fallback_screenshot_vk.is_some()),
        Ordering::SeqCst,
    );
    shared.live_speech_hotkey_active.store(
        live_speech_registered || (kbd_hook.is_some() && fallback_live_speech_vk.is_some()),
        Ordering::SeqCst,
    );

    shared.ready.set();

    while !shared.stop.is_set() {
        let ret = unsafe { GetMessageW(&mut msg, HWND::default(), 0, 0) };
        if ret.0 <= 0 {
            break;
        }
        if msg.message == WM_HOTKEY {
            let ts_secs = origin.elapsed().as_secs_f64();
            if msg.wParam.0 == HOTKEY_ID as usize {
                let _ = tx.try_send(RawHookEvent {
                    kind: HookEventKind::Hotkey,
                    x: 0,
                    y: 0,
                    ts_secs,
                    gen: 0,
                });
            } else if msg.wParam.0 == SCREENSHOT_HOTKEY_ID as usize {
                let _ = tx.try_send(RawHookEvent {
                    kind: HookEventKind::ScreenshotHotkey,
                    x: 0,
                    y: 0,
                    ts_secs,
                    gen: 0,
                });
            } else if msg.wParam.0 == LIVE_SPEECH_HOTKEY_ID as usize {
                let _ = tx.try_send(RawHookEvent {
                    kind: HookEventKind::LiveSpeechHotkey,
                    x: 0,
                    y: 0,
                    ts_secs,
                    gen: 0,
                });
            }
        }
    }

    // Cleanup hooks and hotkeys on the thread that created them.
    if let Some(h) = mouse_hook {
        unsafe {
            let _ = UnhookWindowsHookEx(h);
        }
    }
    if let Some(h) = kbd_hook {
        unsafe {
            let _ = UnhookWindowsHookEx(h);
        }
    }
    if hotkey_registered {
        unsafe {
            let _ = UnregisterHotKey(HWND::default(), HOTKEY_ID);
        }
    }
    if screenshot_registered {
        unsafe {
            let _ = UnregisterHotKey(HWND::default(), SCREENSHOT_HOTKEY_ID);
        }
    }
    if live_speech_registered {
        unsafe {
            let _ = UnregisterHotKey(HWND::default(), LIVE_SPEECH_HOTKEY_ID);
        }
    }

    HOOK_TLS.with(|cell| {
        *cell.borrow_mut() = None;
    });

    shared.mouse_hook_installed.store(false, Ordering::SeqCst);
    shared.hotkey_active.store(false, Ordering::SeqCst);
    shared
        .screenshot_hotkey_active
        .store(false, Ordering::SeqCst);
    shared
        .live_speech_hotkey_active
        .store(false, Ordering::SeqCst);
    shared.hook_thread_id.store(0, Ordering::SeqCst);
    shared.ready.set();
}

fn dispatch_loop(
    shared: Arc<SharedHookState>,
    callbacks: HookCallbacks,
    rx: mpsc::Receiver<RawHookEvent>,
) {
    ensure_per_monitor_dpi_aware_thread();
    while !shared.stop.is_set() {
        let event = match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(ev) => ev,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };

        match event.kind {
            HookEventKind::Stop => break,
            HookEventKind::Hotkey => {
                let (cx, cy) = get_cursor_pos();
                (callbacks.on_hotkey)(cx, cy);
            }
            HookEventKind::ScreenshotHotkey => {
                let (cx, cy) = get_cursor_pos();
                (callbacks.on_screenshot_hotkey)(cx, cy);
            }
            HookEventKind::LiveSpeechHotkey => {
                let (cx, cy) = get_cursor_pos();
                (callbacks.on_live_speech_hotkey)(cx, cy);
            }
            HookEventKind::Wheel => {
                let root = get_root_window_at(event.x, event.y);
                if !is_own_process_window(root) {
                    (callbacks.on_dismiss)(event.x, event.y, "wheel");
                }
            }
            HookEventKind::RButtonDown => {
                let root = get_root_window_at(event.x, event.y);
                if !is_own_process_window(root) {
                    let cls = get_window_class_name(root);
                    if !is_tray_window_class(&cls) {
                        (callbacks.on_dismiss)(event.x, event.y, "rbuttondown");
                    }
                }
            }
            HookEventKind::LButtonDown => {
                let root = get_root_window_at(event.x, event.y);
                let is_own = is_own_process_window(root);
                if !is_own {
                    (callbacks.on_dismiss)(event.x, event.y, "lbuttondown");
                }
                let hover_enabled = shared.hover_enabled.load(Ordering::SeqCst);
                let fg = if !is_own && hover_enabled {
                    get_foreground_window()
                } else {
                    0
                };
                let excluded_down = !is_own
                    && hover_enabled
                    && (is_excluded_window(root)
                        || (fg != 0 && fg != root && is_excluded_window(fg)));
                let mut st = shared
                    .detector_state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if is_own {
                    st.own_lbutton_down = true;
                    st.excluded_lbutton_down = false;
                    st.down_root = 0;
                    st.down_fg = 0;
                    st.down_was_ibeam = false;
                    st.last_click_root = 0;
                    st.detector.reset();
                } else if excluded_down {
                    st.own_lbutton_down = false;
                    st.excluded_lbutton_down = true;
                    st.down_root = 0;
                    st.down_fg = 0;
                    st.down_was_ibeam = false;
                    st.last_click_root = 0;
                    st.detector.reset();
                } else if !hover_enabled {
                    st.own_lbutton_down = false;
                    st.excluded_lbutton_down = false;
                    st.down_root = 0;
                    st.down_fg = 0;
                    st.down_was_ibeam = false;
                    st.last_click_root = 0;
                    st.detector.reset();
                } else {
                    st.own_lbutton_down = false;
                    st.excluded_lbutton_down = false;
                    // Never form a double-click across two different windows (e.g. clicking an
                    // image in WeChat chat and immediately clicking the newly opened Image Viewer).
                    if st.last_click_root != 0 && root != st.last_click_root {
                        st.detector.reset();
                    }
                    st.down_root = root;
                    st.down_fg = fg;
                    st.down_was_ibeam = is_ibeam_cursor();
                    st.detector.on_lbutton_down(event.x, event.y, event.ts_secs);
                }
            }
            HookEventKind::LButtonUp => {
                let hover_enabled = shared.hover_enabled.load(Ordering::SeqCst);
                let (down_root, down_fg, down_was_ibeam) = {
                    let mut st = shared
                        .detector_state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if st.own_lbutton_down || st.excluded_lbutton_down {
                        st.own_lbutton_down = false;
                        st.excluded_lbutton_down = false;
                        st.down_root = 0;
                        st.down_fg = 0;
                        st.down_was_ibeam = false;
                        st.detector.reset();
                        continue;
                    }
                    if !hover_enabled {
                        st.down_root = 0;
                        st.down_fg = 0;
                        st.down_was_ibeam = false;
                        st.detector.reset();
                        continue;
                    }
                    (st.down_root, st.down_fg, st.down_was_ibeam)
                };

                let root = get_root_window_at(event.x, event.y);
                let fg = get_foreground_window();
                let up_is_ibeam = is_ibeam_cursor();
                if is_own_process_window(root)
                    || is_excluded_window(root)
                    || (fg != 0 && fg != root && is_excluded_window(fg))
                    || (down_root != 0 && root != down_root)
                {
                    let mut st = shared
                        .detector_state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    st.last_click_root = 0;
                    st.detector.reset();
                    continue;
                }

                let mut gesture = {
                    let mut st = shared
                        .detector_state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    st.last_click_root = root;
                    st.detector.on_lbutton_up(event.x, event.y, event.ts_secs)
                };
                if gesture.is_none() {
                    let shift_down =
                        unsafe { (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16) & 0x8000 != 0 };
                    if shift_down {
                        gesture = Some("shift_click");
                    }
                }
                let Some(gesture_kind) = gesture else {
                    continue;
                };

                let proc_name = get_window_process_name(root);
                let in_chat_app = is_chat_app_process(&proc_name);
                if !should_trigger_selection_capture(
                    gesture_kind,
                    down_was_ibeam || up_is_ibeam,
                    in_chat_app,
                ) {
                    continue;
                }

                if is_non_content_hit(root, event.x, event.y) {
                    continue;
                }

                // Give the target application time to finalize selection — or open a new window
                // (e.g. double-clicking an image in WeChat/QQ or a file in Explorer).
                let settle_ms = match gesture_kind {
                    "double_click" | "triple_click" => 60,
                    _ => 35,
                };
                if shared.stop.wait_timeout(Duration::from_millis(settle_ms)) {
                    break;
                }

                // Abort if the user already clicked or scrolled elsewhere while settling
                // (e.g., 3rd click of a triple-click or immediate dismissal).
                if shared.interaction_gen.load(Ordering::Acquire) != event.gen {
                    continue;
                }

                // Abort if the click/double-click opened or focused a different window (such as
                // WeChat's Image Viewer popping up after clicking an image in chat).
                let fg_after = get_foreground_window();
                let root_after = get_root_window_at(event.x, event.y);
                let window_switched = fg_after != fg
                    || root_after != root
                    || (down_fg != 0 && down_fg == down_root && fg_after != down_fg);
                if window_switched
                    || is_own_process_window(fg_after)
                    || is_excluded_window(fg_after)
                    || is_excluded_window(root_after)
                {
                    let mut st = shared
                        .detector_state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    st.last_click_root = 0;
                    st.detector.reset();
                    continue;
                }

                (callbacks.on_mouse_selection)(event.x, event.y);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noop_callbacks() -> HookCallbacks {
        HookCallbacks {
            on_mouse_selection: Arc::new(|_, _| {}),
            on_hotkey: Arc::new(|_, _| {}),
            on_screenshot_hotkey: Arc::new(|_, _| {}),
            on_live_speech_hotkey: Arc::new(|_, _| {}),
            on_dismiss: Arc::new(|_, _, _| {}),
        }
    }

    #[test]
    fn excluded_window_classes_exact_15_parity() {
        assert_eq!(EXCLUDED_WINDOW_CLASSES.len(), 15);
        for cls in [
            "ConsoleWindowClass",
            "CASCADIA_HOSTING_WINDOW_CLASS",
            "mintty",
            "Alacritty",
            "WezTerm",
            "PuTTY",
            "VirtualConsoleClass",
            "kitty",
            "ghostty",
            "Shell_TrayWnd",
            "Shell_SecondaryTrayWnd",
            "Progman",
            "WorkerW",
            "NotifyIconOverflowWindow",
            "TaskListThumbnailWnd",
        ] {
            assert!(is_excluded_window_class(cls), "expected {cls} excluded");
        }
        assert!(!is_excluded_window_class("Chrome_WidgetWin_1"));
        assert!(!is_excluded_window_class("Notepad"));
        assert!(!is_excluded_window(0));
        assert!(!is_non_content_hit(0, 0, 0));
    }

    #[test]
    fn excluded_process_names_cover_screenshot_and_drawing_tools() {
        for proc_name in [
            "Snipaste.exe",
            "ScreenClippingHost.exe",
            "SnippingTool.exe",
            "ShareX.exe",
            "PixPin.exe",
            "Greenshot.exe",
            "Lightshot.exe",
            "FSCapture.exe",
            "flameshot.exe",
            "bandicam.exe",
            "obs64.exe",
            "mspaint.exe",
            "Photoshop.exe",
            "Figma.exe",
            "blender.exe",
            "mstsc.exe",
            r"C:\Program Files\Snipaste\Snipaste.exe",
        ] {
            assert!(
                is_excluded_process_name(proc_name),
                "expected {proc_name} excluded"
            );
        }

        for allowed in ["chrome.exe", "notepad.exe", "Code.exe", "msedge.exe", ""] {
            assert!(
                !is_excluded_process_name(allowed),
                "expected {allowed} allowed"
            );
        }

        assert_eq!(get_window_process_name(0), "");
    }

    #[test]
    fn selection_gesture_detector_drag() {
        let mut detector = SelectionGestureDetector::new(12.0, 40.0, 10_000.0, 8.0, Some(400));

        // Valid drag: 30px over 120ms
        detector.on_lbutton_down(100, 100, 1.000);
        assert_eq!(detector.on_lbutton_up(130, 100, 1.120), Some("drag"));

        // Too short distance: 5px over 120ms -> None
        detector.on_lbutton_down(200, 200, 2.000);
        assert_eq!(detector.on_lbutton_up(205, 200, 2.120), None);

        // Too fast duration: 50px over 10ms -> None
        detector.on_lbutton_down(300, 300, 3.000);
        assert_eq!(detector.on_lbutton_up(350, 300, 3.010), None);

        // Too long duration: 50px over 11.5s -> None
        detector.on_lbutton_down(400, 400, 4.000);
        assert_eq!(detector.on_lbutton_up(450, 400, 15.500), None);
    }

    #[test]
    fn selection_gesture_detector_double_click() {
        let mut detector = SelectionGestureDetector::new(12.0, 40.0, 10_000.0, 8.0, Some(400));

        // First click
        detector.on_lbutton_down(100, 100, 1.000);
        assert_eq!(detector.on_lbutton_up(100, 100, 1.020), None);

        // Second click within 200ms and ~3.6px -> double_click
        detector.on_lbutton_down(103, 102, 1.200);
        assert_eq!(detector.on_lbutton_up(103, 102, 1.220), Some("double_click"));

        // 3rd click within double-click window selects a sentence/paragraph -> triple_click
        detector.on_lbutton_down(103, 102, 1.300);
        assert_eq!(detector.on_lbutton_up(103, 102, 1.320), Some("triple_click"));

        // 4th click starts a new sequence
        detector.on_lbutton_down(103, 102, 1.380);
        assert_eq!(detector.on_lbutton_up(103, 102, 1.400), None);

        // Click too far away (>8px) -> None
        detector.on_lbutton_down(120, 102, 1.460);
        assert_eq!(detector.on_lbutton_up(120, 102, 1.480), None);

        // Click too slow (>400ms) -> None
        detector.on_lbutton_down(120, 102, 2.100);
        assert_eq!(detector.on_lbutton_up(120, 102, 2.120), None);
    }

    #[test]
    fn hook_manager_start_and_stop_cleanly() {
        // Use rarely used F23 / F24 / F22 keys so we don't collide with existing Ctrl+Alt+D/S/L apps.
        let mut mgr = WindowsInputHookManager::with_all_hotkeys_and_gen(
            noop_callbacks(),
            0x86,
            0x87,
            Some(0x85),
            Arc::new(AtomicU64::new(0)),
        );
        assert!(mgr.start());
        assert!(mgr.is_mouse_hook_installed());
        assert!(mgr.is_hotkey_active());
        assert!(mgr.is_screenshot_hotkey_active());
        assert!(mgr.is_live_speech_hotkey_active());

        mgr.set_hover_enabled(false);
        mgr.set_hover_enabled(true);

        mgr.stop();
        assert!(!mgr.is_mouse_hook_installed());
        assert!(!mgr.is_hotkey_active());
        assert!(!mgr.is_screenshot_hotkey_active());
        assert!(!mgr.is_live_speech_hotkey_active());
    }

    #[test]
    fn excluded_image_viewers_block_wechat_preview_without_blocking_chat() {
        assert!(is_excluded_image_viewer_title("Weixin.exe", "图片查看"));
        assert!(is_excluded_image_viewer_title("WeChat.exe", "图片和视频"));
        assert!(is_excluded_image_viewer_title(
            r"C:\Program Files\Tencent\Weixin\Weixin.exe",
            "Image Viewer"
        ));
        assert!(!is_excluded_image_viewer_title("Weixin.exe", "微信"));
        assert!(!is_excluded_image_viewer_title("WeChat.exe", "WeChat"));
        assert!(!is_excluded_image_viewer_title("chrome.exe", "Image Viewer"));
        assert!(is_excluded_process_name("Photos.exe"));
        assert!(is_excluded_process_name("Honeyview.exe"));

        // Double-click requires an I-beam cursor everywhere (blocks picture double-clicks in WeChat).
        assert!(!should_trigger_selection_capture("double_click", false, true));
        assert!(!should_trigger_selection_capture("double_click", false, false));
        assert!(should_trigger_selection_capture("double_click", true, true));
        assert!(should_trigger_selection_capture("double_click", true, false));

        // Dragging inside chat apps requires an I-beam cursor (blocks panning WeChat Image Viewer),
        // while still allowing drags over text in chat and general apps.
        assert!(!should_trigger_selection_capture("drag", false, true));
        assert!(should_trigger_selection_capture("drag", true, true));
        assert!(should_trigger_selection_capture("drag", false, false));
    }
}
