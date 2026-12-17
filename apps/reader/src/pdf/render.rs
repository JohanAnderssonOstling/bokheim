use crate::shell::reader::ReaderView;

pub(crate) mod annotation_projection;
mod settings;

/// One zoom step, in pixels per PDF point.
pub(crate) const ZOOM_STEP: f32 = 0.1;
