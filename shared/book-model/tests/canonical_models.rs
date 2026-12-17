use book_model::{Annotation, AnnotationAnchor, AnnotationStyle, BookDetails, BookId, BookRecord, PdfAnnotationAnchor, NormalizedRect};

#[test]
fn reader_annotation_colors_preserve_opaque_values_and_reject_invalid_components() {
    use book_model::parse_annotation_color;
    for (source, expected) in [("cyan", 0x00ffff), ("fuchsia", 0xff00ff), ("#1a2", 0x11aa22), ("#123abc", 0x123abc), ("rgb(1, 2, 3)", 0x010203), ("rgba(1,2,3,1)", 0x010203)] {
        assert_eq!(parse_annotation_color(source).unwrap(), Some(expected));
    }
    for source in ["#xyzxyz", "rgb(256,0,0)", "rgb(-1,0,0)"] {
        assert!(parse_annotation_color(source).is_err(), "{source}");
    }
    for source in ["#1234567", "rgba(1,2,3,0.5)", "unknown"] {
        assert_eq!(parse_annotation_color(source).unwrap(), None, "{source}");
    }
}

#[test]
fn annotations_round_trip_their_binary_form() {
    for anchor in [
        AnnotationAnchor::epub_cfi("epubcfi(/6/2)"),
        AnnotationAnchor::epub_publication_cfi("epubcfi(/8[spine]/6[item]!/4/2/1:3)"),
        AnnotationAnchor::Pdf(PdfAnnotationAnchor::new(3, vec![NormalizedRect::new(0.1, 0.2, 0.3, 0.4)])),
        AnnotationAnchor::Pdf(PdfAnnotationAnchor::new(4, vec![])),
    ] {
        let annotation = Annotation {
            kind: book_model::AnnotationKind::Passage,
            source: book_model::AnnotationSource::User,
            recurrence: None,
            id: "note-1".into(),
            book_id: BookId::from_bytes([0xaa; 32]),
            anchor,
            exact_text: "Text".into(),
            style: AnnotationStyle::Underline,
            color: 0xffffff,
            note: "note".into(),
            created_at: 7,
            toc_ordinal: Some(5),
            progress: Some(book_model::ReadProgress::new(42.5).unwrap()),
            modified_at: 9,
            deleted: false,
        };
        let encoded = wire::encode(&annotation).unwrap();
        assert!(encoded.starts_with(&wire::encode(&()).unwrap()));
        assert_eq!(wire::decode::<Annotation>(&encoded, wire::MAX_DECODED_REQUEST_BYTES).unwrap(), annotation);
        let mut trailing = encoded;
        trailing.push(0);
        assert!(wire::decode::<Annotation>(&trailing, wire::MAX_DECODED_REQUEST_BYTES).is_err());
    }
    assert!(wire::decode::<Annotation>(include_bytes!("fixtures/annotation_epub_detail.json"), wire::MAX_DECODED_REQUEST_BYTES).is_err());
}

#[test]
fn book_publishers_are_plain_names_in_json() {
    let mut record = BookRecord { metadata: BookDetails::default(), description: String::new() };
    record.book.publishers = vec!["Oxford University Press".into(), "Éditions Gallimard".into()];
    let json = serde_json::to_value(&record).unwrap();
    assert_eq!(json["book"]["publishers"], serde_json::json!(["Oxford University Press", "Éditions Gallimard"]));
    assert_eq!(serde_json::from_value::<BookRecord>(json).unwrap(), record);
}

#[test]
fn book_year_is_an_optional_integer_in_json() {
    for year in [Some(2004), None] {
        let mut record = BookRecord { metadata: BookDetails::default(), description: String::new() };
        record.book.year = year;
        let json = serde_json::to_value(&record).unwrap();
        assert_eq!(json["book"]["year"], serde_json::json!(year));
        assert!(json["book"].get("dates").is_none());
        assert_eq!(serde_json::from_value::<BookRecord>(json).unwrap(), record);
    }
}

#[test]
fn recurring_scopes_keep_creation_anchors_and_round_trip_storage_and_sync() {
    use book_model::RecurringScope;
    let original = AnnotationAnchor::epub_publication_cfi("epubcfi(/8/4!/4/2,/1:0,/1:9)");
    let mut annotation = Annotation {
        kind: book_model::AnnotationKind::Passage,
        source: book_model::AnnotationSource::User,
        recurrence: None,
        id: "recurring-name".into(),
        book_id: BookId::from_bytes([3; 32]),
        anchor: original.clone(),
        exact_text: "Elizabeth".into(),
        style: AnnotationStyle::Underline,
        color: 0xabcdef,
        note: "A shared character note".into(),
        created_at: 1,
        toc_ordinal: Some(7),
        progress: Some(book_model::ReadProgress::new(24.0).unwrap()),
        modified_at: 2,
        deleted: false,
    };
    for scope in [RecurringScope::Chapter, RecurringScope::Book, RecurringScope::Library] {
        annotation.recurrence = Some(book_model::AnnotationRecurrence::new(scope));
        annotation.validate().unwrap();
        assert_eq!(&annotation.anchor, &original);
        assert_eq!(annotation.anchor.epub_cfi_value(), original.epub_cfi_value());
        assert!(annotation.anchor.is_epub_publication_cfi());
        assert_eq!(wire::decode::<Annotation>(&wire::encode(&annotation).unwrap(), wire::MAX_DECODED_REQUEST_BYTES).unwrap(), annotation);
        assert_eq!(AnnotationAnchor::from_open_target(&annotation.anchor.open_target().unwrap()).unwrap(), original);
        assert_eq!(annotation.toc_ordinal, Some(7));
    }
    annotation.recurrence = None;
    assert_eq!(annotation.anchor, original);
}
