//! Browser worker transport. Payloads are opaque; callers own application policy.
use operation_failure::OperationError;
pub mod cpu;
pub mod endpoint;
pub type BytesFuture = futures_util::future::LocalBoxFuture<'static, Result<Vec<u8>, OperationError>>;

use js_sys::{Array, Object, Reflect};
use wasm_bindgen::JsValue;

pub fn field(value: &JsValue, name: &str) -> JsValue {
    Reflect::get(value, &name.into()).unwrap_or(JsValue::UNDEFINED)
}

pub fn object(fields: &[(&str, JsValue)]) -> JsValue {
    let object = Object::new();
    for (name, value) in fields {
        Reflect::set(&object, &(*name).into(), value).expect("plain object field");
    }
    object.into()
}

pub fn byte_reply(fields: &[(&str, JsValue)], result: Result<Vec<u8>, OperationError>) -> (JsValue, Array) {
    let message = object(fields);
    let transfer = Array::new();
    let (key, value) = match result {
        Ok(bytes) => {
            let bytes = js_sys::Uint8Array::from(bytes.as_slice());
            transfer.push(&bytes.buffer());
            ("bytes", bytes.into())
        }
        Err(error) => {
            // Structured cloning Error objects drops their custom properties.
            let error = error.into_js();
            ("error", object(&[("message", field(&error, "message")), ("failure", field(&error, "failure"))]))
        },
    };
    Reflect::set(&message, &key.into(), &value).expect("plain object field");
    (message, transfer)
}

pub fn error_message(error: &JsValue) -> String {
    error.as_string().or_else(|| field(error, "message").as_string()).unwrap_or_else(|| format!("{error:?}"))
}

pub mod range;

pub mod import_io;
pub mod resources;
pub mod scope;
pub mod socket;

pub mod upload;

pub mod protocol;
