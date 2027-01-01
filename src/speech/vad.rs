//! Adaptive energy-based Voice Activity Detector (VAD) and utterance segmenter for live YouTube audio.
//!
//! Designed for continuous real-time captions at 16 kHz mono:
//! - Maintains a 240 ms pre-speech ring buffer so word onsets are never clipped.
//! - Tracks an adaptive noise floor so light background music still segments cleanly.
//! - Emits periodic `Interim` snapshots while someone is speaking so captions update live.
//! - Finalizes on natural pauses (~560 ms) OR splits long monologues at the lowest-energy breath valley.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};

const SAMPLE_RATE: usize = 16_000;
/// 20 ms frame = 320 samples at 16 kHz.
pub const FRAME_SAMPLES: usize = SAMPLE_RATE / 50;
/// Pre-speech padding kept in ring buffer (12 frames = 240 ms).
const PRE_ROLL_FRAMES: usize = 12;
/// Consecutive speech frames required to trigger speech onset (3 frames = 60 ms).
const ONSET_MIN_FRAMES: usize = 3;
/// Silence frames required to finalize a spoken phrase (21 frames = 420 ms).
const SILENCE_FINALIZE_FRAMES: usize = 21;
/// Tail silence kept after speech when trimming trailing silence (6 frames = 120 ms).
const TAIL_KEEP_FRAMES: usize = 6;
/// Minimum active speech frames required before emitting a finalized segment (16 frames = 320 ms).
const MIN_SPEECH_FRAMES: usize = 16;
/// Maximum segment length before forcing a clean valley split (240 frames = 4.8 s).
const MAX_SEGMENT_FRAMES: usize = 240;
/// Valley search window near end of a max-length segment (60 frames = 1.2 s).
const VALLEY_SEARCH_FRAMES: usize = 60;
/// Minimum utterance length before emitting the first interim snapshot (40 frames = 0.8 s).
const INTERIM_MIN_FRAMES: usize = 40;
/// Interval between interim snapshots while speaking (42 frames = 0.84 s).
const INTERIM_INTERVAL_FRAMES: usize = 42;

/// Output event produced by `SpeechSegmenter`.
#[derive(Debug, Clone)]
pub enum VadEvent {
    /// Periodic in-progress snapshot of the currently spoken utterance.
    Interim { segment_id: u64, samples: Vec<f32> },
    /// Completed utterance ready for final transcription and translation.
    Final { segment_id: u64, samples: Vec<f32> },
}

/// Stateful 16 kHz mono speech segmenter.
pub struct SpeechSegmenter {
    next_segment_id: u64,
    shared_id_counter: Option<&'static AtomicU64>,
    active_segment_id: u64,
    pending_samples: Vec<f32>,
    pre_roll: VecDeque<Vec<f32>>,
    in_speech: bool,
    onset_streak: usize,
    utterance: Vec<f32>,
    frame_rms_history: Vec<f32>,
    active_speech_frames: usize,
    trailing_silence_frames: usize,
    frames_since_last_interim: usize,
    noise_floor: f32,
    smoothed_level: f32,
}

impl Default for SpeechSegmenter {
    fn default() -> Self {
        Self::new()
    }
}

impl SpeechSegmenter {
    pub fn new() -> Self {
        Self {
            next_segment_id: 1,
            shared_id_counter: None,
            active_segment_id: 0,
            pending_samples: Vec::with_capacity(FRAME_SAMPLES * 2),
            pre_roll: VecDeque::with_capacity(PRE_ROLL_FRAMES + 2),
            in_speech: false,
            onset_streak: 0,
            utterance: Vec::with_capacity(SAMPLE_RATE * 8),
            frame_rms_history: Vec::with_capacity(MAX_SEGMENT_FRAMES + 16),
            active_speech_frames: 0,
            trailing_silence_frames: 0,
            frames_since_last_interim: 0,
            noise_floor: 0.0015,
            smoothed_level: 0.0,
        }
    }

    /// Create a segmenter whose segment IDs come from a globally monotonic atomic counter
    /// so restarting Live Speech never reuses a previous session's `segment_id`.
    pub fn with_shared_counter(counter: &'static AtomicU64) -> Self {
        let mut s = Self::new();
        s.shared_id_counter = Some(counter);
        s
    }

    /// Smoothed normalized audio level (`0.0..=1.0`) for UI level meter display.
    pub fn audio_level(&self) -> f32 {
        self.smoothed_level
    }

    /// Reset internal buffers without resetting `next_segment_id`.
    pub fn reset(&mut self) {
        self.pending_samples.clear();
        self.pre_roll.clear();
        self.in_speech = false;
        self.onset_streak = 0;
        self.utterance.clear();
        self.frame_rms_history.clear();
        self.active_speech_frames = 0;
        self.trailing_silence_frames = 0;
        self.frames_since_last_interim = 0;
        self.smoothed_level = 0.0;
    }

    /// Push a chunk of 16 kHz mono `f32` samples and collect any emitted `VadEvent`s.
    pub fn push_samples(&mut self, samples: &[f32]) -> Vec<VadEvent> {
        let mut events = Vec::new();
        if samples.is_empty() {
            return events;
        }
        self.pending_samples.extend_from_slice(samples);

        while self.pending_samples.len() >= FRAME_SAMPLES {
            let frame: Vec<f32> = self.pending_samples.drain(..FRAME_SAMPLES).collect();
            self.process_frame(frame, &mut events);
        }
        events
    }

    /// Flush any in-progress utterance (e.g., when the user stops listening).
    pub fn flush(&mut self) -> Option<VadEvent> {
        if self.in_speech && self.active_speech_frames >= MIN_SPEECH_FRAMES {
            let seg_id = self.active_segment_id;
            let trimmed = self.take_trimmed_utterance();
            self.clear_active_utterance();
            if trimmed.len() >= FRAME_SAMPLES * MIN_SPEECH_FRAMES {
                return Some(VadEvent::Final {
                    segment_id: seg_id,
                    samples: trimmed,
                });
            }
        }
        self.clear_active_utterance();
        None
    }

    fn process_frame(&mut self, frame: Vec<f32>, events: &mut Vec<VadEvent>) {
        let rms = compute_rms(&frame);

        // Smooth visual audio meter (perceptually boosted for low laptop speaker volume)
        let visual_norm = (rms * 14.0).sqrt().clamp(0.0, 1.0);
        if visual_norm > self.smoothed_level {
            self.smoothed_level = self.smoothed_level * 0.45 + visual_norm * 0.55;
        } else {
            self.smoothed_level = self.smoothed_level * 0.85 + visual_norm * 0.15;
        }

        // Adaptive noise floor tracking (supports quiet laptop volume down to ~10%)
        let start_thresh = (self.noise_floor * 2.5).max(0.0028);
        let cont_thresh = (self.noise_floor * 1.65).max(0.0018);

        if rms < self.noise_floor {
            // Fast decay toward true quiet floor (e.g., when music stops or video pauses)
            self.noise_floor = (self.noise_floor * 0.88 + rms * 0.12).clamp(0.0008, 0.030);
        } else if !self.in_speech && rms < start_thresh {
            // Slow rise toward constant background hum/music floor
            self.noise_floor = (self.noise_floor * 0.985 + rms * 0.015).clamp(0.0008, 0.030);
        } else if self.in_speech && rms < self.noise_floor * 3.0 {
            // Very gently adapt to steady background music during long speech
            self.noise_floor = (self.noise_floor * 0.996 + rms * 0.004).clamp(0.0008, 0.025);
        }

        if !self.in_speech {
            self.push_pre_roll(frame);
            if rms >= start_thresh {
                self.onset_streak += 1;
                if self.onset_streak >= ONSET_MIN_FRAMES {
                    self.start_utterance();
                }
            } else {
                self.onset_streak = 0;
            }
            return;
        }

        // Currently in an active spoken utterance
        let is_active = rms >= cont_thresh;
        self.utterance.extend_from_slice(&frame);
        self.frame_rms_history.push(rms);
        self.frames_since_last_interim += 1;

        if is_active {
            self.active_speech_frames += 1;
            self.trailing_silence_frames = 0;
        } else {
            self.trailing_silence_frames += 1;
        }

        let total_frames = self.frame_rms_history.len();

        // Trigger 1: Natural silence pause -> finalize cleanly
        if self.trailing_silence_frames >= SILENCE_FINALIZE_FRAMES {
            if self.active_speech_frames >= MIN_SPEECH_FRAMES {
                let seg_id = self.active_segment_id;
                let samples = self.take_trimmed_utterance();
                self.clear_active_utterance();
                events.push(VadEvent::Final {
                    segment_id: seg_id,
                    samples,
                });
            } else {
                self.clear_active_utterance();
            }
            return;
        }

        // Trigger 2: Continuous speech hit max segment duration -> split at lowest-energy valley
        if total_frames >= MAX_SEGMENT_FRAMES {
            let search_start = total_frames.saturating_sub(VALLEY_SEARCH_FRAMES);
            let mut min_idx = total_frames - 1;
            let mut min_rms = f32::INFINITY;
            for (idx, &e) in self.frame_rms_history[search_start..].iter().enumerate() {
                if e < min_rms {
                    min_rms = e;
                    min_idx = search_start + idx;
                }
            }

            let split_sample = ((min_idx + 1) * FRAME_SAMPLES).min(self.utterance.len());
            let finalized = self.utterance[..split_sample].to_vec();
            let remainder_samples = self.utterance[split_sample..].to_vec();
            let remainder_rms = self.frame_rms_history[(min_idx + 1)..].to_vec();
            let seg_id = self.active_segment_id;

            events.push(VadEvent::Final {
                segment_id: seg_id,
                samples: finalized,
            });

            // Continue seamlessly into the next segment carrying over post-valley audio
            self.active_segment_id = self.alloc_segment_id();
            self.utterance = remainder_samples;
            self.frame_rms_history = remainder_rms;
            self.active_speech_frames = self
                .frame_rms_history
                .iter()
                .filter(|&&e| e >= cont_thresh)
                .count();
            self.trailing_silence_frames = 0;
            self.frames_since_last_interim = 0;
            return;
        }

        // Trigger 3: Periodic live interim snapshot while speaker is actively talking
        if is_active
            && total_frames >= INTERIM_MIN_FRAMES
            && self.active_speech_frames >= MIN_SPEECH_FRAMES
            && self.frames_since_last_interim >= INTERIM_INTERVAL_FRAMES
        {
            self.frames_since_last_interim = 0;
            events.push(VadEvent::Interim {
                segment_id: self.active_segment_id,
                samples: self.utterance.clone(),
            });
        }
    }

    fn alloc_segment_id(&mut self) -> u64 {
        if let Some(counter) = self.shared_id_counter {
            counter.fetch_add(1, Ordering::Relaxed)
        } else {
            let id = self.next_segment_id;
            self.next_segment_id += 1;
            id
        }
    }

    fn push_pre_roll(&mut self, frame: Vec<f32>) {
        if self.pre_roll.len() >= PRE_ROLL_FRAMES {
            self.pre_roll.pop_front();
        }
        self.pre_roll.push_back(frame);
    }

    fn start_utterance(&mut self) {
        self.in_speech = true;
        self.active_segment_id = self.alloc_segment_id();
        self.utterance.clear();
        self.frame_rms_history.clear();
        for f in self.pre_roll.drain(..) {
            let rms = compute_rms(&f);
            self.utterance.extend_from_slice(&f);
            self.frame_rms_history.push(rms);
        }
        self.active_speech_frames = self.onset_streak;
        self.trailing_silence_frames = 0;
        self.frames_since_last_interim = 0;
        self.onset_streak = 0;
    }

    fn take_trimmed_utterance(&self) -> Vec<f32> {
        let trim_frames = self.trailing_silence_frames.saturating_sub(TAIL_KEEP_FRAMES);
        let keep_samples = self
            .utterance
            .len()
            .saturating_sub(trim_frames * FRAME_SAMPLES);
        self.utterance[..keep_samples].to_vec()
    }

    fn clear_active_utterance(&mut self) {
        self.in_speech = false;
        self.onset_streak = 0;
        self.utterance.clear();
        self.frame_rms_history.clear();
        self.active_speech_frames = 0;
        self.trailing_silence_frames = 0;
        self.frames_since_last_interim = 0;
    }
}

#[inline]
pub fn compute_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f32 = samples.iter().map(|&s| s * s).sum();
    (sum_sq / samples.len() as f32).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_wave(num_samples: usize, amp: f32) -> Vec<f32> {
        (0..num_samples)
            .map(|i| (2.0 * std::f32::consts::PI * 300.0 * (i as f32) / 16_000.0).sin() * amp)
            .collect()
    }

    #[test]
    fn silence_only_emits_no_events() {
        let mut vad = SpeechSegmenter::new();
        let silence = vec![0.0_f32; 16_000 * 3];
        let events = vad.push_samples(&silence);
        assert!(events.is_empty());
        assert!(vad.flush().is_none());
    }

    #[test]
    fn speech_then_pause_emits_interim_and_final() {
        let mut vad = SpeechSegmenter::new();
        let mut events = Vec::new();
        // 0.3s lead silence + 2.2s speech + 0.8s trailing silence
        events.extend(vad.push_samples(&vec![0.0_f32; 4_800]));
        events.extend(vad.push_samples(&sine_wave(35_200, 0.15)));
        events.extend(vad.push_samples(&vec![0.0_f32; 12_800]));

        let interim_count = events
            .iter()
            .filter(|e| matches!(e, VadEvent::Interim { .. }))
            .count();
        let final_events: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                VadEvent::Final { segment_id, samples } => Some((*segment_id, samples.len())),
                _ => None,
            })
            .collect();

        assert!(interim_count >= 1, "expected at least 1 interim preview");
        assert_eq!(final_events.len(), 1);
        assert_eq!(final_events[0].0, 1);
        // Should include speech (~35,200) + pre-roll + small tail, trimmed of long silence
        assert!(final_events[0].1 >= 30_000 && final_events[0].1 <= 44_000);
    }

    #[test]
    fn long_continuous_monologue_splits_at_valley() {
        let mut vad = SpeechSegmenter::new();
        let mut events = Vec::new();
        // 4.1s loud speech + 0.2s dip (valley) + 1.0s loud speech = 5.3s total (> 4.8s max)
        events.extend(vad.push_samples(&sine_wave(16_000 * 4 + 1_600, 0.20)));
        events.extend(vad.push_samples(&sine_wave(3_200, 0.01)));
        events.extend(vad.push_samples(&sine_wave(16_000, 0.20)));

        let finals: Vec<_> = events
            .iter()
            .filter(|e| matches!(e, VadEvent::Final { .. }))
            .collect();
        assert_eq!(finals.len(), 1, "expected automatic monologue valley split");
    }

    #[test]
    fn low_volume_laptop_speech_still_triggers_vad() {
        let mut vad = SpeechSegmenter::new();
        let mut events = Vec::new();
        // Quiet 0.010 amplitude (~15% Windows volume) for 1.5s + 0.6s silence
        events.extend(vad.push_samples(&vec![0.0_f32; 4_800]));
        events.extend(vad.push_samples(&sine_wave(24_000, 0.010)));
        events.extend(vad.push_samples(&vec![0.0_f32; 9_600]));

        let finals: Vec<_> = events
            .iter()
            .filter(|e| matches!(e, VadEvent::Final { .. }))
            .collect();
        assert_eq!(finals.len(), 1, "expected quiet laptop speech to be segmented");
    }

    #[test]
    fn shared_counter_keeps_segment_ids_monotonic_across_restarts() {
        static TEST_COUNTER: AtomicU64 = AtomicU64::new(100);
        let mut s1 = SpeechSegmenter::with_shared_counter(&TEST_COUNTER);
        let mut e1 = Vec::new();
        e1.extend(s1.push_samples(&sine_wave(24_000, 0.15)));
        e1.extend(s1.push_samples(&vec![0.0_f32; 12_800]));
        let id1 = e1
            .iter()
            .find_map(|e| match e {
                VadEvent::Final { segment_id, .. } => Some(*segment_id),
                _ => None,
            })
            .expect("session 1 final");

        let mut s2 = SpeechSegmenter::with_shared_counter(&TEST_COUNTER);
        let mut e2 = Vec::new();
        e2.extend(s2.push_samples(&sine_wave(24_000, 0.15)));
        e2.extend(s2.push_samples(&vec![0.0_f32; 12_800]));
        let id2 = e2
            .iter()
            .find_map(|e| match e {
                VadEvent::Final { segment_id, .. } => Some(*segment_id),
                _ => None,
            })
            .expect("session 2 final");

        assert!(id2 > id1, "expected strictly monotonic segment_id across restarts");
    }
}
