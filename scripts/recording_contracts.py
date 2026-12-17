"""Recording message definitions shared by HTTP and stored-state generators."""


def recording_contracts(layout):
    # These formats were deployed independently. Keep their chapter tags and
    # collection limits intact while sharing all domain field definitions.
    chapter_tags, chapter_limit = {
        'metadata': ((3, 1, 2), 32768),
        'state': ((1, 2, 3), 32767),
    }[layout]
    chapter_fields = [('title', 'str'), ('start_ms', 'u64'), ('end_ms', 'u64')]
    return {
        'AudiobookChapter': sorted((tag, name, kind) for tag, (name, kind) in zip(chapter_tags, chapter_fields)),
        'RecordingEvidence': [
            (1, 'album', '?str'), (2, 'subtitle', '?str'), (3, 'narrators', '*str:4096'),
            (4, 'asins', '*str:4096'), (5, 'isbns', '*str:4096'), (6, 'publishers', '*str:4096'),
            (7, 'date', '?str'), (8, 'recording_release_date', '?str'), (9, 'recording_release_year', '?i32'),
        ],
        'LookupRequest': [
            (1, 'title', 'str'), (2, 'authors', '*str:4096'), (3, 'duration_ms', 'u64'),
            (4, 'recording', 'RecordingEvidence'), (5, 'chapters', f'*AudiobookChapter:{chapter_limit}'),
        ],
    }
