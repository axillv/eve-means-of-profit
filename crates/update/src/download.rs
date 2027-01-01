//! Downloading a release's program file and checking it before it is kept.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::ops::ControlFlow;
use std::path::{Component, Path, PathBuf};

use flate2::read::GzDecoder;
use mop_sde::{Fetch, FetchError};

use crate::release::{Asset, Platform, Release, plain_folder};
use crate::verify::{self, Expected};
use crate::{UpdateError, Version};

/// The largest program file the app downloads: 200 MiB.
pub const MAX_PROGRAM_BYTES: u64 = 209_715_200;
/// The largest signature file: 4 KiB.
pub const MAX_SIGNATURE_BYTES: usize = 4096;
/// The program's file name inside the plain Linux archive's folder.
const ARCHIVE_PROGRAM: &str = "eve-means-of-profit";
/// How much an archive may unpack to beyond its largest program: headers, padding and the folder.
const ARCHIVE_SLACK_BYTES: u64 = 1_048_576;

/// Downloads `release`'s program file for `platform` into `dir`, checks its size and signature,
/// and returns the path of the kept file. For [`Platform::LinuxPlain`] the file is an archive, and
/// the kept file is the program unpacked from it.
///
/// The download goes to a `.part` file first. On any failure after the signature was fetched, the
/// `.part` files are removed, so a failed or refused download leaves nothing behind.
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
        .and_then(|bytes| match platform {
            Platform::LinuxPlain => keep_unpacked(&bytes, release.version, &part, dir),
            Platform::Windows | Platform::LinuxAppImage | Platform::MacApp => {
                replace(&part, &target).map(|()| target)
            }
        });
    result.map_err(|error| discard(&part, error))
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

/// Reads the `.part` file back, checks it against the release and returns the checked bytes.
fn check_program(
    part: &Path,
    signature: &str,
    public_key: &str,
    version: &Version,
    program: &Asset,
) -> Result<Vec<u8>, UpdateError> {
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
    )?;
    Ok(bytes)
}

/// Unpacks the program from a checked archive's `bytes` into `dir` and removes the archive's `.part`
/// file. Nothing is written until the whole archive has been read and accepted.
fn keep_unpacked(
    bytes: &[u8],
    version: Version,
    archive: &Path,
    dir: &Path,
) -> Result<PathBuf, UpdateError> {
    let folder = plain_folder(version);
    let program = program_from_archive(bytes, &folder, MAX_PROGRAM_BYTES)?;
    let part = dir.join(format!("{folder}.part"));
    let target = dir.join(folder);
    fs::write(&part, program)
        .map_err(|error| io_error(&part, &error))
        .and_then(|()| replace(&part, &target))
        .map_err(|error| discard(&part, error))?;
    // The program is kept, so an archive that cannot be removed is not worth refusing the update.
    drop(fs::remove_file(archive));
    Ok(target)
}

/// The program's bytes from the gzipped tar `bytes`, which must hold it as one regular file at
/// `<folder>/eve-means-of-profit`. No other entry is taken out, and no entry's path is used to
/// write anything.
fn program_from_archive(
    bytes: &[u8],
    folder: &str,
    max_program: u64,
) -> Result<Vec<u8>, UpdateError> {
    let mut unpacked = Bounded {
        inner: GzDecoder::new(bytes),
        left: max_program.saturating_add(ARCHIVE_SLACK_BYTES),
        over: false,
    };
    let result = read_program(&mut unpacked, folder, max_program).and_then(|program| {
        // The gzip stream's length and checksum are checked only at its very end.
        io::copy(&mut unpacked, &mut io::sink()).map_err(|error| unreadable(&error))?;
        Ok(program)
    });
    if unpacked.over {
        return Err(bad_archive("it unpacks to more than the app accepts"));
    }
    result
}

/// Goes through the archive's entries and returns the program's bytes.
fn read_program(
    unpacked: &mut dyn Read,
    folder: &str,
    max_program: u64,
) -> Result<Vec<u8>, UpdateError> {
    let wanted = Path::new(folder).join(ARCHIVE_PROGRAM);
    let mut archive = tar::Archive::new(unpacked);
    let mut program = None;
    for entry in archive.entries().map_err(|error| unreadable(&error))? {
        let mut entry = entry.map_err(|error| unreadable(&error))?;
        let path = entry.path().map_err(|error| unreadable(&error))?;
        let stays_inside = path
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir));
        if !stays_inside {
            return Err(bad_archive("an entry's path leads outside the archive"));
        }
        if path != wanted {
            continue;
        }
        drop(path);
        if program.is_some() {
            return Err(bad_archive("it holds the program twice"));
        }
        if !entry.header().entry_type().is_file() {
            return Err(bad_archive("the program is not a regular file"));
        }
        let size = entry.size();
        if size > max_program {
            return Err(bad_archive("the program is larger than the app accepts"));
        }
        let mut bytes = Vec::new();
        entry
            .by_ref()
            .take(max_program)
            .read_to_end(&mut bytes)
            .map_err(|error| unreadable(&error))?;
        if u64::try_from(bytes.len()) != Ok(size) {
            return Err(bad_archive("the program is cut short"));
        }
        program = Some(bytes);
    }
    program.ok_or_else(|| bad_archive("it has no program"))
}

fn bad_archive(why: &str) -> UpdateError {
    UpdateError::BadArchive(why.to_owned())
}

fn unreadable(error: &io::Error) -> UpdateError {
    UpdateError::BadArchive(format!("it cannot be read: {error}"))
}

/// A reader that fails, rather than ends, once more than `left` bytes come out of it. An early end
/// would look to the archive reader like the archive's own end.
struct Bounded<R> {
    inner: R,
    left: u64,
    over: bool,
}

impl<R: Read> Read for Bounded<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let got = self.inner.read(buf)?;
        // A usize never exceeds u64 on the systems the app is built for.
        match self
            .left
            .checked_sub(u64::try_from(got).unwrap_or(u64::MAX))
        {
            Some(left) => {
                self.left = left;
                Ok(got)
            }
            None => {
                self.over = true;
                Err(io::Error::other("the archive unpacks to too much"))
            }
        }
    }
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

    use super::{
        MAX_PROGRAM_BYTES, MAX_SIGNATURE_BYTES, discard, download, program_from_archive, replace,
    };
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

    const FOLDER: &str = "eve-means-of-profit-0.2.0-linux-x86_64";
    const ARCHIVE: &str = "eve-means-of-profit-0.2.0-linux-x86_64.tar.gz";
    const PROGRAM: &str = "eve-means-of-profit-0.2.0-linux-x86_64/eve-means-of-profit";

    /// One entry of a test archive. The name is written into the header as it is, so that names a
    /// careful writer refuses can be tested.
    struct Item<'a> {
        name: &'a str,
        kind: tar::EntryType,
        size: u64,
        data: &'a [u8],
    }

    fn file<'a>(name: &'a str, data: &'a [u8]) -> Item<'a> {
        Item {
            name,
            kind: tar::EntryType::Regular,
            size: data.len() as u64,
            data,
        }
    }

    fn other(name: &str, kind: tar::EntryType) -> Item<'_> {
        Item {
            name,
            kind,
            size: 0,
            data: b"",
        }
    }

    fn folder_entry() -> Item<'static> {
        other(
            "eve-means-of-profit-0.2.0-linux-x86_64/",
            tar::EntryType::Directory,
        )
    }

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    fn header(item: &Item<'_>) -> tar::Header {
        let mut header = tar::Header::new_gnu();
        for (slot, byte) in header.as_old_mut().name.iter_mut().zip(item.name.bytes()) {
            *slot = byte;
        }
        header.set_entry_type(item.kind);
        header.set_mode(0o755);
        header.set_size(item.size);
        if item.kind == tar::EntryType::Symlink || item.kind == tar::EntryType::Link {
            header.set_link_name("/bin/sh").unwrap();
        }
        header.set_cksum();
        header
    }

    fn tar_gz(items: &[Item<'_>]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for item in items {
            builder.append(&header(item), item.data).unwrap();
        }
        gzip(&builder.into_inner().unwrap())
    }

    /// The archive as `tar -czf <name> <folder>` writes it: the folder, then the program.
    fn good_archive() -> Vec<u8> {
        tar_gz(&[folder_entry(), file(PROGRAM, BYTES)])
    }

    fn plain_release(size: u64) -> Release {
        Release {
            version: version("0.2.0"),
            notes: String::new(),
            assets: vec![
                Asset {
                    name: ARCHIVE.to_owned(),
                    size,
                    url: "https://example.invalid/program".to_owned(),
                },
                Asset {
                    name: signature_name(ARCHIVE),
                    size: 331,
                    url: "https://example.invalid/signature".to_owned(),
                },
            ],
        }
    }

    fn plain_download(
        body: &[u8],
        key: &str,
        signature: String,
        dir: &Path,
    ) -> Result<PathBuf, UpdateError> {
        download(
            &FakeFetch::new(Ok(signature), body),
            &plain_release(body.len() as u64),
            Platform::LinuxPlain,
            key,
            dir,
            &mut |_done, _total| {},
        )
    }

    /// The error for a correctly signed archive, which must leave the folder empty.
    fn refused(body: &[u8]) -> UpdateError {
        let dir = TempDir::new().unwrap();
        let (key, signature) = signed(body, &trusted_comment(version("0.2.0"), ARCHIVE));
        let error = plain_download(body, &key, signature, dir.path()).unwrap_err();
        assert_empty(dir.path());
        error
    }

    fn bad(why: &str) -> UpdateError {
        UpdateError::BadArchive(why.to_owned())
    }

    fn assert_unreadable(error: UpdateError) {
        let UpdateError::BadArchive(why) = error else {
            panic!("expected BadArchive, got {error:?}");
        };
        assert!(why.starts_with("it cannot be read: "), "{why:?}");
    }

    fn names(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    #[test]
    fn a_signed_archive_keeps_only_the_program_byte_for_byte() {
        let dir = TempDir::new().unwrap();
        let program: Vec<u8> = (0..=u8::MAX).cycle().take(100_000).collect();
        let body = tar_gz(&[folder_entry(), file(PROGRAM, &program)]);
        let (key, signature) = signed(&body, &trusted_comment(version("0.2.0"), ARCHIVE));

        let path = plain_download(&body, &key, signature, dir.path()).unwrap();

        assert_eq!(path, dir.path().join(FOLDER));
        assert_eq!(fs::read(&path).unwrap(), program);
        assert_eq!(names(dir.path()), vec![FOLDER.to_owned()]);
    }

    #[test]
    fn an_older_unpacked_program_is_replaced() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join(FOLDER), b"older").unwrap();
        let body = good_archive();
        let (key, signature) = signed(&body, &trusted_comment(version("0.2.0"), ARCHIVE));

        let path = plain_download(&body, &key, signature, dir.path()).unwrap();

        assert_eq!(fs::read(path).unwrap(), BYTES);
        assert_eq!(names(dir.path()), vec![FOLDER.to_owned()]);
    }

    #[test]
    fn a_program_that_cannot_be_kept_leaves_no_part_files() {
        let dir = TempDir::new().unwrap();
        fs::create_dir(dir.path().join(FOLDER)).unwrap();
        let body = good_archive();
        let (key, signature) = signed(&body, &trusted_comment(version("0.2.0"), ARCHIVE));

        let result = plain_download(&body, &key, signature, dir.path());

        assert!(matches!(result, Err(UpdateError::Io(_))), "{result:?}");
        assert_eq!(names(dir.path()), vec![FOLDER.to_owned()]);
    }

    #[test]
    fn an_archive_without_the_program_is_refused() {
        for items in [
            vec![],
            vec![folder_entry()],
            vec![file("eve-means-of-profit", BYTES)],
            vec![file(
                "eve-means-of-profit-0.1.0-linux-x86_64/eve-means-of-profit",
                BYTES,
            )],
        ] {
            assert_eq!(refused(&tar_gz(&items)), bad("it has no program"));
        }
    }

    #[test]
    fn an_archive_with_the_program_twice_is_refused() {
        let body = tar_gz(&[file(PROGRAM, BYTES), file(PROGRAM, b"another")]);
        assert_eq!(refused(&body), bad("it holds the program twice"));
    }

    #[test]
    fn a_program_that_is_not_a_regular_file_is_refused() {
        for kind in [
            tar::EntryType::Symlink,
            tar::EntryType::Link,
            tar::EntryType::Directory,
            tar::EntryType::Fifo,
        ] {
            let body = tar_gz(&[folder_entry(), other(PROGRAM, kind)]);
            assert_eq!(
                refused(&body),
                bad("the program is not a regular file"),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn any_entry_that_leads_outside_is_refused() {
        for name in [
            "/etc/passwd",
            "../escaped",
            "eve-means-of-profit-0.2.0-linux-x86_64/../../escaped",
        ] {
            let why = bad("an entry's path leads outside the archive");
            let before = tar_gz(&[file(name, b"x"), file(PROGRAM, BYTES)]);
            assert_eq!(refused(&before), why, "{name}");
            let after = tar_gz(&[file(PROGRAM, BYTES), file(name, b"x")]);
            assert_eq!(refused(&after), why, "{name}");
        }
    }

    #[test]
    fn a_header_that_announces_too_large_a_program_is_refused() {
        let body = tar_gz(&[Item {
            name: PROGRAM,
            kind: tar::EntryType::Regular,
            size: MAX_PROGRAM_BYTES + 1,
            data: b"",
        }]);
        assert_eq!(
            refused(&body),
            bad("the program is larger than the app accepts")
        );
    }

    #[test]
    fn the_program_limit_is_exact() {
        let body = good_archive();
        assert_eq!(program_from_archive(&body, FOLDER, 11), Ok(BYTES.to_vec()));
        assert_eq!(
            program_from_archive(&body, FOLDER, 10),
            Err(bad("the program is larger than the app accepts"))
        );
    }

    #[test]
    fn an_archive_that_unpacks_to_too_much_is_refused() {
        let zeros = vec![0; 2 * 1_048_576];
        let why = Err(bad("it unpacks to more than the app accepts"));

        let beside = tar_gz(&[file(PROGRAM, BYTES), file("zeros", &zeros)]);
        assert_eq!(program_from_archive(&beside, FOLDER, 1_000), why);

        // The same bytes after the archive's end marker.
        let mut builder = tar::Builder::new(Vec::new());
        let program = file(PROGRAM, BYTES);
        builder.append(&header(&program), program.data).unwrap();
        let mut tar_bytes = builder.into_inner().unwrap();
        tar_bytes.extend_from_slice(&zeros);
        assert_eq!(program_from_archive(&gzip(&tar_bytes), FOLDER, 1_000), why);
    }

    #[test]
    fn a_program_cut_short_is_refused() {
        let program = Item {
            name: PROGRAM,
            kind: tar::EntryType::Regular,
            size: 100,
            data: BYTES,
        };
        let mut tar_bytes = header(&program).as_bytes().to_vec();
        tar_bytes.extend_from_slice(BYTES);
        assert_eq!(refused(&gzip(&tar_bytes)), bad("the program is cut short"));
    }

    #[test]
    fn a_truncated_or_damaged_archive_is_refused() {
        let good = good_archive();
        let without = |count: usize| {
            let kept = good.len() - count;
            good.iter().copied().take(kept).collect::<Vec<u8>>()
        };
        // Half a stream, a stream without its length, and one without its whole trailer.
        for cut in [good.len() / 2, 4, 8] {
            assert_unreadable(refused(&without(cut)));
        }
        let mut wrong_checksum = good.clone();
        let index = wrong_checksum.len() - 8;
        wrong_checksum[index] ^= 1;
        assert_unreadable(refused(&wrong_checksum));
    }

    #[test]
    fn signed_garbage_is_refused() {
        assert_unreadable(refused(b"not an archive"));
        assert_unreadable(refused(&gzip(b"not a tar file")));
        assert_unreadable(refused(&gzip(&[b'x'; 1024])));
    }

    #[test]
    fn an_archive_with_a_bad_signature_is_not_unpacked() {
        let dir = TempDir::new().unwrap();
        let body = good_archive();
        let (key, signature) = signed(b"other bytes", &trusted_comment(version("0.2.0"), ARCHIVE));
        assert_eq!(
            plain_download(&body, &key, signature, dir.path()),
            Err(UpdateError::BadSignature)
        );
        assert_empty(dir.path());
    }

    #[test]
    fn an_archive_signed_as_another_file_is_not_unpacked() {
        let dir = TempDir::new().unwrap();
        let body = good_archive();
        let comment = trusted_comment(version("0.2.0"), FILE);
        let (key, signature) = signed(&body, &comment);
        assert_eq!(
            plain_download(&body, &key, signature, dir.path()),
            Err(UpdateError::WrongRelease(comment))
        );
        assert_empty(dir.path());
    }

    #[test]
    fn the_archive_error_text_is_the_promised_one() {
        assert_eq!(
            bad("it has no program").to_string(),
            "the downloaded archive is not a release of the app: it has no program"
        );
    }
}
