//! Stable book identity, independent of its current content checksum.

use crate::ContentHash;
use serde::{Deserialize, Serialize};
use std::{fmt, io, str::FromStr};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BookId([u8; 32]);

fn invalid_book_id() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "book identity requires 32 bytes or 64 lowercase hexadecimal characters")
}

impl BookId {
    /// Assign once from initial content, then retain across all later revisions.
    /// These bytes must never be used to verify the book's current content.
    pub const fn from_initial_content(initial: ContentHash) -> Self {
        Self::from_bytes(*initial.as_bytes())
    }

    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub const fn to_bytes(&self) -> [u8; 32] {
        self.0
    }

    pub fn to_hex(&self) -> String {
        self.to_string()
    }
}

impl From<[u8; 32]> for BookId {
    fn from(bytes: [u8; 32]) -> Self {
        Self::from_bytes(bytes)
    }
}
impl TryFrom<&[u8]> for BookId {
    type Error = io::Error;
    fn try_from(value: &[u8]) -> Result<Self, Self::Error> {
        Ok(Self(value.try_into().map_err(|_| invalid_book_id())?))
    }
}
impl FromStr for BookId {
    type Err = io::Error;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let bytes: ContentHash = value.parse().map_err(|_| invalid_book_id())?;
        Ok(Self::from_bytes(*bytes.as_bytes()))
    }
}
impl fmt::Display for BookId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        blake3::Hash::from(self.0).to_hex().fmt(formatter)
    }
}
impl fmt::Debug for BookId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}
impl Serialize for BookId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        crate::serialize_identity(self, self.as_bytes(), serializer)
    }
}
impl<'de> Deserialize<'de> for BookId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        ContentHash::deserialize(deserializer).map(|bytes| Self::from_bytes(*bytes.as_bytes()))
    }
}

#[cfg(feature = "sqlite")]
mod sqlite {
    use super::BookId;
    use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, ValueRef};

    impl ToSql for BookId {
        fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
            Ok(ToSqlOutput::Borrowed(ValueRef::Blob(self.as_bytes())))
        }
    }
    impl FromSql for BookId {
        fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
            Self::try_from(value.as_blob()?).map_err(|error| FromSqlError::Other(Box::new(error)))
        }
    }
}
