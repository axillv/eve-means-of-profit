//! The download client: whole-region files over HTTPS, through `ureq`.

use std::time::Duration;

use crate::error::MarketError;
use crate::fuzzwork::{BytesHttp, BytesResponse};

/// The whole-region file is several megabytes, so its download gets more time.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60);
/// The largest body read for a download.
const MAX_DOWNLOAD_BYTES: u64 = 64 * 1024 * 1024;
const COMPATIBILITY_DATE: &str = "2025-12-16";

/// The download client. Statuses other than success come back as responses, not errors.
pub struct UreqHttp {
    agent: ureq::Agent,
}

impl UreqHttp {
    pub fn new() -> Self {
        Self {
            agent: agent(DOWNLOAD_TIMEOUT),
        }
    }
}

fn agent(timeout: Duration) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .user_agent(mop_core::user_agent::USER_AGENT)
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .build();
    ureq::Agent::new_with_config(config)
}

impl Default for UreqHttp {
    fn default() -> Self {
        Self::new()
    }
}

impl BytesHttp for UreqHttp {
    fn get_bytes(
        &self,
        url: &str,
        if_none_match: Option<&str>,
    ) -> Result<BytesResponse, MarketError> {
        let mut request = self
            .agent
            .get(url)
            .header("X-Compatibility-Date", COMPATIBILITY_DATE);
        if let Some(etag) = if_none_match {
            request = request.header("If-None-Match", etag);
        }
        let mut response = request
            .call()
            .map_err(|error| MarketError::Network(error.to_string()))?;
        let status = response.status().as_u16();
        let etag = header(response.headers(), "etag");
        let last_modified = header(response.headers(), "last-modified");
        let retry_after =
            header(response.headers(), "retry-after").and_then(|text| text.parse().ok());
        let body = response
            .body_mut()
            .with_config()
            .limit(MAX_DOWNLOAD_BYTES)
            .read_to_vec()
            .map_err(|error| download_error(&error))?;
        Ok(BytesResponse {
            status,
            etag,
            last_modified,
            retry_after,
            body,
        })
    }
}

/// A response header as text, when present and valid UTF-8.
fn header(headers: &ureq::http::HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

/// A body over the download limit is [`MarketError::TooLarge`]; any other read failure is a network error.
fn download_error(error: &ureq::Error) -> MarketError {
    if let ureq::Error::BodyExceedsLimit(_) = error {
        MarketError::TooLarge
    } else {
        MarketError::Network(error.to_string())
    }
}

/// A header map holding one value, to read back as text.
#[cfg(test)]
fn headers_with(name: &'static str, value: &'static [u8]) -> ureq::http::HeaderMap {
    let mut headers = ureq::http::HeaderMap::new();
    headers.insert(
        name,
        ureq::http::HeaderValue::from_bytes(value).expect("a test header"),
    );
    headers
}

#[cfg(test)]
mod tests;
