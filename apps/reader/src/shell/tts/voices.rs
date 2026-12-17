//! One installed-voice catalogue and discovery lifecycle for the application.
use gpui::{App, Global, Task};
use reader_speech::{DeviceVoice, SpeechError};
use ui_components::user_facing_error;
use ui_text::text;

#[derive(Default)]
pub(super) struct VoiceCatalog {
    result: Option<Result<Vec<DeviceVoice>, &'static str>>,
    task: Option<Task<()>>,
}
impl Global for VoiceCatalog {}

impl VoiceCatalog {
    pub fn get(cx: &App) -> &Self {
        cx.global::<Self>()
    }
    pub fn voices(&self) -> &[DeviceVoice] {
        self.result.as_ref().and_then(|result| result.as_ref().ok()).map_or(&[], Vec::as_slice)
    }
    pub fn status(&self) -> Option<&'static str> {
        if self.loading() { Some(text!(reader::finding_installed_local_voices)) } else { self.result.as_ref()?.as_ref().err().copied() }
    }
    pub fn loading(&self) -> bool {
        self.task.is_some()
    }

    pub fn ensure(cx: &mut App) {
        if cx.has_global::<Self>() {
            return;
        }
        cx.set_global(Self::default());
        Self::reload(cx);
    }

    pub fn reload(cx: &mut App) {
        if Self::get(cx).loading() {
            return;
        }
        let task = cx.spawn(async move |cx| {
            let result = {
                let discovery = cx.background_executor().spawn(async { reader_speech::device_voices() });
                let timer = cx.background_executor().timer(std::time::Duration::from_secs(20));
                futures_lite::future::or(discovery, async {
                    timer.await;
                    Err(text!(reader::local_voice_discovery_took_too_long_try_again).into())
                })
                .await
            };
            cx.update(|cx| cx.global_mut::<Self>().loaded(result));
        });
        cx.global_mut::<Self>().task = Some(task);
    }

    pub fn loaded(&mut self, result: Result<Vec<DeviceVoice>, SpeechError>) {
        self.task = None;
        self.result = Some(result.map_err(|error| user_facing_error(&error, text!(reader::couldn_t_load_the_selected_voice_try_another_voice_if_it_persists))));
    }
}
