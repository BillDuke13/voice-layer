//! Anti-aliased Sinc resampling (`rubato` 5.1) and real-time 8-band audio telemetry.

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{
    Async, FixedAsync, Indexing, Resampler, SincInterpolationParameters, SincInterpolationType,
    WindowFunction,
};

use crate::{AudioError, TARGET_SAMPLE_RATE};

/// Real-time audio level snapshot emitted to HUD/TUI waveforms (~30 Hz).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioLevelFrame {
    pub rms: f32,
    pub peak_db: f32,
    pub bands: [f32; 8],
}

/// Center frequencies (Hz) for 8 logarithmic voice-band energy meters at 16 kHz.
const BAND_FREQS_HZ: [f32; 8] = [120.0, 240.0, 420.0, 720.0, 1200.0, 2000.0, 3400.0, 5600.0];

/// Compute RMS energy, peak dB, and 8-band normalized voice spectrum via Goertzel filters.
pub fn analyze_level_frame(samples_16k: &[f32]) -> AudioLevelFrame {
    if samples_16k.is_empty() {
        return AudioLevelFrame {
            rms: 0.0,
            peak_db: -96.0,
            bands: [0.0; 8],
        };
    }

    let mut sum_sq = 0.0_f32;
    let mut peak = 0.0_f32;
    for &s in samples_16k {
        sum_sq += s * s;
        let abs = s.abs();
        if abs > peak {
            peak = abs;
        }
    }
    let rms = (sum_sq / samples_16k.len() as f32).sqrt().clamp(0.0, 1.0);
    let peak_db = if peak <= 1e-5 {
        -96.0
    } else {
        (20.0 * peak.log10()).clamp(-96.0, 0.0)
    };

    let n = samples_16k.len() as f32;
    let mut bands = [0.0_f32; 8];
    for (idx, &freq) in BAND_FREQS_HZ.iter().enumerate() {
        let omega = 2.0 * std::f32::consts::PI * freq / TARGET_SAMPLE_RATE as f32;
        let coeff = 2.0 * omega.cos();
        let mut s_prev = 0.0_f32;
        let mut s_prev2 = 0.0_f32;
        for &x in samples_16k {
            let s = x + coeff * s_prev - s_prev2;
            s_prev2 = s_prev;
            s_prev = s;
        }
        let power = (s_prev2 * s_prev2 + s_prev * s_prev - coeff * s_prev * s_prev2).max(0.0);
        let magnitude = (power.sqrt() / (n * 0.5)).clamp(0.0, 1.0);
        // Perceptual log compression so speech reads expressively in 0.0..=1.0 bars.
        bands[idx] = ((magnitude * 12.0).ln_1p() / 13.0_f32.ln()).clamp(0.0, 1.0);
    }

    AudioLevelFrame {
        rms,
        peak_db,
        bands,
    }
}

/// Streaming anti-aliased mono Sinc resampler (`from_rate` -> `to_rate`).
pub struct StreamResampler {
    from_rate: u32,
    to_rate: u32,
    inner: Option<Async<f32>>,
    chunk_size: usize,
    pending: Vec<f32>,
    out_scratch: Vec<f32>,
}

impl StreamResampler {
    pub fn new(from_rate: u32, to_rate: u32) -> Result<Self, AudioError> {
        if from_rate == 0 || to_rate == 0 {
            return Err(AudioError::Resample(
                "sample rates must be greater than zero".to_owned(),
            ));
        }
        if from_rate == to_rate {
            return Ok(Self {
                from_rate,
                to_rate,
                inner: None,
                chunk_size: 512,
                pending: Vec::new(),
                out_scratch: Vec::new(),
            });
        }

        let ratio = f64::from(to_rate) / f64::from(from_rate);
        let chunk_size = ((from_rate as usize / 50).clamp(256, 2048)).next_power_of_two();
        let params = SincInterpolationParameters {
            sinc_len: 128,
            f_cutoff: Some(0.95),
            interpolation: SincInterpolationType::Linear,
            oversampling_factor: 128,
            window: WindowFunction::BlackmanHarris2,
        };
        let resampler =
            Async::<f32>::new_sinc(ratio, 1.1, &params, chunk_size, 1, FixedAsync::Input)
                .map_err(|e| AudioError::Resample(e.to_string()))?;
        let out_scratch = vec![0.0_f32; resampler.output_frames_max().max(64)];

        Ok(Self {
            from_rate,
            to_rate,
            inner: Some(resampler),
            chunk_size,
            pending: Vec::with_capacity(chunk_size * 2),
            out_scratch,
        })
    }

    pub fn from_rate(&self) -> u32 {
        self.from_rate
    }

    pub fn to_rate(&self) -> u32 {
        self.to_rate
    }

    /// Push native-rate mono samples and append resampled frames into `out`.
    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) -> Result<(), AudioError> {
        let Some(resampler) = &mut self.inner else {
            out.extend_from_slice(input);
            return Ok(());
        };

        self.pending.extend_from_slice(input);
        let indexing = Indexing::new();
        while self.pending.len() >= self.chunk_size {
            let frames_needed = resampler.input_frames_next();
            if self.pending.len() < frames_needed {
                break;
            }
            let in_adapter =
                InterleavedSlice::new(&self.pending[..frames_needed], 1, frames_needed)
                    .map_err(|e| AudioError::Resample(e.to_string()))?;
            let out_cap = self.out_scratch.len();
            let mut out_adapter = InterleavedSlice::new_mut(&mut self.out_scratch, 1, out_cap)
                .map_err(|e| AudioError::Resample(e.to_string()))?;

            let (read, written) = resampler
                .process_into_buffer(&in_adapter, &mut out_adapter, Some(&indexing))
                .map_err(|e| AudioError::Resample(e.to_string()))?;
            out.extend_from_slice(&self.out_scratch[..written]);
            self.pending.drain(..read);
        }
        Ok(())
    }

    /// Flush remaining buffered tail frames at end-of-stream.
    pub fn flush(&mut self, out: &mut Vec<f32>) -> Result<(), AudioError> {
        let Some(resampler) = &mut self.inner else {
            return Ok(());
        };
        if self.pending.is_empty() {
            return Ok(());
        }
        let valid_len = self.pending.len();
        let frames_needed = resampler.input_frames_next();
        self.pending.resize(frames_needed, 0.0);

        let mut indexing = Indexing::new();
        indexing.partial_len = Some(valid_len);
        let in_adapter = InterleavedSlice::new(&self.pending, 1, frames_needed)
            .map_err(|e| AudioError::Resample(e.to_string()))?;
        let out_cap = self.out_scratch.len();
        let mut out_adapter = InterleavedSlice::new_mut(&mut self.out_scratch, 1, out_cap)
            .map_err(|e| AudioError::Resample(e.to_string()))?;

        let (_, written) = resampler
            .process_into_buffer(&in_adapter, &mut out_adapter, Some(&indexing))
            .map_err(|e| AudioError::Resample(e.to_string()))?;
        out.extend_from_slice(&self.out_scratch[..written]);
        self.pending.clear();
        Ok(())
    }
}

/// Offline convenience helper: anti-aliased Sinc resample `input` from `from_rate` to `to_rate`.
pub fn resample_mono(input: &[f32], from_rate: u32, to_rate: u32) -> Result<Vec<f32>, AudioError> {
    if from_rate == to_rate || input.is_empty() {
        return Ok(input.to_vec());
    }
    let mut resampler = StreamResampler::new(from_rate, to_rate)?;
    let estimated = (input.len() as u64 * u64::from(to_rate) / u64::from(from_rate)) as usize + 64;
    let mut out = Vec::with_capacity(estimated);
    resampler.push(input, &mut out)?;
    resampler.flush(&mut out)?;
    Ok(out)
}
