use crate::{
    NotificationMessage,
    http::{Contract, Field, Kind, Schema, WireError, encoding::Encoder, invalid},
};
use prost::Message;

#[derive(Clone, PartialEq, Message)]
pub struct NotificationProto {
    #[prost(uint32, tag = "1")]
    pub kind: u32,
    #[prost(uint64, optional, tag = "2")]
    pub heartbeat_seconds: Option<u64>,
    #[prost(uint64, optional, tag = "3")]
    pub timeout_seconds: Option<u64>,
    #[prost(bytes = "vec", optional, tag = "4")]
    pub library_id: Option<Vec<u8>>,
}
impl Schema for NotificationProto {
    fn fields() -> &'static [Field] {
        &[Field { tag: 1, kind: Kind::Varint(4), count: 1 }, Field { tag: 2, kind: Kind::Varint(u64::MAX), count: 1 }, Field { tag: 3, kind: Kind::Varint(u64::MAX), count: 1 }, Field { tag: 4, kind: Kind::Bytes(16), count: 1 }]
    }
}
impl Contract for NotificationMessage {
    type Proto = NotificationProto;
    fn encode_fields(&self, encoder: &mut Encoder<'_>) -> Result<(), WireError> {
        use NotificationMessage as Notification;
        match self {
            Notification::Hello { heartbeat_seconds, timeout_seconds } => {
                encoder.varint(1, 1)?;
                encoder.varint(2, *heartbeat_seconds)?;
                encoder.varint(3, *timeout_seconds)?;
            }
            Notification::LibraryChanged { library_id } => {
                encoder.varint(1, 2)?;
                encoder.bytes(4, library_id.as_bytes())?;
            }
            Notification::LibrariesChanged => encoder.varint(1, 3)?,
            Notification::Reconcile => encoder.varint(1, 4)?,
        }
        Ok(())
    }
    fn from_proto(value: Self::Proto) -> Result<Self, WireError> {
        match (value.kind, value.heartbeat_seconds, value.timeout_seconds, value.library_id) {
            (1, Some(heartbeat_seconds), Some(timeout_seconds), None) => Ok(Self::Hello { heartbeat_seconds, timeout_seconds }),
            (2, None, None, Some(id)) => Ok(Self::LibraryChanged { library_id: uuid::Uuid::from_slice(&id).map_err(invalid)? }),
            (3, None, None, None) => Ok(Self::LibrariesChanged),
            (4, None, None, None) => Ok(Self::Reconcile),
            _ => Err(invalid("invalid notification fields")),
        }
    }
}
