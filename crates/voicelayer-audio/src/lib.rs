//! Real-time audio capture, anti-aliased resampling, 8-band level telemetry,
//! 32 ms frame-level Silero/Energy VAD, and multi-format audio decoding.

pub mod capture;
pub mod decode;
pub mod devices;
pub mod dsp;
pub mod vad;

pub use capture::{AudioPipeline, PipelineConfig, PipelineEvent};
pub use decode::{
    DecodedAudio, decode_audio_file, decode_audio_file_16k, encode_wav_bytes, write_wav_file,
};
pub use devices::{has_input_device, list_input_devices};
pub use dsp::{AudioLevelFrame, StreamResampler, analyze_level_frame, resample_mono};
pub use vad::{
    EnergyVad, SpeechSegment, UtteranceSegmenter, VoiceActivityDetector, build_vad,
    trim_silence_16k,
};

/// Canonical mono sample rate expected by all ASR & VAD models (16 kHz).
pub const TARGET_SAMPLE_RATE: u32 = 16_000;

/// Silero VAD window size at 16 kHz (512 samples = 32 ms).
pub const VAD_FRAME_SAMPLES: usize = 512;

/// Audio capture, resampling, decoding, and VAD failures.
#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("no audio input device is available")]
    NoInputDevice,
    #[error("failed to query audio device: {0}")]
    Device(String),
    #[error("failed to build capture stream: {0}")]
    BuildStream(String),
    #[error("failed to start capture stream: {0}")]
    Play(String),
    #[error("audio thread panicked")]
    ThreadPanicked,
    #[error("resampling failed: {0}")]
    Resample(String),
    #[error("audio decode error: {0}")]
    Decode(String),
    #[error("VAD error: {0}")]
    Vad(String),
    #[error("WAV codec error: {0}")]
    Wav(#[from] hound::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[cfg(test)]
mod tests {
    use super::*;
    use voicelayer_core::{AudioSettings, SegmentationMode, VadEngineKind, VadSettings};

    #[test]
    fn sinc_resampler_downsamples_48k_to_16k_accurately() {
        // 1 second of 440 Hz tone at 48 kHz -> should produce ~16,000 samples at 16 kHz with energy preserved.
        let sr = 48_000_u32;
        let input: Vec<f32> = (0..sr)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin() * 0.5)
            .collect();
        let resampled = resample_mono(&input, sr, TARGET_SAMPLE_RATE).unwrap();
        assert!(
            (15_800..=16_200).contains(&resampled.len()),
            "expected ~16000 samples, got {}",
            resampled.len()
        );
        let level = analyze_level_frame(&resampled[2000..2512]);
        assert!(level.rms > 0.25 && level.rms < 0.45, "rms={}", level.rms);
        assert!(
            level.bands[2] > 0.1,
            "420 Hz voice band should register 440 Hz tone"
        );
    }

    #[test]
    fn vad_segmenter_preserves_preroll_and_emits_utterance_on_silence() {
        let settings = VadSettings {
            engine: VadEngineKind::Energy,
            min_speech_ms: 96,
            min_silence_ms: 160,
            ..Default::default()
        };

        let mut samples = Vec::new();
        // 0.3s quiet silence
        samples.extend(std::iter::repeat_n(0.0_f32, 4_800));
        // 0.6s speech-like 300 Hz tone
        for i in 0..9_600 {
            samples.push((2.0 * std::f32::consts::PI * 300.0 * i as f32 / 16_000.0).sin() * 0.4);
        }
        // 0.4s trailing silence
        samples.extend(std::iter::repeat_n(0.0_f32, 6_400));

        let vad = build_vad(&settings).unwrap();
        let mut seg = UtteranceSegmenter::new(vad, &settings, 200);
        let mut units = Vec::new();
        for frame in samples.as_chunks::<VAD_FRAME_SAMPLES>().0 {
            if let (_, Some(unit)) = seg.push_frame(frame).unwrap() {
                units.push(unit);
            }
        }
        if let Some(tail) = seg.flush() {
            units.push(tail);
        }

        assert_eq!(units.len(), 1);
        assert!(
            units[0].samples.len() > 9_600,
            "pre-roll should prepend lead-in audio"
        );
    }

    #[test]
    fn in_memory_wav_round_trip_decodes_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tone.wav");
        let samples: Vec<f32> = (0..1600)
            .map(|i| (2.0 * std::f32::consts::PI * 260.0 * i as f32 / 16_000.0).sin() * 0.3)
            .collect();
        write_wav_file(&path, &samples, TARGET_SAMPLE_RATE).unwrap();

        let decoded = decode_audio_file_16k(&path).unwrap();
        assert_eq!(decoded.len(), samples.len());
    }

    #[test]
    fn synthetic_pipeline_emits_levels_and_segments() {
        let mut samples = Vec::new();
        samples.extend(std::iter::repeat_n(0.0_f32, 3_200));
        for i in 0..8_000 {
            samples.push((2.0 * std::f32::consts::PI * 350.0 * i as f32 / 16_000.0).sin() * 0.5);
        }
        samples.extend(std::iter::repeat_n(0.0_f32, 8_000));

        let mut cfg = PipelineConfig {
            audio: AudioSettings::default(),
            vad: VadSettings {
                engine: VadEngineKind::Energy,
                min_speech_ms: 96,
                min_silence_ms: 160,
                ..VadSettings::default()
            },
            segmentation: SegmentationMode::VadStream,
            keep_full_audio: true,
        };
        cfg.audio.level_fps = 60;

        let mut pipe = AudioPipeline::start_synthetic(samples, TARGET_SAMPLE_RATE, cfg).unwrap();
        let mut rx = pipe.take_events().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(60));
        let full = pipe.stop().unwrap();
        assert!(!full.is_empty());

        let mut got_segment = false;
        while let Ok(ev) = rx.try_recv() {
            if matches!(ev, PipelineEvent::SegmentReady(_)) {
                got_segment = true;
            }
        }
        assert!(got_segment, "expected VAD segment from synthetic tone");
    }
}
