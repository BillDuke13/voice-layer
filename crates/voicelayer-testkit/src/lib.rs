//! Development and integration test helpers shared across VoiceLayer crates.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, OnceLock};

fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Process-wide environment variable guard that restores prior values on drop.
pub struct EnvGuard {
    _lock: MutexGuard<'static, ()>,
    saved: HashMap<String, Option<String>>,
}

impl EnvGuard {
    pub fn lock() -> Self {
        Self {
            _lock: env_lock().lock().unwrap_or_else(|e| e.into_inner()),
            saved: HashMap::new(),
        }
    }

    pub fn set(&mut self, key: &str, value: &str) {
        self.record(key);
        // SAFETY: guarded by global `env_lock()` across tests using `EnvGuard`.
        unsafe { std::env::set_var(key, value) };
    }

    pub fn remove(&mut self, key: &str) {
        self.record(key);
        // SAFETY: guarded by global `env_lock()` across tests using `EnvGuard`.
        unsafe { std::env::remove_var(key) };
    }

    fn record(&mut self, key: &str) {
        self.saved
            .entry(key.to_owned())
            .or_insert_with(|| std::env::var(key).ok());
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, prior) in self.saved.drain() {
            match prior {
                // SAFETY: guarded by global `env_lock()`.
                Some(val) => unsafe { std::env::set_var(&key, val) },
                None => unsafe { std::env::remove_var(&key) },
            }
        }
    }
}

/// Generate a synthetic mono sine wave (`f32` in `-amplitude..=amplitude`).
pub fn sine_wave_pcm(
    freq_hz: f32,
    sample_rate: u32,
    duration_secs: f32,
    amplitude: f32,
) -> Vec<f32> {
    let total = (sample_rate as f32 * duration_secs).round() as usize;
    (0..total)
        .map(|i| {
            let t = i as f32 / sample_rate as f32;
            (2.0 * std::f32::consts::PI * freq_hz * t).sin() * amplitude
        })
        .collect()
}

/// Generate silence (`0.0f32`) for `duration_secs` at `sample_rate`.
pub fn silence_pcm(sample_rate: u32, duration_secs: f32) -> Vec<f32> {
    vec![0.0; (sample_rate as f32 * duration_secs).round() as usize]
}

/// Write mono `f32` samples as a 16-bit PCM WAV file at `sample_rate`.
pub fn write_pcm_wav(path: &Path, sample_rate: u32, samples: &[f32]) -> Result<(), hound::Error> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec)?;
    for &sample in samples {
        writer.write_sample((sample.clamp(-1.0, 1.0) * 32767.0) as i16)?;
    }
    writer.finalize()
}

/// Extract relative `href="..."` targets from HTML docs for dead-link verification.
pub fn extract_html_hrefs(html: &str) -> Vec<String> {
    let mut hrefs = Vec::new();
    let mut rest = html;
    while let Some(pos) = rest.find("href=\"") {
        rest = &rest[pos + 6..];
        if let Some(end) = rest.find('"') {
            hrefs.push(rest[..end].to_owned());
            rest = &rest[end + 1..];
        } else {
            break;
        }
    }
    hrefs
}
