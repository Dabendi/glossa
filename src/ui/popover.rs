//! Unified floating bilingual translation popover for DeepSeek and Youdao Dictionary.

use std::f32::consts::TAU;
use std::time::{Duration, Instant};

use egui::epaint::PathShape;
use egui::text::LayoutJob;
use egui::{
    Align, Align2, Color32, Context, CursorIcon, Event, FontId, Frame, Key, Label, Layout, Margin,
    Pos2, Rect, RichText, Rounding, ScrollArea, Sense, Stroke, TextEdit, TextFormat, Ui, Vec2,
    ViewportCommand,
};

use crate::lang::is_english_sentence_query;
use crate::models::{
    DeepSeekResult, EnabledServices, FreeServiceKind, LangCode, LanguagePair, LiveAudioSource,
    LiveSpeechRuntimeState, NaturalEnglishResult, NaturalEnglishVariant, SimpleTranslateResult,
    SpeechEngineKind, ThemeMode, TranslationService, YoudaoDictResult,
};
use crate::providers::deepseek::parse_natural_english_variants;
use crate::ui::live_speech::{render_live_panel, LiveSpeechAction, LiveSpeechUiState};
use crate::ui::theme::{paint_glossa_mark, tokens, ThemeTokens};

const COPY_FEEDBACK_DURATION: Duration = Duration::from_millis(1200);
const HEADER_HEIGHT: f32 = 40.0;
const MIN_AUTO_HEIGHT: f32 = 224.0;
const MAX_AUTO_HEIGHT: f32 = 680.0;
const BAND_BASE_PAD_V: f32 = 14.0;
const BAND_MAX_TOP_EXTRA: f32 = 24.0;
const SOURCE_BOX_MIN_MAX_HEIGHT: f32 = 116.0;

/// Header translation direction override cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LangOverrideMode {
    #[default]
    Auto,
    EnToZh,
    ZhToEn,
}

impl LangOverrideMode {
    /// Cycle `Auto -> EnToZh -> ZhToEn -> Auto`.
    pub fn cycle(self) -> Self {
        match self {
            LangOverrideMode::Auto => LangOverrideMode::EnToZh,
            LangOverrideMode::EnToZh => LangOverrideMode::ZhToEn,
            LangOverrideMode::ZhToEn => LangOverrideMode::Auto,
        }
    }

    /// Source language code override for this mode.
    pub fn source(self) -> LangCode {
        match self {
            LangOverrideMode::Auto => LangCode::Auto,
            LangOverrideMode::EnToZh => LangCode::En,
            LangOverrideMode::ZhToEn => LangCode::Zh,
        }
    }

    /// Target language code override for this mode.
    pub fn target(self) -> LangCode {
        match self {
            LangOverrideMode::Auto => LangCode::Auto,
            LangOverrideMode::EnToZh => LangCode::Zh,
            LangOverrideMode::ZhToEn => LangCode::En,
        }
    }

    /// Human-readable pill label for the header bar.
    pub fn label(self, active_pair: Option<LanguagePair>) -> String {
        match self {
            LangOverrideMode::Auto => {
                let effective = match active_pair {
                    Some(pair)
                        if pair.source != LangCode::Auto && pair.target != LangCode::Auto =>
                    {
                        pair
                    }
                    _ => LanguagePair::new(LangCode::En, LangCode::Zh),
                };
                format!("Auto ({})", effective.badge_label())
            }
            LangOverrideMode::EnToZh => "EN → 中文".to_owned(),
            LangOverrideMode::ZhToEn => "中文 → EN".to_owned(),
        }
    }

    /// Sleek stationery pill label (`Auto · EN → 中文`) rendered inside the header bar.
    fn pill_display_label(self, active_pair: Option<LanguagePair>) -> String {
        match self {
            LangOverrideMode::Auto => {
                let effective = match active_pair {
                    Some(pair)
                        if pair.source != LangCode::Auto && pair.target != LangCode::Auto =>
                    {
                        pair
                    }
                    _ => LanguagePair::new(LangCode::En, LangCode::Zh),
                };
                format!("Auto · {}", effective.badge_label())
            }
            LangOverrideMode::EnToZh => "EN → 中文".to_owned(),
            LangOverrideMode::ZhToEn => "中文 → EN".to_owned(),
        }
    }
}

/// User interactions emitted by `render_popover`.
#[derive(Debug, Clone)]
pub enum PopoverAction {
    SubmitQuery {
        text: String,
        override_source: LangCode,
        override_target: LangCode,
    },
    RequestAudio(String),
    RequestScreenshot,
    ToggleAutoScreenshot,
    ToggleService(TranslationService),
    RequestNaturalEnglish,
    RequestExplainSentence,
    RequestSettings,
    ToggleTheme,
    CopyText(String),
    ToggleLivePanel,
    Live(LiveSpeechAction),
    StartDrag,
    Close,
}

/// Live Speech configuration snapshot passed into `render_popover` when Live Speech is enabled.
#[derive(Debug, Clone, Copy)]
pub struct LivePopoverConfig {
    pub enabled: bool,
    pub source: LiveAudioSource,
    pub engine: SpeechEngineKind,
    pub translator: TranslationService,
    pub model_ready: bool,
}

impl Default for LivePopoverConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            source: LiveAudioSource::SystemAudio,
            engine: SpeechEngineKind::LocalMoonshineTiny,
            translator: TranslationService::DeepSeek,
            model_ready: false,
        }
    }
}

/// Mutable presentation state for the translation popover.
#[derive(Debug, Clone, Default)]
pub struct PopoverState {
    pub query_text: String,
    pub translated_query: String,
    pub lang_mode: LangOverrideMode,
    pub active_pair: Option<LanguagePair>,
    pub pinned: bool,
    pub ocr_loading: bool,
    pub ocr_error: Option<String>,
    pub deepseek_loading: bool,
    pub deepseek_streaming_text: String,
    pub deepseek_result: Option<DeepSeekResult>,
    pub natural_expanded: bool,
    pub natural_loading: bool,
    pub natural_streaming_text: String,
    pub natural_result: Option<NaturalEnglishResult>,
    pub explain_expanded: bool,
    pub explain_loading: bool,
    pub explain_query: String,
    pub explain_text: String,
    pub explain_error: Option<String>,
    pub explain_elapsed_ms: u64,
    pub youdao_loading: bool,
    pub youdao_result: Option<YoudaoDictResult>,
    pub free_loading: [bool; 3],
    pub free_results: [Option<SimpleTranslateResult>; 3],
    pub examples_expanded: bool,
    pub copied_until: Option<Instant>,
    pub copied_target: String,
    pub focus_input_next_frame: bool,
    /// Exact natural content height (logical px) measured during the last `render_popover` frame.
    pub last_content_height: f32,
    /// Measured natural height (logical px) of the DeepSeek band (excluding vertical flex slack).
    last_deepseek_natural_h: f32,
    /// Measured natural height (logical px) of the Youdao band (excluding vertical flex slack).
    last_youdao_natural_h: f32,
    /// Measured natural heights (logical px) of Google / Bing / MyMemory bands.
    last_free_natural_h: [f32; 3],
}

#[inline]
fn free_idx(kind: FreeServiceKind) -> usize {
    match kind {
        FreeServiceKind::Google => 0,
        FreeServiceKind::Bing => 1,
        FreeServiceKind::MyMemory => 2,
    }
}

impl PopoverState {
    /// Reset the popover into clean ready-to-type mode.
    pub fn open_empty(&mut self) {
        self.query_text.clear();
        self.translated_query.clear();
        self.lang_mode = LangOverrideMode::Auto;
        self.active_pair = None;
        self.ocr_loading = false;
        self.ocr_error = None;
        self.deepseek_loading = false;
        self.deepseek_streaming_text.clear();
        self.deepseek_result = None;
        self.natural_expanded = false;
        self.natural_loading = false;
        self.natural_streaming_text.clear();
        self.natural_result = None;
        self.explain_expanded = false;
        self.explain_loading = false;
        self.explain_query.clear();
        self.explain_text.clear();
        self.explain_error = None;
        self.explain_elapsed_ms = 0;
        self.youdao_loading = false;
        self.youdao_result = None;
        self.free_loading = [false; 3];
        self.free_results = Default::default();
        self.examples_expanded = false;
        self.focus_input_next_frame = true;
        self.last_content_height = 0.0;
        self.last_deepseek_natural_h = 0.0;
        self.last_youdao_natural_h = 0.0;
        self.last_free_natural_h = [0.0; 3];
    }

    /// Populate query text and language pair (optionally resetting direction override to Auto).
    pub fn set_query(
        &mut self,
        text: impl Into<String>,
        pair: LanguagePair,
        reset_lang_mode: bool,
    ) {
        let q = text.into();
        self.translated_query = q.trim().to_string();
        self.query_text = q;
        self.ocr_loading = false;
        self.ocr_error = None;
        self.natural_expanded = false;
        self.natural_loading = false;
        self.natural_streaming_text.clear();
        self.natural_result = None;
        self.explain_expanded = false;
        self.explain_loading = false;
        self.explain_query.clear();
        self.explain_text.clear();
        self.explain_error = None;
        self.explain_elapsed_ms = 0;
        if pair.source != LangCode::Auto && pair.target != LangCode::Auto {
            self.active_pair = Some(pair);
        }
        if reset_lang_mode {
            self.lang_mode = LangOverrideMode::Auto;
        }
    }

    /// Enter immediate screenshot OCR recognition state.
    pub fn set_ocr_loading(&mut self) {
        self.translated_query.clear();
        self.ocr_loading = true;
        self.ocr_error = None;
        self.deepseek_loading = false;
        self.deepseek_streaming_text.clear();
        self.deepseek_result = None;
        self.natural_expanded = false;
        self.natural_loading = false;
        self.natural_streaming_text.clear();
        self.natural_result = None;
        self.explain_expanded = false;
        self.explain_loading = false;
        self.explain_query.clear();
        self.explain_text.clear();
        self.explain_error = None;
        self.explain_elapsed_ms = 0;
        self.youdao_loading = false;
        self.youdao_result = None;
        self.free_loading = [false; 3];
        self.free_results = Default::default();
        self.examples_expanded = false;
        self.last_deepseek_natural_h = 0.0;
        self.last_youdao_natural_h = 0.0;
        self.last_free_natural_h = [0.0; 3];
    }

    /// Exit OCR loading state and show an actionable OCR error banner.
    pub fn set_ocr_error(&mut self, msg: impl Into<String>) {
        self.ocr_loading = false;
        self.ocr_error = Some(msg.into());
        self.deepseek_loading = false;
        self.youdao_loading = false;
        self.free_loading = [false; 3];
    }

    /// Put the DeepSeek card into loading/streaming state.
    pub fn set_deepseek_loading(&mut self) {
        self.deepseek_loading = true;
        self.deepseek_streaming_text.clear();
        self.deepseek_result = None;
        self.last_deepseek_natural_h = 0.0;
    }

    /// Append a streamed token chunk to the DeepSeek card.
    pub fn append_deepseek_chunk(&mut self, chunk: impl AsRef<str>) {
        let chunk = chunk.as_ref();
        if chunk.is_empty() {
            return;
        }
        self.deepseek_loading = true;
        self.deepseek_streaming_text.push_str(chunk);
    }

    /// Finalize the DeepSeek card with the completed result or error.
    pub fn set_deepseek_result(&mut self, res: DeepSeekResult) {
        self.deepseek_loading = false;
        if res.error.is_some() {
            self.deepseek_streaming_text.clear();
        } else {
            self.deepseek_streaming_text = res.translation.clone();
        }
        self.deepseek_result = Some(res);
    }

    /// Cancel any in-flight Natural English loading state (e.g., when API settings change).
    pub fn cancel_natural_loading(&mut self) {
        if self.natural_loading {
            self.natural_loading = false;
            self.natural_streaming_text.clear();
            if self.natural_result.is_none() {
                self.natural_expanded = false;
            }
        }
    }

    /// Put the Natural English subsection into loading/streaming state.
    pub fn set_natural_loading(&mut self) {
        self.natural_expanded = true;
        self.natural_loading = true;
        self.natural_streaming_text.clear();
        self.natural_result = None;
    }

    /// Append a streamed token chunk to the Natural English subsection.
    pub fn append_natural_chunk(&mut self, chunk: impl AsRef<str>) {
        let chunk = chunk.as_ref();
        if chunk.is_empty() {
            return;
        }
        self.natural_expanded = true;
        self.natural_loading = true;
        self.natural_streaming_text.push_str(chunk);
    }

    /// Finalize the Natural English subsection with parsed variants or an error.
    pub fn set_natural_result(&mut self, res: NaturalEnglishResult) {
        self.natural_expanded = true;
        self.natural_loading = false;
        if res.error.is_some() {
            self.natural_streaming_text.clear();
        } else {
            self.natural_streaming_text = res.raw_text.clone();
        }
        self.natural_result = Some(res);
    }

    /// Cancel any in-flight sentence explanation request (e.g., when API settings change).
    pub fn cancel_explain_loading(&mut self) {
        if self.explain_loading {
            self.explain_loading = false;
            self.explain_query.clear();
            self.explain_text.clear();
            self.explain_error = None;
            self.explain_expanded = false;
        }
    }

    /// Put the DeepSeek Explain subsection into loading/streaming state.
    pub fn set_explain_loading(&mut self, query: impl Into<String>) {
        self.explain_expanded = true;
        self.explain_loading = true;
        self.explain_query = query.into();
        self.explain_text.clear();
        self.explain_error = None;
        self.explain_elapsed_ms = 0;
    }

    /// Append a streamed token chunk to the DeepSeek Explain subsection.
    pub fn append_explain_chunk(&mut self, chunk: impl AsRef<str>) {
        let chunk = chunk.as_ref();
        if chunk.is_empty() {
            return;
        }
        self.explain_expanded = true;
        self.explain_loading = true;
        self.explain_text.push_str(chunk);
    }

    /// Finalize the DeepSeek Explain subsection with full explanation or error.
    pub fn set_explain_result(
        &mut self,
        explanation: String,
        error: Option<String>,
        elapsed_ms: u64,
    ) {
        self.explain_expanded = true;
        self.explain_loading = false;
        self.explain_elapsed_ms = elapsed_ms;
        if error.is_some() {
            self.explain_error = error;
            self.explain_text.clear();
        } else {
            self.explain_error = None;
            if !explanation.is_empty() {
                self.explain_text = explanation;
            }
        }
    }

    /// Put the Youdao Dictionary card into loading state.
    pub fn set_youdao_loading(&mut self) {
        self.youdao_loading = true;
        self.youdao_result = None;
        self.examples_expanded = false;
        self.last_youdao_natural_h = 0.0;
    }

    /// Finalize the Youdao Dictionary card with a structured result.
    pub fn set_youdao_result(&mut self, res: YoudaoDictResult) {
        self.youdao_loading = false;
        self.examples_expanded = false;
        self.youdao_result = Some(res);
    }

    /// Put a free translation service band into loading state.
    pub fn set_free_loading(&mut self, service: FreeServiceKind) {
        let i = free_idx(service);
        self.free_loading[i] = true;
        self.free_results[i] = None;
        self.last_free_natural_h[i] = 0.0;
    }

    /// Finalize a free translation service band with its completed result or error.
    pub fn set_free_result(&mut self, service: FreeServiceKind, res: SimpleTranslateResult) {
        let i = free_idx(service);
        self.free_loading[i] = false;
        self.free_results[i] = Some(res);
    }

    /// Return `true` if any free translation service is currently in flight.
    pub fn any_free_loading(&self) -> bool {
        self.free_loading.iter().any(|&v| v)
    }

    /// Estimate the ideal auto-fit logical height for the popover when `popover_height == 0`.
    pub fn desired_auto_height(
        &self,
        width: f32,
        font_size: u32,
        show_deepseek: bool,
        show_youdao: bool,
    ) -> f32 {
        let base_px = font_size.clamp(11, 22) as f32;
        let line_h = base_px * 1.48;
        let content_w = (width.clamp(340.0, 1000.0) - 44.0).max(220.0);

        let mut total = HEADER_HEIGHT + 1.0;

        // Source band: outer padding + inset box + action row
        let src_lines = estimate_wrapped_lines(&self.query_text, content_w - 16.0, base_px)
            .clamp(2, 5) as f32;
        let src_box_h = (src_lines * (base_px * 1.38) + 16.0).min(116.0);
        total += 10.0 + src_box_h + 7.0 + 24.0 + 10.0;

        if self.is_idle_empty() {
            total += 1.0 + 58.0;
            return total.clamp(MIN_AUTO_HEIGHT, MAX_AUTO_HEIGHT);
        }

        if show_deepseek || show_youdao || self.ocr_loading || self.ocr_error.is_some() {
            total += 1.0;
        }

        if self.ocr_loading {
            total += 40.0;
        } else if let Some(err) = &self.ocr_error {
            let lines = estimate_wrapped_lines(err, content_w - 12.0, base_px - 1.0) as f32;
            total += 24.0 + lines * line_h;
        }

        if show_deepseek {
            total += 48.0; // header + vertical padding
            if self.deepseek_loading && self.deepseek_streaming_text.is_empty() {
                total += 26.0;
            } else if !self.deepseek_streaming_text.is_empty() {
                let lines =
                    estimate_wrapped_lines(&self.deepseek_streaming_text, content_w, base_px + 0.5)
                        as f32;
                total += lines * (line_h + 1.0);
            } else if let Some(res) = &self.deepseek_result {
                if let Some(err) = &res.error {
                    let lines =
                        estimate_wrapped_lines(err, content_w - 12.0, base_px - 1.0) as f32;
                    total += 14.0 + lines * line_h;
                } else if !res.translation.is_empty() {
                    let lines =
                        estimate_wrapped_lines(&res.translation, content_w, base_px + 0.5) as f32;
                    total += lines * (line_h + 1.0);
                } else {
                    total += 22.0;
                }
            } else {
                total += 22.0;
            }
        }

        if (self.natural_expanded || self.natural_loading)
            && is_english_sentence_query(&self.translated_query, self.active_pair)
        {
            total += 44.0; // divider + Natural English subheader
            if self.natural_loading && self.natural_streaming_text.is_empty() {
                total += 24.0;
            } else if let Some(res) = &self.natural_result {
                if let Some(err) = &res.error {
                    let lines =
                        estimate_wrapped_lines(err, content_w - 12.0, base_px - 1.0) as f32;
                    total += 16.0 + lines * line_h;
                } else if !res.variants.is_empty() {
                    for v in &res.variants {
                        let lines =
                            estimate_wrapped_lines(&v.text, content_w - 172.0, base_px) as f32;
                        total += lines * (base_px * 1.44) + 20.0;
                    }
                } else if !res.raw_text.is_empty() {
                    let lines =
                        estimate_wrapped_lines(&res.raw_text, content_w, base_px) as f32;
                    total += lines * line_h;
                }
            } else if !self.natural_streaming_text.is_empty() {
                let lines =
                    estimate_wrapped_lines(&self.natural_streaming_text, content_w, base_px) as f32;
                total += lines * line_h + 16.0;
            }
        }

        if (self.explain_expanded || self.explain_loading)
            && !self.translated_query.trim().is_empty()
        {
            total += 44.0;
            if self.explain_loading && self.explain_text.is_empty() {
                total += 24.0;
            } else if let Some(err) = &self.explain_error {
                let lines = estimate_wrapped_lines(err, content_w - 12.0, base_px - 1.0) as f32;
                total += 16.0 + lines * line_h;
            } else if !self.explain_text.is_empty() {
                let lines = estimate_wrapped_lines(&self.explain_text, content_w, base_px) as f32;
                total += lines * line_h + 18.0;
            }
        }

        if show_deepseek && show_youdao {
            total += 1.0;
        }

        if show_youdao {
            total += 52.0; // header + vertical padding
            if self.youdao_loading {
                total += 26.0;
            } else if let Some(res) = &self.youdao_result {
                if let Some(err) = &res.error {
                    let lines =
                        estimate_wrapped_lines(err, content_w - 12.0, base_px - 1.0) as f32;
                    total += 14.0 + lines * line_h;
                } else {
                    if !res.headword.is_empty() {
                        total += base_px + 14.0;
                    }
                    if !res.us_phonetic.is_empty()
                        || !res.us_audio_url.is_empty()
                        || !res.uk_phonetic.is_empty()
                        || !res.uk_audio_url.is_empty()
                    {
                        total += 30.0;
                    }
                    for defn in &res.definitions {
                        let lines =
                            estimate_wrapped_lines(defn, content_w - 42.0, base_px - 0.5) as f32;
                        total += lines * (base_px * 1.40) + 5.0;
                    }
                    if !res.exam_tags.is_empty() {
                        total += 28.0;
                    }
                    if !res.word_forms.is_empty() {
                        total += 26.0;
                    }
                    if !res.sentence_translation.is_empty() {
                        let lines = estimate_wrapped_lines(
                            &res.sentence_translation,
                            content_w,
                            base_px + 0.5,
                        ) as f32;
                        total += lines * line_h + 6.0;
                    }
                    if !res.web_translations.is_empty() && res.definitions.len() <= 2 {
                        total += 28.0;
                    }
                    if !res.examples.is_empty() {
                        total += 26.0;
                        if self.examples_expanded {
                            for ex in &res.examples {
                                let s_lines = estimate_wrapped_lines(
                                    &ex.source,
                                    content_w - 18.0,
                                    base_px - 1.0,
                                ) as f32;
                                let t_lines = if ex.target.is_empty() {
                                    0.0
                                } else {
                                    estimate_wrapped_lines(
                                        &ex.target,
                                        content_w - 18.0,
                                        base_px - 1.5,
                                    ) as f32
                                };
                                total += (s_lines + t_lines) * (base_px * 1.38) + 12.0;
                            }
                        }
                    }
                }
            } else {
                total += 22.0;
            }
        }

        total.clamp(MIN_AUTO_HEIGHT, MAX_AUTO_HEIGHT)
    }

    fn is_idle_empty(&self) -> bool {
        self.query_text.trim().is_empty()
            && !self.ocr_loading
            && self.ocr_error.is_none()
            && !self.deepseek_loading
            && self.deepseek_streaming_text.is_empty()
            && self.deepseek_result.is_none()
            && !self.natural_loading
            && self.natural_streaming_text.is_empty()
            && self.natural_result.is_none()
            && !self.explain_loading
            && self.explain_text.is_empty()
            && !self.youdao_loading
            && self.youdao_result.is_none()
            && !self.any_free_loading()
            && self.free_results.iter().all(Option::is_none)
    }

    fn mark_copied(&mut self, target: &str) {
        self.copied_target = target.to_owned();
        self.copied_until = Some(Instant::now() + COPY_FEEDBACK_DURATION);
    }

    fn is_copied(&self, target: &str) -> bool {
        if self.copied_target != target {
            return false;
        }
        match self.copied_until {
            Some(until) => Instant::now() < until,
            None => false,
        }
    }
}

fn estimate_wrapped_lines(text: &str, max_width: f32, font_px: f32) -> usize {
    if text.trim().is_empty() {
        return 1;
    }
    let avg_char_w = (font_px * 0.62).max(6.0);
    let chars_per_line = (max_width / avg_char_w).max(12.0);
    let mut lines = 0usize;
    for raw_line in text.lines() {
        let weighted_units: f32 = raw_line
            .chars()
            .map(|c| if c.is_ascii() { 1.0 } else { 1.65 })
            .sum();
        lines += (weighted_units / chars_per_line).ceil().max(1.0) as usize;
    }
    lines.max(1)
}

/// Compute a responsive max height for the source input box so longer passages use a balanced
/// share of tall windows without clipping while keeping compact windows unchanged.
fn compute_source_box_max_height(body_h: f32, is_empty: bool, active_result_bands: usize) -> f32 {
    const SOURCE_CHROME_H: f32 = 104.0;
    if is_empty {
        return (body_h * 0.42 - SOURCE_CHROME_H).clamp(SOURCE_BOX_MIN_MAX_HEIGHT, 240.0);
    }
    match active_result_bands {
        0 => (body_h - SOURCE_CHROME_H).max(SOURCE_BOX_MIN_MAX_HEIGHT),
        1 => (body_h * 0.40 - SOURCE_CHROME_H).clamp(SOURCE_BOX_MIN_MAX_HEIGHT, 340.0),
        2 => (body_h / 3.0 - SOURCE_CHROME_H).clamp(SOURCE_BOX_MIN_MAX_HEIGHT, 300.0),
        _ => (body_h * 0.25 - SOURCE_CHROME_H).clamp(SOURCE_BOX_MIN_MAX_HEIGHT, 220.0),
    }
}

/// Distribute available vertical height across `N` active result bands using water-filling so
/// bands appear visually even with zero bottom void, while never forcing a scrollbar when combined
/// content fits.
fn allocate_n_band_heights(avail_h: f32, naturals: &[f32]) -> Vec<f32> {
    let n = naturals.len();
    if n == 0 {
        return Vec::new();
    }
    // Reserve (n - 1)px for middle hairlines + 1px epsilon to prevent phantom scrollbars.
    let usable = (avail_h - (n as f32)).max(0.0);
    if usable <= 0.0 {
        return vec![0.0; n];
    }

    let mut alloc: Vec<f32> = naturals.iter().map(|&h| h.max(0.0)).collect();
    let total_natural: f32 = alloc.iter().sum();
    if total_natural >= usable {
        return vec![0.0; n];
    }

    let mut slack = usable - total_natural;
    for _ in 0..=n {
        if slack <= 0.05 {
            break;
        }
        let min_h = alloc.iter().copied().fold(f32::INFINITY, f32::min);
        let next_h = alloc
            .iter()
            .copied()
            .filter(|&h| h > min_h + 0.01)
            .fold(f32::INFINITY, f32::min);
        let min_count = alloc.iter().filter(|&&h| (h - min_h).abs() <= 0.01).count();
        if min_count == 0 {
            break;
        }
        if next_h.is_finite() {
            let step = next_h - min_h;
            let needed = step * (min_count as f32);
            if slack >= needed {
                for h in &mut alloc {
                    if (*h - min_h).abs() <= 0.01 {
                        *h = next_h;
                    }
                }
                slack -= needed;
                continue;
            }
        }
        let add = slack / (min_count as f32);
        for h in &mut alloc {
            if (*h - min_h).abs() <= 0.01 {
                *h += add;
            }
        }
        break;
    }

    alloc
}

fn service_palette(service: TranslationService, t: &ThemeTokens) -> (Color32, Color32, Color32) {
    match service {
        TranslationService::DeepSeek => (t.accent_cobalt, t.accent_cobalt_soft, t.cobalt_border),
        TranslationService::Youdao => (t.accent_jade, t.accent_jade_soft, t.jade_border),
        TranslationService::Google => (t.accent_google, t.accent_google_soft, t.google_border),
        TranslationService::Bing => (t.accent_bing, t.accent_bing_soft, t.bing_border),
        TranslationService::MyMemory => {
            (t.accent_mymemory, t.accent_mymemory_soft, t.mymemory_border)
        }
    }
}

/// Render the unified translation popover card and return any emitted actions.
#[allow(clippy::too_many_arguments)]
pub fn render_popover(
    ctx: &Context,
    ui: &mut Ui,
    state: &mut PopoverState,
    live_state: &mut LiveSpeechUiState,
    live_cfg: LivePopoverConfig,
    theme: ThemeMode,
    font_size: u32,
    services: EnabledServices,
    auto_translate_screenshot: bool,
) -> Vec<PopoverAction> {
    let mut actions = Vec::new();
    let t = tokens(theme);
    let base_px = font_size.clamp(11, 22) as f32;

    // Schedule repaint to revert "Copied" badge when its timer expires.
    if let Some(until) = state.copied_until {
        let now = Instant::now();
        if now < until {
            ctx.request_repaint_after(until.saturating_duration_since(now));
        } else {
            state.copied_until = None;
            state.copied_target.clear();
        }
    }

    // Global Escape closes the popover immediately.
    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        actions.push(PopoverAction::Close);
    }

    let mut measured_source_h = 0.0_f32;
    let mut measured_strip_h = 0.0_f32;
    let mut measured_results_natural_h = 0.0_f32;
    let mut layout_needs_settle = false;
    let is_empty = state.is_idle_empty();
    let show_live_panel = live_cfg.enabled && live_state.panel_active;

    let active_services: Vec<TranslationService> = TranslationService::ALL
        .into_iter()
        .filter(|&svc| services.is_enabled(svc))
        .collect();

    let frame_resp = Frame::none()
        .fill(t.panel)
        .stroke(Stroke::new(1.0_f32, t.border))
        .rounding(Rounding::same(12.0))
        .inner_margin(Margin::same(0.0))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let body_h = (ui.available_height() - HEADER_HEIGHT - 1.0).max(160.0);
            let source_box_max_h =
                compute_source_box_max_height(body_h, is_empty, active_services.len());

            // 1. Draggable 40px header bar
            render_header(
                ctx,
                ui,
                state,
                live_cfg.enabled,
                show_live_panel,
                live_state.runtime_state,
                theme,
                &t,
                &mut actions,
            );
            paint_hairline(ui, t.border_subtle);

            if show_live_panel {
                let live_actions = render_live_panel(
                    ctx,
                    ui,
                    live_state,
                    theme,
                    font_size,
                    live_cfg.source,
                    live_cfg.engine,
                    live_cfg.translator,
                    live_cfg.model_ready,
                );
                for la in live_actions {
                    actions.push(PopoverAction::Live(la));
                }
                measured_results_natural_h = body_h;
                return;
            }

            // 2. Inset source input band + compact action bar
            measured_source_h = render_source_band(
                ctx,
                ui,
                state,
                theme,
                base_px,
                source_box_max_h,
                auto_translate_screenshot,
                &t,
                &mut actions,
            );
            paint_hairline(ui, t.border_subtle);

            // 3. Interactive service toggle strip (choose any combination of free & AI services)
            measured_strip_h = render_service_toggle_strip(ui, services, &t, &mut actions);
            paint_hairline(ui, t.border_subtle);

            let results_avail_h = ui.available_height().max(0.0);

            // 4. Scrollable results region (empty hint or OCR + enabled translation services)
            ScrollArea::vertical()
                .id_salt("glossa_popover_results")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;

                    if is_empty {
                        measured_results_natural_h = render_centered_hint(
                            ui,
                            "Enter to translate · Shift+Enter newline · Ctrl+Alt+S screenshot",
                            base_px,
                            results_avail_h,
                            &t,
                        );
                        return;
                    }

                    let mut ocr_h = 0.0_f32;
                    // OCR banner if active or errored
                    if state.ocr_loading {
                        let ocr_resp = Frame::none()
                            .fill(t.accent_cobalt_soft)
                            .inner_margin(Margin::symmetric(14.0, 10.0))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    paint_pulsing_dots(ctx, ui, t.accent_cobalt);
                                    ui.label(
                                        RichText::new("Recognizing text from screenshot…")
                                            .size((base_px - 1.5).max(11.0))
                                            .color(t.accent_cobalt),
                                    );
                                });
                            });
                        paint_hairline(ui, t.border_subtle);
                        ocr_h = ocr_resp.response.rect.height() + 1.0;
                    } else if let Some(err) = state.ocr_error.clone() {
                        let ocr_resp = Frame::none()
                            .inner_margin(Margin::symmetric(14.0, 10.0))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                render_error_callout(ui, &err, (base_px - 1.0).max(11.0), &t);
                            });
                        paint_hairline(ui, t.border_subtle);
                        ocr_h = ocr_resp.response.rect.height() + 1.0;
                    }

                    if active_services.is_empty() {
                        state.last_deepseek_natural_h = 0.0;
                        state.last_youdao_natural_h = 0.0;
                        state.last_free_natural_h = [0.0; 3];
                        measured_results_natural_h = ocr_h
                            + render_centered_hint(
                                ui,
                                "No translation services enabled. Click any service above to enable it.",
                                base_px,
                                (results_avail_h - ocr_h).max(0.0),
                                &t,
                            );
                        return;
                    }

                    // Clear cached natural heights for disabled services
                    if !services.deepseek {
                        state.last_deepseek_natural_h = 0.0;
                    }
                    if !services.youdao {
                        state.last_youdao_natural_h = 0.0;
                    }
                    for kind in FreeServiceKind::ALL {
                        if !services.is_free_enabled(kind) {
                            state.last_free_natural_h[free_idx(kind)] = 0.0;
                        }
                    }

                    let prev_naturals: Vec<f32> = active_services
                        .iter()
                        .map(|&svc| match svc {
                            TranslationService::DeepSeek => state.last_deepseek_natural_h,
                            TranslationService::Youdao => state.last_youdao_natural_h,
                            TranslationService::Google => {
                                state.last_free_natural_h[free_idx(FreeServiceKind::Google)]
                            }
                            TranslationService::Bing => {
                                state.last_free_natural_h[free_idx(FreeServiceKind::Bing)]
                            }
                            TranslationService::MyMemory => {
                                state.last_free_natural_h[free_idx(FreeServiceKind::MyMemory)]
                            }
                        })
                        .collect();

                    let bands_avail_h = (results_avail_h - ocr_h).max(0.0);
                    let alloc_heights = allocate_n_band_heights(bands_avail_h, &prev_naturals);
                    let primary_host = if services.deepseek {
                        Some(TranslationService::DeepSeek)
                    } else {
                        active_services.first().copied()
                    };
                    let natural_host = if is_english_sentence_query(
                        &state.translated_query,
                        state.active_pair,
                    ) {
                        primary_host
                    } else {
                        None
                    };
                    let explain_host = if !state.translated_query.trim().is_empty() {
                        primary_host
                    } else {
                        None
                    };

                    measured_results_natural_h = ocr_h;

                    for (idx, &svc) in active_services.iter().enumerate() {
                        if idx > 0 {
                            paint_hairline(ui, t.border_subtle);
                            measured_results_natural_h += 1.0;
                        }
                        let min_h = alloc_heights.get(idx).copied().unwrap_or(0.0);
                        let prev_nat = prev_naturals[idx];
                        let is_natural_host = natural_host == Some(svc);
                        let is_explain_host = explain_host == Some(svc);

                        let measured_nat = match svc {
                            TranslationService::DeepSeek => {
                                let nat = render_deepseek_band(
                                    ctx,
                                    ui,
                                    state,
                                    base_px,
                                    min_h,
                                    prev_nat,
                                    is_natural_host,
                                    is_explain_host,
                                    &t,
                                    &mut actions,
                                );
                                if (nat - prev_nat).abs() > 1.0 {
                                    state.last_deepseek_natural_h = nat;
                                    layout_needs_settle = true;
                                }
                                nat
                            }
                            TranslationService::Youdao => {
                                let nat = render_youdao_band(
                                    ctx,
                                    ui,
                                    state,
                                    base_px,
                                    min_h,
                                    prev_nat,
                                    is_natural_host,
                                    is_explain_host,
                                    &t,
                                    &mut actions,
                                );
                                if (nat - prev_nat).abs() > 1.0 {
                                    state.last_youdao_natural_h = nat;
                                    layout_needs_settle = true;
                                }
                                nat
                            }
                            TranslationService::Google
                            | TranslationService::Bing
                            | TranslationService::MyMemory => {
                                let kind = match svc {
                                    TranslationService::Google => FreeServiceKind::Google,
                                    TranslationService::Bing => FreeServiceKind::Bing,
                                    _ => FreeServiceKind::MyMemory,
                                };
                                let nat = render_free_service_band(
                                    ctx,
                                    ui,
                                    state,
                                    kind,
                                    base_px,
                                    min_h,
                                    prev_nat,
                                    is_natural_host,
                                    is_explain_host,
                                    &t,
                                    &mut actions,
                                );
                                let fi = free_idx(kind);
                                if (nat - prev_nat).abs() > 1.0 {
                                    state.last_free_natural_h[fi] = nat;
                                    layout_needs_settle = true;
                                }
                                nat
                            }
                        };
                        measured_results_natural_h += measured_nat;
                    }
                });
        });

    if layout_needs_settle {
        ctx.request_repaint();
    }

    // Subtle top highlight line in dark mode for crisp porcelain/obsidian depth
    if theme == ThemeMode::Dark && t.panel_highlight != Color32::TRANSPARENT {
        let r = frame_resp.response.rect;
        if r.width() > 28.0 {
            ui.painter().line_segment(
                [
                    Pos2::new(r.left() + 12.0, r.top() + 1.0),
                    Pos2::new(r.right() - 12.0, r.top() + 1.0),
                ],
                Stroke::new(1.0_f32, t.panel_highlight),
            );
        }
    }

    // Track exact natural content height for auto-fit resizing
    state.last_content_height = (HEADER_HEIGHT
        + 3.0
        + measured_source_h
        + measured_strip_h
        + measured_results_natural_h
        + 2.0)
        .clamp(MIN_AUTO_HEIGHT, MAX_AUTO_HEIGHT);

    handle_frameless_resize(ctx, frame_resp.response.rect);

    actions
}

fn render_service_toggle_strip(
    ui: &mut Ui,
    services: EnabledServices,
    t: &ThemeTokens,
    actions: &mut Vec<PopoverAction>,
) -> f32 {
    let resp = Frame::none()
        .fill(t.card_elevated)
        .inner_margin(Margin {
            left: 14.0,
            right: 14.0,
            top: 6.0,
            bottom: 6.0,
        })
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
                for svc in TranslationService::ALL {
                    let enabled = services.is_enabled(svc);
                    if service_toggle_pill(ui, svc, enabled, t).clicked() {
                        actions.push(PopoverAction::ToggleService(svc));
                    }
                }
            });
        });
    resp.response.rect.height()
}

fn service_toggle_pill(
    ui: &mut Ui,
    service: TranslationService,
    enabled: bool,
    t: &ThemeTokens,
) -> egui::Response {
    let label = service.short_label();
    let font = FontId::proportional(11.0);
    let (accent, accent_soft, accent_border) = service_palette(service, t);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), t.ink_secondary);
    let dot_space = 10.5;
    let size = Vec2::new(galley.size().x + 15.0 + dot_space, 21.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    let (bg, border, fg, dot_color) = if enabled {
        if resp.is_pointer_button_down_on() {
            (t.surface_pressed, accent, accent, accent)
        } else if resp.hovered() {
            (accent_soft, accent, accent, accent)
        } else {
            (accent_soft, accent_border, accent, accent)
        }
    } else if resp.is_pointer_button_down_on() {
        (t.surface_pressed, t.ink_muted, t.ink_primary, t.ink_muted)
    } else if resp.hovered() {
        (t.surface_hover, t.ink_muted, t.ink_primary, accent)
    } else {
        (t.canvas, t.border, t.ink_muted, t.ink_muted)
    };

    ui.painter().rect_filled(rect, Rounding::same(6.0), bg);
    ui.painter()
        .rect_stroke(rect, Rounding::same(6.0), Stroke::new(1.0_f32, border));

    let dot_center = Pos2::new(rect.left() + 8.0, rect.center().y);
    if enabled {
        ui.painter().circle_filled(dot_center, 2.7, dot_color);
    } else {
        ui.painter()
            .circle_stroke(dot_center, 2.5, Stroke::new(1.15_f32, dot_color));
    }

    ui.painter().text(
        Pos2::new(rect.left() + 7.0 + dot_space, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );

    let kind_tag = if service.is_free() { "Free" } else { "API key" };
    let state_word = if enabled { "ON — click to disable" } else { "OFF — click to enable" };
    resp.on_hover_text(format!("{} ({kind_tag}): {state_word}", service.display_name()))
}

fn render_centered_hint(
    ui: &mut Ui,
    hint_text: &str,
    base_px: f32,
    avail_h: f32,
    t: &ThemeTokens,
) -> f32 {
    let font_px = (base_px - 2.5).clamp(10.5, 12.5);
    let natural_h = font_px + 40.0;
    let extra = (avail_h - natural_h).max(0.0);
    let top_pad = 20.0 + (extra * 0.5);
    Frame::none()
        .inner_margin(Margin {
            left: 16.0,
            right: 16.0,
            top: top_pad,
            bottom: 20.0,
        })
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.vertical_centered(|ui| {
                ui.spacing_mut().item_spacing.y = 5.0;
                ui.label(RichText::new(hint_text).size(font_px).color(t.ink_muted));
            });
        });
    natural_h
}

fn handle_frameless_resize(ctx: &Context, rect: Rect) {
    const EDGE: f32 = 6.0;
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
        return;
    };
    if !rect.expand(2.0).contains(pos) {
        return;
    }

    let left = (pos.x - rect.left()).abs() <= EDGE;
    let right = (rect.right() - pos.x).abs() <= EDGE;
    let top = (pos.y - rect.top()).abs() <= EDGE;
    let bottom = (rect.bottom() - pos.y).abs() <= EDGE;

    let (dir, cursor) = match (left, right, top, bottom) {
        (true, false, true, false) => (egui::ResizeDirection::NorthWest, CursorIcon::ResizeNwSe),
        (false, true, true, false) => (egui::ResizeDirection::NorthEast, CursorIcon::ResizeNeSw),
        (true, false, false, true) => (egui::ResizeDirection::SouthWest, CursorIcon::ResizeNeSw),
        (false, true, false, true) => (egui::ResizeDirection::SouthEast, CursorIcon::ResizeNwSe),
        (true, false, false, false) => (egui::ResizeDirection::West, CursorIcon::ResizeHorizontal),
        (false, true, false, false) => (egui::ResizeDirection::East, CursorIcon::ResizeHorizontal),
        (false, false, true, false) => (egui::ResizeDirection::North, CursorIcon::ResizeVertical),
        (false, false, false, true) => (egui::ResizeDirection::South, CursorIcon::ResizeVertical),
        _ => return,
    };

    ctx.set_cursor_icon(cursor);
    if ctx.input(|i| i.pointer.primary_pressed()) {
        ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
    }
}

fn paint_hairline(ui: &mut Ui, color: Color32) {
    let width = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
    ui.painter().rect_filled(rect, Rounding::ZERO, color);
}

#[allow(clippy::too_many_arguments)]
fn render_header(
    ctx: &Context,
    ui: &mut Ui,
    state: &mut PopoverState,
    live_enabled: bool,
    live_panel_active: bool,
    live_runtime_state: LiveSpeechRuntimeState,
    theme: ThemeMode,
    t: &ThemeTokens,
    actions: &mut Vec<PopoverAction>,
) {
    let header_width = ui.available_width().max(120.0);
    let (header_rect, header_bg_resp) =
        ui.allocate_exact_size(Vec2::new(header_width, HEADER_HEIGHT), Sense::drag());

    let pointer_moving = ui.input(|i| i.pointer.is_moving());
    let on_top_resize_edge = ui
        .input(|i| i.pointer.interact_pos().or(i.pointer.hover_pos()))
        .is_some_and(|p| (p.y - header_rect.top()).abs() <= 5.0);
    let triggered_drag = |resp: &egui::Response| -> bool {
        !on_top_resize_edge
            && (resp.drag_started() || (resp.is_pointer_button_down_on() && pointer_moving))
    };

    let mut wants_drag = false;

    let inner_rect = Rect::from_min_max(
        Pos2::new(header_rect.left() + 14.0, header_rect.top()),
        Pos2::new(header_rect.right() - 10.0, header_rect.bottom()),
    );

    let mut header_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    header_ui.spacing_mut().item_spacing = Vec2::new(7.0, 0.0);

    // Glossa seal mark (19x19)
    let (mark_rect, mark_resp) = header_ui.allocate_exact_size(Vec2::splat(19.0), Sense::drag());
    paint_glossa_mark(header_ui.painter(), mark_rect, theme);
    if mark_resp.hovered() && !on_top_resize_edge {
        header_ui.ctx().set_cursor_icon(CursorIcon::Grab);
    }
    if triggered_drag(&mark_resp) {
        wants_drag = true;
    }

    // Brand wordmark
    let brand_resp = header_ui.add(
        Label::new(
            RichText::new("Glossa")
                .size(13.5)
                .strong()
                .color(t.ink_primary),
        )
        .sense(Sense::drag()),
    );
    if brand_resp.hovered() && !on_top_resize_edge {
        header_ui.ctx().set_cursor_icon(CursorIcon::Grab);
    }
    if triggered_drag(&brand_resp) {
        wants_drag = true;
    }

    header_ui.add_space(2.0);

    // Interactive language direction pill (hidden on narrow widths when Live mode is open)
    let mut pill_over = false;
    if !live_panel_active || header_width >= 430.0 {
        let lang_label = if live_enabled && header_width < 430.0 {
            "EN → 中文".to_owned()
        } else {
            state.lang_mode.pill_display_label(state.active_pair)
        };
        let is_locked = state.lang_mode != LangOverrideMode::Auto;
        let pill_resp = render_lang_pill(&mut header_ui, &lang_label, is_locked, t)
            .on_hover_text("Click to cycle translation direction (Auto / EN→中文 / 中文→EN)");
        pill_over = pill_resp.hovered() || pill_resp.is_pointer_button_down_on() || pill_resp.clicked();
        if pill_resp.clicked() {
            state.lang_mode = state.lang_mode.cycle();
            let trimmed = state.query_text.trim().to_owned();
            if !trimmed.is_empty() {
                actions.push(PopoverAction::SubmitQuery {
                    text: trimmed,
                    override_source: state.lang_mode.source(),
                    override_target: state.lang_mode.target(),
                });
            }
        }
    }

    // Live Speech toggle pill (shown ONLY when Live Speech is enabled in Settings!)
    let mut live_over = false;
    if live_enabled {
        let live_resp = render_live_header_pill(
            ctx,
            &mut header_ui,
            live_panel_active,
            live_runtime_state,
            t,
        );
        live_over = live_resp.hovered() || live_resp.is_pointer_button_down_on() || live_resp.clicked();
        if live_resp.clicked() {
            actions.push(PopoverAction::ToggleLivePanel);
        }
    }

    // Reserve right toolbar width (5 buttons x 24px + 4 gaps x 2px = 128px) so all 5 fit at 360px
    let toolbar_w = 5.0 * 24.0 + 4.0 * 2.0;
    let drag_w = (header_ui.available_width() - toolbar_w - 6.0).max(4.0);
    let (_, drag_resp) =
        header_ui.allocate_exact_size(Vec2::new(drag_w, HEADER_HEIGHT), Sense::drag());
    if drag_resp.hovered() && !on_top_resize_edge {
        header_ui.ctx().set_cursor_icon(CursorIcon::Grab);
    }
    if triggered_drag(&drag_resp) {
        wants_drag = true;
    }

    header_ui.spacing_mut().item_spacing.x = 2.0;

    let shot_resp = header_icon_button(
        &mut header_ui,
        HeaderIcon::Screenshot,
        false,
        t,
        "Screenshot translate (Ctrl+Alt+S)",
    );
    if shot_resp.clicked() {
        actions.push(PopoverAction::RequestScreenshot);
    }

    let theme_tip = match theme {
        ThemeMode::Light => "Switch to Obsidian Dark",
        ThemeMode::Dark => "Switch to Porcelain Light",
    };
    let theme_resp = header_icon_button(&mut header_ui, HeaderIcon::Theme, false, t, theme_tip);
    if theme_resp.clicked() {
        actions.push(PopoverAction::ToggleTheme);
    }

    let pin_tip = if state.pinned {
        "Unpin window"
    } else {
        "Pin window on top"
    };
    let pin_resp = header_icon_button(&mut header_ui, HeaderIcon::Pin, state.pinned, t, pin_tip);
    if pin_resp.clicked() {
        state.pinned = !state.pinned;
    }

    let settings_resp = header_icon_button(&mut header_ui, HeaderIcon::Settings, false, t, "Settings");
    if settings_resp.clicked() {
        actions.push(PopoverAction::RequestSettings);
    }

    let close_resp = header_icon_button(&mut header_ui, HeaderIcon::Close, false, t, "Close (Esc)");
    if close_resp.clicked() {
        actions.push(PopoverAction::Close);
    }

    let over_button = pill_over
        || live_over
        || [&shot_resp, &theme_resp, &pin_resp, &settings_resp, &close_resp]
            .iter()
            .any(|r| r.hovered() || r.is_pointer_button_down_on() || r.clicked());
    if !over_button {
        if header_bg_resp.hovered() && !on_top_resize_edge {
            ui.ctx().set_cursor_icon(CursorIcon::Grab);
        }
        if triggered_drag(&header_bg_resp) {
            wants_drag = true;
        }
    }

    if wants_drag {
        actions.push(PopoverAction::StartDrag);
    }
}

fn render_live_header_pill(
    ctx: &Context,
    ui: &mut Ui,
    panel_active: bool,
    runtime_state: LiveSpeechRuntimeState,
    t: &ThemeTokens,
) -> egui::Response {
    let is_listening = runtime_state == LiveSpeechRuntimeState::Listening;
    let is_busy = matches!(
        runtime_state,
        LiveSpeechRuntimeState::Downloading | LiveSpeechRuntimeState::LoadingModel
    );
    let label = "Live";
    let font = FontId::proportional(11.5);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), t.ink_secondary);
    let dot_space = 11.0;
    let size = Vec2::new(galley.size().x + 15.0 + dot_space, 23.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    let (bg, border, fg, dot_col) = if is_listening {
        (t.accent_jade_soft, t.accent_jade, t.accent_jade, t.accent_jade)
    } else if panel_active || is_busy {
        (
            t.accent_cobalt_soft,
            t.cobalt_border,
            t.accent_cobalt,
            t.accent_cobalt,
        )
    } else if resp.hovered() {
        (t.surface_hover, t.ink_muted, t.ink_primary, t.accent_jade)
    } else {
        (t.canvas, t.border, t.ink_secondary, t.ink_muted)
    };

    ui.painter().rect_filled(rect, Rounding::same(7.0), bg);
    ui.painter()
        .rect_stroke(rect, Rounding::same(7.0), Stroke::new(1.0_f32, border));

    let dot_center = Pos2::new(rect.left() + 8.5, rect.center().y);
    if is_listening {
        let time = ctx.input(|i| i.time);
        let pulse = (((time * 4.2).sin() * 0.5) + 0.5) as f32;
        ctx.request_repaint_after(Duration::from_millis(80));
        let ring = Color32::from_rgba_unmultiplied(
            dot_col.r(),
            dot_col.g(),
            dot_col.b(),
            (40.0 + pulse * 80.0).round() as u8,
        );
        ui.painter().circle_filled(dot_center, 4.3 + pulse * 1.1, ring);
        ui.painter().circle_filled(dot_center, 2.7, dot_col);
    } else if panel_active || is_busy {
        ui.painter().circle_filled(dot_center, 2.7, dot_col);
    } else {
        ui.painter()
            .circle_stroke(dot_center, 2.5, Stroke::new(1.2_f32, dot_col));
    }

    ui.painter().text(
        Pos2::new(rect.left() + 7.5 + dot_space, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );

    let tip = if panel_active {
        "Switch back to text & dictionary translator (Ctrl+Alt+L)"
    } else {
        "Open Live English Speech Transcription & Auto-Translation (Ctrl+Alt+L)"
    };
    resp.on_hover_text(tip)
}

fn render_lang_pill(
    ui: &mut Ui,
    label: &str,
    locked: bool,
    t: &ThemeTokens,
) -> egui::Response {
    let font = FontId::proportional(11.5);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), t.ink_secondary);
    let size = Vec2::new(galley.size().x + 18.0, 23.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    let (bg, fg, border) = if resp.is_pointer_button_down_on() {
        (t.surface_pressed, t.accent_cobalt, t.accent_cobalt)
    } else if resp.hovered() {
        (t.accent_cobalt_soft, t.accent_cobalt, t.accent_cobalt)
    } else if locked {
        (t.accent_cobalt_soft, t.accent_cobalt, t.cobalt_border)
    } else {
        (t.canvas, t.ink_secondary, t.border)
    };

    ui.painter().rect_filled(rect, Rounding::same(7.0), bg);
    ui.painter()
        .rect_stroke(rect, Rounding::same(7.0), Stroke::new(1.0_f32, border));
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, label, font, fg);
    resp
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HeaderIcon {
    Screenshot,
    Theme,
    Pin,
    Settings,
    Close,
}

fn header_icon_button(
    ui: &mut Ui,
    kind: HeaderIcon,
    active: bool,
    t: &ThemeTokens,
    tooltip: &str,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    let is_close = kind == HeaderIcon::Close;
    let (bg, border, fg) = if active {
        (
            t.accent_cobalt_soft,
            Stroke::new(1.0_f32, t.cobalt_border),
            t.accent_cobalt,
        )
    } else if resp.is_pointer_button_down_on() {
        if is_close {
            (t.danger_soft, Stroke::NONE, t.danger)
        } else {
            (t.surface_pressed, Stroke::NONE, t.ink_primary)
        }
    } else if resp.hovered() {
        if is_close {
            (t.danger_soft, Stroke::NONE, t.danger)
        } else {
            (t.surface_hover, Stroke::NONE, t.ink_primary)
        }
    } else {
        (Color32::TRANSPARENT, Stroke::NONE, t.ink_secondary)
    };

    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, Rounding::same(7.0), bg);
    }
    if border != Stroke::NONE {
        ui.painter().rect_stroke(rect, Rounding::same(7.0), border);
    }

    paint_header_icon(ui.painter(), rect.center(), kind, fg, active);
    resp.on_hover_text(tooltip)
}

fn paint_header_icon(
    painter: &egui::Painter,
    c: Pos2,
    kind: HeaderIcon,
    color: Color32,
    active: bool,
) {
    let stroke = Stroke::new(1.35_f32, color);
    match kind {
        HeaderIcon::Screenshot => {
            for (sx, sy) in [(-1.0_f32, -1.0_f32), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let cx = c.x + sx * 4.8;
                let cy = c.y + sy * 4.8;
                let pts = vec![
                    Pos2::new(cx, cy - sy * 2.5),
                    Pos2::new(cx, cy),
                    Pos2::new(cx - sx * 2.5, cy),
                ];
                painter.add(egui::Shape::Path(PathShape::line(pts, stroke)));
            }
            let thin = Stroke::new(1.2_f32, color);
            painter.line_segment([Pos2::new(c.x - 1.5, c.y), Pos2::new(c.x + 1.5, c.y)], thin);
            painter.line_segment([Pos2::new(c.x, c.y - 1.5), Pos2::new(c.x, c.y + 1.5)], thin);
        }
        HeaderIcon::Theme => {
            let r = 4.8;
            painter.circle_stroke(c, r, stroke);
            let mut half = Vec::with_capacity(14);
            for i in 0..=12 {
                let ang = -std::f32::consts::FRAC_PI_2
                    + (i as f32 / 12.0) * std::f32::consts::PI;
                half.push(Pos2::new(c.x + ang.cos() * r, c.y + ang.sin() * r));
            }
            painter.add(egui::Shape::convex_polygon(half, color, Stroke::NONE));
        }
        HeaderIcon::Pin => {
            let angle = if active {
                0.0_f32
            } else {
                38.0_f32.to_radians()
            };
            let rot = |x: f32, y: f32| {
                Pos2::new(
                    c.x + x * angle.cos() - y * angle.sin(),
                    c.y + x * angle.sin() + y * angle.cos(),
                )
            };
            let body = vec![
                rot(-3.0, -4.4),
                rot(3.0, -4.4),
                rot(2.2, -0.6),
                rot(3.6, 1.0),
                rot(-3.6, 1.0),
                rot(-2.2, -0.6),
            ];
            if active {
                painter.add(egui::Shape::convex_polygon(
                    body.clone(),
                    color,
                    Stroke::NONE,
                ));
            }
            painter.add(egui::Shape::Path(PathShape::closed_line(body, stroke)));
            painter.line_segment([rot(0.0, 1.0), rot(0.0, 5.0)], stroke);
        }
        HeaderIcon::Settings => {
            painter.circle_stroke(c, 2.2, stroke);
            painter.circle_stroke(c, 4.5, stroke);
            for i in 0..6 {
                let ang = (i as f32 / 6.0) * TAU;
                let p0 = Pos2::new(c.x + ang.cos() * 4.5, c.y + ang.sin() * 4.5);
                let p1 = Pos2::new(c.x + ang.cos() * 6.0, c.y + ang.sin() * 6.0);
                painter.line_segment([p0, p1], stroke);
            }
        }
        HeaderIcon::Close => {
            let d = 3.8;
            painter.line_segment(
                [Pos2::new(c.x - d, c.y - d), Pos2::new(c.x + d, c.y + d)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(c.x + d, c.y - d), Pos2::new(c.x - d, c.y + d)],
                stroke,
            );
        }
    }
}

fn render_source_band(
    ctx: &Context,
    ui: &mut Ui,
    state: &mut PopoverState,
    theme: ThemeMode,
    base_px: f32,
    source_box_max_h: f32,
    auto_translate_screenshot: bool,
    t: &ThemeTokens,
    actions: &mut Vec<PopoverAction>,
) -> f32 {
    let resp = Frame::none()
        .fill(t.panel)
        .inner_margin(Margin {
            left: 14.0,
            right: 14.0,
            top: 10.0,
            bottom: 10.0,
        })
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 8.0);

            let input_id = ui.make_persistent_id("glossa_source_text_edit");
            let has_focus = ctx.memory(|m| m.has_focus(input_id));

            // Intercept plain Enter (without Shift/Ctrl/Alt) before TextEdit inserts a newline.
            let mut enter_submitted = false;
            if has_focus {
                ctx.input_mut(|i| {
                    let mut idx = 0;
                    while idx < i.events.len() {
                        let is_plain_enter = matches!(
                            i.events[idx],
                            Event::Key {
                                key: Key::Enter,
                                pressed: true,
                                modifiers,
                                ..
                            } if modifiers.is_none()
                        );
                        if is_plain_enter {
                            enter_submitted = true;
                            i.events.remove(idx);
                        } else {
                            idx += 1;
                        }
                    }
                });
            }

            // Subtle inset rounded input surface with gentle cobalt focus highlight
            let input_border = if has_focus { t.accent_cobalt } else { t.border };
            Frame::none()
                .fill(t.canvas)
                .stroke(Stroke::new(1.0_f32, input_border))
                .rounding(Rounding::same(8.0))
                .inner_margin(Margin {
                    left: 10.0,
                    right: 10.0,
                    top: 8.0,
                    bottom: 8.0,
                })
                .show(ui, |ui| {
                    let edit_resp = ScrollArea::vertical()
                        .id_salt("glossa_source_scroll")
                        .auto_shrink([false, true])
                        .max_height(source_box_max_h)
                        .show(ui, |ui| {
                            ui.add(
                                TextEdit::multiline(&mut state.query_text)
                                    .id(input_id)
                                    .frame(false)
                                    .hint_text(
                                        RichText::new("Type or paste text to translate…")
                                            .color(t.ink_muted)
                                            .size(base_px),
                                    )
                                    .font(FontId::proportional(base_px))
                                    .text_color(t.ink_primary)
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(2),
                            )
                        })
                        .inner;

                    if state.focus_input_next_frame {
                        state.focus_input_next_frame = false;
                        edit_resp.request_focus();
                    }
                });

            if enter_submitted {
                let trimmed = state.query_text.trim().to_owned();
                if !trimmed.is_empty() {
                    actions.push(PopoverAction::SubmitQuery {
                        text: trimmed,
                        override_source: state.lang_mode.source(),
                        override_target: state.lang_mode.target(),
                    });
                }
            }

            // Compact action bar: Auto Shot toggle + char count on left, Copy / Clear / Translate on right
            let char_count = state.query_text.trim().chars().count();
            ui.horizontal(|ui| {
                if auto_shot_toggle_pill(ui, auto_translate_screenshot, t).clicked() {
                    actions.push(PopoverAction::ToggleAutoScreenshot);
                }

                if char_count > 0 {
                    let count_text = if char_count == 1 {
                        "1 char".to_owned()
                    } else {
                        format!("{char_count} chars")
                    };
                    ui.label(
                        RichText::new(count_text)
                            .font(FontId::monospace(10.5))
                            .color(t.ink_muted),
                    );
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;

                    if translate_primary_pill(ui, char_count > 0, theme, t)
                        .on_hover_text("Translate (Enter)")
                        .clicked()
                    {
                        let trimmed = state.query_text.trim().to_owned();
                        if !trimmed.is_empty() {
                            actions.push(PopoverAction::SubmitQuery {
                                text: trimmed,
                                override_source: state.lang_mode.source(),
                                override_target: state.lang_mode.target(),
                            });
                        }
                    }

                    if subtle_action_button(ui, "Clear", false, t)
                        .on_hover_text("Clear input")
                        .clicked()
                    {
                        state.query_text.clear();
                        state.focus_input_next_frame = true;
                    }

                    let copied = state.is_copied("source");
                    let copy_label = if copied { "Copied ✓" } else { "Copy" };
                    if subtle_action_button(ui, copy_label, copied, t)
                        .on_hover_text("Copy source text")
                        .clicked()
                    {
                        let trimmed = state.query_text.trim().to_owned();
                        if !trimmed.is_empty() {
                            state.mark_copied("source");
                            actions.push(PopoverAction::CopyText(trimmed));
                        }
                    }
                });
            });
        });

    resp.response.rect.height()
}

fn translate_primary_pill(
    ui: &mut Ui,
    enabled: bool,
    theme: ThemeMode,
    t: &ThemeTokens,
) -> egui::Response {
    let label = "Translate";
    let font = FontId::proportional(11.5);
    let active_fg = match theme {
        ThemeMode::Light => Color32::WHITE,
        ThemeMode::Dark => Color32::from_rgb(0x0D, 0x13, 0x1F),
    };
    let fg = if enabled { active_fg } else { t.ink_muted };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font.clone(), fg);
    let arrow_w = 12.0;
    let size = Vec2::new(galley.size().x + 18.0 + arrow_w, 24.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if enabled {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }

    let bg = if !enabled {
        t.canvas
    } else if resp.is_pointer_button_down_on() {
        t.cobalt_pressed
    } else if resp.hovered() {
        t.cobalt_hover
    } else {
        t.accent_cobalt
    };

    ui.painter().rect_filled(rect, Rounding::same(6.5), bg);
    if !enabled {
        ui.painter()
            .rect_stroke(rect, Rounding::same(6.5), Stroke::new(1.0_f32, t.border));
    }
    let text_x = rect.left() + 9.0;
    ui.painter()
        .text(Pos2::new(text_x, rect.center().y), Align2::LEFT_CENTER, label, font, fg);

    // Crisp vector return-key arrow (avoids Unicode ↵ tofu boxes)
    let ax = rect.right() - 10.5;
    let ay = rect.center().y;
    let s = Stroke::new(1.3_f32, fg);
    ui.painter().line_segment([Pos2::new(ax + 3.0, ay - 3.0), Pos2::new(ax + 3.0, ay + 1.2)], s);
    ui.painter().line_segment([Pos2::new(ax + 3.0, ay + 1.2), Pos2::new(ax - 3.0, ay + 1.2)], s);
    ui.painter().line_segment([Pos2::new(ax - 3.0, ay + 1.2), Pos2::new(ax - 0.8, ay - 1.0)], s);
    ui.painter().line_segment([Pos2::new(ax - 3.0, ay + 1.2), Pos2::new(ax - 0.8, ay + 3.4)], s);
    resp
}

fn auto_shot_toggle_pill(ui: &mut Ui, enabled: bool, t: &ThemeTokens) -> egui::Response {
    let label = "Auto Shot";
    let font = FontId::proportional(11.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), t.ink_secondary);
    let dot_space = 11.0;
    let size = Vec2::new(galley.size().x + 15.0 + dot_space, 22.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    let (bg, border, fg, dot_color) = if enabled {
        if resp.is_pointer_button_down_on() {
            (t.surface_pressed, t.accent_cobalt, t.accent_cobalt, t.accent_cobalt)
        } else if resp.hovered() {
            (t.accent_cobalt_soft, t.accent_cobalt, t.accent_cobalt, t.accent_cobalt)
        } else {
            (t.accent_cobalt_soft, t.cobalt_border, t.accent_cobalt, t.accent_cobalt)
        }
    } else if resp.is_pointer_button_down_on() {
        (t.surface_pressed, t.ink_muted, t.ink_primary, t.ink_muted)
    } else if resp.hovered() {
        (t.surface_hover, t.ink_muted, t.ink_primary, t.ink_secondary)
    } else {
        (t.canvas, t.border, t.ink_muted, t.ink_muted)
    };

    ui.painter().rect_filled(rect, Rounding::same(6.0), bg);
    ui.painter()
        .rect_stroke(rect, Rounding::same(6.0), Stroke::new(1.0_f32, border));

    let dot_center = Pos2::new(rect.left() + 8.5, rect.center().y);
    if enabled {
        ui.painter().circle_filled(dot_center, 2.8, dot_color);
    } else {
        ui.painter()
            .circle_stroke(dot_center, 2.6, Stroke::new(1.2_f32, dot_color));
    }

    ui.painter().text(
        Pos2::new(rect.left() + 7.5 + dot_space, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );

    let tip = if enabled {
        "Auto-translate clipboard screenshots: ON\nAutomatically OCR & translate clipboard screenshots (and on Ctrl+Alt+D). Click to turn off."
    } else {
        "Auto-translate clipboard screenshots: OFF\nClipboard screenshots will not be translated automatically. Click to turn on."
    };
    resp.on_hover_text(tip)
}

#[allow(clippy::too_many_arguments)]
fn render_deepseek_band(
    ctx: &Context,
    ui: &mut Ui,
    state: &mut PopoverState,
    base_px: f32,
    min_band_h: f32,
    prev_natural_h: f32,
    is_natural_host: bool,
    is_explain_host: bool,
    t: &ThemeTokens,
    actions: &mut Vec<PopoverAction>,
) -> f32 {
    let translation_px = base_px + 0.5;
    let status_px = (base_px - 1.0).max(11.0);

    let copy_payload = if !state.deepseek_streaming_text.is_empty() {
        state.deepseek_streaming_text.clone()
    } else if let Some(res) = &state.deepseek_result {
        if res.error.is_none() {
            res.translation.clone()
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    let meta_text = if state.deepseek_loading {
        if state.deepseek_streaming_text.is_empty() {
            "thinking…".to_owned()
        } else {
            "streaming…".to_owned()
        }
    } else if let Some(res) = &state.deepseek_result {
        if res.elapsed_ms > 0 && !res.model.is_empty() {
            format!("{} · {} ms", res.model, res.elapsed_ms)
        } else if res.elapsed_ms > 0 {
            format!("{} ms", res.elapsed_ms)
        } else {
            res.model.clone()
        }
    } else {
        String::new()
    };

    let top_extra = if prev_natural_h > 0.0 && min_band_h > prev_natural_h {
        ((min_band_h - prev_natural_h) * 0.5).min(BAND_MAX_TOP_EXTRA)
    } else {
        0.0
    };

    let band_resp = Frame::none()
        .inner_margin(Margin {
            left: 24.0,
            right: 17.0,
            top: BAND_BASE_PAD_V + top_extra,
            bottom: BAND_BASE_PAD_V,
        })
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;

            let content_resp = ui.vertical(|ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 8.0);

                // Band header (right margin 17px + 7px Copy pill padding => text aligns at right - 24px)
                let show_meta = !meta_text.is_empty()
                    && (if is_natural_host && is_explain_host {
                        ui.available_width() >= 440.0
                    } else if is_natural_host || is_explain_host {
                        ui.available_width() >= 370.0
                    } else {
                        true
                    });
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("DeepSeek")
                            .size(12.5)
                            .strong()
                            .color(t.ink_primary),
                    );
                    if show_meta {
                        render_meta_pill(
                            ui,
                            &meta_text,
                            state.deepseek_loading,
                            t.accent_cobalt,
                            t.accent_cobalt_soft,
                            t,
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let copied = state.is_copied("deepseek");
                        let label = if copied { "Copied ✓" } else { "Copy" };
                        if subtle_action_button(ui, label, copied, t)
                            .on_hover_text("Copy DeepSeek translation")
                            .clicked()
                            && !copy_payload.is_empty()
                        {
                            state.mark_copied("deepseek");
                            actions.push(PopoverAction::CopyText(copy_payload.clone()));
                        }
                        if is_natural_host {
                            render_natural_trigger_button(ui, state, t, actions);
                        }
                        if is_explain_host {
                            render_explain_trigger_button(ui, state, t, actions);
                        }
                    });
                });

                // Band body (inset 7px on right => symmetric 24px left / 24px right text column)
                Frame::none()
                    .inner_margin(Margin {
                        left: 0.0,
                        right: 7.0,
                        top: 0.0,
                        bottom: 0.0,
                    })
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 8.0);

                        if state.deepseek_loading {
                            if state.deepseek_streaming_text.is_empty() {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    paint_pulsing_dots(ctx, ui, t.accent_cobalt);
                                    ui.label(
                                        RichText::new("Translating…")
                                            .size(status_px)
                                            .color(t.ink_muted),
                                    );
                                });
                            } else {
                                // Streaming text with smooth blinking Cobalt cursor
                                let time = ctx.input(|i| i.time);
                                let pulse = (((time * 5.2).sin() * 0.5) + 0.5) as f32;
                                let cursor_alpha = (95.0 + pulse * 160.0).round() as u8;
                                let cursor_color = Color32::from_rgba_unmultiplied(
                                    t.accent_cobalt.r(),
                                    t.accent_cobalt.g(),
                                    t.accent_cobalt.b(),
                                    cursor_alpha,
                                );
                                ctx.request_repaint_after(Duration::from_millis(50));

                                let mut job = LayoutJob::default();
                                job.wrap.max_width = ui.available_width();
                                job.append(
                                    &state.deepseek_streaming_text,
                                    0.0,
                                    TextFormat {
                                        font_id: FontId::proportional(translation_px),
                                        color: t.ink_primary,
                                        line_height: Some(translation_px * 1.48),
                                        ..Default::default()
                                    },
                                );
                                job.append(
                                    " ▍",
                                    0.0,
                                    TextFormat {
                                        font_id: FontId::proportional(translation_px),
                                        color: cursor_color,
                                        line_height: Some(translation_px * 1.48),
                                        ..Default::default()
                                    },
                                );
                                ui.add(Label::new(job).wrap().selectable(true));
                            }
                        } else if let Some(res) = &state.deepseek_result {
                            if let Some(err) = &res.error {
                                render_error_callout(ui, err, status_px, t);
                            } else if !res.translation.is_empty() {
                                let job = build_readable_job(
                                    &res.translation,
                                    ui.available_width(),
                                    translation_px,
                                    t.ink_primary,
                                    1.48,
                                );
                                ui.add(Label::new(job).wrap().selectable(true));
                            } else {
                                ui.label(
                                    RichText::new("No translation returned.")
                                        .size(status_px)
                                        .color(t.ink_muted),
                                );
                            }
                        } else {
                            ui.label(
                                RichText::new("Press Enter to translate.")
                                    .size(status_px)
                                    .color(t.ink_muted),
                            );
                        }

                        if is_natural_host && (state.natural_expanded || state.natural_loading) {
                            render_natural_english_section(ctx, ui, state, base_px, t, actions);
                        }
                        if is_explain_host && (state.explain_expanded || state.explain_loading) {
                            render_explain_sentence_section(ctx, ui, state, base_px, t, actions);
                        }
                    });
            });

            let natural_h = content_resp.response.rect.height() + BAND_BASE_PAD_V * 2.0;
            let bottom_extra = (min_band_h - natural_h - top_extra).max(0.0);
            if bottom_extra > 0.0 {
                ui.add_space(bottom_extra);
            }
            (natural_h, content_resp.response.rect)
        });

    let (natural_h, content_rect) = band_resp.inner;
    paint_left_accent_bar(
        ui,
        band_resp.response.rect.left(),
        content_rect,
        t.accent_cobalt,
    );
    natural_h
}

#[allow(clippy::too_many_arguments)]
fn render_youdao_band(
    ctx: &Context,
    ui: &mut Ui,
    state: &mut PopoverState,
    base_px: f32,
    min_band_h: f32,
    prev_natural_h: f32,
    is_natural_host: bool,
    is_explain_host: bool,
    t: &ThemeTokens,
    actions: &mut Vec<PopoverAction>,
) -> f32 {
    let headword_px = base_px + 6.0;
    let translation_px = base_px + 0.5;
    let def_px = (base_px - 0.5).max(11.0);
    let example_src_px = (base_px - 1.0).max(11.0);
    let example_tgt_px = (base_px - 1.5).max(10.5);
    let web_px = (base_px - 1.5).max(11.0);
    let forms_px = (base_px - 2.0).max(10.5);
    let status_px = (base_px - 1.0).max(11.0);

    let copy_payload = state
        .youdao_result
        .as_ref()
        .map(YoudaoDictResult::primary_copy_text)
        .unwrap_or_default();

    let meta_text = if state.youdao_loading {
        "looking up…".to_owned()
    } else if let Some(res) = &state.youdao_result {
        if res.elapsed_ms > 0 {
            format!("{} ms", res.elapsed_ms)
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    let top_extra = if prev_natural_h > 0.0 && min_band_h > prev_natural_h {
        ((min_band_h - prev_natural_h) * 0.5).min(BAND_MAX_TOP_EXTRA)
    } else {
        0.0
    };

    let band_resp = Frame::none()
        .inner_margin(Margin {
            left: 24.0,
            right: 17.0,
            top: BAND_BASE_PAD_V + top_extra,
            bottom: BAND_BASE_PAD_V,
        })
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;

            let content_resp = ui.vertical(|ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 8.0);

                // Band header (right margin 17px + 7px Copy pill padding => text aligns at right - 24px)
                let show_meta = !meta_text.is_empty()
                    && (if is_natural_host && is_explain_host {
                        ui.available_width() >= 440.0
                    } else if is_natural_host || is_explain_host {
                        ui.available_width() >= 370.0
                    } else {
                        true
                    });
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Youdao Dictionary")
                            .size(12.5)
                            .strong()
                            .color(t.ink_primary),
                    );
                    if show_meta {
                        render_meta_pill(
                            ui,
                            &meta_text,
                            state.youdao_loading,
                            t.accent_jade,
                            t.accent_jade_soft,
                            t,
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let copied = state.is_copied("youdao");
                        let label = if copied { "Copied ✓" } else { "Copy" };
                        if subtle_action_button(ui, label, copied, t)
                            .on_hover_text("Copy dictionary result")
                            .clicked()
                            && !copy_payload.is_empty()
                        {
                            state.mark_copied("youdao");
                            actions.push(PopoverAction::CopyText(copy_payload.clone()));
                        }
                        if is_natural_host {
                            render_natural_trigger_button(ui, state, t, actions);
                        }
                        if is_explain_host {
                            render_explain_trigger_button(ui, state, t, actions);
                        }
                    });
                });

                // Band body (inset 7px on right => symmetric 24px left / 24px right text column)
                Frame::none()
                    .inner_margin(Margin {
                        left: 0.0,
                        right: 7.0,
                        top: 0.0,
                        bottom: 0.0,
                    })
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 8.0);

                        if state.youdao_loading {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                paint_pulsing_dots(ctx, ui, t.accent_jade);
                                ui.label(
                                    RichText::new("Looking up dictionary…")
                                        .size(status_px)
                                        .color(t.ink_muted),
                                );
                            });
                            if is_natural_host && (state.natural_expanded || state.natural_loading) {
                                render_natural_english_section(ctx, ui, state, base_px, t, actions);
                            }
                            if is_explain_host && (state.explain_expanded || state.explain_loading) {
                                render_explain_sentence_section(ctx, ui, state, base_px, t, actions);
                            }
                            return;
                        }

                        let Some(res) = state.youdao_result.clone() else {
                            ui.label(
                                RichText::new("Dictionary lookup appears here.")
                                    .size(status_px)
                                    .color(t.ink_muted),
                            );
                            if is_natural_host && (state.natural_expanded || state.natural_loading) {
                                render_natural_english_section(ctx, ui, state, base_px, t, actions);
                            }
                            if is_explain_host && (state.explain_expanded || state.explain_loading) {
                                render_explain_sentence_section(ctx, ui, state, base_px, t, actions);
                            }
                            return;
                        };

                        if let Some(err) = &res.error {
                            render_error_callout(ui, err, status_px, t);
                            if is_natural_host && (state.natural_expanded || state.natural_loading) {
                                render_natural_english_section(ctx, ui, state, base_px, t, actions);
                            }
                            if is_explain_host && (state.explain_expanded || state.explain_loading) {
                                render_explain_sentence_section(ctx, ui, state, base_px, t, actions);
                            }
                            return;
                        }

                        let mut rendered_anything = false;

                        // 1. Prominent headword
                        if !res.headword.is_empty() {
                            ui.add(
                                Label::new(
                                    RichText::new(&res.headword)
                                        .size(headword_px)
                                        .strong()
                                        .color(t.ink_primary),
                                )
                                .wrap()
                                .selectable(true),
                            );
                            rendered_anything = true;
                        }

            // 2. US / UK clickable phonetic audio pills
            let has_us = !res.us_phonetic.is_empty() || !res.us_audio_url.is_empty();
            let has_uk = !res.uk_phonetic.is_empty() || !res.uk_audio_url.is_empty();
            if has_us || has_uk {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 5.0);
                    if has_us {
                        if render_phonetic_chip(
                            ui,
                            "US",
                            &res.us_phonetic,
                            !res.us_audio_url.is_empty(),
                            t,
                        )
                        .on_hover_text("Play US pronunciation")
                        .clicked()
                            && !res.us_audio_url.is_empty()
                        {
                            actions.push(PopoverAction::RequestAudio(res.us_audio_url.clone()));
                        }
                    }
                    if has_uk {
                        if render_phonetic_chip(
                            ui,
                            "UK",
                            &res.uk_phonetic,
                            !res.uk_audio_url.is_empty(),
                            t,
                        )
                        .on_hover_text("Play UK pronunciation")
                        .clicked()
                            && !res.uk_audio_url.is_empty()
                        {
                            actions.push(PopoverAction::RequestAudio(res.uk_audio_url.clone()));
                        }
                    }
                });
                rendered_anything = true;
            }

            // 3. Structured definitions with Jade-tinted Part-of-Speech pills
            if !res.definitions.is_empty() {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 5.5;
                    for defn in &res.definitions {
                        if let Some((pos, body)) = split_pos_prefix(defn) {
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = 7.0;
                                render_pos_pill(ui, pos, (def_px - 2.0).max(10.0), t);
                                let body_w = ui.available_width().max(80.0);
                                let job = build_readable_job(
                                    body,
                                    body_w,
                                    def_px,
                                    t.ink_primary,
                                    1.42,
                                );
                                ui.add(Label::new(job).wrap().selectable(true));
                            });
                        } else {
                            let job = build_readable_job(
                                defn,
                                ui.available_width(),
                                def_px,
                                t.ink_primary,
                                1.42,
                            );
                            ui.add(Label::new(job).wrap().selectable(true));
                        }
                    }
                });
                rendered_anything = true;
            }

            // 4. Sentence translation
            if !res.sentence_translation.is_empty() {
                let job = build_readable_job(
                    &res.sentence_translation,
                    ui.available_width(),
                    translation_px,
                    t.ink_primary,
                    1.48,
                );
                ui.add(Label::new(job).wrap().selectable(true));
                rendered_anything = true;
            }

            // 5. Exam Tag badges (CET4, CET6, IELTS, TOEFL, GRE, ...)
            if !res.exam_tags.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
                    for tag in &res.exam_tags {
                        Frame::none()
                            .fill(t.accent_jade_soft)
                            .stroke(Stroke::new(1.0_f32, t.jade_border))
                            .rounding(Rounding::same(5.0))
                            .inner_margin(Margin::symmetric(6.5, 2.0))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(tag)
                                        .size(10.5)
                                        .strong()
                                        .color(t.accent_jade),
                                );
                            });
                    }
                });
                rendered_anything = true;
            }

            // 6. Tidy Word Forms chips row
            let valid_forms: Vec<(&String, &String)> = res
                .word_forms
                .iter()
                .filter(|(_, val)| !val.is_empty())
                .map(|(k, v)| (k, v))
                .collect();
            if !valid_forms.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                    for (name, val) in valid_forms {
                        Frame::none()
                            .fill(t.canvas)
                            .stroke(Stroke::new(1.0_f32, t.border_subtle))
                            .rounding(Rounding::same(5.0))
                            .inner_margin(Margin::symmetric(6.5, 2.0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    ui.label(
                                        RichText::new(name).size(forms_px).color(t.ink_muted),
                                    );
                                    ui.add(
                                        Label::new(
                                            RichText::new(val)
                                                .size(forms_px)
                                                .color(t.ink_primary),
                                        )
                                        .selectable(true),
                                    );
                                });
                            });
                    }
                });
                rendered_anything = true;
            }

            // 7. Web Translations section (when definitions are empty or brief)
            if !res.web_translations.is_empty() && res.definitions.len() <= 2 {
                let preview: Vec<&str> = res
                    .web_translations
                    .iter()
                    .take(4)
                    .map(String::as_str)
                    .collect();
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    Frame::none()
                        .fill(t.canvas)
                        .stroke(Stroke::new(1.0_f32, t.border_subtle))
                        .rounding(Rounding::same(4.0))
                        .inner_margin(Margin::symmetric(5.0, 1.0))
                        .show(ui, |ui| {
                            ui.label(RichText::new("Web").size(10.5).strong().color(t.ink_muted));
                        });
                    let job = build_readable_job(
                        &preview.join(" · "),
                        ui.available_width().max(80.0),
                        web_px,
                        t.ink_secondary,
                        1.4,
                    );
                    ui.add(Label::new(job).wrap().selectable(true));
                });
                rendered_anything = true;
            }

            // 8. Collapsible Bilingual Examples with subtle Jade left quote bar
            if !res.examples.is_empty() {
                let count = res.examples.len();
                let toggle_label = format!("Bilingual examples ({count})");
                if render_examples_toggle(ui, &toggle_label, state.examples_expanded, t).clicked() {
                    state.examples_expanded = !state.examples_expanded;
                }

                if state.examples_expanded {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 7.0;
                        for ex in &res.examples {
                            let ex_resp = Frame::none()
                                .inner_margin(Margin {
                                    left: 10.0,
                                    right: 2.0,
                                    top: 1.5,
                                    bottom: 1.5,
                                })
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    ui.spacing_mut().item_spacing.y = 2.5;
                                    let src_job = build_readable_job(
                                        &ex.source,
                                        ui.available_width(),
                                        example_src_px,
                                        t.ink_primary,
                                        1.42,
                                    );
                                    ui.add(Label::new(src_job).wrap().selectable(true));
                                    if !ex.target.is_empty() {
                                        let tgt_job = build_readable_job(
                                            &ex.target,
                                            ui.available_width(),
                                            example_tgt_px,
                                            t.ink_secondary,
                                            1.4,
                                        );
                                        ui.add(Label::new(tgt_job).wrap().selectable(true));
                                    }
                                });
                            let r = ex_resp.response.rect;
                            let quote_bar = Rect::from_min_max(
                                Pos2::new(r.left() + 1.0, r.top() + 2.0),
                                Pos2::new(r.left() + 3.0, (r.bottom() - 2.0).max(r.top() + 10.0)),
                            );
                            ui.painter()
                                .rect_filled(quote_bar, Rounding::same(1.0), t.jade_border);
                        }
                    });
                }
                rendered_anything = true;
            }

            if !rendered_anything {
                ui.label(
                    RichText::new("No dictionary entry found.")
                        .size(status_px)
                        .color(t.ink_muted),
                );
            }

            if is_natural_host && (state.natural_expanded || state.natural_loading) {
                render_natural_english_section(ctx, ui, state, base_px, t, actions);
            }
            if is_explain_host && (state.explain_expanded || state.explain_loading) {
                render_explain_sentence_section(ctx, ui, state, base_px, t, actions);
            }
                    });
            });

            let natural_h = content_resp.response.rect.height() + BAND_BASE_PAD_V * 2.0;
            let bottom_extra = (min_band_h - natural_h - top_extra).max(0.0);
            if bottom_extra > 0.0 {
                ui.add_space(bottom_extra);
            }
            (natural_h, content_resp.response.rect)
        });

    let (natural_h, content_rect) = band_resp.inner;
    paint_left_accent_bar(
        ui,
        band_resp.response.rect.left(),
        content_rect,
        t.accent_jade,
    );
    natural_h
}

#[allow(clippy::too_many_arguments)]
fn render_free_service_band(
    ctx: &Context,
    ui: &mut Ui,
    state: &mut PopoverState,
    service: FreeServiceKind,
    base_px: f32,
    min_band_h: f32,
    prev_natural_h: f32,
    is_natural_host: bool,
    is_explain_host: bool,
    t: &ThemeTokens,
    actions: &mut Vec<PopoverAction>,
) -> f32 {
    let idx = free_idx(service);
    let loading = state.free_loading[idx];
    let result = state.free_results[idx].clone();
    let translation_px = base_px + 0.5;
    let status_px = (base_px - 1.0).max(11.0);

    let (accent, accent_soft, _) = service_palette(
        match service {
            FreeServiceKind::Google => TranslationService::Google,
            FreeServiceKind::Bing => TranslationService::Bing,
            FreeServiceKind::MyMemory => TranslationService::MyMemory,
        },
        t,
    );

    let copy_payload = result
        .as_ref()
        .filter(|r| r.error.is_none())
        .map(|r| r.translation.clone())
        .unwrap_or_default();

    let meta_text = if loading {
        "translating…".to_owned()
    } else if let Some(res) = &result {
        if res.elapsed_ms > 0 {
            format!("Free · {} ms", res.elapsed_ms)
        } else {
            "Free".to_owned()
        }
    } else {
        "Free".to_owned()
    };

    let top_extra = if prev_natural_h > 0.0 && min_band_h > prev_natural_h {
        ((min_band_h - prev_natural_h) * 0.5).min(BAND_MAX_TOP_EXTRA)
    } else {
        0.0
    };

    let copy_key = service.id();
    let band_resp = Frame::none()
        .inner_margin(Margin {
            left: 24.0,
            right: 17.0,
            top: BAND_BASE_PAD_V + top_extra,
            bottom: BAND_BASE_PAD_V,
        })
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;

            let content_resp = ui.vertical(|ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 8.0);

                // Band header
                let show_meta = !meta_text.is_empty()
                    && (if is_natural_host && is_explain_host {
                        ui.available_width() >= 440.0
                    } else if is_natural_host || is_explain_host {
                        ui.available_width() >= 370.0
                    } else {
                        true
                    });
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(service.display_name())
                            .size(12.5)
                            .strong()
                            .color(t.ink_primary),
                    );
                    if show_meta {
                        render_meta_pill(ui, &meta_text, loading, accent, accent_soft, t);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let copied = state.is_copied(copy_key);
                        let label = if copied { "Copied ✓" } else { "Copy" };
                        if subtle_action_button(ui, label, copied, t)
                            .on_hover_text(format!("Copy {} translation", service.display_name()))
                            .clicked()
                            && !copy_payload.is_empty()
                        {
                            state.mark_copied(copy_key);
                            actions.push(PopoverAction::CopyText(copy_payload.clone()));
                        }
                        if is_natural_host {
                            render_natural_trigger_button(ui, state, t, actions);
                        }
                        if is_explain_host {
                            render_explain_trigger_button(ui, state, t, actions);
                        }
                    });
                });

                // Band body
                Frame::none()
                    .inner_margin(Margin {
                        left: 0.0,
                        right: 7.0,
                        top: 0.0,
                        bottom: 0.0,
                    })
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 8.0);

                        if loading {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                paint_pulsing_dots(ctx, ui, accent);
                                ui.label(
                                    RichText::new("Translating…")
                                        .size(status_px)
                                        .color(t.ink_muted),
                                );
                            });
                        } else if let Some(res) = &result {
                            if let Some(err) = &res.error {
                                render_error_callout(ui, err, status_px, t);
                            } else if !res.translation.is_empty() {
                                let job = build_readable_job(
                                    &res.translation,
                                    ui.available_width(),
                                    translation_px,
                                    t.ink_primary,
                                    1.48,
                                );
                                ui.add(Label::new(job).wrap().selectable(true));
                            } else {
                                ui.label(
                                    RichText::new("No translation returned.")
                                        .size(status_px)
                                        .color(t.ink_muted),
                                );
                            }
                        } else {
                            ui.label(
                                RichText::new("Press Enter to translate.")
                                    .size(status_px)
                                    .color(t.ink_muted),
                            );
                        }

                        if is_natural_host && (state.natural_expanded || state.natural_loading) {
                            render_natural_english_section(ctx, ui, state, base_px, t, actions);
                        }
                        if is_explain_host && (state.explain_expanded || state.explain_loading) {
                            render_explain_sentence_section(ctx, ui, state, base_px, t, actions);
                        }
                    });
            });

            let natural_h = content_resp.response.rect.height() + BAND_BASE_PAD_V * 2.0;
            let bottom_extra = (min_band_h - natural_h - top_extra).max(0.0);
            if bottom_extra > 0.0 {
                ui.add_space(bottom_extra);
            }
            (natural_h, content_resp.response.rect)
        });

    let (natural_h, content_rect) = band_resp.inner;
    paint_left_accent_bar(ui, band_resp.response.rect.left(), content_rect, accent);
    natural_h
}

fn trigger_or_toggle_natural_english(
    state: &mut PopoverState,
    actions: &mut Vec<PopoverAction>,
) {
    if state.natural_loading {
        return;
    }
    let current_query = state.translated_query.trim();
    if current_query.is_empty() {
        return;
    }

    let has_matching_valid_result = state.natural_result.as_ref().is_some_and(|r| {
        r.error.is_none()
            && (!r.variants.is_empty() || !r.raw_text.is_empty())
            && r.query == current_query
    });

    if state.natural_expanded {
        state.natural_expanded = false;
    } else {
        state.natural_expanded = true;
        if !has_matching_valid_result {
            actions.push(PopoverAction::RequestNaturalEnglish);
        }
    }
}

fn render_natural_trigger_button(
    ui: &mut Ui,
    state: &mut PopoverState,
    t: &ThemeTokens,
    actions: &mut Vec<PopoverAction>,
) {
    let active = state.natural_expanded || state.natural_loading;
    let label = if state.natural_loading {
        "Natural EN…"
    } else {
        "Natural EN"
    };
    let font = FontId::proportional(11.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), t.accent_cobalt);
    let size = Vec2::new(galley.size().x + 14.0, 22.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    let (bg, border, fg) = if active {
        if resp.is_pointer_button_down_on() {
            (t.surface_pressed, t.accent_cobalt, t.accent_cobalt)
        } else if resp.hovered() {
            (t.accent_cobalt_soft, t.accent_cobalt, t.accent_cobalt)
        } else {
            (t.accent_cobalt_soft, t.cobalt_border, t.accent_cobalt)
        }
    } else if resp.is_pointer_button_down_on() {
        (t.surface_pressed, t.accent_cobalt, t.accent_cobalt)
    } else if resp.hovered() {
        (t.accent_cobalt_soft, t.cobalt_border, t.accent_cobalt)
    } else {
        (t.canvas, t.border, t.ink_secondary)
    };

    ui.painter().rect_filled(rect, Rounding::same(6.0), bg);
    ui.painter()
        .rect_stroke(rect, Rounding::same(6.0), Stroke::new(1.0_f32, border));
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, label, font, fg);

    let tip = if state.natural_loading {
        "Generating natural English versions…"
    } else if state.natural_expanded {
        "Hide natural English versions"
    } else {
        "Show natural English versions (Casual / Natural / Professional)"
    };
    if resp.on_hover_text(tip).clicked() {
        trigger_or_toggle_natural_english(state, actions);
    }
}

fn natural_style_palette(style: &str, t: &ThemeTokens) -> (Color32, Color32, Color32) {
    match style.to_ascii_lowercase().as_str() {
        "casual" => (t.accent_jade, t.accent_jade_soft, t.jade_border),
        "natural" => (t.accent_cobalt, t.accent_cobalt_soft, t.cobalt_border),
        "professional" => (
            t.accent_mymemory,
            t.accent_mymemory_soft,
            t.mymemory_border,
        ),
        _ => (t.accent_google, t.accent_google_soft, t.google_border),
    }
}

fn render_natural_style_pill(ui: &mut Ui, style: &str, t: &ThemeTokens) {
    let (fg, bg, border) = natural_style_palette(style, t);
    Frame::none()
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, border))
        .rounding(Rounding::same(4.5))
        .inner_margin(Margin::symmetric(6.5, 1.5))
        .show(ui, |ui| {
            ui.label(RichText::new(style).size(10.5).strong().color(fg));
        });
}

fn natural_variant_copy_key(idx: usize, style: &str) -> String {
    format!("natural_{idx}_{}", style.to_ascii_lowercase())
}

fn render_natural_variant_row(
    ui: &mut Ui,
    variant: &NaturalEnglishVariant,
    text_px: f32,
    streaming_cursor: Option<Color32>,
    copied: bool,
    t: &ThemeTokens,
) -> bool {
    let mut copy_clicked = false;
    Frame::none()
        .fill(t.canvas)
        .stroke(Stroke::new(1.0_f32, t.border_subtle))
        .rounding(Rounding::same(7.0))
        .inner_margin(Margin::symmetric(9.0, 6.5))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                render_natural_style_pill(ui, &variant.style, t);

                let can_copy = streaming_cursor.is_none() && !variant.text.trim().is_empty();
                let copy_slot_w = if can_copy {
                    let copied_w = ui
                        .painter()
                        .layout_no_wrap(
                            "Copied ✓".to_owned(),
                            FontId::proportional(11.5),
                            t.accent_jade,
                        )
                        .size()
                        .x
                        + 14.0;
                    copied_w.max(58.0)
                } else {
                    0.0
                };
                let reserved_right = if can_copy { copy_slot_w + 8.0 } else { 0.0 };
                let text_w = (ui.available_width() - reserved_right).max(80.0);

                let mut job = LayoutJob::default();
                job.wrap.max_width = text_w;
                job.append(
                    &variant.text,
                    0.0,
                    TextFormat {
                        font_id: FontId::proportional(text_px),
                        color: t.ink_primary,
                        line_height: Some(text_px * 1.44),
                        ..Default::default()
                    },
                );
                if let Some(cursor_color) = streaming_cursor {
                    job.append(
                        " ▍",
                        0.0,
                        TextFormat {
                            font_id: FontId::proportional(text_px),
                            color: cursor_color,
                            line_height: Some(text_px * 1.44),
                            ..Default::default()
                        },
                    );
                }
                ui.allocate_ui_with_layout(
                    Vec2::new(text_w, 0.0),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        ui.set_width(text_w);
                        ui.add(Label::new(job).wrap().selectable(true));
                    },
                );

                if can_copy {
                    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                        let label = if copied { "Copied ✓" } else { "Copy" };
                        let btn = subtle_action_button(ui, label, copied, t)
                            .on_hover_text(format!("Copy {} version", variant.style));
                        #[cfg(test)]
                        {
                            ui.ctx().memory_mut(|m| {
                                m.data.insert_temp(
                                    egui::Id::new(("nat_copy_rect", &variant.style)),
                                    btn.rect,
                                );
                            });
                        }
                        if btn.clicked() {
                            copy_clicked = true;
                        }
                    });
                }
            });
        });
    copy_clicked
}

fn render_natural_english_section(
    ctx: &Context,
    ui: &mut Ui,
    state: &mut PopoverState,
    base_px: f32,
    t: &ThemeTokens,
    actions: &mut Vec<PopoverAction>,
) {
    let text_px = base_px;
    let status_px = (base_px - 1.0).max(11.0);

    ui.add_space(4.0);
    paint_hairline(ui, t.border_subtle);
    ui.add_space(6.0);

    let meta_text = if state.natural_loading {
        if state.natural_streaming_text.is_empty() {
            "thinking…".to_owned()
        } else {
            "streaming…".to_owned()
        }
    } else if let Some(res) = &state.natural_result {
        if res.elapsed_ms > 0 && !res.model.is_empty() {
            format!("{} · {} ms", res.model, res.elapsed_ms)
        } else if res.elapsed_ms > 0 {
            format!("{} ms", res.elapsed_ms)
        } else {
            res.model.clone()
        }
    } else {
        String::new()
    };

    let can_retry = !state.natural_loading
        && state.natural_result.as_ref().is_some_and(|r| {
            r.error.is_some() || (r.variants.is_empty() && r.raw_text.is_empty())
        });

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(
            RichText::new("Natural English")
                .size(11.5)
                .strong()
                .color(t.ink_secondary),
        );
        if !meta_text.is_empty() {
            render_meta_pill(
                ui,
                &meta_text,
                state.natural_loading,
                t.accent_cobalt,
                t.accent_cobalt_soft,
                t,
            );
        }
        if can_retry {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if subtle_action_button(ui, "Retry", false, t)
                    .on_hover_text("Retry generating natural English versions")
                    .clicked()
                {
                    actions.push(PopoverAction::RequestNaturalEnglish);
                }
            });
        }
    });

    if state.natural_loading {
        if state.natural_streaming_text.is_empty() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                paint_pulsing_dots(ctx, ui, t.accent_cobalt);
                ui.label(
                    RichText::new("Generating natural versions…")
                        .size(status_px)
                        .color(t.ink_muted),
                );
            });
        } else {
            let time = ctx.input(|i| i.time);
            let pulse = (((time * 5.2).sin() * 0.5) + 0.5) as f32;
            let cursor_alpha = (95.0 + pulse * 160.0).round() as u8;
            let cursor_color = Color32::from_rgba_unmultiplied(
                t.accent_cobalt.r(),
                t.accent_cobalt.g(),
                t.accent_cobalt.b(),
                cursor_alpha,
            );
            ctx.request_repaint_after(Duration::from_millis(50));

            let partial_variants = parse_natural_english_variants(&state.natural_streaming_text);
            if !partial_variants.is_empty() {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    let last_idx = partial_variants.len() - 1;
                    for (idx, variant) in partial_variants.iter().enumerate() {
                        let cursor = if idx == last_idx {
                            Some(cursor_color)
                        } else {
                            None
                        };
                        let copy_key = natural_variant_copy_key(idx, &variant.style);
                        let copied = state.is_copied(&copy_key);
                        if render_natural_variant_row(ui, variant, text_px, cursor, copied, t) {
                            let payload = variant.text.trim().to_owned();
                            if !payload.is_empty() {
                                state.mark_copied(&copy_key);
                                actions.push(PopoverAction::CopyText(payload));
                            }
                        }
                    }
                });
            } else {
                let mut job = LayoutJob::default();
                job.wrap.max_width = ui.available_width().max(80.0);
                job.append(
                    &state.natural_streaming_text,
                    0.0,
                    TextFormat {
                        font_id: FontId::proportional(text_px),
                        color: t.ink_primary,
                        line_height: Some(text_px * 1.44),
                        ..Default::default()
                    },
                );
                job.append(
                    " ▍",
                    0.0,
                    TextFormat {
                        font_id: FontId::proportional(text_px),
                        color: cursor_color,
                        line_height: Some(text_px * 1.44),
                        ..Default::default()
                    },
                );
                ui.add(Label::new(job).wrap().selectable(true));
            }
        }
    } else if let Some(res) = state.natural_result.clone() {
        if let Some(err) = &res.error {
            render_error_callout(ui, err, status_px, t);
        } else if !res.variants.is_empty() {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                for (idx, variant) in res.variants.iter().enumerate() {
                    let copy_key = natural_variant_copy_key(idx, &variant.style);
                    let copied = state.is_copied(&copy_key);
                    if render_natural_variant_row(ui, variant, text_px, None, copied, t) {
                        let payload = variant.text.trim().to_owned();
                        if !payload.is_empty() {
                            state.mark_copied(&copy_key);
                            actions.push(PopoverAction::CopyText(payload));
                        }
                    }
                }
            });
        } else if !res.raw_text.is_empty() {
            let job = build_readable_job(
                &res.raw_text,
                ui.available_width(),
                text_px,
                t.ink_primary,
                1.44,
            );
            ui.add(Label::new(job).wrap().selectable(true));
        } else {
            ui.label(
                RichText::new("No natural versions returned.")
                    .size(status_px)
                    .color(t.ink_muted),
            );
        }
    }
}

fn trigger_or_toggle_explain_sentence(
    state: &mut PopoverState,
    actions: &mut Vec<PopoverAction>,
) {
    if state.explain_loading {
        return;
    }
    let current_query = state.translated_query.trim();
    if current_query.is_empty() {
        return;
    }

    let has_matching_valid_result = state.explain_error.is_none()
        && !state.explain_text.is_empty()
        && state.explain_query == current_query;

    if state.explain_expanded {
        state.explain_expanded = false;
    } else {
        state.explain_expanded = true;
        if !has_matching_valid_result {
            actions.push(PopoverAction::RequestExplainSentence);
        }
    }
}

fn render_explain_trigger_button(
    ui: &mut Ui,
    state: &mut PopoverState,
    t: &ThemeTokens,
    actions: &mut Vec<PopoverAction>,
) {
    let active = state.explain_expanded || state.explain_loading;
    let label = if state.explain_loading {
        "Explain…"
    } else {
        "Explain"
    };
    let font = FontId::proportional(11.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), t.accent_jade);
    let size = Vec2::new(galley.size().x + 14.0, 22.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    let (bg, border, fg) = if active {
        if resp.is_pointer_button_down_on() {
            (t.surface_pressed, t.accent_jade, t.accent_jade)
        } else if resp.hovered() {
            (t.accent_jade_soft, t.accent_jade, t.accent_jade)
        } else {
            (t.accent_jade_soft, t.jade_border, t.accent_jade)
        }
    } else if resp.is_pointer_button_down_on() {
        (t.surface_pressed, t.accent_jade, t.accent_jade)
    } else if resp.hovered() {
        (t.accent_jade_soft, t.jade_border, t.accent_jade)
    } else {
        (t.canvas, t.border, t.ink_secondary)
    };

    ui.painter().rect_filled(rect, Rounding::same(6.0), bg);
    ui.painter()
        .rect_stroke(rect, Rounding::same(6.0), Stroke::new(1.0_f32, border));
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, label, font, fg);

    let tip = if state.explain_loading {
        "DeepSeek is explaining this sentence…"
    } else if state.explain_expanded {
        "Hide DeepSeek explanation"
    } else {
        "Ask DeepSeek to explain this sentence, idioms, and grammar"
    };
    if resp.on_hover_text(tip).clicked() {
        trigger_or_toggle_explain_sentence(state, actions);
    }
}

fn render_explain_sentence_section(
    ctx: &Context,
    ui: &mut Ui,
    state: &mut PopoverState,
    base_px: f32,
    t: &ThemeTokens,
    actions: &mut Vec<PopoverAction>,
) {
    let text_px = (base_px - 0.5).max(12.0);
    let status_px = (base_px - 1.0).max(11.0);

    ui.add_space(4.0);
    paint_hairline(ui, t.border_subtle);
    ui.add_space(6.0);

    let meta_text = if state.explain_loading {
        if state.explain_text.is_empty() {
            "thinking…".to_owned()
        } else {
            "streaming…".to_owned()
        }
    } else if state.explain_elapsed_ms > 0 {
        format!("{} ms", state.explain_elapsed_ms)
    } else {
        String::new()
    };

    let can_retry = !state.explain_loading
        && (state.explain_error.is_some() || state.explain_text.is_empty());

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(
            RichText::new("DeepSeek Explain")
                .size(11.5)
                .strong()
                .color(t.accent_jade),
        );
        if !meta_text.is_empty() {
            render_meta_pill(
                ui,
                &meta_text,
                state.explain_loading,
                t.accent_jade,
                t.accent_jade_soft,
                t,
            );
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if !state.explain_text.is_empty() {
                let copied = state.is_copied("explain");
                let copy_lbl = if copied { "Copied ✓" } else { "Copy" };
                if subtle_action_button(ui, copy_lbl, copied, t)
                    .on_hover_text("Copy DeepSeek explanation")
                    .clicked()
                {
                    state.mark_copied("explain");
                    actions.push(PopoverAction::CopyText(state.explain_text.clone()));
                }
            }
            if can_retry {
                if subtle_action_button(ui, "Retry", false, t)
                    .on_hover_text("Retry DeepSeek explanation")
                    .clicked()
                {
                    actions.push(PopoverAction::RequestExplainSentence);
                }
            }
        });
    });

    if state.explain_loading && state.explain_text.is_empty() {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            paint_pulsing_dots(ctx, ui, t.accent_jade);
            ui.label(
                RichText::new("Explaining sentence…")
                    .size(status_px)
                    .color(t.ink_muted),
            );
        });
    } else if let Some(ref err) = state.explain_error {
        render_error_callout(ui, err, status_px, t);
    } else if !state.explain_text.is_empty() {
        Frame::none()
            .fill(t.canvas)
            .stroke(Stroke::new(1.0_f32, t.jade_border))
            .rounding(Rounding::same(7.0))
            .inner_margin(Margin::symmetric(10.0, 8.0))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                if state.explain_loading {
                    let time = ctx.input(|i| i.time);
                    let pulse = (((time * 5.2).sin() * 0.5) + 0.5) as f32;
                    let cursor_alpha = (95.0 + pulse * 160.0).round() as u8;
                    let cursor_color = Color32::from_rgba_unmultiplied(
                        t.accent_jade.r(),
                        t.accent_jade.g(),
                        t.accent_jade.b(),
                        cursor_alpha,
                    );
                    ctx.request_repaint_after(Duration::from_millis(50));

                    let mut job = LayoutJob::default();
                    job.wrap.max_width = ui.available_width().max(60.0);
                    job.append(
                        &state.explain_text,
                        0.0,
                        TextFormat {
                            font_id: FontId::proportional(text_px),
                            color: t.ink_primary,
                            line_height: Some(text_px * 1.48),
                            ..Default::default()
                        },
                    );
                    job.append(
                        " ▍",
                        0.0,
                        TextFormat {
                            font_id: FontId::proportional(text_px),
                            color: cursor_color,
                            line_height: Some(text_px * 1.48),
                            ..Default::default()
                        },
                    );
                    ui.add(Label::new(job).wrap().selectable(true));
                } else {
                    let job = build_readable_job(
                        &state.explain_text,
                        ui.available_width(),
                        text_px,
                        t.ink_primary,
                        1.48,
                    );
                    ui.add(Label::new(job).wrap().selectable(true));
                }
            });
    } else {
        ui.label(
            RichText::new("No explanation returned.")
                .size(status_px)
                .color(t.ink_muted),
        );
    }
}

fn build_readable_job(
    text: &str,
    max_width: f32,
    font_px: f32,
    color: Color32,
    line_mult: f32,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = max_width.max(40.0);
    job.append(
        text,
        0.0,
        TextFormat {
            font_id: FontId::proportional(font_px),
            color,
            line_height: Some(font_px * line_mult),
            ..Default::default()
        },
    );
    job
}

fn render_meta_pill(
    ui: &mut Ui,
    text: &str,
    active: bool,
    accent: Color32,
    accent_soft: Color32,
    t: &ThemeTokens,
) {
    let (bg, fg) = if active {
        (accent_soft, accent)
    } else {
        (t.canvas, t.ink_muted)
    };
    Frame::none()
        .fill(bg)
        .rounding(Rounding::same(4.5))
        .inner_margin(Margin::symmetric(6.0, 1.5))
        .show(ui, |ui| {
            ui.label(
                RichText::new(text)
                    .font(FontId::monospace(10.5))
                    .color(fg),
            );
        });
}

fn render_pos_pill(ui: &mut Ui, pos: &str, font_px: f32, t: &ThemeTokens) {
    Frame::none()
        .fill(t.accent_jade_soft)
        .stroke(Stroke::new(1.0_f32, t.jade_border))
        .rounding(Rounding::same(4.5))
        .inner_margin(Margin::symmetric(5.5, 1.0))
        .show(ui, |ui| {
            ui.label(
                RichText::new(pos)
                    .size(font_px)
                    .strong()
                    .italics()
                    .color(t.accent_jade),
            );
        });
}

fn render_examples_toggle(
    ui: &mut Ui,
    label: &str,
    expanded: bool,
    t: &ThemeTokens,
) -> egui::Response {
    let font = FontId::proportional(11.5);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), t.accent_jade);
    let chevron_w = 13.0;
    let size = Vec2::new(galley.size().x + 14.0 + chevron_w, 22.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    let bg = if resp.hovered() || expanded {
        t.accent_jade_soft
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, Rounding::same(5.5), bg);
    }

    // Crisp vector triangle chevron (avoids Unicode ▸/▾ tofu boxes)
    let cx = rect.left() + 10.5;
    let cy = rect.center().y;
    let tri = if expanded {
        vec![
            Pos2::new(cx - 3.5, cy - 1.8),
            Pos2::new(cx + 3.5, cy - 1.8),
            Pos2::new(cx, cy + 2.6),
        ]
    } else {
        vec![
            Pos2::new(cx - 2.0, cy - 3.5),
            Pos2::new(cx + 2.6, cy),
            Pos2::new(cx - 2.0, cy + 3.5),
        ]
    };
    ui.painter()
        .add(egui::Shape::convex_polygon(tri, t.accent_jade, Stroke::NONE));

    ui.painter().text(
        Pos2::new(rect.left() + 6.0 + chevron_w, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        t.accent_jade,
    );
    resp
}

fn render_error_callout(ui: &mut Ui, msg: &str, font_px: f32, t: &ThemeTokens) {
    Frame::none()
        .fill(t.danger_soft)
        .stroke(Stroke::new(1.0_f32, t.danger_border))
        .rounding(Rounding::same(7.0))
        .inner_margin(Margin::symmetric(10.0, 7.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let job = build_readable_job(msg, ui.available_width(), font_px, t.danger, 1.4);
            ui.add(Label::new(job).wrap().selectable(true));
        });
}

fn paint_pulsing_dots(ctx: &Context, ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(26.0, 14.0), Sense::hover());
    let time = ctx.input(|i| i.time);
    ctx.request_repaint_after(Duration::from_millis(33));

    for i in 0..3 {
        let phase = (time * 5.0 - (i as f64) * 0.65).sin() as f32;
        let norm = (phase * 0.5 + 0.5).clamp(0.0, 1.0);
        let alpha = (80.0 + norm * 175.0).round() as u8;
        let radius = 2.0 + norm * 0.85;
        let y_off = -norm * 2.2 + 0.8;
        let center = Pos2::new(rect.left() + 4.0 + (i as f32) * 8.5, rect.center().y + y_off);
        let dot_color =
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha);
        ui.painter().circle_filled(center, radius, dot_color);
    }
}

fn paint_left_accent_bar(ui: &mut Ui, band_left: f32, content_rect: Rect, color: Color32) {
    let top = content_rect.top() + 1.0;
    let bottom = (content_rect.bottom() - 1.0).max(top + 16.0);
    let bar = Rect::from_min_max(
        Pos2::new(band_left + 14.0, top),
        Pos2::new(band_left + 16.5, bottom),
    );
    ui.painter().rect_filled(bar, Rounding::same(1.25), color);
}

fn subtle_action_button(
    ui: &mut Ui,
    label: &str,
    copied: bool,
    t: &ThemeTokens,
) -> egui::Response {
    let font = FontId::proportional(11.5);
    let base_fg = if copied { t.accent_jade } else { t.ink_muted };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), base_fg);
    let size = Vec2::new(galley.size().x + 14.0, 22.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    let (bg, fg) = if copied {
        (t.accent_jade_soft, t.accent_jade)
    } else if resp.is_pointer_button_down_on() {
        (t.surface_pressed, t.ink_primary)
    } else if resp.hovered() {
        (t.surface_hover, t.ink_primary)
    } else {
        (Color32::TRANSPARENT, base_fg)
    };

    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, Rounding::same(5.5), bg);
    }
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, label, font, fg);
    resp
}

fn render_phonetic_chip(
    ui: &mut Ui,
    region: &str,
    phonetic: &str,
    playable: bool,
    t: &ThemeTokens,
) -> egui::Response {
    let label = if phonetic.is_empty() {
        region.to_owned()
    } else {
        format!("{region} /{phonetic}/")
    };
    let font = FontId::monospace(11.5);
    let speaker_w = if playable { 16.0 } else { 0.0 };
    let galley = ui
        .painter()
        .layout_no_wrap(label.clone(), font.clone(), t.accent_jade);
    let size = Vec2::new(galley.size().x + 18.0 + speaker_w, 23.0);
    let sense = if playable {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, mut resp) = ui.allocate_exact_size(size, sense);
    if playable {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }

    let (bg, fg, border) = if !playable {
        (t.canvas, t.ink_secondary, t.border)
    } else if resp.hovered() || resp.is_pointer_button_down_on() {
        (t.accent_jade_soft, t.accent_jade, t.accent_jade)
    } else {
        (t.accent_jade_soft, t.accent_jade, t.jade_border)
    };

    let rounding = Rounding::same(11.5);
    if playable && resp.hovered() {
        let glow = Color32::from_rgba_unmultiplied(
            t.accent_jade.r(),
            t.accent_jade.g(),
            t.accent_jade.b(),
            28,
        );
        ui.painter()
            .rect_filled(rect.expand(1.5), Rounding::same(13.0), glow);
    }

    ui.painter().rect_filled(rect, rounding, bg);
    ui.painter()
        .rect_stroke(rect, rounding, Stroke::new(1.0_f32, border));

    let mut text_x = rect.left() + 9.0;
    if playable {
        paint_speaker_icon(
            ui.painter(),
            Pos2::new(rect.left() + 14.0, rect.center().y),
            fg,
        );
        text_x += speaker_w;
    }
    ui.painter()
        .text(Pos2::new(text_x, rect.center().y), Align2::LEFT_CENTER, label, font, fg);
    resp
}

fn paint_speaker_icon(painter: &egui::Painter, c: Pos2, color: Color32) {
    // Split speaker silhouette into convex rect + trapezoid (no concave polygon artifacts)
    let back = Rect::from_min_max(
        Pos2::new(c.x - 4.5, c.y - 1.6),
        Pos2::new(c.x - 2.2, c.y + 1.6),
    );
    painter.rect_filled(back, Rounding::same(0.5), color);
    let cone = vec![
        Pos2::new(c.x - 2.4, c.y - 1.6),
        Pos2::new(c.x + 0.2, c.y - 3.8),
        Pos2::new(c.x + 0.2, c.y + 3.8),
        Pos2::new(c.x - 2.4, c.y + 1.6),
    ];
    painter.add(egui::Shape::convex_polygon(cone, color, Stroke::NONE));

    let wave_stroke = Stroke::new(1.15_f32, color);
    for r in [2.4_f32, 4.2_f32] {
        let mut pts = Vec::with_capacity(6);
        for i in 0..=5 {
            let ang = -0.75 + (i as f32 / 5.0) * 1.5;
            pts.push(Pos2::new(c.x + 0.6 + ang.cos() * r, c.y + ang.sin() * r));
        }
        painter.add(egui::Shape::Path(PathShape::line(pts, wave_stroke)));
    }
}

/// Split a leading part-of-speech prefix such as `"n. 含义"` or `"adj. 清晰的"` into `(pos, body)`.
fn split_pos_prefix(defn: &str) -> Option<(&str, &str)> {
    let trimmed = defn.trim();
    let dot_idx = trimmed.find('.')?;
    if dot_idx == 0 || dot_idx > 6 {
        return None;
    }
    let letters = &trimmed[..dot_idx];
    if !letters.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let after_dot = &trimmed[dot_idx + 1..];
    if after_dot.is_empty() || !after_dot.starts_with(char::is_whitespace) {
        return None;
    }
    let body = after_dot.trim_start();
    if body.is_empty() {
        return None;
    }
    Some((&trimmed[..=dot_idx], body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ExampleSentence;

    #[test]
    fn lang_override_mode_cycles_and_maps_codes() {
        assert_eq!(LangOverrideMode::Auto.cycle(), LangOverrideMode::EnToZh);
        assert_eq!(LangOverrideMode::EnToZh.cycle(), LangOverrideMode::ZhToEn);
        assert_eq!(LangOverrideMode::ZhToEn.cycle(), LangOverrideMode::Auto);

        assert_eq!(LangOverrideMode::Auto.source(), LangCode::Auto);
        assert_eq!(LangOverrideMode::Auto.target(), LangCode::Auto);
        assert_eq!(LangOverrideMode::EnToZh.source(), LangCode::En);
        assert_eq!(LangOverrideMode::EnToZh.target(), LangCode::Zh);
        assert_eq!(LangOverrideMode::ZhToEn.source(), LangCode::Zh);
        assert_eq!(LangOverrideMode::ZhToEn.target(), LangCode::En);
    }

    #[test]
    fn lang_override_mode_labels_respect_active_pair() {
        assert_eq!(LangOverrideMode::Auto.label(None), "Auto (EN → 中文)");
        assert_eq!(
            LangOverrideMode::Auto.label(Some(LanguagePair::new(LangCode::Zh, LangCode::En))),
            "Auto (中文 → EN)"
        );
        assert_eq!(LangOverrideMode::EnToZh.label(None), "EN → 中文");
        assert_eq!(LangOverrideMode::ZhToEn.label(None), "中文 → EN");
    }

    #[test]
    fn popover_state_transitions_cover_ocr_deepseek_and_youdao() {
        let mut st = PopoverState::default();
        st.set_ocr_loading();
        assert!(st.ocr_loading);
        assert!(st.ocr_error.is_none());

        st.set_ocr_error("No text recognized");
        assert!(!st.ocr_loading);
        assert_eq!(st.ocr_error.as_deref(), Some("No text recognized"));

        st.lang_mode = LangOverrideMode::ZhToEn;
        st.set_query(
            "serendipity",
            LanguagePair::new(LangCode::En, LangCode::Zh),
            false,
        );
        assert_eq!(st.query_text, "serendipity");
        assert_eq!(st.lang_mode, LangOverrideMode::ZhToEn);
        assert_eq!(
            st.active_pair,
            Some(LanguagePair::new(LangCode::En, LangCode::Zh))
        );
        assert!(st.ocr_error.is_none());

        st.set_deepseek_loading();
        assert!(st.deepseek_loading);
        st.append_deepseek_chunk("意外");
        st.append_deepseek_chunk("发现");
        assert_eq!(st.deepseek_streaming_text, "意外发现");

        st.set_deepseek_result(DeepSeekResult {
            query: "serendipity".to_owned(),
            translation: "意外发现珍奇事物的运气".to_owned(),
            model: "deepseek-chat".to_owned(),
            error: None,
            elapsed_ms: 420,
            is_streaming: false,
        });
        assert!(!st.deepseek_loading);
        assert_eq!(st.deepseek_streaming_text, "意外发现珍奇事物的运气");
        assert!(st.deepseek_result.is_some());

        st.set_youdao_loading();
        assert!(st.youdao_loading);
        let mut yd = YoudaoDictResult::new("serendipity");
        yd.headword = "serendipity".to_owned();
        yd.definitions.push("n. 机缘凑巧".to_owned());
        st.set_youdao_result(yd);
        assert!(!st.youdao_loading);
        assert_eq!(st.youdao_result.as_ref().unwrap().headword, "serendipity");

        st.open_empty();
        assert!(st.query_text.is_empty());
        assert_eq!(st.lang_mode, LangOverrideMode::Auto);
        assert!(st.deepseek_result.is_none());
        assert!(st.youdao_result.is_none());
        assert!(st.focus_input_next_frame);
    }

    #[test]
    fn desired_auto_height_scales_smoothly_with_content() {
        let mut st = PopoverState::default();
        st.open_empty();
        let empty_h = st.desired_auto_height(436.0, 14, true, true);
        assert!(empty_h >= MIN_AUTO_HEIGHT && empty_h <= 280.0);

        st.set_query(
            "serendipity",
            LanguagePair::new(LangCode::En, LangCode::Zh),
            true,
        );
        st.set_deepseek_result(DeepSeekResult {
            query: "serendipity".to_owned(),
            translation: "意外发现珍奇事物的运气".to_owned(),
            model: "deepseek-chat".to_owned(),
            error: None,
            elapsed_ms: 210,
            is_streaming: false,
        });
        let mut yd = YoudaoDictResult::new("serendipity");
        yd.headword = "serendipity".to_owned();
        yd.us_phonetic = "ˌserənˈdɪpəti".to_owned();
        yd.definitions.push("n. 机缘凑巧；意外发现珍奇事物的本领".to_owned());
        yd.exam_tags.push("GRE".to_owned());
        yd.examples.push(ExampleSentence {
            source: "It was pure serendipity that we met.".to_owned(),
            target: "我们相遇纯属机缘巧合。".to_owned(),
        });
        st.set_youdao_result(yd);

        let collapsed_h = st.desired_auto_height(436.0, 14, true, true);
        assert!(collapsed_h > empty_h);

        st.examples_expanded = true;
        let expanded_h = st.desired_auto_height(436.0, 14, true, true);
        assert!(expanded_h > collapsed_h);
        assert!(expanded_h <= MAX_AUTO_HEIGHT);
    }

    #[test]
    fn split_pos_prefix_extracts_valid_part_of_speech() {
        assert_eq!(split_pos_prefix("n. 翻译；译文"), Some(("n.", "翻译；译文")));
        assert_eq!(split_pos_prefix("  adj.   clear "), Some(("adj.", "clear")));
        assert_eq!(split_pos_prefix("plain sentence without pos"), None);
        assert_eq!(split_pos_prefix("toolongword. nope"), None);
        assert_eq!(split_pos_prefix("n.no_space"), None);
    }

    #[test]
    fn source_box_max_height_scales_for_tall_windows() {
        let compact = compute_source_box_max_height(379.0, false, 2);
        assert!((compact - SOURCE_BOX_MIN_MAX_HEIGHT).abs() < 0.01);

        let tall_two = compute_source_box_max_height(803.0, false, 2);
        assert!(tall_two > 155.0 && tall_two < 175.0);

        let tall_one = compute_source_box_max_height(803.0, false, 1);
        assert!(tall_one > tall_two);

        let tall_four = compute_source_box_max_height(803.0, false, 4);
        assert!(tall_four >= SOURCE_BOX_MIN_MAX_HEIGHT && tall_four <= tall_two);
    }

    #[test]
    fn allocate_n_band_heights_distributes_evenly_without_clipping() {
        // 2 equal bands below half => exact 50/50 split
        let h2 = allocate_n_band_heights(560.0, &[230.0, 230.0]);
        assert!((h2[0] - 279.0).abs() < 0.01);
        assert!((h2[1] - 279.0).abs() < 0.01);

        // 2 unequal bands that fit together => tall keeps natural height, short absorbs slack
        let h2_uneven = allocate_n_band_heights(560.0, &[90.0, 400.0]);
        assert!((h2_uneven[0] - 158.0).abs() < 0.01);
        assert!((h2_uneven[1] - 400.0).abs() < 0.01);

        // 3 bands with one taller => water-fill raises the two shorter bands equally
        let h3 = allocate_n_band_heights(600.0, &[100.0, 100.0, 300.0]);
        assert!((h3[0] - 148.5).abs() < 0.01);
        assert!((h3[1] - 148.5).abs() < 0.01);
        assert!((h3[2] - 300.0).abs() < 0.01);

        // Overflowing combined content => all 0.0 so outer ScrollArea scrolls cleanly
        let h_over = allocate_n_band_heights(560.0, &[320.0, 320.0]);
        assert_eq!(h_over, vec![0.0, 0.0]);

        // Single provider fills available height when shorter
        let h1 = allocate_n_band_heights(560.0, &[180.0]);
        assert!((h1[0] - 559.0).abs() < 0.01);
    }

    #[test]
    fn popover_renders_and_converges_cleanly_in_tall_window() {
        let ctx = Context::default();
        let mut st = PopoverState::default();
        st.set_query(
            "Embedded app icon in glossa-rs.exe: Updated build.rs to generate and link a multi-resolution Win32 icon resource (16x16 to 128x128) with the cobalt Glossa seal into glossa-rs.exe.\nFixed Start Menu shortcut: Updated Glossa.lnk to target glossa-rs.exe --open.\nTests: cargo test -- --test-threads=1 passed (73/73).",
            LanguagePair::new(LangCode::En, LangCode::Zh),
            true,
        );
        st.set_deepseek_result(DeepSeekResult {
            query: st.query_text.clone(),
            translation: "glossa-rs.exe 中嵌入应用图标：已更新 build.rs。\n修复开始菜单快捷方式。\n测试通过。".to_owned(),
            model: "deepseek-chat".to_owned(),
            error: None,
            elapsed_ms: 900,
            is_streaming: false,
        });
        let mut yd = YoudaoDictResult::new(st.query_text.clone());
        yd.sentence_translation = "在glossa-rs.exe中嵌入应用程序图标：更新构建。\n修复了开始菜单快捷方式。\n测试通过。".to_owned();
        yd.elapsed_ms = 220;
        st.set_youdao_result(yd);
        st.set_free_result(
            FreeServiceKind::Google,
            SimpleTranslateResult {
                query: st.query_text.clone(),
                translation: "在 glossa-rs.exe 中嵌入应用图标。".to_owned(),
                engine: "Google Free".to_owned(),
                error: None,
                elapsed_ms: 180,
            },
        );

        let services = EnabledServices {
            deepseek: true,
            youdao: true,
            google: true,
            bing: false,
            mymemory: false,
        };
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(700.0, 844.0))),
            ..Default::default()
        };
        // Two frames: frame 1 measures natural heights, frame 2 settles water-filled distribution.
        let mut live_st = LiveSpeechUiState::default();
        for _ in 0..2 {
            let _ = ctx.run(raw_input.clone(), |ctx| {
                egui::CentralPanel::default()
                    .frame(Frame::none())
                    .show(ctx, |ui| {
                        let _ = render_popover(
                            ctx,
                            ui,
                            &mut st,
                            &mut live_st,
                            LivePopoverConfig::default(),
                            ThemeMode::Dark,
                            16,
                            services,
                            false,
                        );
                    });
            });
        }
        assert!(st.last_deepseek_natural_h > 40.0);
        assert!(st.last_youdao_natural_h > 40.0);
        assert!(st.last_free_natural_h[free_idx(FreeServiceKind::Google)] > 40.0);
        assert!(st.last_content_height >= MIN_AUTO_HEIGHT);
    }

    #[test]
    fn natural_english_state_toggle_and_render_under_chinese_translation() {
        let mut st = PopoverState::default();
        st.set_query(
            "I very like this movie.",
            LanguagePair::new(LangCode::En, LangCode::Zh),
            true,
        );
        st.set_deepseek_result(DeepSeekResult {
            query: st.query_text.clone(),
            translation: "我非常喜欢这部电影。".to_owned(),
            model: "deepseek-chat".to_owned(),
            error: None,
            elapsed_ms: 320,
            is_streaming: false,
        });

        // First click expands and requests Natural English
        let mut actions = Vec::new();
        trigger_or_toggle_natural_english(&mut st, &mut actions);
        assert!(st.natural_expanded);
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0], PopoverAction::RequestNaturalEnglish));

        // Stream chunks then finalize result
        st.set_natural_loading();
        st.append_natural_chunk("Casual: I'm really into this movie.\n");
        st.set_natural_result(NaturalEnglishResult {
            query: st.query_text.clone(),
            variants: vec![
                NaturalEnglishVariant {
                    style: "Casual".to_owned(),
                    text: "I'm really into this movie.".to_owned(),
                },
                NaturalEnglishVariant {
                    style: "Natural".to_owned(),
                    text: "I really like this movie.".to_owned(),
                },
                NaturalEnglishVariant {
                    style: "Professional".to_owned(),
                    text: "I thoroughly enjoyed this film.".to_owned(),
                },
            ],
            raw_text: "Casual: I'm really into this movie.".to_owned(),
            model: "deepseek-chat".to_owned(),
            error: None,
            elapsed_ms: 410,
        });

        // Render with DeepSeek enabled and verify band height grows to include Natural English
        let ctx = Context::default();
        let services = EnabledServices {
            deepseek: true,
            youdao: false,
            google: false,
            bing: false,
            mymemory: false,
        };
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(520.0, 640.0))),
            ..Default::default()
        };
        let mut live_st = LiveSpeechUiState::default();
        for _ in 0..2 {
            let _ = ctx.run(raw_input.clone(), |ctx| {
                egui::CentralPanel::default()
                    .frame(Frame::none())
                    .show(ctx, |ui| {
                        let _ = render_popover(
                            ctx,
                            ui,
                            &mut st,
                            &mut live_st,
                            LivePopoverConfig::default(),
                            ThemeMode::Light,
                            14,
                            services,
                            false,
                        );
                    });
            });
        }
        let expanded_band_h = st.last_deepseek_natural_h;
        assert!(expanded_band_h > 140.0);

        // Second click collapses without re-requesting; third click reopens from state without API call
        actions.clear();
        trigger_or_toggle_natural_english(&mut st, &mut actions);
        assert!(!st.natural_expanded);
        assert!(actions.is_empty());

        for _ in 0..2 {
            let _ = ctx.run(raw_input.clone(), |ctx| {
                egui::CentralPanel::default()
                    .frame(Frame::none())
                    .show(ctx, |ui| {
                        let _ = render_popover(
                            ctx,
                            ui,
                            &mut st,
                            &mut live_st,
                            LivePopoverConfig::default(),
                            ThemeMode::Light,
                            14,
                            services,
                            false,
                        );
                    });
            });
        }
        assert!(st.last_deepseek_natural_h < expanded_band_h);

        trigger_or_toggle_natural_english(&mut st, &mut actions);
        assert!(st.natural_expanded);
        assert!(actions.is_empty());

        // New query resets natural English state cleanly
        st.set_query(
            "Hello world",
            LanguagePair::new(LangCode::En, LangCode::Zh),
            true,
        );
        assert!(!st.natural_expanded);
        assert!(st.natural_result.is_none());

        // Error state can still be collapsed via toggle, and re-expanding requests again
        st.set_natural_result(NaturalEnglishResult {
            query: "Hello world".to_owned(),
            variants: Vec::new(),
            raw_text: String::new(),
            model: "deepseek-chat".to_owned(),
            error: Some("API key missing".to_owned()),
            elapsed_ms: 10,
        });
        assert!(st.natural_expanded);
        actions.clear();
        trigger_or_toggle_natural_english(&mut st, &mut actions);
        assert!(!st.natural_expanded);
        assert!(actions.is_empty());

        trigger_or_toggle_natural_english(&mut st, &mut actions);
        assert!(st.natural_expanded);
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0], PopoverAction::RequestNaturalEnglish));

        // Cancelling loading resets loading flag cleanly
        st.set_natural_loading();
        st.cancel_natural_loading();
        assert!(!st.natural_loading);
        assert!(!st.natural_expanded);

        // open_empty clears active_pair and translated_query
        st.open_empty();
        assert!(st.active_pair.is_none());
        assert!(st.translated_query.is_empty());
    }

    #[test]
    fn natural_english_variant_rows_expose_independent_copy_buttons() {
        let mut st = PopoverState::default();
        st.set_query(
            "I very like this movie.",
            LanguagePair::new(LangCode::En, LangCode::Zh),
            true,
        );
        st.set_deepseek_result(DeepSeekResult {
            query: st.query_text.clone(),
            translation: "我非常喜欢这部电影。".to_owned(),
            model: "deepseek-chat".to_owned(),
            error: None,
            elapsed_ms: 210,
            is_streaming: false,
        });
        st.set_natural_result(NaturalEnglishResult {
            query: st.query_text.clone(),
            variants: vec![
                NaturalEnglishVariant {
                    style: "Casual".to_owned(),
                    text: "I'm really into this movie.".to_owned(),
                },
                NaturalEnglishVariant {
                    style: "Natural".to_owned(),
                    text: "I really like this movie.".to_owned(),
                },
                NaturalEnglishVariant {
                    style: "Professional".to_owned(),
                    text: "I thoroughly enjoyed this film.".to_owned(),
                },
            ],
            raw_text: String::new(),
            model: "deepseek-chat".to_owned(),
            error: None,
            elapsed_ms: 350,
        });

        let ctx = Context::default();
        let t = tokens(ThemeMode::Dark);
        let mut copy_centers: Vec<Pos2> = Vec::new();

        // First render pass: collect the clickable Copy button positions for all 3 rows.
        let base_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(560.0, 420.0))),
            ..Default::default()
        };
        let _ = ctx.run(base_input.clone(), |ctx| {
            egui::CentralPanel::default()
                .frame(Frame::none())
                .show(ctx, |ui| {
                    let mut actions = Vec::new();
                    render_natural_english_section(ctx, ui, &mut st, 15.0, &t, &mut actions);
                });
        });

        // Locate all 3 variant rows and verify each Copy button sits on the right side of its row.
        let variants = st.natural_result.clone().unwrap().variants;
        let _ = ctx.run(base_input.clone(), |ctx| {
            egui::CentralPanel::default()
                .frame(Frame::none())
                .show(ctx, |ui| {
                    for variant in &variants {
                        let resp = ui.scope(|ui| {
                            let _ = render_natural_variant_row(ui, variant, 15.0, None, false, &t);
                        });
                        let r = resp.response.rect;
                        let btn_rect: Rect = ctx
                            .memory(|m| {
                                m.data.get_temp(egui::Id::new(("nat_copy_rect", &variant.style)))
                            })
                            .expect("copy button rect should be recorded");
                        assert!(btn_rect.left() > r.center().x, "Copy button must sit on the right half");
                        assert!(btn_rect.right() <= r.right() + 1.0, "Copy button must not overflow row");
                        copy_centers.push(btn_rect.center());
                    }
                });
        });
        assert_eq!(copy_centers.len(), 3);

        // Simulate clicking each of the 3 Copy buttons independently and verify copied payload.
        for (idx, expected) in variants.iter().enumerate() {
            let pos = copy_centers[idx];
            let mut down_input = base_input.clone();
            down_input.events = vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ];
            let mut up_input = base_input.clone();
            up_input.events = vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ];

            let mut clicked_payload: Option<String> = None;
            for inp in [down_input, up_input] {
                let _ = ctx.run(inp, |ctx| {
                    egui::CentralPanel::default()
                        .frame(Frame::none())
                        .show(ctx, |ui| {
                            for (i, variant) in variants.iter().enumerate() {
                                ui.scope(|ui| {
                                    let key = natural_variant_copy_key(i, &variant.style);
                                    let copied = st.is_copied(&key);
                                    if render_natural_variant_row(ui, variant, 15.0, None, copied, &t) {
                                        st.mark_copied(&key);
                                        clicked_payload = Some(variant.text.clone());
                                    }
                                });
                            }
                        });
                });
            }
            assert_eq!(clicked_payload.as_deref(), Some(expected.text.as_str()));
            let key = natural_variant_copy_key(idx, &expected.style);
            assert!(st.is_copied(&key));
        }
    }
}
