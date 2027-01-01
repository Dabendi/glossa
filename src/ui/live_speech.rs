//! Live English speech transcription & real-time auto-translation UI surfaces:
//! 1. Integrated Live Speech panel inside the Glossa popover (rolling bilingual feed + controls).
//! 2. Compact floating horizontal YouTube Subtitle Bar viewport (draggable, always-on-top).

use std::time::{Duration, Instant};

use egui::{
    Align, Align2, Color32, Context, CursorIcon, FontId, Frame, Label, Layout, Margin, Pos2, Rect,
    RichText, Rounding, ScrollArea, Sense, Stroke, Ui, Vec2, ViewportCommand,
};

use crate::models::{
    LiveAudioSource, LiveSpeechRuntimeState, SpeechEngineKind, ThemeMode, TranslationService,
};
use crate::ui::theme::{paint_glossa_mark, tokens, ThemeTokens};

const MAX_TRANSCRIPT_ENTRIES: usize = 60;
const COPY_FEEDBACK_DURATION: Duration = Duration::from_millis(1200);

/// A single transcribed English utterance paired with its real-time Chinese translation.
#[derive(Debug, Clone)]
pub struct LiveCaptionEntry {
    pub segment_id: u64,
    pub english: String,
    pub translation: String,
    pub translation_loading: bool,
    pub translation_error: Option<String>,
    pub engine_label: String,
    pub asr_elapsed_ms: u64,
    pub translate_elapsed_ms: u64,
    pub explain_expanded: bool,
    pub explain_loading: bool,
    pub explanation: String,
    pub explain_error: Option<String>,
    pub explain_elapsed_ms: u64,
}

/// Mutable presentation state for both the integrated Live panel and the Subtitle Bar overlay.
#[derive(Debug, Clone, Default)]
pub struct LiveSpeechUiState {
    pub panel_active: bool,
    pub subtitle_bar_open: bool,
    pub runtime_state: LiveSpeechRuntimeState,
    pub status_message: String,
    pub audio_level: f32,
    pub download_progress: Option<(SpeechEngineKind, u64, u64)>,
    pub entries: Vec<LiveCaptionEntry>,
    pub interim_segment_id: Option<u64>,
    pub interim_english: String,
    pub interim_translation: String,
    pub copied_until: Option<Instant>,
    pub copied_key: String,
}

impl LiveSpeechUiState {
    pub fn is_active_session(&self) -> bool {
        matches!(
            self.runtime_state,
            LiveSpeechRuntimeState::Downloading
                | LiveSpeechRuntimeState::LoadingModel
                | LiveSpeechRuntimeState::Listening
        )
    }

    pub fn set_status(&mut self, state: LiveSpeechRuntimeState, message: impl Into<String>) {
        self.runtime_state = state;
        self.status_message = message.into();
        if state != LiveSpeechRuntimeState::Downloading {
            self.download_progress = None;
        }
        if state == LiveSpeechRuntimeState::Stopped || state == LiveSpeechRuntimeState::Error {
            self.audio_level = 0.0;
        }
    }

    pub fn set_interim(&mut self, segment_id: u64, english: String) {
        if self.interim_segment_id != Some(segment_id) {
            self.interim_translation.clear();
        }
        self.interim_segment_id = Some(segment_id);
        self.interim_english = english;
    }

    pub fn set_interim_translation(&mut self, segment_id: u64, _english: &str, translation: String) {
        if self.interim_segment_id == Some(segment_id) && !translation.trim().is_empty() {
            self.interim_translation = translation;
        }
    }

    pub fn push_final(&mut self, segment_id: u64, english: String, asr_elapsed_ms: u64) {
        if self.interim_segment_id == Some(segment_id) {
            self.interim_segment_id = None;
            self.interim_english.clear();
            self.interim_translation.clear();
        }

        if let Some(existing) = self
            .entries
            .iter_mut()
            .rev()
            .find(|e| e.segment_id == segment_id)
        {
            existing.english = english;
            existing.asr_elapsed_ms = asr_elapsed_ms;
            existing.translation_loading = true;
            existing.translation.clear();
            existing.translation_error = None;
            existing.explain_expanded = false;
            existing.explain_loading = false;
            existing.explanation.clear();
            existing.explain_error = None;
            existing.explain_elapsed_ms = 0;
            return;
        }

        self.entries.push(LiveCaptionEntry {
            segment_id,
            english,
            translation: String::new(),
            translation_loading: true,
            translation_error: None,
            engine_label: String::new(),
            asr_elapsed_ms,
            translate_elapsed_ms: 0,
            explain_expanded: false,
            explain_loading: false,
            explanation: String::new(),
            explain_error: None,
            explain_elapsed_ms: 0,
        });
        while self.entries.len() > MAX_TRANSCRIPT_ENTRIES {
            self.entries.remove(0);
        }
    }

    pub fn append_translation_chunk(&mut self, segment_id: u64, chunk: &str) {
        if chunk.is_empty() {
            return;
        }
        if let Some(entry) = self
            .entries
            .iter_mut()
            .rev()
            .find(|e| e.segment_id == segment_id)
        {
            entry.translation_loading = true;
            entry.translation.push_str(chunk);
        }
    }

    pub fn finish_translation(
        &mut self,
        segment_id: u64,
        translation: String,
        engine_label: String,
        error: Option<String>,
        elapsed_ms: u64,
    ) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .rev()
            .find(|e| e.segment_id == segment_id)
        {
            entry.translation_loading = false;
            entry.engine_label = engine_label;
            entry.translate_elapsed_ms = elapsed_ms;
            if let Some(err) = error {
                entry.translation_error = Some(err);
            } else {
                entry.translation_error = None;
                if !translation.is_empty() {
                    entry.translation = translation;
                }
            }
        }
    }

    pub fn clear_transcript(&mut self) {
        self.entries.clear();
        self.interim_segment_id = None;
        self.interim_english.clear();
        self.interim_translation.clear();
    }

    pub fn remove_segment(&mut self, segment_id: u64) {
        self.entries.retain(|e| e.segment_id != segment_id);
        if self.interim_segment_id == Some(segment_id) {
            self.interim_segment_id = None;
            self.interim_english.clear();
            self.interim_translation.clear();
        }
    }

    pub fn start_explain(&mut self, segment_id: u64) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .rev()
            .find(|e| e.segment_id == segment_id)
        {
            entry.explain_expanded = true;
            entry.explain_loading = true;
            entry.explanation.clear();
            entry.explain_error = None;
            entry.explain_elapsed_ms = 0;
        }
    }

    pub fn toggle_explain_collapsed(&mut self, segment_id: u64) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .rev()
            .find(|e| e.segment_id == segment_id)
        {
            entry.explain_expanded = !entry.explain_expanded;
        }
    }

    pub fn append_explain_chunk(&mut self, segment_id: u64, chunk: &str) {
        if chunk.is_empty() {
            return;
        }
        if let Some(entry) = self
            .entries
            .iter_mut()
            .rev()
            .find(|e| e.segment_id == segment_id)
        {
            entry.explain_loading = true;
            entry.explanation.push_str(chunk);
        }
    }

    pub fn finish_explain(
        &mut self,
        segment_id: u64,
        explanation: String,
        error: Option<String>,
        elapsed_ms: u64,
    ) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .rev()
            .find(|e| e.segment_id == segment_id)
        {
            entry.explain_loading = false;
            entry.explain_elapsed_ms = elapsed_ms;
            if let Some(err) = error {
                entry.explain_error = Some(err);
                entry.explain_expanded = true;
            } else {
                entry.explain_error = None;
                if !explanation.is_empty() {
                    entry.explanation = explanation;
                }
            }
        }
    }

    pub fn is_explain_loading(&self, segment_id: u64) -> bool {
        self.entries
            .iter()
            .rev()
            .find(|e| e.segment_id == segment_id)
            .is_some_and(|e| e.explain_loading)
    }

    pub fn has_completed_explain(&self, segment_id: u64) -> bool {
        self.entries
            .iter()
            .rev()
            .find(|e| e.segment_id == segment_id)
            .is_some_and(|e| !e.explain_loading && e.explain_error.is_none() && !e.explanation.is_empty())
    }

    pub fn expand_explain(&mut self, segment_id: u64) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .rev()
            .find(|e| e.segment_id == segment_id)
        {
            entry.explain_expanded = true;
        }
    }

    pub fn cancel_in_flight_requests(&mut self) {
        for entry in &mut self.entries {
            if entry.translation_loading {
                entry.translation_loading = false;
                if entry.translation.is_empty() {
                    entry.translation_error = None;
                }
            }
            if entry.explain_loading {
                entry.explain_loading = false;
                entry.explanation.clear();
                entry.explain_error = None;
                entry.explain_expanded = false;
            }
        }
    }

    pub fn any_explain_loading(&self) -> bool {
        self.entries.iter().any(|e| e.explain_loading)
    }

    pub fn format_all_bilingual(&self) -> String {
        let mut lines = Vec::with_capacity(self.entries.len() * 2);
        for e in &self.entries {
            if !e.english.is_empty() {
                lines.push(e.english.clone());
            }
            if !e.translation.is_empty() {
                lines.push(e.translation.clone());
            }
        }
        lines.join("\n")
    }

    fn mark_copied(&mut self, key: &str) {
        self.copied_key = key.to_owned();
        self.copied_until = Some(Instant::now() + COPY_FEEDBACK_DURATION);
    }

    fn is_copied(&self, key: &str) -> bool {
        if self.copied_key != key {
            return false;
        }
        self.copied_until.is_some_and(|u| Instant::now() < u)
    }

    fn tick_copy_feedback(&mut self, ctx: &Context) {
        if let Some(until) = self.copied_until {
            let now = Instant::now();
            if now < until {
                ctx.request_repaint_after(until.saturating_duration_since(now));
            } else {
                self.copied_until = None;
                self.copied_key.clear();
            }
        }
    }
}

/// User actions emitted by `render_live_panel` and `render_subtitle_bar`.
#[derive(Debug, Clone)]
pub enum LiveSpeechAction {
    StartListening,
    StopListening,
    ToggleSource,
    CycleTranslator,
    OpenSubtitleBar,
    ExpandToPopover,
    CloseSubtitleBar,
    ClearTranscript,
    CopyText(String),
    LookupInGlossa(String),
    ExplainSegment {
        segment_id: u64,
        english: String,
        translation: String,
    },
    ExplainLatestFromSubtitleBar {
        segment_id: u64,
        english: String,
        translation: String,
    },
    OpenSettings,
    StartDragSubtitleBar,
}

/// Render the integrated Live Speech control bar and rolling bilingual transcript feed inside
/// the Glossa popover.
#[allow(clippy::too_many_arguments)]
pub fn render_live_panel(
    ctx: &Context,
    ui: &mut Ui,
    state: &mut LiveSpeechUiState,
    theme: ThemeMode,
    font_size: u32,
    source: LiveAudioSource,
    engine: SpeechEngineKind,
    translator: TranslationService,
    model_ready: bool,
) -> Vec<LiveSpeechAction> {
    let mut actions = Vec::new();
    let t = tokens(theme);
    let base_px = font_size.clamp(11, 22) as f32;
    state.tick_copy_feedback(ctx);

    let is_busy = state.is_active_session();

    // 1. Compact Live Control Bar
    Frame::none()
        .fill(t.card_elevated)
        .inner_margin(Margin::symmetric(14.0, 9.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 7.0);

            // Top row: Start/Stop + Live level meter + Subtitle Bar popout + Clear/Copy
            ui.horizontal(|ui| {
                if is_busy {
                    if stop_pill_button(ui, &t)
                        .on_hover_text("Stop listening and unload speech model from RAM")
                        .clicked()
                    {
                        actions.push(LiveSpeechAction::StopListening);
                    }
                } else {
                    let start_lbl = if engine.is_local() && !model_ready {
                        "Download & Listen"
                    } else {
                        "Start Listening"
                    };
                    if start_pill_button(ui, start_lbl, theme, &t)
                        .on_hover_text("Start real-time English transcription and translation")
                        .clicked()
                    {
                        actions.push(LiveSpeechAction::StartListening);
                    }
                }

                paint_audio_meter(ctx, ui, state.audio_level, state.runtime_state, &t);

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;

                    if live_chip_button(ui, "Subtitle Bar", false, t.accent_cobalt, t.accent_cobalt_soft, t.cobalt_border, &t)
                        .on_hover_text("Switch to compact floating horizontal YouTube subtitle bar")
                        .clicked()
                    {
                        actions.push(LiveSpeechAction::OpenSubtitleBar);
                    }

                    if !state.entries.is_empty() {
                        if subtle_mini_button(ui, "Clear", false, &t)
                            .on_hover_text("Clear live transcript")
                            .clicked()
                        {
                            actions.push(LiveSpeechAction::ClearTranscript);
                        }
                        let copied_all = state.is_copied("live_all");
                        let copy_lbl = if copied_all { "Copied ✓" } else { "Copy All" };
                        if subtle_mini_button(ui, copy_lbl, copied_all, &t)
                            .on_hover_text("Copy entire bilingual transcript")
                            .clicked()
                        {
                            let all = state.format_all_bilingual();
                            if !all.is_empty() {
                                state.mark_copied("live_all");
                                actions.push(LiveSpeechAction::CopyText(all));
                            }
                        }
                    }
                });
            });

            // Second row: Source chip + Translator chip + Engine label
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);

                let src_label = format!("Audio: {}", source.short_label());
                if live_chip_button(
                    ui,
                    &src_label,
                    source == LiveAudioSource::SystemAudio,
                    t.accent_jade,
                    t.accent_jade_soft,
                    t.jade_border,
                    &t,
                )
                .on_hover_text("Click to toggle between System Audio (YouTube/Desktop) and Microphone")
                .clicked()
                {
                    actions.push(LiveSpeechAction::ToggleSource);
                }

                let tr_label = format!("Translate: {}", translator.short_label());
                if live_chip_button(
                    ui,
                    &tr_label,
                    true,
                    t.accent_cobalt,
                    t.accent_cobalt_soft,
                    t.cobalt_border,
                    &t,
                )
                .on_hover_text("Click to cycle Live Speech translation engine (DeepSeek / Youdao / Google / Bing / MyMemory)")
                .clicked()
                {
                    actions.push(LiveSpeechAction::CycleTranslator);
                }

                Frame::none()
                    .fill(t.canvas)
                    .stroke(Stroke::new(1.0_f32, t.border_subtle))
                    .rounding(Rounding::same(5.5))
                    .inner_margin(Margin::symmetric(6.5, 2.0))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!("ASR: {}", engine.short_label()))
                                .size(10.5)
                                .color(t.ink_muted),
                        );
                    });
            });
        });

    paint_hairline(ui, t.border_subtle);

    // 2. Status / Download Progress / Error Banner
    if state.runtime_state == LiveSpeechRuntimeState::Downloading {
        render_download_banner(ctx, ui, state, &t);
        paint_hairline(ui, t.border_subtle);
    } else if state.runtime_state == LiveSpeechRuntimeState::LoadingModel {
        Frame::none()
            .fill(t.accent_cobalt_soft)
            .inner_margin(Margin::symmetric(14.0, 9.0))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    paint_pulsing_dots(ctx, ui, t.accent_cobalt);
                    let msg = if state.status_message.is_empty() {
                        "Loading local speech model…".to_owned()
                    } else {
                        state.status_message.clone()
                    };
                    ui.label(RichText::new(msg).size(12.0).color(t.accent_cobalt));
                });
            });
        paint_hairline(ui, t.border_subtle);
    } else if state.runtime_state == LiveSpeechRuntimeState::Error && !state.status_message.is_empty()
    {
        Frame::none()
            .inner_margin(Margin::symmetric(14.0, 9.0))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                Frame::none()
                    .fill(t.danger_soft)
                    .stroke(Stroke::new(1.0_f32, t.danger_border))
                    .rounding(Rounding::same(7.0))
                    .inner_margin(Margin::symmetric(10.0, 8.0))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(&state.status_message)
                                    .size((base_px - 1.5).max(11.0))
                                    .color(t.danger),
                            );
                            if subtle_mini_button(ui, "Settings", false, &t).clicked() {
                                actions.push(LiveSpeechAction::OpenSettings);
                            }
                        });
                    });
            });
        paint_hairline(ui, t.border_subtle);
    }

    // 3. Rolling Bilingual Transcript Feed
    let avail_h = ui.available_height().max(120.0);
    ScrollArea::vertical()
        .id_salt("glossa_live_speech_feed")
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(0.0, 0.0);

            let has_interim = !state.interim_english.trim().is_empty();
            if state.entries.is_empty() && !has_interim {
                render_live_empty_state(ui, state.runtime_state, source, engine, model_ready, base_px, avail_h, &t);
                return;
            }

            let entry_count = state.entries.len();
            let mut copy_clicked: Option<(String, String)> = None;
            let mut lookup_clicked: Option<String> = None;
            let mut explain_clicked: Option<(u64, String, String)> = None;
            let mut toggle_collapse_id: Option<u64> = None;
            let mut hide_explain_id: Option<u64> = None;

            for idx in 0..entry_count {
                if idx > 0 {
                    paint_hairline(ui, t.border_subtle);
                }
                let seg_id = state.entries[idx].segment_id;
                let copy_key = format!("seg_{seg_id}");
                let is_copied = state.is_copied(&copy_key);
                let exp_copy_key = format!("exp_{seg_id}");
                let exp_is_copied = state.is_copied(&exp_copy_key);
                let entry = &state.entries[idx];

                let band_resp = Frame::none()
                    .inner_margin(Margin {
                        left: 22.0,
                        right: 14.0,
                        top: 10.0,
                        bottom: 10.0,
                    })
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 5.0);

                        // English line + subtle action controls
                        ui.horizontal(|ui| {
                            ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                                ui.spacing_mut().item_spacing.x = 3.0;
                                let copy_lbl = if is_copied { "Copied ✓" } else { "Copy" };
                                if subtle_mini_button(ui, copy_lbl, is_copied, &t)
                                    .on_hover_text("Copy English & Chinese pair")
                                    .clicked()
                                {
                                    let payload = if entry.translation.is_empty() {
                                        entry.english.clone()
                                    } else {
                                        format!("{}\n{}", entry.english, entry.translation)
                                    };
                                    copy_clicked = Some((copy_key.clone(), payload));
                                }
                                if subtle_mini_button(ui, "Lookup", false, &t)
                                    .on_hover_text("Inspect sentence in Glossa dictionary & AI view")
                                    .clicked()
                                {
                                    lookup_clicked = Some(entry.english.clone());
                                }
                                if explain_mini_button(
                                    ui,
                                    "Explain",
                                    entry.explain_expanded || entry.explain_loading,
                                    &t,
                                )
                                .on_hover_text(
                                    "Ask DeepSeek to explain this sentence, idioms, and grammar",
                                )
                                .clicked()
                                {
                                    if entry.explain_loading
                                        || (!entry.explanation.is_empty()
                                            && entry.explain_error.is_none())
                                    {
                                        toggle_collapse_id = Some(seg_id);
                                    } else {
                                        let final_tr = if !entry.translation_loading
                                            && entry.translation_error.is_none()
                                        {
                                            entry.translation.clone()
                                        } else {
                                            String::new()
                                        };
                                        explain_clicked =
                                            Some((seg_id, entry.english.clone(), final_tr));
                                    }
                                }

                                ui.with_layout(Layout::left_to_right(Align::TOP), |ui| {
                                    ui.add(
                                        Label::new(
                                            RichText::new(&entry.english)
                                                .size((base_px - 1.0).max(11.5))
                                                .color(t.ink_secondary),
                                        )
                                        .wrap()
                                        .selectable(true),
                                    );
                                });
                            });
                        });

                        // Real-time Chinese translation line
                        if entry.translation_loading && entry.translation.is_empty() {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                paint_pulsing_dots(ctx, ui, t.accent_cobalt);
                                ui.label(
                                    RichText::new("Translating…")
                                        .size((base_px - 1.5).max(11.0))
                                        .color(t.ink_muted),
                                );
                            });
                        } else if let Some(ref err) = entry.translation_error {
                            ui.label(
                                RichText::new(err)
                                    .size((base_px - 1.5).max(11.0))
                                    .color(t.danger),
                            );
                        } else if !entry.translation.is_empty() {
                            ui.add(
                                Label::new(
                                    RichText::new(&entry.translation)
                                        .size(base_px + 0.5)
                                        .color(t.ink_primary),
                                )
                                .wrap()
                                .selectable(true),
                            );
                        }

                        // Compact timing pill when finalized
                        if !entry.translation_loading
                            && entry.translation_error.is_none()
                            && !entry.engine_label.is_empty()
                        {
                            let meta = if entry.translate_elapsed_ms > 0 {
                                format!(
                                    "{} · ASR {} ms · {} ms",
                                    entry.engine_label,
                                    entry.asr_elapsed_ms,
                                    entry.translate_elapsed_ms
                                )
                            } else {
                                format!("{} · ASR {} ms", entry.engine_label, entry.asr_elapsed_ms)
                            };
                            ui.label(
                                RichText::new(meta)
                                    .font(FontId::monospace(10.0))
                                    .color(t.ink_muted),
                            );
                        }

                        // Inset DeepSeek Explain callout card
                        if entry.explain_expanded {
                            ui.add_space(3.0);
                            Frame::none()
                                .fill(t.card_elevated)
                                .stroke(Stroke::new(1.0_f32, t.cobalt_border))
                                .rounding(Rounding::same(7.0))
                                .inner_margin(Margin::symmetric(10.0, 8.0))
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 5.0);

                                    // Top mini-row inside the callout
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new("DeepSeek Explain")
                                                .size(11.0)
                                                .strong()
                                                .color(t.accent_cobalt),
                                        );
                                        if !entry.explain_loading
                                            && entry.explain_error.is_none()
                                            && entry.explain_elapsed_ms > 0
                                        {
                                            ui.label(
                                                RichText::new(format!(
                                                    "{} ms",
                                                    entry.explain_elapsed_ms
                                                ))
                                                .font(FontId::monospace(10.0))
                                                .color(t.ink_muted),
                                            );
                                        }
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                ui.spacing_mut().item_spacing.x = 3.0;
                                                if subtle_mini_button(ui, "Hide", false, &t)
                                                    .on_hover_text("Collapse explanation")
                                                    .clicked()
                                                {
                                                    hide_explain_id = Some(seg_id);
                                                }
                                                if !entry.explanation.is_empty() {
                                                    let exp_copy_lbl = if exp_is_copied {
                                                        "Copied ✓"
                                                    } else {
                                                        "Copy"
                                                    };
                                                    if subtle_mini_button(
                                                        ui,
                                                        exp_copy_lbl,
                                                        exp_is_copied,
                                                        &t,
                                                    )
                                                    .on_hover_text("Copy DeepSeek explanation")
                                                    .clicked()
                                                    {
                                                        copy_clicked = Some((
                                                            exp_copy_key.clone(),
                                                            entry.explanation.clone(),
                                                        ));
                                                    }
                                                }
                                                if !entry.explain_loading
                                                    && (entry.explain_error.is_some()
                                                        || entry.explanation.is_empty())
                                                    && subtle_mini_button(ui, "Retry", false, &t)
                                                        .on_hover_text("Retry DeepSeek explanation")
                                                        .clicked()
                                                {
                                                    let final_tr = if !entry.translation_loading
                                                        && entry.translation_error.is_none()
                                                    {
                                                        entry.translation.clone()
                                                    } else {
                                                        String::new()
                                                    };
                                                    explain_clicked = Some((
                                                        seg_id,
                                                        entry.english.clone(),
                                                        final_tr,
                                                    ));
                                                }
                                            },
                                        );
                                    });

                                    // Callout body
                                    if entry.explain_loading && entry.explanation.is_empty() {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            paint_pulsing_dots(ctx, ui, t.accent_cobalt);
                                            ui.label(
                                                RichText::new("DeepSeek is explaining…")
                                                    .size((base_px - 1.5).max(11.0))
                                                    .color(t.ink_muted),
                                            );
                                        });
                                    } else if let Some(ref err) = entry.explain_error {
                                        ui.add(
                                            Label::new(
                                                RichText::new(err)
                                                    .size((base_px - 1.5).max(11.0))
                                                    .color(t.danger),
                                            )
                                            .wrap()
                                            .selectable(true),
                                        );
                                    } else if !entry.explanation.is_empty() {
                                        ui.add(
                                            Label::new(
                                                RichText::new(&entry.explanation)
                                                    .size((base_px - 0.5).max(12.0))
                                                    .color(t.ink_primary),
                                            )
                                            .wrap()
                                            .selectable(true),
                                        );
                                        if entry.explain_loading {
                                            ui.horizontal(|ui| {
                                                paint_pulsing_dots(ctx, ui, t.accent_cobalt);
                                            });
                                        }
                                    } else {
                                        ui.label(
                                            RichText::new("No explanation returned.")
                                                .size((base_px - 1.5).max(11.0))
                                                .color(t.ink_muted),
                                        );
                                    }
                                });
                        }
                    });

                paint_left_bar(ui, band_resp.response.rect, t.accent_jade);
            }

            if let Some((key, payload)) = copy_clicked {
                state.mark_copied(&key);
                actions.push(LiveSpeechAction::CopyText(payload));
            }
            if let Some(en_text) = lookup_clicked {
                actions.push(LiveSpeechAction::LookupInGlossa(en_text));
            }
            if let Some(seg_id) = toggle_collapse_id {
                state.toggle_explain_collapsed(seg_id);
            }
            if let Some(seg_id) = hide_explain_id {
                if let Some(entry) = state
                    .entries
                    .iter_mut()
                    .rev()
                    .find(|e| e.segment_id == seg_id)
                {
                    entry.explain_expanded = false;
                }
            }
            if let Some((segment_id, english, translation)) = explain_clicked {
                actions.push(LiveSpeechAction::ExplainSegment {
                    segment_id,
                    english,
                    translation,
                });
            }

            // Live in-progress utterance preview card
            if has_interim {
                if !state.entries.is_empty() {
                    paint_hairline(ui, t.border_subtle);
                }
                let band_resp = Frame::none()
                    .fill(t.accent_cobalt_soft)
                    .inner_margin(Margin {
                        left: 22.0,
                        right: 14.0,
                        top: 10.0,
                        bottom: 10.0,
                    })
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 5.0);

                        ui.horizontal(|ui| {
                            paint_pulsing_dots(ctx, ui, t.accent_cobalt);
                            ui.label(
                                RichText::new("LIVE")
                                    .size(10.0)
                                    .strong()
                                    .color(t.accent_cobalt),
                            );
                        });

                        ui.add(
                            Label::new(
                                RichText::new(&state.interim_english)
                                    .size((base_px - 0.5).max(11.5))
                                    .color(t.ink_secondary),
                            )
                            .wrap(),
                        );

                        if !state.interim_translation.is_empty() {
                            ui.add(
                                Label::new(
                                    RichText::new(&state.interim_translation)
                                        .size(base_px + 0.5)
                                        .color(t.ink_primary),
                                )
                                .wrap(),
                            );
                        }
                    });
                paint_left_bar(ui, band_resp.response.rect, t.accent_cobalt);
            }
        });

    actions
}

/// Render the sleek, frameless, always-on-top horizontal YouTube Subtitle Bar.
#[allow(clippy::too_many_arguments)]
pub fn render_subtitle_bar(
    ctx: &Context,
    ui: &mut Ui,
    state: &mut LiveSpeechUiState,
    theme: ThemeMode,
    font_size: u32,
    source: LiveAudioSource,
    translator: TranslationService,
) -> Vec<LiveSpeechAction> {
    let mut actions = Vec::new();
    let t = tokens(theme);
    let base_px = font_size.clamp(12, 22) as f32;
    let is_busy = state.is_active_session();

    let bar_fill = match theme {
        ThemeMode::Dark => Color32::from_rgba_unmultiplied(0x14, 0x19, 0x23, 240),
        ThemeMode::Light => Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 244),
    };
    let bar_border = match theme {
        ThemeMode::Dark => Color32::from_rgba_unmultiplied(0x3B, 0x48, 0x61, 235),
        ThemeMode::Light => t.border,
    };

    let frame_resp = Frame::none()
        .fill(bar_fill)
        .stroke(Stroke::new(1.0_f32, bar_border))
        .rounding(Rounding::same(12.0))
        .inner_margin(Margin::same(0.0))
        .show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            ui.spacing_mut().item_spacing = Vec2::ZERO;

            // Compact 28px draggable micro-header
            let header_w = ui.available_width().max(240.0);
            let (header_rect, header_bg_resp) =
                ui.allocate_exact_size(Vec2::new(header_w, 28.0), Sense::drag());

            let inner = Rect::from_min_max(
                Pos2::new(header_rect.left() + 12.0, header_rect.top()),
                Pos2::new(header_rect.right() - 8.0, header_rect.bottom()),
            );
            let mut h_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(inner)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            h_ui.spacing_mut().item_spacing = Vec2::new(6.0, 0.0);

            let (mark_rect, mark_resp) = h_ui.allocate_exact_size(Vec2::splat(15.0), Sense::drag());
            paint_glossa_mark(h_ui.painter(), mark_rect, theme);

            paint_audio_meter(ctx, &mut h_ui, state.audio_level, state.runtime_state, &t);

            let status_txt = match state.runtime_state {
                LiveSpeechRuntimeState::Listening => {
                    format!("Live · {}", source.short_label())
                }
                LiveSpeechRuntimeState::Downloading => {
                    if let Some((_, dl, tot)) = state.download_progress {
                        let pct = if tot > 0 { (dl * 100 / tot).min(100) } else { 0 };
                        format!("Downloading model {pct}%…")
                    } else {
                        "Downloading model…".to_owned()
                    }
                }
                LiveSpeechRuntimeState::LoadingModel => "Loading model…".to_owned(),
                LiveSpeechRuntimeState::Error => "Speech error".to_owned(),
                LiveSpeechRuntimeState::Stopped => "Paused".to_owned(),
            };
            let status_resp = h_ui.add(
                Label::new(RichText::new(status_txt).size(11.0).color(t.ink_muted))
                    .sense(Sense::drag()),
            );

            // Right-aligned mini controls
            let mut over_btn = false;
            h_ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;

                let close_r = subtle_mini_button(ui, "✕", false, &t)
                    .on_hover_text("Close Subtitle Bar & unload model");
                over_btn |= close_r.hovered() || close_r.is_pointer_button_down_on();
                if close_r.clicked() {
                    actions.push(LiveSpeechAction::CloseSubtitleBar);
                }

                let expand_r = subtle_mini_button(ui, "Full View", false, &t)
                    .on_hover_text("Open full Glossa transcript view");
                over_btn |= expand_r.hovered() || expand_r.is_pointer_button_down_on();
                if expand_r.clicked() {
                    actions.push(LiveSpeechAction::ExpandToPopover);
                }

                if let Some(last) = state.entries.last() {
                    let showing_interim = !state.interim_english.trim().is_empty();
                    let btn_lbl = if showing_interim { "Explain Prev" } else { "Explain" };
                    let tip = if showing_interim {
                        "Open full view & ask DeepSeek to explain the previous completed sentence"
                    } else {
                        "Open full view & ask DeepSeek to explain this sentence"
                    };
                    let explain_r = explain_mini_button(
                        ui,
                        btn_lbl,
                        last.explain_expanded || last.explain_loading,
                        &t,
                    )
                    .on_hover_text(tip);
                    over_btn |= explain_r.hovered() || explain_r.is_pointer_button_down_on();
                    if explain_r.clicked() {
                        let final_tr = if !last.translation_loading && last.translation_error.is_none()
                        {
                            last.translation.clone()
                        } else {
                            String::new()
                        };
                        actions.push(LiveSpeechAction::ExplainLatestFromSubtitleBar {
                            segment_id: last.segment_id,
                            english: last.english.clone(),
                            translation: final_tr,
                        });
                    }
                }

                let tr_r = subtle_mini_button(ui, translator.short_label(), false, &t)
                    .on_hover_text("Click to switch live translation engine");
                over_btn |= tr_r.hovered() || tr_r.is_pointer_button_down_on();
                if tr_r.clicked() {
                    actions.push(LiveSpeechAction::CycleTranslator);
                }

                let toggle_lbl = if is_busy { "Stop" } else { "Listen" };
                let toggle_r = subtle_mini_button(ui, toggle_lbl, is_busy, &t)
                    .on_hover_text(if is_busy {
                        "Stop listening and free model RAM"
                    } else {
                        "Start listening"
                    });
                over_btn |= toggle_r.hovered() || toggle_r.is_pointer_button_down_on();
                if toggle_r.clicked() {
                    if is_busy {
                        actions.push(LiveSpeechAction::StopListening);
                    } else {
                        actions.push(LiveSpeechAction::StartListening);
                    }
                }
            });

            let pointer_moving = ui.input(|i| i.pointer.is_moving());
            let wants_drag = !over_btn
                && (header_bg_resp.drag_started()
                    || mark_resp.drag_started()
                    || status_resp.drag_started()
                    || ((header_bg_resp.is_pointer_button_down_on()
                        || mark_resp.is_pointer_button_down_on()
                        || status_resp.is_pointer_button_down_on())
                        && pointer_moving));
            if !over_btn
                && (header_bg_resp.hovered() || mark_resp.hovered() || status_resp.hovered())
            {
                ui.ctx().set_cursor_icon(CursorIcon::Grab);
            }
            if wants_drag {
                actions.push(LiveSpeechAction::StartDragSubtitleBar);
            }

            paint_hairline(ui, t.border_subtle);

            // Subtitle display area: latest English line + crisp Chinese translation below it
            Frame::none()
                .inner_margin(Margin::symmetric(16.0, 10.0))
                .show(ui, |ui| {
                    ui.set_min_size(ui.available_size());
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 5.0);

                    if state.runtime_state == LiveSpeechRuntimeState::Error
                        && !state.status_message.is_empty()
                    {
                        ui.label(
                            RichText::new(&state.status_message)
                                .size((base_px - 1.0).max(12.0))
                                .color(t.danger),
                        );
                        return;
                    }

                    let (en_line, zh_line, is_translating) =
                        if !state.interim_english.trim().is_empty() {
                            let fallback_zh = if !state.interim_translation.is_empty() {
                                state.interim_translation.clone()
                            } else {
                                state
                                    .entries
                                    .last()
                                    .map(|e| e.translation.clone())
                                    .unwrap_or_default()
                            };
                            (state.interim_english.clone(), fallback_zh, false)
                        } else if let Some(last) = state.entries.last() {
                            let zh = if let Some(ref err) = last.translation_error {
                                err.clone()
                            } else {
                                last.translation.clone()
                            };
                            (last.english.clone(), zh, last.translation_loading && last.translation.is_empty())
                        } else {
                            (String::new(), String::new(), false)
                        };

                    if en_line.is_empty() {
                        let placeholder = match state.runtime_state {
                            LiveSpeechRuntimeState::Listening => {
                                "Listening for English speech… Play a YouTube video to see live translation here."
                            }
                            LiveSpeechRuntimeState::Downloading => {
                                "Downloading Moonshine English speech model (one-time)…"
                            }
                            LiveSpeechRuntimeState::LoadingModel => {
                                "Loading Moonshine English speech model…"
                            }
                            _ => "Paused — click Listen to resume real-time captions.",
                        };
                        ui.vertical_centered(|ui| {
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new(placeholder)
                                    .size((base_px - 1.0).max(12.0))
                                    .color(t.ink_muted),
                            );
                        });
                    } else {
                        ui.vertical_centered(|ui| {
                            ui.add(
                                Label::new(
                                    RichText::new(&en_line)
                                        .size((base_px - 1.0).max(12.0))
                                        .color(t.ink_secondary),
                                )
                                .wrap(),
                            );
                            if is_translating {
                                ui.horizontal(|ui| {
                                    paint_pulsing_dots(ctx, ui, t.accent_cobalt);
                                });
                            } else if !zh_line.is_empty() {
                                ui.add(
                                    Label::new(
                                        RichText::new(&zh_line)
                                            .size((base_px + 2.5).min(24.0))
                                            .strong()
                                            .color(t.ink_primary),
                                    )
                                    .wrap(),
                                );
                            }
                        });
                    }
                });
        });

    handle_subtitle_bar_resize(ctx, frame_resp.response.rect);

    actions
}

fn handle_subtitle_bar_resize(ctx: &Context, rect: Rect) {
    const EDGE: f32 = 6.0;
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
        return;
    };
    if !rect.expand(2.0).contains(pos) {
        return;
    }
    let left = (pos.x - rect.left()).abs() <= EDGE;
    let right = (rect.right() - pos.x).abs() <= EDGE;
    let bottom = (rect.bottom() - pos.y).abs() <= EDGE;

    let (dir, cursor) = match (left, right, bottom) {
        (true, false, true) => (egui::ResizeDirection::SouthWest, CursorIcon::ResizeNeSw),
        (false, true, true) => (egui::ResizeDirection::SouthEast, CursorIcon::ResizeNwSe),
        (true, false, false) => (egui::ResizeDirection::West, CursorIcon::ResizeHorizontal),
        (false, true, false) => (egui::ResizeDirection::East, CursorIcon::ResizeHorizontal),
        (false, false, true) => (egui::ResizeDirection::South, CursorIcon::ResizeVertical),
        _ => return,
    };
    ctx.set_cursor_icon(cursor);
    if ctx.input(|i| i.pointer.primary_pressed()) {
        ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
    }
}

fn render_download_banner(ctx: &Context, ui: &mut Ui, state: &LiveSpeechUiState, t: &ThemeTokens) {
    let (pct, detail) = if let Some((eng, dl, tot)) = state.download_progress {
        let ratio = if tot > 0 {
            (dl as f32 / tot as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let dl_mb = dl as f64 / (1024.0 * 1024.0);
        let tot_mb = tot as f64 / (1024.0 * 1024.0);
        (
            ratio,
            format!(
                "Downloading {} · {:.1} / {:.1} MB ({:.0}%)",
                eng.short_label(),
                dl_mb,
                tot_mb,
                ratio * 100.0
            ),
        )
    } else {
        (0.0, "Preparing one-time model download…".to_owned())
    };

    ctx.request_repaint_after(Duration::from_millis(120));

    Frame::none()
        .fill(t.accent_cobalt_soft)
        .inner_margin(Margin::symmetric(14.0, 9.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.label(RichText::new(detail).size(11.5).color(t.accent_cobalt));

            let bar_w = ui.available_width().max(80.0);
            let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(bar_w, 5.0), Sense::hover());
            ui.painter()
                .rect_filled(bar_rect, Rounding::same(2.5), t.cobalt_border);
            let fill_w = (bar_rect.width() * pct).max(4.0).min(bar_rect.width());
            let fill_rect = Rect::from_min_size(bar_rect.min, Vec2::new(fill_w, bar_rect.height()));
            ui.painter()
                .rect_filled(fill_rect, Rounding::same(2.5), t.accent_cobalt);
        });
}

#[allow(clippy::too_many_arguments)]
fn render_live_empty_state(
    ui: &mut Ui,
    runtime_state: LiveSpeechRuntimeState,
    source: LiveAudioSource,
    engine: SpeechEngineKind,
    model_ready: bool,
    base_px: f32,
    avail_h: f32,
    t: &ThemeTokens,
) {
    let top_pad = ((avail_h - 90.0) * 0.42).clamp(24.0, 120.0);
    Frame::none()
        .inner_margin(Margin {
            left: 20.0,
            right: 20.0,
            top: top_pad,
            bottom: 24.0,
        })
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.vertical_centered(|ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                let headline = match runtime_state {
                    LiveSpeechRuntimeState::Listening => format!(
                        "Listening to {}…",
                        source.display_name()
                    ),
                    LiveSpeechRuntimeState::Downloading => {
                        "Downloading local English speech model…".to_owned()
                    }
                    LiveSpeechRuntimeState::LoadingModel => {
                        "Loading local English speech model…".to_owned()
                    }
                    _ => "Live English Speech Translator".to_owned(),
                };
                ui.label(
                    RichText::new(headline)
                        .size((base_px - 0.5).max(12.5))
                        .strong()
                        .color(t.ink_primary),
                );
                let sub = if runtime_state == LiveSpeechRuntimeState::Listening {
                    "Play any English YouTube video or audio — live transcription and Chinese translation will appear here."
                } else if engine.is_local() && !model_ready {
                    "Click Download & Listen above for a one-time free model download. Model unloads from RAM whenever stopped."
                } else {
                    "Click Start Listening to capture YouTube audio in real time. Stopping unloads the speech model to keep RAM low."
                };
                ui.label(
                    RichText::new(sub)
                        .size((base_px - 2.0).max(11.0))
                        .color(t.ink_muted),
                );
                ui.label(
                    RichText::new("English speech only (Chinese audio is automatically ignored).")
                        .size((base_px - 2.5).max(10.5))
                        .color(t.ink_muted),
                );
            });
        });
}

fn paint_audio_meter(
    ctx: &Context,
    ui: &mut Ui,
    level: f32,
    state: LiveSpeechRuntimeState,
    t: &ThemeTokens,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(28.0, 18.0), Sense::hover());
    let active = state == LiveSpeechRuntimeState::Listening;
    if active {
        ctx.request_repaint_after(Duration::from_millis(80));
    }

    let weights = [0.55_f32, 0.90, 1.0, 0.80, 0.45];
    let time = ctx.input(|i| i.time) as f32;
    let bar_w = 3.0;
    let gap = 2.6;
    let start_x = rect.left() + 2.0;

    for (i, &w) in weights.iter().enumerate() {
        let shimmer = if active && level > 0.02 {
            0.82 + 0.18 * (time * 9.0 + i as f32 * 1.4).sin()
        } else {
            1.0
        };
        let norm = if active {
            (level * w * shimmer).clamp(0.14, 1.0)
        } else {
            0.14
        };
        let h = (rect.height() - 4.0) * norm;
        let x = start_x + (i as f32) * (bar_w + gap);
        let r = Rect::from_center_size(Pos2::new(x + bar_w * 0.5, rect.center().y), Vec2::new(bar_w, h));
        let col = if active && level > 0.04 {
            t.accent_jade
        } else if active {
            t.accent_cobalt
        } else {
            t.border
        };
        ui.painter().rect_filled(r, Rounding::same(1.5), col);
    }
}

fn paint_pulsing_dots(ctx: &Context, ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(24.0, 14.0), Sense::hover());
    let time = ctx.input(|i| i.time);
    ctx.request_repaint_after(Duration::from_millis(40));

    for i in 0..3 {
        let phase = (time * 5.0 - (i as f64) * 0.65).sin() as f32;
        let norm = (phase * 0.5 + 0.5).clamp(0.0, 1.0);
        let alpha = (85.0 + norm * 170.0).round() as u8;
        let radius = 1.9 + norm * 0.8;
        let center = Pos2::new(rect.left() + 4.0 + (i as f32) * 7.8, rect.center().y);
        ui.painter().circle_filled(
            center,
            radius,
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha),
        );
    }
}

fn paint_hairline(ui: &mut Ui, color: Color32) {
    let width = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
    ui.painter().rect_filled(rect, Rounding::ZERO, color);
}

fn paint_left_bar(ui: &mut Ui, rect: Rect, color: Color32) {
    let top = rect.top() + 10.0;
    let bottom = (rect.bottom() - 10.0).max(top + 14.0);
    let bar = Rect::from_min_max(
        Pos2::new(rect.left() + 13.0, top),
        Pos2::new(rect.left() + 15.5, bottom),
    );
    ui.painter().rect_filled(bar, Rounding::same(1.25), color);
}

fn start_pill_button(
    ui: &mut Ui,
    label: &str,
    theme: ThemeMode,
    t: &ThemeTokens,
) -> egui::Response {
    let font = FontId::proportional(11.5);
    let fg = match theme {
        ThemeMode::Light => Color32::WHITE,
        ThemeMode::Dark => Color32::from_rgb(0x0D, 0x13, 0x1F),
    };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font.clone(), fg);
    let size = Vec2::new(galley.size().x + 20.0, 24.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let bg = if resp.is_pointer_button_down_on() {
        t.cobalt_pressed
    } else if resp.hovered() {
        t.cobalt_hover
    } else {
        t.accent_cobalt
    };
    ui.painter().rect_filled(rect, Rounding::same(6.5), bg);
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, label, font, fg);
    resp
}

fn stop_pill_button(ui: &mut Ui, t: &ThemeTokens) -> egui::Response {
    let label = "Stop";
    let font = FontId::proportional(11.5);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), t.danger);
    let size = Vec2::new(galley.size().x + 26.0, 24.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    let bg = if resp.is_pointer_button_down_on() {
        t.surface_pressed
    } else {
        t.danger_soft
    };
    let border = if resp.hovered() {
        t.danger
    } else {
        t.danger_border
    };
    ui.painter().rect_filled(rect, Rounding::same(6.5), bg);
    ui.painter()
        .rect_stroke(rect, Rounding::same(6.5), Stroke::new(1.0_f32, border));

    let sq = Rect::from_center_size(Pos2::new(rect.left() + 10.5, rect.center().y), Vec2::splat(6.5));
    ui.painter().rect_filled(sq, Rounding::same(1.5), t.danger);
    ui.painter().text(
        Pos2::new(rect.left() + 18.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        t.danger,
    );
    resp
}

#[allow(clippy::too_many_arguments)]
fn live_chip_button(
    ui: &mut Ui,
    label: &str,
    active: bool,
    accent: Color32,
    accent_soft: Color32,
    accent_border: Color32,
    t: &ThemeTokens,
) -> egui::Response {
    let font = FontId::proportional(11.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), t.ink_primary);
    let size = Vec2::new(galley.size().x + 16.0, 22.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    let (bg, border, fg) = if active {
        if resp.hovered() {
            (accent_soft, accent, accent)
        } else {
            (accent_soft, accent_border, accent)
        }
    } else if resp.hovered() {
        (t.surface_hover, t.ink_muted, t.ink_primary)
    } else {
        (t.canvas, t.border, t.ink_secondary)
    };

    ui.painter().rect_filled(rect, Rounding::same(6.0), bg);
    ui.painter()
        .rect_stroke(rect, Rounding::same(6.0), Stroke::new(1.0_f32, border));
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, label, font, fg);
    resp
}

fn subtle_mini_button(
    ui: &mut Ui,
    label: &str,
    highlighted: bool,
    t: &ThemeTokens,
) -> egui::Response {
    let font = FontId::proportional(11.0);
    let base_fg = if highlighted {
        t.accent_jade
    } else {
        t.ink_muted
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), base_fg);
    let size = Vec2::new(galley.size().x + 12.0, 20.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    let (bg, fg) = if highlighted {
        (t.accent_jade_soft, t.accent_jade)
    } else if resp.is_pointer_button_down_on() {
        (t.surface_pressed, t.ink_primary)
    } else if resp.hovered() {
        (t.surface_hover, t.ink_primary)
    } else {
        (Color32::TRANSPARENT, base_fg)
    };

    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, Rounding::same(5.0), bg);
    }
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, label, font, fg);
    resp
}

fn explain_mini_button(
    ui: &mut Ui,
    label: &str,
    active: bool,
    t: &ThemeTokens,
) -> egui::Response {
    let font = FontId::proportional(11.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), t.accent_cobalt);
    let size = Vec2::new(galley.size().x + 14.0, 20.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    let (bg, border, fg) = if active {
        if resp.is_pointer_button_down_on() || resp.hovered() {
            (t.accent_cobalt_soft, t.accent_cobalt, t.accent_cobalt)
        } else {
            (t.accent_cobalt_soft, t.cobalt_border, t.accent_cobalt)
        }
    } else if resp.is_pointer_button_down_on() {
        (t.accent_cobalt_soft, t.accent_cobalt, t.accent_cobalt)
    } else if resp.hovered() {
        (t.accent_cobalt_soft, t.cobalt_border, t.accent_cobalt)
    } else {
        (t.canvas, t.border_subtle, t.accent_cobalt)
    };

    ui.painter().rect_filled(rect, Rounding::same(5.0), bg);
    ui.painter()
        .rect_stroke(rect, Rounding::same(5.0), Stroke::new(1.0_f32, border));
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, label, font, fg);
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_ui_state_tracks_interim_final_and_streaming_translation() {
        let mut st = LiveSpeechUiState::default();
        st.set_interim(1, "Hello everyone".to_owned());
        st.set_interim_translation(1, "Hello everyone", "大家好".to_owned());
        assert_eq!(st.interim_english, "Hello everyone");
        assert_eq!(st.interim_translation, "大家好");

        st.push_final(1, "Hello everyone, welcome back.".to_owned(), 110);
        assert!(st.interim_english.is_empty());
        assert_eq!(st.entries.len(), 1);
        assert!(st.entries[0].translation_loading);

        st.append_translation_chunk(1, "大家好，");
        st.append_translation_chunk(1, "欢迎回来。");
        st.finish_translation(
            1,
            "大家好，欢迎回来。".to_owned(),
            "DeepSeek".to_owned(),
            None,
            320,
        );
        assert!(!st.entries[0].translation_loading);
        assert_eq!(st.entries[0].translation, "大家好，欢迎回来。");
        assert!(st.format_all_bilingual().contains("欢迎回来"));
    }

    #[test]
    fn remove_segment_drops_matching_entry_and_interim_only() {
        let mut st = LiveSpeechUiState::default();
        st.push_final(1, "Keep this sentence.".to_owned(), 90);
        st.push_final(2, "Drop this sentence.".to_owned(), 105);
        st.set_interim(3, "Active interim".to_owned());
        st.set_interim_translation(3, "Active interim", "正在识别".to_owned());

        // Removing finalized segment 2 leaves segment 1 and unrelated interim 3 intact.
        st.remove_segment(2);
        assert_eq!(st.entries.len(), 1);
        assert_eq!(st.entries[0].segment_id, 1);
        assert_eq!(st.interim_segment_id, Some(3));
        assert_eq!(st.interim_english, "Active interim");
        assert_eq!(st.interim_translation, "正在识别");

        // Removing segment 3 clears matching interim without affecting segment 1.
        st.remove_segment(3);
        assert_eq!(st.entries.len(), 1);
        assert_eq!(st.entries[0].segment_id, 1);
        assert_eq!(st.interim_segment_id, None);
        assert!(st.interim_english.is_empty());
        assert!(st.interim_translation.is_empty());

        // Removing a segment present in both entries and interim clears both cleanly.
        st.push_final(4, "Duplicate segment".to_owned(), 80);
        st.set_interim(4, "Duplicate interim".to_owned());
        st.set_interim_translation(4, "Duplicate interim", "临时译文".to_owned());
        st.remove_segment(4);
        assert_eq!(st.entries.len(), 1);
        assert_eq!(st.entries[0].segment_id, 1);
        assert_eq!(st.interim_segment_id, None);
        assert!(st.interim_english.is_empty());
        assert!(st.interim_translation.is_empty());
    }

    #[test]
    fn explain_lifecycle_streaming_finish_toggle_and_loading_flag() {
        let mut st = LiveSpeechUiState::default();
        st.push_final(10, "Break a leg tonight.".to_owned(), 120);
        assert!(!st.any_explain_loading());
        assert!(!st.entries[0].explain_expanded);
        assert!(!st.entries[0].explain_loading);
        assert!(st.entries[0].explanation.is_empty());
        assert!(st.entries[0].explain_error.is_none());
        assert_eq!(st.entries[0].explain_elapsed_ms, 0);

        st.start_explain(10);
        assert!(st.any_explain_loading());
        assert!(st.entries[0].explain_expanded);
        assert!(st.entries[0].explain_loading);

        st.append_explain_chunk(10, "");
        st.append_explain_chunk(10, "习语解析：");
        st.append_explain_chunk(10, "祝你演出顺利。");
        assert!(st.any_explain_loading());
        assert_eq!(st.entries[0].explanation, "习语解析：祝你演出顺利。");

        st.finish_explain(
            10,
            "习语解析：break a leg 表示祝你好运。".to_owned(),
            None,
            415,
        );
        assert!(!st.any_explain_loading());
        assert!(!st.entries[0].explain_loading);
        assert!(st.entries[0].explain_expanded);
        assert!(st.entries[0].explain_error.is_none());
        assert_eq!(st.entries[0].explain_elapsed_ms, 415);
        assert_eq!(
            st.entries[0].explanation,
            "习语解析：break a leg 表示祝你好运。"
        );

        st.toggle_explain_collapsed(10);
        assert!(!st.entries[0].explain_expanded);
        st.toggle_explain_collapsed(10);
        assert!(st.entries[0].explain_expanded);

        // Error path clears previous explanation on restart and records error cleanly.
        st.start_explain(10);
        assert!(st.any_explain_loading());
        assert!(st.entries[0].explanation.is_empty());
        st.finish_explain(
            10,
            String::new(),
            Some("DeepSeek API key not configured".to_owned()),
            12,
        );
        assert!(!st.any_explain_loading());
        assert!(st.entries[0].explain_expanded);
        assert_eq!(
            st.entries[0].explain_error.as_deref(),
            Some("DeepSeek API key not configured")
        );
        assert_eq!(st.entries[0].explain_elapsed_ms, 12);

        // Updating an existing segment resets its explain state.
        st.push_final(10, "Updated English utterance.".to_owned(), 95);
        assert!(!st.entries[0].explain_expanded);
        assert!(!st.entries[0].explain_loading);
        assert!(st.entries[0].explanation.is_empty());
        assert!(st.entries[0].explain_error.is_none());
        assert_eq!(st.entries[0].explain_elapsed_ms, 0);

        // Cancelling in-flight explain clears partial stream so it is never treated as completed.
        st.start_explain(10);
        st.append_explain_chunk(10, "partial");
        assert!(st.is_explain_loading(10));
        assert!(!st.has_completed_explain(10));
        st.cancel_in_flight_requests();
        assert!(!st.is_explain_loading(10));
        assert!(!st.has_completed_explain(10));
        assert!(st.entries[0].explanation.is_empty());
        assert!(!st.entries[0].explain_expanded);
    }
}
