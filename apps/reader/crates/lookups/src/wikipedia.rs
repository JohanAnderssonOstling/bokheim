//! Optional online summaries with explicit service failures and no automatic retry.
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use language_tags::LanguageTag;
use reqwest::Client;
use serde::{Deserialize, Serialize};

use crate::{LookupError, Services};
use tokio::sync::Semaphore;
use url::Url;

const MAX_RESPONSE_BYTES: usize = 512 * 1024;
const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
const IMAGE_CACHE_BYTES: usize = 32 * 1024 * 1024;
const IMAGE_CACHE_ENTRIES: usize = 256;

#[derive(Default)]
struct ImageCache {
    entries: VecDeque<(String, Arc<[u8]>)>,
    bytes: usize,
}

impl ImageCache {
    fn get(&mut self, uri: &str) -> Option<Arc<[u8]>> {
        let index = self.entries.iter().position(|(key, _)| key == uri)?;
        let entry = self.entries.remove(index)?;
        let bytes = entry.1.clone();
        self.entries.push_back(entry);
        Some(bytes)
    }

    fn insert(&mut self, uri: String, bytes: Arc<[u8]>) {
        if self.get(&uri).is_some() {
            return;
        }
        while self.bytes + bytes.len() > IMAGE_CACHE_BYTES || self.entries.len() >= IMAGE_CACHE_ENTRIES {
            let Some((_, oldest)) = self.entries.pop_front() else { return };
            self.bytes -= oldest.len();
        }
        self.bytes += bytes.len();
        self.entries.push_back((uri, bytes));
    }
}

pub(super) struct WikipediaImages {
    cache: Mutex<ImageCache>,
    requests: Semaphore,
}

fn resource_url(uri: &str) -> Option<Url> {
    let mut url = Url::parse(uri).ok()?;
    let host = url.host_str()?;
    if url.scheme() != "https" || !(host == "wikipedia.org" || host.ends_with(".wikipedia.org") || host == "wikimedia.org" || host.ends_with(".wikimedia.org")) {
        return None;
    }
    url.set_fragment(None);
    Some(url)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WikipediaArticle {
    pub title: String,
    pub extract: String,
    pub url: String,
    pub language: LanguageTag,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WikipediaLookup {
    Article(WikipediaArticle),
    Choices(Vec<WikipediaArticle>),
}

enum Summary {
    Article(WikipediaArticle),
    Ambiguous(String),
}

fn wikipedia_language(tag: &LanguageTag) -> Option<&str> {
    match tag.primary_language() {
        "nb" => Some("no"),
        "und" | "mul" | "zxx" => None,
        language if matches!(language.len(), 2 | 3) => Some(language),
        _ => None,
    }
}

fn article_url(title: &str, language: &LanguageTag) -> Option<Url> {
    if title.trim().is_empty() || title.chars().count() > 255 || title.chars().any(char::is_control) {
        return None;
    }
    let language = wikipedia_language(language)?;
    let mut url = Url::parse(&format!("https://{language}.wikipedia.org/w/rest.php/v1/page/")).ok()?;
    url.path_segments_mut().ok()?.pop_if_empty().push(&title.replace(' ', "_"));
    Some(url)
}

pub fn can_lookup_wikipedia(query: &str) -> bool {
    let query = query.trim();
    !query.is_empty() && query.chars().take(161).count() <= 160 && !query.chars().any(char::is_control)
}

fn request_url(query: &str, languages: &[LanguageTag]) -> Option<(Url, LanguageTag)> {
    if !can_lookup_wikipedia(query) {
        return None;
    }
    let query = query.trim();
    let language = languages.iter().find_map(wikipedia_language).unwrap_or("en");
    let mut url = Url::parse(&format!("https://{language}.wikipedia.org/api/rest_v1/page/summary/")).ok()?;
    url.path_segments_mut().ok()?.pop_if_empty().push(&query.replace(' ', "_"));
    Some((url, LanguageTag::parse(language).ok()?))
}

fn client() -> Result<Client, LookupError> {
    let builder = http_response::client_builder();
    #[cfg(not(target_arch = "wasm32"))]
    let builder = builder.retry(reqwest::retry::never()).user_agent(concat!("Bokheim/", env!("CARGO_PKG_VERSION"), " (https://bokheim.se)"));
    builder.build().map_err(LookupError::from)
}

impl Services {
    /// Fetch one target-language article per candidate, keyed by requested title.
    pub(crate) async fn wikipedia_equivalents(&self, titles: &[String], source: &LanguageTag, target: &LanguageTag) -> Result<BTreeMap<String, WikipediaArticle>, LookupError> {
        #[derive(Deserialize)]
        struct Link {
            lang: String,
            title: String,
            url: String,
        }
        #[derive(Deserialize)]
        struct Page {
            title: String,
            #[serde(default)]
            langlinks: Vec<Link>,
            #[serde(default)]
            pageprops: BTreeMap<String, String>,
        }
        #[derive(Deserialize)]
        struct Alias {
            from: String,
            to: String,
        }
        #[derive(Deserialize)]
        struct Query {
            pages: Vec<Page>,
            #[serde(default)]
            normalized: Vec<Alias>,
            #[serde(default)]
            redirects: Vec<Alias>,
        }
        #[derive(Deserialize)]
        struct ApiError {
            info: String,
        }
        #[derive(Deserialize)]
        struct Response {
            query: Option<Query>,
            error: Option<ApiError>,
            #[serde(rename = "continue", default)]
            continuation: BTreeMap<String, String>,
        }
        let language = wikipedia_language(source).ok_or("Unsupported Wikipedia language")?;
        let Some(target_code) = wikipedia_language(target).filter(|code| *code != language) else { return Ok(BTreeMap::new()) };
        if titles.is_empty() {
            return Ok(BTreeMap::new());
        }
        // Search supplies at most 20 titles; Action API accepts up to 50.
        if titles.len() > 50 || titles.iter().any(|title| title.is_empty() || title.contains('|') || title.chars().any(char::is_control)) {
            return Err("Invalid Wikipedia article titles".into());
        }
        let mut base = Url::parse(&format!("https://{language}.wikipedia.org/w/api.php")).map_err(LookupError::operation)?;
        base.query_pairs_mut().extend_pairs([
            ("action", "query"),
            ("prop", "langlinks|pageprops"),
            ("ppprop", "disambiguation"),
            ("format", "json"),
            ("formatversion", "2"),
            ("origin", "*"),
            ("redirects", "1"),
            ("lllimit", "max"),
            ("llprop", "url"),
            ("titles", &titles.join("|")),
        ]);
        let mut url = base.clone();
        let mut aliases = BTreeMap::new();
        let mut pages = BTreeMap::new();
        let mut disambiguations = HashSet::new();
        loop {
            let bytes = self.wikipedia_bytes(url, MAX_RESPONSE_BYTES, 8).await?;
            let response: Response = serde_json::from_slice(&bytes).map_err(LookupError::operation)?;
            if let Some(error) = response.error {
                return Err(error.info.into());
            }
            let query = response.query.ok_or("Wikipedia language response is missing pages")?;
            aliases.extend(query.normalized.into_iter().chain(query.redirects).map(|alias| (alias.from, alias.to)));
            for page in query.pages {
                if page.pageprops.contains_key("disambiguation") {
                    disambiguations.insert(page.title.clone());
                }
                if let Some(link) = page.langlinks.into_iter().find(|link| link.lang == target_code) {
                    pages.insert(page.title, WikipediaArticle { title: link.title, extract: String::new(), language: target.clone(), url: link.url });
                }
            }
            if response.continuation.is_empty() {
                break;
            }
            url = base.clone();
            url.query_pairs_mut().extend_pairs(response.continuation);
        }
        pages.retain(|title, _| !disambiguations.contains(title));
        Ok(titles
            .iter()
            .filter_map(|title| {
                let mut canonical = title;
                // Bounded traversal also handles circular redirects, which have no links.
                for _ in 0..aliases.len() {
                    let Some(next) = aliases.get(canonical) else { break };
                    canonical = next;
                }
                pages.get(canonical).cloned().map(|article| (title.clone(), article))
            })
            .collect())
    }

    async fn wikipedia_bytes(&self, url: Url, max_bytes: usize, timeout_secs: u64) -> Result<Vec<u8>, LookupError> {
        http_response::run(async {
            let client = self.wikipedia_client.get_or_try_init(|| async { client() }).await.map_err(LookupError::operation)?;
            let response = client.get(url).timeout(Duration::from_secs(timeout_secs)).send().await?.error_for_status()?;
            http_response::read(response, max_bytes).await.map_err(LookupError::operation)
        })
        .await
        .map_err(LookupError::operation)?
    }

    pub(crate) async fn wikipedia_image(&self, uri: &str) -> Result<Vec<u8>, LookupError> {
        let url = resource_url(uri).ok_or("Invalid Wikipedia resource URL")?;
        let images = self.wikipedia_images.get_or_init(|| async { WikipediaImages { cache: Mutex::default(), requests: Semaphore::new(4) } }).await;
        if let Some(bytes) = images.cache.lock().unwrap_or_else(PoisonError::into_inner).get(url.as_str()) {
            return Ok(bytes.to_vec());
        }
        let _request = images.requests.acquire().await.map_err(LookupError::operation)?;
        // A request which held the last permit can have filled the cache.
        if let Some(bytes) = images.cache.lock().unwrap_or_else(PoisonError::into_inner).get(url.as_str()) {
            return Ok(bytes.to_vec());
        }
        let bytes = self.wikipedia_bytes(url.clone(), MAX_IMAGE_BYTES, 15).await?;
        images.cache.lock().unwrap_or_else(PoisonError::into_inner).insert(url.into(), bytes.clone().into());
        Ok(bytes)
    }

    pub(crate) async fn wikipedia_html(&self, title: &str, language: &LanguageTag) -> Result<String, LookupError> {
        let mut url = article_url(title, language).ok_or("Invalid Wikipedia article URL")?;
        url.path_segments_mut().map_err(|_| "Invalid Wikipedia article URL")?.push("html");
        let bytes = self.wikipedia_bytes(url, 4 * 1024 * 1024, 15).await?;
        let html = String::from_utf8(bytes).map_err(LookupError::operation)?;
        if html.trim().is_empty() { Err("Wikipedia article is empty".into()) } else { Ok(html) }
    }

    pub(crate) async fn lookup_wikipedia(&self, query: &str, languages: &[LanguageTag], with_summary: bool) -> Result<Option<WikipediaLookup>, LookupError> {
        let Some((url, language)) = request_url(query, languages) else { return Ok(None) };
        http_response::run(async {
            // Share successful initialization; a later retry can recover from failure.
            let client = self.wikipedia_client.get_or_try_init(|| async { client() }).await?;
            let ambiguous_title = if with_summary {
                let Some(bytes) = fetch(client, url).await? else { return Ok::<_, LookupError>(None) };
                let Some(summary) = parse(&bytes, &language) else { return Ok(None) };
                match summary {
                    Summary::Article(article) => return Ok(Some(WikipediaLookup::Article(article))),
                    Summary::Ambiguous(title) => title,
                }
            } else {
                String::new()
            };
            // Full-text search includes incidental mentions throughout articles.
            // A word lookup needs title suggestions, including matching redirects.
            let mut url = Url::parse(&format!("https://{language}.wikipedia.org/w/rest.php/v1/search/title")).map_err(LookupError::operation)?;
            url.query_pairs_mut().append_pair("q", query.trim()).append_pair("limit", "20");
            let Some(bytes) = fetch(client, url).await? else { return Ok(None) };
            Ok(parse_choices(&bytes, &language, &ambiguous_title).map(WikipediaLookup::Choices))
        })
        .await
        .map_err(LookupError::operation)?
    }
}

async fn fetch(client: &Client, url: Url) -> Result<Option<Vec<u8>>, LookupError> {
    let response = client.get(url).timeout(Duration::from_secs(8)).send().await.map_err(LookupError::operation)?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let response = response.error_for_status().map_err(LookupError::operation)?;
    http_response::read(response, MAX_RESPONSE_BYTES).await.map(Some).map_err(LookupError::operation)
}

fn parse(bytes: &[u8], language: &LanguageTag) -> Option<Summary> {
    #[derive(Deserialize)]
    struct SummaryResponse {
        #[serde(rename = "type")]
        kind: String,
        title: String,
        extract: String,
    }
    let summary: SummaryResponse = serde_json::from_slice(bytes).ok()?;
    if summary.title.trim().is_empty() {
        return None;
    }
    if summary.kind == "disambiguation" {
        return Some(Summary::Ambiguous(summary.title));
    }
    if summary.kind != "standard" || summary.extract.trim().is_empty() {
        return None;
    }
    let mut url = Url::parse(&format!("https://{language}.wikipedia.org/wiki/")).ok()?;
    url.path_segments_mut().ok()?.pop_if_empty().push(&summary.title.replace(' ', "_"));
    Some(Summary::Article(WikipediaArticle { title: summary.title, extract: summary.extract, url: url.into(), language: language.clone() }))
}

fn parse_choices(bytes: &[u8], language: &LanguageTag, ambiguous_title: &str) -> Option<Vec<WikipediaArticle>> {
    #[derive(Deserialize)]
    struct Page {
        title: String,
        description: Option<String>,
    }
    #[derive(Deserialize)]
    struct Search {
        pages: Vec<Page>,
    }
    let search: Search = serde_json::from_slice(bytes).ok()?;
    let mut seen = HashSet::new();
    let choices: Vec<_> = search
        .pages
        .into_iter()
        .filter(|page| page.title != ambiguous_title && !page.title.trim().is_empty() && page.title.chars().count() <= 160 && seen.insert(page.title.clone()))
        .filter_map(|page| {
            let mut url = Url::parse(&format!("https://{language}.wikipedia.org/wiki/")).ok()?;
            url.path_segments_mut().ok()?.pop_if_empty().push(&page.title.replace(' ', "_"));
            Some(WikipediaArticle { title: page.title, extract: page.description.unwrap_or_default(), language: language.clone(), url: url.into() })
        })
        .collect();
    (!choices.is_empty()).then_some(choices)
}

#[cfg(test)]
mod tests;
