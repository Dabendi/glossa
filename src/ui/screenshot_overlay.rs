//! Full-virtual-desktop region screenshot capture overlay for Glossa.

use egui::epaint::PathShape;
use egui::{
    Align2, Color32, ColorImage, Context, CursorIcon, FontId, Key, Pos2, Rect, Rounding, Sense,
    Stroke, TextureHandle, TextureOptions, Ui, Vec2,
};

use crate::models::UiLanguage;
use crate::ui::i18n::tr;

const MIN_SELECTION_PX: f32 = 8.0;

const VEIL_COLOR: Color32 = Color32::from_rgba_premultiplied(5, 7, 12, 128);
const FALLBACK_BG: Color32 = Color32::from_rgb(12, 16, 24);
const COBALT_BORDER: Color32 = Color32::from_rgb(0x2F, 0x67, 0xF6);
const COBALT_ACCENT: Color32 = Color32::from_rgb(0x60, 0x91, 0xF5);
const WHITE_INNER: Color32 = Color32::from_rgba_premultiplied(235, 235, 235, 235);
const PILL_BG: Color32 = Color32::from_rgba_premultiplied(15, 19, 27, 224);
const PILL_BORDER: Color32 = Color32::from_rgba_premultiplied(54, 62, 78, 120);
const PILL_TEXT: Color32 = Color32::from_rgb(0xF6, 0xF7, 0xF9);

/// State for the fullscreen frozen-desktop screenshot region selector.
#[derive(Clone)]
pub struct ScreenshotOverlayState {
    pub active: bool,
    pub capture_left: i32,
    pub capture_top: i32,
    pub capture_width: u32,
    pub capture_height: u32,
    pub dragging: bool,
    pub origin: Option<Pos2>,
    pub current: Option<Pos2>,
    pub texture: Option<TextureHandle>,
}

impl std::fmt::Debug for ScreenshotOverlayState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScreenshotOverlayState")
            .field("active", &self.active)
            .field("capture_left", &self.capture_left)
            .field("capture_top", &self.capture_top)
            .field("capture_width", &self.capture_width)
            .field("capture_height", &self.capture_height)
            .field("dragging", &self.dragging)
            .field("origin", &self.origin)
            .field("current", &self.current)
            .field("has_texture", &self.texture.is_some())
            .finish()
    }
}

impl Default for ScreenshotOverlayState {
    fn default() -> Self {
        Self::new()
    }
}

impl ScreenshotOverlayState {
    /// Create an inactive screenshot overlay state.
    pub fn new() -> Self {
        Self {
            active: false,
            capture_left: 0,
            capture_top: 0,
            capture_width: 0,
            capture_height: 0,
            dragging: false,
            origin: None,
            current: None,
            texture: None,
        }
    }

    /// Activate the overlay with a frozen virtual-desktop RGBA8 frame.
    pub fn start(
        &mut self,
        ctx: &Context,
        left: i32,
        top: i32,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) {
        self.capture_left = left;
        self.capture_top = top;
        self.capture_width = width;
        self.capture_height = height;
        self.dragging = false;
        self.origin = None;
        self.current = None;

        let expected = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4);
        if width > 0 && height > 0 && rgba.len() >= expected {
            let color_image = ColorImage::from_rgba_unmultiplied(
                [width as usize, height as usize],
                &rgba[..expected],
            );
            self.texture = Some(ctx.load_texture(
                "glossa_screenshot_overlay",
                color_image,
                TextureOptions::LINEAR,
            ));
            self.active = true;
        } else {
            self.texture = None;
            self.active = false;
        }
    }

    /// Cancel capture and release the frozen desktop texture.
    pub fn cancel(&mut self) {
        self.active = false;
        self.dragging = false;
        self.origin = None;
        self.current = None;
        self.texture = None;
    }
}

/// Result emitted by `render_screenshot_overlay`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenshotAction {
    Captured {
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        anchor_x: i32,
        anchor_y: i32,
    },
    Cancelled,
}

/// Render the fullscreen screenshot overlay, handling Esc / right-click cancel and drag capture.
pub fn render_screenshot_overlay(
    ctx: &Context,
    ui: &mut Ui,
    state: &mut ScreenshotOverlayState,
    ui_lang: UiLanguage,
) -> Option<ScreenshotAction> {
    if !state.active {
        return None;
    }

    let full_rect = ui.max_rect();
    let resp = ui
        .allocate_rect(full_rect, Sense::click_and_drag())
        .on_hover_cursor(CursorIcon::Crosshair);

    // Cancel on Escape or right-click
    let esc_pressed = ctx.input(|i| i.key_pressed(Key::Escape));
    let right_clicked = resp.secondary_clicked() || ctx.input(|i| i.pointer.secondary_clicked());
    if esc_pressed || right_clicked {
        state.cancel();
        return Some(ScreenshotAction::Cancelled);
    }

    let clamp_pos = |p: Pos2| {
        Pos2::new(
            p.x.clamp(full_rect.left(), full_rect.right()),
            p.y.clamp(full_rect.top(), full_rect.bottom()),
        )
    };

    // Mouse drag selection lifecycle
    let pointer_pos = ctx.input(|i| i.pointer.interact_pos());
    let primary_pressed = ctx.input(|i| i.pointer.primary_pressed());
    let primary_down = ctx.input(|i| i.pointer.primary_down());
    let primary_released = ctx.input(|i| i.pointer.primary_released());

    if primary_pressed {
        if let Some(pos) = pointer_pos {
            let clamped = clamp_pos(pos);
            state.dragging = true;
            state.origin = Some(clamped);
            state.current = Some(clamped);
        }
    } else if state.dragging && primary_down {
        if let Some(pos) = pointer_pos {
            state.current = Some(clamp_pos(pos));
        }
    }

    if state.dragging && primary_released {
        if let Some(pos) = pointer_pos {
            state.current = Some(clamp_pos(pos));
        }
        state.dragging = false;

        if let (Some(o), Some(c)) = (state.origin, state.current) {
            let sel = Rect::from_two_pos(o, c).intersect(full_rect);
            if sel.width() >= MIN_SELECTION_PX && sel.height() >= MIN_SELECTION_PX {
                let (px_x, px_y, px_w, px_h) = logical_rect_to_capture_pixels(
                    sel,
                    full_rect,
                    state.capture_width,
                    state.capture_height,
                );
                if px_w >= MIN_SELECTION_PX as u32 && px_h >= MIN_SELECTION_PX as u32 {
                    let anchor_x = state.capture_left + (px_x + px_w / 2) as i32;
                    let anchor_y = state.capture_top + (px_y + px_h) as i32;
                    state.cancel();
                    return Some(ScreenshotAction::Captured {
                        x: px_x,
                        y: px_y,
                        width: px_w,
                        height: px_h,
                        anchor_x,
                        anchor_y,
                    });
                }
            }
        }
        // Ignore tiny accidental clicks so the user can drag again immediately
        state.origin = None;
        state.current = None;
    }

    // Paint frozen screenshot background
    let painter = ui.painter();
    if let Some(tex) = &state.texture {
        painter.image(
            tex.id(),
            full_rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
    } else {
        painter.rect_filled(full_rect, Rounding::ZERO, FALLBACK_BG);
    }

    let active_sel = match (state.dragging, state.origin, state.current) {
        (true, Some(o), Some(c)) => {
            let r = Rect::from_two_pos(o, c).intersect(full_rect);
            if r.width() > 0.0 && r.height() > 0.0 {
                Some(r)
            } else {
                None
            }
        }
        _ => None,
    };

    // Crisp darkened veil outside the active selection
    if let Some(sel) = active_sel {
        if sel.top() > full_rect.top() {
            painter.rect_filled(
                Rect::from_min_max(full_rect.min, Pos2::new(full_rect.right(), sel.top())),
                Rounding::ZERO,
                VEIL_COLOR,
            );
        }
        if sel.bottom() < full_rect.bottom() {
            painter.rect_filled(
                Rect::from_min_max(Pos2::new(full_rect.left(), sel.bottom()), full_rect.max),
                Rounding::ZERO,
                VEIL_COLOR,
            );
        }
        if sel.left() > full_rect.left() {
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(full_rect.left(), sel.top()),
                    Pos2::new(sel.left(), sel.bottom()),
                ),
                Rounding::ZERO,
                VEIL_COLOR,
            );
        }
        if sel.right() < full_rect.right() {
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(sel.right(), sel.top()),
                    Pos2::new(full_rect.right(), sel.bottom()),
                ),
                Rounding::ZERO,
                VEIL_COLOR,
            );
        }

        // Razor-sharp 1.5px cobalt outer border + 1px inner white contrast border
        if sel.width() >= 4.0 && sel.height() >= 4.0 {
            painter.rect_stroke(
                sel.shrink(1.0),
                Rounding::ZERO,
                Stroke::new(1.0_f32, WHITE_INNER),
            );
        }
        painter.rect_stroke(sel, Rounding::ZERO, Stroke::new(1.5_f32, COBALT_BORDER));

        // Subtle Snipaste / EasyDict corner L-bracket accents
        paint_corner_brackets(painter, sel);

        // Monospace W × H pixel dimension pill
        let (_, _, px_w, px_h) = logical_rect_to_capture_pixels(
            sel,
            full_rect,
            state.capture_width,
            state.capture_height,
        );
        paint_size_badge(painter, full_rect, sel, px_w, px_h);
    } else {
        painter.rect_filled(full_rect, Rounding::ZERO, VEIL_COLOR);
    }

    // Sleek floating top-center hint pill (auto-hides if selection overlaps it)
    paint_hint_pill(painter, full_rect, active_sel, ui_lang);

    None
}

fn paint_corner_brackets(painter: &egui::Painter, sel: Rect) {
    let min_side = sel.width().min(sel.height());
    if min_side < 14.0 {
        return;
    }
    let arm = (min_side * 0.25).clamp(6.0, 12.0);
    let outer = sel.expand(0.5);
    let bracket_stroke = Stroke::new(2.2_f32, Color32::WHITE);
    let inner_accent = Stroke::new(1.2_f32, COBALT_ACCENT);

    let corners = [
        (outer.left_top(), 1.0_f32, 1.0_f32),
        (outer.right_top(), -1.0, 1.0),
        (outer.left_bottom(), 1.0, -1.0),
        (outer.right_bottom(), -1.0, -1.0),
    ];

    for (corner, dx, dy) in corners {
        let pts = vec![
            Pos2::new(corner.x + dx * arm, corner.y),
            corner,
            Pos2::new(corner.x, corner.y + dy * arm),
        ];
        painter.add(egui::Shape::Path(PathShape::line(
            pts.clone(),
            bracket_stroke,
        )));
        painter.add(egui::Shape::Path(PathShape::line(pts, inner_accent)));
    }
}

fn logical_rect_to_capture_pixels(
    sel: Rect,
    full_rect: Rect,
    cap_w: u32,
    cap_h: u32,
) -> (u32, u32, u32, u32) {
    if cap_w == 0 || cap_h == 0 || full_rect.width() <= 0.0 || full_rect.height() <= 0.0 {
        return (0, 0, 0, 0);
    }
    let sx = cap_w as f32 / full_rect.width();
    let sy = cap_h as f32 / full_rect.height();

    let x = (((sel.left() - full_rect.left()) * sx).round() as i64).clamp(0, cap_w as i64 - 1)
        as u32;
    let y = (((sel.top() - full_rect.top()) * sy).round() as i64).clamp(0, cap_h as i64 - 1) as u32;
    let w = ((sel.width() * sx).round() as i64).clamp(1, (cap_w - x) as i64) as u32;
    let h = ((sel.height() * sy).round() as i64).clamp(1, (cap_h - y) as i64) as u32;
    (x, y, w, h)
}

fn paint_size_badge(painter: &egui::Painter, bounds: Rect, sel: Rect, px_w: u32, px_h: u32) {
    let label = format!("{px_w} × {px_h}");
    let font = FontId::monospace(11.5);
    let galley = painter.layout_no_wrap(label, font, PILL_TEXT);
    let dot_space = 11.0;
    let badge_w = galley.size().x + 18.0 + dot_space;
    let badge_h = galley.size().y + 8.0;

    let mut bx = sel.left().clamp(
        bounds.left() + 8.0,
        (bounds.right() - badge_w - 8.0).max(bounds.left() + 8.0),
    );
    let mut by = sel.top() - badge_h - 9.0;
    if by < bounds.top() + 8.0 {
        // Place neatly inside top-left if selection is tall enough, otherwise below
        if sel.width() >= badge_w + 18.0 && sel.height() >= badge_h + 18.0 {
            bx = (sel.left() + 8.0).clamp(
                bounds.left() + 8.0,
                (bounds.right() - badge_w - 8.0).max(bounds.left() + 8.0),
            );
            by = sel.top() + 8.0;
        } else {
            by = sel.bottom() + 9.0;
            if by + badge_h > bounds.bottom() - 8.0 {
                let min_y = bounds.top() + 8.0;
                let max_y = (bounds.bottom() - badge_h - 8.0).max(min_y);
                by = (sel.top() + 8.0).clamp(min_y, max_y);
                bx = (sel.left() + 8.0).clamp(
                    bounds.left() + 8.0,
                    (bounds.right() - badge_w - 8.0).max(bounds.left() + 8.0),
                );
            }
        }
    }

    let badge_rect = Rect::from_min_size(Pos2::new(bx, by), Vec2::new(badge_w, badge_h));
    painter.rect_filled(badge_rect, Rounding::same(6.0), PILL_BG);
    painter.rect_stroke(
        badge_rect,
        Rounding::same(6.0),
        Stroke::new(1.0_f32, PILL_BORDER),
    );
    painter.circle_filled(
        Pos2::new(badge_rect.left() + 10.0, badge_rect.center().y),
        2.6,
        COBALT_ACCENT,
    );
    painter.galley(
        Pos2::new(badge_rect.left() + 9.0 + dot_space, badge_rect.top() + 4.0),
        galley,
        PILL_TEXT,
    );
}

fn paint_hint_pill(
    painter: &egui::Painter,
    bounds: Rect,
    active_sel: Option<Rect>,
    ui_lang: UiLanguage,
) {
    let hint = tr(
        ui_lang,
        "拖动框选需要识别翻译的区域  ·  按 Esc 或右键取消",
        "Drag to capture text for translation  ·  Esc or Right-click to cancel",
    );
    let font = FontId::proportional(12.0);
    let galley = painter.layout_no_wrap(hint.to_owned(), font.clone(), PILL_TEXT);
    let dot_space = 14.0;
    let pad_x = 15.0;
    let pad_y = 7.5;
    let pill_w = pad_x * 2.0 + dot_space + galley.size().x;
    let pill_h = pad_y * 2.0 + galley.size().y;

    let px = bounds.center().x - pill_w * 0.5;
    let py = bounds.top() + 24.0;
    let pill_rect = Rect::from_min_size(Pos2::new(px, py), Vec2::new(pill_w, pill_h));

    if let Some(sel) = active_sel {
        if sel.expand(14.0).intersects(pill_rect) {
            return;
        }
    }

    let rounding = Rounding::same(pill_h * 0.5);
    painter.rect_filled(pill_rect, rounding, PILL_BG);
    painter.rect_stroke(pill_rect, rounding, Stroke::new(1.0_f32, PILL_BORDER));

    painter.circle_filled(
        Pos2::new(pill_rect.left() + pad_x + 3.5, pill_rect.center().y),
        3.5,
        COBALT_ACCENT,
    );
    painter.text(
        Pos2::new(pill_rect.left() + pad_x + dot_space, pill_rect.center().y),
        Align2::LEFT_CENTER,
        hint,
        font,
        PILL_TEXT,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logical_to_capture_pixels_scales_hidpi_selection() {
        let full = Rect::from_min_size(Pos2::ZERO, Vec2::new(1920.0, 1080.0));
        let sel = Rect::from_min_size(Pos2::new(100.0, 200.0), Vec2::new(300.0, 150.0));
        // 2x HiDPI capture buffer
        let (x, y, w, h) = logical_rect_to_capture_pixels(sel, full, 3840, 2160);
        assert_eq!((x, y, w, h), (200, 400, 600, 300));
    }
}
