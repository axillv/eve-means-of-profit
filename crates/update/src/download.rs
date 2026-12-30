//! Downloading a release's program file and checking it before it is kept.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use mop_sde::{Fetch, FetchError};

use crate::release::{Asset, Platform, Release};
use crate::verify::{self, Expected};
use crate::{UpdateError, Version};

/// The largest program file the app downloads: 200 MiB.
pub const MAX_PROGRAM_BYTES: u64 = 209_715_200;
/// The largest signature file: 4 KiB.
pub const MAX_SIGNATURE_BYTES: usize = 4096;

/// Downloads `release`'s program file for `platform` into `dir`, checks its size and signature,
/// and returns the path of the kept file.
///
/// The program goes to a `.part` file first. On any failure after the signature was fetched, the
/// `.part` file is removed, so a failed or refused download leaves nothing behind.
pub fn download(
    fetch: &dyn Fetch,
    release: &Release,
    platform: Platform,
    public_key: &str,
    dir: &Path,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<PathBuf, UpdateError> {
    let (program, signature) = release.files_for(platform)?;
    if program.size > MAX_PROGRAM_BYTES {
        return Err(UpdateError::TooLarge { size: program.size });
    }
    let signature_text = fetch
        .get_text(&signature.url)
        .map_err(|error| UpdateError::Fetch(error.to_string()))?;
    if signature_text.len() > MAX_SIGNATURE_BYTES {
        return Err(UpdateError::BadSignature);
    }
    fs::create_dir_all(dir).map_err(|error| io_error(dir, &error))?;
    let part = dir.join(format!("{}.part", program.name));
    let target = dir.join(&program.name);
    let result = fetch_program(fetch, program, &part, progress)
        .and_then(|()| {
            check_program(
                &part,
                &signature_text,
                public_key,
                &release.version,
                program,
            )
        })
        .and_then(|()| replace(&part, &target));
    match result {
        Ok(()) => Ok(target),
        Err(error) => Err(discard(&part, error)),
    }
}

/// Writes the program to `part`, stopping when more bytes arrive than the release announced.
fn fetch_program(
    fetch: &dyn Fetch,
    program: &Asset,
    part: &Path,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<(), UpdateError> {
    let file = File::create(part).map_err(|error| io_error(part, &error))?;
    let mut sink = FileSink { file, error: None };
    let size = program.size;
    let mut track = |done: u64, _total: Option<u64>| {
        progress(done, size);
        if done > size {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let result = fetch.download(&program.url, &mut sink, &mut track);
    let write_error = sink.error.take();
    drop(sink);
    match result {
        Ok(got) if got == size => Ok(()),
        Ok(_) | Err(FetchError::Cancelled) => Err(part_wrong_size(part, size)),
        Err(error) => match write_error {
            Some(source) => Err(io_error(part, &source)),
            None => Err(UpdateError::Fetch(error.to_string())),
        },
    }
}

/// Reads the `.part` file back and checks it against the release.
fn check_program(
    part: &Path,
    signature: &str,
    public_key: &str,
    version: &Version,
    program: &Asset,
) -> Result<(), UpdateError> {
    let mut file = File::open(part).map_err(|error| io_error(part, &error))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|error| io_error(part, &error))?;
    verify::check_file(
        &bytes,
        signature,
        public_key,
        &Expected {
            version: *version,
            file: program.name.as_str(),
            size: program.size,
        },
    )
}

/// The `WrongSize` error for `part`, or its file error when its length cannot be read.
fn part_wrong_size(part: &Path, expected: u64) -> UpdateError {
    match fs::metadata(part) {
        Ok(metadata) => UpdateError::WrongSize {
            expected,
            got: metadata.len(),
        },
        Err(error) => io_error(part, &error),
    }
}

/// Renames `part` to `target`, replacing an older file where the platform needs help.
fn replace(part: &Path, target: &Path) -> Result<(), UpdateError> {
    match fs::rename(part, target) {
        Ok(()) => Ok(()),
        Err(_) if target.exists() => {
            fs::remove_file(target).map_err(|error| io_error(target, &error))?;
            fs::rename(part, target).map_err(|error| io_error(part, &error))
        }
        Err(error) => Err(io_error(part, &error)),
    }
}

/// Removes the `.part` file after a failure. A file that is not there is fine.
fn discard(part: &Path, error: UpdateError) -> UpdateError {
    match fs::remove_file(part) {
        Ok(()) => error,
        Err(source) if source.kind() == io::ErrorKind::NotFound => error,
        Err(source) => io_error(part, &source),
    }
}

/// The file the program is written to. A write error is kept whole, so the caller can report it as
/// the file's error and not as a network one.
struct FileSink {
    file: File,
    error: Option<io::Error>,
}

impl Write for FileSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self.file.write(buf) {
            Ok(written) => Ok(written),
            Err(source) => {
                let copy = io::Error::new(source.kind(), source.to_string());
                self.error = Some(source);
                Err(copy)
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

fn io_error(path: &Path, error: &io::Error) -> UpdateError {
    UpdateError::Io(format!("{}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::fs;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::{Path, PathBuf};

    use mop_sde::{Fetch, FetchError};
    use tempfile::TempDir;

    use super::{MAX_PROGRAM_BYTES, MAX_SIGNATURE_BYTES, discard, download, replace};
    use crate::release::{Asset, Platform, Release, program_name, signature_name};
    use crate::verify::trusted_comment;
    use crate::{UpdateError, Version};

    const FILE: &str = "eve-means-of-profit-0.2.0-linux-x86_64.AppImage";
    const BYTES: &[u8] = b"new program";

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    fn release(size: u64) -> Release {
        Release {
            version: version("0.2.0"),
            notes: String::new(),
            assets: vec![
                Asset {
                    name: program_name(version("0.2.0"), Platform::LinuxAppImage),
                    size,
                    url: "https://example.invalid/program".to_owned(),
                },
                Asset {
                    name: signature_name(FILE),
                    size: 331,
                    url: "https://example.invalid/signature".to_owned(),
                },
            ],
        }
    }

    /// A fresh key pair in memory and a signature over `bytes` with `comment` as the trusted
    /// comment. Returns the public key (base64) and the signature text.
    fn signed(bytes: &[u8], comment: &str) -> (String, String) {
        let keypair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        let signature =
            minisign::sign(Some(&keypair.pk), &keypair.sk, bytes, Some(comment), None).unwrap();
        (keypair.pk.to_base64(), signature.into_string())
    }

    fn release_signature() -> String {
        signed(BYTES, &trusted_comment(version("0.2.0"), FILE)).1
    }

    /// A `Fetch` that records the URLs asked and writes its fixed body in one chunk. Breaking from
    /// the progress callback ends the download as [`FetchError::Cancelled`], like the real client.
    struct FakeFetch {
        signature: RefCell<Option<Result<String, FetchError>>>,
        body: Vec<u8>,
        asked: RefCell<Vec<String>>,
    }

    impl FakeFetch {
        fn new(signature: Result<String, FetchError>, body: &[u8]) -> Self {
            Self {
                signature: RefCell::new(Some(signature)),
                body: body.to_vec(),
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
            self.signature
                .borrow_mut()
                .take()
                .expect("the code asks for the text only once")
        }

        fn download(
            &self,
            url: &str,
            dest: &mut dyn Write,
            progress: &mut dyn FnMut(u64, Option<u64>) -> ControlFlow<()>,
        ) -> Result<u64, FetchError> {
            self.asked.borrow_mut().push(url.to_owned());
            dest.write_all(&self.body)
                .map_err(|error| FetchError::Network(error.to_string()))?;
            let got = self.body.len() as u64;
            match progress(got, None) {
                ControlFlow::Break(()) => Err(FetchError::Cancelled),
                ControlFlow::Continue(()) => Ok(got),
            }
        }
    }

    /// A `Fetch` that writes its fixed body, reports `progress_done` to the progress callback,
    /// and returns `result` as the byte count unless the callback breaks.
    struct ReportedFetch {
        signature: String,
        body: Vec<u8>,
        progress_done: u64,
        result: u64,
    }

    impl Fetch for ReportedFetch {
        fn get_text(&self, _url: &str) -> Result<String, FetchError> {
            Ok(self.signature.clone())
        }

        fn download(
            &self,
            _url: &str,
            dest: &mut dyn Write,
            progress: &mut dyn FnMut(u64, Option<u64>) -> ControlFlow<()>,
        ) -> Result<u64, FetchError> {
            dest.write_all(&self.body)
                .map_err(|error| FetchError::Network(error.to_string()))?;
            match progress(self.progress_done, None) {
                ControlFlow::Break(()) => Err(FetchError::Cancelled),
                ControlFlow::Continue(()) => Ok(self.result),
            }
        }
    }

    fn run(
        fetch: &FakeFetch,
        release: &Release,
        key: &str,
        dir: &Path,
        seen: &mut Vec<(u64, u64)>,
    ) -> Result<PathBuf, UpdateError> {
        download(
            fetch,
            release,
            Platform::LinuxAppImage,
            key,
            dir,
            &mut |done, total| seen.push((done, total)),
        )
    }

    fn assert_empty(dir: &Path) {
        let mut entries = fs::read_dir(dir).unwrap();
        assert!(
            entries.next().is_none(),
            "the folder {dir:?} should be empty"
        );
    }

    #[test]
    fn a_checked_download_is_kept_and_progress_finishes_at_the_size() {
        let dir = TempDir::new().unwrap();
        let (key, signature) = signed(BYTES, &trusted_comment(version("0.2.0"), FILE));
        let fetch = FakeFetch::new(Ok(signature), BYTES);
        let mut seen = Vec::new();
        let path = run(&fetch, &release(11), &key, dir.path(), &mut seen).unwrap();
        assert_eq!(path, dir.path().join(FILE));
        assert_eq!(fs::read(&path).unwrap(), BYTES);
        assert!(!dir.path().join(format!("{FILE}.part")).exists());
        assert_eq!(seen.last(), Some(&(11, 11)));
    }

    #[test]
    fn changed_bytes_are_refused_and_leave_nothing() {
        let dir = TempDir::new().unwrap();
        let (key, signature) = signed(BYTES, &trusted_comment(version("0.2.0"), FILE));
        let fetch = FakeFetch::new(Ok(signature), b"new progran");
        let error = run(&fetch, &release(11), &key, dir.path(), &mut Vec::new()).unwrap_err();
        assert_eq!(error, UpdateError::BadSignature);
        assert!(!dir.path().join(FILE).exists());
        assert!(!dir.path().join(format!("{FILE}.part")).exists());
        assert_empty(dir.path());
    }

    #[test]
    fn more_bytes_than_the_release_says_are_refused_and_leave_nothing() {
        let dir = TempDir::new().unwrap();
        let fetch = FakeFetch::new(Ok(release_signature()), b"new program!");
        let error = run(&fetch, &release(11), "unused", dir.path(), &mut Vec::new()).unwrap_err();
        assert_eq!(
            error,
            UpdateError::WrongSize {
                expected: 11,
                got: 12,
            }
        );
        assert_empty(dir.path());
    }

    #[test]
    fn a_program_at_the_size_limit_is_not_refused_before_the_signature_fetch() {
        let dir = TempDir::new().unwrap();
        let fetch = FakeFetch::new(Err(FetchError::Http { status: 404 }), BYTES);
        let error = run(
            &fetch,
            &release(MAX_PROGRAM_BYTES),
            "unused",
            dir.path(),
            &mut Vec::new(),
        )
        .unwrap_err();
        assert_eq!(
            error,
            UpdateError::Fetch("the server answered with status 404".to_owned())
        );
        assert_eq!(
            fetch.asked(),
            vec!["https://example.invalid/signature".to_owned()]
        );
        assert_empty(dir.path());
    }

    #[test]
    fn a_signature_file_at_the_size_limit_is_checked_after_the_download() {
        let dir = TempDir::new().unwrap();
        let (key, _) = signed(BYTES, &trusted_comment(version("0.2.0"), FILE));
        let at_limit = "x".repeat(MAX_SIGNATURE_BYTES);
        let fetch = FakeFetch::new(Ok(at_limit), BYTES);
        let error = run(&fetch, &release(11), &key, dir.path(), &mut Vec::new()).unwrap_err();
        assert_eq!(error, UpdateError::BadSignature);
        assert_eq!(
            fetch.asked(),
            vec![
                "https://example.invalid/signature".to_owned(),
                "https://example.invalid/program".to_owned(),
            ]
        );
        assert_empty(dir.path());
    }

    #[test]
    fn more_bytes_reported_than_the_release_says_cancel_the_download() {
        let dir = TempDir::new().unwrap();
        let fetch = ReportedFetch {
            signature: "unused".to_owned(),
            body: BYTES.to_vec(),
            progress_done: 12,
            result: 11,
        };
        let error = download(
            &fetch,
            &release(11),
            Platform::LinuxAppImage,
            "unused",
            dir.path(),
            &mut |_done, _total| {},
        )
        .unwrap_err();
        assert_eq!(
            error,
            UpdateError::WrongSize {
                expected: 11,
                got: 11,
            }
        );
        assert_empty(dir.path());
    }

    #[test]
    fn a_reported_byte_count_that_differs_from_the_release_is_refused() {
        let dir = TempDir::new().unwrap();
        let (key, signature) = signed(BYTES, &trusted_comment(version("0.2.0"), FILE));
        let fetch = ReportedFetch {
            signature,
            body: BYTES.to_vec(),
            progress_done: 11,
            result: 10,
        };
        let error = download(
            &fetch,
            &release(11),
            Platform::LinuxAppImage,
            &key,
            dir.path(),
            &mut |_done, _total| {},
        )
        .unwrap_err();
        assert_eq!(
            error,
            UpdateError::WrongSize {
                expected: 11,
                got: 11,
            }
        );
        assert_empty(dir.path());
    }

    #[test]
    fn a_failed_rename_without_a_target_names_the_part_file() {
        let dir = TempDir::new().unwrap();
        let part = dir.path().join("program.part");
        let target = dir.path().join("program");
        let error = replace(&part, &target).unwrap_err();
        let UpdateError::Io(text) = error else {
            panic!("expected Io, got {error:?}");
        };
        assert!(
            text.starts_with(&part.display().to_string()),
            "{text:?} should name {part:?}"
        );
    }

    #[test]
    fn a_failed_rename_removes_an_existing_target_before_retrying() {
        let dir = TempDir::new().unwrap();
        let part = dir.path().join("missing.part");
        let target = dir.path().join("program");
        fs::write(&target, b"old").unwrap();
        let error = replace(&part, &target).unwrap_err();
        let UpdateError::Io(text) = error else {
            panic!("expected Io, got {error:?}");
        };
        assert!(
            text.starts_with(&part.display().to_string()),
            "{text:?} should name {part:?}"
        );
        assert!(
            !target.exists(),
            "the old target should be removed before the retry"
        );
    }

    #[test]
    fn discard_keeps_the_error_when_the_part_is_missing() {
        let dir = TempDir::new().unwrap();
        let part = dir.path().join("missing.part");
        assert_eq!(
            discard(&part, UpdateError::BadSignature),
            UpdateError::BadSignature
        );
    }

    #[test]
    fn discard_reports_a_part_that_cannot_be_removed() {
        let dir = TempDir::new().unwrap();
        let part = dir.path().join("part-folder");
        fs::create_dir(&part).unwrap();
        let error = discard(&part, UpdateError::BadSignature);
        let UpdateError::Io(text) = error else {
            panic!("expected Io, got {error:?}");
        };
        assert!(
            text.starts_with(&part.display().to_string()),
            "{text:?} should name {part:?}"
        );
    }

    #[test]
    fn a_program_above_the_limit_is_refused_before_any_request() {
        let dir = TempDir::new().unwrap();
        let fetch = FakeFetch::new(
            Err(FetchError::Network("unused".to_owned())),
            b"never written",
        );
        let error = run(
            &fetch,
            &release(MAX_PROGRAM_BYTES + 1),
            "unused",
            dir.path(),
            &mut Vec::new(),
        )
        .unwrap_err();
        assert_eq!(error, UpdateError::TooLarge { size: 209_715_201 });
        assert!(fetch.asked().is_empty());
        assert_empty(dir.path());
    }

    #[test]
    fn a_signature_file_that_is_too_long_is_refused_before_the_download() {
        let dir = TempDir::new().unwrap();
        let long = "x".repeat(MAX_SIGNATURE_BYTES + 1);
        let fetch = FakeFetch::new(Ok(long), BYTES);
        let error = run(&fetch, &release(11), "unused", dir.path(), &mut Vec::new()).unwrap_err();
        assert_eq!(error, UpdateError::BadSignature);
        assert_eq!(
            fetch.asked(),
            vec!["https://example.invalid/signature".to_owned()]
        );
        assert_empty(dir.path());
    }

    #[test]
    fn a_failed_signature_fetch_comes_through_as_fetch() {
        let dir = TempDir::new().unwrap();
        let fetch = FakeFetch::new(Err(FetchError::Http { status: 404 }), BYTES);
        let error = run(&fetch, &release(11), "unused", dir.path(), &mut Vec::new()).unwrap_err();
        assert_eq!(
            error,
            UpdateError::Fetch("the server answered with status 404".to_owned())
        );
    }

    #[test]
    fn a_release_without_its_files_is_refused() {
        let dir = TempDir::new().unwrap();
        let fetch = FakeFetch::new(Ok(String::new()), BYTES);
        let empty = Release {
            version: version("0.2.0"),
            notes: String::new(),
            assets: Vec::new(),
        };
        assert_eq!(
            run(&fetch, &empty, "unused", dir.path(), &mut Vec::new()),
            Err(UpdateError::NoFile(FILE.to_owned()))
        );
        assert!(fetch.asked().is_empty());
    }

    #[test]
    fn the_new_error_texts_are_the_promised_ones() {
        assert_eq!(
            UpdateError::TooLarge { size: 209_715_201 }.to_string(),
            "the release file is 209715201 bytes, more than the 200 MiB the app accepts"
        );
        assert_eq!(
            UpdateError::Io("a: nope".to_owned()).to_string(),
            "could not update the app's files: a: nope"
        );
    }
}
