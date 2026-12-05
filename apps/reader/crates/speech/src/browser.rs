//! Adapter for the browser's Web Speech synthesis service.
use crate::SpeechError;
use crate::{DeviceVoice, SpeechChunk, SpeechEvent, SpeechSettings};
use async_channel::{Receiver, unbounded};
use audio_playback::PlaybackBackend;
use serde_json::json;
use wasm_bindgen::{closure::Closure, prelude::*};

#[wasm_bindgen(module = "/src/browser.js")]
extern "C" {
    pub fn available() -> bool;
    #[wasm_bindgen(js_name = deviceVoices)]
    fn browser_device_voices() -> String;
    #[wasm_bindgen(js_name = supportsLanguages)]
    fn browser_supports_languages(languages: &str) -> bool;

    type BrowserVoices;
    #[wasm_bindgen(constructor)]
    fn new(changed: &js_sys::Function) -> BrowserVoices;
    #[wasm_bindgen(method)]
    fn dispose(this: &BrowserVoices);

    type BrowserSpeech;
    #[wasm_bindgen(method, getter)]
    fn generation(this: &BrowserSpeech) -> f64;
    #[wasm_bindgen(method, getter)]
    fn paused(this: &BrowserSpeech) -> bool;
    #[wasm_bindgen(constructor, catch)]
    fn new(event: &js_sys::Function) -> Result<BrowserSpeech, JsValue>;
    #[wasm_bindgen(method, js_name = readItems)]
    fn read_items(this: &BrowserSpeech, count: usize, index: usize, cursor: u32) -> f64;
    #[wasm_bindgen(method, js_name = provideChunk)]
    fn provide_chunk(this: &BrowserSpeech, generation: f64, index: usize, cursor: u32, chunk: &str);
    #[wasm_bindgen(method, js_name = skipTo)]
    fn skip_to(this: &BrowserSpeech, index: usize) -> f64;
    #[wasm_bindgen(method, js_name = setEndFragment)]
    fn set_end_fragment(this: &BrowserSpeech, end: Option<usize>) -> f64;
    #[wasm_bindgen(method, catch)]
    fn configure(this: &BrowserSpeech, settings: &str) -> Result<(), JsValue>;
    #[wasm_bindgen(method, js_name = isCurrent)]
    fn is_current(this: &BrowserSpeech) -> bool;
    #[wasm_bindgen(method)]
    fn cancel(this: &BrowserSpeech) -> f64;
    #[wasm_bindgen(method)]
    fn stop(this: &BrowserSpeech);
    #[wasm_bindgen(method, js_name = setGain)]
    fn set_gain(this: &BrowserSpeech, gain: f32);
    #[wasm_bindgen(method)]
    fn pause(this: &BrowserSpeech);
    #[wasm_bindgen(method)]
    fn resume(this: &BrowserSpeech);
    #[wasm_bindgen(method)]
    fn dispose(this: &BrowserSpeech);
}

pub fn device_voices() -> Result<Vec<DeviceVoice>, SpeechError> {
    serde_json::from_str(&browser_device_voices()).map_err(|_| "Could not read installed local voices. Try opening the voice picker again.".into())
}

pub fn supports_languages(languages: &[String]) -> bool {
    browser_supports_languages(&json!(languages).to_string())
}

/// Retains a listener for voices that arrive after the reader opens.
pub struct AvailabilityWatch {
    browser: BrowserVoices,
    _changed: Closure<dyn FnMut()>,
}

impl AvailabilityWatch {
    pub fn new(changed: impl FnMut() + 'static) -> Self {
        let changed = Closure::own_aborting(changed);
        let browser = BrowserVoices::new(changed.as_ref().unchecked_ref());
        Self { browser, _changed: changed }
    }
}

impl Drop for AvailabilityWatch {
    fn drop(&mut self) {
        self.browser.dispose();
    }
}

/// Uses the same reader endpoint contract as native narration.
pub struct DesktopSpeech {
    browser: BrowserSpeech,
    events: Receiver<SpeechEvent>,
    _event: Closure<dyn FnMut(JsValue)>,
}

impl DesktopSpeech {
    pub fn new() -> Result<Self, SpeechError> {
        let (sender, events) = unbounded();
        let event = Closure::own_aborting(move |event: JsValue| {
            if let Some(event) = js_sys::JSON::stringify(&event).ok().and_then(|value| value.as_string()).and_then(|value| serde_json::from_str::<SpeechEvent>(&value).ok()) {
                let _ = sender.try_send(event);
            }
        });
        let browser = BrowserSpeech::new(event.as_ref().unchecked_ref())?;
        Ok(Self { browser, events, _event: event })
    }

    pub fn events(&self) -> Receiver<SpeechEvent> {
        self.events.clone()
    }
    pub fn configure(&self, settings: SpeechSettings) -> Result<(), SpeechError> {
        self.browser.configure(&json!(settings).to_string()).map_err(SpeechError::from)
    }

    pub fn read_items_from(&self, count: usize, start: usize, cursor: u32) -> u64 {
        self.browser.read_items(count, start, cursor) as u64
    }

    pub fn provide_chunk(&self, generation: u64, index: usize, cursor: u32, chunk: Option<SpeechChunk>) {
        self.browser.provide_chunk(generation as f64, index, cursor, &json!(chunk).to_string());
    }

    pub fn skip_to(&self, index: usize) -> u64 {
        self.browser.skip_to(index) as u64
    }
    pub fn set_end_fragment(&self, end: Option<usize>) -> u64 {
        self.browser.set_end_fragment(end) as u64
    }
    pub fn cancel(&self) -> u64 {
        self.browser.cancel() as u64
    }
    pub fn generation(&self) -> u64 {
        self.browser.generation() as u64
    }

    pub fn playback_requested(&self) -> bool {
        self.browser.is_current() && !self.browser.paused()
    }

    pub fn is_current(&self) -> bool {
        self.browser.is_current()
    }
}

impl Drop for DesktopSpeech {
    fn drop(&mut self) {
        self.browser.dispose();
    }
}

impl PlaybackBackend for DesktopSpeech {
    fn set_gain(&self, gain: f32) {
        self.browser.set_gain(gain);
    }
    fn set_playing(&self, playing: bool) -> Result<(), SpeechError> {
        if playing {
            self.browser.resume();
        } else {
            self.browser.pause();
        }
        Ok(())
    }
    fn stop(&self) {
        self.browser.stop();
    }
}
