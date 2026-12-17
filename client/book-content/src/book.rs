//! Parsed containers and renderer-independent reading preparation.

use crate::epub::{EpubProvider, EpubSession};
use crate::fb2::{Fb2Container, Fb2Resources};
use crate::mobi::{MobiContainer, MobiResources};
use crate::resource_path::local_resource_uri;
use crate::resources::PreparedResources;
use crate::source::{ReaderFactory, Source};
use crate::{BookReader, BookToc, BookTocEntry, DeclaredMetadata, DocumentInspection};
use futures_lite::future::block_on;
use futures_util::future::BoxFuture;
use std::future::Future;
use std::io::{self, Read, Seek};
use std::sync::Arc;
use tokio::sync::OnceCell;

mod cache;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BookFormat {
    Epub,
    Mobi,
    Fb2,
}

enum Container {
    Epub(EpubSession),
    Mobi(MobiContainer),
    Fb2(Fb2Container),
}

/// Opening parses container headers or bounded FB2 XML. Text preparation is a
/// separate, consuming step, so scans and covers never decode MOBI text.
pub struct Book {
    container: Container,
}

impl Book {
    pub fn open<F, R>(format: BookFormat, factory: F) -> impl Future<Output = io::Result<Self>>
    where
        F: Fn() -> R + Send + Sync + 'static,
        R: BookReader + 'static,
    {
        Self::open_source(format, move || Source::reopenable(ReaderFactory::new(factory)))
    }

    async fn open_source(format: BookFormat, source: impl FnOnce() -> Source) -> io::Result<Self> {
        let source = source();
        let container = match format {
            BookFormat::Epub => Container::Epub(EpubSession::open(source).await?),
            BookFormat::Mobi => Container::Mobi(MobiContainer::open(source).await?),
            BookFormat::Fb2 => Container::Fb2(Fb2Container::open(source).await?),
        };
        Ok(Self { container })
    }

    pub fn open_reader<R: Read + Seek + Send + 'static>(format: BookFormat, reader: R) -> io::Result<Self> {
        block_on(Self::open_source(format, move || Source::from_reader(reader)))
    }

    pub fn publication_identifier(&self) -> Option<String> {
        match &self.container {
            Container::Epub(epub) => epub.package.publication_identifier(),
            _ => None,
        }
    }

    /// Resolve annotation chapters from package data, reading TOC anchors only
    /// in documents containing these CFIs rather than preparing the whole book.
    pub fn toc_for_cfis(&mut self, toc: &[BookTocEntry], cfis: &[&str]) -> io::Result<BookToc> {
        let Container::Epub(epub) = &mut self.container else {
            return Err(io::Error::other("annotation TOC lookup requires an EPUB"));
        };
        let documents = epub.package.document_uris()?;
        let bases = epub.package.cfi_bases(&documents);
        Ok(BookToc::from_documents(&documents, bases, toc, Some(cfis), |uri| {
            let xml = epub.package.resource_media_type(uri) == Some("application/xhtml+xml") || uri.to_ascii_lowercase().ends_with(".xhtml");
            let bytes = block_on(epub.read_bytes_bounded_async(uri, crate::resources::MAX_BINARY_RESOURCE_BYTES)).ok()?;
            Some((bytes, xml))
        }))
    }

    pub fn metadata(&mut self) -> io::Result<DeclaredMetadata> {
        match &mut self.container {
            Container::Epub(epub) => epub.metadata(),
            Container::Mobi(mobi) => Ok(mobi.metadata()),
            Container::Fb2(fb2) => Ok(fb2.metadata()),
        }
    }

    pub fn toc(&mut self) -> io::Result<Option<Vec<BookTocEntry>>> {
        match &mut self.container {
            Container::Epub(epub) => block_on(epub.toc()),
            Container::Mobi(mobi) => block_on(mobi.toc()),
            Container::Fb2(fb2) => fb2.toc().map(Some),
        }
    }

    /// Package-declared cover art, or MOBI's thumbnail and cover records.
    pub fn preferred_cover_resources(&mut self) -> io::Result<Vec<String>> {
        match &mut self.container {
            Container::Epub(epub) => Ok(epub.declared_cover_image_path()?.into_iter().collect()),
            Container::Mobi(mobi) => Ok(mobi.preferred_covers()),
            Container::Fb2(fb2) => Ok(fb2.covers()),
        }
    }

    /// Compute fallbacks only when declared artwork was unusable. EPUB may
    /// inspect spine markup; MOBI only walks the record directory.
    pub fn fallback_cover_resources(&mut self) -> io::Result<Vec<String>> {
        match &mut self.container {
            Container::Epub(epub) => epub.image_paths_in_reading_order(),
            Container::Mobi(mobi) => Ok(mobi.image_resources()),
            Container::Fb2(fb2) => Ok(fb2.images()),
        }
    }

    pub async fn read_resource(&mut self, uri: &str, limit: u64) -> io::Result<Vec<u8>> {
        let uri = local_resource_uri("", uri)?;
        match &mut self.container {
            Container::Epub(epub) => epub.read_bytes_bounded_async(&uri, limit).await,
            Container::Mobi(mobi) => mobi.read_resource(&uri, limit).await,
            Container::Fb2(fb2) => fb2.read_resource(&uri, limit),
        }
    }

    pub fn read_resource_sync(&mut self, uri: &str, limit: u64) -> io::Result<Vec<u8>> {
        block_on(self.read_resource(uri, limit))
    }

    /// Inspect logical HTML documents from either format. EPUB keeps archive
    /// reads lazy; MOBI decodes and maps its text into virtual documents.
    pub fn inspect_documents(&mut self) -> io::Result<DocumentInspection<'_>> {
        block_on(async {
            match &mut self.container {
                Container::Epub(epub) => {
                    let documents = epub.package.document_uris()?;
                    let toc = epub.toc().await?.unwrap_or_default();
                    Ok(DocumentInspection::from_epub(epub, documents, toc))
                }
                Container::Mobi(mobi) => Ok(DocumentInspection::from_prepared(mobi.prepare_text().await?)),
                Container::Fb2(fb2) => Ok(DocumentInspection::from_prepared(fb2.prepare_text()?)),
            }
        })
    }

    pub async fn prepare_reading(self) -> io::Result<ReadingBook> {
        let (epub, toc, navigation_complete) = match self.container {
            Container::Mobi(mobi) => return mobi.prepare_reading().await,
            Container::Fb2(fb2) => return fb2.prepare_reading(),
            Container::Epub(mut epub) => {
                let toc = epub.toc().await?.unwrap_or_default();
                let navigation_complete = epub.navigation_complete();
                (Arc::new(epub.into_provider().await?), toc, navigation_complete)
            }
        };
        let mut documents = epub.package.document_uris()?;
        if documents.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "EPUB contains no readable documents"));
        }
        let (bytes, cache_complete) = epub.prepare_text_resources_async(&documents).await?;
        documents.retain(|uri| bytes.get(uri).is_some_and(|bytes| !bytes.is_empty()));
        if documents.is_empty() {
            documents = epub.package.fallback_documents().into_iter().filter(|uri| bytes.get(uri).is_some_and(|bytes| !bytes.is_empty())).collect();
        }
        if documents.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "EPUB contains no readable documents"));
        }
        let weights = documents.iter().map(|uri| bytes[uri].len().max(1) as u64).collect();
        let types = epub.package.resource_media_types(&bytes);
        let mut text = PreparedText::new(PreparedResources::new(bytes, Some(types), documents), weights, toc);
        text.cache_complete = cache_complete && navigation_complete;
        Ok(text.into_reading(ResourceSource::Epub(epub)))
    }

    /// Retain container metadata for independent lazy resource reads without
    /// preparing text that has already been restored from a disk cache.
    async fn into_resource_source(self) -> io::Result<ResourceSource> {
        let source = match self.container {
            Container::Epub(epub) => ResourceSource::Epub(Arc::new(epub.into_provider().await?)),
            Container::Mobi(mobi) => ResourceSource::Mobi(Arc::new(mobi.into_resources().await?)),
            Container::Fb2(fb2) => ResourceSource::Fb2(fb2.into_resources()),
        };
        Ok(source)
    }

}

/// Complete text and publication metadata, independent of container access.
pub struct PreparedText {
    pub resources: PreparedResources,
    pub document_weights: Vec<u64>,
    pub toc: Vec<BookTocEntry>,
    cfi_bases: Option<Vec<Option<String>>>,
    languages: Vec<String>,
    cache_complete: bool,
}

impl PreparedText {
    pub(crate) fn prevent_caching(&mut self) {
        self.cache_complete = false;
    }

    pub(crate) fn new(resources: PreparedResources, document_weights: Vec<u64>, toc: Vec<BookTocEntry>) -> Self {
        Self { resources, document_weights, toc, cfi_bases: None, languages: Vec::new(), cache_complete: true }
    }

    pub(crate) fn into_reading(mut self, source: ResourceSource) -> ReadingBook {
        self.languages = match &source {
            ResourceSource::Epub(epub) => {
                self.cfi_bases = epub.package.cfi_bases(self.resources.documents());
                epub.languages()
            }
            ResourceSource::Mobi(mobi) => mobi.languages(),
            ResourceSource::Fb2(fb2) => fb2.languages(),
        };
        self.with_resources(BookResources(ResourceAccess::Ready(source)))
    }

    pub fn with_resources(self, resources: BookResources) -> ReadingBook {
        ReadingBook { text: self, resources }
    }
}

/// Container metadata for independent, on-demand binary reads.
#[derive(Clone)]
pub(crate) enum ResourceSource {
    Epub(Arc<EpubProvider>),
    Mobi(Arc<MobiResources>),
    Fb2(Arc<Fb2Resources>),
}

#[derive(Clone)]
enum ResourceAccess {
    Ready(ResourceSource),
    Deferred(Arc<DeferredResources>),
}

struct DeferredResources {
    open: Box<dyn Fn() -> BoxFuture<'static, io::Result<Book>> + Send + Sync>,
    opened: OnceCell<ResourceSource>,
}

/// Owns resource access for one opened book, including deferred initialization.
#[derive(Clone)]
pub struct BookResources(ResourceAccess);

impl BookResources {
    pub fn deferred<F: Future<Output = io::Result<Book>> + Send + 'static>(open: impl Fn() -> F + Send + Sync + 'static) -> Self {
        Self(ResourceAccess::Deferred(Arc::new(DeferredResources { open: Box::new(move || Box::pin(open())), opened: OnceCell::new() })))
    }

    pub fn read_resource(&self, uri: String) -> impl Future<Output = io::Result<Vec<u8>>> + Send + 'static {
        let access = self.0.clone();
        async move {
            let uri = local_resource_uri("", &uri)?;
            let source = match access {
                ResourceAccess::Ready(source) => source,
                ResourceAccess::Deferred(deferred) => deferred.opened.get_or_try_init(|| async { (deferred.open)().await?.into_resource_source().await }).await?.clone(),
            };
            match source {
                ResourceSource::Epub(epub) => epub.read_bytes_async(&uri).await,
                ResourceSource::Mobi(mobi) => mobi.read_bytes(&uri).await,
                ResourceSource::Fb2(fb2) => fb2.read_bytes(&uri, crate::resources::MAX_BINARY_RESOURCE_BYTES),
            }
        }
    }
}

/// Immutable documents and CSS for synchronous consumers, with asynchronous
/// access to remaining container resources. No rendering engine dependency.
pub struct ReadingBook {
    pub text: PreparedText,
    resources: BookResources,
}

impl ReadingBook {
    /// Original OPF paths aligned with the final prepared document list. The
    /// renderer uses these for EPUB CFIs and synthetic addresses otherwise.
    pub fn publication_cfi_bases(&self) -> Option<Vec<Option<String>>> {
        self.text.cfi_bases.clone()
    }

    /// Language codes declared by the container; an empty list means unspecified.
    pub fn languages(&self) -> &[String] {
        &self.text.languages
    }

    pub fn document_uris(&self) -> &[String] {
        self.text.resources.documents()
    }

    pub fn read_resource(&self, uri: String) -> impl Future<Output = io::Result<Vec<u8>>> + Send + 'static {
        let prepared = self.text.resources.read_bytes(&uri);
        let source = self.resources.clone();
        async move {
            match prepared {
                Ok(bytes) => Ok(bytes),
                Err(error) if error.kind() == io::ErrorKind::NotFound => source.read_resource(uri).await,
                Err(error) => Err(error),
            }
        }
    }
}

#[cfg(test)]
mod language_tests {
    use super::*;
    use std::io::{Cursor, Write};

    #[test]
    fn epub_cfi_bases_keep_original_xml_positions_after_document_filtering() {
        let package = r#"<package><metadata/><manifest>
            <item id="a" href="a.xhtml" media-type="application/xhtml+xml"/>
            <item id="empty" href="empty.xhtml" media-type="application/xhtml+xml"/>
            <item id="binary" href="image.bin" media-type="application/octet-stream"/>
            <item id="b" href="b.xhtml" media-type="application/xhtml+xml"/>
            </manifest><extra/><spine id="sp!ine">
            <itemref idref="a"/><itemref idref="binary"/>
            <itemref idref="missing"/><itemref idref="a"/>
            <itemref idref="empty"/><itemref idref="b" id="b]ref" linear="no"/>
            </spine></package>"#;
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, text) in [
            ("META-INF/container.xml", "<container><rootfiles><rootfile full-path='book.opf'/></rootfiles></container>"),
            ("book.opf", package),
            ("a.xhtml", "<html><body>First</body></html>"),
            ("b.xhtml", "<html><body>Last</body></html>"),
            ("empty.xhtml", ""),
            ("image.bin", "unrenderable resource"),
        ] {
            archive.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            archive.write_all(text.as_bytes()).unwrap();
        }
        let reading = block_on(Book::open_reader(BookFormat::Epub, archive.finish().unwrap()).unwrap().prepare_reading()).unwrap();
        assert_eq!(reading.document_uris(), ["a.xhtml", "b.xhtml"]);
        assert_eq!(reading.publication_cfi_bases(), Some(vec![Some("/8[sp!ine]/2".into()), Some("/8[sp!ine]/12[b^]ref]".into())]));
    }

    #[test]
    fn preparation_preserves_documents_css_and_auxiliary_html() {
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let package = "<package><manifest><item id='a' href='a.xhtml' media-type='application/xhtml+xml'/><item id='b' href='b.xhtml' media-type='application/xhtml+xml'/><item id='css' href='style.css' media-type='text/css'/></manifest><spine><itemref idref='a'/></spine></package>";
        let resources = [("a.xhtml", "<html><body>Main chapter</body></html>"), ("b.xhtml", "<html><body>Auxiliary notes</body></html>"), ("style.css", "body { color: black; }")];
        for (name, text) in [("META-INF/container.xml", "<container><rootfiles><rootfile full-path='book.opf'/></rootfiles></container>"), ("book.opf", package)].into_iter().chain(resources) {
            archive.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            archive.write_all(text.as_bytes()).unwrap();
        }
        let reading = block_on(Book::open_reader(BookFormat::Epub, archive.finish().unwrap()).unwrap().prepare_reading()).unwrap();
        assert_eq!(reading.document_uris(), ["a.xhtml"]);
        for (uri, expected) in resources {
            assert_eq!(reading.text.resources.read_bytes(uri).unwrap(), expected.as_bytes());
        }
    }

    #[test]
    fn reading_languages_come_from_epub_package_metadata() {
        for languages in [vec![], vec!["en-GB"], vec!["sv"], vec!["fr", "en-US"]] {
            let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
            let metadata = languages.iter().map(|language| format!("<dc:language>{language}</dc:language>")).collect::<String>();
            let package = format!(
                "<package xmlns:dc='http://purl.org/dc/elements/1.1/'><metadata>{metadata}</metadata><manifest><item id='chapter' href='chapter.xhtml' media-type='application/xhtml+xml'/></manifest><spine><itemref idref='chapter'/></spine></package>"
            );
            for (name, text) in
                [("META-INF/container.xml", "<container><rootfiles><rootfile full-path='content.opf'/></rootfiles></container>"), ("content.opf", package.as_str()), ("chapter.xhtml", "<html><body><p>A chapter.</p></body></html>")]
            {
                archive.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
                archive.write_all(text.as_bytes()).unwrap();
            }
            let book = Book::open_reader(BookFormat::Epub, archive.finish().unwrap()).unwrap();
            let reading = block_on(book.prepare_reading()).unwrap();
            assert_eq!(reading.languages(), languages);
        }
    }
}
