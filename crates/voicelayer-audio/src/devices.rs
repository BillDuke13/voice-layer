//! Microphone input device enumeration via `cpal`.

use cpal::traits::{DeviceTrait, HostTrait};
use voicelayer_core::AudioDeviceInfo;

/// List available microphone input devices on the current host.
pub fn list_input_devices() -> Vec<AudioDeviceInfo> {
    let host = cpal::default_host();
    let default_name = host
        .default_input_device()
        .and_then(|d| d.description().ok().map(|desc| desc.name().to_owned()));

    let Ok(devices) = host.input_devices() else {
        return Vec::new();
    };

    devices
        .filter_map(|device| {
            let name = device.description().ok()?.name().to_owned();
            let config = device.default_input_config().ok();
            let is_default = default_name.as_deref() == Some(name.as_str());
            Some(AudioDeviceInfo {
                name,
                is_default,
                sample_rate: config
                    .as_ref()
                    .map(cpal::SupportedStreamConfig::sample_rate),
                channels: config.as_ref().map(cpal::SupportedStreamConfig::channels),
            })
        })
        .collect()
}

/// Returns `true` when at least one usable microphone input device is visible.
pub fn has_input_device() -> bool {
    cpal::default_host().default_input_device().is_some()
}

/// Resolve an explicit device name or fall back to the system default input device.
pub(crate) fn select_input_device(preferred: Option<&str>) -> Option<cpal::Device> {
    let host = cpal::default_host();
    if let Some(wanted) = preferred.map(str::trim).filter(|s| !s.is_empty())
        && let Ok(devices) = host.input_devices()
    {
        for device in devices {
            if let Ok(desc) = device.description()
                && desc.name().eq_ignore_ascii_case(wanted)
            {
                return Some(device);
            }
        }
    }
    host.default_input_device()
}
