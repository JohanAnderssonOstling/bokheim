use crate::AudiobookBook;
use crate::PlaybackError;
use audio_playback::PlaybackBackend;
#[cfg(target_arch = "wasm32")]
use library_backend::library::{BrowserAudiobook, PlaybackLocation};
use std::time::Duration;
use wasm_bindgen::{closure::Closure, prelude::*};

#[wasm_bindgen(module = "/src/web_audio.js")]
extern "C" {
    type BrowserAudio;
    #[wasm_bindgen(constructor, catch)]
    fn new(url: &str, artwork: &[u8], metadata: &JsValue, initial: f64, save: &js_sys::Function, changed: &js_sys::Function, direct: &JsValue, renew: &JsValue) -> Result<BrowserAudio, JsValue>;
    #[wasm_bindgen(method)]
    fn play(this: &BrowserAudio);
    #[wasm_bindgen(method)]
    fn pause(this: &BrowserAudio);
    #[wasm_bindgen(method)]
    fn seek(this: &BrowserAudio, position: f64);
    #[wasm_bindgen(method, js_name = setRate)]
    fn set_rate(this: &BrowserAudio, rate: f64);
    #[wasm_bindgen(method, js_name = setVolume)]
    fn set_volume(this: &BrowserAudio, volume: f32);
    #[wasm_bindgen(method)]
    fn position(this: &BrowserAudio) -> f64;
    #[wasm_bindgen(method, js_name = confirmedPosition)]
    fn confirmed_position(this: &BrowserAudio) -> Option<f64>;
    #[wasm_bindgen(method, js_name = lastConfirmedPosition)]
    fn last_confirmed_position(this: &BrowserAudio) -> f64;
    #[wasm_bindgen(method)]
    fn buffering(this: &BrowserAudio) -> bool;
    #[wasm_bindgen(method)]
    fn playing(this: &BrowserAudio) -> bool;
    #[wasm_bindgen(method, js_name = playbackRequested)]
    fn playback_requested(this: &BrowserAudio) -> bool;
    #[wasm_bindgen(method)]
    fn rate(this: &BrowserAudio) -> f64;
    #[wasm_bindgen(method, js_name = takeError)]
    fn take_error(this: &BrowserAudio) -> JsValue;
    #[wasm_bindgen(method)]
    fn failed(this: &BrowserAudio) -> bool;
    #[wasm_bindgen(method)]
    fn dispose(this: &BrowserAudio);
}

pub struct AudioEngine {
    browser: BrowserAudio,
    events: async_channel::Receiver<()>,
    // Keep the callback valid until dispose has detached browser event handlers.
    _save: Closure<dyn FnMut(f64, f64)>,
    _changed: Closure<dyn FnMut()>,
    _source: BrowserAudiobook,
}

impl AudioEngine {
    pub(crate) fn open(source: BrowserAudiobook, book: &AudiobookBook, initial: Duration, save_position: impl Fn(Duration, f32) + 'static) -> Result<Self, PlaybackError> {
        let (url, local_tracks): (&str, &[String]) = match &source.source.location {
            PlaybackLocation::LocalUrl(url) => (url, &[]),
            PlaybackLocation::LocalTracks(tracks) => ("", tracks),
            PlaybackLocation::Direct(direct) => (&direct.url, &[]),
        };
        let metadata = js_sys::JSON::parse(
            &serde_json::json!({"title": book.title, "artist": book.author.clone().unwrap_or_default(), "tracks": source.source.metadata.tracks, "localTrackUrls": local_tracks, "bookDuration": book.duration.as_secs_f64()}).to_string(),
        )
        .map_err(PlaybackError::from)?;
        let save = Closure::own_aborting(move |position: f64, progress: f64| {
            if let Some((position, progress)) = crate::browser_position_update(position, progress) {
                save_position(position, progress);
            }
        });
        let (updates, events) = async_channel::bounded(1);
        let changed = Closure::own_aborting(move || {
            let _ = updates.try_send(());
        });
        let browser = BrowserAudio::new(
            url,
            book.cover.as_ref().map(|cover| cover.bytes()).unwrap_or_default(),
            &metadata,
            initial.min(book.duration).as_secs_f64(),
            save.as_ref().unchecked_ref(),
            changed.as_ref().unchecked_ref(),
            &source.direct_config()?,
            &source.renewal(),
        )
        .map_err(PlaybackError::from)?;
        Ok(Self { browser, events, _save: save, _changed: changed, _source: source })
    }
    pub fn events(&self) -> async_channel::Receiver<()> {
        self.events.clone()
    }
    pub fn seek_to(&self, position: Duration) -> Result<(), PlaybackError> {
        self.browser.seek(position.as_secs_f64());
        Ok(())
    }
    pub fn set_tempo(&mut self, tempo: f32) -> Result<(), PlaybackError> {
        self.browser.set_rate(tempo as f64);
        Ok(())
    }
    pub fn position(&self) -> Duration {
        Duration::from_secs_f64(self.browser.position().max(0.0))
    }
    pub fn playback_requested(&self) -> bool {
        self.browser.playback_requested()
    }
    pub fn is_playing(&self) -> bool {
        self.browser.playing()
    }
    pub fn confirmed_position(&self) -> Option<Duration> {
        self.browser.confirmed_position().and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
    }
    pub fn last_confirmed_position(&self) -> Duration {
        Duration::try_from_secs_f64(self.browser.last_confirmed_position()).unwrap_or_default()
    }
    pub fn is_buffering(&self) -> bool {
        self.browser.buffering()
    }
    pub fn rate(&self) -> f64 {
        self.browser.rate()
    }
    pub fn take_error(&self) -> Option<PlaybackError> {
        let error = self.browser.take_error();
        (!error.is_null() && !error.is_undefined()).then(|| PlaybackError::from(error))
    }
    pub fn has_failed(&self) -> bool {
        self.browser.failed()
    }
}
impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.browser.dispose();
    }
}

impl PlaybackBackend for AudioEngine {
    fn set_playing(&self, playing: bool) -> Result<(), PlaybackError> {
        if playing {
            self.browser.play();
        } else {
            self.browser.pause();
        }
        Ok(())
    }
    fn set_gain(&self, volume: f32) {
        self.browser.set_volume(volume);
    }
    fn stop(&self) {
        self.browser.dispose();
    }
}
