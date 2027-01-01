//! Real-time English speech transcription pipeline (WASAPI capture -> Adaptive VAD -> ASR).
//!
//! Strict resource lifecycle:
//! - Zero memory or threads are created until `LiveSpeechSession::start()` is explicitly called.
//! - On `stop()` / `Drop`, WASAPI capture stops immediately AND the ASR inference worker exits,
//!   dropping `MoonshineAsr` weights so all model RAM is reclaimed right away.

pub mod cloud_stt;
pub mod model_manager;
pub mod moonshine;
pub mod vad;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::models::{
    AppConfig, AppEvent, LiveAudioSource, LiveSpeechRuntimeState, SpeechEngineKind,
};
use crate::platform::audio_capture::WasapiCaptureHandle;
use crate::speech::cloud_stt::CloudSttClient;
use crate::speech::model_manager::{ensure_local_model_downloaded, inspect_local_model};
use crate::speech::moonshine::{is_valid_english_speech, MoonshineAsr};
use crate::speech::vad::{SpeechSegmenter, VadEvent};

/// Snapshot of speech settings captured when starting a `LiveSpeechSession`.
#[derive(Debug, Clone)]
pub struct LiveSpeechParams {
    pub source: LiveAudioSource,
    pub engine: SpeechEngineKind,
    pub stt_api_key: String,
    pub stt_base_url: String,
    pub stt_model: String,
}

impl LiveSpeechParams {
    pub fn from_config(cfg: &AppConfig) -> Self {
        Self {
            source: cfg.live_speech_source,
            engine: cfg.live_speech_engine,
            stt_api_key: cfg.stt_api_key.clone(),
            stt_base_url: cfg.stt_base_url.clone(),
            stt_model: cfg.stt_model.clone(),
        }
    }
}

/// Bounded queue holding finalized utterances (never dropped up to cap) plus at most one latest
/// interim snapshot (overwritten on newer snapshots so live captions never lag behind the video).
struct InferenceQueue {
    state: Mutex<QueueState>,
    cvar: Condvar,
}

struct QueueState {
    finals: std::collections::VecDeque<(u64, Vec<f32>)>,
    latest_interim: Option<(u64, Vec<f32>)>,
    closed: bool,
}

enum WorkItem {
    Final(u64, Vec<f32>),
    Interim(u64, Vec<f32>),
}

impl InferenceQueue {
    fn new() -> Self {
        Self {
            state: Mutex::new(QueueState {
                finals: std::collections::VecDeque::new(),
                latest_interim: None,
                closed: false,
            }),
            cvar: Condvar::new(),
        }
    }

    fn push_event(&self, ev: VadEvent) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return;
        }
        match ev {
            VadEvent::Interim {
                segment_id,
                samples,
            } => {
                // Only keep the freshest interim preview if no final backlog is waiting.
                guard.latest_interim = Some((segment_id, samples));
            }
            VadEvent::Final {
                segment_id,
                samples,
            } => {
                // Drop stale interim for the same segment now that it is finalized.
                if guard
                    .latest_interim
                    .as_ref()
                    .is_some_and(|(id, _)| *id == segment_id)
                {
                    guard.latest_interim = None;
                }
                // Keep backlog bounded (max 4 utterances) so live video never falls far behind.
                while guard.finals.len() >= 4 {
                    guard.finals.pop_front();
                }
                guard.finals.push_back((segment_id, samples));
            }
        }
        self.cvar.notify_one();
    }

    fn pop_blocking(&self) -> Option<WorkItem> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some((id, samples)) = guard.finals.pop_front() {
                return Some(WorkItem::Final(id, samples));
            }
            if let Some((id, samples)) = guard.latest_interim.take() {
                return Some(WorkItem::Interim(id, samples));
            }
            if guard.closed {
                return None;
            }
            guard = self.cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn close(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.closed = true;
        guard.latest_interim = None;
        guard.finals.clear();
        self.cvar.notify_all();
    }
}

/// Active live speech transcription session. Dropping or stopping immediately frees all RAM & threads.
pub struct LiveSpeechSession {
    stop: Arc<AtomicBool>,
    queue: Arc<InferenceQueue>,
    worker: Option<JoinHandle<()>>,
    params: LiveSpeechParams,
}

impl LiveSpeechSession {
    /// Start a new Live Speech session using `params`.
    ///
    /// - If `LocalMoonshine*` is chosen and not yet on disk, downloads it first with live progress.
    /// - Loads weights strictly on the worker thread; stopping frees all weights immediately.
    pub fn start(
        params: LiveSpeechParams,
        runtime: Arc<tokio::runtime::Runtime>,
        event_tx: Sender<AppEvent>,
        wake_ui: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let queue = Arc::new(InferenceQueue::new());

        let stop_w = Arc::clone(&stop);
        let queue_w = Arc::clone(&queue);
        let params_w = params.clone();

        let worker = thread::Builder::new()
            .name("GlossaLiveSpeech".to_string())
            .spawn(move || {
                run_session_worker(params_w, stop_w, queue_w, runtime, event_tx, wake_ui);
            })
            .ok();

        Self {
            stop,
            queue,
            worker,
            params,
        }
    }

    pub fn params(&self) -> &LiveSpeechParams {
        &self.params
    }

    /// Stop capture & transcription cleanly and wait for model weights to be dropped from RAM.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.queue.close();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for LiveSpeechSession {
    fn drop(&mut self) {
        self.stop();
    }
}

enum LoadedAsrBackend {
    Local(MoonshineAsr),
    Cloud(CloudSttClient),
}

static LIVE_SEGMENT_ID_COUNTER: AtomicU64 = AtomicU64::new(1);

fn emit(tx: &Sender<AppEvent>, wake: &Arc<dyn Fn() + Send + Sync>, ev: AppEvent) {
    let _ = tx.send(ev);
    wake();
}

fn run_session_worker(
    params: LiveSpeechParams,
    stop: Arc<AtomicBool>,
    queue: Arc<InferenceQueue>,
    runtime: Arc<tokio::runtime::Runtime>,
    event_tx: Sender<AppEvent>,
    wake_ui: Arc<dyn Fn() + Send + Sync>,
) {
    // 1. Prepare ASR backend (download local model if needed, then load weights)
    let backend = match params.engine {
        SpeechEngineKind::CloudOpenAi => {
            let client = CloudSttClient::new(
                params.stt_api_key.clone(),
                params.stt_base_url.clone(),
                params.stt_model.clone(),
                15,
            );
            let is_local_server = params.stt_base_url.contains("127.0.0.1")
                || params.stt_base_url.contains("localhost");
            if params.stt_api_key.trim().is_empty() && !is_local_server {
                emit(
                    &event_tx,
                    &wake_ui,
                    AppEvent::LiveSpeechStatusChanged {
                        state: LiveSpeechRuntimeState::Error,
                        message: "Cloud STT API key is missing. Set STT_API_KEY in Settings or switch to Local Moonshine.".to_string(),
                    },
                );
                return;
            }
            LoadedAsrBackend::Cloud(client)
        }
        SpeechEngineKind::LocalMoonshineTiny | SpeechEngineKind::LocalMoonshineBase => {
            let model_info = match inspect_local_model(params.engine) {
                Some(info) if info.is_ready => info,
                _ => {
                    emit(
                        &event_tx,
                        &wake_ui,
                        AppEvent::LiveSpeechStatusChanged {
                            state: LiveSpeechRuntimeState::Downloading,
                            message: format!(
                                "Downloading {} model (one-time)…",
                                params.engine.short_label()
                            ),
                        },
                    );
                    let tx_prog = event_tx.clone();
                    let wake_prog = Arc::clone(&wake_ui);
                    let engine_kind = params.engine;
                    let cancel_dl = Arc::clone(&stop);
                    let dl_res = runtime.block_on(ensure_local_model_downloaded(
                        engine_kind,
                        Some(cancel_dl),
                        move |downloaded, total| {
                            emit(
                                &tx_prog,
                                &wake_prog,
                                AppEvent::LiveSpeechDownloadProgress {
                                    engine: engine_kind,
                                    downloaded_bytes: downloaded,
                                    total_bytes: total,
                                },
                            );
                        },
                    ));
                    match dl_res {
                        Ok(info) => {
                            emit(
                                &event_tx,
                                &wake_ui,
                                AppEvent::LiveSpeechModelReady {
                                    engine: params.engine,
                                },
                            );
                            info
                        }
                        Err(err) => {
                            if !stop.load(Ordering::Acquire) {
                                emit(
                                    &event_tx,
                                    &wake_ui,
                                    AppEvent::LiveSpeechStatusChanged {
                                        state: LiveSpeechRuntimeState::Error,
                                        message: err,
                                    },
                                );
                            }
                            return;
                        }
                    }
                }
            };

            if stop.load(Ordering::Acquire) {
                return;
            }

            emit(
                &event_tx,
                &wake_ui,
                AppEvent::LiveSpeechStatusChanged {
                    state: LiveSpeechRuntimeState::LoadingModel,
                    message: format!("Loading {}…", params.engine.short_label()),
                },
            );

            match MoonshineAsr::load_from_dir(&model_info.model_dir) {
                Ok(asr) => LoadedAsrBackend::Local(asr),
                Err(err) => {
                    emit(
                        &event_tx,
                        &wake_ui,
                        AppEvent::LiveSpeechStatusChanged {
                            state: LiveSpeechRuntimeState::Error,
                            message: err,
                        },
                    );
                    return;
                }
            }
        }
    };

    if stop.load(Ordering::Acquire) {
        drop(backend);
        return;
    }

    // 2. Start native Windows WASAPI audio capture feeding the adaptive VAD
    let vad = Arc::new(Mutex::new(SpeechSegmenter::with_shared_counter(
        &LIVE_SEGMENT_ID_COUNTER,
    )));
    let vad_for_cap = Arc::clone(&vad);
    let queue_for_cap = Arc::clone(&queue);
    let tx_lvl = event_tx.clone();
    let wake_lvl = Arc::clone(&wake_ui);
    let mut last_lvl_emit = Instant::now();

    let tx_err = event_tx.clone();
    let wake_err = Arc::clone(&wake_ui);
    let stop_for_err = Arc::clone(&stop);

    let capture_res = WasapiCaptureHandle::start(
        params.source,
        move |samples| {
            let (events, level) = {
                let mut seg = vad_for_cap.lock().unwrap_or_else(|e| e.into_inner());
                let evs = seg.push_samples(samples);
                (evs, seg.audio_level())
            };
            for ev in events {
                queue_for_cap.push_event(ev);
            }
            if last_lvl_emit.elapsed() >= Duration::from_millis(90) {
                last_lvl_emit = Instant::now();
                let _ = tx_lvl.send(AppEvent::LiveSpeechAudioLevel(level));
                wake_lvl();
            }
        },
        move |err| {
            if !stop_for_err.load(Ordering::Acquire) {
                emit(
                    &tx_err,
                    &wake_err,
                    AppEvent::LiveSpeechStatusChanged {
                        state: LiveSpeechRuntimeState::Error,
                        message: err,
                    },
                );
            }
        },
    );

    let mut capture = match capture_res {
        Ok(c) => c,
        Err(err) => {
            emit(
                &event_tx,
                &wake_ui,
                AppEvent::LiveSpeechStatusChanged {
                    state: LiveSpeechRuntimeState::Error,
                    message: err,
                },
            );
            drop(backend);
            return;
        }
    };

    emit(
        &event_tx,
        &wake_ui,
        AppEvent::LiveSpeechStatusChanged {
            state: LiveSpeechRuntimeState::Listening,
            message: format!(
                "Listening ({} · {})",
                params.source.short_label(),
                params.engine.short_label()
            ),
        },
    );

    // 3. Process queued speech segments until stopped
    while !stop.load(Ordering::Acquire) {
        let Some(item) = queue.pop_blocking() else {
            break;
        };
        if stop.load(Ordering::Acquire) {
            break;
        }

        match item {
            WorkItem::Interim(seg_id, samples) => {
                // For cloud STT, avoid paying per-interim network requests; use interims only on local ASR.
                if let LoadedAsrBackend::Local(ref asr) = backend {
                    if let Ok(text) = asr.transcribe_16k(&samples) {
                        if is_valid_english_speech(&text) && !stop.load(Ordering::Acquire) {
                            emit(
                                &event_tx,
                                &wake_ui,
                                AppEvent::LiveSpeechInterim {
                                    segment_id: seg_id,
                                    english: text,
                                },
                            );
                        }
                    }
                }
            }
            WorkItem::Final(seg_id, samples) => {
                let t0 = Instant::now();
                let res = match backend {
                    LoadedAsrBackend::Local(ref asr) => asr.transcribe_16k(&samples),
                    LoadedAsrBackend::Cloud(ref client) => {
                        runtime.block_on(client.transcribe_16k(&samples, Some(Arc::clone(&stop))))
                    }
                };
                if stop.load(Ordering::Acquire) {
                    break;
                }
                match res {
                    Ok(text) => {
                        if is_valid_english_speech(&text) {
                            emit(
                                &event_tx,
                                &wake_ui,
                                AppEvent::LiveSpeechFinal {
                                    segment_id: seg_id,
                                    english: text,
                                    elapsed_ms: t0.elapsed().as_millis() as u64,
                                },
                            );
                        } else {
                            // Clear any stale interim preview that belonged to this rejected segment.
                            emit(
                                &event_tx,
                                &wake_ui,
                                AppEvent::LiveSpeechSegmentIgnored { segment_id: seg_id },
                            );
                        }
                    }
                    Err(err) => {
                        emit(
                            &event_tx,
                            &wake_ui,
                            AppEvent::LiveSpeechSegmentIgnored { segment_id: seg_id },
                        );
                        emit(
                            &event_tx,
                            &wake_ui,
                            AppEvent::LiveSpeechStatusChanged {
                                state: LiveSpeechRuntimeState::Error,
                                message: err,
                            },
                        );
                        break;
                    }
                }
            }
        }
    }

    // 4. Clean shutdown: stop WASAPI stream first, then drop ASR backend to free all model RAM!
    capture.stop();
    drop(backend);
}
