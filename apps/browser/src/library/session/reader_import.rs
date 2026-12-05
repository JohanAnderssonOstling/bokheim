//! Source-library review before creating a library.

use ui_components::normal_button;
use library_management::management::ManagementClient;
use ui_text::text;

use gpui::prelude::*;
use gpui::{App, Context, DismissEvent, FocusHandle, Focusable, KeyDownEvent, Role, SharedString, Task, Window};
use gpui_component::menu::DropdownMenu as _;
use gpui_component::{Disableable, IconName};
use library_backend::{LibraryError, ROOT_DIR_ID, ReaderBookCounts, ReaderImportMode, ReaderImportOptions, ReaderImportSource, ReaderLibrarySummary};
use ui_components::{self as components, user_facing_error};

pub(crate) struct ReaderImportDialog {
    focus: FocusHandle,
    source: ReaderImportSource,
    summary: Option<ReaderLibrarySummary>,
    loading: bool,
    group: Option<String>,
    mode: ReaderImportMode,
    mode_focus: [FocusHandle; 2],
    importing: bool,
    pending_import: Option<ReaderImportOptions>,
    error: Option<SharedString>,
    _load: Task<()>,
}

impl gpui::EventEmitter<DismissEvent> for ReaderImportDialog {}

impl Focusable for ReaderImportDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ReaderImportDialog {
    pub(crate) fn new(management: ManagementClient, source: ReaderImportSource, cx: &mut Context<Self>) -> Self {
        Self::with_source(source, async move { management.reader_import_summary(source).await }, cx)
    }

    fn with_source(source: ReaderImportSource, summary: impl std::future::Future<Output = Result<ReaderLibrarySummary, LibraryError>> + 'static, cx: &mut Context<Self>) -> Self {
        let load = cx.spawn(async move |view, cx| {
            let result = summary.await;
            let _ = view.update(cx, |view, cx| {
                view.loading = false;
                match result {
                    Ok(summary) => view.summary = Some(summary),
                    Err(error) => view.error = Some(format!("{}: {}", source.name(), user_facing_error(&error, text!(browse::could_not_read_the_library_in_its_default_location))).into()),
                }
                cx.notify();
            });
        });
        Self { focus: cx.focus_handle(), source, summary: None, loading: true, group: None, mode: ReaderImportMode::Copy, mode_focus: [cx.focus_handle(), cx.focus_handle()], importing: false, pending_import: None, error: None, _load: load }
    }

    pub(crate) fn take_import(&mut self) -> Option<(ReaderImportSource, ReaderImportOptions, u64)> {
        self.pending_import.take().map(|options| (self.source, options, self.counts().total() as u64))
    }

    fn mode_choice(&self, mode: ReaderImportMode, label: &'static str, disabled: bool, cx: &Context<Self>) -> impl IntoElement {
        let index = usize::from(mode == ReaderImportMode::Move);
        components::settings_choice_button(("reader-mode", index), label, None, self.mode == mode, components::browser_theme(cx))
            .disabled(disabled)
            .track_focus(&self.mode_focus[index])
            .tab_stop(self.mode == mode)
            .on_click(cx.listener(move |view, _, window, cx| {
                view.mode = mode;
                view.mode_focus[index].focus(window, cx);
                cx.notify();
            }))
            .on_key_down(cx.listener(move |view, event: &KeyDownEvent, window, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                match event.keystroke.key.as_str() {
                    // GPUI activates the button on key-up; contain Enter so it
                    // selects the mode rather than confirming the whole import.
                    "enter" => {}
                    "left" | "up" | "right" | "down" if !disabled && view.summary.is_some() => {
                        let next = usize::from(view.mode == ReaderImportMode::Copy);
                        view.mode = if next == 1 { ReaderImportMode::Move } else { ReaderImportMode::Copy };
                        view.mode_focus[next].focus(window, cx);
                        cx.notify();
                    }
                    _ => return,
                }
                cx.stop_propagation();
            }))
    }

    fn counts(&self) -> ReaderBookCounts {
        self.summary.as_ref().map(|summary| summary.counts_for(self.group.as_deref())).unwrap_or_default()
    }

    fn options(&self) -> Option<ReaderImportOptions> {
        if self.loading || self.importing || self.pending_import.is_some() || self.counts().total() == 0 {
            return None;
        }
        Some(ReaderImportOptions { parent_id: ROOT_DIR_ID, group: self.group.clone(), mode: self.mode })
    }

    fn select_group(&mut self, group: Option<String>, cx: &mut Context<Self>) {
        if self.options().is_some() {
            self.group = group;
            cx.notify();
        }
    }

    pub(crate) fn dismiss(&mut self, cx: &mut Context<Self>) {
        if !self.importing {
            cx.emit(DismissEvent);
        }
    }

    fn start_import(&mut self, cx: &mut Context<Self>) {
        let Some(options) = self.options() else { return };
        self.pending_import = Some(options);
        self.importing = true;
        // Library creation starts only after the source review is confirmed.
        cx.emit(DismissEvent);
    }
}

impl Render for ReaderImportDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = components::browser_theme(cx);
        let locked = self.loading || self.summary.is_none() || self.importing || self.pending_import.is_some();
        let heading = components::spread_row(components::SPACE_MD).child(components::section_title(format!(text!(browse::import_from), self.source.name()))).child(
            components::icon_button("reader-close", text!(common::close), IconName::Close).disabled(self.importing).on_click(cx.listener(|view, _, _, cx| {
                if !view.importing {
                    view.dismiss(cx);
                }
            })),
        );
        let label = self.group.as_deref().map(|group| if group.is_empty() { text!(browse::ungrouped).to_owned() } else { group.replace('/', " / ") }).unwrap_or_else(|| text!(browse::all_groups).into());
        let summary = self.summary.clone();
        let selected = self.group.clone();
        let view = cx.entity();
        let selector = normal_button("reader-group").label(label).icon(IconName::ChevronDown).disabled(locked).dropdown_menu(move |mut menu, window, _| {
            menu = menu.item(components::menu_item(text!(browse::all_groups), window.listener_for(&view, |view, _, _, cx| view.select_group(None, cx))).checked(selected.is_none()));
            if let Some(summary) = &summary {
                for group in &summary.groups {
                    let name = group.name.clone();
                    let label = if name.is_empty() { text!(browse::ungrouped).to_owned() } else { name.replace('/', " / ") };
                    let label = format!(text!(browse::import_group_count), group.counts.total(), label = label);
                    let checked = selected.as_ref() == Some(&name);
                    menu = menu.item(components::menu_item(label, window.listener_for(&view, move |view, _, _, cx| view.select_group(Some(name.clone()), cx))).checked(checked));
                }
            }
            menu
        });
        let counts = self.counts();
        let mut body = components::column(components::SPACE_MD);
        if self.source == ReaderImportSource::Readest {
            body = body.child(components::row(components::SPACE_SM).child(text!(browse::group)).child(gpui::div().flex_1().min_w_0().child(selector)));
        }
        if self.loading {
            body = body.child(components::supporting_text(text!(common::loading), theme));
        } else if self.summary.is_some() {
            body = body.child(components::supporting_text(
                SharedString::from(format!(text!(browse::selected_epub_pdf), counts.total(), if counts.total() == 1 { text!(browse::book) } else { text!(browse::books_plural) }, counts.epub, counts.pdf)),
                theme,
            ));
        }
        body = body.child(
            components::settings_choice_row(2, theme)
                .id("reader-file-modes")
                .role(Role::Group)
                .aria_label(text!(browse::book_files))
                .child(self.mode_choice(ReaderImportMode::Copy, text!(browse::copy_files), locked, cx))
                .child(self.mode_choice(ReaderImportMode::Move, text!(browse::move_files), locked || self.summary.is_none(), cx)),
        );
        if self.importing {
            body = body.child(components::supporting_text(text!(browse::importing_books), theme));
        }
        if let Some(error) = &self.error {
            body = body.child(components::error_text(theme).child(error.clone()));
        }
        let count = counts.total();
        let buttons = components::action_row().justify_end().child(components::dialog_cancel_button("reader-close-dialog", text!(common::cancel)).on_click(cx.listener(|view, _, _, cx| view.dismiss(cx)))).child(
            components::dialog_confirm_button("reader-import", format!(text!(browse::import), if count == 1 { text!(browse::book) } else { text!(browse::books_plural) }, count = count), Some("enter"))
                .disabled(self.options().is_none())
                .on_click(cx.listener(|view, _, _, cx| view.start_import(cx))),
        );
        let body = components::dialog_body("reader-import-body").child(body);
        components::dialog_panel(Some(heading.into_any_element()), body, Some(buttons.into_any_element()), window, theme)
            .track_focus(&self.focus)
            .key_context("ReaderImport")
            .on_action(cx.listener(|view, _: &crate::DismissSettings, _, cx| {
                view.dismiss(cx);
                cx.stop_propagation();
            }))
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "enter" {
                    view.start_import(cx);
                    cx.stop_propagation();
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use library_backend::ReaderGroup;
    use library_model::ROOT_DIR_ID;

    #[gpui::test]
    async fn group_selection_keeps_the_new_library_root_and_copy_default(cx: &mut TestAppContext) {
        let _backend = crate::test_support::BACKEND.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let (_directory, _session, _context, _app_client) = crate::library::LibrarySession::test_context(cx).await;
        let summary = ReaderLibrarySummary { counts: ReaderBookCounts { epub: 3, pdf: 2 }, groups: vec![ReaderGroup { name: "Dator/Programmering".into(), counts: ReaderBookCounts { epub: 2, pdf: 0 } }] };
        let window = cx.add_window(|window, cx| {
            let view = cx.new(|cx| ReaderImportDialog::with_source(ReaderImportSource::Readest, std::future::ready(Ok(summary)), cx));
            gpui_component::Root::new(view, window, cx)
        });
        let view = window.read_with(cx, |root, _| root.view().clone().downcast::<ReaderImportDialog>().ok().unwrap()).unwrap();
        cx.condition(&view, |view, _| !view.loading).await;
        view.update(cx, |view, _| {
            assert_eq!(view.counts().total(), 5);
            assert_eq!(view.options().unwrap().parent_id, ROOT_DIR_ID);
            assert_eq!(view.options().unwrap().mode, ReaderImportMode::Copy);
            assert_eq!(view.options().unwrap().group, None);
            view.group = Some("Dator/Programmering".into());
            assert_eq!(view.counts().total(), 2);
            assert_eq!(view.options().unwrap().parent_id, ROOT_DIR_ID);
            assert_eq!(view.options().unwrap().group.as_deref(), Some("Dator/Programmering"));
        });
    }
    #[gpui::test]
    async fn foliate_uses_the_same_destination_and_copy_default_without_groups(cx: &mut TestAppContext) {
        let _backend = crate::test_support::BACKEND.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let (_directory, _session, _context, _app_client) = crate::library::LibrarySession::test_context(cx).await;
        let summary = ReaderLibrarySummary { counts: ReaderBookCounts { epub: 4, pdf: 1 }, groups: Vec::new() };
        let window = cx.add_window(|window, cx| {
            let view = cx.new(|cx| ReaderImportDialog::with_source(ReaderImportSource::Foliate, std::future::ready(Ok(summary)), cx));
            gpui_component::Root::new(view, window, cx)
        });
        let view = window.read_with(cx, |root, _| root.view().clone().downcast::<ReaderImportDialog>().ok().unwrap()).unwrap();
        cx.condition(&view, |view, _| !view.loading).await;
        view.update(cx, |view, _| {
            assert_eq!(view.source, ReaderImportSource::Foliate);
            assert_eq!(view.counts().total(), 5);
            let options = view.options().unwrap();
            assert_eq!(options.parent_id, ROOT_DIR_ID);
            assert_eq!(options.mode, ReaderImportMode::Copy);
            assert!(options.group.is_none());
            assert!(view.summary.as_ref().unwrap().groups.is_empty());
        });
    }
}
