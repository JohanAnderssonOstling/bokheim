//! A cover view can be cached in memory without appearing in any window.

use gpui::{Task, Window};
use std::rc::{Rc, Weak};

#[derive(Default)]
pub(crate) struct CoverLoad {
    mounts: Vec<Weak<()>>,
    pub(crate) generation: u64,
    pub(crate) task: Option<Task<()>>,
}

impl CoverLoad {
    /// Hidden views cancel cover work together with its stale-result generation.
    pub(crate) fn evict_if_hidden(&mut self) -> bool {
        if self.is_visible() {
            return false;
        }
        self.generation = self.generation.wrapping_add(1);
        self.task.take();
        true
    }

    pub(crate) fn track(&mut self, window: &mut Window) {
        window.with_global_id("browse-cover-visibility".into(), |id, window| {
            window.with_element_state(id, |mount: Option<Rc<()>>, _| {
                let mount = mount.unwrap_or_else(|| Rc::new(()));
                self.mounts.retain(|mount| mount.strong_count() > 0);
                let weak = Rc::downgrade(&mount);
                if !self.mounts.iter().any(|previous| previous.ptr_eq(&weak)) {
                    self.mounts.push(weak);
                }
                ((), mount)
            });
        });
    }

    pub(crate) fn is_visible(&self) -> bool {
        self.mounts.iter().any(|mount| mount.strong_count() > 0)
    }
}
