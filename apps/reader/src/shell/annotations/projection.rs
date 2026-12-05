//! Annotation projection and appearance shared by the document renderers.

use book_model::{Annotation, AnnotationStyle};
use ui_components::{READER_ANNOTATION_HIGHLIGHT_ALPHA, reader_annotation_paint_color};

use super::controller::{AnnotationController, Passage};

/// Saved locations and recurring passages use the same projection. Renderers
/// resolve their own geometry and can skip locations they cannot display.
pub(crate) fn project<O>(annotations: &AnnotationController, overlay: impl Fn(&Annotation, &str, Option<&Passage>) -> Option<O>) -> Vec<O> {
    annotations
        .session
        .annotations()
        .iter()
        .filter_map(|annotation| overlay(annotation, &annotation.id, None))
        .chain(annotations.occurrences.iter().filter_map(|occurrence| overlay(annotations.session.annotation(&occurrence.annotation_id)?, &occurrence.id, Some(&occurrence.passage))))
        .collect()
}

/// Highlights are translucent; line styles are opaque. E-ink uses the same
/// palette and opacity policy in both renderers.
pub(crate) fn color(annotation: &Annotation) -> [u8; 4] {
    let rgb = reader_annotation_paint_color(annotation.color);
    let alpha = if annotation.style == AnnotationStyle::Highlight { READER_ANNOTATION_HIGHLIGHT_ALPHA } else { 255 };
    [(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, alpha]
}
