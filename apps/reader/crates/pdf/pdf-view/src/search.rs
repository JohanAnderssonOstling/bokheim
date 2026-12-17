//! PDF text search, projected hits, and result navigation.

use super::{PageSearchHits, PdfView};
use async_channel::Receiver;
use gpui::{Context, Task};
use pdf_reader_core::{PdfSearchHit, PdfSearchOptions};
use ui_components as components;
use ui_text::text;

impl PdfView {
    /// Clears projected highlights; the reader owns the search task and query.
    pub fn clear_search(&mut self, cx: &mut Context<Self>) {
        self.search_hits.clear();
        self.search_page_hits.clear();
        self.active_search_hit = None;
        self.pending_search_scroll = None;
        cx.notify();
    }

    /// Extract page batches when visible rendering is idle. Dropping the worker
    /// cancels extraction; dropping the receiver also stops further delivery.
    pub fn search_batches(&self, query: String, options: PdfSearchOptions, cx: &mut Context<Self>) -> (Receiver<Vec<PdfSearchHit>>, Task<()>) {
        let page_count = self.page_count();
        let (sender, batches) = async_channel::bounded(1);
        let (wake, updates) = async_channel::bounded(1);
        let readiness = cx.observe_self(move |_, _| {
            let _ = wake.try_send(());
        });
        let worker = cx.spawn(async move |this, cx| {
            let _readiness = readiness;
            for page_index in 0..page_count {
                let session = loop {
                    let Ok(session) = this.update(cx, |pdf, _| if pdf.rendering || pdf.geometry_loading { None } else { pdf.session.clone() }) else { return };
                    if let Some(session) = session {
                        break session;
                    }
                    if updates.recv().await.is_err() {
                        return;
                    }
                };
                let batch = match session.search_pages(page_index..page_index + 1, query.clone(), options).await {
                    Ok(hits) => hits,
                    Err(error) => {
                        let _ = this.update(cx, |pdf, cx| {
                            pdf.error = Some(components::user_facing_error(&error, text!(reader::could_not_display_this_pdf_page_try_reopening_the_book)).to_owned());
                            cx.notify();
                        });
                        return;
                    }
                };
                if !batch.is_empty() && sender.send(batch).await.is_err() {
                    return;
                }
            }
        });
        (batches, worker)
    }

    /// The scanner visits each page once. Keep its highlights beside the flat
    /// result indices without copying hits from earlier pages.
    pub fn append_search_page(&mut self, hits: Vec<PdfSearchHit>, cx: &mut Context<Self>) {
        let Some(first) = hits.first() else { return };
        self.search_page_hits.insert(first.page_index(), PageSearchHits { first_index: self.search_hits.len(), hits: hits.as_slice().into() });
        self.search_hits.extend(hits);
        cx.notify();
    }

    pub fn search_results(&self) -> &[PdfSearchHit] {
        &self.search_hits
    }

    /// Shows one hit from the results list and makes it the active match.
    pub fn go_to_search_hit(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(hit) = self.search_hits.get(index).cloned() else { return };
        self.active_search_hit = Some(index);
        self.reveal_passage(hit.page_index(), hit.bounds(), true, cx);
    }
}
