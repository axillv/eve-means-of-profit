//! The market HTTP plumbing PLEX still uses until its own read moves to the shared ESI layer.
//!
//! Times are Unix seconds and always passed in by the caller, so this module never reads the clock.

#![deny(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::integer_division
)]

use crate::error::MarketError;

/// ESI's answer to one GET, with the headers PLEX reads.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HttpResponse {
    pub status: u16,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub expires: Option<String>,
    pub pages: Option<u32>,
    pub retry_after: Option<u64>,
    pub body: String,
}

/// Sends a GET. The real one is [`crate::http::UreqHttp`]; tests pass fakes.
pub trait Http {
    /// `if_none_match` is sent as the `If-None-Match` header when present.
    fn get(&self, url: &str, if_none_match: Option<&str>) -> Result<HttpResponse, MarketError>;
}
