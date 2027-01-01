//! The app's own updates: which version runs, whether GitHub has a newer release, checking and
//! installing it. No UI.
// Plain sums, decimal arithmetic, `as` and `/` are refused in this crate, so that a number that does
// not fit cannot become a wrong amount. Tests are left out, but a file may name these lints for its own.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::float_arithmetic,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use std::error::Error;
use std::fmt;
use std::path::PathBuf;

pub mod download;
pub mod flow;
pub mod github;
pub mod install;
pub mod pending;
pub mod release;
pub mod verify;

/// A stable version number: three non-negative parts, compared in order.
///
/// The field order gives the comparison: major, then minor, then patch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version {
    /// Parses a stable version such as `0.2.0`, with an optional leading `v`.
    ///
    /// Each part is plain ASCII digits without a leading zero (unless it is `0`) and must fit in
    /// a `u32`. Pre-release and build suffixes are not stable versions and are refused.
    pub fn parse(text: &str) -> Result<Version, UpdateError> {
        let digits = text.strip_prefix('v').unwrap_or(text);
        let mut parts = digits.split('.');
        match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some(major), Some(minor), Some(patch), None) => Ok(Version {
                major: part(major).ok_or_else(|| bad_version(text))?,
                minor: part(minor).ok_or_else(|| bad_version(text))?,
                patch: part(patch).ok_or_else(|| bad_version(text))?,
            }),
            _ => Err(bad_version(text)),
        }
    }
}

/// Parses one dot-separated part, or `None` when it is not a canonical `u32`.
fn part(text: &str) -> Option<u32> {
    let bytes = text.as_bytes();
    let leading_zero = bytes.len() > 1 && bytes.first() == Some(&b'0');
    if bytes.is_empty() || leading_zero || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    text.parse().ok()
}

fn bad_version(text: &str) -> UpdateError {
    UpdateError::BadVersion(text.to_owned())
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Why an update operation failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateError {
    /// The text is not a stable version number.
    BadVersion(String),
    /// The pending-update note is malformed at this line.
    BadPending(usize),
    /// GitHub could not be asked for the newest release.
    Fetch(String),
    /// GitHub's release answer lacks a field or has one of the wrong shape.
    BadRelease(String),
    /// The release does not offer the file this build needs.
    NoFile(String),
    /// The download's byte count is not the release's.
    WrongSize { expected: u64, got: u64 },
    /// The release's program file is larger than the app accepts.
    TooLarge { size: u64 },
    /// A file of the update or the app could not be written, read, moved or removed.
    Io(String),
    /// This copy of the app has no release key built in.
    NoReleaseKey,
    /// The release key built into the app does not decode.
    BadKey,
    /// The download's signature does not decode or does not match.
    BadSignature,
    /// The signature is valid but names a different release.
    WrongRelease(String),
    /// The downloaded archive does not hold the app's program as a release does.
    BadArchive(String),
    /// This copy of the app was not started from a release file, so it cannot update itself.
    NotARelease,
    /// The app's folder is not writable, so the program cannot be replaced there.
    ReadOnlyFolder(PathBuf),
    /// macOS runs an app from a temporary location until it is moved, so it cannot update there.
    MoveToApplications,
    /// macOS refused the change because the app may not manage itself.
    BlockedBySystem,
    /// macOS refused the change because the app or its folder is locked in Finder.
    Locked(PathBuf),
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UpdateError::BadVersion(text) => write!(f, "not a version number: \"{text}\""),
            UpdateError::BadPending(line) => {
                write!(f, "the pending-update note is unreadable at line {line}")
            }
            UpdateError::Fetch(message) => write!(f, "could not reach GitHub: {message}"),
            UpdateError::BadRelease(why) => {
                write!(f, "GitHub's release answer is unreadable: {why}")
            }
            UpdateError::NoFile(name) => write!(f, "the release has no file {name}"),
            UpdateError::WrongSize { expected, got } => {
                write!(
                    f,
                    "the download is {got} bytes, the release says {expected}"
                )
            }
            UpdateError::TooLarge { size } => {
                write!(
                    f,
                    "the release file is {size} bytes, more than the 200 MiB the app accepts"
                )
            }
            UpdateError::Io(message) => {
                write!(f, "could not update the app's files: {message}")
            }
            UpdateError::NoReleaseKey => {
                write!(
                    f,
                    "this copy of the app has no release key, so it cannot check an update"
                )
            }
            UpdateError::BadKey => write!(f, "the release key built into the app is unreadable"),
            UpdateError::BadSignature => write!(f, "the download's signature does not match"),
            UpdateError::WrongRelease(comment) => {
                write!(f, "the signature is for a different file: {comment}")
            }
            UpdateError::BadArchive(why) => {
                write!(
                    f,
                    "the downloaded archive is not a release of the app: {why}"
                )
            }
            UpdateError::NotARelease => write!(
                f,
                "this copy was not started from a release file, so it cannot update itself"
            ),
            UpdateError::ReadOnlyFolder(folder) => write!(
                f,
                "the app's folder {} cannot be written to: move the app into a folder of your own, then update again",
                folder.display()
            ),
            UpdateError::MoveToApplications => write!(
                f,
                "move EVE Means of Profit to the Applications folder first, then open it from there"
            ),
            UpdateError::BlockedBySystem => write!(
                f,
                "macOS blocked the change: allow EVE Means of Profit in System Settings > Privacy & Security > App Management, then try again"
            ),
            UpdateError::Locked(path) => write!(
                f,
                "{} is locked: untick Locked in Finder's Get Info window, then try again",
                path.display()
            ),
        }
    }
}

impl Error for UpdateError {}

#[cfg(test)]
mod tests {
    use super::{UpdateError, Version};

    #[test]
    fn parse_accepts_an_optional_v() {
        let expected = Version {
            major: 0,
            minor: 2,
            patch: 0,
        };
        assert_eq!(Version::parse("v0.2.0"), Ok(expected));
        assert_eq!(Version::parse("0.2.0"), Ok(expected));
        assert_eq!(expected.to_string(), "0.2.0");
    }

    #[test]
    fn version_display_has_no_v() {
        let version = Version {
            major: 1,
            minor: 10,
            patch: 3,
        };
        assert_eq!(version.to_string(), "1.10.3");
    }

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn comparison_is_by_major_then_minor_then_patch() {
        assert!(version("0.10.0") > version("0.9.9"));
        assert!(version("1.0.0") > version("0.99.99"));
        assert!(version("0.2.1") > version("0.2.0"));
    }

    #[test]
    fn parse_refuses_non_versions() {
        for text in [
            "",
            "v",
            "0.2",
            "0.2.0.1",
            "0.2.0-rc.1",
            "0.2.0+abc",
            "V0.2.0",
            "vv0.2.0",
            "01.2.3",
            "0.+2.0",
            "4294967296.0.0",
            "0. 2.0",
            ".2.0",
            "0..0",
            "0.2.",
        ] {
            assert_eq!(
                Version::parse(text),
                Err(UpdateError::BadVersion(text.to_owned())),
                "{text:?} should be refused"
            );
        }
    }

    #[test]
    fn parse_accepts_zero_parts_and_u32_max() {
        assert_eq!(
            Version::parse("0.0.0"),
            Ok(Version {
                major: 0,
                minor: 0,
                patch: 0,
            })
        );
        assert_eq!(
            Version::parse("4294967295.0.0"),
            Ok(Version {
                major: u32::MAX,
                minor: 0,
                patch: 0,
            })
        );
    }

    #[test]
    fn bad_version_display_quotes_the_input() {
        let error = UpdateError::BadVersion("0.2".to_owned());
        assert_eq!(error.to_string(), "not a version number: \"0.2\"");
        let quoted = UpdateError::BadVersion("a\"b\\c".to_owned());
        assert_eq!(quoted.to_string(), "not a version number: \"a\"b\\c\"");
    }
}
