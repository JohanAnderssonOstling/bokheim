//! Typed protobuf contracts for network and client-owned sync payloads.
//! Local persisted BLOBs use the separate `wire` storage crate.

use std::fmt;

pub mod typed;

include!(concat!(env!("OUT_DIR"), "/protocol.rs"));
pub const MAX_DECODED_REQUEST_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_DECODED_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

/// The HTTP protocol version. Persisted payloads select their own version.
pub const fn version() -> u32 {
    VERSION
}

pub fn is_current_media_type(value: &str) -> bool {
    let mut fields = value.split(';');
    if !fields.next().is_some_and(|media_type| media_type.trim().eq_ignore_ascii_case(MEDIA_TYPE_BASE)) {
        return false;
    }
    let mut version = None;
    for parameter in fields {
        let Some((name, value)) = parameter.trim().split_once('=') else { continue };
        if name.trim().eq_ignore_ascii_case("version") {
            if version.is_some() {
                return false;
            }
            version = Some(value.trim());
        }
    }
    version.and_then(|value| value.parse::<u32>().ok()) == Some(VERSION)
}

#[derive(Debug, PartialEq, Eq)]
pub enum WireError {
    Decode(String),
    InvalidHeader,
    UnsupportedVersion(u32),
    TooLarge { limit: usize },
    LimitExceeded(String),
}

impl fmt::Display for WireError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Decode(reason) => write!(formatter, "cannot decode Bokheim body: {reason}"),
            Self::InvalidHeader => formatter.write_str("Bokheim body has an invalid wire header"),
            Self::UnsupportedVersion(version) => write!(formatter, "Bokheim wire version {version} is unsupported"),
            Self::LimitExceeded(reason) => write!(formatter, "Bokheim body exceeds a protocol limit: {reason}"),
            Self::TooLarge { limit } => write!(formatter, "decoded Bokheim body exceeds the {limit}-byte limit"),
        }
    }
}

impl std::error::Error for WireError {}
