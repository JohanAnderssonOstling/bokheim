//! The synchronous parser owns one dedicated browser worker.
use std::rc::Rc;
use wasm_bindgen::{closure::Closure, JsCast, JsValue};
use web_sys::{Event, MessageEvent, Worker};

/// Creates a module worker for synchronous parser execution.
pub fn module_worker(url: &str, name: &str) -> Result<Worker, JsValue> {
    let options = web_sys::WorkerOptions::new();
    options.set_type(web_sys::WorkerType::Module);
    options.set_name(name);
    Worker::new_with_options(url, &options)
}

/// Owns worker callbacks and disconnects them before terminating the endpoint.
pub struct OwnedEndpoint {
    endpoint: Worker,
    _message: Closure<dyn FnMut(MessageEvent)>,
    _error: Closure<dyn FnMut(Event)>,
    _malformed: Closure<dyn FnMut(MessageEvent)>,
}
impl OwnedEndpoint {
    /// Own event conversion and browser errors while callers choose failure policy.
    pub fn listen(endpoint: Worker, mut message: impl FnMut(JsValue) + 'static, failed: impl Fn(String) + 'static, stopped: &'static str, malformed: &'static str) -> Self {
        let failed = Rc::new(failed);
        let invalid = failed.clone();
        let message = Closure::<dyn FnMut(MessageEvent)>::own_aborting(move |event: MessageEvent| message(event.data()));
        let error = Closure::<dyn FnMut(Event)>::own_aborting(move |event: Event| {
            event.prevent_default();
            let error = super::field(event.as_ref(), "message").as_string().filter(|value| !value.is_empty()).unwrap_or_else(|| stopped.into());
            failed(error);
        });
        let malformed = Closure::<dyn FnMut(MessageEvent)>::own_aborting(move |_| invalid(malformed.into()));
        endpoint.set_onmessage(Some(message.as_ref().unchecked_ref()));
        endpoint.set_onerror(Some(error.as_ref().unchecked_ref()));
        endpoint.set_onmessageerror(Some(malformed.as_ref().unchecked_ref()));
        Self { endpoint, _message: message, _error: error, _malformed: malformed }
    }
    pub fn endpoint(&self) -> &Worker {
        &self.endpoint
    }
}
impl Drop for OwnedEndpoint {
    fn drop(&mut self) {
        self.endpoint.set_onmessage(None);
        self.endpoint.set_onerror(None);
        self.endpoint.set_onmessageerror(None);
        self.endpoint.terminate();
    }
}
