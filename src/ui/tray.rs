//! Native Win32 system tray icon and context menu for Glossa.

use crate::models::ThemeMode;

#[cfg(windows)]
mod win32_tray {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::mpsc::{self, Sender};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{
        BOOL, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::{
        CreateBitmap, CreateDIBSection, DeleteObject, GetDC, ReleaseDC, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
        NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
        DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, FindWindowW, GetCursorPos,
        GetMessageW, GetWindowLongPtrW, KillTimer, PostMessageW, PostQuitMessage, RegisterClassW,
        RegisterWindowMessageW, SetForegroundWindow, SetMenuDefaultItem, SetTimer,
        SetWindowLongPtrW, TrackPopupMenu, TranslateMessage, CREATESTRUCTW, GWLP_USERDATA, HICON,
        HMENU, ICONINFO, MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, TPM_BOTTOMALIGN,
        TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WM_APP, WM_CANCELMODE,
        WM_CLOSE, WM_CONTEXTMENU, WM_CREATE, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL,
        WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_OVERLAPPEDWINDOW,
    };

    use super::render_glossa_icon_bgra;
    use crate::models::{AppConfig, AppEvent, ThemeMode, UiLanguage};
    use crate::ui::i18n::tr;

    const TRAY_UID: u32 = 1;
    const WM_TRAY_ICON: u32 = WM_APP + 1;
    const WM_TRAY_SYNC: u32 = WM_APP + 2;
    const WM_TRAY_STOP: u32 = WM_APP + 3;
    const WM_TRAY_OPEN_EXISTING: u32 = WM_APP + 4;
    const TIMER_RETRY_TRAY: usize = 1;
    const MAX_TRAY_ADD_RETRIES: u8 = 30;

    const ID_OPEN: usize = 1001;
    const ID_SCREENSHOT: usize = 1002;
    const ID_HOVER: usize = 1003;
    const ID_AUTO_SCREENSHOT: usize = 1004;
    const ID_AUTOSTART: usize = 1005;
    const ID_THEME: usize = 1006;
    const ID_UI_LANGUAGE: usize = 1009;
    const ID_SETTINGS: usize = 1007;
    const ID_QUIT: usize = 1008;

    #[derive(Debug, Clone)]
    struct TrayMenuState {
        enable_hover_icon: bool,
        auto_translate_screenshot: bool,
        auto_start: bool,
        theme: ThemeMode,
        ui_language: UiLanguage,
        hotkey_display: String,
        screenshot_hotkey_display: String,
    }

    impl TrayMenuState {
        fn from_config(cfg: &AppConfig) -> Self {
            Self {
                enable_hover_icon: cfg.enable_hover_icon,
                auto_translate_screenshot: cfg.auto_translate_screenshot,
                auto_start: cfg.auto_start,
                theme: cfg.theme,
                ui_language: cfg.ui_language,
                hotkey_display: if cfg.hotkey_display.trim().is_empty() {
                    "Ctrl+Alt+D".to_owned()
                } else {
                    cfg.hotkey_display.clone()
                },
                screenshot_hotkey_display: if cfg.screenshot_hotkey_display.trim().is_empty() {
                    "Ctrl+Alt+S".to_owned()
                } else {
                    cfg.screenshot_hotkey_display.clone()
                },
            }
        }

        fn tooltip(&self) -> String {
            match self.ui_language {
                UiLanguage::Zh => format!(
                    "Glossa · {} 翻译 · {} 截图翻译",
                    self.hotkey_display, self.screenshot_hotkey_display
                ),
                UiLanguage::En => format!(
                    "Glossa · {} translate · {} screenshot",
                    self.hotkey_display, self.screenshot_hotkey_display
                ),
            }
        }
    }

    struct WindowContext {
        state: Arc<Mutex<TrayMenuState>>,
        tx: Sender<AppEvent>,
        wake_ui: Arc<dyn Fn() + Send + Sync>,
        icon: HICON,
        icon_theme: ThemeMode,
        taskbar_created_msg: u32,
        icon_added: bool,
        add_retries: u8,
        in_menu: bool,
        deferred_stop: bool,
    }

    impl WindowContext {
        fn emit(&self, ev: AppEvent) {
            let _ = self.tx.send(ev);
            (self.wake_ui)();
        }

        unsafe fn ensure_icon(&mut self, theme: ThemeMode) -> HICON {
            if self.icon.is_invalid() || self.icon_theme != theme {
                if !self.icon.is_invalid() {
                    let _ = DestroyIcon(self.icon);
                }
                self.icon = create_glossa_hicon(theme).unwrap_or_default();
                self.icon_theme = theme;
            }
            self.icon
        }

        unsafe fn add_or_update_tray_icon(&mut self, hwnd: HWND, force_add: bool) {
            let snapshot = self
                .state
                .lock()
                .map(|g| g.clone())
                .unwrap_or_else(|e| e.into_inner().clone());
            let hicon = self.ensure_icon(snapshot.theme);

            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: TRAY_UID,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
                uCallbackMessage: WM_TRAY_ICON,
                hIcon: hicon,
                ..Default::default()
            };
            write_wide_tip(&mut nid.szTip, &snapshot.tooltip());

            if force_add || !self.icon_added {
                self.icon_added = Shell_NotifyIconW(NIM_ADD, &nid).as_bool();
                if self.icon_added {
                    self.add_retries = 0;
                    let _ = KillTimer(hwnd, TIMER_RETRY_TRAY);
                } else if self.add_retries < MAX_TRAY_ADD_RETRIES {
                    self.add_retries += 1;
                    let _ = SetTimer(hwnd, TIMER_RETRY_TRAY, 2000, None);
                }
            } else {
                let ok = Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool();
                if !ok {
                    self.icon_added = Shell_NotifyIconW(NIM_ADD, &nid).as_bool();
                    if !self.icon_added && self.add_retries < MAX_TRAY_ADD_RETRIES {
                        self.add_retries += 1;
                        let _ = SetTimer(hwnd, TIMER_RETRY_TRAY, 2000, None);
                    }
                }
            }
        }

        unsafe fn remove_tray_icon(&mut self, hwnd: HWND) {
            if self.icon_added {
                let nid = NOTIFYICONDATAW {
                    cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: hwnd,
                    uID: TRAY_UID,
                    ..Default::default()
                };
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                self.icon_added = false;
            }
            if !self.icon.is_invalid() {
                let _ = DestroyIcon(self.icon);
                self.icon = HICON::default();
            }
        }

        // Detached popup menu helper: does NOT hold a &mut WindowContext reference across
        // TrackPopupMenu's nested Win32 modal message loop (prevents re-entrancy UB / UAF).
        unsafe fn show_context_menu_detached(
            hwnd: HWND,
            state: Arc<Mutex<TrayMenuState>>,
            tx: Sender<AppEvent>,
            wake_ui: Arc<dyn Fn() + Send + Sync>,
        ) {
            let snapshot = state
                .lock()
                .map(|g| g.clone())
                .unwrap_or_else(|e| e.into_inner().clone());

            let Ok(hmenu) = CreatePopupMenu() else {
                return;
            };

            let lang = snapshot.ui_language;
            let open_txt = to_wide(tr(lang, "打开 Glossa", "Open Glossa"));
            let screenshot_txt = to_wide(&format!(
                "{} ({})",
                tr(lang, "截图翻译", "Screenshot Translate"),
                snapshot.screenshot_hotkey_display
            ));
            let hover_txt = to_wide(tr(lang, "划词悬浮图标", "Hover icon on selection"));
            let auto_ss_txt = to_wide(tr(
                lang,
                "自动翻译剪贴板截图",
                "Auto-translate screenshots",
            ));
            let autostart_txt = to_wide(tr(
                lang,
                "开机自动启动",
                "Launch at Windows startup",
            ));
            let theme_txt = to_wide(tr(lang, "曜石深色主题", "Obsidian Slate theme"));
            let lang_txt = to_wide(tr(
                lang,
                "界面语言：切换为 English",
                "UI Language: Switch to 简体中文",
            ));
            let settings_txt = to_wide(tr(lang, "设置...", "Settings..."));
            let quit_txt = to_wide(tr(lang, "退出 Glossa", "Quit Glossa"));

            let check_flag = |checked: bool| {
                MF_STRING | if checked { MF_CHECKED } else { MF_UNCHECKED }
            };

            let _ = AppendMenuW(hmenu, MF_STRING, ID_OPEN, PCWSTR(open_txt.as_ptr()));
            let _ = SetMenuDefaultItem(hmenu, ID_OPEN as u32, 0);
            let _ = AppendMenuW(
                hmenu,
                MF_STRING,
                ID_SCREENSHOT,
                PCWSTR(screenshot_txt.as_ptr()),
            );
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(
                hmenu,
                check_flag(snapshot.enable_hover_icon),
                ID_HOVER,
                PCWSTR(hover_txt.as_ptr()),
            );
            let _ = AppendMenuW(
                hmenu,
                check_flag(snapshot.auto_translate_screenshot),
                ID_AUTO_SCREENSHOT,
                PCWSTR(auto_ss_txt.as_ptr()),
            );
            let _ = AppendMenuW(
                hmenu,
                check_flag(snapshot.auto_start),
                ID_AUTOSTART,
                PCWSTR(autostart_txt.as_ptr()),
            );
            let _ = AppendMenuW(
                hmenu,
                check_flag(snapshot.theme == ThemeMode::Dark),
                ID_THEME,
                PCWSTR(theme_txt.as_ptr()),
            );
            let _ = AppendMenuW(
                hmenu,
                MF_STRING,
                ID_UI_LANGUAGE,
                PCWSTR(lang_txt.as_ptr()),
            );
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(hmenu, MF_STRING, ID_SETTINGS, PCWSTR(settings_txt.as_ptr()));
            let _ = AppendMenuW(hmenu, MF_STRING, ID_QUIT, PCWSTR(quit_txt.as_ptr()));

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(hwnd);

            let cmd = TrackPopupMenu(
                hmenu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
                pt.x,
                pt.y,
                0,
                hwnd,
                None,
            );
            let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(hmenu);

            let emit = |ev: AppEvent| {
                let _ = tx.send(ev);
                (wake_ui)();
            };
            match cmd.0 as usize {
                ID_OPEN => emit(AppEvent::TrayOpen),
                ID_SCREENSHOT => emit(AppEvent::TrayScreenshot),
                ID_HOVER => emit(AppEvent::TrayToggleHover(!snapshot.enable_hover_icon)),
                ID_AUTO_SCREENSHOT => emit(AppEvent::TrayToggleAutoScreenshot(
                    !snapshot.auto_translate_screenshot,
                )),
                ID_AUTOSTART => emit(AppEvent::TrayToggleAutostart(!snapshot.auto_start)),
                ID_THEME => emit(AppEvent::TrayToggleTheme),
                ID_UI_LANGUAGE => emit(AppEvent::TrayToggleUiLanguage),
                ID_SETTINGS => emit(AppEvent::TrayOpenSettings),
                ID_QUIT => emit(AppEvent::TrayQuit),
                _ => {}
            }
        }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn write_wide_tip(dst: &mut [u16; 128], text: &str) {
        dst.fill(0);
        for (slot, unit) in dst.iter_mut().take(127).zip(text.encode_utf16()) {
            *slot = unit;
        }
    }

    unsafe fn create_glossa_hicon(theme: ThemeMode) -> Option<HICON> {
        let pixels = render_glossa_icon_bgra(theme);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: 32,
                biHeight: -32, // Top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let hdc = GetDC(HWND::default());
        let mut bits: *mut c_void = std::ptr::null_mut();
        let color_bmp_res = CreateDIBSection(
            hdc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits,
            HANDLE::default(),
            0,
        );
        if !hdc.is_invalid() {
            let _ = ReleaseDC(HWND::default(), hdc);
        }

        let color_bmp: HBITMAP = color_bmp_res.ok()?;
        if bits.is_null() {
            let _ = DeleteObject(HGDIOBJ(color_bmp.0));
            return None;
        }
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u8, pixels.len());

        // Monochrome mask (zeroed) lets the 32-bit DIB alpha channel drive transparency cleanly.
        let mask_bmp = CreateBitmap(32, 32, 1, 1, None);
        if mask_bmp.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(color_bmp.0));
            return None;
        }

        let icon_info = ICONINFO {
            fIcon: BOOL(1),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let hicon = CreateIconIndirect(&icon_info).ok();

        let _ = DeleteObject(HGDIOBJ(color_bmp.0));
        let _ = DeleteObject(HGDIOBJ(mask_bmp.0));

        hicon
    }

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_CREATE {
            let cs = lparam.0 as *const CREATESTRUCTW;
            if !cs.is_null() {
                let ctx_ptr = (*cs).lpCreateParams as isize;
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, ctx_ptr);
                if ctx_ptr != 0 {
                    let ctx = &mut *(ctx_ptr as *mut WindowContext);
                    ctx.add_or_update_tray_icon(hwnd, true);
                }
            }
            return LRESULT(0);
        }

        let ctx_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowContext;
        if !ctx_ptr.is_null() {
            let taskbar_msg = (*ctx_ptr).taskbar_created_msg;
            if taskbar_msg != 0 && msg == taskbar_msg {
                (*ctx_ptr).add_or_update_tray_icon(hwnd, true);
                return LRESULT(0);
            }

            match msg {
                WM_TRAY_ICON => {
                    let event = (lparam.0 & 0xFFFF) as u32;
                    match event {
                        WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                            (*ctx_ptr).emit(AppEvent::TrayOpen);
                        }
                        WM_RBUTTONUP | WM_CONTEXTMENU => {
                            if !(*ctx_ptr).in_menu {
                                (*ctx_ptr).in_menu = true;
                                let state = Arc::clone(&(*ctx_ptr).state);
                                let tx = (*ctx_ptr).tx.clone();
                                let wake_ui = Arc::clone(&(*ctx_ptr).wake_ui);
                                // No WindowContext reference is live across TrackPopupMenu.
                                WindowContext::show_context_menu_detached(hwnd, state, tx, wake_ui);
                                let after_ptr =
                                    GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowContext;
                                if !after_ptr.is_null() {
                                    (*after_ptr).in_menu = false;
                                    if (*after_ptr).deferred_stop {
                                        (*after_ptr).remove_tray_icon(hwnd);
                                        let _ = DestroyWindow(hwnd);
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                    return LRESULT(0);
                }
                WM_TRAY_SYNC => {
                    (*ctx_ptr).add_or_update_tray_icon(hwnd, false);
                    return LRESULT(0);
                }
                WM_TRAY_OPEN_EXISTING => {
                    (*ctx_ptr).emit(AppEvent::TrayOpen);
                    return LRESULT(0);
                }
                WM_TIMER => {
                    if wparam.0 == TIMER_RETRY_TRAY {
                        if !(*ctx_ptr).icon_added {
                            (*ctx_ptr).add_or_update_tray_icon(hwnd, true);
                        } else {
                            let _ = KillTimer(hwnd, TIMER_RETRY_TRAY);
                        }
                    }
                    return LRESULT(0);
                }
                WM_TRAY_STOP | WM_CLOSE => {
                    if (*ctx_ptr).in_menu {
                        (*ctx_ptr).deferred_stop = true;
                        let _ = PostMessageW(hwnd, WM_CANCELMODE, WPARAM(0), LPARAM(0));
                    } else {
                        (*ctx_ptr).remove_tray_icon(hwnd);
                        let _ = DestroyWindow(hwnd);
                    }
                    return LRESULT(0);
                }
                WM_DESTROY => {
                    (*ctx_ptr).remove_tray_icon(hwnd);
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(ctx_ptr));
                    PostQuitMessage(0);
                    return LRESULT(0);
                }
                _ => {}
            }
        }

        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    /// Native Windows notification-area tray host running on a dedicated Win32 message thread.
    pub struct GlossaTray {
        state: Arc<Mutex<TrayMenuState>>,
        hwnd_raw: Arc<AtomicIsize>,
        worker: Option<JoinHandle<()>>,
    }

    impl GlossaTray {
        /// Spawn the Win32 tray message thread and register the Glossa notification icon.
        pub fn start(
            initial_cfg: &AppConfig,
            tx: Sender<AppEvent>,
            wake_ui: Arc<dyn Fn() + Send + Sync>,
        ) -> Self {
            let state = Arc::new(Mutex::new(TrayMenuState::from_config(initial_cfg)));
            let hwnd_raw = Arc::new(AtomicIsize::new(0));
            let (ready_tx, ready_rx) = mpsc::channel::<()>();

            let thread_state = Arc::clone(&state);
            let thread_hwnd = Arc::clone(&hwnd_raw);

            let worker = thread::Builder::new()
                .name("glossa-tray".to_owned())
                .spawn(move || unsafe {
                    let hmod = match GetModuleHandleW(PCWSTR::null()) {
                        Ok(m) => m,
                        Err(_) => {
                            let _ = ready_tx.send(());
                            return;
                        }
                    };
                    let hinst = HINSTANCE::from(hmod);
                    let class_name = w!("GlossaRustTrayWindowClass");

                    let wc = WNDCLASSW {
                        lpfnWndProc: Some(tray_wnd_proc),
                        hInstance: hinst,
                        lpszClassName: class_name,
                        ..Default::default()
                    };
                    let _ = RegisterClassW(&wc);

                    let initial_theme = thread_state
                        .lock()
                        .map(|g| g.theme)
                        .unwrap_or(ThemeMode::Light);
                    let taskbar_created_msg = RegisterWindowMessageW(w!("TaskbarCreated"));

                    let ctx_box = Box::new(WindowContext {
                        state: thread_state,
                        tx,
                        wake_ui,
                        icon: HICON::default(),
                        icon_theme: initial_theme,
                        taskbar_created_msg,
                        icon_added: false,
                        add_retries: 0,
                        in_menu: false,
                        deferred_stop: false,
                    });
                    let ctx_raw = Box::into_raw(ctx_box);

                    let hwnd = match CreateWindowExW(
                        WINDOW_EX_STYLE(0),
                        class_name,
                        w!("Glossa Tray"),
                        WS_OVERLAPPEDWINDOW,
                        0,
                        0,
                        0,
                        0,
                        HWND::default(),
                        HMENU::default(),
                        hinst,
                        Some(ctx_raw as *const c_void),
                    ) {
                        Ok(h) => h,
                        Err(_) => {
                            drop(Box::from_raw(ctx_raw));
                            let _ = ready_tx.send(());
                            return;
                        }
                    };

                    thread_hwnd.store(hwnd.0 as isize, Ordering::Release);
                    let _ = ready_tx.send(());

                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }

                    thread_hwnd.store(0, Ordering::Release);
                })
                .ok();

            let _ = ready_rx.recv_timeout(Duration::from_secs(2));

            Self {
                state,
                hwnd_raw,
                worker,
            }
        }

        /// Synchronize tray menu checkmarks, tooltip, and icon theme with `cfg`.
        pub fn sync_state(&self, cfg: &AppConfig) {
            if let Ok(mut guard) = self.state.lock() {
                *guard = TrayMenuState::from_config(cfg);
            }
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                unsafe {
                    let _ = PostMessageW(
                        HWND(raw as *mut c_void),
                        WM_TRAY_SYNC,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }

        /// Remove the tray icon, stop the hidden Win32 message window, and join the tray thread.
        pub fn stop(&mut self) {
            let raw = self.hwnd_raw.swap(0, Ordering::AcqRel);
            if raw != 0 {
                unsafe {
                    let _ = PostMessageW(
                        HWND(raw as *mut c_void),
                        WM_TRAY_STOP,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
            if let Some(handle) = self.worker.take() {
                let _ = handle.join();
            }
        }
    }

    impl Drop for GlossaTray {
        fn drop(&mut self) {
            self.stop();
        }
    }

    /// Signal an already-running Glossa instance (Rust tray window or Python local pipe) to open.
    pub fn signal_existing_instance_open() -> bool {
        unsafe {
            match FindWindowW(w!("GlossaRustTrayWindowClass"), w!("Glossa Tray")) {
                Ok(hwnd) if !hwnd.is_invalid() => {
                    if PostMessageW(hwnd, WM_TRAY_OPEN_EXISTING, WPARAM(0), LPARAM(0)).is_ok() {
                        return true;
                    }
                }
                _ => {}
            }
        }
        // Fallback: wake a running Python Glossa instance listening on QLocalServer("GlossaInstanceWakeup_v1")
        if let Ok(mut pipe) = std::fs::OpenOptions::new()
            .write(true)
            .open(r"\\.\pipe\GlossaInstanceWakeup_v1")
        {
            use std::io::Write;
            if pipe.write_all(b"OPEN\n").is_ok() {
                let _ = pipe.flush();
                return true;
            }
        }
        false
    }
}

#[cfg(not(windows))]
mod fallback_tray {
    use std::sync::mpsc::Sender;
    use std::sync::Arc;

    use crate::models::{AppConfig, AppEvent};

    /// No-op tray stub on non-Windows targets.
    pub struct GlossaTray;

    impl GlossaTray {
        pub fn start(
            _initial_cfg: &AppConfig,
            _tx: Sender<AppEvent>,
            _wake_ui: Arc<dyn Fn() + Send + Sync>,
        ) -> Self {
            Self
        }

        pub fn sync_state(&self, _cfg: &AppConfig) {}

        pub fn stop(&mut self) {}
    }

    impl Drop for GlossaTray {
        fn drop(&mut self) {
            self.stop();
        }
    }

    pub fn signal_existing_instance_open() -> bool {
        false
    }
}

#[cfg(windows)]
pub use win32_tray::{signal_existing_instance_open, GlossaTray};

#[cfg(not(windows))]
pub use fallback_tray::{signal_existing_instance_open, GlossaTray};

/// Render a crisp 2x2-supersampled 32x32 premultiplied BGRA Glossa seal icon in memory.
///
/// Matches the rounded cobalt square, white open-folio dual-page glyph, and jade corner dot
/// from `theme::paint_glossa_mark` with zero external `.ico` file dependencies.
#[cfg_attr(not(windows), allow(dead_code))]
fn render_glossa_icon_bgra(theme: ThemeMode) -> [u8; 32 * 32 * 4] {
    const SIZE: usize = 32;
    let mut out = [0u8; SIZE * SIZE * 4];

    let cobalt = (30.0_f32, 78.0_f32, 216.0_f32);
    let dark_rim = (96.0_f32, 145.0_f32, 245.0_f32);
    let jade = match theme {
        ThemeMode::Dark => (45.0_f32, 212.0_f32, 191.0_f32),
        ThemeMode::Light => (94.0_f32, 234.0_f32, 212.0_f32),
    };

    // Normalized box inside [1.5, 30.5] so edges have crisp 1.5px padding.
    let pad = 1.5_f32;
    let s = SIZE as f32 - pad * 2.0; // 29.0
    let half = s * 0.5;
    let center = SIZE as f32 * 0.5;
    let corner_r = s * 0.24;

    let sample_pixel = |px: f32, py: f32| -> (f32, f32, f32, f32) {
        // Signed distance to rounded square centered at (center, center)
        let qx = (px - center).abs() - (half - corner_r);
        let qy = (py - center).abs() - (half - corner_r);
        let sdf = (qx.max(0.0).hypot(qy.max(0.0))) + qx.max(qy).min(0.0) - corner_r;
        if sdf > 0.0 {
            return (0.0, 0.0, 0.0, 0.0);
        }

        // Base cobalt fill (plus subtle bright rim in Dark theme)
        let (mut r, mut g, mut b) = cobalt;
        if theme == ThemeMode::Dark && sdf > -1.2 {
            (r, g, b) = dark_rim;
        }

        // Normalized coordinates inside the seal [0.0..1.0]
        let u = (px - pad) / s;
        let v = (py - pad) / s;

        // Jade corner seal dot at (0.79, 0.20), radius 0.075
        let dot_dist = (u - 0.79).hypot(v - 0.20);
        if dot_dist <= 0.078 {
            return (jade.0, jade.1, jade.2, 1.0);
        }

        // White open-folio dual-page outline + spine + ruled stationery lines
        let stroke_half = 0.045;
        let mut on_glyph = false;

        // Top edges of left & right pages + gentle dip into center spine
        let is_left_outer = (u - 0.21).abs() <= stroke_half && (0.28..=0.67).contains(&v);
        let is_right_outer = (u - 0.79).abs() <= stroke_half && (0.28..=0.67).contains(&v);
        let is_spine = (u - 0.50).abs() <= stroke_half && (0.34..=0.73).contains(&v);

        let is_top_left = (0.21..=0.45).contains(&u) && (v - 0.30).abs() <= stroke_half;
        let is_top_right = (0.55..=0.79).contains(&u) && (v - 0.30).abs() <= stroke_half;
        let is_top_arch = (0.44..=0.56).contains(&u) && {
            let t = ((u - 0.50).abs() / 0.06).min(1.0);
            let target_v = 0.36 - 0.06 * t;
            (v - target_v).abs() <= stroke_half
        };

        let is_bot_left = (0.21..=0.44).contains(&u) && (v - 0.65).abs() <= stroke_half;
        let is_bot_right = (0.56..=0.79).contains(&u) && (v - 0.65).abs() <= stroke_half;
        let is_bot_arch = (0.44..=0.56).contains(&u) && {
            let t = ((u - 0.50).abs() / 0.06).min(1.0);
            let target_v = 0.71 - 0.06 * t;
            (v - target_v).abs() <= stroke_half
        };

        // Subtle ruled ink lines inside pages
        let rule_half = 0.028;
        let is_rule1 = (0.29..=0.42).contains(&u) && (v - 0.44).abs() <= rule_half;
        let is_rule2 = (0.29..=0.40).contains(&u) && (v - 0.54).abs() <= rule_half;
        let is_rule3 = (0.58..=0.71).contains(&u) && (v - 0.44).abs() <= rule_half;

        if is_left_outer
            || is_right_outer
            || is_spine
            || is_top_left
            || is_top_right
            || is_top_arch
            || is_bot_left
            || is_bot_right
            || is_bot_arch
            || is_rule1
            || is_rule2
            || is_rule3
        {
            on_glyph = true;
        }

        if on_glyph {
            (r, g, b) = (255.0, 255.0, 255.0);
        }

        (r, g, b, 1.0)
    };

    for y in 0..SIZE {
        for x in 0..SIZE {
            let mut sum_r = 0.0_f32;
            let mut sum_g = 0.0_f32;
            let mut sum_b = 0.0_f32;
            let mut sum_a = 0.0_f32;

            // 2x2 subpixel supersampling
            for sy in [0.25_f32, 0.75_f32] {
                for sx in [0.25_f32, 0.75_f32] {
                    let (r, g, b, a) = sample_pixel(x as f32 + sx, y as f32 + sy);
                    sum_r += r * a;
                    sum_g += g * a;
                    sum_b += b * a;
                    sum_a += a;
                }
            }

            let idx = (y * SIZE + x) * 4;
            // Premultiplied BGRA byte layout for 32-bit Win32 ICONINFO DIB
            out[idx] = (sum_b * 0.25).round().clamp(0.0, 255.0) as u8;
            out[idx + 1] = (sum_g * 0.25).round().clamp(0.0, 255.0) as u8;
            out[idx + 2] = (sum_r * 0.25).round().clamp(0.0, 255.0) as u8;
            out[idx + 3] = ((sum_a * 0.25) * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn procedural_glossa_icon_has_transparent_corners_and_cobalt_body() {
        let light = render_glossa_icon_bgra(ThemeMode::Light);
        assert_eq!(light.len(), 32 * 32 * 4);
        // Corner pixel (0, 0) should be fully transparent
        assert_eq!(light[3], 0);
        // Center spine pixel (16, 16) should be opaque white
        let center_idx = (16 * 32 + 16) * 4;
        assert_eq!(light[center_idx + 3], 255);
        assert_eq!(light[center_idx], 255);
        assert_eq!(light[center_idx + 1], 255);
        assert_eq!(light[center_idx + 2], 255);

        // Dark variant renders cleanly as well
        let dark = render_glossa_icon_bgra(ThemeMode::Dark);
        assert_eq!(dark[3], 0);
        assert_ne!(light, dark);
    }
}
