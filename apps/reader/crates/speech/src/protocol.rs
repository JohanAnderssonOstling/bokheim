//! Text and events shared by native and browser narration.
use crate::{NarrationVoice, SpeechError};
use serde::Deserialize;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeechFailure {
    Interrupted,
    VoiceUnavailable,
    AudioOutput,
    Synthesis,
    Blocked,
    ServiceUnavailable,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SpeechEvent {
    Requested { generation: u64, index: usize, cursor: u32, max_chars: usize },
    Started { generation: u64, index: usize, marker: u64 },
    Finished { generation: u64 },
    Failed { generation: u64, failure: SpeechFailure, message: SpeechError },
    Selected { generation: u64, index: usize },
    TransportChanged { generation: u64 },
    Stopped { generation: u64 },
}

impl SpeechEvent {
    /// Every content event belongs to one generation of the speech session.
    pub fn generation(&self) -> u64 {
        match self {
            Self::Requested { generation, .. }
            | Self::Started { generation, .. }
            | Self::Finished { generation }
            | Self::Failed { generation, .. }
            | Self::Selected { generation, .. }
            | Self::TransportChanged { generation }
            | Self::Stopped { generation } => *generation,
        }
    }
}

/// A bounded piece of text with opaque reader-owned source handles. Speech
/// transports these handles unchanged; it never interprets source coordinates.
/// `next_cursor` is absent at the logical item's end.
#[derive(Debug, serde::Serialize)]
pub struct SpeechChunk {
    pub text: String,
    pub marker: u64,
    pub next_cursor: Option<u32>,
}

/// Pause lengths applied during synthesis. `sentence_scale` stretches or
/// shortens the pauses the voice makes inside a passage; `passage_gap` adds
/// seconds of silence after each passage, shortened by the reading speed.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct Pauses {
    pub sentence_scale: f32,
    pub passage_gap: f32,
}

impl Pauses {
    pub const NATURAL: Self = Self { sentence_scale: 1.0, passage_gap: 0.0 };
}

/// Book information presented by system playback controls.
#[derive(Clone, Default, PartialEq)]
pub struct MediaMetadata {
    pub title: String,
    pub author: String,
    pub chapter: String,
    pub chapter_key: usize,
    pub cover: Arc<[u8]>,
}

/// Apply voice, language, speed and pauses as one change, restarting at most once.
#[derive(Clone, PartialEq, serde::Serialize)]
pub struct SpeechSettings {
    pub rate: f32,
    pub pauses: Pauses,
    pub languages: Vec<String>,
    pub voice: NarrationVoice,
}

impl Default for SpeechSettings {
    fn default() -> Self {
        Self { rate: 1.0, pauses: Pauses::NATURAL, languages: Vec::new(), voice: NarrationVoice::default() }
    }
}
