use crate::library::services::LibraryContext;
use annotation_editor::{AnnotationEditor, EditorEvent};
use book_model::Annotation;
use gpui::{AppContext, Context, DismissEvent, Entity, Focusable, Subscription, Window};
use library_model::ReaderDestination;
use super::NotebookPage;

pub(super) struct EditorPopover {
    pub view: Entity<AnnotationEditor>,
    _dismiss: Subscription,
}

pub(super) fn show(library: LibraryContext, title: String, annotation: Annotation, window: &mut Window, cx: &mut Context<NotebookPage>) -> EditorPopover {
    let editor = cx.new(|cx| AnnotationEditor::new(library.backend().clone(), annotation, true, window, cx));
    let update_library = library.clone();
    cx.subscribe(&editor, move |_, editor, event: &EditorEvent, cx| {
        if let EditorEvent::Closed { open_reader: true } = event {
            let annotation = editor.read(cx).saved.clone();
            library.open_book_at(annotation.book_id, title.clone(), Some(ReaderDestination::Annotation(annotation.anchor)), cx);
        } else if matches!(event, EditorEvent::Closed { .. }) {
            let _ = update_library.session().update(cx, |session, cx| session.refresh_notebook(cx));
        }
    })
    .detach();
    let dismiss = cx.subscribe_in(&editor, window, |page, editor, _: &DismissEvent, window, cx| {
        let Some(popover) = page.annotation_editor.take_if(|popover| popover.view.entity_id() == editor.entity_id()) else { return };
        if popover.view.read(cx).focus_handle(cx).contains_focused(window, cx) {
            page.focus.focus(window, cx);
        }
        cx.notify();
    });
    let focus = editor.focus_handle(cx);
    focus.focus(window, cx);
    EditorPopover { view: editor, _dismiss: dismiss }
}

#[cfg(all(test, not(target_arch = "wasm32"), not(feature = "kobo")))]
mod tests;
