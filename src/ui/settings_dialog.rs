//! Clean, compact Modern Japanese-Swiss Stationery Settings dialog for Glossa.

use egui::{
    Align, Align2, Color32, ComboBox, CursorIcon, DragValue, FontId, Frame, Key, Layout, Margin,
    Pos2, Rect, RichText, Rounding, ScrollArea, Sense, Stroke, TextEdit, Ui, Vec2,
};

use crate::models::{
    AppConfig, LiveAudioSource, SpeechEngineKind, ThemeMode, TranslationService,
};
use crate::speech::model_manager::inspect_local_model;
use crate::ui::theme::{paint_glossa_mark, tokens, ThemeTokens};

/// Mutable draft state for the Settings sheet.
#[derive(Debug, Clone)]
pub struct SettingsDialogState {
    pub open: bool,
    pub draft: AppConfig,
    show_ds_key: bool,
    show_yd_secret: bool,
    show_stt_key: bool,
    pub model_download_progress: Option<(SpeechEngineKind, u64, u64)>,
    pub model_status_note: Option<String>,
}

impl Default for SettingsDialogState {
    fn default() -> Self {
        Self::new()
    }
}

impl SettingsDialogState {
    /// Create a closed settings dialog initialized with default configuration.
    pub fn new() -> Self {
        Self {
            open: false,
            draft: AppConfig::default(),
            show_ds_key: false,
            show_yd_secret: false,
            show_stt_key: false,
            model_download_progress: None,
            model_status_note: None,
        }
    }

    /// Open the settings sheet populated from `cfg`.
    pub fn open_with(&mut self, cfg: &AppConfig) {
        let mut draft = cfg.clone();
        if draft.deepseek_base_url.trim().is_empty() {
            draft.deepseek_base_url = "https://api.deepseek.com".to_owned();
        }
        if draft.deepseek_model.trim().is_empty() {
            draft.deepseek_model = "deepseek-chat".to_owned();
        }
        if draft.hotkey_display.trim().is_empty() {
            draft.hotkey_display = "Ctrl+Alt+D".to_owned();
        }
        if draft.screenshot_hotkey_display.trim().is_empty() {
            draft.screenshot_hotkey_display = "Ctrl+Alt+S".to_owned();
        }
        if draft.live_speech_hotkey_display.trim().is_empty() {
            draft.live_speech_hotkey_display = "Ctrl+Alt+L".to_owned();
        }
        if draft.stt_base_url.trim().is_empty() {
            draft.stt_base_url = "https://api.groq.com/openai/v1".to_owned();
        }
        if draft.stt_model.trim().is_empty() {
            draft.stt_model = "whisper-large-v3-turbo".to_owned();
        }
        draft.hover_dwell_ms = draft.hover_dwell_ms.clamp(50, 600);
        draft.font_size = draft.font_size.clamp(11, 22);

        self.draft = draft;
        self.show_ds_key = false;
        self.show_yd_secret = false;
        self.show_stt_key = false;
        self.model_status_note = None;
        self.open = true;
    }
}

/// Actions emitted by `render_settings_dialog`.
#[derive(Debug, Clone)]
pub enum SettingsAction {
    Save(AppConfig),
    Cancel,
    DownloadLocalModel(SpeechEngineKind),
    DeleteLocalModel(SpeechEngineKind),
}

/// Render the Settings sheet (DeepSeek, Youdao Dictionary, Behavior & Appearance, Save/Cancel).
pub fn render_settings_dialog(
    ui: &mut Ui,
    state: &mut SettingsDialogState,
    theme: ThemeMode,
) -> Option<SettingsAction> {
    if !state.open {
        return None;
    }

    if ui.ctx().input(|i| i.key_pressed(Key::Escape)) {
        state.open = false;
        return Some(SettingsAction::Cancel);
    }

    let t = tokens(theme);
    let mut action = None;

    Frame::none()
        .fill(t.canvas)
        .inner_margin(Margin::same(14.0))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 10.0);

            // Compact sheet title header
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (mark_rect, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                paint_glossa_mark(ui.painter(), mark_rect, theme);
                ui.label(
                    RichText::new("Settings")
                        .size(14.0)
                        .strong()
                        .color(t.ink_primary),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new("Translation & Preferences")
                            .size(11.0)
                            .color(t.ink_muted),
                    );
                });
            });

            // Scrollable main stationery card
            let scroll_max_h = (ui.available_height() - 42.0).max(200.0);
            ScrollArea::vertical()
                .id_salt("glossa_settings_scroll")
                .auto_shrink([false, true])
                .max_height(scroll_max_h)
                .show(ui, |ui| {
                    let card_resp = Frame::none()
                        .fill(t.panel)
                        .stroke(Stroke::new(1.0_f32, t.border))
                        .rounding(Rounding::same(11.0))
                        .inner_margin(Margin::same(0.0))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing = Vec2::ZERO;

                            render_behavior_section(ui, state, &t);
                            paint_hairline(ui, t.border_subtle);
                            if let Some(live_act) = render_live_speech_section(ui, state, &t) {
                                action = Some(live_act);
                            }
                            paint_hairline(ui, t.border_subtle);
                            render_free_services_section(ui, state, &t);
                            paint_hairline(ui, t.border_subtle);
                            render_deepseek_section(ui, state, &t);
                            paint_hairline(ui, t.border_subtle);
                            render_youdao_section(ui, state, &t);
                        });

                    if theme == ThemeMode::Dark && t.panel_highlight != Color32::TRANSPARENT {
                        let r = card_resp.response.rect;
                        if r.width() > 24.0 {
                            ui.painter().line_segment(
                                [
                                    Pos2::new(r.left() + 11.0, r.top() + 1.0),
                                    Pos2::new(r.right() - 11.0, r.top() + 1.0),
                                ],
                                Stroke::new(1.0_f32, t.panel_highlight),
                            );
                        }
                    }
                });

            // Footer action bar (strictly inside ui.horizontal)
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;

                    if primary_button(ui, "Save changes", theme, &t).clicked() {
                        let sanitized = sanitize_draft(&state.draft);
                        state.draft = sanitized.clone();
                        state.open = false;
                        action = Some(SettingsAction::Save(sanitized));
                    }

                    if secondary_button(ui, "Cancel", &t).clicked() {
                        state.open = false;
                        action = Some(SettingsAction::Cancel);
                    }
                });
            });
        });

    action
}

fn sanitize_draft(draft: &AppConfig) -> AppConfig {
    let mut cfg = draft.clone();
    cfg.deepseek_api_key = cfg.deepseek_api_key.trim().to_owned();
    cfg.deepseek_base_url = {
        let s = cfg.deepseek_base_url.trim();
        if s.is_empty() {
            "https://api.deepseek.com".to_owned()
        } else {
            s.to_owned()
        }
    };
    cfg.deepseek_model = {
        let s = cfg.deepseek_model.trim();
        if s.is_empty() {
            "deepseek-chat".to_owned()
        } else {
            s.to_owned()
        }
    };
    cfg.youdao_app_key = cfg.youdao_app_key.trim().to_owned();
    cfg.youdao_app_secret = cfg.youdao_app_secret.trim().to_owned();
    cfg.stt_api_key = cfg.stt_api_key.trim().to_owned();
    cfg.stt_base_url = {
        let s = cfg.stt_base_url.trim();
        if s.is_empty() {
            "https://api.groq.com/openai/v1".to_owned()
        } else {
            s.to_owned()
        }
    };
    cfg.stt_model = {
        let s = cfg.stt_model.trim();
        if s.is_empty() {
            "whisper-large-v3-turbo".to_owned()
        } else {
            s.to_owned()
        }
    };
    cfg.hover_dwell_ms = cfg.hover_dwell_ms.clamp(50, 600);
    cfg.font_size = cfg.font_size.clamp(11, 22);
    cfg
}

fn render_live_speech_section(
    ui: &mut Ui,
    state: &mut SettingsDialogState,
    t: &ThemeTokens,
) -> Option<SettingsAction> {
    let mut emitted = None;
    let resp = Frame::none()
        .inner_margin(Margin {
            left: 24.0,
            right: 14.0,
            top: 12.0,
            bottom: 12.0,
        })
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 7.0);

            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Live Speech (YouTube / Real-Time Audio)")
                        .size(13.0)
                        .strong()
                        .color(t.ink_primary),
                );
                service_kind_badge(
                    ui,
                    "Opt-in",
                    t.accent_jade,
                    t.accent_jade_soft,
                    t.jade_border,
                );
            });

            ui.checkbox(
                &mut state.draft.enable_live_speech,
                "Enable live English speech transcription & auto-translation",
            );

            ui.label(
                RichText::new(
                    "Off by default — uses 0 MB RAM and 0% CPU until enabled. Local speech weights load only while listening and unload immediately when stopped.",
                )
                .size(10.5)
                .color(t.ink_muted),
            );

            if !state.draft.enable_live_speech {
                return;
            }

            ui.checkbox(
                &mut state.draft.live_speech_auto_listen,
                "Auto-start listening when opening Glossa",
            )
            .on_hover_text(
                "When enabled, opening Glossa starts capturing YouTube / desktop English audio right away (stopping or closing Glossa unloads the model).",
            );

            ui.checkbox(
                &mut state.draft.live_speech_subtitle_bar,
                "Use compact floating Subtitle Bar layout by default",
            )
            .on_hover_text(
                "Opens a slim horizontal bilingual subtitle overlay you can dock over YouTube instead of the full Glossa popover.",
            );

            // Audio source selector
            ui.horizontal(|ui| {
                field_label(ui, "Audio source", t);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ComboBox::from_id_salt("glossa_settings_live_source")
                        .width(215.0)
                        .selected_text(state.draft.live_speech_source.display_name())
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut state.draft.live_speech_source,
                                LiveAudioSource::SystemAudio,
                                LiveAudioSource::SystemAudio.display_name(),
                            );
                            ui.selectable_value(
                                &mut state.draft.live_speech_source,
                                LiveAudioSource::Microphone,
                                LiveAudioSource::Microphone.display_name(),
                            );
                        });
                });
            });

            // Live translator engine selector
            ui.horizontal(|ui| {
                field_label(ui, "Auto-translator", t);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ComboBox::from_id_salt("glossa_settings_live_translator")
                        .width(215.0)
                        .selected_text(state.draft.live_speech_translator.display_name())
                        .show_ui(ui, |ui| {
                            for svc in TranslationService::ALL {
                                ui.selectable_value(
                                    &mut state.draft.live_speech_translator,
                                    svc,
                                    svc.display_name(),
                                );
                            }
                        });
                });
            });

            // Speech-to-text ASR backend selector
            ui.horizontal(|ui| {
                field_label(ui, "Speech engine", t);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ComboBox::from_id_salt("glossa_settings_live_asr_engine")
                        .width(215.0)
                        .selected_text(state.draft.live_speech_engine.display_name())
                        .show_ui(ui, |ui| {
                            for eng in SpeechEngineKind::ALL {
                                ui.selectable_value(
                                    &mut state.draft.live_speech_engine,
                                    eng,
                                    eng.display_name(),
                                );
                            }
                        });
                });
            });

            if state.draft.live_speech_engine.is_local() {
                let eng = state.draft.live_speech_engine;
                let info = inspect_local_model(eng);
                let is_ready = info.as_ref().is_some_and(|i| i.is_ready);
                let size_mb = info
                    .as_ref()
                    .map(|i| {
                        if i.bytes_on_disk > 0 {
                            (i.bytes_on_disk as f64) / (1024.0 * 1024.0)
                        } else {
                            i.approx_size_mb as f64
                        }
                    })
                    .unwrap_or(108.0);

                let downloading_this = state
                    .model_download_progress
                    .filter(|(e, _, _)| *e == eng);

                Frame::none()
                    .fill(t.canvas)
                    .stroke(Stroke::new(1.0_f32, t.border_subtle))
                    .rounding(Rounding::same(8.0))
                    .inner_margin(Margin::symmetric(10.0, 8.0))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 5.0);

                        if let Some((_, dl, tot)) = downloading_this {
                            let pct = if tot > 0 {
                                ((dl as f64 / tot as f64) * 100.0).clamp(0.0, 100.0)
                            } else {
                                0.0
                            };
                            ui.label(
                                RichText::new(format!(
                                    "Downloading {}… {:.1} / {:.1} MB ({:.0}%)",
                                    eng.short_label(),
                                    dl as f64 / (1024.0 * 1024.0),
                                    tot as f64 / (1024.0 * 1024.0),
                                    pct
                                ))
                                .size(11.0)
                                .color(t.accent_cobalt),
                            );
                        } else {
                            ui.horizontal(|ui| {
                                let status = if is_ready {
                                    format!("Model ready on disk ({:.0} MB)", size_mb)
                                } else {
                                    format!("Not downloaded yet (~{:.0} MB one-time)", size_mb)
                                };
                                let col = if is_ready { t.accent_jade } else { t.ink_secondary };
                                ui.label(RichText::new(status).size(11.0).color(col));

                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if is_ready {
                                        if secondary_button_sized(
                                            ui,
                                            "Delete",
                                            Vec2::new(64.0, 24.0),
                                            t,
                                        )
                                        .clicked()
                                        {
                                            emitted = Some(SettingsAction::DeleteLocalModel(eng));
                                        }
                                    } else if secondary_button_sized(
                                        ui,
                                        "Download",
                                        Vec2::new(78.0, 24.0),
                                        t,
                                    )
                                    .clicked()
                                    {
                                        emitted = Some(SettingsAction::DownloadLocalModel(eng));
                                    }
                                });
                            });
                        }

                        if let Some(ref note) = state.model_status_note {
                            ui.label(RichText::new(note).size(10.5).color(t.danger));
                        }
                    });
            } else {
                // Cloud OpenAI-compatible STT settings (Groq / OpenAI / custom server)
                field_label(ui, "STT API key (Groq / OpenAI)", t);
                ui.horizontal(|ui| {
                    let toggle_w = 56.0;
                    let edit_w = (ui.available_width() - toggle_w - 8.0).max(120.0);
                    ui.add_sized(
                        [edit_w, 27.0],
                        TextEdit::singleline(&mut state.draft.stt_api_key)
                            .password(!state.show_stt_key)
                            .hint_text("gsk_... or sk-..."),
                    );
                    let toggle_lbl = if state.show_stt_key { "Hide" } else { "Show" };
                    if secondary_button_sized(ui, toggle_lbl, Vec2::new(toggle_w, 27.0), t).clicked()
                    {
                        state.show_stt_key = !state.show_stt_key;
                    }
                });

                let avail = ui.available_width();
                let gap = 8.0;
                let url_w = ((avail - gap) * 0.58).max(120.0);
                let model_w = (avail - gap - url_w).max(90.0);
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 3.5;
                        field_label(ui, "STT Base URL", t);
                        ui.add_sized(
                            [url_w, 27.0],
                            TextEdit::singleline(&mut state.draft.stt_base_url)
                                .hint_text("https://api.groq.com/openai/v1"),
                        );
                    });
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 3.5;
                        field_label(ui, "STT Model", t);
                        ui.add_sized(
                            [model_w, 27.0],
                            TextEdit::singleline(&mut state.draft.stt_model)
                                .hint_text("whisper-large-v3-turbo"),
                        );
                    });
                });
            }
        });

    paint_section_accent_bar(ui, resp.response.rect, t.accent_jade);
    emitted
}

fn render_free_services_section(ui: &mut Ui, state: &mut SettingsDialogState, t: &ThemeTokens) {
    let resp = Frame::none()
        .inner_margin(Margin {
            left: 24.0,
            right: 14.0,
            top: 12.0,
            bottom: 12.0,
        })
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);

            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Free Translation Services")
                        .size(13.0)
                        .strong()
                        .color(t.ink_primary),
                );
                service_kind_badge(ui, "No API key", t.accent_google, t.accent_google_soft, t.google_border);
            });

            ui.label(
                RichText::new(
                    "Enable any combination of built-in free translators. You can also toggle services anytime in the popover.",
                )
                .size(11.0)
                .color(t.ink_muted),
            );

            render_free_service_toggle_row(
                ui,
                "Google Translate",
                "Fast neural translation via Google — preserves paragraphs.",
                &mut state.draft.enable_google,
                t.accent_google,
                t.accent_google_soft,
                t.google_border,
                t,
            );
            render_free_service_toggle_row(
                ui,
                "Bing Translator",
                "Microsoft Bing neural translation — works globally without a key.",
                &mut state.draft.enable_bing,
                t.accent_bing,
                t.accent_bing_soft,
                t.bing_border,
                t,
            );
            render_free_service_toggle_row(
                ui,
                "MyMemory",
                "Free public community & machine translation REST API.",
                &mut state.draft.enable_mymemory,
                t.accent_mymemory,
                t.accent_mymemory_soft,
                t.mymemory_border,
                t,
            );
        });

    paint_section_accent_bar(ui, resp.response.rect, t.accent_google);
}

#[allow(clippy::too_many_arguments)]
fn render_free_service_toggle_row(
    ui: &mut Ui,
    name: &str,
    description: &str,
    enabled: &mut bool,
    accent: Color32,
    accent_soft: Color32,
    accent_border: Color32,
    t: &ThemeTokens,
) {
    Frame::none()
        .fill(t.canvas)
        .stroke(Stroke::new(
            1.0_f32,
            if *enabled { accent_border } else { t.border_subtle },
        ))
        .rounding(Rounding::same(8.0))
        .inner_margin(Margin::symmetric(10.0, 7.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 3.0);

            ui.horizontal(|ui| {
                let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                if *enabled {
                    ui.painter().circle_filled(dot_rect.center(), 3.2, accent);
                } else {
                    ui.painter().circle_stroke(
                        dot_rect.center(),
                        3.0,
                        Stroke::new(1.2_f32, t.ink_muted),
                    );
                }
                ui.label(RichText::new(name).size(12.0).strong().color(t.ink_primary));
                service_kind_badge(ui, "Free", accent, accent_soft, accent_border);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.checkbox(enabled, "Enabled");
                });
            });

            ui.label(RichText::new(description).size(10.5).color(t.ink_muted));
        });
}

fn service_kind_badge(
    ui: &mut Ui,
    text: &str,
    fg: Color32,
    bg: Color32,
    border: Color32,
) {
    Frame::none()
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, border))
        .rounding(Rounding::same(4.5))
        .inner_margin(Margin::symmetric(5.5, 1.0))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(10.0).strong().color(fg));
        });
}

fn render_deepseek_section(ui: &mut Ui, state: &mut SettingsDialogState, t: &ThemeTokens) {
    let resp = Frame::none()
        .inner_margin(Margin {
            left: 24.0,
            right: 14.0,
            top: 12.0,
            bottom: 12.0,
        })
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);

            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("DeepSeek")
                        .size(13.0)
                        .strong()
                        .color(t.ink_primary),
                );
                service_kind_badge(
                    ui,
                    "API key",
                    t.accent_cobalt,
                    t.accent_cobalt_soft,
                    t.cobalt_border,
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.checkbox(&mut state.draft.enable_deepseek, "Enabled");
                });
            });

            ui.label(
                RichText::new("Powers streaming contextual translation with your DeepSeek API key.")
                    .size(11.0)
                    .color(t.ink_muted),
            );

            field_label(ui, "API key", t);
            ui.horizontal(|ui| {
                let toggle_w = 56.0;
                let edit_w = (ui.available_width() - toggle_w - 8.0).max(120.0);
                ui.add_sized(
                    [edit_w, 27.0],
                    TextEdit::singleline(&mut state.draft.deepseek_api_key)
                        .password(!state.show_ds_key)
                        .hint_text("sk-..."),
                );
                let toggle_lbl = if state.show_ds_key { "Hide" } else { "Show" };
                if secondary_button_sized(ui, toggle_lbl, Vec2::new(toggle_w, 27.0), t).clicked() {
                    state.show_ds_key = !state.show_ds_key;
                }
            });

            // Base URL & Model side-by-side
            let avail = ui.available_width();
            let gap = 8.0;
            let url_w = ((avail - gap) * 0.6).max(120.0);
            let model_w = (avail - gap - url_w).max(90.0);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.5;
                    field_label(ui, "Base URL", t);
                    ui.add_sized(
                        [url_w, 27.0],
                        TextEdit::singleline(&mut state.draft.deepseek_base_url)
                            .hint_text("https://api.deepseek.com"),
                    );
                });
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.5;
                    field_label(ui, "Model", t);
                    ui.add_sized(
                        [model_w, 27.0],
                        TextEdit::singleline(&mut state.draft.deepseek_model)
                            .hint_text("deepseek-chat"),
                    );
                });
            });
        });

    paint_section_accent_bar(ui, resp.response.rect, t.accent_cobalt);
}

fn render_youdao_section(ui: &mut Ui, state: &mut SettingsDialogState, t: &ThemeTokens) {
    let resp = Frame::none()
        .inner_margin(Margin {
            left: 24.0,
            right: 14.0,
            top: 12.0,
            bottom: 12.0,
        })
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);

            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Youdao Dictionary")
                        .size(13.0)
                        .strong()
                        .color(t.ink_primary),
                );
                service_kind_badge(ui, "Free", t.accent_jade, t.accent_jade_soft, t.jade_border);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.checkbox(&mut state.draft.enable_youdao, "Enabled");
                });
            });

            ui.label(
                RichText::new(
                    "Built-in dictionary works without keys. OpenAPI credentials below are optional.",
                )
                .size(11.0)
                .color(t.ink_muted),
            );

            field_label(ui, "OpenAPI app key (optional)", t);
            ui.add_sized(
                [ui.available_width(), 27.0],
                TextEdit::singleline(&mut state.draft.youdao_app_key).hint_text("Optional"),
            );

            field_label(ui, "OpenAPI app secret (optional)", t);
            ui.horizontal(|ui| {
                let toggle_w = 56.0;
                let edit_w = (ui.available_width() - toggle_w - 8.0).max(120.0);
                ui.add_sized(
                    [edit_w, 27.0],
                    TextEdit::singleline(&mut state.draft.youdao_app_secret)
                        .password(!state.show_yd_secret)
                        .hint_text("Optional"),
                );
                let toggle_lbl = if state.show_yd_secret { "Hide" } else { "Show" };
                if secondary_button_sized(ui, toggle_lbl, Vec2::new(toggle_w, 27.0), t).clicked() {
                    state.show_yd_secret = !state.show_yd_secret;
                }
            });
        });

    paint_section_accent_bar(ui, resp.response.rect, t.accent_jade);
}

fn render_behavior_section(ui: &mut Ui, state: &mut SettingsDialogState, t: &ThemeTokens) {
    let resp = Frame::none()
        .inner_margin(Margin {
            left: 24.0,
            right: 14.0,
            top: 12.0,
            bottom: 12.0,
        })
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);

            ui.label(
                RichText::new("Behavior & Appearance")
                    .size(13.0)
                    .strong()
                    .color(t.ink_primary),
            );

            // Hover icon checkbox + dwell ms
            ui.horizontal(|ui| {
                ui.checkbox(
                    &mut state.draft.enable_hover_icon,
                    "Hover icon on text selection",
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_enabled(
                        state.draft.enable_hover_icon,
                        DragValue::new(&mut state.draft.hover_dwell_ms)
                            .range(50..=600)
                            .speed(5)
                            .suffix(" ms"),
                    )
                    .on_hover_text("Hover dwell delay before opening translation");
                });
            });

            ui.checkbox(
                &mut state.draft.auto_translate_screenshot,
                "Auto-translate clipboard screenshots",
            )
            .on_hover_text(
                "Automatically OCR and translate screenshots copied to clipboard (e.g. Win+Shift+S, Snipaste) and on Ctrl+Alt+D",
            );

            ui.checkbox(&mut state.draft.pin_by_default, "Pin window by default")
                .on_hover_text(
                    "Keep the translation popover pinned by default so clicking outside does not dismiss it",
                );

            ui.checkbox(
                &mut state.draft.auto_start,
                "Launch Glossa when Windows starts",
            );

            // Font size selector (11..=22 px)
            ui.horizontal(|ui| {
                field_label(ui, "Reading font size", t);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add(
                        DragValue::new(&mut state.draft.font_size)
                            .range(11..=22)
                            .speed(0.2)
                            .suffix(" px"),
                    )
                    .on_hover_text("Base reading font size for translations (11–22 px)");
                });
            });

            // Theme selector (Porcelain Light / Obsidian Slate)
            ui.horizontal(|ui| {
                field_label(ui, "Color theme", t);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let current_name = match state.draft.theme {
                        ThemeMode::Light => "Porcelain Light",
                        ThemeMode::Dark => "Obsidian Slate",
                    };
                    ComboBox::from_id_salt("glossa_settings_theme_combo")
                        .width(148.0)
                        .selected_text(current_name)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut state.draft.theme,
                                ThemeMode::Light,
                                "Porcelain Light",
                            );
                            ui.selectable_value(
                                &mut state.draft.theme,
                                ThemeMode::Dark,
                                "Obsidian Slate",
                            );
                        });
                });
            });

            // Hotkey keycap badges
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                field_label(ui, "Translate", t);
                keycap_badge(ui, &state.draft.hotkey_display, t);
                ui.add_space(6.0);
                field_label(ui, "Screenshot", t);
                keycap_badge(ui, &state.draft.screenshot_hotkey_display, t);
                if state.draft.enable_live_speech {
                    ui.add_space(6.0);
                    field_label(ui, "Live Speech", t);
                    keycap_badge(ui, &state.draft.live_speech_hotkey_display, t);
                }
            });
        });

    paint_section_accent_bar(ui, resp.response.rect, t.border);
}

fn field_label(ui: &mut Ui, text: &str, t: &ThemeTokens) {
    ui.label(RichText::new(text).size(11.5).color(t.ink_secondary));
}

fn keycap_badge(ui: &mut Ui, text: &str, t: &ThemeTokens) {
    Frame::none()
        .fill(t.canvas)
        .stroke(Stroke::new(1.0_f32, t.border))
        .rounding(Rounding::same(5.0))
        .inner_margin(Margin::symmetric(7.0, 2.0))
        .show(ui, |ui| {
            ui.label(
                RichText::new(text)
                    .font(FontId::monospace(11.0))
                    .strong()
                    .color(t.ink_primary),
            );
        });
}

fn paint_hairline(ui: &mut Ui, color: Color32) {
    let width = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
    ui.painter().rect_filled(rect, Rounding::ZERO, color);
}

fn paint_section_accent_bar(ui: &mut Ui, section_rect: Rect, color: Color32) {
    let top = section_rect.top() + 12.0;
    let bottom = (section_rect.bottom() - 12.0).max(top + 20.0);
    let bar = Rect::from_min_max(
        Pos2::new(section_rect.left() + 12.0, top),
        Pos2::new(section_rect.left() + 14.5, bottom),
    );
    ui.painter().rect_filled(bar, Rounding::same(1.25), color);
}

fn secondary_button(ui: &mut Ui, label: &str, t: &ThemeTokens) -> egui::Response {
    let font = FontId::proportional(12.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, t.ink_primary);
    secondary_button_sized(ui, label, Vec2::new(galley.size().x + 26.0, 29.0), t)
}

fn secondary_button_sized(
    ui: &mut Ui,
    label: &str,
    size: Vec2,
    t: &ThemeTokens,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let bg = if resp.is_pointer_button_down_on() {
        t.surface_pressed
    } else if resp.hovered() {
        t.surface_hover
    } else {
        t.panel
    };
    let border = if resp.hovered() {
        t.ink_muted
    } else {
        t.border
    };
    ui.painter().rect_filled(rect, Rounding::same(7.0), bg);
    ui.painter()
        .rect_stroke(rect, Rounding::same(7.0), Stroke::new(1.0_f32, border));
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(12.0),
        t.ink_primary,
    );
    resp
}

fn primary_button(
    ui: &mut Ui,
    label: &str,
    theme: ThemeMode,
    t: &ThemeTokens,
) -> egui::Response {
    let font = FontId::proportional(12.0);
    let fg = match theme {
        ThemeMode::Light => Color32::WHITE,
        ThemeMode::Dark => Color32::from_rgb(0x0E, 0x13, 0x1D),
    };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font.clone(), fg);
    let size = Vec2::new(galley.size().x + 30.0, 29.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    let bg = if resp.is_pointer_button_down_on() {
        t.cobalt_pressed
    } else if resp.hovered() {
        t.cobalt_hover
    } else {
        t.accent_cobalt
    };

    ui.painter().rect_filled(rect, Rounding::same(7.0), bg);
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, label, font, fg);
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_dialog_open_with_clamps_and_sanitizes() {
        let mut cfg = AppConfig::default();
        assert!(!cfg.pin_by_default);
        cfg.hover_dwell_ms = 999;
        cfg.font_size = 5;
        cfg.pin_by_default = true;
        cfg.deepseek_base_url = "  ".to_owned();
        cfg.deepseek_model = "".to_owned();

        let mut dlg = SettingsDialogState::new();
        dlg.open_with(&cfg);
        assert!(dlg.open);
        assert_eq!(dlg.draft.hover_dwell_ms, 600);
        assert_eq!(dlg.draft.font_size, 11);
        assert!(dlg.draft.pin_by_default);
        assert_eq!(dlg.draft.deepseek_base_url, "https://api.deepseek.com");
        assert_eq!(dlg.draft.deepseek_model, "deepseek-chat");

        dlg.draft.deepseek_api_key = "  sk-test  ".to_owned();
        dlg.draft.youdao_app_key = " key ".to_owned();
        let cleaned = sanitize_draft(&dlg.draft);
        assert_eq!(cleaned.deepseek_api_key, "sk-test");
        assert_eq!(cleaned.youdao_app_key, "key");
        assert!(cleaned.pin_by_default);
    }
}
