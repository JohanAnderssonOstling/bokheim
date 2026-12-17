//! Device-local narration preferences, available without the speech runtime.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub use reader_types::NarrationVoice;

/// The voice's own pauses inside a paragraph, unscaled.
const DEFAULT_SENTENCE_PAUSE_PERCENT: u32 = 100;
/// Silence after each paragraph until the reader chooses another length.
const DEFAULT_PARAGRAPH_PAUSE_MS: u32 = 250;

fn default_sentence_pause_percent() -> u32 {
    DEFAULT_SENTENCE_PAUSE_PERCENT
}

fn default_paragraph_pause_ms() -> u32 {
    DEFAULT_PARAGRAPH_PAUSE_MS
}

/// A preference is attached either to a base language or to unspecified-language books.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum NarrationLanguage {
    Known(String),
    Unspecified,
}

impl From<String> for NarrationLanguage {
    fn from(language: String) -> Self {
        match language.as_str() {
            "" | "und" => Self::Unspecified,
            _ => Self::Known(language),
        }
    }
}

impl From<NarrationLanguage> for String {
    fn from(language: NarrationLanguage) -> Self {
        match language {
            NarrationLanguage::Known(language) => language,
            NarrationLanguage::Unspecified => "und".into(),
        }
    }
}

/// Saved on this device; installed voice identities are never synchronized.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "SavedNarrationPreferences")]
pub struct NarrationPreferences {
    /// Scale of the voice's pauses inside a paragraph, in percent.
    #[serde(rename = "narration_sentence_pause_percent")]
    pub sentence_pause_percent: u32,
    /// Milliseconds of silence after each paragraph, the same at every speed.
    #[serde(rename = "narration_paragraph_pause_ms")]
    pub paragraph_pause_ms: u32,
    /// One choice per base language, including books without a declared language.
    #[serde(rename = "narration_voices")]
    pub voices: BTreeMap<NarrationLanguage, NarrationVoice>,
}

impl Default for NarrationPreferences {
    fn default() -> Self {
        Self { sentence_pause_percent: DEFAULT_SENTENCE_PAUSE_PERCENT, paragraph_pause_ms: DEFAULT_PARAGRAPH_PAUSE_MS, voices: BTreeMap::new() }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct SavedNarrationPreferences {
    #[serde(default = "default_sentence_pause_percent")]
    narration_sentence_pause_percent: u32,
    #[serde(default = "default_paragraph_pause_ms")]
    narration_paragraph_pause_ms: u32,
    narration_voices: BTreeMap<NarrationLanguage, NarrationVoice>,
    narration_voice: Option<String>,
    narration_device_voice: Option<String>,
}

impl From<SavedNarrationPreferences> for NarrationPreferences {
    fn from(mut saved: SavedNarrationPreferences) -> Self {
        // Read the former global choice once; only the language map is saved.
        if saved.narration_voices.is_empty() {
            let choice = match saved.narration_voice.as_deref() {
                Some("Device") => saved.narration_device_voice.map(NarrationVoice::Device),
                Some("George") => Some(NarrationVoice::George),
                Some("Alba") => Some(NarrationVoice::Alba),
                _ => None,
            };
            if let Some(choice) = choice {
                let language = if matches!(choice, NarrationVoice::Device(_)) { NarrationLanguage::Unspecified } else { NarrationLanguage::Known("en".into()) };
                saved.narration_voices.insert(language, choice);
            }
        }
        #[cfg(target_os = "android")]
        for choice in saved.narration_voices.values_mut() {
            if *choice == NarrationVoice::George {
                *choice = NarrationVoice::Alba;
            }
        }
        Self { sentence_pause_percent: saved.narration_sentence_pause_percent, paragraph_pause_ms: saved.narration_paragraph_pause_ms, voices: saved.narration_voices }
    }
}
