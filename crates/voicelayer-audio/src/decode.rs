//! In-memory WAV encoding and multi-format audio file decoding (`hound` + optional `symphonia`).

use std::io::Cursor;
use std::path::Path;

use crate::{AudioError, TARGET_SAMPLE_RATE};

/// Encode 16 kHz mono `f32` PCM samples into WAV bytes purely in memory (zero disk I/O).
pub fn encode_wav_bytes(samples: &[f32], sample_rate: u32) -> Result<Vec<u8>, AudioError> {
    let mut cursor = Cursor::new(Vec::with_capacity(samples.len() * 2 + 64));
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    {
        let mut writer = hound::WavWriter::new(&mut cursor, spec)?;
        for &sample in samples {
            writer.write_sample((sample.clamp(-1.0, 1.0) * 32767.0) as i16)?;
        }
        writer.finalize()?;
    }
    Ok(cursor.into_inner())
}

/// Write 16 kHz mono `f32` samples to disk as an owner-only (`0600`) 16-bit PCM WAV file.
pub fn write_wav_file(path: &Path, samples: &[f32], sample_rate: u32) -> Result<(), AudioError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    let bytes = encode_wav_bytes(samples, sample_rate)?;
    {
        use std::io::Write as _;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(path)?;
        file.write_all(&bytes)?;
    }
    Ok(())
}

/// Decoded mono PCM audio at its original sample rate.
#[derive(Debug, Clone)]
pub struct DecodedAudio {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
}

/// Decode an audio file into mono `f32` PCM resampled to 16 kHz (`TARGET_SAMPLE_RATE`).
pub fn decode_audio_file_16k(path: &Path) -> Result<Vec<f32>, AudioError> {
    let decoded = decode_audio_file(path)?;
    if decoded.sample_rate == TARGET_SAMPLE_RATE {
        Ok(decoded.samples)
    } else {
        crate::dsp::resample_mono(&decoded.samples, decoded.sample_rate, TARGET_SAMPLE_RATE)
    }
}

/// Decode an audio file (WAV via `hound`, or MP3/FLAC/OGG/M4A/AAC via `symphonia`) to mono `f32`.
pub fn decode_audio_file(path: &Path) -> Result<DecodedAudio, AudioError> {
    if !path.is_file() {
        return Err(AudioError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("audio file does not exist: {}", path.display()),
        )));
    }
    if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("wav"))
        && let Ok(wav) = decode_wav_hound(path)
    {
        return Ok(wav);
    }

    #[cfg(feature = "extra-codecs")]
    {
        decode_with_symphonia(path)
    }

    #[cfg(not(feature = "extra-codecs"))]
    {
        decode_wav_hound(path)
    }
}

fn decode_wav_hound(path: &Path) -> Result<DecodedAudio, AudioError> {
    let mut reader = hound::WavReader::open(path)?;
    let spec = reader.spec();
    let channels = usize::from(spec.channels).max(1);
    let interleaved: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().collect::<Result<Vec<_>, _>>()?,
        hound::SampleFormat::Int => {
            if !(1..=32).contains(&spec.bits_per_sample) {
                return Err(AudioError::Decode(format!(
                    "unsupported integer WAV bit depth: {}",
                    spec.bits_per_sample
                )));
            }
            let max_val = ((1_i64 << (spec.bits_per_sample - 1)) as f32).max(1.0);
            reader
                .samples::<i32>()
                .map(|r| r.map(|v| v as f32 / max_val))
                .collect::<Result<Vec<_>, _>>()?
        }
    };
    let mono = mix_to_mono(&interleaved, channels);
    Ok(DecodedAudio {
        samples: mono,
        sample_rate: spec.sample_rate,
    })
}

#[cfg(feature = "extra-codecs")]
fn decode_with_symphonia(path: &Path) -> Result<DecodedAudio, AudioError> {
    use symphonia::core::codecs::CodecParameters;
    use symphonia::core::codecs::audio::AudioDecoderOptions;
    use symphonia::core::errors::Error as SymError;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::formats::probe::Hint;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;

    let file = std::fs::File::open(path)?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|e| AudioError::Decode(format!("unsupported audio format: {e}")))?;

    let (track_id, audio_params) = format
        .tracks()
        .iter()
        .find_map(|t| match &t.codec_params {
            Some(CodecParameters::Audio(params)) => Some((t.id, params.clone())),
            _ => None,
        })
        .ok_or_else(|| AudioError::Decode("no supported audio track found".to_owned()))?;

    let sample_rate = audio_params
        .sample_rate
        .ok_or_else(|| AudioError::Decode("audio track missing sample_rate".to_owned()))?;

    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&audio_params, &AudioDecoderOptions::default())
        .map_err(|e| AudioError::Decode(format!("unable to construct decoder: {e}")))?;

    let mut mono_out = Vec::new();
    let mut interleaved = Vec::<f32>::new();
    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(SymError::IoError(err)) if err.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(SymError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(e) => return Err(AudioError::Decode(format!("format read failed: {e}"))),
        };
        if packet.track_id != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(decoded) => {
                let channels = decoded.spec().channels().count().max(1);
                interleaved.clear();
                decoded.copy_to_vec_interleaved(&mut interleaved);
                for frame in interleaved.chunks(channels) {
                    let sum: f32 = frame.iter().copied().sum();
                    mono_out.push(sum / frame.len() as f32);
                }
            }
            Err(SymError::DecodeError(_)) => continue,
            Err(e) => return Err(AudioError::Decode(format!("decode failed: {e}"))),
        }
    }

    Ok(DecodedAudio {
        samples: mono_out,
        sample_rate,
    })
}

fn mix_to_mono(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return interleaved.to_vec();
    }
    interleaved
        .chunks(channels)
        .map(|frame| frame.iter().copied().sum::<f32>() / frame.len() as f32)
        .collect()
}
