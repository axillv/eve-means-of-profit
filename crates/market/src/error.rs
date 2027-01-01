use std::fmt;

use mop_esi::error::EsiError;

/// Why a market request or a price read failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarketError {
    /// The request never got a response (DNS, connection, timeout).
    Network(String),
    /// ESI answered with a status that is neither success nor "not modified".
    Http { status: u16 },
    /// ESI asked us to slow down; nothing is requested again before `retry_after_secs` have passed.
    RateLimited { retry_after_secs: u64 },
    /// The body is not the JSON we expect.
    Json(String),
    /// An order price is not a decimal with at most four places.
    BadPrice { order_id: u64, text: String },
    /// An order's range is not one of ESI's words or a jump count.
    BadRange { order_id: u64, text: String },
    /// A response header is missing or unreadable.
    BadHeader { name: &'static str, value: String },
    /// A price times a quantity does not fit the supported range.
    Overflow,
    /// A compressed file is not gzip, or its text is not UTF-8.
    Gzip(String),
    /// A bzip2 archive is unreadable.
    Bzip2(String),
    /// A row of a downloaded file is unreadable; `line` counts from 1 with the header as line 1.
    BadRow { line: usize, text: String },
    /// A download, or the file it holds once unzipped, is larger than the limit.
    TooLarge,
    /// A summary price rule was asked to quote from the order list, which the summary file has no part in.
    SummaryRule,
}

impl fmt::Display for MarketError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Network(reason) => write!(f, "network request failed: {reason}"),
            Self::Http { status } => write!(f, "ESI answered with status {status}"),
            Self::RateLimited { retry_after_secs } => {
                write!(
                    f,
                    "ESI rate limit reached; retry in {retry_after_secs} seconds"
                )
            }
            Self::Json(reason) => write!(f, "ESI sent unreadable JSON: {reason}"),
            Self::BadPrice { order_id, text } => {
                write!(f, "order {order_id} has an unreadable price {text:?}")
            }
            Self::BadRange { order_id, text } => {
                write!(f, "order {order_id} has an unreadable range {text:?}")
            }
            Self::BadHeader { name, value } => {
                write!(f, "ESI sent an unreadable {name} header {value:?}")
            }
            Self::Overflow => write!(
                f,
                "the price times the quantity does not fit the supported range"
            ),
            Self::Gzip(reason) => write!(f, "a gzip file cannot be read: {reason}"),
            Self::Bzip2(reason) => write!(f, "a bzip2 archive cannot be read: {reason}"),
            Self::BadRow { line, text } => {
                write!(f, "row {line} is unreadable: {text:?}")
            }
            Self::TooLarge => write!(f, "a download is larger than the limit"),
            Self::SummaryRule => write!(
                f,
                "the summary price rule needs the summary file, not the order list"
            ),
        }
    }
}

impl std::error::Error for MarketError {}

impl From<EsiError> for MarketError {
    /// The layer's failures as the market crate reports them, so callers keep their wording.
    fn from(error: EsiError) -> Self {
        match error {
            EsiError::Network(reason) => Self::Network(reason),
            EsiError::Server(status) | EsiError::Unexpected { status, .. } => Self::Http { status },
            EsiError::Forbidden { .. } => Self::Http { status: 403 },
            EsiError::NotFound { .. } => Self::Http { status: 404 },
            EsiError::ErrorLimited { reset_seconds } => Self::RateLimited {
                retry_after_secs: reset_seconds,
            },
            EsiError::RateLimited {
                retry_after_seconds,
            } => Self::RateLimited {
                retry_after_secs: retry_after_seconds,
            },
            EsiError::BadData {
                field: "x-pages",
                text,
                ..
            } => Self::BadHeader {
                name: "x-pages",
                value: text,
            },
            EsiError::BadData { text, .. } => Self::Json(text),
            other @ (EsiError::Io { .. }
            | EsiError::NoClientId
            | EsiError::PortInUse(_)
            | EsiError::Cancelled
            | EsiError::TimedOut
            | EsiError::StateMismatch
            | EsiError::Denied(_)
            | EsiError::LoginExpired
            | EsiError::Sso { .. }
            | EsiError::BadToken(_)
            | EsiError::ClockAhead { .. }
            | EsiError::BadFile { .. }
            | EsiError::Keychain(_)
            | EsiError::NoKeychain
            | EsiError::ListRefused { .. }
            | EsiError::UnknownCharacter(_)
            | EsiError::NoPermission { .. }
            | EsiError::Random(_)
            | EsiError::Inconsistent { .. }) => Self::Json(other.to_string()),
        }
    }
}
