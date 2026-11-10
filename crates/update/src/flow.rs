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

/// Downloads and checks `release`'s program, puts it in place of the running one while keeping
/// the old one aside, removes the downloaded copy, and leaves the note the next start reads.
///
/// The first failure returns and the later steps do not run.
pub fn install_release(
    fetch: &dyn Fetch,
    release: &Release,
    here: &Here<'_>,
    update_dir: &Path,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<(), UpdateError> {
    let downloaded = download(
        fetch,
        release,
        here.platform,
        here.public_key,
        update_dir,
        progress,
    )?;
    let previous = update_dir.join(PREVIOUS_DIR);
    install(&downloaded, here.target, Some(&previous))?;
    // The program is in place, so a copy that cannot be removed is not worth refusing the update.
    drop(fs::remove_file(&downloaded));
    pending::write(
        update_dir,
        &Pending {
            from: here.running,
            to: release.version,
            program: here.target.program().to_path_buf(),
            stage: Stage::Installed,
            restart: false,
        },
    )
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::fs;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::PathBuf;

    use mop_sde::{Fetch, FetchError};
    use tempfile::TempDir;

    use super::{Here, PREVIOUS_DIR, install_release};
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
}
