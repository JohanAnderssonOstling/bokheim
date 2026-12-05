//! One presentation of accepted imports, shared by pickers, catalog and browsers.

use gpui::{App, AsyncWindowContext, Window};
use library_backend::{ImportFailure, ImportOperation, ImportReport, ImportState};
use library_model::ImportProgress;
use std::sync::Arc;
use ui_components::{BrowserDownloadPhase, BrowserDownloadUpdate, BrowserDownloads};
use ui_text::text;

use crate::ui::download_byte_progress;

pub(crate) fn watch_import(operation: ImportOperation, window: &mut Window, cx: &mut App) {
    window
        .spawn(cx, async move |cx| {
            present_import(operation, None, cx).await;
        })
        .detach();
}

/// The same operation state drives GPUI notifications and embedded-browser feedback.
pub(crate) fn import_update(id: &str, name: &str, state: &ImportState, success: Option<&str>) -> (BrowserDownloadUpdate, Option<String>) {
    let mut name = name.to_owned();
    let mut bytes = None;
    let mut message = None;
    let phase = match state {
        ImportState::Progress(progress) => match progress {
            ImportProgress::Queued { ahead } => {
                if *ahead > 0 {
                    message = Some(format!(text!(browse::queued_imports), count = ahead));
                }
                BrowserDownloadPhase::Preparing
            }
            ImportProgress::Preparing => BrowserDownloadPhase::Preparing,
            ImportProgress::Downloading { downloaded_bytes, total_bytes } => {
                bytes = Some(download_byte_progress(*downloaded_bytes, *total_bytes));
                BrowserDownloadPhase::Downloading
            }
            ImportProgress::Copying { name: file, copied_bytes, total_bytes } => {
                if !file.is_empty() {
                    name = file.clone();
                }
                bytes = Some(download_byte_progress(*copied_bytes, Some(*total_bytes)));
                BrowserDownloadPhase::Transferring
            }
            ImportProgress::Importing { name: file } => {
                if !file.is_empty() {
                    name = file.clone();
                }
                BrowserDownloadPhase::Importing
            }
        },
        ImportState::Finished(report) => {
            message = Some(report_message(report, success));
            if report.failures.is_empty() && report.warnings.is_empty() {
                BrowserDownloadPhase::Completed
            } else if report.books.is_empty() && !report.failures.is_empty() {
                BrowserDownloadPhase::Failed(report.failures[0].failure)
            } else {
                BrowserDownloadPhase::CompletedWithWarnings
            }
        }
    };
    let (percent, detail) = bytes.map_or((None, None), |(percent, detail)| (percent, Some(detail)));
    (BrowserDownloadUpdate { download: id.to_owned(), name, phase, percent, message }, detail)
}

pub(crate) async fn present_import(mut operation: ImportOperation, success: Option<&str>, cx: &mut AsyncWindowContext) -> Arc<ImportReport> {
    let id = operation.id.to_string();
    let mut downloads = BrowserDownloads::default();
    loop {
        let state = operation.next().await;
        let (update, detail) = import_update(&id, &operation.name, &state, success);
        let percent = update.percent;
        let _ = cx.update(|window, cx| {
            downloads.apply(update, window, cx);
            if let Some(detail) = detail {
                downloads.progress_detail(&id, percent, detail.into(), window, cx);
            }
        });
        if let ImportState::Finished(report) = state {
            return report;
        }
    }
}

fn report_message(report: &ImportReport, success: Option<&str>) -> String {
    if report.failures.is_empty() && report.warnings.is_empty() {
        if let Some(success) = success {
            return success.to_owned();
        }
    }
    let mut messages = Vec::new();
    messages.push(format!(text!(browse::imported_already_present_failed), report.imported, report.already_present, report.failures.len()));
    messages.extend(report.failures.iter().take(3).map(import_failure_message));
    messages.extend(report.warnings.iter().take(3).cloned());
    messages.join("\n")
}

fn import_failure_message(failure: &ImportFailure) -> String {
    use library_backend::ImportFailureKind;
    let summary = match failure.kind {
        ImportFailureKind::File => failure.path.last().map_or_else(|| text!(browse::could_not_import_a_book).to_owned(), |name| format!(text!(browse::could_not_import), name = name)),
        ImportFailureKind::Folder => {
            if let Some(hidden) = failure.path.iter().position(|part| part.starts_with('.')) {
                match hidden.checked_sub(1).and_then(|i| failure.path.get(i)) {
                    Some(parent) => format!(text!(browse::a_folder_in_could_not_be_imported), parent = parent),
                    None => text!(browse::a_folder_could_not_be_imported).into(),
                }
            } else {
                failure.path.last().map_or_else(|| text!(browse::a_folder_could_not_be_imported).to_owned(), |name| format!(text!(browse::could_not_import_folder), name = name))
            }
        }
    };
    if failure.failure.is_some() { format!(text!(browse::import_summary), ui_components::book_transfer_error_message(failure.failure), summary = summary) } else { summary }
}
