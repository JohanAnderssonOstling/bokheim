//! Playback transport and PCM consumption shared by audio and speech.
use operation_failure::OperationError;

#[cfg(not(target_arch = "wasm32"))]
mod pcm;
#[cfg(not(target_arch = "wasm32"))]
pub use pcm::*;
#[cfg(feature = "device")]
mod output;
#[cfg(feature = "device")]
pub use output::{Output, OutputControl, open_default};

/// The active output executes transport; content sources only supply media.
pub trait PlaybackBackend {
    fn set_playing(&self, playing: bool) -> Result<(), OperationError>;
    fn set_gain(&self, _gain: f32) {}
    fn stop(&self) {
        let _ = self.set_playing(false);
    }
    #[cfg(target_os = "android")]
    fn chapter_finished(&self, _chapter: usize) {}
}

#[derive(Clone, Copy, Default, PartialEq)]
pub enum PlaybackStatus {
    #[default]
    Stopped,
    Paused,
    Running,
}

/// Media-specific events expose ordinary transport observations to playback.
pub trait PlaybackEvent<B: PlaybackBackend> {
    fn playback_state(&self, backend: &mut B) -> Result<Option<PlaybackStatus>, OperationError>;
}
