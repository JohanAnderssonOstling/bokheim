//! Device-local narration preferences, available without the speech runtime.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub use reader_types::NarrationVoice;

/// How long narration pauses between sentences and passages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum NarrationPauses {
    Short,
    #[default]
    Natural,
    Long,
    Longer,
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
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "SavedNarrationPreferences")]
pub struct NarrationPreferences {
    #[serde(rename = "narration_pauses")]
    pub pauses: NarrationPauses,
    /// One choice per base language, including books without a declared language.
    #[serde(rename = "narration_voices")]
    pub voices: BTreeMap<NarrationLanguage, NarrationVoice>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct SavedNarrationPreferences {
    narration_pauses: NarrationPauses,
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
        Self { pauses: saved.narration_pauses, voices: saved.narration_voices }
    }
}
