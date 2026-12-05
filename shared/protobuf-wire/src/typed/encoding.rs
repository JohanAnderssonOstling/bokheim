//! Borrowed field encoding: payload buffers copy directly into the final body.
use super::{invalid, limit_exceeded, Field, Kind, WireError};
use prost::encoding::{encode_key, encode_varint, encoded_len_varint, key_len, WireType};

pub fn varint_len(tag: u32, value: u64) -> usize {
    key_len(tag) + encoded_len_varint(value)
}
/// Size of a length-delimited field without constructing its contents.
pub fn delimited_len(tag: u32, length: usize) -> usize {
    key_len(tag) + encoded_len_varint(length as u64) + length
}
/// One borrowed traversal supports bounded sizing and writing without DTOs.
pub struct Encoder<'a> {
    output: Option<&'a mut Vec<u8>>,
    length: usize,
    schema: Option<&'static [Field]>,
    counts: [usize; 32],
    oneof_seen: bool,
    depth: usize,
    remaining_fields: usize,
    byte_limit: usize,
}
impl Default for Encoder<'_> {
    fn default() -> Self {
        Self { output: None, length: 0, schema: None, counts: [0; 32], oneof_seen: false, depth: usize::MAX, remaining_fields: usize::MAX, byte_limit: usize::MAX }
    }
}
impl<'a> Encoder<'a> {
    pub fn new(output: &'a mut Vec<u8>) -> Self {
        Self { output: Some(output), ..Self::default() }
    }
    pub fn with_limits(schema: &'static [Field], depth: usize, remaining_fields: usize, byte_limit: usize) -> Result<Self, WireError> {
        if depth == 0 || schema.len() > 32 {
            return Err(limit_exceeded("protobuf nesting limit exceeded"));
        }
        Ok(Self { schema: Some(schema), depth, remaining_fields, byte_limit, ..Self::default() })
    }
    pub fn len(&self) -> usize {
        self.length
    }

    fn field(&mut self, tag: u32) -> Result<Option<&'static Kind>, WireError> {
        self.remaining_fields = self.remaining_fields.checked_sub(1).ok_or_else(|| limit_exceeded("protobuf total field-count limit exceeded"))?;
        let Some(schema) = self.schema else {
            return Ok(None);
        };
        let index = schema.iter().position(|field| field.tag == tag).ok_or_else(|| invalid(format_args!("unknown protobuf field {tag}")))?;
        let field = &schema[index];
        if self.counts[index] >= field.count {
            return Err(limit_exceeded(format_args!("protobuf field {tag} collection/count limit exceeded: maximum {}", field.count)));
        }
        self.counts[index] += 1;
        if matches!(field.kind, Kind::Oneof(_)) {
            if self.oneof_seen {
                return Err(invalid("multiple protobuf oneof alternatives"));
            }
            self.oneof_seen = true;
        }
        Ok(Some(&field.kind))
    }
    fn add(&mut self, length: usize) -> Result<(), WireError> {
        self.length = self.length.checked_add(length).filter(|length| *length <= self.byte_limit).ok_or_else(|| limit_exceeded("protobuf total byte-size limit exceeded"))?;
        Ok(())
    }
    fn byte_field(&mut self, tag: u32, length: usize) -> Result<(), WireError> {
        match self.field(tag)? {
            Some(Kind::Bytes(maximum)) if length > *maximum => return Err(limit_exceeded(format_args!("protobuf field {tag} byte-size limit exceeded: maximum {maximum}"))),
            Some(Kind::Bytes(_)) | None => {}
            _ => return Err(invalid("protobuf field has incorrect wire type")),
        }
        self.add(key_len(tag))?;
        self.add(encoded_len_varint(length as u64))?;
        self.add(length)
    }
    pub fn bytes(&mut self, tag: u32, value: &[u8]) -> Result<(), WireError> {
        self.byte_field(tag, value.len())?;
        if let Some(output) = &mut self.output {
            encode_key(tag, WireType::LengthDelimited, output);
            encode_varint(value.len() as u64, output);
            output.extend_from_slice(value);
        }
        Ok(())
    }
    /// Write a fixed-width numeric column directly, without a temporary byte buffer.
    pub fn byte_chunks<const N: usize>(&mut self, tag: u32, chunks: impl ExactSizeIterator<Item = [u8; N]>) -> Result<(), WireError> {
        let length = chunks.len().checked_mul(N).ok_or_else(|| limit_exceeded("numeric column size overflow"))?;
        self.byte_field(tag, length)?;
        if let Some(output) = &mut self.output {
            encode_key(tag, WireType::LengthDelimited, output);
            encode_varint(length as u64, output);
            let start = output.len();
            for chunk in chunks {
                if output.len() - start >= length {
                    return Err(invalid("numeric column iterator length mismatch"));
                }
                output.extend_from_slice(&chunk);
            }
            if output.len() - start != length {
                return Err(invalid("numeric column iterator length mismatch"));
            }
        }
        Ok(())
    }
    pub fn varint(&mut self, tag: u32, value: u64) -> Result<(), WireError> {
        match self.field(tag)? {
            Some(Kind::Varint(maximum)) if value > *maximum => return Err(invalid("protobuf scalar exceeds its type range")),
            Some(Kind::Varint(_)) | None => {}
            _ => return Err(invalid("protobuf field has incorrect wire type")),
        }
        self.add(varint_len(tag, value))?;
        if let Some(output) = &mut self.output {
            encode_key(tag, WireType::Varint, output);
            encode_varint(value, output);
        }
        Ok(())
    }
    pub fn float(&mut self, tag: u32, value: f32) -> Result<(), WireError> {
        if !matches!(self.field(tag)?, Some(Kind::Fixed32) | None) {
            return Err(invalid("protobuf field has incorrect wire type"));
        }
        self.add(key_len(tag) + 4)?;
        if let Some(output) = &mut self.output {
            encode_key(tag, WireType::ThirtyTwoBit, output);
            output.extend_from_slice(&value.to_le_bytes());
        }
        Ok(())
    }
    pub fn message(&mut self, tag: u32, encode: impl Fn(&mut Encoder<'_>) -> Result<(), WireError>) -> Result<(), WireError> {
        let fields = match self.field(tag)? {
            Some(Kind::Message(fields) | Kind::Oneof(fields)) => Some(fields()),
            None => None,
            _ => return Err(invalid("protobuf field has incorrect wire type")),
        };
        // Reserve the key and minimum length prefix before descending.
        self.add(key_len(tag) + 1)?;
        let mut counter = match fields {
            Some(fields) => Self::with_limits(fields, self.depth - 1, self.remaining_fields, self.byte_limit - self.length)?,
            None => Encoder::default(),
        };
        encode(&mut counter)?;
        self.remaining_fields = counter.remaining_fields;
        self.add(encoded_len_varint(counter.length as u64) - 1)?;
        self.add(counter.length)?;
        if let Some(output) = &mut self.output {
            encode_key(tag, WireType::LengthDelimited, output);
            encode_varint(counter.length as u64, output);
            encode(&mut Encoder::new(output))?;
        }
        Ok(())
    }
}
