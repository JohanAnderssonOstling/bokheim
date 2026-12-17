//! Shared popup menu for adding or importing a library on every platform.

use ui_text::text;

#[cfg(all(not(feature = "kobo"), any(target_os = "linux", target_os = "macos", target_os = "windows")))]
use library_backend::ReaderImportSource;

use gpui::prelude::*;
use gpui::{Anchor, AnyElement, App, Context, Entity, Window};
use gpui_component::IconName;
use gpui_component::menu::DropdownMenu;
use gpui_component::popover::PopoverState;
use ui_components as components;
use ui_components::Button;

use super::Sidebar;

#[derive(Clone, Copy)]
enum AddLibraryChoice {
    Create,
    #[cfg(not(target_arch = "arm"))]
    OpenFolder,
    #[cfg(all(not(feature = "kobo"), any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    Import(ReaderImportSource),
}

impl AddLibraryChoice {
    const ALL: &[Self] = &[
        Self::Create,
        #[cfg(not(target_arch = "arm"))]
        Self::OpenFolder,
    ];

    #[cfg(all(not(feature = "kobo"), any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    const IMPORTS: &[Self] = &[Self::Import(ReaderImportSource::Readest), Self::Import(ReaderImportSource::Foliate)];

    fn label_and_icon(self) -> (&'static str, IconName) {
        match self {
            Self::Create => (text!(browse::create_new_library), IconName::Plus),
            #[cfg(not(target_arch = "arm"))]
            Self::OpenFolder => (text!(browse::open_library_from_folder), IconName::FolderOpen),
            #[cfg(all(not(feature = "kobo"), any(target_os = "linux", target_os = "macos", target_os = "windows")))]
            Self::Import(source) => (source.name(), IconName::BookOpen),
        }
    }
}

impl Sidebar {
    fn add_library(&mut self, choice: AddLibraryChoice, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_library_switcher(window, cx);
        match choice {
            AddLibraryChoice::Create => self.open_create_library_dialog(window, cx),
            #[cfg(not(target_arch = "arm"))]
            AddLibraryChoice::OpenFolder => self.choose_library_folders(cx),
            #[cfg(all(not(feature = "kobo"), any(target_os = "linux", target_os = "macos", target_os = "windows")))]
            AddLibraryChoice::Import(source) => {
                let sidebar = cx.entity();
                crate::ui::after_menu_dismiss(window, cx, move |window, cx| sidebar.update(cx, |sidebar, cx| sidebar.open_reader_library_import(source, window, cx)));
            }
        }
        cx.notify();
    }

    pub(super) fn render_add_library_control(&self, emitter: Entity<Self>, button: Button, state: Entity<PopoverState>, window: &Window, cx: &App) -> AnyElement {
        self.render_library_choice_control(emitter, button, state, AddLibraryChoice::ALL, window, cx)
    }

    #[cfg(all(not(feature = "kobo"), any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    pub(super) fn render_import_library_control(&self, emitter: Entity<Self>, button: Button, state: Entity<PopoverState>, window: &Window, cx: &App) -> AnyElement {
        self.render_library_choice_control(emitter, button, state, AddLibraryChoice::IMPORTS, window, cx)
    }

    fn render_library_choice_control(&self, emitter: Entity<Self>, button: Button, state: Entity<PopoverState>, choices: &'static [AddLibraryChoice], window: &Window, cx: &App) -> AnyElement {
        let mobile = cx.supports_touch_input() || components::uses_mobile_navigation(window);
        button
            .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, window, _cx| {
                for &choice in choices {
                    let (label, icon) = choice.label_and_icon();
                    menu = menu.item(components::menu_item(label, window.listener_for(&emitter, move |sidebar, _, window, cx| sidebar.add_library(choice, window, cx))).icon(icon));
                }
                menu.touch_friendly(mobile).scrollable(mobile)
            })
            .with_state(state)
            .centered(mobile)
            .into_any_element()
    }
}
