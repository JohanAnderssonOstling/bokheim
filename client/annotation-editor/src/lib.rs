//! The annotation editor used directly by the reader popup and notebook dialog.
use book_model::Annotation;
use gpui::prelude::*;
use gpui::{AnyElement, AnyWindowHandle, App, AppContext, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Pixels, Render, ScrollHandle, Window, deferred, div, px, rems};
use gpui_component::dialog::CancelDialog;
use gpui_component::input::{Input, InputState};
use library_backend::LibraryClient;
use ui_components as components;
use ui_text::text;
use web_time::{SystemTime, UNIX_EPOCH};

mod aliases;
mod controls;

impl AnnotationEditor {
    pub fn new(library: LibraryClient, annotation: Annotation, standalone: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            let mut input = components::annotation_note_input(window, cx);
            input.set_value(annotation.note.clone(), window, cx);
            input
        });
        Self {
            library,
            standalone,
            saved: annotation.clone(),
            draft: annotation,
            focus: cx.focus_handle(),
            input,
            scroll: ScrollHandle::default(),
            alias_input: None,
            alias_error: None,
            window: window.window_handle(),
            state: EditorState::Idle,
        }
    }
}

pub enum EditorEvent {
    Changed(Annotation),
    Deleted(String),
    Closed { open_reader: bool },
}
impl EventEmitter<EditorEvent> for AnnotationEditor {}

pub struct AnnotationEditor {
    library: LibraryClient,
    standalone: bool,
    pub saved: Annotation,
    pub draft: Annotation,
    focus: FocusHandle,
    pub input: Entity<InputState>,
    scroll: ScrollHandle,
    alias_input: Option<Entity<InputState>>,
    alias_error: Option<&'static str>,
    window: AnyWindowHandle,
    pub state: EditorState,
}

impl EventEmitter<DismissEvent> for AnnotationEditor {}

impl Focusable for AnnotationEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Completion {
    Dismiss,
    OpenReader,
    Delete,
}

fn changed(a: &Annotation, b: &Annotation) -> bool {
    a.note != b.note || a.style != b.style || a.color != b.color || a.anchor != b.anchor
}

pub enum EditorState {
    Idle,
    Saving(Option<Completion>),
    Failed { error: String, completion: Option<Completion> },
    Closed,
}

impl AnnotationEditor {
    pub fn finish(&mut self, completion: Completion, window: &mut Window, cx: &mut Context<Self>) {
        match &mut self.state {
            EditorState::Closed | EditorState::Saving(Some(Completion::Delete)) => return,
            EditorState::Saving(pending) => {
                *pending = Some(completion);
                cx.notify();
                return;
            }
            _ => {}
        }
        self.draft.note = self.input.read(cx).value().to_string();
        if !self.draft.is_external_pdf_annotation() && (completion == Completion::Delete || changed(&self.draft, &self.saved)) {
            self.start_save(Some(completion), cx);
        } else {
            self.close(completion, window, cx);
        }
    }

    fn close(&mut self, completion: Completion, window: &mut Window, cx: &mut Context<Self>) {
        let active = self.focus.contains_focused(window, cx);
        self.state = EditorState::Closed;
        if completion == Completion::Delete {
            cx.emit(EditorEvent::Deleted(self.saved.id.clone()));
        }
        cx.emit(DismissEvent);
        cx.emit(EditorEvent::Closed { open_reader: completion == Completion::OpenReader && active });
        cx.notify();
    }

    pub fn retry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let EditorState::Failed { completion, .. } = &self.state else { return };
        if let Some(completion) = *completion {
            self.finish(completion, window, cx);
        } else {
            self.save(cx);
        }
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        if self.draft.is_external_pdf_annotation() || matches!(self.state, EditorState::Closed) {
            return;
        }
        self.draft.note = self.input.read(cx).value().to_string();
        if !matches!(self.state, EditorState::Saving(_)) {
            if changed(&self.draft, &self.saved) {
                self.start_save(None, cx);
                return;
            }
            self.state = EditorState::Idle;
        }
        cx.emit(EditorEvent::Changed(self.draft.clone()));
        cx.notify();
    }

    /// Keep one write in flight; later edits coalesce in the draft.
    fn start_save(&mut self, completion: Option<Completion>, cx: &mut Context<Self>) {
        let mut sent = self.draft.clone();
        sent.modified_at = now().max(self.saved.modified_at.saturating_add(1)).min(i64::MAX as u64);
        let backend = self.library.clone();
        let handle = self.window;
        self.draft.modified_at = sent.modified_at;
        if completion != Some(Completion::Delete) {
            cx.emit(EditorEvent::Changed(sent.clone()));
        }
        // Retain the component until its write is acknowledged.
        let editor = cx.entity();
        self.state = EditorState::Saving(completion);
        cx.spawn(async move |_, cx| {
            let deleting = completion == Some(Completion::Delete);
            let result = if deleting { backend.delete_annotation(sent.id.clone(), sent.modified_at as i64).await } else { backend.upsert_annotation(sent.clone()).await }
                .map_err(|error| components::user_facing_error(&error, text!(browse::could_not_update_annotation_your_changes_are_still_here)).to_owned());
            let sent = (!deleting).then_some(sent);
            let _ = handle.update(cx, |_, window, cx| editor.update(cx, |editor, cx| editor.did_save(sent, result, window, cx)));
        })
        .detach();
        cx.notify();
    }

    fn did_save(&mut self, sent: Option<Annotation>, result: Result<(), String>, window: &mut Window, cx: &mut Context<Self>) {
        let EditorState::Saving(completion) = &self.state else { return };
        let completion = *completion;
        if let Err(error) = result {
            self.state = EditorState::Failed { error, completion };
            cx.notify();
            return;
        }
        self.state = EditorState::Idle;
        let Some(sent) = sent else {
            self.close(Completion::Delete, window, cx);
            return;
        };
        self.saved = sent;
        self.draft.note = self.input.read(cx).value().to_string();
        if changed(&self.draft, &self.saved) || completion == Some(Completion::Delete) {
            self.start_save(completion, cx);
        } else if let Some(completion) = completion {
            self.close(completion, window, cx);
        } else {
            cx.notify();
        }
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_millis().min(i64::MAX as u128) as u64)
}

impl AnnotationEditor {
    pub fn has_changes(&self) -> bool {
        changed(&self.draft, &self.saved)
    }
}

impl AnnotationEditor {
    pub fn panel(&mut self, extra: Option<AnyElement>, max_height: Pixels, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = components::browser_theme(cx);
        let passage = (!self.draft.exact_text.is_empty()).then(|| components::annotation_editor_passage(&self.draft, theme).debug_selector(|| "notebook-full-annotation".into()).into_any_element());
        let open = components::action_button("notebook-open-reader", text!(browse::open_in_reader)).on_click(cx.listener(|editor, _, window, cx| {
            editor.finish(Completion::OpenReader, window, cx);
        }));
        let close = components::icon_button("notebook-close-editor", text!(common::close), gpui_component::IconName::Close).on_click(cx.listener(|editor, _, window, cx| {
            editor.finish(Completion::Dismiss, window, cx);
        }));
        let heading = div().w_full().flex().items_center().justify_between().gap(rems(0.5)).child(open).child(close);
        let passage = Some(div().w_full().flex().flex_col().gap(rems(0.5)).when(self.standalone, |content| content.child(heading)).children(passage).children(extra).into_any_element());
        let prefix = if self.standalone { "notebook-editor" } else { "reader-annotation-popup" };
        let read_only = self.draft.is_external_pdf_annotation();
        let controls = (!read_only).then(|| self.controls(prefix, theme, window, cx));
        let aliases = (!self.standalone && !read_only && self.draft.recurring_scope().is_some()).then(|| self.alias_controls(cx));
        let controls = div().flex().flex_col().gap(rems(0.5)).children(aliases).children(controls);
        let error = match &self.state {
            EditorState::Failed { error, .. } => Some(error.clone()),
            _ => None,
        };
        let controls = controls.when_some(error, |controls, error| {
            controls.child(components::error_text(theme).child(error)).child(
                components::action_row().child(components::action_button("notebook-retry-save", text!(common::retry)).on_click(cx.listener(|editor, _, window, cx| editor.retry(window, cx)))).child(
                    components::action_button("notebook-discard-edit", text!(browse::discard_changes)).on_click(cx.listener(|editor, _, window, cx| {
                        editor.draft = editor.saved.clone();
                        cx.emit(EditorEvent::Changed(editor.saved.clone()));
                        editor.close(Completion::Dismiss, window, cx);
                    })),
                ),
            )
        });
        let note = if read_only { components::supporting_text(self.draft.note.clone(), theme).into_any_element() } else { Input::new(&self.input).appearance(false).w_full().into_any_element() };
        components::annotation_editor_panel(passage, note, controls, &self.scroll, theme)
            .track_focus(&self.focus)
            .w_full()
            .max_h(max_height)
            .debug_selector(move || if prefix == "notebook-editor" { "notebook-annotation-editor".into() } else { prefix.into() })
            .into_any_element()
    }
}

impl Render for AnnotationEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let max_height = editor_max_height(window);
        self.panel(None, max_height, window, cx)
    }
}

fn editor_max_height(window: &Window) -> Pixels {
    let insets = window.insets().effective();
    (window.viewport_size().height - insets.top - insets.bottom - px(components::SPACE_MD * 2.0)).max(px(1.0))
}

/// Center the shared editor within the visible window and dismiss it through its normal save path.
pub fn editor_overlay(editor: &Entity<AnnotationEditor>, extra: Option<AnyElement>, window: &mut Window, cx: &mut App) -> AnyElement {
    let height = editor_max_height(window);
    let panel = editor.update(cx, |editor, cx| editor.panel(extra, height, window, cx));
    let cancel = editor.clone();
    let dismiss = editor.clone();
    let panel = div().w(rems(components::ANNOTATION_EDITOR_WIDTH_REM)).max_w_full().key_context("Dialog").on_action(move |_: &CancelDialog, window, cx| {
        cancel.update(cx, |editor, cx| editor.finish(Completion::Dismiss, window, cx));
        cx.stop_propagation();
    }).child(panel);
    let scrim = components::modal_scrim("annotation-editor-scrim", components::browser_theme(cx)).on_click(move |_, window, cx| {
        dismiss.update(cx, |editor, cx| editor.finish(Completion::Dismiss, window, cx));
        cx.stop_propagation();
    });
    deferred(components::popup_overlay(components::PopupPlacement::Dialog, Some(scrim.into_any_element()), panel, window)).with_priority(1).into_any_element()
}
