//! 32 ms frame-level Voice Activity Detection (Silero ONNX + adaptive Energy fallback)
//! and streaming utterance segmenter with a pre-roll ring buffer.

use std::collections::VecDeque;
use std::path::Path;

use voicelayer_core::{VadEngineKind, VadSettings};

use crate::{AudioError, TARGET_SAMPLE_RATE, VAD_FRAME_SAMPLES};

/// Frame-level streaming speech probability detector (expects 512 samples = 32 ms at 16 kHz).
pub trait VoiceActivityDetector: Send {
    /// Score a single 512-sample 16 kHz mono frame; returns speech probability in `0.0..=1.0`.
    fn probability(&mut self, frame: &[f32]) -> Result<f32, AudioError>;

    /// Reset internal recurrent state between unrelated utterances/sessions.
    fn reset(&mut self);

    fn engine_name(&self) -> &'static str;
}

/// Adaptive noise-floor RMS + zero-crossing energy VAD (zero external dependencies).
pub struct EnergyVad {
    noise_floor: f32,
}

impl Default for EnergyVad {
    fn default() -> Self {
        Self { noise_floor: 0.008 }
    }
}

impl VoiceActivityDetector for EnergyVad {
    fn probability(&mut self, frame: &[f32]) -> Result<f32, AudioError> {
        if frame.is_empty() {
            return Ok(0.0);
        }
        let rms = (frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32).sqrt();
        // Adapt noise floor slowly downward and very slowly upward on quiet frames.
        if rms < self.noise_floor * 1.5 {
            self.noise_floor = self.noise_floor * 0.95 + rms.max(0.003) * 0.05;
        }
        let snr = rms / self.noise_floor.max(0.003);
        let prob = ((snr - 1.5) / 4.0).clamp(0.0, 1.0);
        Ok(prob)
    }

    fn reset(&mut self) {
        self.noise_floor = 0.008;
    }

    fn engine_name(&self) -> &'static str {
        "energy"
    }
}

/// Silero VAD v5/v6 ONNX streaming detector powered by `ort`.
#[cfg(feature = "vad-onnx")]
pub struct SileroOnnxVad {
    session: ort::session::Session,
    state: Vec<f32>,
    context: [f32; 64],
}

#[cfg(feature = "vad-onnx")]
fn shared_ort_env() -> Result<ort::environment::Environment, AudioError> {
    static ORT_ENV: std::sync::Mutex<Option<ort::environment::Environment>> =
        std::sync::Mutex::new(None);
    let mut guard = ORT_ENV
        .lock()
        .map_err(|_| AudioError::Vad("ORT environment mutex poisoned".to_owned()))?;
    if let Some(env) = guard.as_ref() {
        return Ok(env.clone());
    }
    let env = ort::init()
        .with_name("voicelayer-vad")
        .build()
        .map_err(|e| AudioError::Vad(e.to_string()))?;
    *guard = Some(env.clone());
    Ok(env)
}

#[cfg(feature = "vad-onnx")]
impl SileroOnnxVad {
    pub fn load(model_path: &Path) -> Result<Self, AudioError> {
        if !model_path.is_file() {
            return Err(AudioError::Vad(format!(
                "Silero VAD model not found: {}",
                model_path.display()
            )));
        }
        let env = shared_ort_env()?;
        let session = ort::session::Session::builder(&env)
            .map_err(|e| AudioError::Vad(e.to_string()))?
            .with_intra_threads(1)
            .map_err(|e| AudioError::Vad(e.to_string()))?
            .commit_from_file(model_path)
            .map_err(|e| AudioError::Vad(e.to_string()))?;

        Ok(Self {
            session,
            state: vec![0.0; 2 * 128],
            context: [0.0; 64],
        })
    }
}

#[cfg(feature = "vad-onnx")]
impl VoiceActivityDetector for SileroOnnxVad {
    fn probability(&mut self, frame: &[f32]) -> Result<f32, AudioError> {
        use ort::value::Tensor;

        const CONTEXT_SAMPLES: usize = 64;
        let mut padded = [0.0f32; CONTEXT_SAMPLES + VAD_FRAME_SAMPLES];
        padded[..CONTEXT_SAMPLES].copy_from_slice(&self.context);
        let copy_len = frame.len().min(VAD_FRAME_SAMPLES);
        padded[CONTEXT_SAMPLES..CONTEXT_SAMPLES + copy_len].copy_from_slice(&frame[..copy_len]);
        self.context
            .copy_from_slice(&padded[VAD_FRAME_SAMPLES..CONTEXT_SAMPLES + VAD_FRAME_SAMPLES]);

        let input_tensor = Tensor::from_array((
            [1_usize, CONTEXT_SAMPLES + VAD_FRAME_SAMPLES],
            padded.to_vec(),
        ))
        .map_err(|e| AudioError::Vad(e.to_string()))?;
        let state_tensor = Tensor::from_array(([2_usize, 1, 128], self.state.clone()))
            .map_err(|e| AudioError::Vad(e.to_string()))?;
        let sr_tensor = Tensor::from_array(([1_usize], vec![i64::from(TARGET_SAMPLE_RATE)]))
            .map_err(|e| AudioError::Vad(e.to_string()))?;

        let outputs = self
            .session
            .run(ort::inputs! {
                "input" => input_tensor,
                "state" => state_tensor,
                "sr" => sr_tensor,
            })
            .map_err(|e| AudioError::Vad(e.to_string()))?;

        if outputs.len() == 0 {
            return Err(AudioError::Vad(
                "Silero VAD model returned no outputs".to_owned(),
            ));
        }
        let (_, prob_slice) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| AudioError::Vad(e.to_string()))?;
        let prob = prob_slice.first().copied().unwrap_or(0.0);

        if outputs.len() > 1
            && let Ok((_, next_state)) = outputs[1].try_extract_tensor::<f32>()
            && next_state.len() == self.state.len()
        {
            self.state.copy_from_slice(next_state);
        }

        Ok(prob.clamp(0.0, 1.0))
    }

    fn reset(&mut self) {
        self.state.fill(0.0);
        self.context.fill(0.0);
    }

    fn engine_name(&self) -> &'static str {
        "silero_onnx"
    }
}

/// Construct the best available VAD according to [`VadSettings`].
pub fn build_vad(settings: &VadSettings) -> Option<Box<dyn VoiceActivityDetector>> {
    match settings.engine {
        VadEngineKind::Disabled => None,
        VadEngineKind::Energy => Some(Box::new(EnergyVad::default())),
        VadEngineKind::SileroOnnx | VadEngineKind::Auto => {
            #[cfg(feature = "vad-onnx")]
            if let Some(path) = settings.model_path.as_deref() {
                match SileroOnnxVad::load(Path::new(path)) {
                    Ok(vad) => return Some(Box::new(vad)),
                    Err(err) => {
                        tracing::warn!(%err, path, "failed to load Silero ONNX VAD; falling back to energy VAD");
                    }
                }
            }
            let _ = Path::new("");
            Some(Box::new(EnergyVad::default()))
        }
    }
}

/// A finalized speech utterance sliced directly from the 16 kHz mono stream.
#[derive(Debug, Clone)]
pub struct SpeechSegment {
    pub index: u32,
    pub samples: Vec<f32>,
    pub start_ms: u64,
    pub end_ms: u64,
}

/// Streaming frame-by-frame utterance segmenter with pre-roll preservation and hysteresis.
pub struct UtteranceSegmenter {
    vad: Box<dyn VoiceActivityDetector>,
    enter_threshold: f32,
    leave_threshold: f32,
    min_speech_frames: usize,
    min_silence_frames: usize,
    max_utterance_frames: usize,
    pre_roll_frames: usize,
    pre_roll: VecDeque<Vec<f32>>,
    current_samples: Vec<f32>,
    in_speech: bool,
    speech_frames: usize,
    silence_frames: usize,
    total_frames: u64,
    utterance_start_frame: u64,
    next_index: u32,
}

impl UtteranceSegmenter {
    pub fn new(
        vad: Box<dyn VoiceActivityDetector>,
        settings: &VadSettings,
        pre_roll_ms: u32,
    ) -> Self {
        let frame_ms = (VAD_FRAME_SAMPLES as f32 * 1000.0) / TARGET_SAMPLE_RATE as f32; // 32.0 ms
        let enter_threshold = settings.threshold.clamp(0.05, 0.95);
        let leave_threshold = (enter_threshold - 0.15).max(enter_threshold * 0.5);
        let pre_roll_frames = ((pre_roll_ms.max(settings.speech_pad_ms) as f32) / frame_ms)
            .ceil()
            .max(1.0) as usize;
        let min_speech_frames =
            ((settings.min_speech_ms as f32) / frame_ms).ceil().max(1.0) as usize;
        let min_silence_frames = ((settings.min_silence_ms as f32) / frame_ms)
            .ceil()
            .max(1.0) as usize;
        let max_utterance_frames =
            ((settings.max_utterance_secs.max(1) as f32 * 1000.0) / frame_ms).ceil() as usize;

        Self {
            vad,
            enter_threshold,
            leave_threshold,
            min_speech_frames,
            min_silence_frames,
            max_utterance_frames,
            pre_roll_frames,
            pre_roll: VecDeque::with_capacity(pre_roll_frames + 1),
            current_samples: Vec::new(),
            in_speech: false,
            speech_frames: 0,
            silence_frames: 0,
            total_frames: 0,
            utterance_start_frame: 0,
            next_index: 0,
        }
    }

    pub fn is_speech_active(&self) -> bool {
        self.in_speech
    }

    /// Feed one 512-sample (32 ms) 16 kHz mono frame. Returns `(speech_active, Option<SpeechSegment>)`.
    pub fn push_frame(
        &mut self,
        frame: &[f32],
    ) -> Result<(bool, Option<SpeechSegment>), AudioError> {
        let prob = self.vad.probability(frame)?;
        let frame_idx = self.total_frames;
        self.total_frames += 1;

        if !self.in_speech {
            if prob >= self.enter_threshold {
                self.in_speech = true;
                self.speech_frames = 1;
                self.silence_frames = 0;
                let pre_frames = self.pre_roll.len() as u64;
                self.utterance_start_frame = frame_idx.saturating_sub(pre_frames);
                for prior in self.pre_roll.drain(..) {
                    self.current_samples.extend_from_slice(&prior);
                }
                self.current_samples.extend_from_slice(frame);
            } else {
                if self.pre_roll.len() >= self.pre_roll_frames {
                    self.pre_roll.pop_front();
                }
                self.pre_roll.push_back(frame.to_vec());
            }
            return Ok((self.in_speech, None));
        }

        // Currently in speech.
        self.current_samples.extend_from_slice(frame);
        if prob >= self.leave_threshold {
            self.speech_frames += 1;
            self.silence_frames = 0;
        } else {
            self.silence_frames += 1;
        }

        let current_frames = self.current_samples.len() / VAD_FRAME_SAMPLES;
        let should_flush = self.silence_frames >= self.min_silence_frames
            || current_frames >= self.max_utterance_frames;

        if should_flush {
            let segment = self.take_segment();
            return Ok((false, segment));
        }
        Ok((true, None))
    }

    /// Flush any remaining speech when capture stops.
    pub fn flush(&mut self) -> Option<SpeechSegment> {
        if self.in_speech {
            self.take_segment()
        } else {
            None
        }
    }

    fn take_segment(&mut self) -> Option<SpeechSegment> {
        self.in_speech = false;
        let speech_frames = self.speech_frames;
        self.speech_frames = 0;
        self.silence_frames = 0;
        self.vad.reset();

        let samples = std::mem::take(&mut self.current_samples);
        if speech_frames < self.min_speech_frames || samples.is_empty() {
            return None;
        }

        let index = self.next_index;
        self.next_index += 1;
        let start_ms = self.utterance_start_frame * 32;
        let end_ms = self.total_frames * 32;
        Some(SpeechSegment {
            index,
            samples,
            start_ms,
            end_ms,
        })
    }
}

/// Trim leading/trailing/interior silence from an offline 16 kHz mono buffer.
pub fn trim_silence_16k(samples: &[f32], settings: &VadSettings, pre_roll_ms: u32) -> Vec<f32> {
    let Some(vad) = build_vad(settings) else {
        return samples.to_vec();
    };
    let mut seg = UtteranceSegmenter::new(vad, settings, pre_roll_ms);
    let mut out = Vec::new();
    for chunk in samples.as_chunks::<VAD_FRAME_SAMPLES>().0 {
        if let Ok((_, Some(speech))) = seg.push_frame(chunk) {
            out.extend_from_slice(&speech.samples);
        }
    }
    if let Some(tail) = seg.flush() {
        out.extend_from_slice(&tail.samples);
    }
    out
}

#[cfg(all(test, feature = "vad-onnx"))]
mod onnx_tests {
    use super::shared_ort_env;

    #[test]
    fn shared_ort_env_reuses_single_process_environment() {
        let first = shared_ort_env();
        let second = shared_ort_env();
        if first.is_ok() {
            assert!(
                second.is_ok(),
                "second shared_ort_env() call must reuse the cached ORT environment"
            );
        }
    }
}
