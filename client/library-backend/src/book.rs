//! Playback descriptions retained by native and browser audio clients.

use library_model::PlaybackMetadata;
use remote_book_access::DirectPlayback;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum PlaybackLocation {
    LocalUrl(String),
    LocalTracks(Vec<String>),
    Direct(DirectPlayback),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlaybackSource {
    pub metadata: PlaybackMetadata,
    pub location: PlaybackLocation,
}
