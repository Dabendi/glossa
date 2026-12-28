//! Modern Japanese-Swiss Stationery visual design tokens, CJK font setup,
//! egui theme configuration, and vector Glossa seal mark painter.

use std::path::Path;

use egui::epaint::PathShape;
use egui::{
    Color32, Context, FontData, FontDefinitions, FontFamily, FontId, Pos2, Rect, Rounding, Stroke,
    TextStyle, Visuals,
};

use crate::models::ThemeMode;

/// Color tokens matching Glossa's Porcelain Light and Obsidian Slate Dark palettes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeTokens {
    pub canvas: Color32,
    pub panel: Color32,
    pub ink_primary: Color32,
    pub ink_secondary: Color32,
    pub ink_muted: Color32,
    pub border: Color32,
    pub accent_cobalt: Color32,
    pub accent_cobalt_soft: Color32,
    pub accent_jade: Color32,
    pub accent_jade_soft: Color32,
    pub danger: Color32,
    pub surface_hover: Color32,
    pub surface_pressed: Color32,
    pub cobalt_hover: Color32,
    pub cobalt_pressed: Color32,
    pub jade_border: Color32,
    // Refined derived stationery tokens
    pub border_subtle: Color32,
    pub cobalt_border: Color32,
    pub card_elevated: Color32,
    pub panel_highlight: Color32,
    pub danger_soft: Color32,
    pub danger_border: Color32,
    // Free translation service stationery accents
    pub accent_google: Color32,
    pub accent_google_soft: Color32,
    pub google_border: Color32,
    pub accent_bing: Color32,
    pub accent_bing_soft: Color32,
    pub bing_border: Color32,
    pub accent_mymemory: Color32,
    pub accent_mymemory_soft: Color32,
    pub mymemory_border: Color32,
}

const LIGHT_TOKENS: ThemeTokens = ThemeTokens {
    canvas: Color32::from_rgb(0xF6, 0xF7, 0xF9),
    panel: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    ink_primary: Color32::from_rgb(0x15, 0x19, 0x22),
    ink_secondary: Color32::from_rgb(0x59, 0x62, 0x75),
    ink_muted: Color32::from_rgb(0x8A, 0x94, 0xA6),
    border: Color32::from_rgb(0xDD, 0xE2, 0xEC),
    accent_cobalt: Color32::from_rgb(0x1E, 0x4E, 0xD8),
    accent_cobalt_soft: Color32::from_rgb(0xEE, 0xF3, 0xFF),
    accent_jade: Color32::from_rgb(0x0F, 0x76, 0x6E),
    accent_jade_soft: Color32::from_rgb(0xEC, 0xFA, 0xF8),
    danger: Color32::from_rgb(0xC6, 0x28, 0x28),
    surface_hover: Color32::from_rgb(0xF0, 0xF3, 0xF8),
    surface_pressed: Color32::from_rgb(0xE6, 0xEB, 0xF3),
    cobalt_hover: Color32::from_rgb(0x1A, 0x43, 0xBC),
    cobalt_pressed: Color32::from_rgb(0x15, 0x37, 0x9C),
    jade_border: Color32::from_rgb(0xBF, 0xE8, 0xE2),
    border_subtle: Color32::from_rgb(0xEA, 0xEE, 0xF5),
    cobalt_border: Color32::from_rgb(0xC7, 0xD7, 0xFE),
    card_elevated: Color32::from_rgb(0xFA, 0xFB, 0xFD),
    panel_highlight: Color32::TRANSPARENT,
    danger_soft: Color32::from_rgb(0xFE, 0xF2, 0xF2),
    danger_border: Color32::from_rgb(0xFA, 0xC7, 0xC7),
    accent_google: Color32::from_rgb(0x02, 0x84, 0xC7),
    accent_google_soft: Color32::from_rgb(0xEF, 0xF8, 0xFF),
    google_border: Color32::from_rgb(0xBA, 0xE6, 0xFD),
    accent_bing: Color32::from_rgb(0xB4, 0x53, 0x09),
    accent_bing_soft: Color32::from_rgb(0xFF, 0xFB, 0xEB),
    bing_border: Color32::from_rgb(0xFD, 0xE6, 0x8A),
    accent_mymemory: Color32::from_rgb(0x6D, 0x28, 0xD9),
    accent_mymemory_soft: Color32::from_rgb(0xF5, 0xF3, 0xFF),
    mymemory_border: Color32::from_rgb(0xDD, 0xD6, 0xFE),
};

const DARK_TOKENS: ThemeTokens = ThemeTokens {
    canvas: Color32::from_rgb(0x12, 0x15, 0x1C),
    panel: Color32::from_rgb(0x19, 0x1F, 0x2A),
    ink_primary: Color32::from_rgb(0xED, 0xF1, 0xF7),
    ink_secondary: Color32::from_rgb(0x9A, 0xA5, 0xB8),
    ink_muted: Color32::from_rgb(0x6B, 0x76, 0x8B),
    border: Color32::from_rgb(0x29, 0x32, 0x44),
    accent_cobalt: Color32::from_rgb(0x60, 0x91, 0xF5),
    accent_cobalt_soft: Color32::from_rgb(0x1D, 0x2A, 0x44),
    accent_jade: Color32::from_rgb(0x2D, 0xD4, 0xBF),
    accent_jade_soft: Color32::from_rgb(0x15, 0x30, 0x30),
    danger: Color32::from_rgb(0xF8, 0x71, 0x71),
    surface_hover: Color32::from_rgb(0x22, 0x2A, 0x39),
    surface_pressed: Color32::from_rgb(0x2A, 0x34, 0x47),
    cobalt_hover: Color32::from_rgb(0x74, 0xA0, 0xF8),
    cobalt_pressed: Color32::from_rgb(0x4B, 0x7F, 0xE8),
    jade_border: Color32::from_rgb(0x22, 0x4B, 0x4B),
    border_subtle: Color32::from_rgb(0x22, 0x2A, 0x3A),
    cobalt_border: Color32::from_rgb(0x2D, 0x45, 0x73),
    card_elevated: Color32::from_rgb(0x1E, 0x25, 0x33),
    panel_highlight: Color32::from_rgba_premultiplied(18, 18, 18, 18),
    danger_soft: Color32::from_rgb(0x31, 0x1A, 0x1F),
    danger_border: Color32::from_rgb(0x5B, 0x28, 0x30),
    accent_google: Color32::from_rgb(0x38, 0xBD, 0xF8),
    accent_google_soft: Color32::from_rgb(0x13, 0x2B, 0x3D),
    google_border: Color32::from_rgb(0x1E, 0x4B, 0x68),
    accent_bing: Color32::from_rgb(0xF5, 0x9E, 0x0B),
    accent_bing_soft: Color32::from_rgb(0x32, 0x25, 0x12),
    bing_border: Color32::from_rgb(0x59, 0x40, 0x1B),
    accent_mymemory: Color32::from_rgb(0xA7, 0x8B, 0xFA),
    accent_mymemory_soft: Color32::from_rgb(0x26, 0x1E, 0x3D),
    mymemory_border: Color32::from_rgb(0x43, 0x35, 0x6B),
};

/// Return the design token palette for the requested theme mode.
pub fn tokens(theme: ThemeMode) -> ThemeTokens {
    match theme {
        ThemeMode::Light => LIGHT_TOKENS,
        ThemeMode::Dark => DARK_TOKENS,
    }
}

/// Apply Glossa's Modern Japanese-Swiss Stationery visuals and typography scale to `ctx`.
pub fn apply_egui_theme(ctx: &Context, theme: ThemeMode, font_size: u32) {
    let t = tokens(theme);
    let base = font_size.clamp(11, 22) as f32;

    let mut style = (*ctx.style()).clone();
    let mut visuals = match theme {
        ThemeMode::Light => Visuals::light(),
        ThemeMode::Dark => Visuals::dark(),
    };

    visuals.panel_fill = t.panel;
    visuals.window_fill = t.panel;
    visuals.extreme_bg_color = t.canvas;
    visuals.faint_bg_color = t.card_elevated;
    visuals.override_text_color = Some(t.ink_primary);
    visuals.hyperlink_color = t.accent_cobalt;
    visuals.error_fg_color = t.danger;
    visuals.window_rounding = Rounding::same(12.0);
    visuals.window_stroke = Stroke::new(1.0_f32, t.border);
    visuals.menu_rounding = Rounding::same(8.0);
    visuals.popup_shadow = egui::epaint::Shadow::NONE;
    visuals.window_shadow = egui::epaint::Shadow::NONE;

    visuals.selection.bg_fill = t.accent_cobalt_soft;
    visuals.selection.stroke = Stroke::new(1.0_f32, t.accent_cobalt);
    visuals.text_cursor.stroke = Stroke::new(1.5_f32, t.accent_cobalt);

    visuals.widgets.noninteractive.bg_fill = t.panel;
    visuals.widgets.noninteractive.weak_bg_fill = t.canvas;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, t.border);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, t.ink_primary);
    visuals.widgets.noninteractive.rounding = Rounding::same(6.0);

    visuals.widgets.inactive.bg_fill = t.canvas;
    visuals.widgets.inactive.weak_bg_fill = t.canvas;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, t.border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, t.ink_primary);
    visuals.widgets.inactive.rounding = Rounding::same(7.0);

    visuals.widgets.hovered.bg_fill = t.surface_hover;
    visuals.widgets.hovered.weak_bg_fill = t.surface_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, t.accent_cobalt);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, t.ink_primary);
    visuals.widgets.hovered.rounding = Rounding::same(7.0);
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = t.surface_pressed;
    visuals.widgets.active.weak_bg_fill = t.surface_pressed;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, t.accent_cobalt);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, t.ink_primary);
    visuals.widgets.active.rounding = Rounding::same(7.0);
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = t.panel;
    visuals.widgets.open.weak_bg_fill = t.panel;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, t.accent_cobalt);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, t.ink_primary);
    visuals.widgets.open.rounding = Rounding::same(7.0);

    style.visuals = visuals;

    // Slim, modern floating scrollbars
    let mut scroll = egui::style::ScrollStyle::floating();
    scroll.bar_width = 5.5;
    scroll.floating_allocated_width = 0.0;
    scroll.handle_min_length = 28.0;
    style.spacing.scroll = scroll;

    style.spacing.item_spacing = egui::vec2(6.0, 6.0);
    style.spacing.button_padding = egui::vec2(8.0, 4.0);

    style
        .text_styles
        .insert(TextStyle::Body, FontId::proportional(base));
    style.text_styles.insert(
        TextStyle::Button,
        FontId::proportional((base - 1.5).clamp(11.0, 15.0)),
    );
    style.text_styles.insert(
        TextStyle::Small,
        FontId::proportional((base - 2.5).clamp(10.5, 13.5)),
    );
    style
        .text_styles
        .insert(TextStyle::Heading, FontId::proportional(base + 5.0));
    style.text_styles.insert(
        TextStyle::Monospace,
        FontId::monospace((base - 2.0).clamp(10.5, 14.0)),
    );

    ctx.set_style(style);
}

/// Register Windows CJK (`msyh.ttc`) and IPA/UI (`segoeui.ttf`) fonts into both
/// `FontFamily::Proportional` and `FontFamily::Monospace` so Chinese, English, and
/// IPA phonetics (`/ˌserənˈdɪpəti/`) render cleanly with zero missing-glyph boxes.
pub fn configure_cjk_fonts(ctx: &Context) {
    const CJK_CANDIDATES: &[&str] = &[
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyh.ttf",
        r"C:\Windows\Fonts\simhei.ttf",
    ];
    const IPA_CANDIDATES: &[&str] = &[
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\arial.ttf",
    ];

    let mut fonts = FontDefinitions::default();

    let mut cjk_loaded = false;
    for path_str in CJK_CANDIDATES {
        let path = Path::new(path_str);
        if path.is_file() {
            if let Ok(bytes) = std::fs::read(path) {
                const FONT_KEY: &str = "glossa_cjk";
                fonts
                    .font_data
                    .insert(FONT_KEY.to_owned(), FontData::from_owned(bytes));
                fonts
                    .families
                    .entry(FontFamily::Proportional)
                    .or_default()
                    .insert(0, FONT_KEY.to_owned());
                fonts
                    .families
                    .entry(FontFamily::Monospace)
                    .or_default()
                    .push(FONT_KEY.to_owned());
                cjk_loaded = true;
                break;
            }
        }
    }

    for path_str in IPA_CANDIDATES {
        let path = Path::new(path_str);
        if path.is_file() {
            if let Ok(bytes) = std::fs::read(path) {
                const IPA_KEY: &str = "glossa_ipa";
                fonts
                    .font_data
                    .insert(IPA_KEY.to_owned(), FontData::from_owned(bytes));
                let prop = fonts.families.entry(FontFamily::Proportional).or_default();
                let insert_idx = if cjk_loaded { 1.min(prop.len()) } else { 0 };
                prop.insert(insert_idx, IPA_KEY.to_owned());
                fonts
                    .families
                    .entry(FontFamily::Monospace)
                    .or_default()
                    .push(IPA_KEY.to_owned());
                break;
            }
        }
    }

    ctx.set_fonts(fonts);
}

/// Evaluate a quadratic Bezier curve from `p0` through control `p1` to `p2`.
fn sample_quad_bezier(p0: Pos2, p1: Pos2, p2: Pos2, steps: usize, out: &mut Vec<Pos2>) {
    for i in 1..=steps {
        let t = i as f32 / steps as f32;
        let inv = 1.0 - t;
        let x = inv * inv * p0.x + 2.0 * inv * t * p1.x + t * t * p2.x;
        let y = inv * inv * p0.y + 2.0 * inv * t * p1.y + t * t * p2.y;
        out.push(Pos2::new(x, y));
    }
}

/// Paint the custom architectural Glossa seal mark inside `rect`.
///
/// Features a rounded cobalt square containing a crisp white open-folio / dual-page
/// lexicon glyph and a subtle jade corner seal dot.
pub fn paint_glossa_mark(painter: &egui::Painter, rect: Rect, theme: ThemeMode) {
    let s = rect.width().min(rect.height());
    if s <= 0.0 {
        return;
    }

    let center = rect.center();
    let box_rect = Rect::from_center_size(center, egui::vec2(s, s));
    let x0 = box_rect.left();
    let y0 = box_rect.top();
    let pt = |nx: f32, ny: f32| Pos2::new(x0 + s * nx, y0 + s * ny);

    let cobalt = Color32::from_rgb(0x1E, 0x4E, 0xD8);
    let jade_accent = match theme {
        ThemeMode::Dark => Color32::from_rgb(0x2D, 0xD4, 0xBF),
        ThemeMode::Light => Color32::from_rgb(0x5E, 0xEA, 0xD4),
    };
    let radius = Rounding::same(s * 0.25);

    painter.rect_filled(box_rect, radius, cobalt);

    // Subtle specular rim so the cobalt seal reads crisp at small sizes
    let rim_color = match theme {
        ThemeMode::Dark => Color32::from_rgb(0x60, 0x91, 0xF5),
        ThemeMode::Light => Color32::from_rgba_unmultiplied(255, 255, 255, 42),
    };
    painter.rect_stroke(
        box_rect.shrink(0.5),
        radius,
        Stroke::new((s * 0.032).max(0.75_f32), rim_color),
    );

    let fg = Color32::WHITE;
    let stroke = Stroke::new((s * 0.082).max(1.25_f32), fg);

    // Left page silhouette (open folio curving into center spine)
    let mut left_pts = Vec::with_capacity(16);
    left_pts.push(pt(0.21, 0.30));
    left_pts.push(pt(0.42, 0.30));
    sample_quad_bezier(
        pt(0.42, 0.30),
        pt(0.50, 0.30),
        pt(0.50, 0.39),
        5,
        &mut left_pts,
    );
    left_pts.push(pt(0.50, 0.72));
    sample_quad_bezier(
        pt(0.50, 0.72),
        pt(0.48, 0.65),
        pt(0.40, 0.65),
        5,
        &mut left_pts,
    );
    left_pts.push(pt(0.21, 0.65));
    painter.add(egui::Shape::Path(PathShape::closed_line(left_pts, stroke)));

    // Right page silhouette (mirror open folio)
    let mut right_pts = Vec::with_capacity(16);
    right_pts.push(pt(0.79, 0.30));
    right_pts.push(pt(0.58, 0.30));
    sample_quad_bezier(
        pt(0.58, 0.30),
        pt(0.50, 0.30),
        pt(0.50, 0.39),
        5,
        &mut right_pts,
    );
    right_pts.push(pt(0.50, 0.72));
    sample_quad_bezier(
        pt(0.50, 0.72),
        pt(0.52, 0.65),
        pt(0.60, 0.65),
        5,
        &mut right_pts,
    );
    right_pts.push(pt(0.79, 0.65));
    painter.add(egui::Shape::Path(PathShape::closed_line(right_pts, stroke)));

    // Subtle ruled stationery ink lines at larger mark sizes
    if s >= 24.0 {
        let rule_stroke = Stroke::new((s * 0.052).max(1.0_f32), fg);
        painter.line_segment([pt(0.28, 0.44), pt(0.42, 0.44)], rule_stroke);
        painter.line_segment([pt(0.28, 0.54), pt(0.40, 0.54)], rule_stroke);
        painter.line_segment([pt(0.58, 0.44), pt(0.72, 0.44)], rule_stroke);
    }

    // Subtle jade corner seal dot (top-right inside seal)
    let dot_r = (s * 0.068).max(1.25);
    painter.circle_filled(pt(0.79, 0.20), dot_r, jade_accent);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_tokens_match_stationery_palette() {
        let t = tokens(ThemeMode::Light);
        assert_eq!(t.canvas, Color32::from_rgb(0xF6, 0xF7, 0xF9));
        assert_eq!(t.panel, Color32::from_rgb(0xFF, 0xFF, 0xFF));
        assert_eq!(t.ink_primary, Color32::from_rgb(0x15, 0x19, 0x22));
        assert_eq!(t.ink_secondary, Color32::from_rgb(0x59, 0x62, 0x75));
        assert_eq!(t.ink_muted, Color32::from_rgb(0x8A, 0x94, 0xA6));
        assert_eq!(t.border, Color32::from_rgb(0xDD, 0xE2, 0xEC));
        assert_eq!(t.accent_cobalt, Color32::from_rgb(0x1E, 0x4E, 0xD8));
        assert_eq!(t.accent_cobalt_soft, Color32::from_rgb(0xEE, 0xF3, 0xFF));
        assert_eq!(t.accent_jade, Color32::from_rgb(0x0F, 0x76, 0x6E));
        assert_eq!(t.accent_jade_soft, Color32::from_rgb(0xEC, 0xFA, 0xF8));
        assert_eq!(t.danger, Color32::from_rgb(0xC6, 0x28, 0x28));
        assert_eq!(t.surface_hover, Color32::from_rgb(0xF0, 0xF3, 0xF8));
        assert_eq!(t.surface_pressed, Color32::from_rgb(0xE6, 0xEB, 0xF3));
        assert_eq!(t.cobalt_hover, Color32::from_rgb(0x1A, 0x43, 0xBC));
        assert_eq!(t.cobalt_pressed, Color32::from_rgb(0x15, 0x37, 0x9C));
        assert_eq!(t.jade_border, Color32::from_rgb(0xBF, 0xE8, 0xE2));
    }

    #[test]
    fn dark_tokens_match_obsidian_palette() {
        let t = tokens(ThemeMode::Dark);
        assert_eq!(t.canvas, Color32::from_rgb(0x12, 0x15, 0x1C));
        assert_eq!(t.panel, Color32::from_rgb(0x19, 0x1F, 0x2A));
        assert_eq!(t.ink_primary, Color32::from_rgb(0xED, 0xF1, 0xF7));
        assert_eq!(t.ink_secondary, Color32::from_rgb(0x9A, 0xA5, 0xB8));
        assert_eq!(t.ink_muted, Color32::from_rgb(0x6B, 0x76, 0x8B));
        assert_eq!(t.border, Color32::from_rgb(0x29, 0x32, 0x44));
        assert_eq!(t.accent_cobalt, Color32::from_rgb(0x60, 0x91, 0xF5));
        assert_eq!(t.accent_cobalt_soft, Color32::from_rgb(0x1D, 0x2A, 0x44));
        assert_eq!(t.accent_jade, Color32::from_rgb(0x2D, 0xD4, 0xBF));
        assert_eq!(t.accent_jade_soft, Color32::from_rgb(0x15, 0x30, 0x30));
        assert_eq!(t.danger, Color32::from_rgb(0xF8, 0x71, 0x71));
        assert_eq!(t.surface_hover, Color32::from_rgb(0x22, 0x2A, 0x39));
        assert_eq!(t.surface_pressed, Color32::from_rgb(0x2A, 0x34, 0x47));
        assert_eq!(t.cobalt_hover, Color32::from_rgb(0x74, 0xA0, 0xF8));
        assert_eq!(t.cobalt_pressed, Color32::from_rgb(0x4B, 0x7F, 0xE8));
        assert_eq!(t.jade_border, Color32::from_rgb(0x22, 0x4B, 0x4B));
    }

    #[test]
    fn apply_egui_theme_updates_visuals_and_clamps_font_size() {
        let ctx = Context::default();
        apply_egui_theme(&ctx, ThemeMode::Dark, 30);
        let style = ctx.style();
        assert_eq!(style.visuals.panel_fill, DARK_TOKENS.panel);
        assert_eq!(style.visuals.extreme_bg_color, DARK_TOKENS.canvas);
        assert_eq!(style.text_styles.get(&TextStyle::Body).unwrap().size, 22.0);
        assert!(style.spacing.scroll.floating);
        assert!((style.spacing.scroll.bar_width - 5.5).abs() < 0.01);

        apply_egui_theme(&ctx, ThemeMode::Light, 6);
        let style = ctx.style();
        assert_eq!(style.visuals.panel_fill, LIGHT_TOKENS.panel);
        assert_eq!(style.text_styles.get(&TextStyle::Body).unwrap().size, 11.0);
    }
}
