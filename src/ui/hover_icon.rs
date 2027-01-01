//! Floating porcelain two-action selection capsule (Translate + Copy) shown near selected text.

use std::f32::consts::{FRAC_PI_2, TAU};
use std::time::{Duration, Instant};

use egui::epaint::PathShape;
use egui::{Color32, Context, CursorIcon, Pos2, Rect, Rounding, Sense, Stroke, Ui, Vec2};

use crate::models::ThemeMode;
use crate::ui::theme::{paint_glossa_mark, tokens};

const WIDGET_WIDTH: f32 = 74.0;
const WIDGET_HEIGHT: f32 = 42.0;
const PILL_HEIGHT: f32 = 34.0;
const AUTO_HIDE_MS: u64 = 3800;
const LEAVE_HIDE_MS: u64 = 1500;
const COPY_FEEDBACK_MS: u64 = 450;
const MIN_DWELL_MS: u32 = 16;

/// Interactive hit zone within the floating selection capsule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HoverZone {
    #[default]
    None,
    Translate,
    Copy,
    Natural,
}

/// Pure hit-test mapping client-area pixel `(mx, my)` inside a `win_w x win_h` capsule to its
/// corresponding button zone (`Translate`, `Copy`, optional `Natural` on the right, or `None`).
pub fn hit_test_hover_pill_with_natural(
    mx: i32,
    my: i32,
    win_w: i32,
    win_h: i32,
    has_natural: bool,
) -> HoverZone {
    if mx < 0 || my < 0 || mx >= win_w || my >= win_h || win_w <= 0 || win_h <= 0 {
        return HoverZone::None;
    }
    let w = win_w as f32;
    let h = win_h as f32;
    let k = h / 52.0;
    let cy = h * 0.5;
    let pill_r = 19.5 * k;
    let tx = 26.0 * k;
    let rx = (w - 26.0 * k).max(tx);
    let px = mx as f32 + 0.5;
    let py = my as f32 + 0.5;
    let clamped_x = px.clamp(tx, rx);
    let dist = (px - clamped_x).hypot(py - cy);
    if dist > pill_r + 2.0 * k {
        return HoverZone::None;
    }
    if !has_natural {
        if px < w * 0.5 {
            HoverZone::Translate
        } else {
            HoverZone::Copy
        }
    } else {
        let cx_copy = w * 0.5;
        let div1 = (tx + cx_copy) * 0.5;
        let div2 = (cx_copy + rx) * 0.5;
        if px < div1 {
            HoverZone::Translate
        } else if px < div2 {
            HoverZone::Copy
        } else {
            HoverZone::Natural
        }
    }
}

/// Pure hit-test mapping client-area pixel `(mx, my)` inside a 2-button `win_w x win_h` capsule.
pub fn hit_test_hover_pill(mx: i32, my: i32, win_w: i32, win_h: i32) -> HoverZone {
    hit_test_hover_pill_with_natural(mx, my, win_w, win_h, false)
}

/// State machine for the compact floating two-button selection capsule.
#[derive(Debug, Clone)]
pub struct HoverIconState {
    pub visible: bool,
    pub text: String,
    pub physical_x: i32,
    pub physical_y: i32,
    pub dwell_ms: u32,
    pub dwell_progress: f32,
    pub hovered: bool,
    pub hovered_copy: bool,
    pub copied_at: Option<Instant>,
    pub fired: bool,
    pub shown_at: Option<Instant>,
    pub hover_started_at: Option<Instant>,
    pub leave_at: Option<Instant>,
}

impl Default for HoverIconState {
    fn default() -> Self {
        Self::new()
    }
}

impl HoverIconState {
    /// Create a hidden hover capsule state with default dwell timing.
    pub fn new() -> Self {
        Self {
            visible: false,
            text: String::new(),
            physical_x: 0,
            physical_y: 0,
            dwell_ms: 150,
            dwell_progress: 0.0,
            hovered: false,
            hovered_copy: false,
            copied_at: None,
            fired: false,
            shown_at: None,
            hover_started_at: None,
            leave_at: None,
        }
    }

    /// Show the floating selection capsule for a newly captured text selection.
    pub fn show_for_selection(
        &mut self,
        text: impl Into<String>,
        physical_x: i32,
        physical_y: i32,
        dwell_ms: u32,
    ) {
        self.visible = true;
        self.text = text.into();
        self.physical_x = physical_x;
        self.physical_y = physical_y;
        self.dwell_ms = dwell_ms.max(MIN_DWELL_MS);
        self.dwell_progress = 0.0;
        self.hovered = false;
        self.hovered_copy = false;
        self.copied_at = None;
        self.fired = false;
        self.shown_at = Some(Instant::now());
        self.hover_started_at = None;
        self.leave_at = None;
    }

    /// Reset animation state and hide the hover capsule immediately.
    pub fn hide(&mut self) {
        self.visible = false;
        self.dwell_progress = 0.0;
        self.hovered = false;
        self.hovered_copy = false;
        self.copied_at = None;
        self.shown_at = None;
        self.hover_started_at = None;
        self.leave_at = None;
    }
}

/// Actions emitted by `render_hover_icon`.
#[derive(Debug, Clone)]
pub enum HoverAction {
    Triggered {
        text: String,
        physical_x: i32,
        physical_y: i32,
    },
    Copied {
        text: String,
    },
    AutoHide,
}

#[inline]
fn ease_out_cubic(x: f32) -> f32 {
    let clamped = x.clamp(0.0, 1.0);
    let inv = 1.0 - clamped;
    1.0 - inv * inv * inv
}

/// Paint a crisp vector two-sheet Copy icon (or jade checkmark when `copied` is true) inside `rect`.
fn paint_copy_glyph(painter: &egui::Painter, rect: Rect, color: Color32, copied: bool) {
    let s = rect.width().min(rect.height());
    if s <= 0.0 {
        return;
    }
    let box_rect = Rect::from_center_size(rect.center(), Vec2::splat(s));
    let x0 = box_rect.left();
    let y0 = box_rect.top();
    let pt = |nx: f32, ny: f32| Pos2::new(x0 + s * nx, y0 + s * ny);

    if copied {
        let stroke = Stroke::new((s * 0.12).max(1.5), color);
        painter.add(egui::Shape::Path(PathShape::line(
            vec![pt(0.22, 0.53), pt(0.42, 0.73), pt(0.80, 0.28)],
            stroke,
        )));
    } else {
        let stroke = Stroke::new((s * 0.095).max(1.25), color);
        let r = Rounding::same(s * 0.09);
        // Back sheet (top-left peeking corner)
        let back = Rect::from_min_max(pt(0.16, 0.12), pt(0.66, 0.70));
        painter.rect_stroke(back, r, stroke);
        // Front sheet (bottom-right)
        let front = Rect::from_min_max(pt(0.34, 0.30), pt(0.84, 0.88));
        painter.rect_stroke(front, r, stroke);
    }
}

/// Render the 74x42 floating two-button capsule (Translate + Copy) with cubic-eased dwell arc.
pub fn render_hover_icon(
    ctx: &Context,
    ui: &mut Ui,
    state: &mut HoverIconState,
    theme: ThemeMode,
) -> Option<HoverAction> {
    if !state.visible {
        return None;
    }

    let now = Instant::now();
    let t = tokens(theme);

    let (widget_rect, _outer_resp) =
        ui.allocate_exact_size(Vec2::new(WIDGET_WIDTH, WIDGET_HEIGHT), Sense::hover());
    let mid_x = widget_rect.center().x;
    let translate_rect = Rect::from_min_max(widget_rect.min, Pos2::new(mid_x, widget_rect.max.y));
    let copy_rect = Rect::from_min_max(Pos2::new(mid_x, widget_rect.min.y), widget_rect.max);

    let translate_resp = ui
        .interact(translate_rect, ui.id().with("hover_translate"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let copy_resp = ui
        .interact(copy_rect, ui.id().with("hover_copy"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);

    let now_hovered_tr = translate_resp.hovered();
    let now_hovered_cp = copy_resp.hovered();
    let any_hovered = now_hovered_tr || now_hovered_cp;
    let was_any_hovered = state.hovered || state.hovered_copy;

    if now_hovered_tr && !state.hovered && !state.fired {
        state.hovered = true;
        state.leave_at = None;
        let already_elapsed_ms = (state.dwell_progress * state.dwell_ms as f32) as u64;
        state.hover_started_at = now
            .checked_sub(Duration::from_millis(already_elapsed_ms))
            .or(Some(now));
    } else if !now_hovered_tr && state.hovered {
        state.hovered = false;
        state.hover_started_at = None;
    }

    state.hovered_copy = now_hovered_cp;
    if any_hovered {
        state.leave_at = None;
    } else if was_any_hovered && !state.fired {
        state.leave_at = Some(now);
    }

    // Immediate Translate trigger on click
    if translate_resp.clicked() && !state.fired {
        state.fired = true;
        let action = HoverAction::Triggered {
            text: state.text.clone(),
            physical_x: state.physical_x,
            physical_y: state.physical_y,
        };
        state.hide();
        return Some(action);
    }

    // Immediate Copy trigger on click (keep brief checkmark confirmation, then auto-hide)
    if copy_resp.clicked() && !state.fired {
        state.copied_at = Some(now);
        state.dwell_progress = 0.0;
        state.hover_started_at = None;
        ctx.request_repaint_after(Duration::from_millis(COPY_FEEDBACK_MS));
        return Some(HoverAction::Copied {
            text: state.text.clone(),
        });
    }

    let copied_active = state.copied_at.is_some();

    // Dwell progress advancement or rewind / auto-hide scheduling
    if state.hovered && !state.fired {
        let start = state.hover_started_at.get_or_insert(now);
        let elapsed_ms = now.duration_since(*start).as_secs_f32() * 1000.0;
        let target_ms = state.dwell_ms.max(MIN_DWELL_MS) as f32;
        state.dwell_progress = (elapsed_ms / target_ms).clamp(0.0, 1.0);
        if state.dwell_progress >= 1.0 {
            state.fired = true;
            let action = HoverAction::Triggered {
                text: state.text.clone(),
                physical_x: state.physical_x,
                physical_y: state.physical_y,
            };
            state.hide();
            return Some(action);
        }
        ctx.request_repaint_after(Duration::from_millis(16));
    } else if !state.fired {
        if state.dwell_progress > 0.0 {
            let dt = ctx.input(|i| i.unstable_dt).clamp(0.001, 0.05);
            state.dwell_progress = (state.dwell_progress - dt * 7.5).max(0.0);
            ctx.request_repaint_after(Duration::from_millis(16));
        } else if let Some(copied_at) = state.copied_at {
            let limit = Duration::from_millis(COPY_FEEDBACK_MS);
            let elapsed = now.duration_since(copied_at);
            if elapsed >= limit {
                state.hide();
                return Some(HoverAction::AutoHide);
            }
            ctx.request_repaint_after(limit.saturating_sub(elapsed));
        } else if !state.hovered_copy {
            if let Some(left) = state.leave_at {
                let limit = Duration::from_millis(LEAVE_HIDE_MS);
                let elapsed = now.duration_since(left);
                if elapsed >= limit {
                    state.hide();
                    return Some(HoverAction::AutoHide);
                }
                ctx.request_repaint_after(limit.saturating_sub(elapsed));
            } else if let Some(shown) = state.shown_at {
                let limit = Duration::from_millis(AUTO_HIDE_MS);
                let elapsed = now.duration_since(shown);
                if elapsed >= limit {
                    state.hide();
                    return Some(HoverAction::AutoHide);
                }
                ctx.request_repaint_after(limit.saturating_sub(elapsed));
            }
        }
    }

    // Paint floating capsule shadow, surface, button highlights, divider, icons, and dwell arc
    let painter = ui.painter();
    let eased = ease_out_cubic(state.dwell_progress);
    let capsule_rect = Rect::from_center_size(
        widget_rect.center(),
        Vec2::new(WIDGET_WIDTH - 8.0, PILL_HEIGHT),
    );
    let capsule_rounding = Rounding::same(PILL_HEIGHT * 0.5);

    let (sr, sg, sb) = match theme {
        ThemeMode::Light => (15u8, 23u8, 42u8),
        ThemeMode::Dark => (0u8, 0u8, 0u8),
    };
    for (expand, y_off, alpha) in [
        (3.4_f32, 2.4_f32, 9u8),
        (2.2, 1.8, 15),
        (1.2, 1.2, 21),
        (0.3, 0.6, 26),
    ] {
        let a = match theme {
            ThemeMode::Light => alpha,
            ThemeMode::Dark => alpha.saturating_mul(2).min(96),
        };
        painter.rect_filled(
            capsule_rect.expand(expand).translate(Vec2::new(0.0, y_off)),
            Rounding::same(PILL_HEIGHT * 0.5 + expand),
            Color32::from_rgba_unmultiplied(sr, sg, sb, a),
        );
    }

    let border_color = if state.hovered {
        t.cobalt_border
    } else if copied_active {
        t.jade_border
    } else {
        t.border
    };
    painter.rect(
        capsule_rect,
        capsule_rounding,
        t.panel,
        Stroke::new(1.0_f32, border_color),
    );

    let tr_center = Pos2::new(
        capsule_rect.left() + PILL_HEIGHT * 0.5,
        capsule_rect.center().y,
    );
    let cp_center = Pos2::new(
        capsule_rect.right() - PILL_HEIGHT * 0.5,
        capsule_rect.center().y,
    );
    let btn_r = PILL_HEIGHT * 0.5 - 3.0;

    if state.hovered {
        painter.circle_filled(tr_center, btn_r, t.accent_cobalt_soft);
    }
    if copied_active {
        painter.circle(
            cp_center,
            btn_r,
            t.accent_jade_soft,
            Stroke::new(1.0_f32, t.jade_border),
        );
    } else if state.hovered_copy {
        painter.circle_filled(cp_center, btn_r, t.surface_hover);
    }

    // Center hairline divider
    painter.line_segment(
        [
            Pos2::new(mid_x, capsule_rect.center().y - 7.5),
            Pos2::new(mid_x, capsule_rect.center().y + 7.5),
        ],
        Stroke::new(1.0_f32, t.border_subtle),
    );

    // Left: Glossa seal mark
    let glyph_size = if state.hovered { 18.6 } else { 18.0 };
    paint_glossa_mark(
        painter,
        Rect::from_center_size(tr_center, Vec2::splat(glyph_size)),
        theme,
    );

    // Clockwise dwell arc around Translate button
    if eased > 0.005 {
        let arc_r = btn_r - 0.5;
        let track_color = Color32::from_rgba_unmultiplied(
            t.accent_cobalt.r(),
            t.accent_cobalt.g(),
            t.accent_cobalt.b(),
            40,
        );
        painter.circle_stroke(tr_center, arc_r, Stroke::new(2.0_f32, track_color));

        let steps = ((eased * 56.0).ceil() as usize).max(6);
        let mut pts = Vec::with_capacity(steps + 1);
        for i in 0..=steps {
            let frac = (i as f32 / steps as f32) * eased;
            let ang = -FRAC_PI_2 + frac * TAU;
            pts.push(Pos2::new(
                tr_center.x + ang.cos() * arc_r,
                tr_center.y + ang.sin() * arc_r,
            ));
        }
        let tip = *pts.last().unwrap_or(&tr_center);
        painter.add(egui::Shape::Path(PathShape::line(
            pts,
            Stroke::new(2.2_f32, t.accent_cobalt),
        )));
        painter.circle_filled(tip, 1.3, t.accent_cobalt);
    }

    // Right: Copy icon / jade checkmark
    let copy_color = if copied_active {
        t.accent_jade
    } else if state.hovered_copy {
        t.ink_primary
    } else {
        t.ink_secondary
    };
    paint_copy_glyph(
        painter,
        Rect::from_center_size(cp_center, Vec2::splat(16.0)),
        copy_color,
        copied_active,
    );

    None
}

// ============================================================================
// Pure Native Win32 UpdateLayeredWindow Hover Capsule
// (zero OpenGL, zero focus theft, zero blinking)
// ============================================================================

#[cfg(windows)]
mod native_hover {
    use core::ffi::c_void;
    use std::f32::consts::TAU;
    use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering};
    use std::sync::mpsc::{self, Sender};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
        SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        BLENDFUNCTION, DIB_RGB_COLORS, HGDIOBJ,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        GetWindowLongPtrW, KillTimer, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassW,
        SetCursor, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
        UpdateLayeredWindow, CREATESTRUCTW, GWLP_USERDATA, HMENU, HWND_TOPMOST, IDC_HAND,
        MA_NOACTIVATE, MSG, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, ULW_ALPHA, WM_APP, WM_CLOSE,
        WM_CREATE, WM_DESTROY, WM_LBUTTONDOWN, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_SETCURSOR,
        WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
        WS_POPUP,
    };

    use super::{
        ease_out_cubic, hit_test_hover_pill_with_natural, HoverZone, AUTO_HIDE_MS,
        COPY_FEEDBACK_MS, LEAVE_HIDE_MS, MIN_DWELL_MS,
    };
    use crate::lang::{is_english_sentence_query, resolve_language_pair};
    use crate::models::{AppEvent, LangCode, ThemeMode};
    use crate::platform::clipboard::set_clipboard_text;
    use crate::platform::screen::{
        compute_hover_pill_rect_for_buttons, ensure_per_monitor_dpi_aware_thread,
    };

    const WM_MOUSELEAVE: u32 = 0x02A3;
    const WM_DPICHANGED: u32 = 0x02E0;
    const DEFAULT_PILL_WIN_W: i32 = 74;
    const DEFAULT_PILL_WIN_H: i32 = 42;
    const WM_HOVER_SHOW: u32 = WM_APP + 10;
    const WM_HOVER_HIDE: u32 = WM_APP + 11;
    const WM_HOVER_STOP: u32 = WM_APP + 12;
    const TIMER_ANIM: usize = 1;
    const TIMER_AUTO_HIDE: usize = 2;

    #[derive(Clone)]
    struct PendingShow {
        generation: u64,
        text: String,
        physical_x: i32,
        physical_y: i32,
        dwell_ms: u32,
        theme: ThemeMode,
    }

    struct HoverCtx {
        pending: Arc<Mutex<Option<PendingShow>>>,
        generation: Arc<AtomicU64>,
        tx: Sender<AppEvent>,
        wake_ui: Arc<dyn Fn() + Send + Sync>,
        visible: bool,
        text: String,
        physical_x: i32,
        physical_y: i32,
        win_x: i32,
        win_y: i32,
        win_w: i32,
        win_h: i32,
        has_natural: bool,
        dwell_ms: u32,
        theme: ThemeMode,
        hovered_zone: HoverZone,
        tracking_leave: bool,
        copied: bool,
        fired: bool,
        dwell_progress: f32,
        hover_started_at: Option<Instant>,
    }

    impl HoverCtx {
        unsafe fn hide_now(&mut self, hwnd: HWND) {
            let _ = KillTimer(hwnd, TIMER_ANIM);
            let _ = KillTimer(hwnd, TIMER_AUTO_HIDE);
            self.visible = false;
            self.hovered_zone = HoverZone::None;
            self.tracking_leave = false;
            self.copied = false;
            self.dwell_progress = 0.0;
            self.hover_started_at = None;
            let _ = ShowWindow(hwnd, SW_HIDE);
        }

        unsafe fn fire_trigger(&mut self, hwnd: HWND) {
            if self.fired || !self.visible {
                return;
            }
            self.fired = true;
            let text = self.text.clone();
            let px = self.win_x;
            let py = self.win_y;
            self.hide_now(hwnd);
            let _ = self.tx.send(AppEvent::HoverTriggered {
                text,
                physical_x: px,
                physical_y: py,
            });
            (self.wake_ui)();
        }

        unsafe fn fire_natural(&mut self, hwnd: HWND) {
            if self.fired || !self.visible {
                return;
            }
            self.fired = true;
            let text = self.text.clone();
            let px = self.win_x;
            let py = self.win_y;
            self.hide_now(hwnd);
            let _ = self.tx.send(AppEvent::HoverNaturalTriggered {
                text,
                physical_x: px,
                physical_y: py,
            });
            (self.wake_ui)();
        }

        unsafe fn fire_copy(&mut self, hwnd: HWND) {
            if self.fired || !self.visible {
                return;
            }
            let text = self.text.clone();
            if !text.is_empty() {
                let _ = set_clipboard_text(&text, 5, 15, false);
            }
            self.copied = true;
            self.dwell_progress = 0.0;
            self.hover_started_at = None;
            let _ = KillTimer(hwnd, TIMER_ANIM);
            self.repaint(hwnd);
            let _ = SetTimer(hwnd, TIMER_AUTO_HIDE, COPY_FEEDBACK_MS as u32, None);
        }

        unsafe fn repaint(&self, hwnd: HWND) {
            let w = self.win_w.max(64) as usize;
            let h = self.win_h.max(36) as usize;
            let eased = ease_out_cubic(self.dwell_progress);
            let pixels = render_hover_pill_bgra(
                w,
                h,
                self.theme,
                self.hovered_zone,
                eased,
                self.copied,
                self.has_natural,
            );
            update_layered_bgra(hwnd, self.win_x, self.win_y, w as i32, h as i32, &pixels);
        }

        unsafe fn handle_show(&mut self, hwnd: HWND) {
            let req = self.pending.lock().ok().and_then(|mut g| g.take());
            let Some(req) = req else {
                return;
            };
            // Drop stale show requests superseded by a newer hide() or show_for_selection().
            if req.generation != self.generation.load(Ordering::Acquire) {
                return;
            }

            let _ = KillTimer(hwnd, TIMER_ANIM);
            let _ = KillTimer(hwnd, TIMER_AUTO_HIDE);

            self.text = req.text;
            self.physical_x = req.physical_x;
            self.physical_y = req.physical_y;
            self.dwell_ms = req.dwell_ms.max(MIN_DWELL_MS);
            self.theme = req.theme;
            self.visible = true;
            self.hovered_zone = HoverZone::None;
            self.tracking_leave = false;
            self.copied = false;
            self.fired = false;
            self.dwell_progress = 0.0;
            self.hover_started_at = None;

            let auto_pair = resolve_language_pair(&self.text, LangCode::Auto, LangCode::Auto);
            self.has_natural = is_english_sentence_query(&self.text, Some(auto_pair));

            let (wx, wy, w_px, h_px) = compute_hover_pill_rect_for_buttons(
                self.physical_x,
                self.physical_y,
                self.has_natural,
            );
            self.win_x = wx;
            self.win_y = wy;
            self.win_w = w_px;
            self.win_h = h_px;

            // Step 1: Move/size onto the target monitor first so any cross-DPI transition settles
            // before painting and showing.
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, wx, wy, w_px, h_px, SWP_NOACTIVATE);
            // Step 2: Paint DPI-scaled premultiplied BGRA bitmap at exact physical coordinates.
            self.repaint(hwnd);
            // Step 3: Lock exact physical position/size and reveal without activating.
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                wx,
                wy,
                w_px,
                h_px,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = SetTimer(hwnd, TIMER_AUTO_HIDE, AUTO_HIDE_MS as u32, None);
        }

        unsafe fn on_mouse_move(&mut self, hwnd: HWND, mx: i32, my: i32) {
            if !self.visible || self.fired {
                return;
            }
            if !self.tracking_leave {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                if TrackMouseEvent(&mut tme).is_ok() {
                    self.tracking_leave = true;
                }
            }

            let new_zone =
                hit_test_hover_pill_with_natural(mx, my, self.win_w, self.win_h, self.has_natural);
            if new_zone == self.hovered_zone {
                return;
            }
            self.hovered_zone = new_zone;

            match new_zone {
                HoverZone::Translate => {
                    let _ = KillTimer(hwnd, TIMER_AUTO_HIDE);
                    let backdate = Duration::from_secs_f64(
                        (self.dwell_progress as f64) * (self.dwell_ms as f64) / 1000.0,
                    );
                    self.hover_started_at = Some(
                        Instant::now()
                            .checked_sub(backdate)
                            .unwrap_or_else(Instant::now),
                    );
                    let _ = SetTimer(hwnd, TIMER_ANIM, 16, None);
                }
                HoverZone::Copy | HoverZone::Natural => {
                    self.hover_started_at = None;
                    if !self.copied {
                        let _ = KillTimer(hwnd, TIMER_AUTO_HIDE);
                    }
                    if self.dwell_progress > 0.0 {
                        let _ = SetTimer(hwnd, TIMER_ANIM, 16, None);
                    } else {
                        let _ = KillTimer(hwnd, TIMER_ANIM);
                    }
                }
                HoverZone::None => {
                    self.hover_started_at = None;
                    if !self.copied {
                        let _ = SetTimer(hwnd, TIMER_AUTO_HIDE, LEAVE_HIDE_MS as u32, None);
                    }
                    if self.dwell_progress > 0.0 {
                        let _ = SetTimer(hwnd, TIMER_ANIM, 16, None);
                    } else {
                        let _ = KillTimer(hwnd, TIMER_ANIM);
                    }
                }
            }
            self.repaint(hwnd);
        }

        unsafe fn on_mouse_leave(&mut self, hwnd: HWND) {
            self.tracking_leave = false;
            if !self.visible || self.fired {
                return;
            }
            self.hovered_zone = HoverZone::None;
            self.hover_started_at = None;
            if !self.copied {
                let _ = SetTimer(hwnd, TIMER_AUTO_HIDE, LEAVE_HIDE_MS as u32, None);
            }
            if self.dwell_progress > 0.0 {
                let _ = SetTimer(hwnd, TIMER_ANIM, 16, None);
            } else {
                let _ = KillTimer(hwnd, TIMER_ANIM);
            }
            self.repaint(hwnd);
        }

        unsafe fn on_lbutton_down(&mut self, hwnd: HWND, mx: i32, my: i32) {
            if !self.visible || self.fired {
                return;
            }
            match hit_test_hover_pill_with_natural(mx, my, self.win_w, self.win_h, self.has_natural)
            {
                HoverZone::Translate => self.fire_trigger(hwnd),
                HoverZone::Copy => self.fire_copy(hwnd),
                HoverZone::Natural => self.fire_natural(hwnd),
                HoverZone::None => {}
            }
        }

        unsafe fn on_anim_tick(&mut self, hwnd: HWND) {
            if !self.visible || self.fired {
                let _ = KillTimer(hwnd, TIMER_ANIM);
                return;
            }
            if self.hovered_zone == HoverZone::Translate {
                let started = *self.hover_started_at.get_or_insert_with(Instant::now);
                let elapsed_ms = started.elapsed().as_secs_f32() * 1000.0;
                self.dwell_progress = (elapsed_ms / (self.dwell_ms as f32)).clamp(0.0, 1.0);
                if self.dwell_progress >= 1.0 {
                    self.fire_trigger(hwnd);
                    return;
                }
                self.repaint(hwnd);
            } else {
                self.dwell_progress = (self.dwell_progress - 0.14).max(0.0);
                if self.dwell_progress <= 0.0 {
                    let _ = KillTimer(hwnd, TIMER_ANIM);
                }
                self.repaint(hwnd);
            }
        }
    }

    #[inline]
    fn extract_mouse_xy(lparam: LPARAM) -> (i32, i32) {
        let mx = (lparam.0 & 0xFFFF) as i16 as i32;
        let my = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
        (mx, my)
    }

    unsafe fn update_layered_bgra(
        hwnd: HWND,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        pixels: &[u8],
    ) {
        let screen_dc = GetDC(HWND::default());
        if screen_dc.is_invalid() {
            return;
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.is_invalid() {
            let _ = ReleaseDC(HWND::default(), screen_dc);
            return;
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits: *mut c_void = std::ptr::null_mut();
        if let Ok(bmp) = CreateDIBSection(
            screen_dc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits,
            windows::Win32::Foundation::HANDLE::default(),
            0,
        ) {
            if !bits.is_null() {
                std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u8, pixels.len());
                let old = SelectObject(mem_dc, HGDIOBJ(bmp.0));
                let dst_pt = POINT { x, y };
                let src_pt = POINT { x: 0, y: 0 };
                let sz = SIZE {
                    cx: width,
                    cy: height,
                };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let _ = UpdateLayeredWindow(
                    hwnd,
                    screen_dc,
                    Some(&dst_pt),
                    Some(&sz),
                    mem_dc,
                    Some(&src_pt),
                    windows::Win32::Foundation::COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                );
                let _ = SelectObject(mem_dc, old);
            }
            let _ = DeleteObject(HGDIOBJ(bmp.0));
        }

        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(HWND::default(), screen_dc);
    }

    #[inline]
    fn sd_rounded_box(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
        let qx = (px - cx).abs() - (hw - r);
        let qy = (py - cy).abs() - (hh - r);
        qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
    }

    #[inline]
    fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
        let pax = px - ax;
        let pay = py - ay;
        let bax = bx - ax;
        let bay = by - ay;
        let denom = bax * bax + bay * bay;
        let h = if denom > 1e-6 {
            ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (pax - bax * h).hypot(pay - bay * h)
    }

    #[inline]
    fn inside_four_point_star(u: f32, v: f32, cx: f32, cy: f32, radius: f32) -> bool {
        let dx = (u - cx).abs() / radius;
        let dy = (v - cy).abs() / radius;
        if dx > 1.0 || dy > 1.0 {
            return false;
        }
        dx.powf(0.62) + dy.powf(0.62) <= 1.0
    }

    /// Render a 2x2 supersampled premultiplied BGRA floating capsule (2-button Translate + Copy,
    /// or 3-button Translate + Copy + Natural EN sparkle) at `width x height` physical pixels.
    pub(crate) fn render_hover_pill_bgra(
        width: usize,
        height: usize,
        theme: ThemeMode,
        hovered_zone: HoverZone,
        eased_progress: f32,
        copied: bool,
        has_natural: bool,
    ) -> Vec<u8> {
        let mut out = vec![0u8; width * height * 4];
        let w = width as f32;
        let h = height as f32;
        let k = h / 52.0;
        let cy = h * 0.5;
        let pill_r = 19.5 * k;
        let tx = 26.0 * k;
        let rx = (w - 26.0 * k).max(tx);
        let cx_copy = if has_natural { w * 0.5 } else { rx };
        let cx_nat = rx;
        let div1_x = if has_natural {
            (tx + cx_copy) * 0.5
        } else {
            w * 0.5
        };
        let div2_x = (cx_copy + cx_nat) * 0.5;
        let btn_r = 16.0 * k;

        let (
            panel_bg,
            border_neutral,
            divider_rgb,
            cobalt_rgb,
            cobalt_soft,
            cobalt_border,
            jade_rgb,
            jade_soft,
            jade_border,
            jade_dot,
            surface_hover,
            ink_primary,
            ink_secondary,
            is_dark,
        ) = match theme {
            ThemeMode::Light => (
                (255.0_f32, 255.0_f32, 255.0_f32),
                (221.0_f32, 226.0_f32, 236.0_f32),
                (229.0_f32, 233.0_f32, 242.0_f32),
                (30.0_f32, 78.0_f32, 216.0_f32),
                (238.0_f32, 243.0_f32, 255.0_f32),
                (199.0_f32, 215.0_f32, 254.0_f32),
                (15.0_f32, 118.0_f32, 110.0_f32),
                (236.0_f32, 250.0_f32, 248.0_f32),
                (191.0_f32, 232.0_f32, 226.0_f32),
                (94.0_f32, 234.0_f32, 212.0_f32),
                (240.0_f32, 243.0_f32, 248.0_f32),
                (21.0_f32, 25.0_f32, 34.0_f32),
                (89.0_f32, 98.0_f32, 117.0_f32),
                false,
            ),
            ThemeMode::Dark => (
                (25.0_f32, 31.0_f32, 42.0_f32),
                (41.0_f32, 50.0_f32, 68.0_f32),
                (44.0_f32, 54.0_f32, 74.0_f32),
                (96.0_f32, 145.0_f32, 245.0_f32),
                (29.0_f32, 42.0_f32, 68.0_f32),
                (45.0_f32, 69.0_f32, 115.0_f32),
                (45.0_f32, 212.0_f32, 191.0_f32),
                (21.0_f32, 48.0_f32, 48.0_f32),
                (34.0_f32, 75.0_f32, 75.0_f32),
                (45.0_f32, 212.0_f32, 191.0_f32),
                (34.0_f32, 42.0_f32, 57.0_f32),
                (237.0_f32, 241.0_f32, 247.0_f32),
                (154.0_f32, 165.0_f32, 184.0_f32),
                true,
            ),
        };
        let seal_cobalt = (30.0_f32, 78.0_f32, 216.0_f32);
        let tr_hovered = hovered_zone == HoverZone::Translate;
        let cp_hovered = hovered_zone == HoverZone::Copy;
        let nat_hovered = has_natural && hovered_zone == HoverZone::Natural;

        let outer_border_rgb = if tr_hovered {
            cobalt_border
        } else if copied || nat_hovered {
            jade_border
        } else {
            border_neutral
        };

        let seal_half = (if tr_hovered { 10.4_f32 } else { 10.0_f32 }) * k;
        let seal_size = seal_half * 2.0;
        let seal_cr = seal_size * 0.24;

        let copy_icon_half = (if cp_hovered || copied { 10.4_f32 } else { 10.0_f32 }) * k;
        let copy_icon_size = copy_icon_half * 2.0;

        let nat_icon_half = (if nat_hovered { 10.8_f32 } else { 10.2_f32 }) * k;
        let nat_icon_size = nat_icon_half * 2.0;

        let shadow_y = 1.8_f32 * k;
        let shadow_spread = 5.0_f32 * k;
        let border_w = (1.25_f32 * k).max(1.0);
        let divider_half_w = (0.65_f32 * k).max(0.5);
        let divider_half_h = 9.5_f32 * k;
        let btn_rim_w = (1.1_f32 * k).max(0.9);
        let arc_r = btn_r - 0.5_f32 * k;
        let arc_half_w = (1.5_f32 * k).max(1.1);

        let sample = |px: f32, py: f32| -> (f32, f32, f32, f32) {
            let clamped_x = px.clamp(tx, rx);
            let capsule_dist = (px - clamped_x).hypot(py - cy);

            // Soft feathered ambient drop shadow outside the capsule
            if capsule_dist > pill_r {
                let sdist = (px - clamped_x).hypot(py - (cy + shadow_y)) - pill_r;
                if sdist < shadow_spread {
                    let t = (1.0 - (sdist / shadow_spread).max(0.0)).powi(2);
                    let a = t * if is_dark { 0.42 } else { 0.18 };
                    let sr = if is_dark { 0.0 } else { 15.0 };
                    let sg = if is_dark { 0.0 } else { 23.0 };
                    let sb = if is_dark { 0.0 } else { 42.0 };
                    return (sr, sg, sb, a);
                }
                return (0.0, 0.0, 0.0, 0.0);
            }

            // Base capsule fill + scaled hairline rim border
            let (mut r, mut g, mut b) = if capsule_dist >= pill_r - border_w {
                outer_border_rgb
            } else {
                panel_bg
            };

            // Hairline vertical divider(s)
            if capsule_dist < pill_r - border_w && (py - cy).abs() <= divider_half_h {
                if (px - div1_x).abs() <= divider_half_w
                    || (has_natural && (px - div2_x).abs() <= divider_half_w)
                {
                    (r, g, b) = divider_rgb;
                }
            }

            // ---- Left button: Translate (Glossa seal + hover tint + dwell arc) ----
            let tr_dx = px - tx;
            let tr_dy = py - cy;
            let tr_dist = tr_dx.hypot(tr_dy);
            if tr_dist <= btn_r {
                if tr_hovered {
                    (r, g, b) = cobalt_soft;
                }

                // Clockwise cobalt dwell progress ring around Translate button
                if eased_progress > 0.005 && (tr_dist - arc_r).abs() <= arc_half_w {
                    let mut ang = tr_dy.atan2(tr_dx) + std::f32::consts::FRAC_PI_2;
                    if ang < 0.0 {
                        ang += TAU;
                    }
                    let frac = ang / TAU;
                    if frac <= eased_progress {
                        (r, g, b) = cobalt_rgb;
                    }
                }

                // Centered cobalt rounded-square Glossa seal + open-folio glyph + jade dot
                let seal_sdf = sd_rounded_box(tr_dx, tr_dy, 0.0, 0.0, seal_half, seal_half, seal_cr);
                if seal_sdf <= 0.0 {
                    (r, g, b) = seal_cobalt;
                    let u = (px - (tx - seal_half)) / seal_size;
                    let v = (py - (cy - seal_half)) / seal_size;

                    if (u - 0.79).hypot(v - 0.20) <= 0.085 {
                        (r, g, b) = jade_dot;
                    } else {
                        let sh = 0.048;
                        let on_folio = ((u - 0.21).abs() <= sh && (0.28..=0.67).contains(&v))
                            || ((u - 0.79).abs() <= sh && (0.28..=0.67).contains(&v))
                            || ((u - 0.50).abs() <= sh && (0.34..=0.73).contains(&v))
                            || ((0.21..=0.45).contains(&u) && (v - 0.30).abs() <= sh)
                            || ((0.55..=0.79).contains(&u) && (v - 0.30).abs() <= sh)
                            || ((0.21..=0.44).contains(&u) && (v - 0.65).abs() <= sh)
                            || ((0.56..=0.79).contains(&u) && (v - 0.65).abs() <= sh)
                            || ((0.44..=0.56).contains(&u) && {
                                let tt = ((u - 0.50).abs() / 0.06).min(1.0);
                                (v - (0.36 - 0.06 * tt)).abs() <= sh
                                    || (v - (0.71 - 0.06 * tt)).abs() <= sh
                            });
                        if on_folio {
                            (r, g, b) = (255.0, 255.0, 255.0);
                        }
                    }
                }
            }

            // ---- Middle/Right button: Copy (two overlapping sheets -> jade checkmark on click) ----
            let cp_dx = px - cx_copy;
            let cp_dy = py - cy;
            let cp_dist = cp_dx.hypot(cp_dy);
            if cp_dist <= btn_r {
                if copied {
                    (r, g, b) = if cp_dist >= btn_r - btn_rim_w {
                        jade_border
                    } else {
                        jade_soft
                    };
                } else if cp_hovered {
                    (r, g, b) = surface_hover;
                }

                let u = (px - (cx_copy - copy_icon_half)) / copy_icon_size;
                let v = (py - (cy - copy_icon_half)) / copy_icon_size;
                if (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v) {
                    if copied {
                        let d1 = sd_segment(u, v, 0.22, 0.53, 0.42, 0.73);
                        let d2 = sd_segment(u, v, 0.42, 0.73, 0.80, 0.28);
                        if d1.min(d2) <= 0.072 {
                            (r, g, b) = jade_rgb;
                        }
                    } else {
                        let sw = 0.048;
                        let front = sd_rounded_box(u, v, 0.59, 0.59, 0.25, 0.29, 0.08);
                        let back = sd_rounded_box(u, v, 0.41, 0.41, 0.25, 0.29, 0.08);
                        let on_copy = front.abs() <= sw || (back.abs() <= sw && front > sw * 1.15);
                        if on_copy {
                            (r, g, b) = if cp_hovered {
                                ink_primary
                            } else {
                                ink_secondary
                            };
                        }
                    }
                }
            }

            // ---- Right button (English sentences only): Natural English sparkle glyph ----
            if has_natural {
                let nat_dx = px - cx_nat;
                let nat_dy = py - cy;
                let nat_dist = nat_dx.hypot(nat_dy);
                if nat_dist <= btn_r {
                    if nat_hovered {
                        (r, g, b) = if nat_dist >= btn_r - btn_rim_w {
                            jade_border
                        } else {
                            jade_soft
                        };
                    }

                    let u = (px - (cx_nat - nat_icon_half)) / nat_icon_size;
                    let v = (py - (cy - nat_icon_half)) / nat_icon_size;
                    if (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v) {
                        let on_sparkle = inside_four_point_star(u, v, 0.43, 0.56, 0.35)
                            || inside_four_point_star(u, v, 0.77, 0.24, 0.16);
                        if on_sparkle {
                            (r, g, b) = jade_rgb;
                        }
                    }
                }
            }

            (r, g, b, 1.0)
        };

        for y in 0..height {
            for x in 0..width {
                let mut pr = 0.0_f32;
                let mut pg = 0.0_f32;
                let mut pb = 0.0_f32;
                let mut pa = 0.0_f32;
                for sy in 0..2 {
                    for sx in 0..2 {
                        let px = x as f32 + (sx as f32 + 0.5) * 0.5;
                        let py = y as f32 + (sy as f32 + 0.5) * 0.5;
                        let (r, g, b, a) = sample(px, py);
                        pr += r * a;
                        pg += g * a;
                        pb += b * a;
                        pa += a;
                    }
                }
                let idx = (y * width + x) * 4;
                // Premultiplied BGRA8 for UpdateLayeredWindow AC_SRC_ALPHA
                out[idx] = (pb * 0.25).round().clamp(0.0, 255.0) as u8;
                out[idx + 1] = (pg * 0.25).round().clamp(0.0, 255.0) as u8;
                out[idx + 2] = (pr * 0.25).round().clamp(0.0, 255.0) as u8;
                out[idx + 3] = (pa * 0.25 * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
        out
    }

    unsafe extern "system" fn hover_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_CREATE {
            let cs = lparam.0 as *const CREATESTRUCTW;
            if !cs.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, (*cs).lpCreateParams as isize);
            }
            return LRESULT(0);
        }
        if msg == WM_MOUSEACTIVATE {
            return LRESULT(MA_NOACTIVATE as isize);
        }
        if msg == WM_DPICHANGED {
            // We manage exact physical size & position directly in handle_show().
            return LRESULT(0);
        }
        if msg == WM_SETCURSOR {
            if let Ok(cur) = LoadCursorW(HINSTANCE::default(), IDC_HAND) {
                SetCursor(cur);
            }
            return LRESULT(1);
        }

        let ctx_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HoverCtx;
        if !ctx_ptr.is_null() {
            match msg {
                WM_HOVER_SHOW => {
                    (*ctx_ptr).handle_show(hwnd);
                    return LRESULT(0);
                }
                WM_HOVER_HIDE => {
                    (*ctx_ptr).hide_now(hwnd);
                    return LRESULT(0);
                }
                WM_MOUSEMOVE => {
                    let (mx, my) = extract_mouse_xy(lparam);
                    (*ctx_ptr).on_mouse_move(hwnd, mx, my);
                    return LRESULT(0);
                }
                WM_MOUSELEAVE => {
                    (*ctx_ptr).on_mouse_leave(hwnd);
                    return LRESULT(0);
                }
                WM_LBUTTONDOWN => {
                    let (mx, my) = extract_mouse_xy(lparam);
                    (*ctx_ptr).on_lbutton_down(hwnd, mx, my);
                    return LRESULT(0);
                }
                WM_TIMER => {
                    if wparam.0 == TIMER_ANIM {
                        (*ctx_ptr).on_anim_tick(hwnd);
                    } else if wparam.0 == TIMER_AUTO_HIDE {
                        (*ctx_ptr).hide_now(hwnd);
                    }
                    return LRESULT(0);
                }
                WM_HOVER_STOP | WM_CLOSE => {
                    (*ctx_ptr).hide_now(hwnd);
                    let _ = DestroyWindow(hwnd);
                    return LRESULT(0);
                }
                WM_DESTROY => {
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

    /// Thread-safe handle to the native Win32 non-activating UpdateLayeredWindow hover capsule.
    #[derive(Clone)]
    pub struct NativeHoverPillHandle {
        hwnd_raw: Arc<AtomicIsize>,
        pending: Arc<Mutex<Option<PendingShow>>>,
        generation: Arc<AtomicU64>,
    }

    impl NativeHoverPillHandle {
        pub fn show_for_selection(
            &self,
            text: String,
            physical_x: i32,
            physical_y: i32,
            dwell_ms: u32,
            theme: ThemeMode,
        ) {
            let gen = self.generation.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
            if let Ok(mut g) = self.pending.lock() {
                *g = Some(PendingShow {
                    generation: gen,
                    text,
                    physical_x,
                    physical_y,
                    dwell_ms,
                    theme,
                });
            }
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                unsafe {
                    let _ = PostMessageW(
                        HWND(raw as *mut c_void),
                        WM_HOVER_SHOW,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }

        pub fn hide(&self) {
            self.generation.fetch_add(1, Ordering::AcqRel);
            if let Ok(mut g) = self.pending.lock() {
                *g = None;
            }
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                unsafe {
                    let _ = PostMessageW(
                        HWND(raw as *mut c_void),
                        WM_HOVER_HIDE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }

        pub fn hwnd_raw(&self) -> isize {
            self.hwnd_raw.load(Ordering::Acquire)
        }
    }

    /// Owns the native Win32 hover capsule worker thread (zero OpenGL, zero focus theft).
    pub struct NativeHoverPill {
        handle: NativeHoverPillHandle,
        worker: Option<JoinHandle<()>>,
    }

    impl NativeHoverPill {
        pub fn start(tx: Sender<AppEvent>, wake_ui: Arc<dyn Fn() + Send + Sync>) -> Self {
            let hwnd_raw = Arc::new(AtomicIsize::new(0));
            let pending = Arc::new(Mutex::new(None));
            let generation = Arc::new(AtomicU64::new(0));
            let (ready_tx, ready_rx) = mpsc::channel::<()>();

            let t_hwnd = Arc::clone(&hwnd_raw);
            let t_pending = Arc::clone(&pending);
            let t_gen = Arc::clone(&generation);

            let worker = thread::Builder::new()
                .name("GlossaHoverPill".to_string())
                .spawn(move || unsafe {
                    ensure_per_monitor_dpi_aware_thread();
                    let Ok(hmod) = GetModuleHandleW(PCWSTR::null()) else {
                        let _ = ready_tx.send(());
                        return;
                    };
                    let hinst = HINSTANCE::from(hmod);
                    let class_name = w!("GlossaRustHoverPillClass");
                    let wc = WNDCLASSW {
                        lpfnWndProc: Some(hover_wnd_proc),
                        hInstance: hinst,
                        lpszClassName: class_name,
                        ..Default::default()
                    };
                    let _ = RegisterClassW(&wc);

                    let ctx_raw = Box::into_raw(Box::new(HoverCtx {
                        pending: t_pending,
                        generation: t_gen,
                        tx,
                        wake_ui,
                        visible: false,
                        text: String::new(),
                        physical_x: 0,
                        physical_y: 0,
                        win_x: 0,
                        win_y: 0,
                        win_w: DEFAULT_PILL_WIN_W,
                        win_h: DEFAULT_PILL_WIN_H,
                        has_natural: false,
                        dwell_ms: 150,
                        theme: ThemeMode::Light,
                        hovered_zone: HoverZone::None,
                        tracking_leave: false,
                        copied: false,
                        fired: false,
                        dwell_progress: 0.0,
                        hover_started_at: None,
                    }));

                    let hwnd = match CreateWindowExW(
                        WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                        class_name,
                        w!("Glossa Hover"),
                        WS_POPUP,
                        0,
                        0,
                        DEFAULT_PILL_WIN_W,
                        DEFAULT_PILL_WIN_H,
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

                    t_hwnd.store(hwnd.0 as isize, Ordering::Release);
                    let _ = ready_tx.send(());

                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    t_hwnd.store(0, Ordering::Release);
                })
                .ok();

            let _ = ready_rx.recv_timeout(Duration::from_secs(2));
            Self {
                handle: NativeHoverPillHandle {
                    hwnd_raw,
                    pending,
                    generation,
                },
                worker,
            }
        }

        pub fn handle(&self) -> NativeHoverPillHandle {
            self.handle.clone()
        }

        pub fn hide(&self) {
            self.handle.hide();
        }

        pub fn stop(&mut self) {
            let raw = self.handle.hwnd_raw.swap(0, Ordering::AcqRel);
            if raw != 0 {
                unsafe {
                    let _ = PostMessageW(
                        HWND(raw as *mut c_void),
                        WM_HOVER_STOP,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
            if let Some(h) = self.worker.take() {
                let _ = h.join();
            }
        }
    }

    impl Drop for NativeHoverPill {
        fn drop(&mut self) {
            self.stop();
        }
    }
}

#[cfg(not(windows))]
mod native_hover {
    use std::sync::mpsc::Sender;
    use std::sync::Arc;
    use crate::models::{AppEvent, ThemeMode};

    #[derive(Clone)]
    pub struct NativeHoverPillHandle;
    impl NativeHoverPillHandle {
        pub fn show_for_selection(&self, _: String, _: i32, _: i32, _: u32, _: ThemeMode) {}
        pub fn hide(&self) {}
    }

    pub struct NativeHoverPill;
    impl NativeHoverPill {
        pub fn start(_: Sender<AppEvent>, _: Arc<dyn Fn() + Send + Sync>) -> Self {
            Self
        }
        pub fn handle(&self) -> NativeHoverPillHandle {
            NativeHoverPillHandle
        }
        pub fn hide(&self) {}
        pub fn stop(&mut self) {}
    }
}

pub use native_hover::{NativeHoverPill, NativeHoverPillHandle};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_icon_state_show_and_hide_lifecycle() {
        let mut st = HoverIconState::new();
        assert!(!st.visible);

        st.show_for_selection("hello", 300, 400, 10);
        assert!(st.visible);
        assert_eq!(st.text, "hello");
        assert_eq!(st.physical_x, 300);
        assert_eq!(st.physical_y, 400);
        assert_eq!(st.dwell_ms, MIN_DWELL_MS);
        assert!(st.shown_at.is_some());
        assert!(st.copied_at.is_none());

        st.hide();
        assert!(!st.visible);
        assert_eq!(st.dwell_progress, 0.0);
        assert!(!st.hovered_copy);
        assert!(st.copied_at.is_none());
        assert!(st.shown_at.is_none());
    }

    #[test]
    fn ease_out_cubic_maps_unit_interval_monotonically() {
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert!(ease_out_cubic(0.5) > 0.5);
        assert!(ease_out_cubic(0.25) < ease_out_cubic(0.75));
    }

    #[test]
    fn hit_test_hover_pill_splits_translate_and_copy_cleanly() {
        // 1.0x: 74x42
        assert_eq!(hit_test_hover_pill(21, 21, 74, 42), HoverZone::Translate);
        assert_eq!(hit_test_hover_pill(53, 21, 74, 42), HoverZone::Copy);
        assert_eq!(hit_test_hover_pill(0, 0, 74, 42), HoverZone::None);
        assert_eq!(hit_test_hover_pill(73, 0, 74, 42), HoverZone::None);
        assert_eq!(hit_test_hover_pill(-1, 21, 74, 42), HoverZone::None);

        // 2.0x: 148x84 (2-button)
        assert_eq!(hit_test_hover_pill(42, 42, 148, 84), HoverZone::Translate);
        assert_eq!(hit_test_hover_pill(106, 42, 148, 84), HoverZone::Copy);
        assert_eq!(hit_test_hover_pill(2, 2, 148, 84), HoverZone::None);

        // 1.0x: 108x42 (3-button: Translate | Copy | Natural)
        assert_eq!(
            hit_test_hover_pill_with_natural(21, 21, 108, 42, true),
            HoverZone::Translate
        );
        assert_eq!(
            hit_test_hover_pill_with_natural(54, 21, 108, 42, true),
            HoverZone::Copy
        );
        assert_eq!(
            hit_test_hover_pill_with_natural(87, 21, 108, 42, true),
            HoverZone::Natural
        );
        assert_eq!(
            hit_test_hover_pill_with_natural(0, 0, 108, 42, true),
            HoverZone::None
        );

        // 2.0x: 216x84 (3-button)
        assert_eq!(
            hit_test_hover_pill_with_natural(42, 42, 216, 84, true),
            HoverZone::Translate
        );
        assert_eq!(
            hit_test_hover_pill_with_natural(108, 42, 216, 84, true),
            HoverZone::Copy
        );
        assert_eq!(
            hit_test_hover_pill_with_natural(174, 42, 216, 84, true),
            HoverZone::Natural
        );
    }

    #[cfg(windows)]
    #[test]
    fn render_hover_pill_bgra_draws_both_icons_and_copy_checkmark() {
        let normal = native_hover::render_hover_pill_bgra(
            74,
            42,
            ThemeMode::Light,
            HoverZone::None,
            0.0,
            false,
            false,
        );
        let copied = native_hover::render_hover_pill_bgra(
            74,
            42,
            ThemeMode::Light,
            HoverZone::Copy,
            0.0,
            true,
            false,
        );
        assert_eq!(normal.len(), 74 * 42 * 4);
        assert_eq!(copied.len(), 74 * 42 * 4);

        // Corners are transparent
        assert_eq!(normal[3], 0);
        // Both Translate (x=21, y=21) and Copy (x=53, y=21) centers are opaque
        let tr_a = normal[(21 * 74 + 21) * 4 + 3];
        let cp_a = normal[(21 * 74 + 53) * 4 + 3];
        assert_eq!(tr_a, 255);
        assert_eq!(cp_a, 255);
        // Copy feedback state visually differs from normal state
        assert_ne!(normal, copied);

        // 3-button mode (108x42): Translate | Copy | Natural EN sparkle
        let three_idle = native_hover::render_hover_pill_bgra(
            108,
            42,
            ThemeMode::Dark,
            HoverZone::None,
            0.0,
            false,
            true,
        );
        let three_nat_hover = native_hover::render_hover_pill_bgra(
            108,
            42,
            ThemeMode::Dark,
            HoverZone::Natural,
            0.0,
            false,
            true,
        );
        assert_eq!(three_idle.len(), 108 * 42 * 4);
        assert_eq!(three_idle[3], 0);
        assert_eq!(three_idle[(21 * 108 + 21) * 4 + 3], 255);
        assert_eq!(three_idle[(21 * 108 + 54) * 4 + 3], 255);
        assert_eq!(three_idle[(21 * 108 + 87) * 4 + 3], 255);
        assert_ne!(three_idle, three_nat_hover);
    }

    #[cfg(windows)]
    #[test]
    fn native_hover_pill_positions_accurately_copies_and_triggers_translate() {
        use core::ffi::c_void;
        use std::sync::{mpsc, Arc};
        use std::thread;
        use std::time::Duration;
        use uuid::Uuid;
        use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{
            GetWindowRect, IsWindowVisible, SendMessageW, WM_LBUTTONDOWN,
        };

        use crate::models::AppEvent;
        use crate::platform::clipboard::{
            get_clipboard_text, has_clipboard_text, set_clipboard_text,
        };
        use crate::platform::screen::{
            compute_hover_pill_rect, compute_hover_pill_rect_for_buttons,
            ensure_per_monitor_dpi_aware_process,
        };

        ensure_per_monitor_dpi_aware_process();

        let original_clip = if has_clipboard_text() {
            get_clipboard_text(5, 15)
        } else {
            None
        };

        let (tx, rx) = mpsc::channel::<AppEvent>();
        let mut pill = NativeHoverPill::start(tx, Arc::new(|| {}));
        let handle = pill.handle();
        let hwnd = HWND(handle.hwnd_raw() as *mut c_void);
        assert!(!hwnd.0.is_null(), "NativeHoverPill should create a valid HWND");

        // Single word => 2-button pill
        for (px, py) in [(1200, 700), (3000, 500), (400, 2000), (-600, 2200)] {
            let (exp_x, exp_y, exp_w, exp_h) = compute_hover_pill_rect(px, py);
            handle.show_for_selection("serendipity".to_string(), px, py, 150, ThemeMode::Light);
            thread::sleep(Duration::from_millis(60));

            let mut r = RECT::default();
            unsafe {
                assert!(IsWindowVisible(hwnd).as_bool());
                GetWindowRect(hwnd, &mut r).expect("GetWindowRect should succeed");
            }
            assert_eq!(
                (r.left, r.top, r.right - r.left, r.bottom - r.top),
                (exp_x, exp_y, exp_w, exp_h),
                "pill rect mismatch for selection at ({px}, {py})"
            );
        }

        // English sentence => 3-button pill (Translate | Copy | Natural EN)
        let (exp3_x, exp3_y, exp3_w, exp3_h) = compute_hover_pill_rect_for_buttons(1200, 700, true);
        let sample_copy = format!("Glossa copy button {}", Uuid::new_v4().simple());
        handle.show_for_selection(sample_copy.clone(), 1200, 700, 150, ThemeMode::Light);
        thread::sleep(Duration::from_millis(60));
        let mut r3 = RECT::default();
        unsafe {
            assert!(IsWindowVisible(hwnd).as_bool());
            GetWindowRect(hwnd, &mut r3).expect("GetWindowRect should succeed");
        }
        assert_eq!(
            (r3.left, r3.top, r3.right - r3.left, r3.bottom - r3.top),
            (exp3_x, exp3_y, exp3_w, exp3_h),
            "3-button pill rect mismatch for English sentence"
        );

        // Clicking the middle (Copy) icon in 3-button mode copies text without triggering translate
        let copy_x = exp3_w / 2;
        let center_y = exp3_h / 2;
        let copy_lparam = LPARAM((((center_y as u16) as isize) << 16) | ((copy_x as u16) as isize));
        unsafe {
            let _ = SendMessageW(hwnd, WM_LBUTTONDOWN, WPARAM(0), copy_lparam);
        }
        assert_eq!(
            get_clipboard_text(5, 15).as_deref(),
            Some(sample_copy.as_str()),
            "clicking Copy button should copy selected text to clipboard"
        );
        assert!(
            rx.try_recv().is_err(),
            "clicking Copy button must not trigger translation"
        );

        // Clicking the right (Natural EN) icon emits AppEvent::HoverNaturalTriggered and hides pill
        handle.show_for_selection("I very like this.".to_string(), 1200, 700, 150, ThemeMode::Dark);
        thread::sleep(Duration::from_millis(60));
        let nat_x = (exp3_w * 5) / 6;
        let nat_lparam = LPARAM((((center_y as u16) as isize) << 16) | ((nat_x as u16) as isize));
        unsafe {
            let _ = SendMessageW(hwnd, WM_LBUTTONDOWN, WPARAM(0), nat_lparam);
        }
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(AppEvent::HoverNaturalTriggered { text, .. }) => {
                assert_eq!(text, "I very like this.")
            }
            other => {
                panic!("expected HoverNaturalTriggered after clicking Natural EN, got {other:?}")
            }
        }
        unsafe {
            assert!(!IsWindowVisible(hwnd).as_bool());
        }

        // Clicking the left (Translate) icon emits AppEvent::HoverTriggered and hides the pill
        handle.show_for_selection("translate me".to_string(), 1200, 700, 150, ThemeMode::Dark);
        thread::sleep(Duration::from_millis(60));
        let tr_x = exp3_w / 6;
        let tr_lparam = LPARAM((((center_y as u16) as isize) << 16) | ((tr_x as u16) as isize));
        unsafe {
            let _ = SendMessageW(hwnd, WM_LBUTTONDOWN, WPARAM(0), tr_lparam);
        }
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(AppEvent::HoverTriggered { text, .. }) => assert_eq!(text, "translate me"),
            other => panic!("expected HoverTriggered after clicking Translate, got {other:?}"),
        }
        unsafe {
            assert!(!IsWindowVisible(hwnd).as_bool());
        }

        // Hide must cancel pending shows and hide the window cleanly
        handle.show_for_selection("stale".to_string(), 1200, 700, 150, ThemeMode::Dark);
        handle.hide();
        thread::sleep(Duration::from_millis(60));
        unsafe {
            assert!(!IsWindowVisible(hwnd).as_bool());
        }

        pill.stop();

        if let Some(prev) = original_clip {
            let _ = set_clipboard_text(&prev, 5, 15, true);
        }
    }
}
