//! Installed local speech engines. No adapter may submit text to a network voice.
use crate::DeviceVoice;
use crate::SpeechError;
use std::{num::NonZeroU32, sync::Arc};
#[cfg(any(test, target_os = "android", target_os = "windows", target_os = "macos"))]
mod pcm;

#[cfg(any(target_os = "android", test))]
mod android;
#[cfg(target_os = "android")]
pub use android::{audio, complete, initialize, started};
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "android")]
use android as platform;
#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(target_os = "windows")]
use windows as platform;

/// Mono audio shared by voice synthesis, playback, and the synthesis cache.
#[derive(Clone)]
pub(crate) struct Audio {
    pub samples: Arc<Vec<f32>>,
    pub rate: NonZeroU32,
    pub last: bool,
}

pub fn device_voices() -> Result<Vec<DeviceVoice>, SpeechError> {
    #[cfg(any(target_os = "android", target_os = "linux", target_os = "macos", target_os = "windows"))]
    {
        platform::voices()
    }
    #[cfg(not(any(target_os = "android", target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        Ok(Vec::new())
    }
}

pub(crate) fn synthesize(id: &str, text: &str, rate: f32, cancelled: impl Fn() -> bool) -> Result<Audio, SpeechError> {
    #[cfg(any(target_os = "android", target_os = "linux", target_os = "macos", target_os = "windows"))]
    {
        platform::synthesize(id, text, rate, cancelled)
    }
    #[cfg(not(any(target_os = "android", target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = (id, text, rate, cancelled);
        Err("Local device voices are unavailable on this platform.".into())
    }
}
