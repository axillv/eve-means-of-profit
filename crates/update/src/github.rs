//! Asking GitHub whether a newer release exists.

use mop_sde::{Fetch, FetchError};

use crate::release::{self, Release};
use crate::{UpdateError, Version};

/// GitHub's answer about the newest published release.
pub const LATEST_URL: &str =
    "https://api.github.com/repos/axillv/eve-means-of-profit/releases/latest";

/// What GitHub says about the newest release, compared with the running version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Check {
    /// The repository has no published release yet.
    NoRelease,
    /// The newest release is not newer than the running version. `latest` is its version, which
    /// can be lower when a release was taken back: the app never goes down a version by itself.
    UpToDate { latest: Version },
    /// The newest release is newer than the running version.
    Newer(Release),
}

/// Asks GitHub for the newest release and compares it with `running`.
///
/// One request; a 404 means no release was published yet. Any other fetch failure is
/// [`UpdateError::Fetch`], and a body that is not a release is returned from
/// [`release::read_release`] as it is.
pub fn check(fetch: &dyn Fetch, running: Version) -> Result<Check, UpdateError> {
    let body = match fetch.get_text(LATEST_URL) {
        Ok(body) => body,
        Err(FetchError::Http { status: 404 }) => return Ok(Check::NoRelease),
        Err(error) => return Err(UpdateError::Fetch(error.to_string())),
    };
    let release = release::read_release(&body)?;
    if release.version > running {
        Ok(Check::Newer(release))
    } else {
        Ok(Check::UpToDate {
            latest: release.version,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::io::Write;
    use std::ops::ControlFlow;

    use mop_sde::{Fetch, FetchError};

    use super::{Check, LATEST_URL, check};
    use crate::release::read_release;
    use crate::{UpdateError, Version};

    const ANSWER: &str = r#"{"tag_name":"v0.2.0","body":"Faster Today page.","draft":false,"prerelease":false,"assets":[{"name":"eve-means-of-profit-0.2.0-linux-x86_64.AppImage","size":48234496,"browser_download_url":"https://example.invalid/a"},{"name":"eve-means-of-profit-0.2.0-linux-x86_64.AppImage.minisig","size":331,"browser_download_url":"https://example.invalid/a.minisig"},{"name":"eve-means-of-profit-0.2.0-windows-x86_64.exe","size":31457280,"browser_download_url":"https://example.invalid/w"}]}"#;

    /// A `Fetch` that records the URLs asked and answers `get_text` once with a fixed result.
    struct FakeFetch {
        answer: RefCell<Option<Result<String, FetchError>>>,
        asked: RefCell<Vec<String>>,
    }

    impl FakeFetch {
        fn answering(answer: Result<&str, FetchError>) -> Self {
            Self {
                answer: RefCell::new(Some(answer.map(str::to_owned))),
                asked: RefCell::new(Vec::new()),
            }
        }

        fn asked(&self) -> Vec<String> {
            self.asked.borrow().clone()
        }
    }

    impl Fetch for FakeFetch {
        fn get_text(&self, url: &str) -> Result<String, FetchError> {
            self.asked.borrow_mut().push(url.to_owned());
            self.answer
                .borrow_mut()
                .take()
                .expect("the code asks for the text only once")
        }

        fn download(
            &self,
            _url: &str,
            _dest: &mut dyn Write,
            _progress: &mut dyn FnMut(u64, Option<u64>) -> ControlFlow<()>,
        ) -> Result<u64, FetchError> {
            Err(FetchError::Network(
                "a version check does not download".to_owned(),
            ))
        }
    }

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn a_newer_release_is_offered() {
        let fetch = FakeFetch::answering(Ok(ANSWER));
        let expected = read_release(ANSWER).unwrap();
        assert_eq!(check(&fetch, version("0.1.0")), Ok(Check::Newer(expected)));
        assert_eq!(fetch.asked(), vec![LATEST_URL.to_owned()]);
    }

    #[test]
    fn the_same_or_a_newer_running_version_is_up_to_date() {
        for running in ["0.2.0", "0.3.0"] {
            let fetch = FakeFetch::answering(Ok(ANSWER));
            assert_eq!(
                check(&fetch, version(running)),
                Ok(Check::UpToDate {
                    latest: version("0.2.0")
                }),
                "running {running}"
            );
            assert_eq!(fetch.asked(), vec![LATEST_URL.to_owned()]);
        }
    }

    #[test]
    fn a_missing_release_is_not_an_error() {
        let fetch = FakeFetch::answering(Err(FetchError::Http { status: 404 }));
        assert_eq!(check(&fetch, version("0.1.0")), Ok(Check::NoRelease));
        assert_eq!(fetch.asked(), vec![LATEST_URL.to_owned()]);
    }

    #[test]
    fn another_status_is_a_fetch_error_with_its_text() {
        let fetch = FakeFetch::answering(Err(FetchError::Http { status: 403 }));
        let error = check(&fetch, version("0.1.0")).unwrap_err();
        assert_eq!(
            error,
            UpdateError::Fetch("the server answered with status 403".to_owned())
        );
        assert_eq!(
            error.to_string(),
            "could not reach GitHub: the server answered with status 403"
        );
    }

    #[test]
    fn a_network_failure_is_a_fetch_error_with_its_text() {
        let fetch = FakeFetch::answering(Err(FetchError::Network("timed out".to_owned())));
        assert_eq!(
            check(&fetch, version("0.1.0")),
            Err(UpdateError::Fetch(
                "cannot reach the server: timed out".to_owned()
            ))
        );
    }

    #[test]
    fn a_body_that_is_not_json_comes_back_as_is() {
        let fetch = FakeFetch::answering(Ok("{"));
        assert_eq!(
            check(&fetch, version("0.1.0")),
            Err(UpdateError::BadRelease("not JSON".to_owned()))
        );
    }
}
