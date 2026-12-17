//! PDF projection of shared reader annotations.

use crate::shell::annotations::controller::Passage;
use crate::shell::annotations::recurring::Occurrence;
use crate::shell::annotations::{projection, recurring};
use content_address::BookId;
use html_pipeline::engine::TextPatternMatch;
use library_backend::Annotation;
use pdf_reader_core::NormalizedRect;
use pdf_view_gpui::{PdfAnnotationOverlay, PdfSelectionSnapshot};

/// Resolve either a saved page anchor or a recurring passage for the PDF renderer.
pub(crate) fn overlay(annotation: &Annotation, id: &str, passage: Option<&Passage>) -> Option<PdfAnnotationOverlay> {
    // Embedded annotations are painted by PDFium.
    if passage.is_none() && annotation.is_external_pdf_annotation() {
        return None;
    }
    let anchor = passage.map_or(&annotation.anchor, |passage| &passage.anchor).pdf_anchor()?;
    let page_index = anchor.page_index as usize;
    let rects = anchor.rects.clone();
    Some(PdfAnnotationOverlay { id: id.to_owned(), page_index, rects, style: annotation.style.clone(), color: u32::from_be_bytes(projection::color(annotation)) })
}

pub(crate) fn editor_applies(annotation: &Annotation, current_book: BookId, chapter: impl Fn(usize) -> usize, passage: &Passage, matching: bool) -> bool {
    let Some(passage) = passage.anchor.pdf_anchor() else { return false };
    let same_passage = annotation.book_id == current_book
        && annotation.anchor.pdf_anchor().is_some_and(|anchor| {
            anchor.page_index == passage.page_index
                && anchor.rects.len() == passage.rects.len()
                && anchor
                    .rects
                    .iter()
                    .zip(&passage.rects)
                    .all(|(origin, rect)| (origin.left - rect.left).abs() < 0.00001 && (origin.top - rect.top).abs() < 0.00001 && (origin.width - rect.width).abs() < 0.00001 && (origin.height - rect.height).abs() < 0.00001)
        });
    same_passage || (matching && occurrence_applies(annotation, current_book, passage.page_index as usize, chapter))
}

fn occurrence_applies(annotation: &Annotation, current_book: BookId, page: usize, chapter: impl Fn(usize) -> usize) -> bool {
    let origin_page = annotation.anchor.pdf_anchor().map(|anchor| anchor.page_index as usize);
    recurring::applies_at(annotation, current_book, origin_page.map(&chapter), Some(chapter(page)), origin_page == Some(page))
}

pub(crate) fn matched_page_occurrences<'a>(
    matches: impl Iterator<Item = (&'a Annotation, TextPatternMatch)>, current_book: BookId, page: usize, characters: &[(char, Option<NormalizedRect>)], chapter: impl Fn(usize) -> usize,
) -> Vec<Occurrence> {
    let mut result = Vec::new();
    let matches = matches.filter(|(_, found)| characters[found.range.clone()].iter().all(|(_, bounds)| bounds.is_some()));
    for (annotation, found) in recurring::distinct_matches(matches, |found| found.range.clone()) {
        if !occurrence_applies(annotation, current_book, page, &chapter) {
            continue;
        }
        let start = found.range.start;
        let matched = &characters[found.range];
        let mut rects: Vec<NormalizedRect> = Vec::new();
        for bounds in matched.iter().filter(|(character, _)| !character.is_whitespace()).filter_map(|(_, bounds)| *bounds) {
            if let Some(last) = rects.last_mut().filter(|last| {
                let overlap = last.bottom().min(bounds.bottom()) - last.top().max(bounds.top());
                overlap >= last.height().min(bounds.height()) * 0.5
            }) {
                *last = last.union(bounds);
            } else {
                rects.push(bounds);
            }
        }
        if rects.is_empty() {
            continue;
        }
        if annotation.book_id == current_book
            && annotation
                .anchor
                .pdf_anchor()
                .is_some_and(|anchor| anchor.page_index as usize == page && anchor.rects.first().is_some_and(|origin| (origin.left - rects[0].left()).abs() < 0.005 && (origin.top - rects[0].top()).abs() < 0.005))
        {
            continue;
        }
        let text = matched.iter().map(|(character, _)| *character).collect();
        result.push(Occurrence { annotation_id: annotation.id.clone(), id: format!("recurring:{}:{page}:{start}", annotation.id), passage: PdfSelectionSnapshot { page_index: page, text, rects }.into() });
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use book_model::{AnnotationAnchor, AnnotationStyle, PdfAnnotationAnchor, RecurringScope};

    fn page_occurrences(annotations: &[&Annotation], current_book: BookId, page: usize, characters: &[(char, Option<NormalizedRect>)], chapter: impl Fn(usize) -> usize) -> Vec<Occurrence> {
        let mut matcher = crate::shell::annotations::recurring::RecurringMatcher::default();
        matcher.update(annotations.iter().copied());
        let text = characters.iter().map(|(character, _)| *character).collect::<String>();
        let matches = matcher.matching_annotations(&text, annotations.iter().copied());
        matched_page_occurrences(matches, current_book, page, characters, chapter)
    }

    fn annotation(page: u32, scope: RecurringScope) -> Annotation {
        Annotation {
            kind: book_model::AnnotationKind::Passage,
            source: book_model::AnnotationSource::User,
            recurrence: Some(book_model::AnnotationRecurrence::new(scope)),
            id: "name".into(),
            book_id: BookId::from_bytes([1; 32]),
            anchor: AnnotationAnchor::Pdf(PdfAnnotationAnchor::new(page, vec![NormalizedRect::new(0.1, 0.2, 0.09, 0.02)])),
            exact_text: "Elizabeth".into(),
            style: AnnotationStyle::Highlight,
            color: 0xffcc00,
            note: "One shared note".into(),
            created_at: 1,
            toc_ordinal: Some(1),
            progress: Some(book_model::ReadProgress::new(20.0).unwrap()),
            modified_at: 2,
            deleted: false,
        }
    }

    #[test]
    fn recurring_pdf_matches_skip_originals_and_partial_words_and_respect_chapters() {
        let text = "Elizabeth ELIZABETH Elizabethan".chars().enumerate().map(|(index, character)| (character, Some(NormalizedRect::clamped(0.1 + index as f32 * 0.01, 0.2, 0.01, 0.02)))).collect::<Vec<_>>();
        let note = annotation(0, RecurringScope::Book);
        let matches = page_occurrences(&[&note], note.book_id, 0, &text, |page| page / 2);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].annotation_id, note.id);
        assert_eq!(matches[0].passage.text, "ELIZABETH");
        assert_eq!(matches[0].passage.anchor.pdf_anchor().unwrap().page_index, 0);
        assert_eq!(note.anchor.pdf_anchor().unwrap().page_index, 0);
        let inherited = page_occurrences(&[&note], BookId::from_bytes([2; 32]), 0, &text, |page| page / 2);
        assert!(inherited.is_empty(), "book-scoped notes stay in their own book");
        let library = annotation(0, RecurringScope::Library);
        assert_eq!(page_occurrences(&[&library], BookId::from_bytes([2; 32]), 0, &text, |page| page / 2).len(), 2);
        let chapter = annotation(2, RecurringScope::Chapter);
        assert!(page_occurrences(&[&chapter], chapter.book_id, 0, &text, |page| page / 2).is_empty());
        assert_eq!(page_occurrences(&[&chapter], chapter.book_id, 3, &text, |page| page / 2).len(), 2);
    }

    #[test]
    fn recurring_pdf_matches_reject_unpainted_context_and_cut_off_words() {
        let note = annotation(0, RecurringScope::Library);
        let other_book = BookId::from_bytes([2; 32]);
        let rect = NormalizedRect::clamped(0.1, 0.2, 0.01, 0.02);
        let hidden = "Elizabeth".chars().map(|character| (character, None)).collect::<Vec<_>>();
        assert!(page_occurrences(&[&note], other_book, 0, &hidden, |_| 0).is_empty());
        let clipped = "Elizabethan".chars().enumerate().map(|(index, character)| (character, (index < 9).then_some(rect))).collect::<Vec<_>>();
        assert!(page_occurrences(&[&note], other_book, 0, &clipped, |_| 0).is_empty(), "the offscreen suffix retains whole-word boundaries");
        let visible = "Elizabeth ".chars().enumerate().map(|(index, character)| (character, (index < 9).then_some(rect))).collect::<Vec<_>>();
        assert_eq!(page_occurrences(&[&note], other_book, 0, &visible, |_| 0).len(), 1);
    }
}
