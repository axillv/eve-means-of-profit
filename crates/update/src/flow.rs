//! One call that downloads, checks and installs a release, then leaves the note the next start
//! reads.

use std::fs;
use std::path::Path;

use mop_sde::Fetch;

use crate::download::download;
use crate::install::{Target, install};
use crate::pending::{self, Pending, Stage};
use crate::release::{Platform, Release};
use crate::{UpdateError, Version};

/// What the release needs from this computer, passed in so tests choose them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Here<'a> {
    pub running: Version,
    pub platform: Platform,
    pub target: &'a Target,
    pub public_key: &'a str,
}

/// The folder inside the update folder where the replaced program is kept.
pub const PREVIOUS_DIR: &str = "previous";

/// Puts a checked new program in place, optionally keeping the old one in a folder.
type InstallProgram<'a> = dyn FnMut(&Path, &Target, Option<&Path>) -> Result<(), UpdateError> + 'a;

/// Downloads and checks `release`'s program, puts it in place of the running one while keeping
/// the old one aside, removes the downloaded copy, and leaves the note the next start reads.
///
/// A note left by this still-running version for the same program with stage `Installed` or
/// `Starting` (not `RolledBack`) means the installed file is the newer version that was
/// installed and the kept copy is the running one. If that install already put `release`'s
/// version in place, this returns without touching anything.
///
/// The first failure returns and the later steps do not run.
pub fn install_release(
    fetch: &dyn Fetch,
    release: &Release,
    here: &Here<'_>,
    update_dir: &Path,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<(), UpdateError> {
    install_release_using(
        fetch,
        release,
        here,
        update_dir,
        progress,
        &mut |new_program, target, keep_old_in| install(new_program, target, keep_old_in),
    )
}

fn install_release_using(
    fetch: &dyn Fetch,
    release: &Release,
    here: &Here<'_>,
    update_dir: &Path,
    progress: &mut dyn FnMut(u64, u64),
    install_program: &mut InstallProgram<'_>,
) -> Result<(), UpdateError> {
    // A damaged note counts as no note: only a new install replaces it, so refusing would block
    // updates for good.
    let note = match pending::read(update_dir) {
        Ok(note) => note,
        Err(UpdateError::BadPending(_)) => None,
        Err(error) => return Err(error),
    };
    let waiting = note.as_ref().filter(|pending| {
        matches!(pending.stage, Stage::Installed | Stage::Starting)
            && pending.from == here.running
            && pending.program == here.target.program()
    });
    if waiting.is_some_and(|pending| pending.to == release.version) {
        return Ok(());
    }
    let downloaded = download(
        fetch,
        release,
        here.platform,
        here.public_key,
        update_dir,
        progress,
    )?;
    let previous = update_dir.join(PREVIOUS_DIR);
    let written = Pending {
        from: here.running,
        to: release.version,
        program: here.target.program().to_path_buf(),
        stage: Stage::Installed,
        restart: false,
    };
    pending::write(update_dir, &written)?;
    let keep_old_in = if waiting.is_some() {
        None
    } else {
        Some(previous.as_path())
    };
    if let Err(error) = install_program(&downloaded, here.target, keep_old_in) {
        match waiting {
            Some(earlier) => drop(pending::write(update_dir, earlier)),
            None => drop(pending::clear(update_dir)),
        }
        return Err(error);
    }
    // The program is in place, so a copy that cannot be removed is not worth refusing the update.
    drop(fs::remove_file(&downloaded));
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::fs;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::PathBuf;

    use mop_sde::{Fetch, FetchError};
    use tempfile::TempDir;

    use super::{Here, PREVIOUS_DIR, install_release, install_release_using};
    use crate::install::Target;
    use crate::pending::{self, Pending, Stage};
    use crate::release::{Asset, Platform, Release, program_name, signature_name};
    use crate::verify::trusted_comment;
    use crate::{UpdateError, Version};

    const FILE: &str = "eve-means-of-profit-0.2.0-linux-x86_64.AppImage";
    const BYTES: &[u8] = b"new program";

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    fn release() -> Release {
        Release {
            version: version("0.2.0"),
            notes: String::new(),
            assets: vec![
                Asset {
                    name: program_name(version("0.2.0"), Platform::LinuxAppImage),
                    size: BYTES.len() as u64,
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

    /// A `Fetch` that serves one fixed body. Breaking from the progress callback ends the download
    /// as [`FetchError::Cancelled`], like the real client.
    struct FakeFetch {
        signature: RefCell<Option<String>>,
        body: Vec<u8>,
    }

    impl FakeFetch {
        fn new(signature: String, body: &[u8]) -> Self {
            Self {
                signature: RefCell::new(Some(signature)),
                body: body.to_vec(),
            }
        }
    }

    impl Fetch for FakeFetch {
        fn get_text(&self, _url: &str) -> Result<String, FetchError> {
            Ok(self
                .signature
                .borrow_mut()
                .take()
                .expect("the code asks for the text only once"))
        }

        fn download(
            &self,
            _url: &str,
            dest: &mut dyn Write,
            progress: &mut dyn FnMut(u64, Option<u64>) -> ControlFlow<()>,
        ) -> Result<u64, FetchError> {
            dest.write_all(&self.body)
                .map_err(|error| FetchError::Network(error.to_string()))?;
            let got = self.body.len() as u64;
            match progress(got, None) {
                ControlFlow::Break(()) => Err(FetchError::Cancelled),
                ControlFlow::Continue(()) => Ok(got),
            }
        }
    }

    /// A temp folder with `apps/eve.AppImage` holding `b"old"`.
    struct App {
        dir: TempDir,
        program: PathBuf,
    }

    impl App {
        fn new() -> Self {
            let dir = TempDir::new().unwrap();
            let apps = dir.path().join("apps");
            fs::create_dir_all(&apps).unwrap();
            let program = apps.join("eve.AppImage");
            fs::write(&program, b"old").unwrap();
            Self { dir, program }
        }

        fn target(&self) -> Target {
            Target::AppImage(self.program.clone())
        }

        fn update_dir(&self) -> PathBuf {
            self.dir.path().join("update")
        }
    }

    fn here<'a>(target: &'a Target, key: &'a str) -> Here<'a> {
        Here {
            running: version("0.1.0"),
            platform: Platform::LinuxAppImage,
            target,
            public_key: key,
        }
    }

    fn run(app: &App, fetch: &FakeFetch, key: &str) -> Result<(), UpdateError> {
        let target = app.target();
        install_release(
            fetch,
            &release(),
            &here(&target, key),
            &app.update_dir(),
            &mut |_done, _total| {},
        )
    }

    /// A gzipped tar holding `bytes` as one file called `name`.
    fn tar_gz(name: &str, bytes: &[u8]) -> Vec<u8> {
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut builder = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o755);
        header.set_size(bytes.len() as u64);
        builder.append_data(&mut header, name, bytes).unwrap();
        builder.into_inner().unwrap().finish().unwrap()
    }

    fn release_of(version_text: &str, bytes: &[u8]) -> Release {
        release_for(version_text, Platform::LinuxAppImage, bytes)
    }

    fn release_for(version_text: &str, platform: Platform, bytes: &[u8]) -> Release {
        let version = version(version_text);
        let file = program_name(version, platform);
        Release {
            version,
            notes: String::new(),
            assets: vec![
                Asset {
                    name: file.clone(),
                    size: bytes.len() as u64,
                    url: "https://example.invalid/program".to_owned(),
                },
                Asset {
                    name: signature_name(&file),
                    size: 331,
                    url: "https://example.invalid/signature".to_owned(),
                },
            ],
        }
    }

    /// Installs 0.2.0 from the app's 0.1.0 program, leaving the waiting note behind.
    fn install_first_update(app: &App) {
        let (key, signature) = signed(BYTES, &trusted_comment(version("0.2.0"), FILE));
        let fetch = FakeFetch::new(signature, BYTES);
        assert_eq!(run(app, &fetch, &key), Ok(()));
    }

    /// A fetch that counts how often the update asks it for anything.
    struct CountingFetch {
        calls: Cell<usize>,
    }

    impl CountingFetch {
        fn new() -> Self {
            Self {
                calls: Cell::new(0),
            }
        }

        fn calls(&self) -> usize {
            self.calls.get()
        }
    }

    impl Fetch for CountingFetch {
        fn get_text(&self, _url: &str) -> Result<String, FetchError> {
            self.calls.set(self.calls.get() + 1);
            Err(FetchError::Network("unexpected request".to_owned()))
        }

        fn download(
            &self,
            _url: &str,
            _dest: &mut dyn Write,
            _progress: &mut dyn FnMut(u64, Option<u64>) -> ControlFlow<()>,
        ) -> Result<u64, FetchError> {
            self.calls.set(self.calls.get() + 1);
            Err(FetchError::Network("unexpected request".to_owned()))
        }
    }

    #[test]
    fn the_whole_update_downloads_checks_installs_and_leaves_the_note() {
        let app = App::new();
        let (key, signature) = signed(BYTES, &trusted_comment(version("0.2.0"), FILE));
        let fetch = FakeFetch::new(signature, BYTES);

        assert_eq!(run(&app, &fetch, &key), Ok(()));

        assert_eq!(fs::read(&app.program).unwrap(), BYTES);
        let update = app.update_dir();
        assert_eq!(
            fs::read(update.join(PREVIOUS_DIR).join("eve.AppImage")).unwrap(),
            b"old"
        );
        assert_eq!(
            pending::read(&update),
            Ok(Some(Pending {
                from: version("0.1.0"),
                to: version("0.2.0"),
                program: app.program,
                stage: Stage::Installed,
                restart: false,
            }))
        );
        let mut names: Vec<String> = fs::read_dir(&update)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec!["pending.txt".to_owned(), PREVIOUS_DIR.to_owned()]
        );
    }

    #[test]
    fn a_plain_program_updates_from_its_archive() {
        let app = App::new();
        let program = app.program.with_file_name("eve-means-of-profit");
        fs::rename(&app.program, &program).unwrap();
        let folder = "eve-means-of-profit-0.2.0-linux-x86_64";
        let archive = program_name(version("0.2.0"), Platform::LinuxPlain);
        let body = tar_gz(&format!("{folder}/eve-means-of-profit"), BYTES);
        let (key, signature) = signed(&body, &trusted_comment(version("0.2.0"), &archive));
        let fetch = FakeFetch::new(signature, &body);
        let target = Target::LinuxProgram(program.clone());
        let release = release_for("0.2.0", Platform::LinuxPlain, &body);
        let here = Here {
            running: version("0.1.0"),
            platform: target.platform(),
            target: &target,
            public_key: &key,
        };
        let update = app.update_dir();

        let result = install_release(&fetch, &release, &here, &update, &mut |_done, _total| {});

        assert_eq!(result, Ok(()));
        assert_eq!(fs::read(&program).unwrap(), BYTES);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&program).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o755);
        }
        assert_eq!(
            fs::read(update.join(PREVIOUS_DIR).join("eve-means-of-profit")).unwrap(),
            b"old"
        );
        assert_eq!(
            pending::read(&update),
            Ok(Some(Pending {
                from: version("0.1.0"),
                to: version("0.2.0"),
                program,
                stage: Stage::Installed,
                restart: false,
            }))
        );
        let mut names: Vec<String> = fs::read_dir(&update)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec!["pending.txt".to_owned(), PREVIOUS_DIR.to_owned()]
        );
    }

    #[test]
    fn a_refused_download_installs_nothing_and_writes_no_note() {
        let app = App::new();
        let (key, signature) = signed(BYTES, &trusted_comment(version("0.2.0"), FILE));
        let fetch = FakeFetch::new(signature, b"new progran");

        assert_eq!(run(&app, &fetch, &key), Err(UpdateError::BadSignature));

        assert_eq!(fs::read(&app.program).unwrap(), b"old");
        let update = app.update_dir();
        assert!(!update.join("pending.txt").exists());
        assert!(!update.join(PREVIOUS_DIR).exists());
        assert!(!update.join(FILE).exists());
    }

    #[test]
    fn a_failed_install_leaves_the_downloaded_copy_and_no_note() {
        let app = App::new();
        let (key, signature) = signed(BYTES, &trusted_comment(version("0.2.0"), FILE));
        let fetch = FakeFetch::new(signature, BYTES);
        let missing = Target::AppImage(app.dir.path().join("missing/eve.AppImage"));

        let result = install_release(
            &fetch,
            &release(),
            &here(&missing, &key),
            &app.update_dir(),
            &mut |_done, _total| {},
        );

        assert!(matches!(result, Err(UpdateError::Io(_))));
        assert_eq!(fs::read(&app.program).unwrap(), b"old");
        let update = app.update_dir();
        assert!(!update.join("pending.txt").exists());
        assert!(update.join(FILE).exists());
    }

    #[test]
    fn the_second_press_for_the_same_version_changes_nothing() {
        let app = App::new();
        install_first_update(&app);
        let update = app.update_dir();
        let program_before = fs::read(&app.program).unwrap();
        let previous_before = fs::read(update.join(PREVIOUS_DIR).join("eve.AppImage")).unwrap();
        let note_before = fs::read(update.join("pending.txt")).unwrap();
        let target = app.target();

        let fetch = CountingFetch::new();
        let result = install_release(
            &fetch,
            &release(),
            &here(&target, "unused"),
            &update,
            &mut |_done, _total| panic!("the second press must not report progress"),
        );

        assert_eq!(result, Ok(()));
        assert_eq!(fetch.calls(), 0);
        assert_eq!(fs::read(&app.program).unwrap(), program_before);
        assert_eq!(
            fs::read(update.join(PREVIOUS_DIR).join("eve.AppImage")).unwrap(),
            previous_before
        );
        assert_eq!(fs::read(update.join("pending.txt")).unwrap(), note_before);
        assert_eq!(
            pending::read(&update),
            Ok(Some(Pending {
                from: version("0.1.0"),
                to: version("0.2.0"),
                program: app.program,
                stage: Stage::Installed,
                restart: false,
            }))
        );
    }

    #[test]
    fn a_newer_release_while_one_waits_keeps_the_running_copy() {
        let app = App::new();
        install_first_update(&app);
        let newest = b"newest program";
        let release = release_of("0.3.0", newest);
        let file = program_name(version("0.3.0"), Platform::LinuxAppImage);
        let (key, signature) = signed(newest, &trusted_comment(version("0.3.0"), &file));
        let fetch = FakeFetch::new(signature, newest);
        let target = app.target();
        let update = app.update_dir();

        let result = install_release(
            &fetch,
            &release,
            &here(&target, &key),
            &update,
            &mut |_done, _total| {},
        );

        assert_eq!(result, Ok(()));
        assert_eq!(fs::read(&app.program).unwrap(), newest);
        assert_eq!(
            fs::read(update.join(PREVIOUS_DIR).join("eve.AppImage")).unwrap(),
            b"old"
        );
        assert_eq!(
            pending::read(&update),
            Ok(Some(Pending {
                from: version("0.1.0"),
                to: version("0.3.0"),
                program: app.program,
                stage: Stage::Installed,
                restart: false,
            }))
        );
        assert!(!update.join(file).exists());
    }

    #[test]
    fn the_second_press_for_the_same_version_while_starting_changes_nothing() {
        let app = App::new();
        install_first_update(&app);
        let update = app.update_dir();
        let starting = Pending {
            from: version("0.1.0"),
            to: version("0.2.0"),
            program: app.program.clone(),
            stage: Stage::Starting,
            restart: false,
        };
        pending::write(&update, &starting).unwrap();
        let program_before = fs::read(&app.program).unwrap();
        let previous_before = fs::read(update.join(PREVIOUS_DIR).join("eve.AppImage")).unwrap();
        let note_before = fs::read(update.join("pending.txt")).unwrap();
        let target = app.target();

        let fetch = CountingFetch::new();
        let result = install_release(
            &fetch,
            &release(),
            &here(&target, "unused"),
            &update,
            &mut |_done, _total| panic!("the second press must not report progress"),
        );

        assert_eq!(result, Ok(()));
        assert_eq!(fetch.calls(), 0);
        assert_eq!(fs::read(&app.program).unwrap(), program_before);
        assert_eq!(
            fs::read(update.join(PREVIOUS_DIR).join("eve.AppImage")).unwrap(),
            previous_before
        );
        assert_eq!(fs::read(update.join("pending.txt")).unwrap(), note_before);
        assert_eq!(pending::read(&update), Ok(Some(starting)));
    }

    #[test]
    fn a_newer_release_while_starting_keeps_the_running_copy() {
        let app = App::new();
        install_first_update(&app);
        let update = app.update_dir();
        pending::write(
            &update,
            &Pending {
                from: version("0.1.0"),
                to: version("0.2.0"),
                program: app.program.clone(),
                stage: Stage::Starting,
                restart: false,
            },
        )
        .unwrap();
        let newest = b"newest program";
        let release = release_of("0.3.0", newest);
        let file = program_name(version("0.3.0"), Platform::LinuxAppImage);
        let (key, signature) = signed(newest, &trusted_comment(version("0.3.0"), &file));
        let fetch = FakeFetch::new(signature, newest);
        let target = app.target();

        let result = install_release(
            &fetch,
            &release,
            &here(&target, &key),
            &update,
            &mut |_done, _total| {},
        );

        assert_eq!(result, Ok(()));
        assert_eq!(fs::read(&app.program).unwrap(), newest);
        assert_eq!(
            fs::read(update.join(PREVIOUS_DIR).join("eve.AppImage")).unwrap(),
            b"old"
        );
        assert_eq!(
            pending::read(&update),
            Ok(Some(Pending {
                from: version("0.1.0"),
                to: version("0.3.0"),
                program: app.program,
                stage: Stage::Installed,
                restart: false,
            }))
        );
        assert!(!update.join(file).exists());
    }

    #[test]
    fn a_failed_install_puts_the_waiting_note_back() {
        let app = App::new();
        install_first_update(&app);
        let update = app.update_dir();
        let note_before = pending::read(&update).unwrap();
        let text_before = fs::read(update.join("pending.txt")).unwrap();
        fs::remove_dir_all(app.program.parent().unwrap()).unwrap();

        let newest = b"newest program";
        let release = release_of("0.3.0", newest);
        let file = program_name(version("0.3.0"), Platform::LinuxAppImage);
        let (key, signature) = signed(newest, &trusted_comment(version("0.3.0"), &file));
        let fetch = FakeFetch::new(signature, newest);
        let target = app.target();
        let result = install_release(
            &fetch,
            &release,
            &here(&target, &key),
            &update,
            &mut |_done, _total| {},
        );

        assert!(matches!(result, Err(UpdateError::Io(_))));
        assert_eq!(pending::read(&update), Ok(note_before));
        assert_eq!(fs::read(update.join("pending.txt")).unwrap(), text_before);
        assert_eq!(
            fs::read(update.join(PREVIOUS_DIR).join("eve.AppImage")).unwrap(),
            b"old"
        );
    }

    #[test]
    fn a_waiting_note_for_another_program_path_is_not_waiting() {
        let app = App::new();
        let update = app.update_dir();
        pending::write(
            &update,
            &Pending {
                from: version("0.1.0"),
                to: version("0.2.0"),
                program: app.dir.path().join("apps/other.AppImage"),
                stage: Stage::Installed,
                restart: false,
            },
        )
        .unwrap();
        let (key, signature) = signed(BYTES, &trusted_comment(version("0.2.0"), FILE));
        let fetch = FakeFetch::new(signature, BYTES);

        assert_eq!(run(&app, &fetch, &key), Ok(()));

        assert_eq!(fs::read(&app.program).unwrap(), BYTES);
        assert_eq!(
            fs::read(update.join(PREVIOUS_DIR).join("eve.AppImage")).unwrap(),
            b"old"
        );
        assert_eq!(
            pending::read(&update),
            Ok(Some(Pending {
                from: version("0.1.0"),
                to: version("0.2.0"),
                program: app.program,
                stage: Stage::Installed,
                restart: false,
            }))
        );
    }

    #[test]
    fn the_note_is_on_disk_when_the_install_runs() {
        let app = App::new();
        let (key, signature) = signed(BYTES, &trusted_comment(version("0.2.0"), FILE));
        let fetch = FakeFetch::new(signature, BYTES);
        let target = app.target();
        let update = app.update_dir();
        let expected = Pending {
            from: version("0.1.0"),
            to: version("0.2.0"),
            program: app.program,
            stage: Stage::Installed,
            restart: false,
        };
        let mut seen = None;

        let result = install_release_using(
            &fetch,
            &release(),
            &here(&target, &key),
            &update,
            &mut |_done, _total| {},
            &mut |_new, _target, _keep| {
                seen = Some(pending::read(&update));
                Err(UpdateError::Io("install stopped".to_owned()))
            },
        );

        assert_eq!(result, Err(UpdateError::Io("install stopped".to_owned())));
        assert_eq!(seen, Some(Ok(Some(expected))));
        assert_eq!(pending::read(&update), Ok(None));
    }

    #[test]
    fn a_damaged_note_does_not_stop_the_update() {
        let app = App::new();
        let update = app.update_dir();
        fs::create_dir_all(&update).unwrap();
        let text = "from 0.1.0\nto 0.2.0\nprogram /p\nstage done\nrestart no\n";
        fs::write(update.join("pending.txt"), text).unwrap();
        let (key, signature) = signed(BYTES, &trusted_comment(version("0.2.0"), FILE));
        let fetch = FakeFetch::new(signature, BYTES);

        assert_eq!(run(&app, &fetch, &key), Ok(()));

        assert_eq!(fs::read(&app.program).unwrap(), BYTES);
        assert_eq!(
            fs::read(update.join(PREVIOUS_DIR).join("eve.AppImage")).unwrap(),
            b"old"
        );
        assert_eq!(
            pending::read(&update),
            Ok(Some(Pending {
                from: version("0.1.0"),
                to: version("0.2.0"),
                program: app.program,
                stage: Stage::Installed,
                restart: false,
            }))
        );
    }

    #[test]
    fn a_going_back_note_is_not_a_waiting_note() {
        let app = App::new();
        let update = app.update_dir();
        pending::write(
            &update,
            &Pending {
                from: version("0.1.0"),
                to: version("0.2.0"),
                program: app.program.clone(),
                stage: Stage::GoingBack,
                restart: false,
            },
        )
        .unwrap();
        let (key, signature) = signed(BYTES, &trusted_comment(version("0.2.0"), FILE));
        let fetch = FakeFetch::new(signature, BYTES);

        assert_eq!(run(&app, &fetch, &key), Ok(()));

        assert_eq!(fs::read(&app.program).unwrap(), BYTES);
        assert_eq!(
            pending::read(&update),
            Ok(Some(Pending {
                from: version("0.1.0"),
                to: version("0.2.0"),
                program: app.program,
                stage: Stage::Installed,
                restart: false,
            }))
        );
    }

    #[test]
    fn a_note_that_cannot_be_read_as_a_file_stops_before_any_download() {
        let app = App::new();
        let update = app.update_dir();
        fs::create_dir_all(update.join("pending.txt")).unwrap();
        let target = app.target();
        let fetch = CountingFetch::new();

        let result = install_release(
            &fetch,
            &release(),
            &here(&target, "unused"),
            &update,
            &mut |_done, _total| panic!("an unreadable note must stop before progress"),
        );

        assert!(matches!(result, Err(UpdateError::Io(_))));
        assert_eq!(fetch.calls(), 0);
        assert_eq!(fs::read(&app.program).unwrap(), b"old");
    }
}
