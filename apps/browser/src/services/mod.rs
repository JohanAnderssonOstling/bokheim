//! Application-wide clients and GPUI bindings supplied to browser windows.

mod app;
pub(crate) mod library_removal;
pub(crate) mod updates;

pub use app::AppServices;
#[cfg(feature = "kobo")]
pub use app::SaveKoboAutoRotate;
pub use library_removal::{LibraryRemovalHook, LibraryRemovalPreparation, library_is_being_removed};
#[cfg(not(target_arch = "wasm32"))]
pub use updates::bind_worker as bind_update_worker;
pub use updates::{PublishUpdate, UpdateAction, UpdateControls, UpdateEvent, UpdateView};
