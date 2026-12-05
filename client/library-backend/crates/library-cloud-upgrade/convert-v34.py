#!/usr/bin/env python3
"""Convert an exported storage-34 cloud snapshot; never connects to a database.

Run the sibling Rust executable on the output before applying any rows. Original
payloads must be archived, including retired PDF caches and page scroll offsets.
Requires protoc and Python protobuf; schemas come from this checkout.
"""
import argparse
import json
from pathlib import Path
import re
import subprocess
import tempfile

from google.protobuf import descriptor_pb2, descriptor_pool, message_factory


def load_schema(path, destination):
    subprocess.run(['protoc', f'--proto_path={path.parent}',
                    f'--descriptor_set_out={destination}', str(path)], check=True)
    files = descriptor_pb2.FileDescriptorSet.FromString(destination.read_bytes())
    pool = descriptor_pool.DescriptorPool()
    for file in files.file:
        pool.Add(file)
    return pool


def message(pool, name):
    return message_factory.GetMessageClass(pool.FindMessageTypeByName('bokheim.state.' + name))()


def book_id(value):
    if len(value) == 33 and value[0] == 3:
        value = value[1:]
    if len(value) != 32:
        raise ValueError('Only current IDs and tagged initial-content IDs are supported')
    return value


def varint(value):
    result = bytearray()
    while value > 127:
        result.append((value & 127) | 128)
        value >>= 7
    result.append(value)
    return bytes(result)


def envelope(data):
    # Storage envelopes have precisely a version and a length-delimited payload.
    def integer(offset):
        value = shift = 0
        while offset < len(data) and shift < 64:
            byte = data[offset]
            offset += 1
            value |= (byte & 127) << shift
            if byte < 128:
                return value, offset
            shift += 7
        raise ValueError('Invalid envelope varint')
    if not data or data[0] != 8:
        raise ValueError('Missing storage envelope version')
    version, offset = integer(1)
    if offset >= len(data) or data[offset] != 18:
        raise ValueError('Missing storage envelope payload')
    length, offset = integer(offset + 1)
    if offset + length != len(data):
        raise ValueError('Invalid storage envelope length')
    return version, data[offset:]


def cfi(value, output):
    prefix = 'epub-location-v2:'
    output.scope = int(value.startswith(prefix))
    output.value = value.removeprefix(prefix)


def location(value, output):
    if value.startswith(('epubcfi(', 'epub-location-v2:epubcfi(')):
        cfi(value, output.epub.inner)
    elif match := re.fullmatch(r'(pdfpage|cbzpage)\((\d+)(?:,[0-9.eE+\-]+)?\)', value):
        output.page.inner = int(match[2])
        output.page.SetInParent()
    elif match := re.fullmatch(r'audiopos\((\d+)\)', value):
        output.audiobook.inner = int(match[1])
        output.audiobook.SetInParent()
    else:
        output.document.inner = value
        output.document.SetInParent()


def annotation(source, output, owner):
    anchor = source.anchor
    recurrence = None
    while anchor.WhichOneof('kind') in ('recurring', 'recurring_aliases'):
        if recurrence is not None:
            raise ValueError('Nested annotation recurrences require manual review')
        wrapper = getattr(anchor, anchor.WhichOneof('kind'))
        recurrence = wrapper
        anchor = wrapper.origin
    for field, value in source.ListFields():
        if field.name != 'anchor':
            copy_field(field, value, output, owner)
    convert(anchor, output.anchor, owner)
    if recurrence is not None:
        output.recurrence.scope = recurrence.scope
        if 'aliases' in recurrence.DESCRIPTOR.fields_by_name:
            output.recurrence.aliases.extend(recurrence.aliases)
    output.kind.passage.SetInParent()
    output.source.user.SetInParent()


def copy_field(field, value, output, owner):
    name = field.name
    destination = output.DESCRIPTOR.fields_by_name.get(name)
    if destination is None:
        # These are regenerable caches; authoritative annotations stay separate.
        retired = {('PageColumns', 'rotations'), ('AudiobookTrack', 'archive_hash'),
                   ('PdfReaderMetadata', 'annotations'), ('PdfAnnotationAnchor', 'fallback_cfi')}
        if (output.DESCRIPTOR.name, name) not in retired:
            raise ValueError(f'Unsupported retired field {output.DESCRIPTOR.name}.{name}')
        if name == 'rotations' and any(value):
            raise ValueError('Nonzero legacy PDF rotation requires manual review')
        if name == 'archive_hash' and value and book_id(value) != owner:
            raise ValueError('Audiobook archive identity differs from its book')
        return
    target = getattr(output, name)
    if destination.message_type:
        values = value if field.is_repeated else [value]
        for item in values:
            child = target.add() if destination.is_repeated else target
            if field.type == field.TYPE_STRING:
                if child.DESCRIPTOR.name == 'BookLocation':
                    location(item, child)
                elif child.DESCRIPTOR.name == 'EpubCfi':
                    cfi(item, child)
                else:
                    raise ValueError(f'Unsupported string conversion: {name}')
            else:
                convert(item, child, owner)
            child.SetInParent()
    else:
        if name == 'book_id':
            value = book_id(bytes.fromhex(value) if isinstance(value, str) else value)
        if destination.is_repeated:
            target.extend(value)
        else:
            setattr(output, name, value)


def convert(source, output, owner):
    if source.DESCRIPTOR.name == 'Annotation':
        annotation(source, output, owner)
        return
    for field, value in source.ListFields():
        copy_field(field, value, output, owner)
    if output.DESCRIPTOR.name == 'PdfReaderMetadata':
        if source.version != 1:
            raise ValueError('Expected legacy PDF metadata version 1')
        output.version = 2
    if output.DESCRIPTOR.name == 'Tracks':
        output.book_id = owner


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('input', type=Path)
    parser.add_argument('output', type=Path)
    args = parser.parse_args()
    if args.output.exists():
        raise ValueError('Output already exists')
    here = Path(__file__).resolve().parent
    root = here.parents[3]
    generated = root / 'target' / 'cloud-state-upgrade'
    generated.mkdir(parents=True, exist_ok=True)
    old = load_schema(here / 'state-v34.proto', generated / 'v34.pb')
    current = load_schema(here.parent / 'library-replica/src/storage/state.proto', generated / 'current.pb')
    count = 0
    with tempfile.NamedTemporaryFile(mode='w', dir=args.output.parent, delete=False) as destination:
        temporary = Path(destination.name)
        try:
            with args.input.open() as source:
                for line in source:
                    row = json.loads(line)
                    version, payload = envelope(bytes.fromhex(row['value']))
                    if version == 34:
                        legacy = message(old, 'LibraryStateEntry')
                        legacy.ParseFromString(payload)
                        value = message(current, 'LibraryStateEntry')
                        owner = book_id(bytes.fromhex(row['content_hash'])) if row['content_hash'] else None
                        convert(legacy, value, owner)
                        body = value.SerializeToString()
                        row['value'] = (b'\x08\x2a\x12' + varint(len(body)) + body).hex()
                        if owner:
                            row['content_hash'] = owner.hex()
                        if row['kind'] not in ('annotation', 'directory_name', 'directory_parent', 'directory_lifecycle'):
                            row['entity_key'] = book_id(bytes.fromhex(row['entity_key'])).hex()
                    elif version != 42:
                        raise ValueError(f'Unsupported storage version {version}')
                    destination.write(json.dumps(row, separators=(',', ':')) + '\n')
                    count += 1
            destination.flush()
        except BaseException:
            temporary.unlink()
            raise
    temporary.rename(args.output)
    print(f'Converted {count} records; run the Rust validator before applying')


if __name__ == '__main__':
    main()
