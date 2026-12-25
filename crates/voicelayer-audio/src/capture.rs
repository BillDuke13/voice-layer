//! Lock-free real-time microphone capture (`cpal` + `ringbuf`) feeding a dedicated DSP/VAD thread.
//!
//! The `cpal` audio callback performs **zero heap allocations** and **zero lock acquisitions**:
//! it mixes interleaved frames to mono `f32` on the stack and writes into a lock-free SPSC
//! `ringbuf::HeapRb<f32>`. A dedicated DSP thread drains the ring buffer, resamples to 16 kHz
//! via `rubato`, computes real-time audio telemetry, and runs frame-level streaming VAD.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, StreamTrait};
use ringbuf::HeapRb;
use ringbuf::traits::{Consumer, Producer, Split};
use tokio::sync::mpsc;
use voicelayer_core::{AudioSettings, SegmentationMode, VadSettings};

use crate::devices::select_input_device;
use crate::dsp::{AudioLevelFrame, StreamResampler, analyze_level_frame};
use crate::vad::{SpeechSegment, UtteranceSegmenter, build_vad};
use crate::{AudioError, TARGET_SAMPLE_RATE, VAD_FRAME_SAMPLES};

/// Events streamed out of an active [`AudioPipeline`] to the daemon coordinator.
#[derive(Debug, Clone)]
pub enum PipelineEvent {
    Level {
        frame: AudioLevelFrame,
        speech_active: bool,
    },
    SegmentReady(SpeechSegment),
}

/// Configuration for opening a live capture pipeline.
#[derive(Debug, Clone)]
pub struct PipelineConfig {
    pub audio: AudioSettings,
    pub vad: VadSettings,
    pub segmentation: SegmentationMode,
    pub keep_full_audio: bool,
}

/// Live audio capture + DSP + VAD pipeline handle.
pub struct AudioPipeline {
    stop_flag: Arc<AtomicBool>,
    capture_thread: Option<JoinHandle<Result<(), AudioError>>>,
    dsp_thread: Option<JoinHandle<Result<Vec<f32>, AudioError>>>,
    events_rx: Option<mpsc::UnboundedReceiver<PipelineEvent>>,
}

impl AudioPipeline {
    /// Start real microphone capture via `cpal` and spawn the DSP/VAD thread.
    pub fn start(config: PipelineConfig) -> Result<Self, AudioError> {
        let device = select_input_device(config.audio.input_device.as_deref())
            .ok_or(AudioError::NoInputDevice)?;
        let supported = device
            .default_input_config()
            .map_err(|e| AudioError::Device(e.to_string()))?;
        let device_rate = supported.sample_rate();
        let channels = usize::from(supported.channels()).max(1);
        let sample_format = supported.sample_format();
        let stream_config = supported.config();

        // 4-second lock-free SPSC ring buffer at device native mono rate.
        let rb_capacity = (device_rate as usize * 4).max(16_384);
        let rb = HeapRb::<f32>::new(rb_capacity);
        let (mut prod, cons) = rb.split();

        let stop_flag = Arc::new(AtomicBool::new(false));
        let cap_stop = Arc::clone(&stop_flag);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), AudioError>>();

        let capture_thread = std::thread::Builder::new()
            .name("vl-audio-capture".to_owned())
            .spawn(move || {
                let err_cb = |err| {
                    tracing::warn!(%err, "cpal input stream error");
                };
                let stream_res: Result<cpal::Stream, String> = match sample_format {
                    cpal::SampleFormat::F32 => device
                        .build_input_stream(
                            stream_config,
                            move |data: &[f32], _| {
                                push_mono_lockfree(data, channels, &mut prod, |v| v)
                            },
                            err_cb,
                            None,
                        )
                        .map_err(|e| e.to_string()),
                    cpal::SampleFormat::I16 => device
                        .build_input_stream(
                            stream_config,
                            move |data: &[i16], _| {
                                push_mono_lockfree(data, channels, &mut prod, |v| {
                                    f32::from(v) / 32768.0
                                });
                            },
                            err_cb,
                            None,
                        )
                        .map_err(|e| e.to_string()),
                    cpal::SampleFormat::I32 => device
                        .build_input_stream(
                            stream_config,
                            move |data: &[i32], _| {
                                push_mono_lockfree(data, channels, &mut prod, |v| {
                                    v as f32 / 2_147_483_648.0
                                });
                            },
                            err_cb,
                            None,
                        )
                        .map_err(|e| e.to_string()),
                    cpal::SampleFormat::U16 => device
                        .build_input_stream(
                            stream_config,
                            move |data: &[u16], _| {
                                push_mono_lockfree(data, channels, &mut prod, |v| {
                                    (f32::from(v) - 32768.0) / 32768.0
                                });
                            },
                            err_cb,
                            None,
                        )
                        .map_err(|e| e.to_string()),
                    other => Err(format!("unsupported sample format {other:?}")),
                };

                let stream = match stream_res {
                    Ok(s) => s,
                    Err(msg) => {
                        let _ = ready_tx.send(Err(AudioError::BuildStream(msg.clone())));
                        return Err(AudioError::BuildStream(msg));
                    }
                };
                if let Err(err) = stream.play() {
                    let msg = err.to_string();
                    let _ = ready_tx.send(Err(AudioError::Play(msg.clone())));
                    return Err(AudioError::Play(msg));
                }
                let _ = ready_tx.send(Ok(()));

                while !cap_stop.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                drop(stream);
                Ok(())
            })
            .map_err(AudioError::Io)?;

        ready_rx.recv().map_err(|_| AudioError::ThreadPanicked)??;

        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let dsp_stop = Arc::clone(&stop_flag);
        let dsp_thread = std::thread::Builder::new()
            .name("vl-audio-dsp".to_owned())
            .spawn(move || run_dsp_loop(cons, device_rate, config, dsp_stop, events_tx))
            .map_err(AudioError::Io)?;

        Ok(Self {
            stop_flag,
            capture_thread: Some(capture_thread),
            dsp_thread: Some(dsp_thread),
            events_rx: Some(events_rx),
        })
    }

    /// Start a synthetic pipeline backed by pre-generated PCM samples (used in daemon tests
    /// without requiring physical microphone hardware).
    pub fn start_synthetic(
        samples: Vec<f32>,
        sample_rate: u32,
        config: PipelineConfig,
    ) -> Result<Self, AudioError> {
        let rb = HeapRb::<f32>::new(samples.len().max(16_384) + 1024);
        let (mut prod, cons) = rb.split();
        prod.push_slice(&samples);
        drop(prod);

        let stop_flag = Arc::new(AtomicBool::new(false));
        let dsp_stop = Arc::clone(&stop_flag);
        let (events_tx, events_rx) = mpsc::unbounded_channel();

        let dsp_thread = std::thread::Builder::new()
            .name("vl-audio-synthetic-dsp".to_owned())
            .spawn(move || run_dsp_loop(cons, sample_rate, config, dsp_stop, events_tx))
            .map_err(AudioError::Io)?;

        Ok(Self {
            stop_flag,
            capture_thread: None,
            dsp_thread: Some(dsp_thread),
            events_rx: Some(events_rx),
        })
    }

    /// Take the event receiver to consume real-time audio level frames and finalized speech segments.
    pub fn take_events(&mut self) -> Option<mpsc::UnboundedReceiver<PipelineEvent>> {
        self.events_rx.take()
    }

    /// Signal capture stop, drain remaining audio through resampler/VAD, and return full 16 kHz PCM
    /// (populated when `keep_full_audio` or `OneShot` mode is enabled).
    pub fn stop(mut self) -> Result<Vec<f32>, AudioError> {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(handle) = self.capture_thread.take() {
            handle.join().map_err(|_| AudioError::ThreadPanicked)??;
        }
        if let Some(handle) = self.dsp_thread.take() {
            return handle.join().map_err(|_| AudioError::ThreadPanicked)?;
        }
        Ok(Vec::new())
    }
}

impl Drop for AudioPipeline {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(handle) = self.capture_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.dsp_thread.take() {
            let _ = handle.join();
        }
    }
}

/// Zero-allocation mono fold inside the real-time `cpal` callback.
#[inline]
fn push_mono_lockfree<T: Copy, P: Producer<Item = f32>>(
    data: &[T],
    channels: usize,
    prod: &mut P,
    to_f32: impl Fn(T) -> f32,
) {
    let inv = 1.0 / (channels.max(1) as f32);
    for frame in data.chunks_exact(channels.max(1)) {
        let mut sum = 0.0_f32;
        for &s in frame {
            sum += to_f32(s);
        }
        // Lock-free push; if consumer fell far behind, drop sample rather than blocking audio thread.
        let _ = prod.try_push(sum * inv);
    }
}

fn run_dsp_loop<C: Consumer<Item = f32>>(
    mut cons: C,
    device_rate: u32,
    config: PipelineConfig,
    stop_flag: Arc<AtomicBool>,
    events_tx: mpsc::UnboundedSender<PipelineEvent>,
) -> Result<Vec<f32>, AudioError> {
    let mut resampler = StreamResampler::new(device_rate, TARGET_SAMPLE_RATE)?;
    let mut scratch = vec![0.0_f32; 2048];
    let mut pcm_16k_queue = Vec::<f32>::with_capacity(4096);
    let retain_full =
        config.keep_full_audio || matches!(config.segmentation, SegmentationMode::OneShot);
    let mut full_pcm = Vec::<f32>::new();

    let mut vad_segmenter = match &config.segmentation {
        SegmentationMode::VadStream => build_vad(&config.vad)
            .map(|vad| UtteranceSegmenter::new(vad, &config.vad, config.audio.pre_roll_ms)),
        _ => None,
    };

    let fixed_chunk_samples = match &config.segmentation {
        SegmentationMode::Fixed { segment_secs } => {
            Some((*segment_secs as usize).max(1) * TARGET_SAMPLE_RATE as usize)
        }
        _ => None,
    };
    let mut fixed_acc = Vec::<f32>::new();
    let mut fixed_idx: u32 = 0;
    let mut total_16k_samples: u64 = 0;

    let level_interval =
        Duration::from_millis(1000 / u64::from(config.audio.level_fps.clamp(5, 60)));
    let mut last_level_emit = Instant::now() - level_interval;
    let max_samples =
        u64::from(config.audio.max_duration_secs.max(1)) * u64::from(TARGET_SAMPLE_RATE);

    loop {
        let popped = cons.pop_slice(&mut scratch);
        if popped > 0 {
            let before = pcm_16k_queue.len();
            resampler.push(&scratch[..popped], &mut pcm_16k_queue)?;
            if retain_full && pcm_16k_queue.len() > before {
                full_pcm.extend_from_slice(&pcm_16k_queue[before..]);
            }
        }

        while pcm_16k_queue.len() >= VAD_FRAME_SAMPLES {
            let frame: Vec<f32> = pcm_16k_queue.drain(..VAD_FRAME_SAMPLES).collect();
            total_16k_samples += frame.len() as u64;

            let mut speech_active = false;
            if let Some(seg) = &mut vad_segmenter {
                let (active, ready) = seg.push_frame(&frame)?;
                speech_active = active;
                if let Some(unit) = ready {
                    let _ = events_tx.send(PipelineEvent::SegmentReady(unit));
                }
            } else if let Some(limit) = fixed_chunk_samples {
                fixed_acc.extend_from_slice(&frame);
                speech_active = true;
                if fixed_acc.len() >= limit {
                    let samples = std::mem::take(&mut fixed_acc);
                    let end_ms = (total_16k_samples * 1000) / u64::from(TARGET_SAMPLE_RATE);
                    let start_ms = end_ms.saturating_sub(
                        (samples.len() as u64 * 1000) / u64::from(TARGET_SAMPLE_RATE),
                    );
                    let _ = events_tx.send(PipelineEvent::SegmentReady(SpeechSegment {
                        index: fixed_idx,
                        samples,
                        start_ms,
                        end_ms,
                    }));
                    fixed_idx += 1;
                }
            }

            if last_level_emit.elapsed() >= level_interval {
                let level = analyze_level_frame(&frame);
                let _ = events_tx.send(PipelineEvent::Level {
                    frame: level,
                    speech_active: speech_active || level.rms > 0.02,
                });
                last_level_emit = Instant::now();
            }

            if total_16k_samples >= max_samples {
                stop_flag.store(true, Ordering::Release);
            }
        }

        if stop_flag.load(Ordering::Acquire) {
            // Drain any final samples left in the ring buffer before flushing.
            loop {
                let n = cons.pop_slice(&mut scratch);
                if n == 0 {
                    break;
                }
                let before = pcm_16k_queue.len();
                resampler.push(&scratch[..n], &mut pcm_16k_queue)?;
                if retain_full && pcm_16k_queue.len() > before {
                    full_pcm.extend_from_slice(&pcm_16k_queue[before..]);
                }
            }
            let before = pcm_16k_queue.len();
            resampler.flush(&mut pcm_16k_queue)?;
            if retain_full && pcm_16k_queue.len() > before {
                full_pcm.extend_from_slice(&pcm_16k_queue[before..]);
            }

            if let Some(seg) = &mut vad_segmenter {
                for chunk in pcm_16k_queue.as_chunks::<VAD_FRAME_SAMPLES>().0 {
                    if let Ok((_, Some(unit))) = seg.push_frame(chunk) {
                        let _ = events_tx.send(PipelineEvent::SegmentReady(unit));
                    }
                }
                if let Some(tail) = seg.flush() {
                    let _ = events_tx.send(PipelineEvent::SegmentReady(tail));
                }
            } else if fixed_chunk_samples.is_some() {
                fixed_acc.extend_from_slice(&pcm_16k_queue);
                if fixed_acc.len() >= (TARGET_SAMPLE_RATE as usize / 5) {
                    let samples = std::mem::take(&mut fixed_acc);
                    let end_ms = (total_16k_samples * 1000) / u64::from(TARGET_SAMPLE_RATE);
                    let start_ms = end_ms.saturating_sub(
                        (samples.len() as u64 * 1000) / u64::from(TARGET_SAMPLE_RATE),
                    );
                    let _ = events_tx.send(PipelineEvent::SegmentReady(SpeechSegment {
                        index: fixed_idx,
                        samples,
                        start_ms,
                        end_ms,
                    }));
                }
            }
            break;
        }

        if popped == 0 {
            std::thread::sleep(Duration::from_millis(4));
        }
    }

    Ok(full_pcm)
}
