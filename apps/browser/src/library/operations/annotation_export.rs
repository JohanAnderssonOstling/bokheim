//! Shared, device-local export dialog for Settings and the library switcher.

use ui_text::text;

use super::{LibraryOperationDialog, operation_panel};
use app::AppClient;
use crate::navigation::Sidebar;
use gpui::prelude::*;
use gpui::{AnyWindowHandle, App, Context, DismissEvent, Entity, FocusHandle, Focusable, SharedString, Subscription, Task, Window, div};
use gpui_component::Disableable;
use gpui_component::WindowExt;
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{InputEvent, InputState};
use library_backend::LibraryClient;
use library_model::{AnnotationExportBook, AnnotationExportFailureKind, AnnotationExportFormat, AnnotationExportOptions, AnnotationExportOutcome, AnnotationExportReport, LibraryId};
use std::path::PathBuf;
use ui_components::{self as components, user_facing_error};

fn export_failure_message(kind: AnnotationExportFailureKind) -> &'static str {
    match kind {
        AnnotationExportFailureKind::Busy => text!(browse::export_destination_busy),
        AnnotationExportFailureKind::Unavailable => text!(browse::export_destination_unavailable),
        AnnotationExportFailureKind::Changed => text!(browse::export_changed),
        AnnotationExportFailureKind::InvalidData => text!(browse::export_book_unreadable),
        AnnotationExportFailureKind::Identity => text!(browse::export_book_mismatch),
        AnnotationExportFailureKind::Unsupported => text!(browse::export_format_unsupported),
        AnnotationExportFailureKind::LimitExceeded => text!(browse::export_limit_reached),
        AnnotationExportFailureKind::Io => text!(browse::export_save_failed),
        AnnotationExportFailureKind::Tracking => text!(browse::export_finish_failed),
    }
}

pub(crate) fn open_annotation_export(backend: AppClient, navigation: Option<Entity<Sidebar>>, id: LibraryId, name: String, window: &mut Window, cx: &mut App) {
    crate::ui::after_menu_dismiss(window, cx, move |window, cx| {
        if let Some(navigation) = navigation {
            let _ = navigation.update(cx, |navigation, cx| navigation.finish_library_switcher(window, cx));
        }
        let library = match backend.management.library(id) {
            Ok(library) => library,
            Err(error) => {
                crate::ui::notify_error("annotation-export", user_facing_error(&error, text!(browse::could_not_load_annotations_close_the_dialog_and_try_again)), window, cx);
                return;
            }
        };
        let view = cx.new(|cx| AnnotationExportDialog::new(library, name, &backend.preferences, window, cx));
        let focus = view.focus_handle(cx);
        let width = (window.input_viewport().size.width - gpui::px(components::SPACE_MD * 2.0)).max(gpui::px(1.0)).min(window.rem_size() * 40.625);
        window.open_dialog(cx, move |dialog, _, _| dialog.w(width).max_w_full().p_0().gap_0().close_button(false).keyboard_confirm(false).child(view.clone()));
        focus.focus(window, cx);
    });
}

struct AnnotationExportDialog {
    focus: FocusHandle,
    window: AnyWindowHandle,
    library: LibraryClient,
    name: String,
    folder: Entity<InputState>,
    books: Vec<AnnotationExportBook>,
    loading: bool,
    formats: Vec<AnnotationExportFormat>,
    exporting: bool,
    report: Option<AnnotationExportReport>,
    destination: Option<PathBuf>,
    error: Option<SharedString>,
    _input: Subscription,
    _load: Task<()>,
}

impl gpui::EventEmitter<DismissEvent> for AnnotationExportDialog {}
impl LibraryOperationDialog for AnnotationExportDialog {
    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.close_dialog(cx);
    }
}
impl Focusable for AnnotationExportDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl AnnotationExportDialog {
    fn new(library: LibraryClient, name: String, preferences: &app_preferences::Client, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let folder = cx.new(|cx| InputState::new(window, cx).placeholder(text!(browse::export_folder)));
        let input = cx.subscribe_in(&folder, window, |view, _, event, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                view.start_export(cx);
            }
            cx.notify();
        });
        let default_folder = preferences.default_annotation_export_folder();
        let source = library.clone();
        let load = cx.spawn(async move |view, cx| {
            let books = source.annotation_export_snapshot().await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.loading = false;
                match books {
                    Ok(books) => view.books = books,
                    Err(error) => view.error = Some(user_facing_error(&error, text!(browse::could_not_load_annotations_close_the_dialog_and_try_again)).into()),
                }
                match default_folder {
                    Ok(Some(base)) => {
                        let destination = library_backend::annotation_export_destination(&PathBuf::from(base), &view.name);
                        view.folder.update(cx, |folder, cx| folder.set_value(destination.to_string_lossy().into_owned(), window, cx));
                    }
                    Ok(None) => {}
                    Err(error) => view.error = Some(user_facing_error(&error, text!(browse::could_not_read_the_default_export_folder_choose_an_export_folder)).into()),
                }
                cx.notify();
            });
        });
        Self {
            focus: cx.focus_handle(),
            window: window.window_handle(),
            library,
            name,
            folder,
            books: vec![],
            loading: true,
            formats: vec![AnnotationExportFormat::Markdown],
            exporting: false,
            report: None,
            destination: None,
            error: None,
            _input: input,
            _load: load,
        }
    }

    fn format_count(&self, format: AnnotationExportFormat) -> usize {
        self.books.iter().filter(|book| format.supports_book(book.format)).count()
    }

    fn options(&self, cx: &App) -> Option<AnnotationExportOptions> {
        if self.loading || self.exporting || self.report.is_some() {
            return None;
        }
        let formats = self.formats.clone();
        let destination = PathBuf::from(self.folder.read(cx).value().trim());
        if formats.is_empty() || (formats.contains(&AnnotationExportFormat::Markdown) && !destination.is_absolute()) {
            return None;
        }
        Some(AnnotationExportOptions { destination, formats, install_readers: true })
    }

    fn choose_folder(&mut self, cx: &mut Context<Self>) {
        let selection = cx.prompt_for_paths(gpui::PathPromptOptions { directory: None, files: false, directories: true, multiple: false, prompt: Some(text!(browse::choose_annotation_export_folder).into()) });
        cx.spawn(async move |view, cx| {
            let Ok(Ok(Some(paths))) = selection.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = view.update_in(cx, |view, window, cx| {
                view.folder.update(cx, |folder, cx| folder.set_value(path.to_string_lossy().into_owned(), window, cx));
                cx.notify();
            });
        })
        .detach();
    }

    fn start_export(&mut self, cx: &mut Context<Self>) {
        let Some(options) = self.options(cx) else { return };
        self.destination = Some(options.destination.clone());
        self.exporting = true;
        self.error = None;
        let library = self.library.clone();
        let handle = self.window;
        // An accepted export finishes even when the dialog is closed.
        cx.spawn(async move |view, cx| {
            let result = library.export_annotations(options).await;
            if let Ok(report) = &result {
                for result in &report.results {
                    if let AnnotationExportOutcome::Failed(error) = &result.outcome {
                        log::warn!("Annotation export failed for {}: {error}", result.destination.path.display());
                    }
                }
            }
            let failed = result.is_err();
            let partial = result.as_ref().is_ok_and(|report| report.summary().has_errors);
            let message = match &result {
                Err(error) => user_facing_error(error, text!(browse::export_failed)),
                Ok(_) if partial => text!(browse::export_finished_with_errors),
                Ok(_) => text!(browse::annotations_exported),
            };
            let updated = view.update(cx, |view, cx| {
                view.exporting = false;
                match result {
                    Ok(report) => view.report = Some(report),
                    Err(_) => view.error = Some(message.into()),
                }
                cx.notify();
            });
            if updated.is_err() {
                let _ = handle.update(cx, |_, window, cx| {
                    if failed {
                        crate::ui::notify_error("annotation-export", message, window, cx);
                    } else if partial {
                        crate::ui::notify_warning("annotation-export", message, window, cx);
                    } else {
                        crate::ui::notify_info("annotation-export", message, window, cx);
                    }
                });
            }
        })
        .detach();
        cx.notify();
    }

    fn render_options(&self, window: &Window, cx: &Context<Self>) -> gpui::Div {
        let theme = components::browser_theme(cx);
        let mut formats = components::column(components::SPACE_SM).debug_selector(|| "annotation-export-formats".into()).child(components::section_title(text!(browse::export_formats)));
        for (format, label, unit) in [
            (AnnotationExportFormat::Markdown, text!(browse::markdown), "books"),
            (AnnotationExportFormat::Foliate, text!(browse::foliate), text!(browse::epubs)),
            (AnnotationExportFormat::Readest, text!(browse::readest), text!(browse::epubs)),
            (AnnotationExportFormat::Pdf, text!(browse::pdf), text!(browse::pdfs)),
        ] {
            let count = self.format_count(format);
            formats = formats.child(
                components::spread_row(components::SPACE_MD)
                    .child(Checkbox::new(SharedString::from(format!("annotation-export-format-{format:?}"))).label(label).checked(self.formats.contains(&format)).disabled(self.loading || count == 0).on_click(cx.listener(
                        move |view, selected, _, cx| {
                            view.formats.retain(|selected| *selected != format);
                            if *selected {
                                view.formats.push(format);
                            }
                            cx.notify();
                        },
                    )))
                    .child(components::supporting_text(SharedString::from(format!(text!(browse::count_with_unit), count = count, unit = unit)), theme)),
            );
        }
        let mut body = components::column(components::SPACE_MD).child(formats);
        if self.formats.contains(&AnnotationExportFormat::Markdown) {
            body = body.child(
                components::column(components::SPACE_SM).child(components::section_title(text!(browse::export_folder))).child(
                    components::row(components::SPACE_SM)
                        .child(div().flex_1().min_w_0().child(components::browser_path_input("annotation-export-folder-label", &self.folder, self.loading, theme, window, cx)))
                        .child(components::action_button("annotation-export-browse", text!(browse::browse)).disabled(self.loading).on_click(cx.listener(|view, _, _, cx| view.choose_folder(cx)))),
                ),
            );
        }
        if self.formats.contains(&AnnotationExportFormat::Markdown) && !self.loading && !PathBuf::from(self.folder.read(cx).value().trim()).is_absolute() {
            body = body.child(components::supporting_text(text!(browse::export_folder_invalid), theme));
        }
        if !self.loading && self.books.is_empty() {
            body = body.child(components::supporting_text(text!(browse::no_annotations_to_export), theme));
        }
        if self.loading {
            body = body.child(components::supporting_text(text!(common::loading), theme));
        }
        body
    }

    fn render_report(&self, report: &AnnotationExportReport, cx: &Context<Self>) -> gpui::Div {
        let theme = components::browser_theme(cx);
        let summary = report.summary();
        let mut body = components::column(components::SPACE_SM)
            .child(components::section_title(if summary.has_errors { text!(browse::export_finished_with_errors) } else { text!(browse::annotations_exported) }))
            .child(components::supporting_text(SharedString::from(format!(text!(browse::saved_not_saved), failed = summary.failed, written = summary.written)), theme));
        if summary.readers_updated {
            body = body.child(components::supporting_text(text!(browse::reopen_the_book_in_foliate_or_readest_to_load_the_exported_annotations), theme));
        }
        for result in &report.results {
            if let AnnotationExportOutcome::Failed(_) = &result.outcome {
                let message = if result.file_written() {
                    format!(text!(browse::file_saved_finishing_export_failed), components::path_label(&result.destination.path))
                } else {
                    format!(
                        "{}: {}",
                        components::path_label(&result.destination.path),
                        result.failure.map_or_else(|| export_failure_message(AnnotationExportFailureKind::Io), |failure| user_facing_error(&failure, export_failure_message(failure.kind)))
                    )
                };
                body = body.child(components::error_text(theme).child(SharedString::from(message)));
            }
        }
        body
    }
}

#[cfg(all(test, not(feature = "kobo")))]
mod tests {
    use super::*;
    use book_model::{Annotation, AnnotationAnchor, AnnotationStyle};
    use gpui::TestAppContext;
    use library_model::ROOT_DIR_ID;
    use std::fs;

    #[gpui::test]
    async fn dialog_exports_to_the_chosen_destination_and_overwrites_markdown(cx: &mut TestAppContext) {
        let _backend = crate::test_support::BACKEND.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let (_directory, _session, library, app_client) = crate::library::LibrarySession::test_context(cx).await;
        let output = tempfile::tempdir().unwrap();
        library.management().set_library_asset_storage(*library.backend().id(), false).await.unwrap();
        let import_source = tempfile::NamedTempFile::new().unwrap();
        fs::write(import_source.path(), br#"<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0"><description><title-info><book-title>Export fixture</book-title><lang>en</lang></title-info></description><body><section><p>Highlighted passage</p></section></body></FictionBook>"#).unwrap();
        let book = library.backend().import_stored_book(ROOT_DIR_ID, "Notes.fb2".into(), import_source.path().to_owned()).await.unwrap();
        let annotation = Annotation {
            kind: book_model::AnnotationKind::Passage,
            source: book_model::AnnotationSource::User,
            recurrence: None,
            id: "export-dialog-note".into(),
            book_id: book,
            anchor: AnnotationAnchor::epub_publication_cfi("epubcfi(/6/2!/4/2,/1:0,/1:1)"),
            exact_text: "Highlighted passage".into(),
            style: AnnotationStyle::Highlight,
            color: 0xffcc00,
            note: "User note".into(),
            created_at: 1,
            modified_at: 2,
            deleted: false,
            toc_ordinal: None,
            progress: None,
        };
        library.backend().upsert_annotation(annotation).await.unwrap();
        let backend = library.backend().clone();
        let window = cx.add_window(|window, cx| {
            let view = cx.new(|cx| AnnotationExportDialog::new(backend, "My library".into(), &app_client.preferences, window, cx));
            gpui_component::Root::new(view, window, cx)
        });
        let view = window.read_with(cx, |root, _| root.view().clone().downcast::<AnnotationExportDialog>().ok().unwrap()).unwrap();
        cx.condition(&view, |view, _| !view.loading).await;
        let destination = output.path().join("My library");
        window
            .update(cx, |_, window, cx| {
                view.update(cx, |view, cx| {
                    assert!(view.error.is_none(), "{:?}", view.error);
                    view.folder.update(cx, |folder, cx| folder.set_value(destination.to_string_lossy().into_owned(), window, cx));
                    assert_eq!(view.options(cx).unwrap().destination, destination);
                });
            })
            .unwrap();
        fs::create_dir_all(&destination).unwrap();
        let target = destination.join("Export fixture.md");
        fs::write(&target, "An older export").unwrap();
        view.update(cx, |view, cx| {
            view.start_export(cx);
        });
        cx.condition(&view, |view, _| !view.exporting).await;
        view.read_with(cx, |view, _| {
            assert!(view.error.is_none(), "{:?}", view.error);
            let report = view.report.as_ref().unwrap();
            assert_eq!(report.results.len(), 1);
            assert!(matches!(report.results[0].outcome, AnnotationExportOutcome::Written));
            assert_eq!(report.results[0].destination.path, target);
        });
        let markdown = fs::read_to_string(&target).unwrap();
        assert!(markdown.contains("> *Highlighted passage*"));
        assert!(markdown.contains("User note"));
        assert!(!markdown.contains("An older export"));
        assert_eq!(fs::read_dir(&destination).unwrap().count(), 1, "overwrite must not create numbered copies");
    }
}

impl Render for AnnotationExportDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = components::browser_theme(cx);
        let annotation_count = self.books.iter().flat_map(|book| &book.annotations).filter(|annotation| !annotation.deleted).count();
        let heading = components::column(components::SPACE_XS)
            .child(components::section_title(text!(browse::export_annotations)))
            .child(components::supporting_text(SharedString::from(if self.loading { self.name.clone() } else { format!(text!(browse::annotations_in_books), self.name, self.books.len(), annotation_count = annotation_count) }), theme));
        let close = components::icon_button("annotation-export-close", text!(common::close), gpui_component::IconName::Close).on_click(cx.listener(|_, _, window, cx| window.close_dialog(cx)));
        let body = if self.exporting {
            div().child(components::supporting_text(text!(browse::exporting_annotations), theme))
        } else if let Some(report) = &self.report {
            self.render_report(report, cx)
        } else {
            self.render_options(window, cx)
        };
        let mut buttons = components::action_row().justify_end();
        if let Some(report) = &self.report {
            if report.summary().markdown_written {
                let destination = self.destination.clone();
                buttons = buttons.child(components::action_button("annotation-export-open-folder", text!(browse::open_export_folder)).on_click(move |_, _, cx| {
                    if let Some(path) = &destination {
                        cx.open_with_system(path);
                    }
                }));
            }
            buttons = buttons.child(components::dialog_confirm_button("annotation-export-done", text!(browse::done), Some("enter")).on_click(cx.listener(|_, _, window, cx| window.close_dialog(cx))));
        } else {
            buttons = buttons.child(components::dialog_cancel_button("annotation-export-close-dialog", text!(common::close)).on_click(cx.listener(|_, _, window, cx| window.close_dialog(cx))));
            buttons = buttons.child(
                components::dialog_confirm_button("annotation-export-submit", text!(browse::export), Some("enter"))
                    .when(self.exporting, |button| button.label(text!(browse::exporting_annotations)))
                    .disabled(self.options(cx).is_none())
                    .on_click(cx.listener(|view, _, _, cx| view.start_export(cx))),
            );
        }
        let body = components::dialog_body("annotation-export-body")
            .child(body)
            .children(self.error.clone().map(|error| components::error_text(theme).mt(gpui::px(components::SPACE_SM)).child(error)))
            .debug_selector(|| "annotation-export-body".into());
        let heading = components::spread_row(components::SPACE_MD).items_start().child(heading).child(close);
        let panel = components::dialog_panel(Some(heading.into_any_element()), body, Some(buttons.debug_selector(|| "annotation-export-footer".into()).into_any_element()), window, theme);
        operation_panel(
            self,
            panel,
            |view, window, cx| {
                if view.report.is_some() {
                    window.close_dialog(cx);
                } else {
                    view.start_export(cx);
                }
            },
            cx,
        )
    }
}
