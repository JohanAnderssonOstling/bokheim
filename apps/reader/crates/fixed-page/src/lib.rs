//! Page-image retention, geometry, and gestures shared by fixed-page readers.

mod cache;
mod layout;
mod swipe;

pub use cache::PageCache;
pub use layout::{PageLayout, PageZoom, effective_page_gap};
pub use swipe::PageSwipe;

pub const DISPLAY_CACHE_BUDGET: usize = 64 * 1024 * 1024;

#[cfg(feature = "gpui")]
mod raster;
#[cfg(feature = "gpui")]
pub use raster::PageImage;

#[cfg(feature = "gpui")]
mod viewport;
#[cfg(feature = "gpui")]
pub use viewport::{LINE_SCROLL_HEIGHT, PageGestures, PageScroll, PageViewport, flow_scroll_delta};

#[cfg(feature = "gpui")]
use gpui::{Bounds, Pixels, Point};

/// Interaction and viewport changes shared by page-based document viewers.
#[cfg(feature = "gpui")]
#[derive(Clone, Debug)]
pub enum PageEvent {
    /// Includes scrolling within the same page; progress uses the last visible page.
    PositionChanged {
        page: usize,
        total: usize,
        last_visible_page: usize,
    },
    NavigationJump {
        from: usize,
    },
    PageTapped {
        position: Point<Pixels>,
    },
    Motion,
    SelectionAdjustmentStarted,
    WordSelected {
        position: Point<Pixels>,
    },
    AnnotationActivated {
        id: String,
        position: Point<Pixels>,
    },
    /// Published after painting, when window-space passage geometry is current.
    PassageBoundsChanged {
        bounds: Option<Bounds<Pixels>>,
    },
}
