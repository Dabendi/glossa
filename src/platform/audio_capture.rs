//! Native Windows WASAPI audio capture (System Audio loopback for YouTube/desktop + Microphone).
//!
//! Captures audio directly via Win32 Core Audio (`IMMDeviceEnumerator` / `IAudioClient` /
//! `IAudioCaptureClient`) with zero external DLLs or C/C++ dependencies, downmixes to mono,
//! resamples cleanly to 16 kHz `f32`, and injects silence frames when loopback is idle so
//! downstream VAD finalizes utterances promptly when playback pauses.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use crate::models::LiveAudioSource;

pub const TARGET_SAMPLE_RATE: u32 = 16_000;

/// Streaming mono resampler converting arbitrary sample rates (e.g. 48 kHz / 44.1 kHz) to 16 kHz.
///
/// Uses a simple anti-aliased linear interpolator (box pre-averaging over the decimation window
/// when downsampling) to avoid high-frequency music aliasing in YouTube audio.
pub struct StreamingResampler {
    src_rate: u32,
    dst_rate: u32,
    /// Fractional sample cursor into `buf`.
    pos: f64,
    buf: Vec<f32>,
}

impl StreamingResampler {
    pub fn new(src_rate: u32, dst_rate: u32) -> Self {
        Self {
            src_rate: src_rate.max(1),
            dst_rate: dst_rate.max(1),
            pos: 0.0,
            buf: Vec::with_capacity(4096),
        }
    }

    pub fn reset(&mut self) {
        self.pos = 0.0;
        self.buf.clear();
    }

    /// Push mono input samples at `src_rate` and append resampled `dst_rate` samples into `out`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        if self.src_rate == self.dst_rate {
            out.extend_from_slice(input);
            return;
        }

        self.buf.extend_from_slice(input);
        let ratio = self.src_rate as f64 / self.dst_rate as f64;
        let len = self.buf.len();
        if len < 2 {
            return;
        }

        if ratio >= 1.5 {
            // Downsampling (e.g., 48k -> 16k = 3.0, 44.1k -> 16k = 2.75625):
            // Box-average across the span [pos, pos + ratio) for clean anti-aliasing.
            while self.pos + ratio <= len as f64 {
                let start = self.pos;
                let end = self.pos + ratio;
                let i_start = start.floor() as usize;
                let i_end = (end.ceil() as usize).min(len);
                let mut acc = 0.0_f64;
                let mut w_sum = 0.0_f64;
                for i in i_start..i_end {
                    let lo = (i as f64).max(start);
                    let hi = ((i + 1) as f64).min(end);
                    let w = (hi - lo).max(0.0);
                    acc += (self.buf[i] as f64) * w;
                    w_sum += w;
                }
                let sample = if w_sum > 0.0 {
                    (acc / w_sum) as f32
                } else {
                    self.buf[i_start]
                };
                out.push(sample.clamp(-1.0, 1.0));
                self.pos = end;
            }
        } else {
            // Linear interpolation for mild resampling or upsampling.
            while self.pos + 1.0 < len as f64 {
                let idx = self.pos.floor() as usize;
                let frac = (self.pos - idx as f64) as f32;
                let s0 = self.buf[idx];
                let s1 = self.buf[idx + 1];
                out.push((s0 + (s1 - s0) * frac).clamp(-1.0, 1.0));
                self.pos += ratio;
            }
        }

        let consumed = (self.pos.floor() as usize).min(self.buf.len());
        if consumed > 0 {
            self.buf.drain(..consumed);
            self.pos -= consumed as f64;
        }
    }
}

/// Decoded PCM sample representation used when reading WASAPI buffers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleFormat {
    F32,
    I16,
    I24Packed,
    I32,
}

/// Convert interleaved raw audio bytes into mono `f32` samples in `[-1.0, 1.0]`.
pub fn decode_interleaved_to_mono(
    raw: &[u8],
    channels: usize,
    format: SampleFormat,
    out: &mut Vec<f32>,
) {
    if raw.is_empty() || channels == 0 {
        return;
    }
    let bytes_per_sample = match format {
        SampleFormat::F32 | SampleFormat::I32 => 4,
        SampleFormat::I16 => 2,
        SampleFormat::I24Packed => 3,
    };
    let frame_bytes = channels * bytes_per_sample;
    if frame_bytes == 0 {
        return;
    }
    let inv_ch = 1.0 / (channels as f32);
    out.reserve(raw.len() / frame_bytes);

    for frame in raw.chunks_exact(frame_bytes) {
        let mut sum = 0.0_f32;
        match format {
            SampleFormat::F32 => {
                for ch in frame.chunks_exact(4) {
                    let v = f32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]);
                    if v.is_finite() {
                        sum += v;
                    }
                }
            }
            SampleFormat::I16 => {
                for ch in frame.chunks_exact(2) {
                    let v = i16::from_le_bytes([ch[0], ch[1]]);
                    sum += (v as f32) / 32768.0;
                }
            }
            SampleFormat::I24Packed => {
                for ch in frame.chunks_exact(3) {
                    // Sign-extend 24-bit little-endian integer into i32
                    let raw_i32 = ((ch[0] as i32) | ((ch[1] as i32) << 8) | ((ch[2] as i32) << 16))
                        << 8
                        >> 8;
                    sum += (raw_i32 as f32) / 8_388_608.0;
                }
            }
            SampleFormat::I32 => {
                for ch in frame.chunks_exact(4) {
                    let v = i32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]);
                    sum += (v as f32) / 2_147_483_648.0;
                }
            }
        }
        out.push((sum * inv_ch).clamp(-1.0, 1.0));
    }
}

/// Active background WASAPI audio capture handle. Stopping drops COM resources and exits the thread.
pub struct WasapiCaptureHandle {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl WasapiCaptureHandle {
    /// Start capturing 16 kHz mono `f32` audio from `source` on a dedicated thread.
    ///
    /// - `on_samples` receives each resampled 16 kHz mono chunk (`&[f32]`).
    /// - `on_error` receives human-readable capture errors (e.g. no audio output device).
    pub fn start<F, E>(
        source: LiveAudioSource,
        on_samples: F,
        on_error: E,
    ) -> Result<Self, String>
    where
        F: FnMut(&[f32]) + Send + 'static,
        E: FnMut(String) + Send + 'static,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop);

        let handle = thread::Builder::new()
            .name("GlossaWasapiCapture".to_string())
            .spawn(move || {
                #[cfg(windows)]
                win32_wasapi::capture_loop(source, stop_clone, on_samples, on_error);
                #[cfg(not(windows))]
                {
                    let _ = (source, stop_clone, on_samples);
                    on_error("WASAPI audio capture is only supported on Windows.".to_string());
                }
            })
            .map_err(|e| format!("Failed to spawn audio capture thread: {e}"))?;

        Ok(Self {
            stop,
            thread: Some(handle),
        })
    }

    /// Signal the capture thread to stop and wait cleanly for it to release WASAPI resources.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for WasapiCaptureHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(windows)]
mod win32_wasapi {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::thread;
    use std::time::{Duration, Instant};

    use windows::core::GUID;
    use windows::Win32::Media::Audio::{
        eCapture, eConsole, eMultimedia, eRender, IAudioCaptureClient, IAudioClient,
        IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT,
        AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
        WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVE_FORMAT_PCM,
    };
    use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
    use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_MULTITHREADED,
    };

    // Standard Microsoft KSDATAFORMAT_SUBTYPE GUIDs for WAVEFORMATEXTENSIBLE.
    const SUBTYPE_PCM: GUID =
        GUID::from_values(0x0000_0001, 0x0000, 0x0010, [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71]);
    const SUBTYPE_IEEE_FLOAT: GUID =
        GUID::from_values(0x0000_0003, 0x0000, 0x0010, [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71]);

    use super::{
        decode_interleaved_to_mono, SampleFormat, StreamingResampler, TARGET_SAMPLE_RATE,
    };
    use crate::models::LiveAudioSource;

    // 100 ms buffer in 100-nanosecond REFERENCE_TIME units.
    const BUFFER_DURATION_100NS: i64 = 1_000_000;
    // 20 ms silence injection chunk (320 samples @ 16 kHz) when loopback produces no packets.
    const SILENCE_CHUNK_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize) / 50;

    struct ComInitGuard(bool);
    impl Drop for ComInitGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    struct CoTaskMemGuard(*mut c_void);
    impl Drop for CoTaskMemGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CoTaskMemFree(Some(self.0)) };
            }
        }
    }

    fn parse_wave_format(wfx_ptr: *const WAVEFORMATEX) -> Result<(u32, usize, SampleFormat), String> {
        if wfx_ptr.is_null() {
            return Err("WASAPI returned a null audio mix format.".to_string());
        }
        let wfx = unsafe { &*wfx_ptr };
        let sample_rate = wfx.nSamplesPerSec;
        let channels = wfx.nChannels as usize;
        let bits = wfx.wBitsPerSample;
        let tag = wfx.wFormatTag as u32;

        if sample_rate == 0 || channels == 0 {
            return Err("WASAPI reported an invalid sample rate or channel count.".to_string());
        }

        let fmt = if tag == WAVE_FORMAT_IEEE_FLOAT && bits == 32 {
            SampleFormat::F32
        } else if tag == WAVE_FORMAT_PCM {
            match bits {
                16 => SampleFormat::I16,
                24 => SampleFormat::I24Packed,
                32 => SampleFormat::I32,
                other => {
                    return Err(format!(
                        "Unsupported WASAPI PCM bit depth: {other}-bit."
                    ));
                }
            }
        } else if tag == WAVE_FORMAT_EXTENSIBLE {
            let ext = unsafe { &*(wfx_ptr as *const WAVEFORMATEXTENSIBLE) };
            let sub = unsafe { std::ptr::addr_of!(ext.SubFormat).read_unaligned() };
            if sub == SUBTYPE_IEEE_FLOAT && bits == 32 {
                SampleFormat::F32
            } else if sub == SUBTYPE_PCM {
                match bits {
                    16 => SampleFormat::I16,
                    24 => SampleFormat::I24Packed,
                    32 => SampleFormat::I32,
                    other => {
                        return Err(format!(
                            "Unsupported WASAPI extensible PCM bit depth: {other}-bit."
                        ));
                    }
                }
            } else {
                return Err(format!(
                    "Unsupported WASAPI extensible audio subformat ({bits}-bit)."
                ));
            }
        } else {
            return Err(format!(
                "Unsupported WASAPI audio format tag 0x{tag:04x} ({bits}-bit)."
            ));
        };

        Ok((sample_rate, channels, fmt))
    }

    struct ActiveStream {
        audio_client: IAudioClient,
        capture_client: IAudioCaptureClient,
        sample_rate: u32,
        channels: usize,
        format: SampleFormat,
        block_align: usize,
    }

    impl Drop for ActiveStream {
        fn drop(&mut self) {
            unsafe {
                let _ = self.audio_client.Stop();
            }
        }
    }

    fn open_stream(source: LiveAudioSource) -> Result<ActiveStream, String> {
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .map_err(|e| format!("Failed to initialize Windows audio enumerator: {e}"))?;

            let (flow, flags, label) = match source {
                LiveAudioSource::SystemAudio => (
                    eRender,
                    AUDCLNT_STREAMFLAGS_LOOPBACK,
                    "default playback device (System Audio)",
                ),
                LiveAudioSource::Microphone => (eCapture, 0u32, "default microphone"),
            };

            let device = match source {
                LiveAudioSource::SystemAudio => enumerator
                    .GetDefaultAudioEndpoint(flow, eMultimedia)
                    .or_else(|_| enumerator.GetDefaultAudioEndpoint(flow, eConsole))
                    .map_err(|e| format!("Could not find {label}: {e}"))?,
                LiveAudioSource::Microphone => enumerator
                    .GetDefaultAudioEndpoint(flow, eConsole)
                    .or_else(|_| enumerator.GetDefaultAudioEndpoint(flow, eMultimedia))
                    .map_err(|e| format!("Could not find {label}: {e}"))?,
            };

            let audio_client: IAudioClient = device
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| format!("Failed to activate audio client on {label}: {e}"))?;

            let mix_ptr = audio_client
                .GetMixFormat()
                .map_err(|e| format!("Failed to query audio format on {label}: {e}"))?;
            let _mix_guard = CoTaskMemGuard(mix_ptr as *mut c_void);

            let (sample_rate, channels, format) = parse_wave_format(mix_ptr)?;
            let block_align = (*mix_ptr).nBlockAlign as usize;

            audio_client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    flags,
                    BUFFER_DURATION_100NS,
                    0,
                    mix_ptr,
                    None,
                )
                .map_err(|e| format!("Failed to open WASAPI stream on {label}: {e}"))?;

            let capture_client: IAudioCaptureClient = audio_client
                .GetService()
                .map_err(|e| format!("Failed to acquire WASAPI capture service: {e}"))?;

            audio_client
                .Start()
                .map_err(|e| format!("Failed to start WASAPI capture stream: {e}"))?;

            Ok(ActiveStream {
                audio_client,
                capture_client,
                sample_rate,
                channels,
                format,
                block_align: block_align.max(1),
            })
        }
    }

    pub fn capture_loop<F, E>(
        source: LiveAudioSource,
        stop: Arc<AtomicBool>,
        mut on_samples: F,
        mut on_error: E,
    ) where
        F: FnMut(&[f32]),
        E: FnMut(String),
    {
        let com_hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let _com_guard = ComInitGuard(com_hr.is_ok());

        let silence_chunk = vec![0.0_f32; SILENCE_CHUNK_SAMPLES];
        let mut mono_buf: Vec<f32> = Vec::with_capacity(4096);
        let mut resampled_buf: Vec<f32> = Vec::with_capacity(2048);

        let mut consecutive_open_errors = 0u8;

        while !stop.load(Ordering::Acquire) {
            let stream = match open_stream(source) {
                Ok(s) => {
                    consecutive_open_errors = 0;
                    s
                }
                Err(err) => {
                    consecutive_open_errors = consecutive_open_errors.saturating_add(1);
                    on_error(err);
                    if consecutive_open_errors >= 3 {
                        return;
                    }
                    // Wait briefly before retrying in case device is transitioning
                    for _ in 0..10 {
                        if stop.load(Ordering::Acquire) {
                            return;
                        }
                        thread::sleep(Duration::from_millis(50));
                    }
                    continue;
                }
            };

            let mut resampler = StreamingResampler::new(stream.sample_rate, TARGET_SAMPLE_RATE);
            let mut last_packet_at = Instant::now();
            let mut last_silence_inject = Instant::now();
            let mut device_invalidated = false;

            while !stop.load(Ordering::Acquire) {
                let mut got_any_packet = false;

                loop {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    let packet_frames = match unsafe { stream.capture_client.GetNextPacketSize() } {
                        Ok(n) => n,
                        Err(e) if e.code() == AUDCLNT_E_DEVICE_INVALIDATED => {
                            device_invalidated = true;
                            break;
                        }
                        Err(e) => {
                            on_error(format!("WASAPI packet query error: {e}"));
                            device_invalidated = true;
                            break;
                        }
                    };
                    if packet_frames == 0 {
                        break;
                    }

                    let mut data_ptr: *mut u8 = std::ptr::null_mut();
                    let mut num_frames: u32 = 0;
                    let mut flags: u32 = 0;

                    let get_res = unsafe {
                        stream.capture_client.GetBuffer(
                            &mut data_ptr,
                            &mut num_frames,
                            &mut flags,
                            None,
                            None,
                        )
                    };
                    match get_res {
                        Ok(()) => {
                            got_any_packet = true;
                            last_packet_at = Instant::now();
                            last_silence_inject = last_packet_at;

                            mono_buf.clear();
                            resampled_buf.clear();

                            let is_silent = (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0
                                || data_ptr.is_null();

                            if num_frames > 0 {
                                if is_silent {
                                    mono_buf.resize(num_frames as usize, 0.0);
                                } else {
                                    let byte_len = (num_frames as usize) * stream.block_align;
                                    let raw = unsafe {
                                        std::slice::from_raw_parts(data_ptr as *const u8, byte_len)
                                    };
                                    decode_interleaved_to_mono(
                                        raw,
                                        stream.channels,
                                        stream.format,
                                        &mut mono_buf,
                                    );
                                }
                            }

                            let _ = unsafe { stream.capture_client.ReleaseBuffer(num_frames) };

                            if !mono_buf.is_empty() {
                                resampler.process(&mono_buf, &mut resampled_buf);
                                if !resampled_buf.is_empty() {
                                    on_samples(&resampled_buf);
                                }
                            }
                        }
                        Err(e) if e.code() == AUDCLNT_E_DEVICE_INVALIDATED => {
                            device_invalidated = true;
                            break;
                        }
                        Err(_) => {
                            break;
                        }
                    }
                }

                if device_invalidated {
                    break;
                }

                // WASAPI loopback stops delivering packets when desktop playback is paused/silent.
                // Inject 20 ms silence chunks so VAD detects end-of-speech promptly when YouTube pauses.
                if !got_any_packet
                    && source == LiveAudioSource::SystemAudio
                    && last_packet_at.elapsed() >= Duration::from_millis(25)
                    && last_silence_inject.elapsed() >= Duration::from_millis(20)
                {
                    last_silence_inject = Instant::now();
                    on_samples(&silence_chunk);
                }

                thread::sleep(Duration::from_millis(12));
            }

            if device_invalidated && !stop.load(Ordering::Acquire) {
                // Re-acquire the new default audio device cleanly (e.g., headphone plug/unplug).
                thread::sleep(Duration::from_millis(200));
                continue;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampler_48k_to_16k_preserves_length_and_dc_level() {
        let mut rs = StreamingResampler::new(48_000, 16_000);
        let input = vec![0.5_f32; 4_800]; // 100 ms at 48 kHz
        let mut out = Vec::new();
        rs.process(&input, &mut out);
        assert_eq!(out.len(), 1_600);
        for &s in &out {
            assert!((s - 0.5).abs() < 1e-4);
        }
    }

    #[test]
    fn resampler_44100_to_16k_streaming_matches_target_duration() {
        let mut rs = StreamingResampler::new(44_100, 16_000);
        let mut out = Vec::new();
        // Feed 1 second in 441-sample chunks (10 ms each)
        for _ in 0..100 {
            let chunk = vec![0.25_f32; 441];
            rs.process(&chunk, &mut out);
        }
        // Should be very close to 16,000 samples (within a couple samples due to window tail)
        assert!((out.len() as i32 - 16_000).abs() <= 4, "got {}", out.len());
    }

    #[test]
    fn decode_interleaved_stereo_f32_and_i16() {
        // Stereo f32: L=0.6, R=-0.2 -> mono = 0.2
        let mut raw_f32 = Vec::new();
        raw_f32.extend_from_slice(&0.6_f32.to_le_bytes());
        raw_f32.extend_from_slice(&(-0.2_f32).to_le_bytes());
        let mut mono = Vec::new();
        decode_interleaved_to_mono(&raw_f32, 2, SampleFormat::F32, &mut mono);
        assert_eq!(mono.len(), 1);
        assert!((mono[0] - 0.2).abs() < 1e-5);

        // Stereo i16: L=16384 (0.5), R=16384 (0.5) -> mono = 0.5
        let mut raw_i16 = Vec::new();
        raw_i16.extend_from_slice(&16384_i16.to_le_bytes());
        raw_i16.extend_from_slice(&16384_i16.to_le_bytes());
        mono.clear();
        decode_interleaved_to_mono(&raw_i16, 2, SampleFormat::I16, &mut mono);
        assert_eq!(mono.len(), 1);
        assert!((mono[0] - 0.5).abs() < 1e-4);
    }
}
