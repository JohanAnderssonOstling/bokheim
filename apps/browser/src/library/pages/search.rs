//! A cached search input keeps its draft and subscription while hidden.
use gpui::{App, AppContext, Context, Entity, Focusable, Subscription, Window};
use gpui_component::input::{InputEvent, InputState};

#[derive(Default)]
pub(super) struct SearchField {
    state: Option<(Entity<InputState>, Subscription)>,
    pub(super) open: bool,
}

impl SearchField {
    pub(super) fn input<T: 'static>(&mut self, placeholder: &'static str, window: &mut Window, cx: &mut Context<T>, changed: fn(&mut T, String, &mut Window, &mut Context<T>)) -> Entity<InputState> {
        let (input, _) = self.state.get_or_insert_with(|| {
            let input = cx.new(|cx| InputState::new(window, cx));
            let subscription = cx.subscribe_in(&input, window, move |page, input, event, window, cx| {
                if matches!(event, InputEvent::Change) {
                    changed(page, input.read(cx).value().to_string(), window, cx);
                }
            });
            (input, subscription)
        });
        input.update(cx, |input, cx| input.set_placeholder(placeholder, window, cx));
        input.clone()
    }
    pub(super) fn cached(&self) -> Option<&Entity<InputState>> {
        self.state.as_ref().map(|(input, _)| input)
    }
    pub(super) fn clear(&self, window: &mut Window, cx: &mut App) -> bool {
        self.cached().is_some_and(|input| ui_components::clear_search_input(input, window, cx))
    }
    pub(super) fn focused(&self, window: &Window, cx: &App) -> bool {
        self.cached().is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window))
    }
}
