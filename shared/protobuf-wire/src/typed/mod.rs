//! Typed HTTP contracts. Stored sync payloads use the separate versioned codec.
//!
//! Validate field sizes, collection counts and nesting over borrowed wire bytes
//! before prost constructs any owned messages. No generic value tree is built.
pub use crate::{is_current_media_type, version, WireError, MAX_DECODED_REQUEST_BYTES, MAX_DECODED_RESPONSE_BYTES, MEDIA_TYPE, MEDIA_TYPE_BASE};
use encoding::Encoder;
use prost::{
    encoding::{encode_key, encode_varint, encoded_len_varint, key_len, WireType},
    Message,
};
use std::fmt::{Debug, Display};

pub mod encoding;
mod scan;
pub use scan::{validate_message, Field, Kind, Schema};

pub trait Contract: Sized {
    type Proto: Message + Default + Schema + Debug;
    fn encode_fields(&self, encoder: &mut Encoder<'_>) -> Result<(), WireError>;
    fn body_len(&self) -> Result<usize, WireError> {
        let mut encoder = Encoder::default();
        self.encode_fields(&mut encoder)?;
        Ok(encoder.len())
    }
    fn from_proto(value: Self::Proto) -> Result<Self, WireError>;
}

pub fn invalid(reason: impl Display) -> WireError {
    WireError::Decode(reason.to_string())
}

pub fn limit_exceeded(reason: impl Display) -> WireError {
    WireError::LimitExceeded(reason.to_string())
}

pub fn required<T>(value: Option<T>) -> Result<T, WireError> {
    value.ok_or_else(|| invalid("missing required protobuf message"))
}

pub fn encode<T: Contract>(value: &T) -> Result<Vec<u8>, WireError> {
    encode_envelope::<T::Proto>(version(), value.body_len()?, |encoder| value.encode_fields(encoder))
}

/// Shared framing for borrowed HTTP bodies and independently versioned sync state.
pub fn encode_envelope<S: Schema>(format_version: u32, length: usize, encode: impl FnOnce(&mut Encoder<'_>) -> Result<(), WireError>) -> Result<Vec<u8>, WireError> {
    let mut body = Vec::with_capacity(length + 16);
    // Envelope { uint32 version = 1; bytes payload = 2; }
    encode_key(1, WireType::Varint, &mut body);
    encode_varint(format_version.into(), &mut body);
    encode_key(2, WireType::LengthDelimited, &mut body);
    encode_varint(length as u64, &mut body);
    encode(&mut Encoder::new(&mut body))?;
    // Keep producers within exactly the same limits as consumers.
    scan::validate::<S>(&body, body.len(), format_version)?;
    Ok(body)
}

/// Exact length from borrowed fields, without encoding or cloning payloads.
pub fn encoded_len<T: Contract>(value: &T) -> Result<usize, WireError> {
    let length = value.body_len()?;
    Ok(encoding::varint_len(1, version().into()) + key_len(2) + encoded_len_varint(length as u64) + length)
}

pub fn decode<T: Contract>(body: &[u8], limit: usize) -> Result<T, WireError> {
    T::from_proto(decode_message(body, limit, version())?)
}

#[derive(Clone, PartialEq, Message)]
pub struct Empty {}
impl Schema for Empty {
    fn fields() -> &'static [Field] {
        &[]
    }
}
impl Contract for () {
    type Proto = Empty;
    fn encode_fields(&self, _: &mut Encoder<'_>) -> Result<(), WireError> {
        Ok(())
    }
    fn from_proto(_: Empty) -> Result<Self, WireError> {
        Ok(())
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct List<T: Message + Default + Debug> {
    #[prost(message, repeated, tag = "1")]
    pub items: Vec<T>,
}
impl<T: Message + Default + Schema + Debug> Schema for List<T> {
    fn fields() -> &'static [Field] {
        &[Field { tag: 1, kind: Kind::Message(T::fields), count: 4096 }]
    }
}
impl<T: Contract> Contract for Vec<T> {
    type Proto = List<T::Proto>;
    fn encode_fields(&self, encoder: &mut Encoder<'_>) -> Result<(), WireError> {
        for item in self {
            encoder.message(1, |encoder| item.encode_fields(encoder))?;
        }
        Ok(())
    }
    fn from_proto(value: Self::Proto) -> Result<Self, WireError> {
        value.items.into_iter().map(T::from_proto).collect()
    }
}

pub fn decode_message<M: Message + Default + Schema>(body: &[u8], limit: usize, format_version: u32) -> Result<M, WireError> {
    let payload = scan::validate::<M>(body, limit, format_version)?;
    M::decode(payload).map_err(invalid)
}
