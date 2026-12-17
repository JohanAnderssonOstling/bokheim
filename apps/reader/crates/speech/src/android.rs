//! Android notification controls act on the speech worker directly, then notify
//! the reader so its dock and highlighting follow the same playback state.
use super::{Command, Shared, SpeechClient, SpeechEvent, SpeechFailure, recover_lock};
use crate::{MediaMetadata, SpeechError};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, Weak, atomic::Ordering};

type Bridge = dyn Fn(&str) -> Result<(), SpeechError> + Send + Sync;
static BRIDGE: OnceLock<Box<Bridge>> = OnceLock::new();
static SESSIONS: OnceLock<Mutex<HashMap<u64, Arc<Session>>>> = OnceLock::new();

struct Session {
    shared: Weak<Shared>,
    client: Arc<SpeechClient>,
    last_state: Mutex<Option<NotificationState>>,
}

#[derive(PartialEq)]
struct NotificationState {
    metadata: Arc<MediaMetadata>,
    paused: bool,
    preparing: bool,
    rate: u32,
}

impl Session {
    fn state(&self) -> Option<NotificationState> {
        let shared = self.shared.upgrade()?;
        let preparing = shared.lock(&shared.output).upgrade().is_none_or(|output| output.empty());
        Some(NotificationState { metadata: recover_lock(&self.client.metadata).clone(), paused: shared.paused.load(Ordering::Acquire), preparing, rate: shared.lock(&self.client.settings).rate.to_bits() })
    }
}

fn sessions() -> &'static Mutex<HashMap<u64, Arc<Session>>> {
    SESSIONS.get_or_init(Default::default)
}

fn session(id: u64) -> Option<Arc<Session>> {
    recover_lock(sessions()).get(&id).cloned()
}

pub fn initialize(dispatch: impl Fn(&str) -> Result<(), SpeechError> + Send + Sync + 'static) {
    let _ = BRIDGE.set(Box::new(dispatch));
}

pub(super) fn start(shared: &Arc<Shared>, client: Arc<SpeechClient>) -> Result<(), SpeechError> {
    let id = client.id;
    if session(id).is_some() {
        changed(id);
        return Ok(());
    }
    recover_lock(sessions()).insert(id, Arc::new(Session { shared: Arc::downgrade(shared), client, last_state: Mutex::new(None) }));
    let result = match BRIDGE.get() {
        Some(dispatch) => dispatch(&json!({"command":"start", "id":id}).to_string()),
        None => Err("Android speech service is unavailable".into()),
    };
    if result.is_err() {
        remove(id);
    }
    result
}

pub(super) fn stop(id: u64) {
    end(id, "stop");
}

pub(super) fn detach(id: u64) {
    end(id, "detach");
}

fn end(id: u64, command: &str) {
    if recover_lock(sessions()).remove(&id).is_some() {
        if let Some(dispatch) = BRIDGE.get() {
            let _ = dispatch(&json!({"command":command, "id":id}).to_string());
        }
    }
}

pub(super) fn chapter_finished(id: u64, chapter: usize) {
    if let Some(dispatch) = BRIDGE.get() {
        let _ = dispatch(&json!({"command":"sleepChapterFinished", "id":id, "chapter":chapter}).to_string());
    }
}

pub(super) fn remove(id: u64) {
    recover_lock(sessions()).remove(&id);
}

pub fn failed(id: u64, generation: u64, message: SpeechError) {
    if let Some(session) = session(id) {
        let _ = session.client.try_send(SpeechEvent::Failed { generation, failure: SpeechFailure::AudioOutput, message });
    }
}

/// Read once when the service starts or receives a state-change signal.
pub fn snapshot(id: u64) -> Option<String> {
    let session = session(id)?;
    let state = session.state()?;
    Some(
        json!({"id":id, "title":if state.metadata.title.is_empty() { "Read aloud" } else { &state.metadata.title }, "author":state.metadata.author, "chapter":state.metadata.chapter, "chapterKey":state.metadata.chapter_key, "coverBase64":STANDARD.encode(&state.metadata.cover), "paused":state.paused, "preparing":state.preparing,
        "rate":f32::from_bits(state.rate)})
        .to_string(),
    )
}

pub(super) fn changed(id: u64) {
    if let Some(dispatch) = BRIDGE.get() {
        changed_with(id, dispatch.as_ref());
    }
}

pub(super) fn changed_for(shared: &Shared) {
    let id = recover_lock(sessions()).iter().find(|(_, session)| std::ptr::eq(session.shared.as_ptr(), shared)).map(|(&id, _)| id);
    if let Some(id) = id {
        changed(id);
    }
}

fn changed_with(id: u64, dispatch: &Bridge) {
    let Some(session) = session(id) else { return };
    let Some(state) = session.state() else { return };
    let mut last = recover_lock(&session.last_state);
    if last.as_ref() == Some(&state) {
        return;
    }
    *last = Some(state);
    drop(last);
    if dispatch(&json!({"command":"update", "id":id}).to_string()).is_err() {
        *recover_lock(&session.last_state) = None;
    }
}

/// Pause/stop take effect immediately even when the reader is in the background.
/// Selection publishes the new generation before any replacement audio is queued.
pub fn control(id: u64, action: &str) -> bool {
    let Some(session) = session(id) else { return false };
    let Some(shared) = session.shared.upgrade() else { return false };
    let mut owner = shared.lock(&shared.route);
    if owner.as_ref().map(|client| client.id) != Some(session.client.id) {
        return false;
    }
    let event = match action {
        "pause" | "resume" => {
            let paused = action == "pause";
            shared.set_paused(paused, &session.client);
            SpeechEvent::TransportChanged { generation: session.client.generation.load(Ordering::Acquire) }
        }
        "stop" => {
            shared.paused.store(true, Ordering::Release);
            let stopped = shared.invalidate_audio();
            session.client.generation.store(stopped, Ordering::Release);
            shared.count.store(0, Ordering::Release);
            let _ = shared.commands.send(Command::Stop { generation: stopped });
            remove(id);
            SpeechEvent::Stopped { generation: stopped }
        }
        "back" | "forward" => {
            let current = shared.cursor.load(Ordering::Acquire);
            let count = shared.count.load(Ordering::Acquire).min(shared.end.load(Ordering::Acquire));
            if current >= count {
                return true;
            }
            let index = if action == "back" { current.checked_sub(1) } else { current.checked_add(1).filter(|index| *index < count) };
            let Some(index) = index else { return true };
            let sent = session.client.restart(&shared, index, true);
            changed(id);
            return sent;
        }
        _ => return false,
    };
    changed(id);
    let delivered = session.client.try_send(event).is_ok();
    if action == "stop" {
        owner.take();
    }
    delivered
}

#[cfg(test)]
mod tests {
    use super::super::NEXT_CLIENT;
    use super::*;
    use crate::SpeechSettings;
    use std::sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize},
        mpsc,
    };

    fn fixture() -> (u64, Arc<Shared>, mpsc::Receiver<Command>, async_channel::Receiver<SpeechEvent>) {
        let (commands, receiver) = mpsc::channel();
        let shared = Arc::new(Shared {
            commands,
            generation: AtomicU64::new(7),
            paused: AtomicBool::new(false),
            cursor: AtomicUsize::new(3),
            count: AtomicUsize::new(6),
            end: AtomicUsize::new(usize::MAX),
            output: Mutex::new(Weak::new()),
            gain: std::sync::atomic::AtomicU32::new(1.0f32.to_bits()),
            route: Mutex::new(None),
        });
        let (events, received) = async_channel::unbounded();
        let id = NEXT_CLIENT.fetch_add(1, Ordering::Relaxed);
        let client = Arc::new(SpeechClient { id, generation: AtomicU64::new(7), settings: Mutex::new(SpeechSettings::default()), metadata: Mutex::default(), events });
        *shared.route.lock().unwrap() = Some(client.clone());
        recover_lock(sessions()).insert(id, Arc::new(Session { shared: Arc::downgrade(&shared), client, last_state: Mutex::new(None) }));
        (id, shared, receiver, received)
    }

    #[test]
    fn background_controls_change_audio_before_ui_consumes_events() {
        let (id, shared, _, events) = fixture();
        assert!(control(id, "pause"));
        assert!(shared.paused.load(Ordering::Acquire));
        assert!(control(id, "resume"));
        assert!(!shared.paused.load(Ordering::Acquire));
        assert!(matches!(events.try_recv().unwrap(), SpeechEvent::TransportChanged { generation: 7 }));
        assert!(control(id, "stop"));
        assert!(snapshot(id).is_none());
        assert!(!control(id, "resume"));
        remove(id);
    }

    #[test]
    fn controls_from_a_previous_reader_cannot_change_the_active_readers_audio() {
        let (id, shared, commands, events) = fixture();
        shared.route.lock().unwrap().take();
        for action in ["pause", "resume", "stop", "back", "forward"] {
            assert!(!control(id, action));
        }
        assert!(!shared.paused.load(Ordering::Acquire));
        assert_eq!(shared.generation.load(Ordering::Acquire), 7);
        assert_eq!(shared.cursor.load(Ordering::Acquire), 3);
        assert_eq!(shared.count.load(Ordering::Acquire), 6);
        assert!(commands.try_recv().is_err());
        assert!(events.try_recv().is_err());
        remove(id);
    }

    #[test]
    fn item_skip_invalidates_audio_and_updates_ui_generation_before_new_audio() {
        let (id, shared, commands, events) = fixture();
        assert!(control(id, "forward"));
        assert_eq!(shared.generation.load(Ordering::Acquire), 8);
        assert!(matches!(events.try_recv().unwrap(), SpeechEvent::Selected { generation: 8, index: 4 }));
        assert!(matches!(commands.try_recv().unwrap(), Command::Read { generation: 8, start: 4, .. }));
        remove(id);
        assert!(!control(id, "pause"));
    }

    #[test]
    fn item_navigation_preserves_pause_and_stops_at_boundaries() {
        let (id, shared, commands, events) = fixture();
        shared.paused.store(true, Ordering::Release);
        assert!(control(id, "back"));
        assert!(shared.paused.load(Ordering::Acquire));
        assert_eq!(shared.cursor.load(Ordering::Acquire), 2);
        assert!(matches!(commands.try_recv().unwrap(), Command::Read { start: 2, .. }));
        assert!(matches!(events.try_recv().unwrap(), SpeechEvent::Selected { index: 2, .. }));
        shared.cursor.store(0, Ordering::Release);
        let generation = shared.generation.load(Ordering::Acquire);
        assert!(control(id, "back"));
        assert_eq!(shared.generation.load(Ordering::Acquire), generation);
        assert!(commands.try_recv().is_err());
        shared.cursor.store(5, Ordering::Release);
        assert!(control(id, "forward"));
        assert_eq!(shared.generation.load(Ordering::Acquire), generation);
        assert!(commands.try_recv().is_err());
        remove(id);
    }

    #[test]
    fn notification_stop_retires_output_without_waiting_for_the_reader() {
        let (id, shared, commands, events) = fixture();
        assert!(control(id, "stop"));
        assert!(matches!(commands.try_recv().unwrap(), Command::Stop { generation: 8 }));
        assert_eq!(shared.count.load(Ordering::Acquire), 0);
        assert!(shared.paused.load(Ordering::Acquire));
        assert!(snapshot(id).is_none());
        assert!(matches!(events.try_recv().unwrap(), SpeechEvent::Stopped { generation: 8 }));
        remove(id);
    }

    #[test]
    fn notification_metadata_survives_pause_and_is_removed_when_stopped() {
        let (id, shared, _commands, _events) = fixture();
        *session(id).unwrap().client.metadata.lock().unwrap() = Arc::new(MediaMetadata { title: "A book".into(), author: "Author".into(), chapter: "Chapter 2 · Garden".into(), chapter_key: 2, cover: vec![1, 2, 3].into() });
        shared.paused.store(true, Ordering::Release);
        let state: serde_json::Value = serde_json::from_str(&snapshot(id).unwrap()).unwrap();
        assert_eq!(state["author"], "Author");
        assert_eq!(state["chapter"], "Chapter 2 · Garden");
        assert_eq!(state["coverBase64"], "AQID");
        assert_eq!(state["paused"], true);
        assert!(control(id, "stop"));
        assert!(snapshot(id).is_none());
        remove(id);
    }

    #[test]
    fn notification_signals_only_when_its_presented_state_changes() {
        let (id, shared, _, _) = fixture();
        let sent = Arc::new(Mutex::new(Vec::new()));
        let messages = sent.clone();
        let dispatch = move |command: &str| {
            messages.lock().unwrap().push(command.to_owned());
            Ok(())
        };
        changed_with(id, &dispatch);
        changed_with(id, &dispatch);
        assert_eq!(sent.lock().unwrap().len(), 1);
        shared.paused.store(true, Ordering::Release);
        changed_with(id, &dispatch);
        assert_eq!(sent.lock().unwrap().len(), 2);
        Arc::make_mut(&mut session(id).unwrap().client.metadata.lock().unwrap()).title = "Another title".into();
        changed_with(id, &dispatch);
        assert_eq!(sent.lock().unwrap().len(), 3);
        session(id).unwrap().client.settings.lock().unwrap().rate = 1.5;
        changed_with(id, &dispatch);
        assert_eq!(sent.lock().unwrap().len(), 4);
        remove(id);
        changed_with(id, &dispatch);
        assert_eq!(sent.lock().unwrap().len(), 4);
        remove(id);
    }
}
