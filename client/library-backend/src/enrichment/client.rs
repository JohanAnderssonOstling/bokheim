use super::EnrichmentResult;
use client_platform_runtime::executor;
use http_response::BodyReadError;
use metadata_contract::books::{BOOKS_ROUTE, transport};
use reqwest::Error as HttpError;
use std::time::Duration;
use url::Url;

#[derive(Clone)]
pub struct MetadataClient {
    http: reqwest::Client,
    base_url: Url,
}

impl MetadataClient {
    pub fn new(base_url: &str) -> EnrichmentResult<Self> {
        let base_url = Self::parse_origin(base_url)?;
        let http = http_response::client_builder();
        #[cfg(not(target_arch = "wasm32"))]
        let http = http.connect_timeout(Duration::from_secs(8));
        let http = http.build()?;
        Ok(Self { http, base_url })
    }

    fn parse_origin(origin: &str) -> EnrichmentResult<Url> {
        let url = Url::parse(origin)?;
        if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some() {
            return Err("server URL must be an HTTP origin or base path without credentials, query, or fragment".into());
        }
        Ok(url)
    }

    /// Every lookup and merge rule for a batch of books runs on the server.
    pub async fn books(&self, request: &metadata_contract::books::BookEnrichmentRequest) -> EnrichmentResult<metadata_contract::books::BookEnrichmentResponse> {
        let body = transport::encode(request)?;
        if body.len() > metadata_contract::books::MAX_BOOKS_REQUEST_BYTES {
            return Err("book request exceeds size limit".into());
        }
        // The server bounds provider work and owns its queue. A client-wide
        // elapsed deadline would cancel valid requests before their turn.
        let response = self
            .http
            .post(self.endpoint(BOOKS_ROUTE.trim_start_matches('/'))?)
            .header(reqwest::header::CONTENT_TYPE, transport::MEDIA_TYPE)
            .body(body)
            .send()
            .await
            .map_err(HttpError::without_url)?
            .error_for_status()
            .map_err(HttpError::without_url)?;
        let media_type = response.headers().get(reqwest::header::CONTENT_TYPE).and_then(|value| value.to_str().ok()).unwrap_or_default();
        if !transport::is_current_media_type(media_type) {
            return Err("unsupported metadata response format".into());
        }
        let bytes = Self::response_bytes(response, metadata_contract::MAX_RESPONSE_BYTES).await?;
        Ok(transport::decode(&bytes, metadata_contract::MAX_RESPONSE_BYTES)?)
    }

    pub(crate) async fn with_deadline<T>(milliseconds: u32, operation: impl std::future::Future<Output = EnrichmentResult<T>>) -> EnrichmentResult<T> {
        executor::timeout(Duration::from_millis(u64::from(milliseconds)), operation).await.map_err(|_| "metadata request timed out")?
    }

    pub(crate) async fn response_bytes(response: reqwest::Response, max_bytes: usize) -> EnrichmentResult<Vec<u8>> {
        http_response::read(response, max_bytes).await.map_err(|error| match error {
            BodyReadError::Http(error) => error.without_url().into(),
            BodyReadError::TooLarge { .. } => "metadata response is too large".into(),
        })
    }

    fn endpoint(&self, path: &str) -> EnrichmentResult<Url> {
        Ok(self.base_url.join(path)?)
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::{cell::Cell, future::pending};

    struct ResponseBody<'a>(&'a Cell<bool>);
    impl Drop for ResponseBody<'_> {
        fn drop(&mut self) {
            self.0.set(true);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_deadline_releases_the_pending_response_body() {
        let released = Cell::new(false);
        let error = MetadataClient::with_deadline(10, async {
            let _body = ResponseBody(&released);
            pending::<EnrichmentResult<()>>().await
        })
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), "metadata request timed out");
        assert!(released.get());
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_a_lookup_releases_its_pending_response_body() {
        let released = Cell::new(false);
        let mut lookup = Box::pin(MetadataClient::with_deadline(120_000, async {
            let _body = ResponseBody(&released);
            pending::<EnrichmentResult<()>>().await
        }));
        assert!(futures_util::poll!(&mut lookup).is_pending());
        drop(lookup);
        assert!(released.get());
    }
}
