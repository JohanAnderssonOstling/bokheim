//! Adding a book downloaded over the network: a public-domain catalog book,
//! checked against the catalog's hash and with the catalog's record as its
//! enrichment answer, an external catalog audiobook from its source, or a
//! book from a website, enriched like any import.

use crate::library::requests::SyncBatch;
use crate::placement::stage_import;
use crate::LibraryError;
use content_address::BookId;
use library_database::catalog::CatalogBook;
use library_model::{CardKey, DirId};

use crate::ingestion::LibraryResources;

impl LibraryResources {
    /// Use the selected catalog artwork for every explicitly imported entry.
    /// Fetch or decode failure preserves existing artwork; publication errors
    /// are still reported.
    async fn refresh_catalog_cover(&self, hash: BookId, entry: CardKey) -> Result<bool, LibraryError> {
        let thumbnail = match async {
            let Some(bytes) = library_catalog::fresh_catalog_cover(entry).await? else { return Ok(None) };
            crate::executor::run_blocking(move || {
                let mut reader = image::ImageReader::with_format(std::io::Cursor::new(&bytes), image::ImageFormat::Jpeg);
                let mut limits = image::Limits::default();
                limits.max_alloc = Some(sync_common::MAX_THUMBNAIL_BYTES);
                reader.limits(limits);
                reader.decode().map_err(|error| LibraryError::from(error.to_string()))?;
                Ok::<_, LibraryError>(Some(bytes))
            })
            .await?
        }
        .await
        {
            Ok(Some(thumbnail)) => thumbnail,
            Ok(None) => return Ok(false),
            Err(error) => {
                log::warn!("catalog cover for {hash} unavailable; keeping the existing cover: {error}");
                return Ok(false);
            }
        };
        self.storage.write_thumbnail(&hash, thumbnail, true).await?;
        let requests = self.requests.clone();
        self.database
            .run(move |database| {
                database.complete_thumbnail_work(&hash, true)?;
                requests.request(SyncBatch::books([]));
                Ok(true)
            })
            .await
    }

    pub async fn import_catalog_download(&self, parent_id: DirId, book: CatalogBook, bytes: Vec<u8>) -> Result<BookId, LibraryError> {
        self.import_catalog_reader(parent_id, book, Box::new(std::io::Cursor::new(bytes))).await
    }

    pub async fn import_catalog_reader(&self, parent_id: DirId, book: CatalogBook, reader: Box<dyn std::io::Read + Send>) -> Result<BookId, LibraryError> {
        let entry = book.key;
        let extension = book.format().canonical_extension();
        let name = if book.author.is_empty() { book.title } else { format!("{} - {}", book.author, book.title) };
        let file_name = format!("{}.{extension}", name.replace(['/', '\\', ':'], " ").trim());
        let import = self.validate_import(&parent_id, &file_name).await?;
        let staged = stage_import(&self.storage, &self.database, parent_id, &import.file_name, reader).await?;
        let imported = self.finish_import(import, staged, Some(book.record), None).await?.book_id;
        self.refresh_catalog_cover(imported, entry).await?;
        Ok(imported)
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::database::LibraryDatabase;
    use book_model::{BookDetails, BookFormat, BookRecord};
    use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
    use library_database::catalog::import_record;
    use library_database::BookRegistration;
    use library_files::AssetStore;
    use library_model::{PublishedStagedBook, ROOT_DIR_ID};
    use library_services::events::LibraryEvents;
    use rusqlite::Connection;
    use std::{
        fs,
        io::{Cursor, Read, Write},
        net::TcpListener,
        sync::Arc,
        thread,
    };

    fn picture(color: [u8; 3]) -> Vec<u8> {
        let mut output = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(RgbImage::from_pixel(40, 60, Rgb(color))).write_to(&mut output, ImageFormat::Jpeg).unwrap();
        output.into_inner()
    }

    #[tokio::test]
    async fn catalog_answers_follow_file_hashes_and_selected_audio_covers_preserve_files() {
        let root = tempfile::tempdir().unwrap();
        let database = LibraryDatabase::open(":memory:").await.unwrap();
        database.run(move |database| database.initialize_library()).await.unwrap();
        let hash = BookId::from_bytes([0xaa; 32]);
        let key = CardKey([8; 32]);
        let record = BookRecord { metadata: BookDetails { title: "Audio book".into(), ..Default::default() }, description: String::new() };
        let owned_import = BookRegistration {
            source_identity: None,
            content: library_model::ObservedBookContent::File(content_address::ContentHash::try_from(hash.as_bytes()).unwrap()),
            parent_id: ROOT_DIR_ID,
            format: BookFormat::Mp3Folder,
            book_id: hash,
            size_bytes: 10,
            metadata: Some(library_database::prepare_book_addition(&hash, BookFormat::Mp3Folder, book_inspection::InspectedBook { metadata: record.clone(), pdf: None, audiobook: None, toc: Vec::new() }).unwrap()),
            published: PublishedStagedBook { physical_size_bytes: None, name: "Story".into(), relative_path: "/Story".into(), published: false, fingerprint: None },
        };
        database.run(move |database| database.register_book(owned_import, false, None)).await.unwrap();
        let cpu = Arc::new(cpu_host::NativeHost);
        let epub_path = std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/crates/book-inspection/tests/fixtures/back-matter-evidence.epub"));
        let verified = filesystem_scanner::ingestion::verify_file(epub_path.clone(), "fixture.epub".into(), None).await.unwrap();
        let observation = verified.observation;
        let plan = database.query(move |database| database.plan_book_inspections(&[observation])).await.unwrap().remove(0);
        let epub_hash = plan.book_id;
        let inspected = verified.inspect(&*cpu, plan).await.unwrap().unwrap();
        let epub_bytes = std::fs::read(epub_path).unwrap();
        let catalog = Connection::open_in_memory().unwrap();
        catalog.execute_batch(metadata_contract::catalog::SCHEMA).unwrap();
        catalog.execute("INSERT INTO snapshot VALUES(1,?1,1)", [library_database::catalog::FORMAT_VERSION]).unwrap();
        catalog
            .execute_batch(
                "INSERT INTO taxonomy_requirement VALUES(1,1);
                 INSERT INTO source VALUES(1,'example.org');
                 INSERT INTO description VALUES(1,''),(2,'Reviewed catalog description');",
            )
            .unwrap();
        catalog.execute("INSERT INTO book(row_id,content_hash,external,title,description_id,source_id,entry_url,format) VALUES(1,?1,1,'Audio book',1,1,'https://example.org/book',16)", [&key.0[..]]).unwrap();
        catalog.execute("INSERT INTO book(row_id,content_hash,external,title,description_id,source_id,format) VALUES(2,?1,0,'Curated fixture',2,1,1)", [epub_hash.as_bytes()]).unwrap();
        catalog.execute_batch("INSERT INTO book_source VALUES(1,1),(2,1); INSERT INTO book_concept VALUES(2,4107);").unwrap();
        // Format 16 stores each book's metadata, including its curated subject.
        for (row, title) in [(1, "Audio book"), (2, "Curated fixture")] {
            let subjects = if row == 2 { vec![book_model::BookSubject::new(None, "Subject", "catalog:concept", Some("unified".into()), Some("concept:4107".into())).unwrap()] } else { Vec::new() };
            let details = book_model::BookDetails { title: title.into(), subtitle: None, contributors: Vec::new(), book: book_model::BookMetadata { subjects, ..Default::default() } };
            catalog.execute("INSERT INTO book_metadata VALUES(?1,?2)", rusqlite::params![row, metadata_contract::record_transport::encode_details_bytes(&details).unwrap()]).unwrap();
        }
        library_database::catalog::activate(catalog.serialize("main").unwrap().to_vec()).unwrap();

        let assets = AssetStore::open(root.path().to_str().unwrap(), &root.path().join(".bokheim/private-assets"), None).unwrap();
        let old = cpu_contract::cover(&*cpu, picture([240, 20, 20])).await.unwrap();
        assets.write_thumbnail(&hash, old.clone(), true).await.unwrap();
        database.run(move |database| database.complete_thumbnail_work(&hash, true)).await.unwrap();
        let story = root.path().join("Story");
        std::fs::create_dir(&story).unwrap();
        std::fs::write(story.join("01.mp3"), b"original audio and tags").unwrap();

        let events = LibraryEvents::new();
        let mut importer = crate::ingestion::reader_import::test_importer(root.path()).await;
        importer.database = database.clone();
        importer.storage = assets.clone();
        importer.events = events.clone();
        importer.cpu = cpu.clone();
        // A renamed copy uses the catalog only when its actual bytes match.
        let import_source = tempfile::NamedTempFile::new().unwrap();
        fs::write(import_source.path(), epub_bytes.clone()).unwrap();
        let added = importer.import_stored_book(ROOT_DIR_ID, "renamed.epub".into(), import_source.path().to_owned()).await.unwrap().book_id;
        assert_eq!(database.run(move |database| database.book_for_local_content(epub_hash.to_hex().parse().unwrap())).await.unwrap(), Some(added));
        let answer = database.run(move |database| database.local_book_metadata(added).map(|metadata| metadata.state.addition.record)).await.unwrap();
        assert_eq!(answer.metadata.title, inspected.metadata.metadata.title);
        assert_eq!(answer.book.subjects[0].source(), "catalog:concept");
        assert_eq!(answer.book.subjects[0].code(), Some("concept:4107"));
        assert_eq!(answer.book.subjects[0].authority(), Some("unified"));
        assert!(database
            .run({
                let after = None;
                move |database| database.enrichment_candidates(i64::MAX, after.as_ref(), Some(&[added]))
            })
            .await
            .unwrap()
            .0
            .is_empty());
        assert!(import_record(epub_hash.to_hex().parse().unwrap(), BookFormat::Pdf).unwrap().is_none());
        assert!(import_record(content_address::ContentHash::from_bytes(key.0), BookFormat::Mp3Folder).unwrap().is_none());
        // A valid EPUB with different bytes and the same embedded metadata must
        // still use ordinary enrichment rather than a title/author match.
        let mut different = epub_bytes.clone();
        let end = different.len();
        assert_eq!(&different[end - 22..end - 18], b"PK\x05\x06");
        let comment = b"different edition";
        different[end - 2..].copy_from_slice(&(comment.len() as u16).to_le_bytes());
        different.extend_from_slice(comment);
        let import_source = tempfile::NamedTempFile::new().unwrap();
        fs::write(import_source.path(), different).unwrap();
        let other = importer.import_stored_book(ROOT_DIR_ID, "different.epub".into(), import_source.path().to_owned()).await.unwrap().book_id;
        assert_ne!(other, added);
        assert_eq!(
            database
                .run({
                    let after = None;
                    move |database| database.enrichment_candidates(i64::MAX, after.as_ref(), Some(&[other]))
                })
                .await
                .unwrap()
                .0
                .len(),
            1
        );
        assert_eq!(std::fs::read(root.path().join("renamed.epub")).unwrap(), epub_bytes);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        std::env::set_var("BOKHEIM_CATALOG_ORIGIN", format!("http://{}", listener.local_addr().unwrap()));
        let chosen = picture([20, 20, 240]);
        let server = thread::spawn(move || {
            for chosen in [chosen, b"invalid image".to_vec()] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0; 4096];
                let size = stream.read(&mut request).unwrap();
                assert!(String::from_utf8_lossy(&request[..size]).starts_with(&format!("GET /covers/{key}.jpg ")));
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", chosen.len()).unwrap();
                stream.write_all(&chosen).unwrap();
            }
        });
        assert!(importer.refresh_catalog_cover(hash, key).await.unwrap());
        let master = assets.read_thumbnail(&hash).await.unwrap().unwrap();
        assert_ne!(master, old);
        assert!(!importer.refresh_catalog_cover(hash, key).await.unwrap());
        server.join().unwrap();
        assert_eq!(assets.read_thumbnail(&hash).await.unwrap().unwrap(), master);
        let decoded = image::load_from_memory(&master).unwrap().to_rgb8();
        assert!(decoded.get_pixel(0, 0)[2] > 200);
        assert!(assets.thumbnail_exists(&hash).await.unwrap());
        assert_eq!(database.run(move |database| database.thumbnail_work_state(&hash)).await.unwrap().as_deref(), Some("ready"));
        assert_eq!(std::fs::read(story.join("01.mp3")).unwrap(), b"original audio and tags");
        assert!(!story.join("cover.jpg").exists());
    }
}
