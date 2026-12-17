//! Wikipedia document resources and article URL rules.
use super::CachedArticle;
use book_model::BookTocEntry;
use client_platform_runtime::executor;
use gpui::BackgroundExecutor;
use html::ParsedDocumentSource;
use html_dom::{Document, NodeRef};
use html_pipeline_tools::BookSource;
use html_resources::{ResourceMetadata, ResourceProvider};
use percent_encoding::percent_decode_str;
use reader_lookups::{Client as LookupClient, LookupError, WikipediaArticle, parse_language_tag};
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use url::Url;

const ARTICLE_STYLESHEET: &str = "bokheim://wikipedia/styles.css";

/// Only article views belong in the reader; website actions keep their browser UI.
pub(crate) fn article_link(href: &str) -> Option<(WikipediaArticle, Option<String>)> {
    let url = Url::parse(href).ok()?;
    if !matches!(url.scheme(), "https" | "http") || url.port().is_some() || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let host = url.host_str()?.strip_suffix(".wikipedia.org")?;
    let language = host.strip_suffix(".m").unwrap_or(host);
    if language == "www" || language.contains('.') {
        return None;
    }
    let language = parse_language_tag(language).filter(|tag| tag.primary_language() == language)?;
    if url.query_pairs().any(|(key, value)| key == "action" && value != "view" || matches!(key.as_ref(), "oldid" | "diff" | "curid" | "veaction")) {
        return None;
    }
    let title = if let Some(title) = url.path().strip_prefix("/wiki/") {
        percent_decode_str(title).decode_utf8().ok()?.into_owned()
    } else if url.path() == "/w/index.php" {
        url.query_pairs().find(|(key, _)| key == "title")?.1.into_owned()
    } else {
        return None;
    };
    let title = title.replace('_', " ");
    if title.trim().is_empty() || title.chars().count() > 255 || title.chars().any(char::is_control) || title.starts_with("Special:") {
        return None;
    }
    let mut canonical = Url::parse(&format!("https://{}.wikipedia.org/wiki/", language.primary_language())).ok()?;
    canonical.path_segments_mut().ok()?.pop_if_empty().push(&title.replace(' ', "_"));
    let fragment = url.fragment().map(|fragment| format!("#{fragment}"));
    Some((WikipediaArticle { title, extract: String::new(), url: canonical.into(), language }, fragment))
}

fn article_html(mut html: String) -> String {
    // Load shared defaults before article-specific inline styles, without changing the doctype.
    let head = html.find("<head").and_then(|start| html[start..].find('>').map(|end| start + end + 1)).unwrap_or(0);
    html.insert_str(head, &format!(r#"<link rel="stylesheet" href="{ARTICLE_STYLESHEET}">"#));
    html
}

pub(super) async fn load_article(article: &WikipediaArticle, lookups: LookupClient, executor: BackgroundExecutor) -> Result<(CachedArticle, ParsedDocumentSource), LookupError> {
    let mut html = lookups.wikipedia_html(article.title.clone(), article.language.clone()).await?;
    // Share the bundled defaults and their compilation across article loads.
    html.push_str(concat!("<style>", include_str!("wikipedia.css"), "</style>"));
    let html = article_html(html);
    let uri = article.url.clone();
    let requested_article = article.clone();
    let (html, source, canonical, toc, rtl) = executor
        .spawn(async move {
            let source = ParsedDocumentSource::html(html.clone());
            let document = source.document();
            // Redirected articles link to their canonical title, not the requested alias.
            let canonical = document
                .node_ids()
                .filter_map(|node| document.try_element_ref(node))
                .filter(|element| element.tag().eq_ignore_ascii_case("link"))
                .filter(|element| element.attr("rel").is_some_and(|rel| rel.split_ascii_whitespace().any(|rel| matches!(rel, "canonical" | "dc:isVersionOf"))))
                .find_map(|element| article_link(&resolve(&uri, element.attr("href")?)).map(|(article, _)| article))
                .unwrap_or(requested_article);
            let uri = &canonical.url;
            let toc = article_toc(document, uri);
            let rtl = document.node_ids().filter_map(|node| document.try_element_ref(node)).any(|element| matches!(element.tag(), "html" | "body") && element.attr("dir").is_some_and(|dir| dir.eq_ignore_ascii_case("rtl")));
            (html, source, canonical, toc, rtl)
        })
        .await;
    let uri = canonical.url.clone();
    let weight = html.len() as u64;
    let resources = ArticleResources { document: uri.clone(), language: canonical.language.to_string(), html: html.into_bytes().into(), rtl, lookups };
    let book = Arc::new(BookSource::from_document(Arc::new(resources), uri, toc, weight));
    let aliases = (canonical.url != article.url).then(|| article.url.clone()).into_iter().collect();
    Ok((CachedArticle { article: canonical, book, aliases, prepared: None }, source))
}

fn article_toc(document: &Document, base: &str) -> Vec<BookTocEntry> {
    fn text(document: &Document, node: html_dom::DomNodeId, output: &mut String) {
        match document.node_ref(node) {
            NodeRef::Text(value) => output.push_str(value.text()),
            NodeRef::Element(element) => {
                if !element.attr("class").is_some_and(|classes| classes.split_ascii_whitespace().any(|class| class == "mw-editsection")) {
                    element.children().for_each(|child| text(document, child, output));
                }
            }
        }
    }
    let mut pending = document.dom_root().into_iter().collect::<Vec<_>>();
    let headings = std::iter::from_fn(|| {
        let node = pending.pop()?;
        if let Some(element) = document.try_element_ref(node) {
            pending.extend(element.children().rev());
        }
        Some(node)
    })
    .filter_map(|node| {
        let element = document.try_element_ref(node)?;
        if !matches!(element.tag(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
            return None;
        }
        let anchor = element.attr("id").or_else(|| element.children().find_map(|child| document.try_element_ref(child)?.attr("id")))?;
        let mut title = String::new();
        text(document, node, &mut title);
        let title = title.trim().to_owned();
        if title.is_empty() {
            return None;
        }
        Some((element.tag().as_bytes()[1] - b'0', BookTocEntry { title, target: (format!("{base}#{anchor}")).into(), children: Vec::new() }))
    });
    fn finish_heading(stack: &mut Vec<(u8, BookTocEntry)>, roots: &mut Vec<BookTocEntry>) {
        let Some((_, entry)) = stack.pop() else { return };
        if let Some((_, parent)) = stack.last_mut() {
            parent.children.push(entry);
        } else {
            roots.push(entry);
        }
    }
    let mut roots = Vec::new();
    let mut stack = Vec::new();
    for (level, entry) in headings {
        // The nearest preceding lower-level heading is the parent, even if
        // the article skips levels (for example, h2 followed by h4).
        while stack.last().is_some_and(|(parent_level, _)| *parent_level >= level) {
            finish_heading(&mut stack, &mut roots);
        }
        stack.push((level, entry));
    }
    while !stack.is_empty() {
        finish_heading(&mut stack, &mut roots);
    }
    roots
}

struct ArticleResources {
    document: String,
    language: String,
    html: Arc<[u8]>,
    rtl: bool,
    lookups: LookupClient,
}

pub(super) fn resolve(base: &str, href: &str) -> String {
    Url::parse(base).and_then(|base| base.join(href)).map_or_else(|_| href.to_owned(), |url| url.into())
}

impl ResourceProvider for ArticleResources {
    fn read_bytes(&self, uri: &str) -> io::Result<Vec<u8>> {
        match uri {
            ARTICLE_STYLESHEET => Ok(if self.rtl { include_bytes!("wikipedia/upstream-rtl.css").as_slice() } else { include_bytes!("wikipedia/upstream-ltr.css").as_slice() }.to_vec()),
            uri if uri == self.document => Ok(self.html.to_vec()),
            _ => Err(io::Error::new(io::ErrorKind::NotFound, "article resource unavailable")),
        }
    }
    fn read_bytes_async<'a>(&'a self, uri: &'a str) -> Pin<Box<dyn Future<Output = io::Result<Vec<u8>>> + Send + 'a>> {
        Box::pin(async move {
            if self.exists(uri) {
                return self.read_bytes(uri);
            }
            let lookups = self.lookups.clone();
            let uri = uri.to_owned();
            // Browser HTTP futures run locally; the task handle is portable and cancellable.
            executor::spawn(async move { lookups.wikipedia_image(uri).await }).await.map_err(io::Error::other)?.map_err(io::Error::other)
        })
    }
    fn metadata(&self, uri: &str) -> io::Result<ResourceMetadata> {
        let media_type = if uri == self.document {
            Some("text/html")
        } else if uri == ARTICLE_STYLESHEET {
            Some("text/css")
        } else {
            None
        };
        Ok(ResourceMetadata { media_type: media_type.map(str::to_owned), charset: None })
    }
    fn primary_language(&self) -> Option<String> {
        Some(self.language.clone())
    }
    fn exists(&self, uri: &str) -> bool {
        uri == self.document || uri == ARTICLE_STYLESHEET
    }
    fn resolve(&self, base: &str, href: &str) -> String {
        resolve(base, href)
    }
    fn list_html_candidates(&self, _: &str) -> io::Result<Vec<String>> {
        Ok(vec![self.document.clone()])
    }
}
