//! The annotation editor used directly by the reader popup and notebook dialog.
use book_model::{AliasError, Annotation};
use gpui::prelude::*;
use gpui::{AnyElement, AnyWindowHandle, App, AppContext, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Pixels, Render, ScrollHandle, Window, deferred, div, px, rems};
use gpui_component::dialog::CancelDialog;
use gpui_component::input::{Input, InputState};
use gpui_component::{WindowExt, notification::Notification};
use library_backend::LibraryClient;
use ui_components as components;
use ui_text::text;
use web_time::{SystemTime, UNIX_EPOCH};

mod aliases;
mod controls;

pub enum EditorEvent {
    Deleted(String),
    Closed { open_reader: bool },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Completion {
    Dismiss,
    OpenReader,
    Delete,
}

/// Formatting and phrases are written when clicked; the note when the editor
/// closes. Hosts see each write through the library's change notice.
pub struct AnnotationEditor {
    library: LibraryClient,
    standalone: bool,
    pub annotation: Annotation,
    focus: FocusHandle,
    pub input: Entity<InputState>,
    scroll: ScrollHandle,
    alias_input: Entity<InputState>,
    alias_error: Option<AliasError>,
    window: AnyWindowHandle,
    closing: bool,
}

impl EventEmitter<EditorEvent> for AnnotationEditor {}
impl EventEmitter<DismissEvent> for AnnotationEditor {}

impl Focusable for AnnotationEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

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
            annotation,
            focus: cx.focus_handle(),
            input,
            scroll: ScrollHandle::default(),
            alias_input: cx.new(|cx| InputState::new(window, cx).placeholder(text!(reader::alias_name_or_phrase))),
            alias_error: None,
            window: window.window_handle(),
            closing: false,
        }
    }

    /// Stamps the annotation and queues its write. Writes run in call order.
    fn write(&mut self, delete: bool) -> impl Future<Output = Result<(), &'static str>> + use<> {
        self.annotation.modified_at = now().max(self.annotation.modified_at.saturating_add(1)).min(i64::MAX as u64);
        let deletion = delete.then(|| self.library.delete_annotation(self.annotation.id.clone(), self.annotation.modified_at as i64));
        let upsert = (!delete).then(|| self.library.upsert_annotation(self.annotation.clone()));
        async move {
            let result = match (deletion, upsert) {
                (Some(deletion), _) => deletion.await,
                (_, Some(upsert)) => upsert.await,
                _ => Ok(()),
            };
            result.map_err(|error| components::user_facing_error(&error, text!(browse::could_not_update_annotation)))
        }
    }

    fn edited(&mut self, cx: &mut Context<Self>) {
        let write = self.write(false);
        let window = self.window;
        cx.spawn(async move |_, cx| {
            let result = write.await;
            let _ = window.update(cx, |_, window, cx| report(result, window, cx));
        })
        .detach();
        cx.notify();
    }

    /// Writes a changed note (or deletes), then closes.
    ///
    /// Hosts read the annotation right after `Closed`, outside the write
    /// queue, so closing waits for the write. An editor its host already
    /// dropped only writes.
    pub fn finish(&mut self, completion: Completion, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.closing, true) {
            return;
        }
        let note = self.input.read(cx).value().to_string();
        let delete = completion == Completion::Delete;
        let changed = note != self.annotation.note;
        self.annotation.note = note;
        let write = (!self.annotation.is_external_pdf_annotation() && (delete || changed)).then(|| self.write(delete));
        let window = self.window;
        cx.spawn(async move |editor, cx| {
            let result = match write {
                Some(write) => write.await,
                None => Ok(()),
            };
            let _ = window.update(cx, |_, window, cx| {
                report(result, window, cx);
                let _ = editor.update(cx, |editor, cx| editor.close(completion, window, cx));
            });
        })
        .detach();
    }

    fn close(&mut self, completion: Completion, window: &mut Window, cx: &mut Context<Self>) {
        let active = self.focus.contains_focused(window, cx);
        if completion == Completion::Delete {
            cx.emit(EditorEvent::Deleted(self.annotation.id.clone()));
        }
        cx.emit(DismissEvent);
        cx.emit(EditorEvent::Closed { open_reader: completion == Completion::OpenReader && active });
        cx.notify();
    }
}

fn report(result: Result<(), &'static str>, window: &mut Window, cx: &mut App) {
    if let Err(message) = result {
        window.push_notification(Notification::error(message), cx);
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_millis().min(i64::MAX as u128) as u64)
}

impl AnnotationEditor {
    pub fn panel(&mut self, extra: Option<AnyElement>, max_height: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let theme = components::browser_theme(cx);
        let passage = (!self.annotation.exact_text.is_empty()).then(|| components::annotation_editor_passage(&self.annotation, theme).debug_selector(|| "notebook-full-annotation".into()).into_any_element());
        let open = components::action_button("notebook-open-reader", text!(browse::open_in_reader)).on_click(cx.listener(|editor, _, _, cx| editor.finish(Completion::OpenReader, cx)));
        let close = components::dialog_close_button("notebook-close-editor", theme).on_click(cx.listener(|editor, _, _, cx| editor.finish(Completion::Dismiss, cx)));
        let heading = components::spread_row(components::SPACE_SM).w_full().child(open).child(close);
        let passage = Some(components::full_width_column(components::SPACE_SM).when(self.standalone, |content| content.child(heading)).children(passage).children(extra).into_any_element());
        let prefix = if self.standalone { "notebook-editor" } else { "reader-annotation-popup" };
        let read_only = self.annotation.is_external_pdf_annotation();
        let controls = (!read_only).then(|| self.controls(prefix, theme, cx));
        let aliases = (!self.standalone && !read_only && self.annotation.recurring_scope().is_some()).then(|| self.alias_controls(cx));
        let controls = components::column(components::SPACE_SM).children(aliases).children(controls);
        let note = if read_only { components::supporting_text(self.annotation.note.clone(), theme).into_any_element() } else { Input::new(&self.input).appearance(false).w_full().into_any_element() };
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
        self.panel(None, max_height, cx)
    }
}

fn editor_max_height(window: &Window) -> Pixels {
    let insets = window.insets().effective();
    (window.viewport_size().height - insets.top - insets.bottom - px(components::SPACE_MD * 2.0)).max(px(1.0))
}

/// Center the shared editor within the visible window and dismiss it through its normal save path.
pub fn editor_overlay(editor: &Entity<AnnotationEditor>, extra: Option<AnyElement>, window: &mut Window, cx: &mut App) -> AnyElement {
    let height = editor_max_height(window);
    let panel = editor.update(cx, |editor, cx| editor.panel(extra, height, cx));
    let cancel = editor.clone();
    let dismiss = editor.clone();
    let panel = div().w(rems(components::ANNOTATION_EDITOR_WIDTH_REM)).max_w_full().key_context("Dialog").on_action(move |_: &CancelDialog, _, cx| {
        cancel.update(cx, |editor, cx| editor.finish(Completion::Dismiss, cx));
        cx.stop_propagation();
    }).child(panel);
    let scrim = components::modal_scrim("annotation-editor-scrim", components::browser_theme(cx)).on_click(move |_, _, cx| {
        dismiss.update(cx, |editor, cx| editor.finish(Completion::Dismiss, cx));
        cx.stop_propagation();
    });
    deferred(components::popup_overlay(components::PopupPlacement::Dialog, Some(scrim.into_any_element()), panel, window)).with_priority(1).into_any_element()
}
