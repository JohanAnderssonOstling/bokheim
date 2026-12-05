//! GPUI browser chrome around the Android webpage. Native code only owns the
//! WebView and file transfers; layout, controls and feedback belong to GPUI.
use operation_failure::OperationError;
use ui_text::text;

use async_channel::{Receiver, Sender};
use embedded_browser::BrowserRequest;
use embedded_browser::address::{AddressHistory, PAGE_METADATA_SCRIPT, PageMetadata, normalize};
use gpui::prelude::*;
use gpui::{App, AppContext, Bounds, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyDownEvent, MouseButton, Pixels, Subscription, Task, Window, canvas, deferred, div, px, rems};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::notification::Notification;
use gpui_component::progress::Progress;
use gpui_component::{ActiveTheme, IconName, Root};
use serde::Deserialize;
use serde_json::{Value, from_str, json};
use std::sync::{Arc, Mutex, OnceLock};
use ui_components::{self as components, BrowserDownloadPhase, BrowserDownloadUpdate, BrowserDownloads};

type Transport = dyn Fn(&str) -> Result<(), OperationError> + Send + Sync;
type Feedback = dyn Fn(u64, &str) + Send + Sync;
static BRIDGE: OnceLock<Bridge> = OnceLock::new();

struct Bridge {
    native: Arc<Transport>,
    feedback: Arc<Feedback>,
    messages: Sender<Message>,
    receiver: Mutex<Option<Receiver<Message>>>,
}

#[derive(Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
enum Command {
    Open { id: u64, request: BrowserRequest },
    Close { id: u64 },
    Feedback { id: u64, feedback: BrowserDownloadUpdate },
}

enum Message {
    Command(Command),
    Native { id: u64, event: NativeEvent },
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum NativeEvent {
    Opened,
    PageVisited {
        #[serde(flatten)]
        page: PageMetadata,
    },
    Navigation {
        url: String,
        back: bool,
    },
    PageProgress {
        percent: u8,
    },
    DownloadProgress {
        download: String,
        percent: Option<u8>,
    },
    DownloadStarted {
        download: String,
        name: String,
    },
    CancelDownload {
        download: String,
    },
    DownloadFinished {
        download: String,
        name: String,
        error: Option<String>,
    },
    Status {
        message: String,
    },
    Error {
        message: String,
        #[serde(default)]
        failure: Option<operation_failure::Failure>,
    },
    Focused,
    BackPressed,
    RefreshRequested,
    Closed,
    #[serde(other)]
    Other,
}

pub fn initialize(native: impl Fn(&str) -> Result<(), OperationError> + Send + Sync + 'static, feedback: impl Fn(u64, &str) + Send + Sync + 'static) {
    let (messages, receiver) = async_channel::unbounded();
    let _ = BRIDGE.set(Bridge { native: Arc::new(native), feedback: Arc::new(feedback), messages, receiver: Mutex::new(Some(receiver)) });
}

/// Backend requests enter the GPUI thread before a native page is attached.
pub fn command(message: &str) -> Result<(), OperationError> {
    let command = from_str(message).map_err(|error| OperationError::operation(error).context("invalid browser command"))?;
    BRIDGE.get().ok_or("the browser UI is unavailable")?.messages.try_send(Message::Command(command)).map_err(|_| "the browser UI has closed".into())
}

/// JNI reports downloads to the backend and page state to the GPUI view.
pub fn receive(id: u64, message: &str) {
    let Some(bridge) = BRIDGE.get() else { return };
    (bridge.feedback)(id, message);
    if let Ok(event) = from_str(message) {
        let _ = bridge.messages.try_send(Message::Native { id, event });
    }
}

pub fn wrap<V: Render + 'static>(content: Entity<V>, window: &mut Window, cx: &mut App) -> Result<Entity<BrowserRoot<V>>, OperationError> {
    let bridge = BRIDGE.get().ok_or("Android browser bridge was not initialized")?;
    let receiver = bridge.receiver.lock().map_err(|_| "Android browser bridge state is unavailable")?.take().ok_or("Android browser already has a GPUI host")?;
    Ok(cx.new(|cx| BrowserRoot::new(content, receiver, bridge.native.clone(), window, cx)))
}

pub struct BrowserRoot<V: Render + 'static> {
    content: Entity<V>,
    browser: Option<Entity<Browser>>,
    native: Arc<Transport>,
    downloads: BrowserDownloads,
    notifications: Option<Subscription>,
    _messages: Task<()>,
    _closed: Option<Subscription>,
}

fn download_toast(id: u64, download: &str, notification: Notification, window: &mut Window, cx: &mut App) {
    components::browser_download_notification(format!("{id}:{download}"), notification, window, cx);
}

impl<V: Render + 'static> BrowserRoot<V> {
    fn new(content: Entity<V>, messages: Receiver<Message>, native: Arc<Transport>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let task = cx.spawn_in(window, async move |root, cx| {
            while let Ok(message) = messages.recv().await {
                if root.update_in(cx, |root, window, cx| root.handle(message, window, cx)).is_err() {
                    break;
                }
            }
        });
        let root = cx.entity().downgrade();
        let downloads = BrowserDownloads::default().on_cancel(move |download, cx| {
            let _ = root.update(cx, |root, _| root.cancel_download(download));
        });
        Self { content, browser: None, native, downloads, notifications: None, _messages: task, _closed: None }
    }

    pub fn native_back(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(browser) = &self.browser else { return false };
        browser.update(cx, |browser, cx| browser.back(window, cx));
        true
    }

    fn cancel_download(&mut self, download: &str) {
        let Some((id, transfer)) = download.split_once(':') else { return };
        let Ok(id) = id.parse::<u64>() else { return };
        if self.downloads.cancel(download) {
            if let Err(error) = (self.native)(&json!({ "command": "cancel_download", "id": id, "download": transfer }).to_string()) {
                log::warn!("Could not cancel browser download: {error}");
            }
        }
    }

    fn handle(&mut self, message: Message, window: &mut Window, cx: &mut Context<Self>) {
        match message {
            Message::Command(Command::Open { id, request }) => {
                // Android has one GPUI window. Replacing its browser closes
                // the old page while its downloads can finish independently.
                self.close_browser(window, cx);
                let browser = cx.new(|cx| Browser::new(id, request, self.native.clone(), window, cx));
                self._closed = Some(cx.subscribe_in(&browser, window, |root, _, _: &Closed, window, cx| {
                    root.close_browser(window, cx);
                    cx.notify();
                }));
                self.browser = Some(browser);
            }
            Message::Command(Command::Close { id }) => {
                if self.browser.as_ref().is_some_and(|browser| browser.read(cx).id == id) {
                    self.close_browser(window, cx);
                }
            }
            Message::Command(Command::Feedback { id, feedback }) => self.download_update(id, feedback, window, cx),
            Message::Native { id, event } => match event {
                NativeEvent::DownloadStarted { download, name } => {
                    self.downloads.start(&format!("{id}:{download}"));
                    self.download_update(id, BrowserDownloadUpdate { download, name, phase: BrowserDownloadPhase::Downloading, percent: None, message: None }, window, cx);
                }
                NativeEvent::CancelDownload { download } => self.download_update(id, BrowserDownloadUpdate { download, name: String::new(), phase: BrowserDownloadPhase::Dismissed, percent: None, message: None }, window, cx),
                NativeEvent::DownloadProgress { download, percent } => self.downloads.progress(&format!("{id}:{download}"), percent, window, cx),
                NativeEvent::DownloadFinished { download, name, error } => {
                    // HTTP books wait for the backend's import result before
                    // reporting completion while this browser is open.
                    if self.downloads.get(&format!("{id}:{download}")).is_some() {
                        // The platform webview reports download failures only as text.
                        if let Some(error) = &error {
                            log::warn!("browser download {download} failed: {error}");
                        }
                        self.download_update(
                            id,
                            BrowserDownloadUpdate {
                                download,
                                name,
                                phase: if error.is_some() { BrowserDownloadPhase::Failed(None) } else { BrowserDownloadPhase::Preparing },
                                percent: None,
                                message: error.is_none().then(|| text!(common::adding_to_library).into()),
                            },
                            window,
                            cx,
                        );
                    }
                }
                NativeEvent::Status { message } => {
                    if self.browser.as_ref().is_some_and(|browser| browser.read(cx).id == id) {
                        download_toast(id, "browser-status", Notification::info(message), window, cx);
                    }
                }
                event => {
                    if let Some(browser) = self.browser.as_ref().filter(|browser| browser.read(cx).id == id) {
                        browser.update(cx, |browser, cx| browser.native_event(event, window, cx));
                    }
                }
            },
        }
        cx.notify();
    }

    fn download_update(&mut self, id: u64, mut update: BrowserDownloadUpdate, window: &mut Window, cx: &mut Context<Self>) {
        update.download = format!("{id}:{}", update.download);
        if self.browser.as_ref().is_some_and(|browser| browser.read(cx).id == id) || self.downloads.get(&update.download).is_some() {
            self.downloads.apply(update, window, cx);
        }
    }

    fn close_browser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.browser = None;
        self._closed = None;
        self.downloads.clear(window, cx);
        self.notifications = None;
        window.blur();
    }
}

impl<V: Render + 'static> Render for BrowserRoot<V> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(browser) = &self.browser else { return div().size_full().child(self.content.clone()) };
        let notifications = Root::read(window, cx).notification.clone();
        if self.notifications.is_none() {
            self.notifications = Some(cx.observe(&notifications, |_, _, cx| cx.notify()));
        }
        let visible = !notifications.read(cx).notifications().is_empty();
        if !visible && browser.read(cx).notification_height != px(0.0) {
            browser.update(cx, |browser, cx| {
                browser.notification_height = px(0.0);
                cx.notify();
            });
        }
        let insets = window.insets();
        let measured_browser = browser.downgrade();
        let inset = cx.theme().notification.margins.top - px(8.0);
        div().relative().size_full().child(browser.clone()).when(visible, |view| {
            view.child(
                deferred(
                    div()
                        .absolute()
                        .bottom(insets.safe_area.bottom.max(insets.ime.bottom))
                        .right(insets.safe_area.right)
                        .debug_selector(|| "android-browser-download-toasts".into())
                        .capture_any_mouse_down(cx.listener(|root, _, _, cx| {
                            if let Some(browser) = &root.browser {
                                browser.update(cx, |browser, _| browser.send("focus_controls", json!({})));
                            }
                        }))
                        .child(notifications)
                        .child(
                            canvas(
                                move |bounds, window, cx| {
                                    let height = (bounds.size.height - inset).max(px(0.0)).min(window.viewport_size().height);
                                    let browser = measured_browser.clone();
                                    cx.defer(move |cx| {
                                        let _ = browser.update(cx, |browser, cx| {
                                            if browser.notification_height != height {
                                                browser.notification_height = height;
                                                cx.notify();
                                            }
                                        });
                                    });
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full(),
                        ),
                )
                .with_priority(2),
            )
        })
    }
}

struct Closed;
impl EventEmitter<Closed> for Browser {}

struct Browser {
    id: u64,
    native: Arc<Transport>,
    address: Entity<InputState>,
    history: AddressHistory,
    suggestions: Vec<String>,
    selected: Option<usize>,
    editing: bool,
    focus: FocusHandle,
    current_url: String,
    page: PageMetadata,
    can_go_back: bool,
    page_progress: u8,
    notification_height: Pixels,
    error: Option<String>,
    opened: bool,
    bounds: Option<[i32; 4]>,
    _input: Subscription,
}

impl Browser {
    fn new(id: u64, request: BrowserRequest, native: Arc<Transport>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let url = request.url.clone();
        let history = AddressHistory::load(request.history_file.clone());
        let mut request = json!(request);
        let page = history.page(&url).cloned().unwrap_or_else(|| PageMetadata::for_url(&url));
        request["start_page_html"] =
            components::browser_start_page(history.start_page_shortcuts().map(|saved| (saved.page.url.as_str(), saved.page.title.as_str(), saved.page.icon.as_deref())), components::browser_theme(cx), cx.theme()).into();
        request["page_metadata_script"] = PAGE_METADATA_SCRIPT.into();
        let address = cx.new(|cx| InputState::new(window, cx).placeholder(text!(startup::web_address_or_search)).default_value(if url == "about:blank" { "" } else { &url }));
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let subscription = cx.subscribe_in(&address, window, |browser, input, event: &InputEvent, window, cx| {
            match event {
                InputEvent::Change => {
                    if !input.read(cx).focus_handle(cx).is_focused(window) {
                        return;
                    }
                    browser.editing = true;
                    browser.error = None;
                    browser.suggest(cx);
                }
                InputEvent::Focus => {
                    // Focus events can arrive after Enter has already moved
                    // focus back to the page. Do not reopen the suggestions.
                    if !input.read(cx).focus_handle(cx).is_focused(window) {
                        return;
                    }
                    browser.send("focus_controls", json!({}));
                    browser.editing = true;
                    browser.suggest(cx);
                    input.update(cx, |input, cx| input.set_selected_range(0..input.value().len(), cx));
                }
                InputEvent::Blur => {
                    if input.read(cx).focus_handle(cx).is_focused(window) {
                        return;
                    }
                    browser.editing = false;
                    browser.suggestions.clear();
                    browser.selected = None;
                    input.update(cx, |input, cx| input.set_value(if browser.current_url == "about:blank" { "" } else { &browser.current_url }, window, cx));
                }
                InputEvent::PressEnter { .. } => {
                    let value = browser.selected.and_then(|index| browser.suggestions.get(index).cloned()).unwrap_or_else(|| input.read(cx).value().to_string());
                    browser.navigate(&value, window, cx);
                }
            }
            cx.notify();
        });
        let mut browser = Self {
            id,
            native,
            address,
            history,
            suggestions: Vec::new(),
            selected: None,
            editing: false,
            focus,
            current_url: url,
            page,
            can_go_back: false,
            page_progress: 100,
            notification_height: px(0.0),
            error: None,
            opened: false,
            bounds: None,
            _input: subscription,
        };
        if let Err(error) = (browser.native)(&json!({ "command": "open", "id": id, "request": request }).to_string()) {
            receive(id, &json!({ "kind": "error", "message": error }).to_string());
            browser.error = Some(components::user_facing_error(&error, text!(startup::could_not_open_the_browser_please_try_again)).to_owned());
        }
        browser
    }

    fn send(&mut self, command: &str, mut payload: Value) {
        payload["command"] = command.into();
        payload["id"] = self.id.into();
        if let Err(error) = (self.native)(&payload.to_string()) {
            self.error = Some(components::user_facing_error(&error, text!(startup::could_not_update_the_browser_page_please_try_again)).to_owned());
        }
    }

    fn suggest(&mut self, cx: &App) {
        self.suggestions = self.history.suggestions(&self.address.read(cx).value());
        self.selected = None;
    }

    fn navigate(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        match normalize(value) {
            Ok(url) => {
                self.error = None;
                self.send("navigate", json!({ "url": url.as_str() }));
                if self.error.is_some() {
                    return;
                }
                if let Err(error) = self.history.remember(value) {
                    log::warn!("Could not save browser address history: {error}");
                }
                self.current_url = url.to_string();
                self.update_page();
                self.restore_address(window, cx);
                self.editing = false;
                self.suggestions.clear();
                self.selected = None;
                self.focus.focus(window, cx);
            }
            Err(error) => self.error = Some(error),
        }
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "down" | "up" if self.editing && !self.suggestions.is_empty() => {
                let count = self.suggestions.len();
                self.selected = Some(match (event.keystroke.key.as_str(), self.selected) {
                    ("down", Some(index)) => (index + 1) % count,
                    ("down", None) => 0,
                    (_, Some(index)) => (index + count - 1) % count,
                    (_, None) => count - 1,
                });
                cx.stop_propagation();
                cx.notify();
            }
            "back" | "escape" => {
                self.back(window, cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn restore_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.address.update(cx, |input, cx| input.set_value(if self.current_url == "about:blank" { "" } else { &self.current_url }, window, cx));
    }

    fn update_page(&mut self) {
        if self.page.url != self.current_url {
            self.page = self.history.page(&self.current_url).cloned().unwrap_or_else(|| PageMetadata::for_url(&self.current_url));
        }
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing {
            self.editing = false;
            self.suggestions.clear();
            self.selected = None;
            self.restore_address(window, cx);
            self.focus.focus(window, cx);
            self.send("focus_page", json!({}));
            cx.notify();
        } else if self.can_go_back {
            self.send("back", json!({}));
        } else {
            cx.emit(Closed);
        }
    }

    fn native_event(&mut self, event: NativeEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            NativeEvent::PageVisited { page } => {
                if page.url == self.current_url {
                    self.page = page.clone();
                }
                if let Err(error) = self.history.record_visit(page) {
                    log::warn!("Could not save browser page visit: {error}");
                }
            }
            NativeEvent::Opened => {
                self.opened = true;
                if self.current_url == "about:blank" {
                    self.editing = true;
                    self.suggest(cx);
                    self.address.read(cx).focus_handle(cx).focus(window, cx);
                }
            }
            NativeEvent::Navigation { url, back } => {
                self.current_url = url.clone();
                self.update_page();
                self.can_go_back = back;
                if !self.address.read(cx).focus_handle(cx).is_focused(window) {
                    self.address.update(cx, |input, cx| input.set_value(if url == "about:blank" { "" } else { &url }, window, cx));
                }
            }
            NativeEvent::PageProgress { percent } => self.page_progress = percent,
            NativeEvent::Error { message, failure } => {
                let error = failure.map_or_else(|| OperationError::from(message.clone()), |failure| OperationError::classified(failure, &message));
                self.error = Some(components::user_facing_error(&error, text!(startup::could_not_open_this_page_check_the_address_and_try_again)).to_owned());
                if !self.opened {
                    cx.emit(Closed);
                }
            }
            NativeEvent::Focused => {
                self.editing = false;
                self.suggestions.clear();
                self.selected = None;
                self.restore_address(window, cx);
                // Restore the controls' keyboard target after leaving address editing.
                self.focus.focus(window, cx);
            }
            NativeEvent::BackPressed => self.back(window, cx),
            NativeEvent::RefreshRequested => {
                if self.opened && self.current_url != "about:blank" {
                    self.page_progress = 0;
                    self.send("reload", json!({}));
                }
            }
            NativeEvent::Closed => cx.emit(Closed),
            _ => {}
        }
        cx.notify();
    }

    fn layout(&mut self, bounds: Bounds<Pixels>, scale: f32) {
        let bounds = [
            (f32::from(bounds.origin.x) * scale).round() as i32,
            (f32::from(bounds.origin.y) * scale).round() as i32,
            (f32::from(bounds.size.width) * scale).round().max(0.0) as i32,
            (f32::from(bounds.size.height) * scale).round().max(0.0) as i32,
        ];
        if self.bounds != Some(bounds) {
            self.bounds = Some(bounds);
            self.send("bounds", json!({ "x": bounds[0], "y": bounds[1], "width": bounds[2], "height": bounds[3] }));
        }
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = (self.native)(&json!({ "command": "close", "id": self.id }).to_string());
    }
}

impl Render for Browser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Reconcile with current focus as well as input events: focus may
        // change twice between frames without emitting a new Focus event.
        let focused = self.address.read(cx).focus_handle(cx).is_focused(window);
        if focused && !self.editing {
            self.editing = true;
            self.suggest(cx);
        } else if !focused && self.editing {
            self.editing = false;
            self.suggestions.clear();
            self.selected = None;
        }
        let theme = components::browser_theme(cx);
        let insets = window.insets();
        let browser = cx.entity().downgrade();
        let toolbar = div()
            .w_full()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(components::SPACE_SM))
            .p(px(components::SPACE_SM))
            .capture_any_mouse_down(cx.listener(|browser, _, _, _| browser.send("focus_controls", json!({}))))
            .child(components::browser_address_control(&self.address, self.editing, self.page.display_name().to_owned(), self.page.icon.as_deref(), theme).debug_selector(|| "android-browser-address".into()))
            .child(components::icon_button("browser-close", text!(startup::close_browser), IconName::Close).debug_selector(|| "android-browser-close".into()).on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))));
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.page_bg)
            .text_color(theme.text)
            .text_size(rems(components::TEXT_SM))
            .pt(insets.safe_area.top)
            .pb(insets.safe_area.bottom.max(insets.ime.bottom))
            .pl(insets.safe_area.left)
            .pr(insets.safe_area.right)
            .track_focus(&self.focus)
            .key_context("BookBrowser")
            .capture_key_down(cx.listener(Self::key_down))
            .child(toolbar)
            .when(!self.suggestions.is_empty(), |view| {
                let available_height = (window.viewport_size().height - insets.safe_area.top - insets.safe_area.bottom.max(insets.ime.bottom)).max(px(0.0));
                let mut suggestions = div()
                    .id("android-browser-address-suggestions")
                    .debug_selector(|| "android-browser-address-suggestions".into())
                    .flex_none()
                    .mx(px(components::SPACE_SM))
                    .mb(px(components::SPACE_SM))
                    .max_h(available_height * 0.5)
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .border_1()
                    .border_color(theme.rule)
                    .bg(theme.page_bg);
                for (index, suggestion) in self.suggestions.iter().cloned().enumerate() {
                    let target = suggestion.clone();
                    suggestions = suggestions.child(
                        div()
                            .id(("android-address-suggestion", index))
                            .debug_selector(move || format!("android-address-suggestion-{index}"))
                            .flex_none()
                            .h(rems(components::topbar_action_height_rem()))
                            .px(px(components::SPACE_SM))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .bg(if self.selected == Some(index) { theme.accent_wash } else { theme.page_bg })
                            .hover(|style| style.bg(theme.hover))
                            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                            .on_click(cx.listener(move |browser, _, window, cx| browser.navigate(&target, window, cx)))
                            .child(div().flex_1().min_w_0().text_ellipsis().child(suggestion)),
                    );
                }
                view.child(suggestions)
            })
            .child(div().h(px(3.0)).w_full().when(self.page_progress < 100, |row| row.child(Progress::new("browser-page-progress").value(f32::from(self.page_progress)))))
            .child(
                div().flex_1().min_h_0().w_full().debug_selector(|| "android-browser-page".into()).child(
                    canvas(
                        move |bounds, window, cx| {
                            let scale = window.scale_factor();
                            cx.defer(move |cx| {
                                let _ = browser.update(cx, |browser, _| browser.layout(bounds, scale));
                            });
                        },
                        |_, _, _, _| {},
                    )
                    .size_full(),
                ),
            )
            .child(div().flex_none().h(self.notification_height))
            .when_some(self.error.clone(), |view, error| view.child(div().w_full().flex_none().px(px(components::SPACE_SM)).py(px(components::SPACE_XS)).child(error)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn addresses_and_searches_keep_unsafe_schemes_out_of_the_page() {
        assert_eq!(normalize(" example.com/books ").unwrap().as_str(), "https://example.com/books");
        assert_eq!(normalize("C++ books").unwrap().as_str(), "https://www.google.com/search?q=C%2B%2B+books");
        for value in ["", "javascript:alert(1)", "file:///tmp/book.epub", "intent://book", "https://user:password@example.com"] {
            assert!(normalize(value).is_err());
        }
    }
}
