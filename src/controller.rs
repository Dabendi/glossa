//! Application controller & eframe::App wiring hooks, tray, providers, OCR, audio, cache, and UI.

use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[cfg(windows)]
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT, WPARAM};
#[cfg(windows)]
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWCP_DONOTROUND, DWMWCP_ROUND, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE,
    DWMWA_WINDOW_CORNER_PREFERENCE,
};
#[cfg(windows)]
use windows::Win32::Graphics::Gdi::{RedrawWindow, RDW_INTERNALPAINT, RDW_INVALIDATE};
#[cfg(windows)]
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
#[cfg(windows)]
use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumThreadWindows, GetCursorPos, GetForegroundWindow, GetWindowLongW,
    GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, PostMessageW,
    SetForegroundWindow, SetWindowLongW, SetWindowPos, ShowWindowAsync, GWL_EXSTYLE, HTCAPTION,
    HWND_TOPMOST, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, WM_NCLBUTTONDOWN, WS_EX_NOACTIVATE,
    WS_EX_TRANSPARENT,
};

use eframe::egui;
use lru::LruCache;

use crate::config::{load_config, save_config};
use crate::lang::{is_english_sentence_query, resolve_language_pair};
use crate::models::{
    AppConfig, AppEvent, DeepSeekResult, FreeServiceKind, LangCode, LanguagePair,
    LiveSpeechRuntimeState, NaturalEnglishResult, RgbaImageData, SimpleTranslateResult,
    SpeechEngineKind, ThemeMode, TranslationService, YoudaoDictResult,
};
use crate::platform::audio::AudioPlayer;
use crate::platform::autostart::{is_autostart_enabled, set_autostart};
use crate::platform::clipboard::{
    capture_selected_text, get_clipboard_sequence, grab_clipboard_image, has_clipboard_image,
    has_clipboard_text, image_fingerprint, is_capturing, set_clipboard_text,
};
use crate::platform::hooks::{get_cursor_pos, HookCallbacks, WindowsInputHookManager};
use crate::platform::ocr::WindowsOcrEngine;
use crate::platform::screen::{
    capture_virtual_desktop, clamp_window_at_point_in_area, clamp_window_position_in_area,
    monitor_scale_factor_for_point, monitor_work_area_for_point, VirtualDesktopCapture,
};
use crate::providers::bing::BingTranslator;
use crate::providers::deepseek::DeepSeekTranslator;
use crate::providers::google::GoogleTranslator;
use crate::providers::mymemory::MyMemoryTranslator;
use crate::providers::youdao::YoudaoTranslator;
use crate::speech::model_manager::{
    delete_local_model, ensure_local_model_downloaded, inspect_local_model,
};
use crate::speech::{LiveSpeechParams, LiveSpeechSession};
use crate::ui::hover_icon::NativeHoverPill;
use crate::ui::live_speech::{render_subtitle_bar, LiveSpeechAction, LiveSpeechUiState};
use crate::ui::popover::{render_popover, LivePopoverConfig, PopoverAction, PopoverState};
use crate::ui::screenshot_overlay::{
    render_screenshot_overlay, ScreenshotAction, ScreenshotOverlayState,
};
use crate::ui::settings_dialog::{render_settings_dialog, SettingsAction, SettingsDialogState};
use crate::ui::theme::{apply_egui_theme, configure_cjk_fonts};
use crate::ui::tray::GlossaTray;

type DsCacheKey = (String, LangCode, LangCode, String, bool);
type NaturalCacheKey = (String, String);
type ExplainCacheKey = (String, String);
type YdCacheKey = (String, LangCode, LangCode);
type FreeCacheKey = (FreeServiceKind, String, LangCode, LangCode);

const DEFAULT_POPOVER_HEIGHT: u32 = 420;
const CLIPBOARD_IMAGE_SETTLE_MS: u64 = 120;
const POPOVER_SIZE_STABLE_MS: u64 = 300;
const SCREENSHOT_OVERLAY_TITLE: &str = "Glossa Screenshot";
const SUBTITLE_BAR_TITLE: &str = "Glossa Subtitles";
const SUBTITLE_BAR_DEFAULT_W: f32 = 760.0;
const SUBTITLE_BAR_DEFAULT_H: f32 = 114.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PopoverAnchor {
    InPlace,
    /// Anchor popover top-left directly at the float icon's physical screen position.
    AtFloatIcon(i32, i32),
    /// Position popover near physical screen point `(x, y)` (below cursor, flipping above if needed).
    NearPoint(i32, i32),
}

pub struct GlossaApp {
    config: AppConfig,
    runtime: Arc<tokio::runtime::Runtime>,
    deepseek: DeepSeekTranslator,
    youdao: YoudaoTranslator,
    google: GoogleTranslator,
    bing: BingTranslator,
    mymemory: MyMemoryTranslator,
    ocr: Arc<WindowsOcrEngine>,
    audio: Arc<AudioPlayer>,
    hooks: WindowsInputHookManager,
    tray: GlossaTray,
    hover_pill: NativeHoverPill,
    hover_dwell_ms_atomic: Arc<AtomicU32>,
    hover_theme_dark: Arc<AtomicBool>,

    event_tx: Sender<AppEvent>,
    event_rx: Receiver<AppEvent>,
    wake_ctx: Arc<Mutex<Option<egui::Context>>>,
    main_hwnd: Arc<AtomicIsize>,
    dwm_chrome_state: Option<bool>,
    root_window_hidden: bool,
    mouse_passthrough: bool,
    clip_watcher_stop: Arc<AtomicBool>,
    clip_watcher_thread: Option<JoinHandle<()>>,
    clip_settled_seq: Arc<AtomicU32>,
    auto_screenshot_flag: Arc<AtomicBool>,

    ds_cache: Arc<Mutex<LruCache<DsCacheKey, DeepSeekResult>>>,
    natural_cache: Arc<Mutex<LruCache<NaturalCacheKey, NaturalEnglishResult>>>,
    explain_cache: Arc<Mutex<LruCache<ExplainCacheKey, String>>>,
    yd_cache: Arc<Mutex<LruCache<YdCacheKey, YoudaoDictResult>>>,
    free_cache: Arc<Mutex<LruCache<FreeCacheKey, SimpleTranslateResult>>>,

    request_id: u64,
    active_cancel: Option<Arc<AtomicBool>>,
    natural_request_id: u64,
    active_natural_cancel: Option<Arc<AtomicBool>>,
    explain_request_id: u64,
    active_explain_cancel: Option<Arc<AtomicBool>>,
    hover_enabled_flag: Arc<AtomicBool>,
    any_dismissible_visible: Arc<AtomicBool>,

    popover_visible: bool,
    popover_shown_at: Option<Instant>,
    popover_size_synced: bool,
    popover_state: PopoverState,
    live_state: LiveSpeechUiState,
    live_session: Option<LiveSpeechSession>,
    live_enabled_flag: Arc<AtomicBool>,
    live_req_cancel: Arc<AtomicBool>,
    live_download_cancel: Option<Arc<AtomicBool>>,
    live_model_ready_cache: bool,
    live_model_checked_engine: SpeechEngineKind,
    last_interim_tr_at: Option<Instant>,
    last_interim_tr_text: String,
    subtitle_bar_initial_pos: Option<egui::Pos2>,
    subtitle_bar_target_phys: Option<(i32, i32, i32, i32)>,
    subtitle_bar_positioned: bool,
    pending_auto_live_open: bool,
    settings_state: SettingsDialogState,
    settings_initial_pos: Option<egui::Pos2>,
    last_drag_start: Option<Instant>,
    screenshot_state: ScreenshotOverlayState,
    screenshot_overlay_focused: bool,
    screenshot_focus_attempts: u8,
    active_desktop_capture: Option<VirtualDesktopCapture>,
    pending_screenshot_at: Option<Instant>,

    last_clip_seq: u32,
    pending_clip_image: Option<(u32, Instant)>,
    clip_retry_seq: Option<u32>,
    clip_retry_count: u8,
    last_ocr_fingerprint: String,
    last_clip_poll: Instant,
    last_applied_theme: Option<(ThemeMode, u32)>,
    last_saved_width: u32,
    last_saved_height: u32,
    pending_popover_pos: Option<(i32, i32)>,
    pending_quit: bool,
    startup_probe_mode: bool,
}

impl GlossaApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        open_initially: bool,
        startup_probe_mode: bool,
    ) -> Self {
        configure_cjk_fonts(&cc.egui_ctx);

        let mut config = load_config(None, None);
        config.auto_start = is_autostart_enabled(None);
        apply_egui_theme(&cc.egui_ctx, config.theme, config.font_size);

        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("failed to build Tokio runtime"),
        );

        let deepseek = DeepSeekTranslator::new(
            config.deepseek_api_key.clone(),
            config.deepseek_base_url.clone(),
            config.deepseek_model.clone(),
            20,
        );
        let youdao = YoudaoTranslator::new(
            config.youdao_app_key.clone(),
            config.youdao_app_secret.clone(),
            8,
        );
        let google = GoogleTranslator::new(8);
        let bing = BingTranslator::new(10);
        let mymemory = MyMemoryTranslator::new(10);
        if !startup_probe_mode {
            let ds_warm = deepseek.clone();
            let yd_warm = youdao.clone();
            let gg_warm = google.clone();
            let bg_warm = bing.clone();
            let mm_warm = mymemory.clone();
            let enable_ds = config.enable_deepseek;
            let enable_yd = config.enable_youdao;
            let enable_gg = config.enable_google;
            let enable_bg = config.enable_bing;
            let enable_mm = config.enable_mymemory;
            runtime.spawn(async move {
                let ds_fut = async {
                    if enable_ds {
                        ds_warm.prewarm().await;
                    }
                };
                let yd_fut = async {
                    if enable_yd {
                        yd_warm.prewarm().await;
                    }
                };
                let gg_fut = async {
                    if enable_gg {
                        gg_warm.prewarm().await;
                    }
                };
                let bg_fut = async {
                    if enable_bg {
                        bg_warm.prewarm().await;
                    }
                };
                let mm_fut = async {
                    if enable_mm {
                        mm_warm.prewarm().await;
                    }
                };
                tokio::join!(ds_fut, yd_fut, gg_fut, bg_fut, mm_fut);
            });
        }
        let ocr = Arc::new(WindowsOcrEngine::new());
        let audio = Arc::new(AudioPlayer::new());

        let (event_tx, event_rx) = mpsc::channel::<AppEvent>();
        let wake_ctx = Arc::new(Mutex::new(Some(cc.egui_ctx.clone())));
        let initial_hwnd = find_current_thread_hwnd();
        let dwm_chrome_state = if initial_hwnd != 0 {
            apply_win11_dwm_styling(initial_hwnd, open_initially);
            Some(open_initially)
        } else {
            None
        };
        let main_hwnd = Arc::new(AtomicIsize::new(initial_hwnd));
        let wake_fn: Arc<dyn Fn() + Send + Sync> = {
            let wake_ctx = Arc::clone(&wake_ctx);
            let main_hwnd = Arc::clone(&main_hwnd);
            Arc::new(move || {
                let hwnd_raw = main_hwnd.load(Ordering::Acquire);
                wake_hidden_win32_window(hwnd_raw);
                if let Ok(guard) = wake_ctx.lock() {
                    if let Some(ctx) = guard.as_ref() {
                        ctx.request_repaint();
                    }
                }
            })
        };

        let hover_enabled_flag = Arc::new(AtomicBool::new(config.enable_hover_icon));
        let hover_dwell_ms_atomic = Arc::new(AtomicU32::new(config.hover_dwell_ms));
        let hover_theme_dark = Arc::new(AtomicBool::new(config.theme == ThemeMode::Dark));
        let any_dismissible_visible = Arc::new(AtomicBool::new(open_initially));
        let auto_screenshot_flag = Arc::new(AtomicBool::new(config.auto_translate_screenshot));
        let live_enabled_flag = Arc::new(AtomicBool::new(config.enable_live_speech));
        let hover_pill = NativeHoverPill::start(event_tx.clone(), Arc::clone(&wake_fn));
        let hover_handle = hover_pill.handle();
        let initial_clip_seq = get_clipboard_sequence();
        let clip_settled_seq = Arc::new(AtomicU32::new(initial_clip_seq));
        let clip_watcher_stop = Arc::new(AtomicBool::new(false));
        let clip_watcher_thread = if !startup_probe_mode {
            let stop_flag = Arc::clone(&clip_watcher_stop);
            let enabled_flag = Arc::clone(&auto_screenshot_flag);
            let settled_seq = Arc::clone(&clip_settled_seq);
            let wake = Arc::clone(&wake_fn);
            thread::Builder::new()
                .name("GlossaClipWatch".to_string())
                .spawn(move || {
                    let mut last_seq = initial_clip_seq;
                    while !stop_flag.load(Ordering::Relaxed) {
                        thread::sleep(Duration::from_millis(350));
                        if stop_flag.load(Ordering::Relaxed) {
                            break;
                        }
                        if !enabled_flag.load(Ordering::Relaxed) {
                            last_seq = get_clipboard_sequence();
                            continue;
                        }
                        if is_capturing() {
                            continue;
                        }
                        let seq = get_clipboard_sequence();
                        if seq != last_seq {
                            last_seq = seq;
                            if has_clipboard_image() && !has_clipboard_text() {
                                // Wait 120ms so Snipaste / Windows Snipping Tool finishes writing
                                // all clipboard formats cleanly without lock contention.
                                thread::sleep(Duration::from_millis(CLIPBOARD_IMAGE_SETTLE_MS));
                                if stop_flag.load(Ordering::Relaxed) {
                                    break;
                                }
                                if !enabled_flag.load(Ordering::Relaxed) || is_capturing() {
                                    continue;
                                }
                                let current_seq = get_clipboard_sequence();
                                last_seq = current_seq;
                                if has_clipboard_image() && !has_clipboard_text() {
                                    settled_seq.store(current_seq, Ordering::Release);
                                    wake();
                                }
                            }
                        }
                    }
                })
                .ok()
        } else {
            None
        };

        let interaction_gen = Arc::new(AtomicU64::new(0));
        let callbacks = HookCallbacks {
            on_mouse_selection: {
                let enabled = Arc::clone(&hover_enabled_flag);
                let dwell_atomic = Arc::clone(&hover_dwell_ms_atomic);
                let theme_dark = Arc::clone(&hover_theme_dark);
                let pill = hover_handle.clone();
                let gen_ref = Arc::clone(&interaction_gen);
                Arc::new(move |x, y| {
                    if !enabled.load(Ordering::Relaxed) {
                        return;
                    }
                    let gen_before = gen_ref.load(Ordering::Acquire);
                    if let Some(text) = capture_selected_text(false, 220, 4000) {
                        // Drop stale capture if the user clicked or scrolled while Ctrl+C settled.
                        if gen_ref.load(Ordering::Acquire) != gen_before {
                            return;
                        }
                        // Show pure Win32 WS_EX_NOACTIVATE hover pill directly — ZERO eframe/OpenGL
                        // wakeup, ZERO focus theft, ZERO window blinking in WeChat/Chrome/VS Code!
                        let dwell = dwell_atomic.load(Ordering::Relaxed);
                        let theme = if theme_dark.load(Ordering::Relaxed) {
                            ThemeMode::Dark
                        } else {
                            ThemeMode::Light
                        };
                        pill.show_for_selection(text, x, y, dwell, theme);
                    }
                })
            },
            on_hotkey: {
                let tx = event_tx.clone();
                let wake = Arc::clone(&wake_fn);
                let pill = hover_handle.clone();
                Arc::new(move |x, y| {
                    pill.hide();
                    let text = capture_selected_text(true, 240, 4000);
                    let _ = tx.send(AppEvent::HotkeyTriggered {
                        text,
                        physical_x: x,
                        physical_y: y,
                    });
                    wake();
                })
            },
            on_screenshot_hotkey: {
                let tx = event_tx.clone();
                let wake = Arc::clone(&wake_fn);
                let pill = hover_handle.clone();
                Arc::new(move |_x, _y| {
                    pill.hide();
                    let _ = tx.send(AppEvent::ScreenshotHotkeyTriggered);
                    wake();
                })
            },
            on_live_speech_hotkey: {
                let tx = event_tx.clone();
                let wake = Arc::clone(&wake_fn);
                let pill = hover_handle.clone();
                let live_flag = Arc::clone(&live_enabled_flag);
                Arc::new(move |_x, _y| {
                    if !live_flag.load(Ordering::Relaxed) {
                        return;
                    }
                    pill.hide();
                    let _ = tx.send(AppEvent::LiveSpeechHotkeyTriggered);
                    wake();
                })
            },
            on_dismiss: {
                let tx = event_tx.clone();
                let wake = Arc::clone(&wake_fn);
                let visible_flag = Arc::clone(&any_dismissible_visible);
                let pill = hover_handle;
                Arc::new(move |x, y, kind| {
                    // Always dismiss the native hover pill cleanly (no-op if hidden, zero eframe wake).
                    pill.hide();
                    // Only wake eframe if the popover itself is currently visible.
                    if !visible_flag.load(Ordering::Relaxed) {
                        return;
                    }
                    if kind == "lbuttondown" || kind == "rbuttondown" {
                        let _ = tx.send(AppEvent::DismissOutsideClick {
                            physical_x: x,
                            physical_y: y,
                        });
                        wake();
                    }
                })
            },
        };

        let mut hooks = WindowsInputHookManager::with_all_hotkeys_and_gen(
            callbacks,
            0x44,       // VK_D
            0x53,       // VK_S
            Some(0x4C), // VK_L (Ctrl+Alt+L, gated by enable_live_speech)
            interaction_gen,
        );
        hooks.set_hover_enabled(config.enable_hover_icon);
        if !startup_probe_mode {
            let _ = hooks.start();
        }

        let tray = GlossaTray::start(&config, event_tx.clone(), Arc::clone(&wake_fn));

        let mut popover_state = PopoverState::default();
        popover_state.pinned = config.pin_by_default;
        let mut pending_popover_pos = None;
        let last_saved_width = config.popover_width.clamp(360, 1000);
        let last_saved_height = if config.popover_height == 0 {
            DEFAULT_POPOVER_HEIGHT
        } else {
            config.popover_height.clamp(300, 900)
        };
        if open_initially {
            popover_state.open_empty();
            let (cx, cy) = get_cursor_pos();
            pending_popover_pos = Some((cx, cy));
        }

        let initial_theme = config.theme;
        let initial_font = config.font_size;
        let initial_live_engine = config.live_speech_engine;
        let initial_model_ready = initial_live_engine.is_local()
            && inspect_local_model(initial_live_engine).is_some_and(|m| m.is_ready);
        let pending_auto_live_open =
            open_initially && !startup_probe_mode && config.enable_live_speech && config.live_speech_auto_listen;

        let mouse_passthrough = !open_initially;
        if mouse_passthrough {
            cc.egui_ctx
                .send_viewport_cmd(egui::ViewportCommand::MousePassthrough(true));
            set_win32_mouse_passthrough(initial_hwnd, true);
            cc.egui_ctx
                .send_viewport_cmd(egui::ViewportCommand::Visible(false));
        } else {
            cc.egui_ctx
                .send_viewport_cmd(egui::ViewportCommand::MousePassthrough(false));
            set_win32_mouse_passthrough(initial_hwnd, false);
        }

        Self {
            config,
            runtime,
            deepseek,
            youdao,
            google,
            bing,
            mymemory,
            ocr,
            audio,
            hooks,
            tray,
            hover_pill,
            hover_dwell_ms_atomic,
            hover_theme_dark,
            event_tx,
            event_rx,
            wake_ctx,
            main_hwnd,
            dwm_chrome_state,
            root_window_hidden: !open_initially,
            mouse_passthrough,
            clip_watcher_stop,
            clip_watcher_thread,
            clip_settled_seq,
            auto_screenshot_flag,
            ds_cache: Arc::new(Mutex::new(LruCache::new(NonZeroUsize::new(128).unwrap()))),
            natural_cache: Arc::new(Mutex::new(LruCache::new(NonZeroUsize::new(128).unwrap()))),
            explain_cache: Arc::new(Mutex::new(LruCache::new(NonZeroUsize::new(128).unwrap()))),
            yd_cache: Arc::new(Mutex::new(LruCache::new(NonZeroUsize::new(128).unwrap()))),
            free_cache: Arc::new(Mutex::new(LruCache::new(NonZeroUsize::new(256).unwrap()))),
            request_id: 0,
            active_cancel: None,
            natural_request_id: 0,
            active_natural_cancel: None,
            explain_request_id: 0,
            active_explain_cancel: None,
            hover_enabled_flag,
            any_dismissible_visible,
            popover_visible: open_initially,
            popover_shown_at: if open_initially {
                Some(Instant::now())
            } else {
                None
            },
            popover_size_synced: false,
            popover_state,
            live_state: LiveSpeechUiState::default(),
            live_session: None,
            live_enabled_flag,
            live_req_cancel: Arc::new(AtomicBool::new(false)),
            live_download_cancel: None,
            live_model_ready_cache: initial_model_ready,
            live_model_checked_engine: initial_live_engine,
            last_interim_tr_at: None,
            last_interim_tr_text: String::new(),
            subtitle_bar_initial_pos: None,
            subtitle_bar_target_phys: None,
            subtitle_bar_positioned: false,
            pending_auto_live_open,
            settings_state: SettingsDialogState::new(),
            settings_initial_pos: None,
            last_drag_start: None,
            screenshot_state: ScreenshotOverlayState::new(),
            screenshot_overlay_focused: false,
            screenshot_focus_attempts: 0,
            active_desktop_capture: None,
            pending_screenshot_at: None,
            last_clip_seq: initial_clip_seq,
            pending_clip_image: None,
            clip_retry_seq: None,
            clip_retry_count: 0,
            last_ocr_fingerprint: String::new(),
            last_clip_poll: Instant::now(),
            last_applied_theme: Some((initial_theme, initial_font)),
            last_saved_width,
            last_saved_height,
            pending_popover_pos,
            pending_quit: false,
            startup_probe_mode,
        }
    }

    fn set_mouse_passthrough(&mut self, ctx: &egui::Context, passthrough: bool) {
        if self.mouse_passthrough != passthrough {
            self.mouse_passthrough = passthrough;
            ctx.send_viewport_cmd(egui::ViewportCommand::MousePassthrough(passthrough));
            set_win32_mouse_passthrough(self.main_hwnd.load(Ordering::Acquire), passthrough);
        }
    }

    fn set_dwm_chrome(&mut self, show_chrome: bool) {
        if self.dwm_chrome_state != Some(show_chrome) {
            let hwnd = self.main_hwnd.load(Ordering::Acquire);
            if hwnd != 0 {
                apply_win11_dwm_styling(hwnd, show_chrome);
                self.dwm_chrome_state = Some(show_chrome);
            }
        }
    }

    fn set_root_hidden(&mut self, ctx: &egui::Context, hidden: bool) {
        if hidden {
            if !self.root_window_hidden {
                self.root_window_hidden = true;
                let raw_hwnd = self.main_hwnd.load(Ordering::Acquire);
                hide_win32_window(raw_hwnd);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        } else if self.root_window_hidden {
            self.root_window_hidden = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        }
    }

    fn cancel_active_natural_request(&mut self) -> u64 {
        if let Some(cancel) = self.active_natural_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.natural_request_id += 1;
        self.active_natural_cancel = Some(Arc::new(AtomicBool::new(false)));
        self.natural_request_id
    }

    fn cancel_active_explain_request(&mut self) -> u64 {
        if let Some(cancel) = self.active_explain_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.explain_request_id += 1;
        self.active_explain_cancel = Some(Arc::new(AtomicBool::new(false)));
        self.explain_request_id
    }

    fn cancel_active_request(&mut self) -> u64 {
        if let Some(cancel) = self.active_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        if let Some(cancel) = self.active_natural_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        if let Some(cancel) = self.active_explain_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.natural_request_id += 1;
        self.explain_request_id += 1;
        self.request_id += 1;
        self.active_cancel = Some(Arc::new(AtomicBool::new(false)));
        self.request_id
    }

    fn show_popover_at(&mut self, ctx: &egui::Context, anchor: PopoverAnchor) {
        self.popover_visible = true;
        self.any_dismissible_visible.store(true, Ordering::Relaxed);
        self.popover_shown_at = Some(Instant::now());
        self.set_mouse_passthrough(ctx, false);
        self.set_dwm_chrome(true);
        let raw_hwnd = self.main_hwnd.load(Ordering::Acquire);
        match anchor {
            PopoverAnchor::AtFloatIcon(px, py) | PopoverAnchor::NearPoint(px, py) => {
                let work_area = monitor_work_area_for_point(px, py);
                let target_scale = monitor_scale_factor_for_point(px, py)
                    .unwrap_or_else(|| ctx.pixels_per_point().max(0.5));
                let logical_w = self.config.popover_width.clamp(360, 1000) as f32;
                let logical_h = if self.config.popover_height > 0 {
                    self.config.popover_height.clamp(300, 900)
                } else {
                    DEFAULT_POPOVER_HEIGHT
                } as f32;
                let max_phys_w = (work_area.2 - work_area.0 - 20).max(360);
                let max_phys_h = (work_area.3 - work_area.1 - 20).max(260);
                let win_w = ((logical_w * target_scale).round() as i32).min(max_phys_w);
                let win_h = ((logical_h * target_scale).round() as i32).min(max_phys_h);
                let (wx, wy) = match anchor {
                    PopoverAnchor::AtFloatIcon(ix, iy) => {
                        clamp_window_at_point_in_area(ix, iy, win_w, win_h, work_area)
                    }
                    PopoverAnchor::NearPoint(nx, ny) => {
                        let offset_y = (12.0 * target_scale).round() as i32;
                        clamp_window_position_in_area(
                            nx, ny, win_w, win_h, offset_y, false, work_area,
                        )
                    }
                    PopoverAnchor::InPlace => unreachable!(),
                };
                if cfg!(windows) && raw_hwnd != 0 {
                    // Move & size directly in physical coordinates via Win32 SetWindowPos.
                    // Avoid sending egui OuterPosition here: across mixed-DPI monitors
                    // (e.g. 1.0x / 1.5x / 2.0x), egui-winit multiplies the logical position by
                    // the post-WM_DPICHANGED scale factor and offsets the window off the anchor.
                    move_and_show_win32_window(raw_hwnd, wx, wy, win_w, win_h);
                } else {
                    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(
                        wx as f32 / target_scale,
                        wy as f32 / target_scale,
                    )));
                }
            }
            PopoverAnchor::InPlace => {
                focus_win32_window(raw_hwnd);
            }
        }
        self.root_window_hidden = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    fn hide_popover(&mut self, ctx: &egui::Context) {
        self.popover_visible = false;
        self.popover_shown_at = None;
        self.popover_state.pinned = self.config.pin_by_default;
        self.any_dismissible_visible.store(false, Ordering::Relaxed);
        self.set_mouse_passthrough(ctx, true);
        self.set_dwm_chrome(false);
        // If Subtitle Bar is NOT open, stop Live Speech and immediately free ASR model RAM!
        if !self.live_state.subtitle_bar_open {
            self.live_state.panel_active = false;
            self.stop_live_speech_session();
        }
        if !self.settings_state.open
            && !self.screenshot_state.active
            && !self.live_state.subtitle_bar_open
        {
            self.set_root_hidden(ctx, true);
        }
    }

    fn refresh_live_model_status(&mut self) {
        let eng = self.config.live_speech_engine;
        self.live_model_checked_engine = eng;
        self.live_model_ready_cache =
            eng.is_local() && inspect_local_model(eng).is_some_and(|i| i.is_ready);
    }

    fn start_live_speech_session(&mut self) {
        if !self.config.enable_live_speech {
            return;
        }
        self.stop_live_speech_session();
        self.refresh_live_model_status();

        let params = LiveSpeechParams::from_config(&self.config);
        let wake_fn: Arc<dyn Fn() + Send + Sync> = {
            let wake_ctx = Arc::clone(&self.wake_ctx);
            Arc::new(move || {
                if let Ok(guard) = wake_ctx.lock() {
                    if let Some(ctx) = guard.as_ref() {
                        ctx.request_repaint();
                    }
                }
            })
        };

        self.live_state.set_status(
            LiveSpeechRuntimeState::LoadingModel,
            format!("Starting {}…", params.engine.short_label()),
        );

        // Prewarm the live translator in the background so the very first sentence translates fast.
        let svc = self.config.live_speech_translator;
        let ds_w = self.deepseek.clone();
        let yd_w = self.youdao.clone();
        let gg_w = self.google.clone();
        let bg_w = self.bing.clone();
        let mm_w = self.mymemory.clone();
        self.runtime.spawn(async move {
            match svc {
                TranslationService::DeepSeek => ds_w.prewarm().await,
                TranslationService::Youdao => yd_w.prewarm().await,
                TranslationService::Google => gg_w.prewarm().await,
                TranslationService::Bing => bg_w.prewarm().await,
                TranslationService::MyMemory => mm_w.prewarm().await,
            }
        });

        let session = LiveSpeechSession::start(
            params,
            Arc::clone(&self.runtime),
            self.event_tx.clone(),
            wake_fn,
        );
        self.live_session = Some(session);
    }

    fn stop_live_speech_session(&mut self) {
        if let Some(mut session) = self.live_session.take() {
            session.stop();
            // Session + MoonshineAsr weights are now dropped and RAM reclaimed.
        }
        self.live_state.interim_segment_id = None;
        self.live_state.interim_english.clear();
        self.live_state.interim_translation.clear();
        self.last_interim_tr_text.clear();
        self.live_state
            .set_status(LiveSpeechRuntimeState::Stopped, "");
    }

    fn open_live_speech_experience(&mut self, ctx: &egui::Context, start_listening: bool) {
        if !self.config.enable_live_speech {
            return;
        }
        if self.config.live_speech_subtitle_bar {
            self.open_subtitle_bar(ctx, start_listening);
        } else {
            self.live_state.subtitle_bar_open = false;
            self.subtitle_bar_target_phys = None;
            self.subtitle_bar_positioned = false;
            self.live_state.panel_active = true;
            self.popover_state.pinned = true;
            if !self.popover_visible {
                let (cx, cy) = get_cursor_pos();
                self.show_popover_at(ctx, PopoverAnchor::NearPoint(cx, cy));
            } else {
                focus_win32_window(self.main_hwnd.load(Ordering::Acquire));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            if start_listening && !self.live_state.is_active_session() {
                self.start_live_speech_session();
            }
        }
    }

    fn open_subtitle_bar(&mut self, ctx: &egui::Context, start_listening: bool) {
        if !self.config.enable_live_speech {
            return;
        }
        if !self.live_state.subtitle_bar_open {
            let (logical_pos, phys_rect) = self.compute_subtitle_bar_geometry(ctx);
            self.subtitle_bar_initial_pos = Some(logical_pos);
            self.subtitle_bar_target_phys = Some(phys_rect);
            self.subtitle_bar_positioned = false;
        }
        self.live_state.subtitle_bar_open = true;
        self.live_state.panel_active = false;
        // Make the main popover transparent & click-through (keep root viewport active
        // so DWM keeps driving the immediate Subtitle Bar viewport).
        if self.popover_visible {
            self.popover_visible = false;
            self.popover_shown_at = None;
            self.any_dismissible_visible.store(false, Ordering::Relaxed);
            self.set_mouse_passthrough(ctx, true);
            self.set_dwm_chrome(false);
        }
        self.set_root_hidden(ctx, false);
        if start_listening && !self.live_state.is_active_session() {
            self.start_live_speech_session();
        }
        ctx.request_repaint();
    }

    fn compute_subtitle_bar_geometry(
        &self,
        ctx: &egui::Context,
    ) -> (egui::Pos2, (i32, i32, i32, i32)) {
        let (cx, cy) = get_cursor_pos();
        let work = monitor_work_area_for_point(cx, cy);
        let scale = monitor_scale_factor_for_point(cx, cy)
            .unwrap_or_else(|| ctx.pixels_per_point().max(0.5));
        let max_w = (work.2 - work.0 - 24).max(420);
        let bar_w_phys = ((SUBTITLE_BAR_DEFAULT_W * scale).round() as i32).min(max_w);
        let bar_h_phys = (SUBTITLE_BAR_DEFAULT_H * scale).round() as i32;
        let x_phys = ((work.0 + work.2 - bar_w_phys) / 2)
            .clamp(work.0 + 12, (work.2 - bar_w_phys - 12).max(work.0 + 12));
        let y_phys = (work.3 - bar_h_phys - (28.0 * scale).round() as i32).max(work.1 + 12);
        (
            egui::pos2(x_phys as f32 / scale, y_phys as f32 / scale),
            (x_phys, y_phys, bar_w_phys, bar_h_phys),
        )
    }

    fn start_background_model_download(&mut self, engine: SpeechEngineKind) {
        if !engine.is_local() {
            return;
        }
        if let Some(prev) = self.live_download_cancel.take() {
            prev.store(true, Ordering::Relaxed);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.live_download_cancel = Some(Arc::clone(&cancel));
        self.settings_state.model_status_note = None;
        self.settings_state.model_download_progress = Some((engine, 0, 1));

        let tx = self.event_tx.clone();
        let wake_ctx = Arc::clone(&self.wake_ctx);
        let runtime = Arc::clone(&self.runtime);
        runtime.spawn(async move {
            let tx_p = tx.clone();
            let wake_p = Arc::clone(&wake_ctx);
            let res = ensure_local_model_downloaded(engine, Some(cancel), move |dl, tot| {
                let _ = tx_p.send(AppEvent::LiveSpeechDownloadProgress {
                    engine,
                    downloaded_bytes: dl,
                    total_bytes: tot,
                });
                if let Ok(g) = wake_p.lock() {
                    if let Some(c) = g.as_ref() {
                        c.request_repaint();
                    }
                }
            })
            .await;

            match res {
                Ok(_) => {
                    let _ = tx.send(AppEvent::LiveSpeechModelReady { engine });
                }
                Err(err) => {
                    let _ = tx.send(AppEvent::LiveSpeechModelDownloadFailed { engine, error: err });
                }
            }
            if let Ok(g) = wake_ctx.lock() {
                if let Some(c) = g.as_ref() {
                    c.request_repaint();
                }
            }
        });
    }

    fn dispatch_live_interim_translation(&mut self, segment_id: u64, english: &str) {
        let svc = self.config.live_speech_translator;
        // When DeepSeek is selected, show live English preview while speaking and stream
        // DeepSeek's English-only translation immediately on each finalized clause (no secret
        // calls to Google/Youdao and no wasted tokens on partial fragments).
        if svc == TranslationService::DeepSeek {
            return;
        }
        let cleaned = english.trim();
        if cleaned.split_whitespace().count() < 2 {
            return;
        }
        if cleaned == self.last_interim_tr_text {
            return;
        }
        if self
            .last_interim_tr_at
            .is_some_and(|t| t.elapsed() < Duration::from_millis(450))
        {
            return;
        }
        self.last_interim_tr_at = Some(Instant::now());
        self.last_interim_tr_text = cleaned.to_string();

        let pair = LanguagePair::new(LangCode::En, LangCode::Zh);
        let q = cleaned.to_string();
        let google = self.google.clone();
        let bing = self.bing.clone();
        let youdao = self.youdao.clone();
        let mymemory = self.mymemory.clone();
        let tx = self.event_tx.clone();
        let wake_ctx = Arc::clone(&self.wake_ctx);

        self.runtime.spawn(async move {
            let translated = match svc {
                TranslationService::Bing => {
                    let r = bing.translate(&q, pair, None).await;
                    if r.error.is_none() { r.translation } else { String::new() }
                }
                TranslationService::Youdao => {
                    let r = youdao.lookup(&q, pair, None).await;
                    if r.error.is_none() { r.primary_copy_text() } else { String::new() }
                }
                TranslationService::MyMemory => {
                    let r = mymemory.translate(&q, pair, None).await;
                    if r.error.is_none() { r.translation } else { String::new() }
                }
                TranslationService::Google => {
                    let r = google.translate(&q, pair, None).await;
                    if r.error.is_none() { r.translation } else { String::new() }
                }
                TranslationService::DeepSeek => String::new(),
            };
            if !translated.is_empty() {
                let _ = tx.send(AppEvent::LiveSpeechInterimTranslationDone {
                    segment_id,
                    english: q,
                    translation: translated,
                });
                if let Ok(g) = wake_ctx.lock() {
                    if let Some(c) = g.as_ref() {
                        c.request_repaint();
                    }
                }
            }
        });
    }

    fn dispatch_live_final_translation(&mut self, segment_id: u64, english: &str) {
        let cleaned = english.trim().to_string();
        if cleaned.is_empty() {
            return;
        }
        let pair = LanguagePair::new(LangCode::En, LangCode::Zh);
        let svc = self.config.live_speech_translator;
        let tx = self.event_tx.clone();
        let wake_ctx = Arc::clone(&self.wake_ctx);

        match svc {
            TranslationService::DeepSeek => {
                let key: DsCacheKey = (
                    cleaned.clone(),
                    pair.source,
                    pair.target,
                    self.config.deepseek_model.clone(),
                    true,
                );
                if let Some(cached) = self.ds_cache.lock().ok().and_then(|mut c| c.get(&key).cloned())
                {
                    self.live_state.finish_translation(
                        segment_id,
                        cached.translation,
                        "DeepSeek".to_owned(),
                        cached.error,
                        0,
                    );
                    return;
                }
                let client = self.deepseek.clone();
                let cache = Arc::clone(&self.ds_cache);
                let cancel = Arc::clone(&self.live_req_cancel);
                self.runtime.spawn(async move {
                    let tx_c = tx.clone();
                    let wake_c = Arc::clone(&wake_ctx);
                    let cancel_c = Arc::clone(&cancel);
                    let on_chunk = move |delta: &str| {
                        if !cancel_c.load(Ordering::Relaxed) {
                            let _ = tx_c.send(AppEvent::LiveSpeechTranslationChunk {
                                segment_id,
                                chunk: delta.to_string(),
                            });
                            if let Ok(g) = wake_c.lock() {
                                if let Some(c) = g.as_ref() {
                                    c.request_repaint();
                                }
                            }
                        }
                    };
                    let res = client
                        .translate_live_english_stream(
                            &cleaned,
                            Some(on_chunk),
                            Some(Arc::clone(&cancel)),
                        )
                        .await;
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    if res.ignored {
                        let _ = tx.send(AppEvent::LiveSpeechSegmentIgnored { segment_id });
                        if let Ok(g) = wake_ctx.lock() {
                            if let Some(c) = g.as_ref() {
                                c.request_repaint();
                            }
                        }
                        return;
                    }
                    if res.error.is_none() && !res.translation.is_empty() {
                        if let Ok(mut guard) = cache.lock() {
                            guard.put(
                                key,
                                DeepSeekResult {
                                    query: res.query.clone(),
                                    translation: res.translation.clone(),
                                    model: res.model.clone(),
                                    error: None,
                                    elapsed_ms: res.elapsed_ms,
                                    is_streaming: false,
                                },
                            );
                        }
                    }
                    let _ = tx.send(AppEvent::LiveSpeechTranslationDone {
                        segment_id,
                        translation: res.translation,
                        engine_label: "DeepSeek".to_owned(),
                        error: res.error,
                        elapsed_ms: res.elapsed_ms,
                    });
                    if let Ok(g) = wake_ctx.lock() {
                        if let Some(c) = g.as_ref() {
                            c.request_repaint();
                        }
                    }
                });
            }
            TranslationService::Youdao => {
                let key: YdCacheKey = (cleaned.clone(), pair.source, pair.target);
                if let Some(cached) = self.yd_cache.lock().ok().and_then(|mut c| c.get(&key).cloned())
                {
                    self.live_state.finish_translation(
                        segment_id,
                        cached.primary_copy_text(),
                        "Youdao".to_owned(),
                        cached.error,
                        0,
                    );
                    return;
                }
                let client = self.youdao.clone();
                let cache = Arc::clone(&self.yd_cache);
                self.runtime.spawn(async move {
                    let res = client.lookup(&cleaned, pair, None).await;
                    if res.error.is_none()
                        && (res.has_dictionary_content() || !res.sentence_translation.is_empty())
                    {
                        if let Ok(mut guard) = cache.lock() {
                            guard.put(key, res.clone());
                        }
                    }
                    let text = res.primary_copy_text();
                    let _ = tx.send(AppEvent::LiveSpeechTranslationDone {
                        segment_id,
                        translation: text,
                        engine_label: "Youdao".to_owned(),
                        error: res.error,
                        elapsed_ms: res.elapsed_ms,
                    });
                    if let Ok(g) = wake_ctx.lock() {
                        if let Some(c) = g.as_ref() {
                            c.request_repaint();
                        }
                    }
                });
            }
            TranslationService::Google
            | TranslationService::Bing
            | TranslationService::MyMemory => {
                let kind = match svc {
                    TranslationService::Google => FreeServiceKind::Google,
                    TranslationService::Bing => FreeServiceKind::Bing,
                    _ => FreeServiceKind::MyMemory,
                };
                let key: FreeCacheKey = (kind, cleaned.clone(), pair.source, pair.target);
                if let Some(cached) = self
                    .free_cache
                    .lock()
                    .ok()
                    .and_then(|mut c| c.get(&key).cloned())
                {
                    self.live_state.finish_translation(
                        segment_id,
                        cached.translation,
                        kind.short_label().to_owned(),
                        cached.error,
                        0,
                    );
                    return;
                }
                let google = self.google.clone();
                let bing = self.bing.clone();
                let mymemory = self.mymemory.clone();
                let cache = Arc::clone(&self.free_cache);
                self.runtime.spawn(async move {
                    let res = match kind {
                        FreeServiceKind::Google => google.translate(&cleaned, pair, None).await,
                        FreeServiceKind::Bing => bing.translate(&cleaned, pair, None).await,
                        FreeServiceKind::MyMemory => mymemory.translate(&cleaned, pair, None).await,
                    };
                    if res.error.is_none() && !res.translation.is_empty() {
                        if let Ok(mut guard) = cache.lock() {
                            guard.put(key, res.clone());
                        }
                    }
                    let _ = tx.send(AppEvent::LiveSpeechTranslationDone {
                        segment_id,
                        translation: res.translation,
                        engine_label: kind.short_label().to_owned(),
                        error: res.error,
                        elapsed_ms: res.elapsed_ms,
                    });
                    if let Ok(g) = wake_ctx.lock() {
                        if let Some(c) = g.as_ref() {
                            c.request_repaint();
                        }
                    }
                });
            }
        }
    }

    fn handle_live_speech_action(&mut self, ctx: &egui::Context, action: LiveSpeechAction) {
        match action {
            LiveSpeechAction::StartListening => {
                self.popover_state.pinned = true;
                self.start_live_speech_session();
            }
            LiveSpeechAction::StopListening => {
                self.stop_live_speech_session();
            }
            LiveSpeechAction::ToggleSource => {
                self.config.live_speech_source = self.config.live_speech_source.toggled();
                if self.settings_state.open {
                    self.settings_state.draft.live_speech_source = self.config.live_speech_source;
                }
                let _ = save_config(&self.config, None, None);
                if self.live_state.is_active_session() {
                    self.start_live_speech_session();
                }
            }
            LiveSpeechAction::CycleTranslator => {
                let next = match self.config.live_speech_translator {
                    TranslationService::DeepSeek => TranslationService::Youdao,
                    TranslationService::Youdao => TranslationService::Google,
                    TranslationService::Google => TranslationService::Bing,
                    TranslationService::Bing => TranslationService::MyMemory,
                    TranslationService::MyMemory => TranslationService::DeepSeek,
                };
                self.config.live_speech_translator = next;
                if self.settings_state.open {
                    self.settings_state.draft.live_speech_translator = next;
                }
                let _ = save_config(&self.config, None, None);
            }
            LiveSpeechAction::OpenSubtitleBar => {
                self.open_subtitle_bar(ctx, false);
            }
            LiveSpeechAction::ExpandToPopover => {
                self.live_state.subtitle_bar_open = false;
                self.subtitle_bar_target_phys = None;
                self.subtitle_bar_positioned = false;
                self.live_state.panel_active = true;
                self.popover_state.pinned = true;
                let (cx, cy) = get_cursor_pos();
                self.show_popover_at(ctx, PopoverAnchor::NearPoint(cx, cy));
            }
            LiveSpeechAction::CloseSubtitleBar => {
                self.live_state.subtitle_bar_open = false;
                self.subtitle_bar_target_phys = None;
                self.subtitle_bar_positioned = false;
                self.live_state.panel_active = false;
                self.stop_live_speech_session();
            }
            LiveSpeechAction::ClearTranscript => {
                self.live_req_cancel.store(true, Ordering::Relaxed);
                self.live_req_cancel = Arc::new(AtomicBool::new(false));
                self.live_state.clear_transcript();
                self.last_interim_tr_text.clear();
            }
            LiveSpeechAction::CopyText(text) => {
                let _ = set_clipboard_text(&text, 5, 15, false);
            }
            LiveSpeechAction::LookupInGlossa(en_text) => {
                self.live_state.panel_active = false;
                self.popover_state.pinned = self.config.pin_by_default;
                self.translate_text(
                    ctx,
                    &en_text,
                    LangCode::En,
                    LangCode::Zh,
                    PopoverAnchor::InPlace,
                    false,
                    true,
                );
            }
            LiveSpeechAction::ExplainSegment {
                segment_id,
                english,
                translation,
            } => {
                self.dispatch_live_explain(segment_id, &english, &translation);
            }
            LiveSpeechAction::ExplainLatestFromSubtitleBar {
                segment_id,
                english,
                translation,
            } => {
                self.live_state.subtitle_bar_open = false;
                self.subtitle_bar_target_phys = None;
                self.subtitle_bar_positioned = false;
                self.live_state.panel_active = true;
                self.popover_state.pinned = true;
                let (cx, cy) = get_cursor_pos();
                self.show_popover_at(ctx, PopoverAnchor::NearPoint(cx, cy));
                self.dispatch_live_explain(segment_id, &english, &translation);
            }
            LiveSpeechAction::OpenSettings => {
                self.open_settings_panel(ctx);
            }
            LiveSpeechAction::StartDragSubtitleBar => {
                let can_start = self
                    .last_drag_start
                    .is_none_or(|t| t.elapsed() >= Duration::from_millis(120));
                if can_start {
                    self.last_drag_start = Some(Instant::now());
                    let sub_hwnd = find_current_thread_hwnd_by_title(SUBTITLE_BAR_TITLE);
                    if cfg!(windows) && sub_hwnd != 0 {
                        start_win32_window_drag(sub_hwnd);
                    }
                }
            }
        }
    }

    fn translate_text(
        &mut self,
        ctx: &egui::Context,
        text: &str,
        override_source: LangCode,
        override_target: LangCode,
        anchor: PopoverAnchor,
        reposition: bool,
        reset_lang_mode: bool,
    ) {
        let cleaned = text.trim().to_string();
        if cleaned.is_empty() {
            return;
        }

        let pair = resolve_language_pair(&cleaned, override_source, override_target);
        let req_id = self.cancel_active_request();
        let cancel = self.active_cancel.clone().unwrap();

        let should_reposition = reposition && !(self.popover_visible && self.popover_state.pinned);
        self.live_state.panel_active = false;
        self.popover_state.set_query(&cleaned, pair, reset_lang_mode);

        if should_reposition || !self.popover_visible {
            self.show_popover_at(ctx, anchor);
        } else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }

        let show_ds = self.config.enable_deepseek;
        let show_yd = self.config.enable_youdao;
        let show_gg = self.config.enable_google;
        let show_bg = self.config.enable_bing;
        let show_mm = self.config.enable_mymemory;

        if show_ds {
            self.dispatch_deepseek(&cleaned, pair, req_id, &cancel);
        }
        if show_yd {
            self.dispatch_youdao(&cleaned, pair, req_id, &cancel);
        }
        if show_gg {
            self.dispatch_free_service(FreeServiceKind::Google, &cleaned, pair, req_id, &cancel);
        }
        if show_bg {
            self.dispatch_free_service(FreeServiceKind::Bing, &cleaned, pair, req_id, &cancel);
        }
        if show_mm {
            self.dispatch_free_service(FreeServiceKind::MyMemory, &cleaned, pair, req_id, &cancel);
        }
    }

    fn dispatch_live_explain(&mut self, segment_id: u64, english: &str, translation_hint: &str) {
        let cleaned = english.trim().to_string();
        if cleaned.is_empty() {
            return;
        }
        // Prevent duplicate concurrent DeepSeek streams for the same segment (e.g. double-click).
        if self.live_state.is_explain_loading(segment_id) {
            self.live_state.expand_explain(segment_id);
            return;
        }
        // If this entry already has a completed explanation in memory, just reveal it without re-calling API.
        if self.live_state.has_completed_explain(segment_id) {
            self.live_state.expand_explain(segment_id);
            return;
        }
        let key: ExplainCacheKey = (cleaned.clone(), self.config.deepseek_model.clone());
        if let Some(cached) = self
            .explain_cache
            .lock()
            .ok()
            .and_then(|mut c| c.get(&key).cloned())
        {
            self.live_state.expand_explain(segment_id);
            self.live_state
                .finish_explain(segment_id, cached, None, 0);
            return;
        }

        self.live_state.start_explain(segment_id);
        let client = self.deepseek.clone();
        let tx = self.event_tx.clone();
        let cache = Arc::clone(&self.explain_cache);
        let wake_ctx = Arc::clone(&self.wake_ctx);
        let cancel = Arc::clone(&self.live_req_cancel);
        let hint = {
            let h = translation_hint.trim();
            if h.is_empty() {
                None
            } else {
                Some(h.to_string())
            }
        };

        self.runtime.spawn(async move {
            let tx_c = tx.clone();
            let wake_c = Arc::clone(&wake_ctx);
            let cancel_c = Arc::clone(&cancel);
            let on_chunk = move |delta: &str| {
                if !cancel_c.load(Ordering::Relaxed) {
                    let _ = tx_c.send(AppEvent::LiveSpeechExplainChunk {
                        segment_id,
                        chunk: delta.to_string(),
                    });
                    if let Ok(g) = wake_c.lock() {
                        if let Some(c) = g.as_ref() {
                            c.request_repaint();
                        }
                    }
                }
            };
            let res = client
                .explain_sentence_stream(
                    &cleaned,
                    hint.as_deref(),
                    Some(on_chunk),
                    Some(Arc::clone(&cancel)),
                )
                .await;
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            if res.error.is_none() && !res.explanation.is_empty() {
                if let Ok(mut guard) = cache.lock() {
                    guard.put(key, res.explanation.clone());
                }
            }
            let _ = tx.send(AppEvent::LiveSpeechExplainDone {
                segment_id,
                explanation: res.explanation,
                error: res.error,
                elapsed_ms: res.elapsed_ms,
            });
            if let Ok(g) = wake_ctx.lock() {
                if let Some(c) = g.as_ref() {
                    c.request_repaint();
                }
            }
        });
    }

    fn dispatch_explain_sentence(&mut self) {
        let Some((target_text, hint, should_cache)) =
            resolve_popover_explain_input(&self.popover_state)
        else {
            return;
        };
        let query_id = self.popover_state.translated_query.trim().to_string();
        let key: ExplainCacheKey = (target_text.clone(), self.config.deepseek_model.clone());
        if should_cache {
            if let Some(cached) = self
                .explain_cache
                .lock()
                .ok()
                .and_then(|mut c| c.get(&key).cloned())
            {
                self.popover_state.explain_query = query_id;
                self.popover_state.set_explain_result(cached, None, 0);
                return;
            }
        }

        let req_id = self.cancel_active_explain_request();
        let cancel = self.active_explain_cancel.clone().unwrap();
        self.popover_state.set_explain_loading(query_id);

        let client = self.deepseek.clone();
        let tx = self.event_tx.clone();
        let cache = Arc::clone(&self.explain_cache);
        let wake_ctx = Arc::clone(&self.wake_ctx);

        self.runtime.spawn(async move {
            let tx_c = tx.clone();
            let wake_c = Arc::clone(&wake_ctx);
            let cancel_c = Arc::clone(&cancel);
            let on_chunk = move |delta: &str| {
                if !cancel_c.load(Ordering::Relaxed) {
                    let _ = tx_c.send(AppEvent::ExplainSentenceChunk {
                        request_id: req_id,
                        chunk: delta.to_string(),
                    });
                    if let Ok(g) = wake_c.lock() {
                        if let Some(c) = g.as_ref() {
                            c.request_repaint();
                        }
                    }
                }
            };
            let res = client
                .explain_sentence_stream(
                    &target_text,
                    hint.as_deref(),
                    Some(on_chunk),
                    Some(Arc::clone(&cancel)),
                )
                .await;
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            if should_cache && res.error.is_none() && !res.explanation.is_empty() {
                if let Ok(mut guard) = cache.lock() {
                    guard.put(key, res.explanation.clone());
                }
            }
            let _ = tx.send(AppEvent::ExplainSentenceDone {
                request_id: req_id,
                explanation: res.explanation,
                error: res.error,
                elapsed_ms: res.elapsed_ms,
            });
            if let Ok(g) = wake_ctx.lock() {
                if let Some(c) = g.as_ref() {
                    c.request_repaint();
                }
            }
        });
    }

    fn dispatch_natural_english(&mut self) {
        let cleaned = self.popover_state.translated_query.trim().to_string();
        if !is_english_sentence_query(&cleaned, self.popover_state.active_pair) {
            return;
        }

        let key: NaturalCacheKey = (cleaned.clone(), self.config.deepseek_model.clone());
        let cached = self
            .natural_cache
            .lock()
            .ok()
            .and_then(|mut c| c.get(&key).cloned());
        if let Some(res) = cached {
            self.popover_state.set_natural_result(res);
            return;
        }

        let req_id = self.cancel_active_natural_request();
        let cancel = self.active_natural_cancel.clone().unwrap();
        self.popover_state.set_natural_loading();

        let client = self.deepseek.clone();
        let tx = self.event_tx.clone();
        let cache = Arc::clone(&self.natural_cache);
        let wake_ctx = Arc::clone(&self.wake_ctx);

        self.runtime.spawn(async move {
            let tx_chunk = tx.clone();
            let wake_chunk = Arc::clone(&wake_ctx);
            let cancel_chunk = Arc::clone(&cancel);
            let on_chunk = move |delta: &str| {
                if !cancel_chunk.load(Ordering::Relaxed) {
                    let _ = tx_chunk.send(AppEvent::NaturalEnglishChunk {
                        request_id: req_id,
                        chunk: delta.to_string(),
                    });
                    if let Ok(g) = wake_chunk.lock() {
                        if let Some(c) = g.as_ref() {
                            c.request_repaint();
                        }
                    }
                }
            };
            let result = client
                .natural_english_stream(&cleaned, Some(on_chunk), Some(Arc::clone(&cancel)))
                .await;
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            if result.error.is_none()
                && (!result.variants.is_empty() || !result.raw_text.is_empty())
            {
                if let Ok(mut guard) = cache.lock() {
                    guard.put(key, result.clone());
                }
            }
            let _ = tx.send(AppEvent::NaturalEnglishDone {
                request_id: req_id,
                result,
            });
            if let Ok(g) = wake_ctx.lock() {
                if let Some(c) = g.as_ref() {
                    c.request_repaint();
                }
            }
        });
    }

    fn dispatch_deepseek(
        &mut self,
        cleaned: &str,
        pair: LanguagePair,
        req_id: u64,
        cancel: &Arc<AtomicBool>,
    ) {
        let key: DsCacheKey = (
            cleaned.to_string(),
            pair.source,
            pair.target,
            self.config.deepseek_model.clone(),
            false,
        );
        let cached = self.ds_cache.lock().ok().and_then(|mut c| c.get(&key).cloned());
        if let Some(res) = cached {
            self.popover_state.set_deepseek_result(res);
            return;
        }
        self.popover_state.set_deepseek_loading();
        let client = self.deepseek.clone();
        let tx = self.event_tx.clone();
        let cache = Arc::clone(&self.ds_cache);
        let wake_ctx = Arc::clone(&self.wake_ctx);
        let q = cleaned.to_string();
        let cancel_ds = Arc::clone(cancel);
        self.runtime.spawn(async move {
            let tx_chunk = tx.clone();
            let wake_chunk = Arc::clone(&wake_ctx);
            let cancel_chunk = Arc::clone(&cancel_ds);
            let on_chunk = move |delta: &str| {
                if !cancel_chunk.load(Ordering::Relaxed) {
                    let _ = tx_chunk.send(AppEvent::DeepSeekChunk {
                        request_id: req_id,
                        chunk: delta.to_string(),
                    });
                    if let Ok(g) = wake_chunk.lock() {
                        if let Some(c) = g.as_ref() {
                            c.request_repaint();
                        }
                    }
                }
            };
            let result = client
                .translate_stream(&q, pair, Some(on_chunk), Some(Arc::clone(&cancel_ds)))
                .await;
            if cancel_ds.load(Ordering::Relaxed) {
                return;
            }
            if result.error.is_none() && !result.translation.is_empty() {
                if let Ok(mut guard) = cache.lock() {
                    guard.put(key, result.clone());
                }
            }
            let _ = tx.send(AppEvent::DeepSeekDone {
                request_id: req_id,
                result,
            });
            if let Ok(g) = wake_ctx.lock() {
                if let Some(c) = g.as_ref() {
                    c.request_repaint();
                }
            }
        });
    }

    fn dispatch_youdao(
        &mut self,
        cleaned: &str,
        pair: LanguagePair,
        req_id: u64,
        cancel: &Arc<AtomicBool>,
    ) {
        let key: YdCacheKey = (cleaned.to_string(), pair.source, pair.target);
        let cached = self.yd_cache.lock().ok().and_then(|mut c| c.get(&key).cloned());
        if let Some(res) = cached {
            self.popover_state.set_youdao_result(res);
            return;
        }
        self.popover_state.set_youdao_loading();
        let client = self.youdao.clone();
        let tx = self.event_tx.clone();
        let cache = Arc::clone(&self.yd_cache);
        let wake_ctx = Arc::clone(&self.wake_ctx);
        let q = cleaned.to_string();
        let cancel_yd = Arc::clone(cancel);
        self.runtime.spawn(async move {
            let result = client.lookup(&q, pair, Some(Arc::clone(&cancel_yd))).await;
            if cancel_yd.load(Ordering::Relaxed) {
                return;
            }
            if result.error.is_none()
                && (result.has_dictionary_content() || !result.sentence_translation.is_empty())
            {
                if let Ok(mut guard) = cache.lock() {
                    guard.put(key, result.clone());
                }
            }
            let _ = tx.send(AppEvent::YoudaoDone {
                request_id: req_id,
                result,
            });
            if let Ok(g) = wake_ctx.lock() {
                if let Some(c) = g.as_ref() {
                    c.request_repaint();
                }
            }
        });
    }

    fn dispatch_free_service(
        &mut self,
        service: FreeServiceKind,
        cleaned: &str,
        pair: LanguagePair,
        req_id: u64,
        cancel: &Arc<AtomicBool>,
    ) {
        let key: FreeCacheKey = (service, cleaned.to_string(), pair.source, pair.target);
        let cached = self
            .free_cache
            .lock()
            .ok()
            .and_then(|mut c| c.get(&key).cloned());
        if let Some(res) = cached {
            self.popover_state.set_free_result(service, res);
            return;
        }
        self.popover_state.set_free_loading(service);
        let tx = self.event_tx.clone();
        let cache = Arc::clone(&self.free_cache);
        let wake_ctx = Arc::clone(&self.wake_ctx);
        let q = cleaned.to_string();
        let cancel_svc = Arc::clone(cancel);
        let google = self.google.clone();
        let bing = self.bing.clone();
        let mymemory = self.mymemory.clone();
        self.runtime.spawn(async move {
            let result = match service {
                FreeServiceKind::Google => {
                    google
                        .translate(&q, pair, Some(Arc::clone(&cancel_svc)))
                        .await
                }
                FreeServiceKind::Bing => {
                    bing.translate(&q, pair, Some(Arc::clone(&cancel_svc)))
                        .await
                }
                FreeServiceKind::MyMemory => {
                    mymemory
                        .translate(&q, pair, Some(Arc::clone(&cancel_svc)))
                        .await
                }
            };
            if cancel_svc.load(Ordering::Relaxed) {
                return;
            }
            if result.error.is_none() && !result.translation.is_empty() {
                if let Ok(mut guard) = cache.lock() {
                    guard.put(key, result.clone());
                }
            }
            let _ = tx.send(AppEvent::FreeServiceDone {
                request_id: req_id,
                service,
                result,
            });
            if let Ok(g) = wake_ctx.lock() {
                if let Some(c) = g.as_ref() {
                    c.request_repaint();
                }
            }
        });
    }

    fn dispatch_single_service_if_query_present(&mut self, service: TranslationService) {
        if self.popover_state.ocr_loading {
            return;
        }
        let cleaned = self.popover_state.query_text.trim().to_string();
        if cleaned.is_empty() {
            return;
        }
        let pair = resolve_language_pair(
            &cleaned,
            self.popover_state.lang_mode.source(),
            self.popover_state.lang_mode.target(),
        );
        self.popover_state.active_pair = Some(pair);
        if self.request_id == 0 || self.active_cancel.is_none() {
            self.request_id += 1;
            self.active_cancel = Some(Arc::new(AtomicBool::new(false)));
        }
        let req_id = self.request_id;
        let cancel = self.active_cancel.clone().unwrap();

        match service {
            TranslationService::DeepSeek => {
                self.dispatch_deepseek(&cleaned, pair, req_id, &cancel);
            }
            TranslationService::Youdao => {
                self.dispatch_youdao(&cleaned, pair, req_id, &cancel);
            }
            TranslationService::Google => {
                self.dispatch_free_service(FreeServiceKind::Google, &cleaned, pair, req_id, &cancel);
            }
            TranslationService::Bing => {
                self.dispatch_free_service(FreeServiceKind::Bing, &cleaned, pair, req_id, &cancel);
            }
            TranslationService::MyMemory => {
                self.dispatch_free_service(
                    FreeServiceKind::MyMemory,
                    &cleaned,
                    pair,
                    req_id,
                    &cancel,
                );
            }
        }
    }

    fn toggle_service(&mut self, service: TranslationService) {
        let now_enabled = !self.config.is_service_enabled(service);
        self.config.set_service_enabled(service, now_enabled);
        if self.settings_state.open {
            self.settings_state
                .draft
                .set_service_enabled(service, now_enabled);
        }
        let _ = save_config(&self.config, None, None);
        if now_enabled {
            self.dispatch_single_service_if_query_present(service);
        }
    }

    fn translate_image(
        &mut self,
        ctx: &egui::Context,
        image: RgbaImageData,
        physical_x: Option<i32>,
        physical_y: Option<i32>,
    ) {
        if image.is_empty() {
            return;
        }
        let req_id = self.cancel_active_request();
        let cancel = self.active_cancel.clone().unwrap();

        self.popover_state.set_ocr_loading();
        let anchor = match (physical_x, physical_y) {
            (Some(x), Some(y)) => PopoverAnchor::NearPoint(x, y),
            _ => PopoverAnchor::InPlace,
        };
        self.show_popover_at(ctx, anchor);

        let ocr = Arc::clone(&self.ocr);
        let tx = self.event_tx.clone();
        let wake_ctx = Arc::clone(&self.wake_ctx);
        let px = physical_x.unwrap_or(-1);
        let py = physical_y.unwrap_or(-1);

        std::thread::Builder::new()
            .name(format!("GlossaOCR-{req_id}"))
            .spawn(move || {
                let res = ocr.recognize_rgba(&image);
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let _ = tx.send(AppEvent::OcrDone {
                    request_id: req_id,
                    result: res,
                    physical_x: px,
                    physical_y: py,
                });
                if let Ok(g) = wake_ctx.lock() {
                    if let Some(c) = g.as_ref() {
                        c.request_repaint();
                    }
                }
            })
            .ok();
    }

    fn start_screenshot_capture(&mut self, ctx: &egui::Context) {
        self.hover_pill.hide();
        self.screenshot_state.cancel();
        self.screenshot_overlay_focused = false;
        self.screenshot_focus_attempts = 0;
        if self.popover_visible {
            self.hide_popover(ctx);
        }
        self.set_mouse_passthrough(ctx, true);
        self.set_root_hidden(ctx, true);
        self.pending_screenshot_at = Some(Instant::now() + Duration::from_millis(60));
        ctx.request_repaint_after(Duration::from_millis(65));
    }

    fn launch_screenshot_overlay_now(&mut self, ctx: &egui::Context) {
        if let Some(cap) = capture_virtual_desktop() {
            self.screenshot_overlay_focused = false;
            self.screenshot_focus_attempts = 0;
            self.screenshot_state.start(
                ctx,
                cap.left,
                cap.top,
                cap.width,
                cap.height,
                &cap.image.pixels,
            );
            self.active_desktop_capture = Some(cap);
            ctx.request_repaint();
        }
    }

    fn poll_clipboard_screenshot(&mut self, ctx: &egui::Context) {
        if is_capturing() {
            return;
        }
        let seq = get_clipboard_sequence();
        if seq == self.last_clip_seq {
            self.pending_clip_image = None;
            return;
        }
        if !self.config.auto_translate_screenshot || self.screenshot_state.active {
            self.last_clip_seq = seq;
            self.clip_settled_seq.store(seq, Ordering::Release);
            self.pending_clip_image = None;
            self.clip_retry_seq = None;
            self.clip_retry_count = 0;
            return;
        }
        if !has_clipboard_image() || has_clipboard_text() {
            self.last_clip_seq = seq;
            self.clip_settled_seq.store(seq, Ordering::Release);
            self.pending_clip_image = None;
            self.clip_retry_seq = None;
            self.clip_retry_count = 0;
            return;
        }

        // Wait 120ms after a new image-only clipboard sequence appears so Snipaste / Snipping
        // Tool finishes writing all clipboard formats cleanly without lock contention.
        let already_settled = self.clip_settled_seq.load(Ordering::Acquire) == seq;
        if !already_settled {
            let now = Instant::now();
            match self.pending_clip_image {
                Some((pending_seq, due)) if pending_seq == seq => {
                    if now < due {
                        ctx.request_repaint_after(due.saturating_duration_since(now));
                        return;
                    }
                }
                _ => {
                    let delay = Duration::from_millis(CLIPBOARD_IMAGE_SETTLE_MS);
                    self.pending_clip_image = Some((seq, now + delay));
                    ctx.request_repaint_after(delay);
                    return;
                }
            }
        }
        self.pending_clip_image = None;

        let Some(img) = grab_clipboard_image() else {
            if self.clip_retry_seq == Some(seq) {
                self.clip_retry_count += 1;
            } else {
                self.clip_retry_seq = Some(seq);
                self.clip_retry_count = 1;
            }
            if self.clip_retry_count >= 3 {
                self.last_clip_seq = seq;
                self.clip_settled_seq.store(seq, Ordering::Release);
                self.clip_retry_seq = None;
                self.clip_retry_count = 0;
            } else {
                self.clip_settled_seq
                    .store(self.last_clip_seq, Ordering::Release);
                let delay = Duration::from_millis(CLIPBOARD_IMAGE_SETTLE_MS);
                self.pending_clip_image = Some((seq, Instant::now() + delay));
                ctx.request_repaint_after(delay);
            }
            return;
        };

        self.last_clip_seq = seq;
        self.clip_settled_seq.store(seq, Ordering::Release);
        self.clip_retry_seq = None;
        self.clip_retry_count = 0;

        let fp = image_fingerprint(&img);
        if fp.is_empty() || fp == self.last_ocr_fingerprint {
            return;
        }
        self.last_ocr_fingerprint = fp;
        let (cx, cy) = get_cursor_pos();
        self.translate_image(ctx, img, Some(cx), Some(cy));
    }

    fn apply_saved_settings(&mut self, ctx: &egui::Context, mut new_cfg: AppConfig) {
        new_cfg.popover_width = self.config.popover_width;
        new_cfg.popover_height = self.config.popover_height;
        new_cfg.auto_start = set_autostart(new_cfg.auto_start, None, None);

        let ds_changed = new_cfg.deepseek_api_key != self.config.deepseek_api_key
            || new_cfg.deepseek_base_url != self.config.deepseek_base_url
            || new_cfg.deepseek_model != self.config.deepseek_model;
        let yd_changed = new_cfg.youdao_app_key != self.config.youdao_app_key
            || new_cfg.youdao_app_secret != self.config.youdao_app_secret;

        if ds_changed {
            self.cancel_active_request();
            self.live_req_cancel.store(true, Ordering::Relaxed);
            self.live_req_cancel = Arc::new(AtomicBool::new(false));
            self.live_state.cancel_in_flight_requests();
            self.popover_state.deepseek_loading = false;
            self.popover_state.cancel_natural_loading();
            self.popover_state.cancel_explain_loading();
            self.deepseek = DeepSeekTranslator::new(
                new_cfg.deepseek_api_key.clone(),
                new_cfg.deepseek_base_url.clone(),
                new_cfg.deepseek_model.clone(),
                20,
            );
            if let Ok(mut c) = self.ds_cache.lock() {
                c.clear();
            }
            if let Ok(mut c) = self.natural_cache.lock() {
                c.clear();
            }
            if let Ok(mut c) = self.explain_cache.lock() {
                c.clear();
            }
        }
        if yd_changed {
            self.cancel_active_request();
            self.popover_state.youdao_loading = false;
            self.popover_state.cancel_natural_loading();
            self.popover_state.cancel_explain_loading();
            self.youdao = YoudaoTranslator::new(
                new_cfg.youdao_app_key.clone(),
                new_cfg.youdao_app_secret.clone(),
                8,
            );
            if let Ok(mut c) = self.yd_cache.lock() {
                c.clear();
            }
        }

        self.hover_enabled_flag
            .store(new_cfg.enable_hover_icon, Ordering::Relaxed);
        self.hover_dwell_ms_atomic
            .store(new_cfg.hover_dwell_ms, Ordering::Relaxed);
        self.hover_theme_dark
            .store(new_cfg.theme == ThemeMode::Dark, Ordering::Relaxed);
        self.auto_screenshot_flag
            .store(new_cfg.auto_translate_screenshot, Ordering::Relaxed);
        self.live_enabled_flag
            .store(new_cfg.enable_live_speech, Ordering::Relaxed);
        self.hooks.set_hover_enabled(new_cfg.enable_hover_icon);
        if !new_cfg.enable_hover_icon {
            self.hover_pill.hide();
        }
        self.last_clip_seq = get_clipboard_sequence();
        self.clip_settled_seq
            .store(self.last_clip_seq, Ordering::Release);
        self.pending_clip_image = None;

        let was_live_enabled = self.config.enable_live_speech;
        let prev_pin_by_default = self.config.pin_by_default;
        let live_params_changed = new_cfg.live_speech_source != self.config.live_speech_source
            || new_cfg.live_speech_engine != self.config.live_speech_engine
            || new_cfg.stt_api_key != self.config.stt_api_key
            || new_cfg.stt_base_url != self.config.stt_base_url
            || new_cfg.stt_model != self.config.stt_model;
        let prev_enabled = self.config.enabled_services();
        self.config = new_cfg;
        if self.config.pin_by_default != prev_pin_by_default {
            self.popover_state.pinned = self.config.pin_by_default;
        }
        self.refresh_live_model_status();

        if !self.config.enable_live_speech {
            // Turning Live Speech OFF in Settings immediately stops capture & frees all model RAM.
            self.live_state.panel_active = false;
            self.live_state.subtitle_bar_open = false;
            self.subtitle_bar_target_phys = None;
            self.subtitle_bar_positioned = false;
            self.stop_live_speech_session();
        } else if !was_live_enabled {
            // User just turned Live Speech ON in Settings -> open Live Speech & start listening immediately!
            self.open_live_speech_experience(ctx, true);
        } else if live_params_changed && self.live_state.is_active_session() {
            self.start_live_speech_session();
        }

        let _ = save_config(&self.config, None, None);
        self.tray.sync_state(&self.config);
        apply_egui_theme(ctx, self.config.theme, self.config.font_size);
        self.last_applied_theme = Some((self.config.theme, self.config.font_size));

        if self.popover_visible {
            for svc in TranslationService::ALL {
                if !prev_enabled.is_enabled(svc) && self.config.is_service_enabled(svc) {
                    self.dispatch_single_service_if_query_present(svc);
                }
            }
        }
    }

    fn open_settings_panel(&mut self, ctx: &egui::Context) {
        self.config.auto_start = is_autostart_enabled(None);
        if !self.settings_state.open {
            self.settings_initial_pos = self.compute_settings_initial_pos(ctx);
        }
        self.settings_state.open_with(&self.config);
    }

    fn compute_settings_initial_pos(&self, ctx: &egui::Context) -> Option<egui::Pos2> {
        if !self.popover_visible {
            return None;
        }
        let (pl, pt, pr, _pb) = get_win32_window_rect(self.main_hwnd.load(Ordering::Acquire))?;
        let ppp = ctx.pixels_per_point().max(0.5);
        let work = monitor_work_area_for_point(pl, pt);
        let sw = (448.0 * ppp).round() as i32;
        let sh = (660.0 * ppp).round() as i32;
        let gap = (12.0 * ppp).round() as i32;

        let x = if pr + gap + sw <= work.2 - 8 {
            pr + gap
        } else if pl - gap - sw >= work.0 + 8 {
            pl - gap - sw
        } else {
            (work.2 - sw - 16).max(work.0 + 8)
        };
        let y = pt.clamp(work.1 + 8, (work.3 - sh - 8).max(work.1 + 8));
        Some(egui::pos2(x as f32 / ppp, y as f32 / ppp))
    }

    fn set_auto_screenshot_enabled(&mut self, enabled: bool) {
        self.config.auto_translate_screenshot = enabled;
        self.auto_screenshot_flag.store(enabled, Ordering::Relaxed);
        self.last_clip_seq = get_clipboard_sequence();
        self.clip_settled_seq
            .store(self.last_clip_seq, Ordering::Release);
        self.pending_clip_image = None;
        if self.settings_state.open {
            self.settings_state.draft.auto_translate_screenshot = enabled;
        }
        let _ = save_config(&self.config, None, None);
        self.tray.sync_state(&self.config);
    }

    fn process_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.event_rx.try_recv() {
            match ev {
                AppEvent::MouseSelectionCaptured {
                    text,
                    physical_x,
                    physical_y,
                } => {
                    if self.config.enable_hover_icon {
                        self.hover_pill.handle().show_for_selection(
                            text,
                            physical_x,
                            physical_y,
                            self.config.hover_dwell_ms,
                            self.config.theme,
                        );
                    }
                }
                AppEvent::HoverTriggered {
                    text,
                    physical_x,
                    physical_y,
                } => {
                    self.hover_pill.hide();
                    self.translate_text(
                        ctx,
                        &text,
                        LangCode::Auto,
                        LangCode::Auto,
                        PopoverAnchor::AtFloatIcon(physical_x, physical_y),
                        true,
                        true,
                    );
                }
                AppEvent::HoverNaturalTriggered {
                    text,
                    physical_x,
                    physical_y,
                } => {
                    self.hover_pill.hide();
                    self.translate_text(
                        ctx,
                        &text,
                        LangCode::Auto,
                        LangCode::Auto,
                        PopoverAnchor::AtFloatIcon(physical_x, physical_y),
                        true,
                        true,
                    );
                    self.dispatch_natural_english();
                }
                AppEvent::HotkeyTriggered {
                    text,
                    physical_x,
                    physical_y,
                } => {
                    self.hover_pill.hide();
                    if let Some(t) = text.filter(|s| !s.trim().is_empty()) {
                        self.translate_text(
                            ctx,
                            &t,
                            LangCode::Auto,
                            LangCode::Auto,
                            PopoverAnchor::NearPoint(physical_x, physical_y),
                            true,
                            true,
                        );
                    } else if should_ocr_clipboard_on_hotkey(
                        self.config.auto_translate_screenshot,
                        has_clipboard_image(),
                        has_clipboard_text(),
                    ) {
                        if let Some(img) = grab_clipboard_image() {
                            let fp = image_fingerprint(&img);
                            let skip_dup = !fp.is_empty() && fp == self.last_ocr_fingerprint;
                            if !skip_dup {
                                self.last_clip_seq = get_clipboard_sequence();
                                self.clip_settled_seq
                                    .store(self.last_clip_seq, Ordering::Release);
                                self.pending_clip_image = None;
                                self.last_ocr_fingerprint = fp;
                                self.translate_image(ctx, img, Some(physical_x), Some(physical_y));
                                continue;
                            }
                        }
                        self.cancel_active_request();
                        self.popover_state.open_empty();
                        self.show_popover_at(ctx, PopoverAnchor::NearPoint(physical_x, physical_y));
                    } else if self.config.enable_live_speech && self.config.live_speech_auto_listen {
                        self.open_live_speech_experience(ctx, true);
                    } else {
                        self.cancel_active_request();
                        self.popover_state.open_empty();
                        self.show_popover_at(ctx, PopoverAnchor::NearPoint(physical_x, physical_y));
                    }
                }
                AppEvent::ScreenshotHotkeyTriggered | AppEvent::TrayScreenshot => {
                    self.start_screenshot_capture(ctx);
                }
                AppEvent::LiveSpeechHotkeyTriggered | AppEvent::TrayToggleLiveSpeech => {
                    if !self.config.enable_live_speech {
                        continue;
                    }
                    self.hover_pill.hide();
                    if self.live_state.subtitle_bar_open {
                        // Close Subtitle Bar & unload model RAM
                        self.handle_live_speech_action(ctx, LiveSpeechAction::CloseSubtitleBar);
                    } else if self.popover_visible && self.live_state.panel_active {
                        // Already showing Live panel: toggle listening or hide
                        if self.live_state.is_active_session() {
                            self.stop_live_speech_session();
                        } else {
                            self.start_live_speech_session();
                        }
                    } else {
                        self.open_live_speech_experience(ctx, true);
                    }
                }
                AppEvent::LiveSpeechDownloadProgress {
                    engine,
                    downloaded_bytes,
                    total_bytes,
                } => {
                    self.live_state.download_progress = Some((engine, downloaded_bytes, total_bytes));
                    self.settings_state.model_download_progress =
                        Some((engine, downloaded_bytes, total_bytes));
                }
                AppEvent::LiveSpeechModelReady { engine } => {
                    if self
                        .live_state
                        .download_progress
                        .is_some_and(|(e, _, _)| e == engine)
                    {
                        self.live_state.download_progress = None;
                    }
                    if self
                        .settings_state
                        .model_download_progress
                        .is_some_and(|(e, _, _)| e == engine)
                    {
                        self.settings_state.model_download_progress = None;
                    }
                    self.settings_state.model_status_note = None;
                    self.refresh_live_model_status();
                }
                AppEvent::LiveSpeechModelDownloadFailed { engine, error } => {
                    if self
                        .settings_state
                        .model_download_progress
                        .is_some_and(|(e, _, _)| e == engine)
                    {
                        self.settings_state.model_download_progress = None;
                    }
                    self.settings_state.model_status_note = Some(error);
                }
                AppEvent::LiveSpeechStatusChanged { state, message } => {
                    self.live_state.set_status(state, message);
                }
                AppEvent::LiveSpeechAudioLevel(level) => {
                    self.live_state.audio_level = level;
                }
                AppEvent::LiveSpeechInterim {
                    segment_id,
                    english,
                } => {
                    self.live_state.set_interim(segment_id, english.clone());
                    self.dispatch_live_interim_translation(segment_id, &english);
                }
                AppEvent::LiveSpeechFinal {
                    segment_id,
                    english,
                    elapsed_ms,
                } => {
                    self.live_state.push_final(segment_id, english.clone(), elapsed_ms);
                    self.dispatch_live_final_translation(segment_id, &english);
                }
                AppEvent::LiveSpeechInterimTranslationDone {
                    segment_id,
                    english,
                    translation,
                } => {
                    self.live_state
                        .set_interim_translation(segment_id, &english, translation);
                }
                AppEvent::LiveSpeechTranslationChunk { segment_id, chunk } => {
                    self.live_state.append_translation_chunk(segment_id, &chunk);
                }
                AppEvent::LiveSpeechTranslationDone {
                    segment_id,
                    translation,
                    engine_label,
                    error,
                    elapsed_ms,
                } => {
                    self.live_state.finish_translation(
                        segment_id,
                        translation,
                        engine_label,
                        error,
                        elapsed_ms,
                    );
                }
                AppEvent::LiveSpeechSegmentIgnored { segment_id } => {
                    self.live_state.remove_segment(segment_id);
                }
                AppEvent::LiveSpeechExplainChunk { segment_id, chunk } => {
                    self.live_state.append_explain_chunk(segment_id, &chunk);
                }
                AppEvent::LiveSpeechExplainDone {
                    segment_id,
                    explanation,
                    error,
                    elapsed_ms,
                } => {
                    self.live_state
                        .finish_explain(segment_id, explanation, error, elapsed_ms);
                }
                AppEvent::DismissHoverRequested => {
                    self.hover_pill.hide();
                }
                AppEvent::DismissOutsideClick {
                    physical_x,
                    physical_y,
                } => {
                    // Keep the translation panel open and interactive while Settings is open.
                    if self.popover_visible
                        && !self.popover_state.pinned
                        && !self.settings_state.open
                    {
                        let raw_hwnd = self.main_hwnd.load(Ordering::Acquire);
                        let outside =
                            is_point_outside_win32_window(raw_hwnd, physical_x, physical_y)
                                .unwrap_or_else(|| {
                                    let ppp = ctx.pixels_per_point().max(0.5);
                                    ctx.input(|i| {
                                        if let Some(rect) = i.viewport().outer_rect {
                                            let lx = physical_x as f32 / ppp;
                                            let ly = physical_y as f32 / ppp;
                                            !rect.contains(egui::pos2(lx, ly))
                                        } else {
                                            true
                                        }
                                    })
                                });
                        if outside {
                            self.hide_popover(ctx);
                        }
                    }
                }
                AppEvent::OcrDone {
                    request_id,
                    result,
                    physical_x,
                    physical_y,
                } => {
                    if request_id != self.request_id || !self.popover_visible {
                        continue;
                    }
                    let cleaned = result.text.trim().to_string();
                    if cleaned.is_empty() {
                        let msg = if result.error.trim().is_empty() {
                            "No readable text found in screenshot.".to_string()
                        } else {
                            result.error
                        };
                        self.popover_state.set_ocr_error(msg);
                    } else {
                        let anchor = if physical_x >= 0 && physical_y >= 0 {
                            PopoverAnchor::NearPoint(physical_x, physical_y)
                        } else {
                            PopoverAnchor::InPlace
                        };
                        self.translate_text(
                            ctx,
                            &cleaned,
                            LangCode::Auto,
                            LangCode::Auto,
                            anchor,
                            false,
                            true,
                        );
                    }
                }
                AppEvent::DeepSeekChunk { request_id, chunk } => {
                    if request_id == self.request_id {
                        self.popover_state.append_deepseek_chunk(&chunk);
                    }
                }
                AppEvent::DeepSeekDone { request_id, result } => {
                    if request_id == self.request_id {
                        self.popover_state.set_deepseek_result(result);
                    }
                }
                AppEvent::NaturalEnglishChunk { request_id, chunk } => {
                    if request_id == self.natural_request_id {
                        self.popover_state.append_natural_chunk(&chunk);
                    }
                }
                AppEvent::NaturalEnglishDone { request_id, result } => {
                    if request_id == self.natural_request_id {
                        self.popover_state.set_natural_result(result);
                    }
                }
                AppEvent::ExplainSentenceChunk { request_id, chunk } => {
                    if request_id == self.explain_request_id {
                        self.popover_state.append_explain_chunk(&chunk);
                    }
                }
                AppEvent::ExplainSentenceDone {
                    request_id,
                    explanation,
                    error,
                    elapsed_ms,
                } => {
                    if request_id == self.explain_request_id {
                        self.popover_state
                            .set_explain_result(explanation, error, elapsed_ms);
                    }
                }
                AppEvent::YoudaoDone { request_id, result } => {
                    if request_id == self.request_id {
                        self.popover_state.set_youdao_result(result);
                    }
                }
                AppEvent::FreeServiceDone {
                    request_id,
                    service,
                    result,
                } => {
                    if request_id == self.request_id {
                        self.popover_state.set_free_result(service, result);
                    }
                }
                AppEvent::TrayOpen => {
                    self.hover_pill.hide();
                    if self.config.enable_live_speech && self.config.live_speech_auto_listen {
                        self.open_live_speech_experience(ctx, true);
                    } else if self.popover_visible {
                        focus_win32_window(self.main_hwnd.load(Ordering::Acquire));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    } else {
                        let (cx, cy) = get_cursor_pos();
                        self.cancel_active_request();
                        self.popover_state.open_empty();
                        self.show_popover_at(ctx, PopoverAnchor::NearPoint(cx, cy));
                    }
                }
                AppEvent::TrayToggleHover(enabled) => {
                    self.config.enable_hover_icon = enabled;
                    self.hover_enabled_flag.store(enabled, Ordering::Relaxed);
                    self.hooks.set_hover_enabled(enabled);
                    if !enabled {
                        self.hover_pill.hide();
                    }
                    let _ = save_config(&self.config, None, None);
                    self.tray.sync_state(&self.config);
                }
                AppEvent::TrayToggleAutoScreenshot(enabled) => {
                    self.set_auto_screenshot_enabled(enabled);
                }
                AppEvent::TrayToggleAutostart(enabled) => {
                    self.config.auto_start = set_autostart(enabled, None, None);
                    let _ = save_config(&self.config, None, None);
                    self.tray.sync_state(&self.config);
                }
                AppEvent::TrayToggleTheme => {
                    self.config.theme = self.config.theme.toggled();
                    self.hover_theme_dark
                        .store(self.config.theme == ThemeMode::Dark, Ordering::Relaxed);
                    apply_egui_theme(ctx, self.config.theme, self.config.font_size);
                    self.last_applied_theme = Some((self.config.theme, self.config.font_size));
                    let _ = save_config(&self.config, None, None);
                    self.tray.sync_state(&self.config);
                }
                AppEvent::TrayOpenSettings => {
                    self.hover_pill.hide();
                    self.open_settings_panel(ctx);
                }
                AppEvent::TrayQuit => {
                    self.pending_quit = true;
                }
            }
        }
    }

    fn handle_audio_request(&self, url: String) {
        if url.is_empty() {
            return;
        }
        if let Some(cached_path) = self.audio.cached_file_for_url(&url) {
            self.audio.play_file(&cached_path);
            return;
        }
        let client = self.youdao.clone();
        let audio = Arc::clone(&self.audio);
        self.runtime.spawn(async move {
            if let Some(bytes) = client.download_audio(&url).await {
                audio.play_mp3_bytes(&url, &bytes);
            }
        });
    }
}

impl eframe::App for GlossaApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        egui::Rgba::TRANSPARENT.to_array()
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.startup_probe_mode {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        if self.main_hwnd.load(Ordering::Relaxed) == 0 {
            let hwnd = find_current_thread_hwnd();
            if hwnd != 0 {
                self.main_hwnd.store(hwnd, Ordering::Release);
                self.set_dwm_chrome(self.popover_visible);
                set_win32_mouse_passthrough(hwnd, self.mouse_passthrough);
            }
        } else if self.dwm_chrome_state.is_none() {
            self.set_dwm_chrome(self.popover_visible);
        }

        if let Some((cx, cy)) = self.pending_popover_pos.take() {
            if self.pending_auto_live_open {
                self.pending_auto_live_open = false;
                self.open_live_speech_experience(ctx, true);
            } else {
                self.show_popover_at(ctx, PopoverAnchor::NearPoint(cx, cy));
            }
        }

        self.process_events(ctx);

        if self.pending_quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        if !self.popover_visible {
            self.set_mouse_passthrough(ctx, true);
        }

        if let Some(due) = self.pending_screenshot_at {
            if Instant::now() >= due {
                self.pending_screenshot_at = None;
                self.launch_screenshot_overlay_now(ctx);
            } else {
                ctx.request_repaint_after(Duration::from_millis(16));
            }
        }

        let clip_woke = self.pending_clip_image.is_none()
            && self.clip_settled_seq.load(Ordering::Acquire) != self.last_clip_seq;
        let clip_pending_due = self
            .pending_clip_image
            .is_some_and(|(_, due)| Instant::now() >= due);
        if clip_woke
            || clip_pending_due
            || self.last_clip_poll.elapsed() >= Duration::from_millis(350)
        {
            self.last_clip_poll = Instant::now();
            self.poll_clipboard_screenshot(ctx);
        }

        let desired_theme = (self.config.theme, self.config.font_size);
        if self.last_applied_theme != Some(desired_theme) {
            apply_egui_theme(ctx, self.config.theme, self.config.font_size);
            self.last_applied_theme = Some(desired_theme);
        }

        // Intercept window close button (hide to tray instead of quitting unless TrayQuit)
        if ctx.input(|i| i.viewport().close_requested()) && !self.pending_quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide_popover(ctx);
        }

        // Track user-resized popover dimensions only after the popover has been stable for >300ms
        // and the pointer is released, rejecting bogus transient sizes (< 360 or > 1000).
        if self.popover_visible {
            if let Some(inner) = ctx.input(|i| i.viewport().inner_rect) {
                let raw_w = inner.width().round();
                let raw_h = inner.height().round();
                if (360.0..=1000.0).contains(&raw_w) && (300.0..=1000.0).contains(&raw_h) {
                    let w = raw_w as u32;
                    let h = (raw_h as u32).min(900);
                    let stable = self
                        .popover_shown_at
                        .is_some_and(|shown| {
                            shown.elapsed() > Duration::from_millis(POPOVER_SIZE_STABLE_MS)
                        });
                    if !stable {
                        if !self.popover_size_synced {
                            self.last_saved_width = w;
                            self.last_saved_height = h;
                        }
                    } else {
                        self.popover_size_synced = true;
                        if ctx.input(|i| !i.pointer.primary_down())
                            && (w.abs_diff(self.last_saved_width) >= 8
                                || h.abs_diff(self.last_saved_height) >= 8)
                        {
                            self.last_saved_width = w;
                            self.last_saved_height = h;
                            self.config.popover_width = w;
                            self.config.popover_height = h;
                            let _ = save_config(&self.config, None, None);
                        }
                    }
                }
            }
        }

        // ---- Main Popover Surface ----
        if self.live_model_checked_engine != self.config.live_speech_engine {
            self.refresh_live_model_status();
        }
        let live_popover_cfg = LivePopoverConfig {
            enabled: self.config.enable_live_speech,
            source: self.config.live_speech_source,
            engine: self.config.live_speech_engine,
            translator: self.config.live_speech_translator,
            model_ready: self.live_model_ready_cache,
        };
        let mut actions = Vec::new();
        egui::CentralPanel::default()
            .frame(egui::Frame::none())
            .show(ctx, |ui| {
                if self.popover_visible {
                    actions = render_popover(
                        ctx,
                        ui,
                        &mut self.popover_state,
                        &mut self.live_state,
                        live_popover_cfg,
                        self.config.theme,
                        self.config.font_size,
                        self.config.enabled_services(),
                        self.config.auto_translate_screenshot,
                    );
                }
            });

        for action in actions {
            match action {
                PopoverAction::SubmitQuery {
                    text,
                    override_source,
                    override_target,
                } => {
                    self.translate_text(
                        ctx,
                        &text,
                        override_source,
                        override_target,
                        PopoverAnchor::InPlace,
                        false,
                        false,
                    );
                }
                PopoverAction::RequestAudio(url) => {
                    self.handle_audio_request(url);
                }
                PopoverAction::RequestScreenshot => {
                    self.start_screenshot_capture(ctx);
                }
                PopoverAction::ToggleAutoScreenshot => {
                    self.set_auto_screenshot_enabled(!self.config.auto_translate_screenshot);
                }
                PopoverAction::ToggleService(service) => {
                    self.toggle_service(service);
                }
                PopoverAction::RequestNaturalEnglish => {
                    self.dispatch_natural_english();
                }
                PopoverAction::RequestExplainSentence => {
                    self.dispatch_explain_sentence();
                }
                PopoverAction::RequestSettings => {
                    self.open_settings_panel(ctx);
                }
                PopoverAction::StartDrag => {
                    let can_start = self
                        .last_drag_start
                        .is_none_or(|t| t.elapsed() >= Duration::from_millis(120));
                    if can_start {
                        self.last_drag_start = Some(Instant::now());
                        let raw_hwnd = self.main_hwnd.load(Ordering::Acquire);
                        if cfg!(windows) && raw_hwnd != 0 {
                            start_win32_window_drag(raw_hwnd);
                        } else {
                            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                        }
                    }
                }
                PopoverAction::ToggleTheme => {
                    self.config.theme = self.config.theme.toggled();
                    self.hover_theme_dark
                        .store(self.config.theme == ThemeMode::Dark, Ordering::Relaxed);
                    apply_egui_theme(ctx, self.config.theme, self.config.font_size);
                    self.last_applied_theme = Some((self.config.theme, self.config.font_size));
                    let _ = save_config(&self.config, None, None);
                    self.tray.sync_state(&self.config);
                }
                PopoverAction::CopyText(text) => {
                    let _ = set_clipboard_text(&text, 5, 15, false);
                }
                PopoverAction::ToggleLivePanel => {
                    if self.config.enable_live_speech {
                        let entering = !self.live_state.panel_active;
                        self.live_state.panel_active = entering;
                        if entering {
                            self.popover_state.pinned = true;
                            if !self.live_state.is_active_session() {
                                self.start_live_speech_session();
                            }
                        } else if !self.live_state.subtitle_bar_open {
                            // Returning to normal lookup mode unloads the speech model immediately.
                            self.popover_state.pinned = self.config.pin_by_default;
                            self.stop_live_speech_session();
                        }
                    }
                }
                PopoverAction::Live(live_act) => {
                    self.handle_live_speech_action(ctx, live_act);
                }
                PopoverAction::Close => {
                    self.hide_popover(ctx);
                }
            }
        }

        // ---- Settings Viewport ---- (Hover pill is now a pure Win32 UpdateLayeredWindow — zero OpenGL / zero blinking!)
        if self.settings_state.open {
            let mut settings_action = None;
            let theme = self.config.theme;
            let mut settings_builder = egui::ViewportBuilder::default()
                .with_title("Glossa Settings")
                .with_inner_size([440.0, 620.0])
                .with_resizable(false)
                .with_always_on_top();
            if let Some(pos) = self.settings_initial_pos {
                settings_builder = settings_builder.with_position(pos);
            }
            ctx.show_viewport_immediate(
                egui::ViewportId::from_hash_of("glossa_settings_dialog"),
                settings_builder,
                |vctx, _class| {
                    if vctx.input(|i| i.viewport().close_requested()) {
                        settings_action = Some(SettingsAction::Cancel);
                    }
                    egui::CentralPanel::default()
                        .frame(egui::Frame::none())
                        .show(vctx, |ui| {
                            if let Some(act) = render_settings_dialog(ui, &mut self.settings_state, theme) {
                                settings_action = Some(act);
                            }
                        });
                },
            );
            if let Some(act) = settings_action {
                match act {
                    SettingsAction::Save(cfg) => {
                        self.settings_initial_pos = None;
                        self.settings_state.open = false;
                        self.apply_saved_settings(ctx, cfg);
                    }
                    SettingsAction::Cancel => {
                        self.settings_initial_pos = None;
                        self.settings_state.open = false;
                    }
                    SettingsAction::DownloadLocalModel(engine) => {
                        self.start_background_model_download(engine);
                    }
                    SettingsAction::DeleteLocalModel(engine) => {
                        if self
                            .live_session
                            .as_ref()
                            .is_some_and(|s| s.params().engine == engine)
                        {
                            self.stop_live_speech_session();
                        }
                        if let Err(err) = delete_local_model(engine) {
                            self.settings_state.model_status_note = Some(err);
                        } else {
                            self.settings_state.model_status_note = None;
                        }
                        self.refresh_live_model_status();
                    }
                }
            }
        }

        // ---- Compact Floating Subtitle Bar Viewport ----
        if self.live_state.subtitle_bar_open && self.config.enable_live_speech {
            let theme = self.config.theme;
            let font_size = self.config.font_size;
            let source = self.config.live_speech_source;
            let translator = self.config.live_speech_translator;
            let mut sub_builder = egui::ViewportBuilder::default()
                .with_title(SUBTITLE_BAR_TITLE)
                .with_decorations(false)
                .with_transparent(true)
                .with_always_on_top()
                .with_taskbar(false)
                .with_resizable(true)
                .with_inner_size([SUBTITLE_BAR_DEFAULT_W, SUBTITLE_BAR_DEFAULT_H])
                .with_min_inner_size([420.0, 88.0]);
            if let Some(pos) = self.subtitle_bar_initial_pos {
                sub_builder = sub_builder.with_position(pos);
            }

            let mut sub_actions = Vec::new();
            let target_phys = self.subtitle_bar_target_phys;
            ctx.show_viewport_immediate(
                egui::ViewportId::from_hash_of("glossa_subtitle_bar"),
                sub_builder,
                |vctx, _class| {
                    if !self.subtitle_bar_positioned {
                        let sub_hwnd = find_current_thread_hwnd_by_title(SUBTITLE_BAR_TITLE);
                        if sub_hwnd != 0 {
                            apply_win11_dwm_styling(sub_hwnd, true);
                            if let Some((px, py, pw, ph)) = target_phys {
                                position_win32_no_activate(sub_hwnd, px, py, pw, ph);
                            }
                            self.subtitle_bar_positioned = true;
                        }
                    }
                    if vctx.input(|i| i.viewport().close_requested()) {
                        sub_actions.push(LiveSpeechAction::CloseSubtitleBar);
                    }
                    egui::CentralPanel::default()
                        .frame(egui::Frame::none())
                        .show(vctx, |ui| {
                            sub_actions.extend(render_subtitle_bar(
                                vctx,
                                ui,
                                &mut self.live_state,
                                theme,
                                font_size,
                                source,
                                translator,
                            ));
                        });
                },
            );

            for act in sub_actions {
                self.handle_live_speech_action(ctx, act);
            }
        }

        // ---- Fullscreen Screenshot Overlay Viewport ----
        if self.screenshot_state.active {
            let ppp = ctx.pixels_per_point().max(0.5);
            let left = self.screenshot_state.capture_left as f32 / ppp;
            let top = self.screenshot_state.capture_top as f32 / ppp;
            let width = self.screenshot_state.capture_width as f32 / ppp;
            let height = self.screenshot_state.capture_height as f32 / ppp;
            let cap_left = self.screenshot_state.capture_left;
            let cap_top = self.screenshot_state.capture_top;
            let cap_w = self.screenshot_state.capture_width as i32;
            let cap_h = self.screenshot_state.capture_height as i32;

            let mut shot_action = None;
            let mut needs_focus_retry = false;
            ctx.show_viewport_immediate(
                egui::ViewportId::from_hash_of("glossa_screenshot_overlay"),
                egui::ViewportBuilder::default()
                    .with_title(SCREENSHOT_OVERLAY_TITLE)
                    .with_decorations(false)
                    .with_always_on_top()
                    .with_active(true)
                    .with_taskbar(false)
                    .with_resizable(false)
                    .with_position([left, top])
                    .with_inner_size([width.max(100.0), height.max(100.0)]),
                |vctx, _class| {
                    if !self.screenshot_overlay_focused {
                        vctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                        let overlay_hwnd =
                            find_current_thread_hwnd_by_title(SCREENSHOT_OVERLAY_TITLE);
                        if overlay_hwnd != 0 {
                            position_and_focus_win32_overlay(
                                overlay_hwnd,
                                cap_left,
                                cap_top,
                                cap_w,
                                cap_h,
                            );
                            self.screenshot_overlay_focused = true;
                        } else if cfg!(not(windows)) || self.screenshot_focus_attempts >= 5 {
                            self.screenshot_overlay_focused = true;
                        } else {
                            self.screenshot_focus_attempts += 1;
                            needs_focus_retry = true;
                        }
                    }

                    egui::CentralPanel::default()
                        .frame(egui::Frame::none())
                        .show(vctx, |ui| {
                            shot_action =
                                render_screenshot_overlay(vctx, ui, &mut self.screenshot_state);
                        });
                },
            );

            if needs_focus_retry {
                ctx.request_repaint();
            }

            if shot_action.is_none() && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                shot_action = Some(ScreenshotAction::Cancelled);
            }

            if let Some(act) = shot_action {
                self.screenshot_state.cancel();
                self.screenshot_overlay_focused = false;
                self.screenshot_focus_attempts = 0;
                match act {
                    ScreenshotAction::Captured {
                        x,
                        y,
                        width,
                        height,
                        anchor_x,
                        anchor_y,
                    } => {
                        if let Some(cap) = self.active_desktop_capture.take() {
                            if let Some(cropped) = crop_rgba(&cap.image, x, y, width, height) {
                                self.translate_image(ctx, cropped, Some(anchor_x), Some(anchor_y));
                            }
                        }
                    }
                    ScreenshotAction::Cancelled => {
                        self.active_desktop_capture = None;
                    }
                }
            }
        }

        self.any_dismissible_visible
            .store(self.popover_visible, Ordering::Relaxed);

        if !self.popover_visible {
            self.set_mouse_passthrough(ctx, true);
            self.set_dwm_chrome(false);
        }

        // If no visual surface is active, make the root window click-through and hide it once
        // so idle CPU/GPU stay at 0% and no DWM border/shadow remains on screen.
        let any_surface_active = self.popover_visible
            || self.settings_state.open
            || self.screenshot_state.active
            || self.live_state.subtitle_bar_open
            || self.pending_screenshot_at.is_some()
            || self.pending_clip_image.is_some();

        if !any_surface_active {
            self.set_mouse_passthrough(ctx, true);
            self.set_dwm_chrome(false);
            self.set_root_hidden(ctx, true);
        } else {
            self.set_root_hidden(ctx, false);
            let needs_periodic_repaint = self.popover_state.deepseek_loading
                || self.popover_state.natural_loading
                || self.popover_state.explain_loading
                || self.popover_state.youdao_loading
                || self.popover_state.any_free_loading()
                || self.popover_state.ocr_loading
                || self.popover_state.copied_until.is_some()
                || self.live_state.is_active_session()
                || self.live_state.any_explain_loading()
                || self.settings_state.model_download_progress.is_some()
                || self.pending_screenshot_at.is_some();
            if needs_periodic_repaint {
                ctx.request_repaint_after(Duration::from_millis(120));
            }
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(cancel) = self.live_download_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.stop_live_speech_session();
        self.clip_watcher_stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.clip_watcher_thread.take() {
            let _ = handle.join();
        }
        self.cancel_active_request();
        self.hooks.stop();
        self.hover_pill.stop();
        self.tray.stop();
        self.audio.stop();
        self.ocr.close();
    }
}

fn find_current_thread_hwnd() -> isize {
    find_current_thread_hwnd_by_title(crate::models::APP_NAME)
}

#[cfg(windows)]
fn find_current_thread_hwnd_by_title(target_title: &str) -> isize {
    struct EnumCtx<'a> {
        target: &'a str,
        found: isize,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let state = &mut *(lparam.0 as *mut EnumCtx<'_>);
        if !hwnd.is_invalid() {
            let mut buf = [0u16; 128];
            let len = GetWindowTextW(hwnd, &mut buf);
            if len > 0 {
                let title = String::from_utf16_lossy(&buf[..len as usize]);
                if title == state.target {
                    state.found = hwnd.0 as isize;
                    return BOOL(0);
                }
            }
        }
        BOOL(1)
    }

    let mut state = EnumCtx {
        target: target_title,
        found: 0,
    };
    unsafe {
        let tid = GetCurrentThreadId();
        let _ = EnumThreadWindows(
            tid,
            Some(enum_proc),
            LPARAM(&mut state as *mut EnumCtx<'_> as isize),
        );
    }
    state.found
}

#[cfg(not(windows))]
fn find_current_thread_hwnd_by_title(_target_title: &str) -> isize {
    0
}

#[cfg(windows)]
fn apply_win11_dwm_styling(raw_hwnd: isize, show_popover_chrome: bool) {
    if raw_hwnd == 0 {
        return;
    }
    unsafe {
        let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
        // Disable Windows 11's native 1px DWM border so a ghost outline can never appear
        // (popover.rs already renders its own crisp 1px rounded border).
        let border_none: u32 = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&border_none as *const u32).cast::<core::ffi::c_void>(),
            std::mem::size_of::<u32>() as u32,
        );
        let corner_pref: u32 = if show_popover_chrome {
            DWMWCP_ROUND.0 as u32
        } else {
            DWMWCP_DONOTROUND.0 as u32
        };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner_pref as *const u32).cast::<core::ffi::c_void>(),
            std::mem::size_of::<u32>() as u32,
        );
    }
}

#[cfg(not(windows))]
fn apply_win11_dwm_styling(_raw_hwnd: isize, _show_popover_chrome: bool) {}

#[cfg(windows)]
fn hide_win32_window(raw_hwnd: isize) {
    if raw_hwnd == 0 {
        return;
    }
    unsafe {
        let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
        if IsWindowVisible(hwnd).as_bool() {
            let _ = ShowWindowAsync(hwnd, SW_HIDE);
        }
    }
}

#[cfg(not(windows))]
fn hide_win32_window(_raw_hwnd: isize) {}

#[cfg(windows)]
fn set_win32_mouse_passthrough(raw_hwnd: isize, passthrough: bool) {
    if raw_hwnd == 0 {
        return;
    }
    unsafe {
        let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
        let cur_style = GetWindowLongW(hwnd, GWL_EXSTYLE);
        let flags = (WS_EX_TRANSPARENT.0 | WS_EX_NOACTIVATE.0) as i32;
        let new_style = if passthrough {
            cur_style | flags
        } else {
            cur_style & !flags
        };
        if new_style != cur_style {
            let _ = SetWindowLongW(hwnd, GWL_EXSTYLE, new_style);
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }
}

#[cfg(not(windows))]
fn set_win32_mouse_passthrough(_raw_hwnd: isize, _passthrough: bool) {}

#[cfg(windows)]
fn get_win32_window_rect(raw_hwnd: isize) -> Option<(i32, i32, i32, i32)> {
    if raw_hwnd == 0 {
        return None;
    }
    unsafe {
        let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_ok() {
            return Some((rect.left, rect.top, rect.right, rect.bottom));
        }
    }
    None
}

#[cfg(not(windows))]
fn get_win32_window_rect(_raw_hwnd: isize) -> Option<(i32, i32, i32, i32)> {
    None
}

#[cfg(windows)]
fn start_win32_window_drag(raw_hwnd: isize) {
    if raw_hwnd == 0 {
        return;
    }
    unsafe {
        let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
        force_foreground_window(hwnd);
        let _ = ReleaseCapture();
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let lparam = (((pt.y as u16) as usize) << 16) | ((pt.x as u16) as usize);
        let _ = PostMessageW(
            hwnd,
            WM_NCLBUTTONDOWN,
            WPARAM(HTCAPTION as usize),
            LPARAM(lparam as isize),
        );
    }
}

#[cfg(not(windows))]
fn start_win32_window_drag(_raw_hwnd: isize) {}

#[cfg(windows)]
fn is_point_outside_win32_window(raw_hwnd: isize, physical_x: i32, physical_y: i32) -> Option<bool> {
    if raw_hwnd == 0 {
        return None;
    }
    unsafe {
        let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_ok() {
            let outside = physical_x < rect.left
                || physical_x >= rect.right
                || physical_y < rect.top
                || physical_y >= rect.bottom;
            return Some(outside);
        }
    }
    None
}

#[cfg(not(windows))]
fn is_point_outside_win32_window(
    _raw_hwnd: isize,
    _physical_x: i32,
    _physical_y: i32,
) -> Option<bool> {
    None
}

#[cfg(windows)]
unsafe fn force_foreground_window(hwnd: HWND) {
    let fg = GetForegroundWindow();
    let cur_tid = GetCurrentThreadId();
    let fg_tid = if !fg.is_invalid() {
        GetWindowThreadProcessId(fg, None)
    } else {
        0
    };
    let attached = if fg_tid != 0 && fg_tid != cur_tid {
        AttachThreadInput(fg_tid, cur_tid, true).as_bool()
    } else {
        false
    };
    let _ = BringWindowToTop(hwnd);
    let _ = SetForegroundWindow(hwnd);
    if attached {
        let _ = AttachThreadInput(fg_tid, cur_tid, false);
    }
}

#[cfg(windows)]
fn position_and_focus_win32_overlay(raw_hwnd: isize, x: i32, y: i32, w: i32, h: i32) {
    if raw_hwnd == 0 {
        return;
    }
    unsafe {
        let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            w.max(100),
            h.max(100),
            SWP_SHOWWINDOW,
        );
        force_foreground_window(hwnd);
    }
}

#[cfg(not(windows))]
fn position_and_focus_win32_overlay(_raw_hwnd: isize, _x: i32, _y: i32, _w: i32, _h: i32) {}

#[cfg(windows)]
fn position_win32_no_activate(raw_hwnd: isize, x: i32, y: i32, w: i32, h: i32) {
    if raw_hwnd == 0 {
        return;
    }
    let w = w.max(200);
    let h = h.max(72);
    unsafe {
        let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
        // Two-pass SetWindowPos handles mixed-DPI WM_DPICHANGED cleanly without stealing YouTube focus.
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}

#[cfg(not(windows))]
fn position_win32_no_activate(_raw_hwnd: isize, _x: i32, _y: i32, _w: i32, _h: i32) {}

#[cfg(windows)]
fn move_and_show_win32_window(raw_hwnd: isize, x: i32, y: i32, w: i32, h: i32) {
    if raw_hwnd == 0 {
        return;
    }
    let w = w.max(100);
    let h = h.max(100);
    unsafe {
        let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
        // Step 1: Move & size into the destination monitor's work area first. If this crosses
        // monitors with different DPI scales, Windows synchronously delivers WM_DPICHANGED and
        // winit's handler overwrites the window rect with Windows' suggested rect.
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
        // Step 2: Now already on the destination monitor (post-WM_DPICHANGED), lock exact
        // physical coordinates & size and show the window on top.
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_SHOWWINDOW);
        force_foreground_window(hwnd);
    }
}

#[cfg(not(windows))]
fn move_and_show_win32_window(_raw_hwnd: isize, _x: i32, _y: i32, _w: i32, _h: i32) {}

#[cfg(windows)]
fn focus_win32_window(raw_hwnd: isize) {
    if raw_hwnd == 0 {
        return;
    }
    unsafe {
        let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
        let _ = ShowWindowAsync(hwnd, SW_SHOWNOACTIVATE);
        force_foreground_window(hwnd);
    }
}

#[cfg(not(windows))]
fn focus_win32_window(_raw_hwnd: isize) {}

#[cfg(windows)]
fn wake_hidden_win32_window(raw_hwnd: isize) {
    if raw_hwnd == 0 {
        return;
    }
    unsafe {
        let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
        let was_hidden = !IsWindowVisible(hwnd).as_bool();
        if was_hidden {
            let _ = ShowWindowAsync(hwnd, SW_SHOWNOACTIVATE);
            // Fire RedrawWindow directly after ShowWindowAsync finishes on the UI thread
            // so winit receives WM_PAINT -> RedrawRequested deterministically (zero race).
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(20));
                let h = HWND(raw_hwnd as *mut core::ffi::c_void);
                let _ = RedrawWindow(h, None, None, RDW_INVALIDATE | RDW_INTERNALPAINT);
            });
        } else {
            let _ = RedrawWindow(hwnd, None, None, RDW_INVALIDATE | RDW_INTERNALPAINT);
        }
    }
}

#[cfg(not(windows))]
fn wake_hidden_win32_window(_raw_hwnd: isize) {}

fn crop_rgba(src: &RgbaImageData, x: u32, y: u32, w: u32, h: u32) -> Option<RgbaImageData> {
    if src.is_empty() || w == 0 || h == 0 {
        return None;
    }
    let x0 = x.min(src.width.saturating_sub(1));
    let y0 = y.min(src.height.saturating_sub(1));
    let cw = w.min(src.width.saturating_sub(x0));
    let ch = h.min(src.height.saturating_sub(y0));
    if cw < 4 || ch < 4 {
        return None;
    }
    let mut out = Vec::with_capacity((cw as usize) * (ch as usize) * 4);
    let stride = (src.width as usize) * 4;
    let row_bytes = (cw as usize) * 4;
    for row in 0..ch as usize {
        let start = ((y0 as usize) + row) * stride + (x0 as usize) * 4;
        out.extend_from_slice(&src.pixels[start..start + row_bytes]);
    }
    Some(RgbaImageData::new(cw, ch, out))
}

fn should_ocr_clipboard_on_hotkey(
    auto_translate_screenshot: bool,
    has_image: bool,
    has_text: bool,
) -> bool {
    auto_translate_screenshot && has_image && !has_text
}

/// Resolve the target English sentence/expression and optional Chinese context hint for the
/// Popover `Explain` button across both `EN -> ZH` (words, phrases, sentences) and `ZH -> EN`
/// (explaining the translated English output with the original Chinese as context).
fn resolve_popover_explain_input(state: &PopoverState) -> Option<(String, Option<String>, bool)> {
    let cleaned = state.translated_query.trim();
    if cleaned.is_empty() {
        return None;
    }

    let completed_translation = state
        .deepseek_result
        .as_ref()
        .filter(|r| r.error.is_none() && !r.translation.trim().is_empty())
        .map(|r| r.translation.trim().to_string())
        .or_else(|| {
            state
                .youdao_result
                .as_ref()
                .filter(|r| r.error.is_none())
                .map(YoudaoDictResult::primary_copy_text)
                .filter(|t| !t.trim().is_empty())
                .map(|t| t.trim().to_string())
        })
        .or_else(|| {
            state
                .free_results
                .iter()
                .flatten()
                .find(|r| r.error.is_none() && !r.translation.trim().is_empty())
                .map(|r| r.translation.trim().to_string())
        });

    let is_zh_to_en = state
        .active_pair
        .is_some_and(|p| p.source == LangCode::Zh && p.target == LangCode::En);

    if is_zh_to_en {
        if let Some(en_tr) = completed_translation {
            return Some((en_tr, Some(cleaned.to_string()), true));
        }
        let streaming = state.deepseek_streaming_text.trim();
        if !streaming.is_empty() {
            return Some((streaming.to_string(), Some(cleaned.to_string()), false));
        }
        return Some((cleaned.to_string(), None, false));
    }

    Some((cleaned.to_string(), completed_translation, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popover_explain_input_handles_zh_to_en_and_en_to_zh_queries() {
        // ZH -> EN: explains the translated English sentence using original Chinese as context
        let mut st = PopoverState::default();
        st.set_query("我想让一只手从他裤裆里长出来", LanguagePair::new(LangCode::Zh, LangCode::En), true);
        st.set_deepseek_result(DeepSeekResult {
            query: "我想让一只手从他裤裆里长出来".to_string(),
            translation: "I want a hand to grow out of his crotch.".to_string(),
            ..Default::default()
        });
        let (target, hint, cacheable) = resolve_popover_explain_input(&st).unwrap();
        assert_eq!(target, "I want a hand to grow out of his crotch.");
        assert_eq!(hint.as_deref(), Some("我想让一只手从他裤裆里长出来"));
        assert!(cacheable);

        // EN -> ZH single word: also supported!
        let mut st2 = PopoverState::default();
        st2.set_query("serendipity", LanguagePair::new(LangCode::En, LangCode::Zh), true);
        let (target2, hint2, cacheable2) = resolve_popover_explain_input(&st2).unwrap();
        assert_eq!(target2, "serendipity");
        assert!(hint2.is_none());
        assert!(cacheable2);
    }

    #[test]
    fn hotkey_clipboard_ocr_respects_auto_translate_screenshot_setting() {
        assert!(!should_ocr_clipboard_on_hotkey(false, true, false));
        assert!(!should_ocr_clipboard_on_hotkey(false, true, true));
        assert!(!should_ocr_clipboard_on_hotkey(false, false, false));

        assert!(should_ocr_clipboard_on_hotkey(true, true, false));
        assert!(!should_ocr_clipboard_on_hotkey(true, true, true));
        assert!(!should_ocr_clipboard_on_hotkey(true, false, false));
    }
}
