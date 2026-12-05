#!/usr/bin/env python3
"""Generate client-owned typed stored-state messages; field and variant numbers are explicit.

Changes require reviewing library_replica::storage::VERSION, independently of
HTTP. Only the current stored-state format is supported.
"""
import os
import subprocess
from pathlib import Path
from recording_contracts import recording_contracts
from protobuf_contracts import SCALARS, base, decode_field, message as rust_message, write_field, decode_scalar, value_writer, proto_message, union, BOOK_LOCATION_VARIANTS, EPUB_CFI_FIELDS, EPUB_CFI_SCOPES
os.chdir(Path(__file__).resolve().parents[1])

recording = recording_contracts('state')
structs = {
 'BookFacts': [(1, 'added_at', 'u64'), (2, 'format', 'format')],
 'ReadingPositionState': [(1, 'location', 'BookLocation'), (2, 'progress', 'progress')],
 'BookAddition': [(1, 'facts', 'BookFacts'), (2, 'record', 'record'), (3, 'navigation', '?BookTocDocument'), (4, 'pdf', '?PdfReaderMetadata'), (5, 'recording', '?LookupRequest'), (6, 'enrichment', '?EnrichmentResult')],
 'BookTocEntry': [(1, 'title', 'str'), (2, 'target', 'BookLocation'), (3, 'children', '*BookTocEntry:100000')],
 'BookTocDocument': [(1, 'entries', '*BookTocEntry:100000'), (2, 'duration_ms', '?u64'), (3, 'tracks', '?Tracks')],
 'Tracks': [(1, 'items', '*AudiobookTrack:32767'), (2, 'book_id', 'book')],
 'TocEntries': [(1, 'items', '*BookTocEntry:100000')],
 'AudiobookTrack': [(1, 'name', 'str'), (2, 'start_ms', 'u64'), (3, 'end_ms', 'u64'), (4, 'offset', 'u64'), (5, 'length', 'u64')],
 'AudiobookChapter': recording['AudiobookChapter'],
 'RecordingEvidence': recording['RecordingEvidence'],
 'LookupRequest': recording['LookupRequest'],
 'ChapterReadStatus': [(1, 'completed', '*BookLocation:100000'), (2, 'active', '?BookLocation')],
 'Annotation': [(1, 'id', 'str'), (2, 'book_id', 'book'), (3, 'anchor', 'AnnotationAnchor'), (4, 'exact_text', 'text'), (5, 'style', 'AnnotationStyle'), (6, 'color', 'u32'), (7, 'note', 'text'), (8, 'created_at', 'u64'), (9, 'toc_ordinal', '?i64'), (10, 'progress', '?progress'), (11, 'modified_at', 'u64'), (12, 'deleted', 'bool'), (13, 'recurrence', '?AnnotationRecurrence'), (14, 'kind', 'AnnotationKind'), (15, 'source', 'AnnotationSource')],
 'EpubCfi': EPUB_CFI_FIELDS,
 'AnnotationRecurrence': [(1, 'scope', 'RecurringScope'), (2, 'aliases', '*str:4096')],
 'PdfAnnotationAnchor': [(1, 'page_index', 'u32'), (2, 'rects', '*NormalizedRect:4096')],
 'NormalizedRect': [(1, 'left', 'f32'), (2, 'top', 'f32'), (3, 'width', 'f32'), (4, 'height', 'f32')],
 'PdfReaderMetadata': [(1, 'version', 'u32'), (2, 'book_id', 'book'), (3, 'pages', 'PageColumns')],
}
# Tuple variants use the field name "inner"; all others use named fields.
variants = {
 'BookLocation': BOOK_LOCATION_VARIANTS,
 'BookLifecycleState': {'Present': (1, []), 'Deleted': (2, [(1, 'origin_folder_id', '?str')]), 'Purged': (3, [])},
 'EnrichmentResult': {'Found': (1, [(1, 'toc', '?TocEntries'), (2, 'cover_id', '?str')]), 'NoMatch': (2, [])},
 'AnnotationKind': {'Passage': (1, []), 'Bookmark': (2, [(1, 'name', 'str')])},
 'AnnotationSource': {'User': (1, []), 'EmbeddedPdf': (2, [(1, 'index', 'u32'), (2, 'kind', 'PdfStoredAnnotationKind')])},
 'AnnotationAnchor': {'EpubCfi': (1, [(1, 'cfi', 'EpubCfi')]), 'Pdf': (2, [(1, 'inner', 'PdfAnnotationAnchor')])},
 'LibraryStateEntry': {'DirectoryName': (1, [(1, 'dir_id', 'uuid'), (2, 'name', 'str')]), 'DirectoryParent': (2, [(1, 'dir_id', 'uuid'), (2, 'parent_id', 'uuid')]), 'DirectoryLifecycle': (3, [(1, 'dir_id', 'uuid'), (2, 'value', 'DirectoryLifecycleState')]), 'BookLifecycle': (4, [(1, 'book_id', 'book'), (2, 'value', 'BookLifecycleState')]), 'Placement': (5, [(1, 'dir_id', 'uuid'), (2, 'book_id', 'book'), (3, 'present', 'bool'), (4, 'origin_folder_id', '?str')]), 'ReadingPosition': (6, [(1, 'book_id', 'book'), (2, 'value', 'ReadingPositionState')]), 'Annotation': (7, [(1, 'value', 'Annotation')]), 'BookAdd': (8, [(1, 'book_id', 'book'), (2, 'value', 'BookAddition')]), 'ChapterReadStatus': (9, [(1, 'book_id', 'book'), (2, 'value', 'ChapterReadStatus')]), 'BookContent': (10, [(1, 'book_id', 'book'), (2, 'checksum', 'hash'), (3, 'size_bytes', '?u64'), (4, 'pdf', '?PdfReaderMetadata')])},
}
enums = {
 'DirectoryLifecycleState': {'Present': 0, 'Deleted': 1, 'Purged': 2},
 'AnnotationStyle': {'Highlight': 0, 'Underline': 1, 'Squiggly': 2, 'Strikethrough': 3},
 'PdfStoredAnnotationKind': {'Highlight': 0, 'Underline': 1, 'Squiggly': 2, 'Strikethrough': 3, 'Note': 4},
 'EpubCfiScope': EPUB_CFI_SCOPES,
 'RecurringScope': {'Chapter': 0, 'Book': 1, 'Library': 2},
}
prim={'str':('String','string','Bytes(16384)'), 'text':('String','string','Bytes(4 * 1024 * 1024)'), 'record':('Vec<u8>','bytes','Message(metadata_contract::record_transport::schema)'), 'uuid':('Vec<u8>','bytes','Bytes(16)'), 'book':('Vec<u8>','bytes','Bytes(32)'), 'hash':('Vec<u8>','bytes','Bytes(32)'), 'format':('u32','uint32','Varint(u8::MAX as u64)')}
prim.update(SCALARS)
prim['progress'] = SCALARS['f32']
def snake_case(name):return "".join(("_"+c.lower()) if c.isupper() else c for c in name).lstrip("_")
def domain(t):return {'Tracks':'AudiobookTrackIndex','TocEntries':'Vec<BookTocEntry>','PageColumns':'Vec<PdfPageSize>'}.get(t,t)
def dec(b,e):
 if b=='uuid':return 'DirId::from_slice(&'+e+').map_err(invalid)?'
 if b=='book':return 'BookId::try_from('+e+'.as_slice()).map_err(invalid)?'
 if b=='hash':return 'ContentHash::try_from('+e+'.as_slice()).map_err(invalid)?'
 if b=='format':return 'BookFormat::from_code(i64::from('+e+')).ok_or_else(|| invalid("invalid book format"))?'
 if b=='progress':return 'ReadProgress::new('+e+').map_err(invalid)?'
 if b=='record':return 'metadata_contract::record_transport::decode(&'+e+')?'
 scalar=decode_scalar(b,e,prim,enums)
 if scalar is not None:return scalar
 return '<'+domain(b)+' as Codec>::from_proto('+e+')?'

write_value=value_writer(prim,enums,
 {t:lambda e:e+'.as_bytes()' for t in ('str','text','uuid','book','hash')},
 {'record':lambda tag,e:f'encoder.message({tag}, |encoder| record_transport::encode_fields({e}, encoder))?;',
  'progress':lambda tag,e:f'encoder.float({tag}, ({e}).value())?;'})

out=['//! Generated by scripts/generate-state-contracts.py.', 'use super::*;', 'use prost::Message;']
proto=['// Generated by scripts/generate-state-contracts.py.', 'syntax = "proto3";', 'package bokheim.state;', '']

# Client-owned dimensions: IEEE-754 f32 bits, little-endian.
proto.extend(['message PageColumns {', '  uint32 count = 1;',
 '  bytes widths = 2; // One or count little-endian f32 values.',
 '  bytes heights = 3; // One or count little-endian f32 values.',
 '  reserved 4; // Retired rotation column; dimensions already include rotation.', '}', ''])

def message(name,fields):
 out.extend(rust_message(name,fields,prim,enums,lambda b:b+'Proto','pub(super)'))
 lines=proto_message(name,fields,prim,enums)
 if name=='AudiobookTrack':lines.insert(-2,'  reserved 6; // Retired per-track book identity.')
 if name=='PdfReaderMetadata':lines.insert(-2,'  reserved 4; // Retired document-wide annotation cache.')
 proto.extend(lines)

for name,fields in structs.items():
 message(name,fields)
 encoded=[];decoded=[]
 for tag,f,t in fields:
  expr='(&self.'+f+')'
  if name=='EpubCfi':expr='(&self.as_str())' if f=='value' else '(&self.scope())'
  elif name=='TocEntries':expr='self'
  elif name=='ChapterReadStatus' and f=='active':expr='(self.active_target())'
  encoded.append(write_field(tag,t,expr,write_value))
  decoded.append(f'{f}: '+decode_field(t,'value.'+f,dec,base(t) not in prim and base(t) not in enums))
 construct='Self { '+', '.join(decoded)+' }'
 if name=='EpubCfi':construct='Self::new(value.value, '+dec('EpubCfiScope','value.scope')+')'
 elif name=='TocEntries':construct=decode_field(fields[0][2],'value.items',dec,True)
 elif name=='ChapterReadStatus':construct='Self::from_parts('+decode_field(fields[0][2],'value.completed',dec,True)+', '+decode_field(fields[1][2],'value.active',dec,True)+')'
 out.extend([f'impl Codec for {domain(name)} {{',f'    type Proto = {name}Proto;',"    fn encode_fields(&self, encoder: &mut Encoder<'_>) -> Result<(), WireError> { "+' '.join(encoded)+' Ok(()) }',f'    fn from_proto(value: Self::Proto) -> Result<Self, WireError> {{ Ok({construct}) }}','}'])

for name,cases in variants.items():
 rust, schema = union(name,cases,prim,enums,dec,write_value,'pub(super)',codec=True)
 out.extend(rust)
 proto.extend(schema)
# Address kinds and admission use the same variants as the payload codec.
out.extend(['impl LibraryStateEntry {', '    /// Stable state kind from the stored-state contract.', "    pub fn kind(&self) -> &'static str { match self {"])
for v,(tag,fields) in variants['LibraryStateEntry'].items():
 pattern=f'Self::{v}'+('(..)' if fields and fields[0][1]=='inner' else ' { .. }' if fields else '')
 out.append(f'        {pattern} => "{snake_case(v)}",')
out.extend(['    } }', '    pub(crate) fn is_known_kind(kind: &str) -> bool { matches!(kind, '+ ' | '.join('"'+snake_case(v)+'"' for v in variants['LibraryStateEntry']) +') }', '}'])
Path('client/library-backend/crates/library-replica/src/storage/generated.rs').write_text('\n'.join(out)+'\n')
Path('client/library-backend/crates/library-replica/src/storage/state.proto').write_text('\n'.join(proto)+'\n')
subprocess.run(['rustfmt','--edition','2024','--config','skip_children=true','client/library-backend/crates/library-replica/src/storage/generated.rs'],check=True)
