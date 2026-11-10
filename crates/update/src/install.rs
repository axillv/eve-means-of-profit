//! Putting a checked download in place of the running program and keeping the old one aside.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::UpdateError;

/// The program the player started, on this system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// The `.exe` file that was started.
    Windows(PathBuf),
    /// The AppImage file that was started.
    AppImage(PathBuf),
}

impl Target {
    /// The program the player started, on this system.
    pub fn running() -> Result<Target, UpdateError> {
        Target::from_parts(
            cfg!(windows),
            std::env::var_os("APPIMAGE"),
            std::env::current_exe(),
        )
    }

    /// [`Target::running`]'s rule with its inputs passed in, for tests.
    pub fn from_parts(
        windows: bool,
        appimage: Option<OsString>,
        exe: io::Result<PathBuf>,
    ) -> Result<Target, UpdateError> {
        if windows {
            return exe
                .map(Target::Windows)
                .map_err(|error| UpdateError::Io(error.to_string()));
        }
        match appimage {
            Some(path) if Path::new(&path).is_absolute() => {
                Ok(Target::AppImage(PathBuf::from(path)))
            }
            _ => Err(UpdateError::NotARelease),
        }
    }

    /// The file the player started.
    pub fn program(&self) -> &Path {
        match self {
            Target::Windows(path) | Target::AppImage(path) => path,
        }
    }
}

/// Puts `new_program` in place of `target`'s program, first copying the old program into
/// `keep_old_in` when it is given.
///
/// The first failure wins. A failed AppImage replacement removes its `.new` file and leaves the
/// running program as it was.
pub fn install(
    new_program: &Path,
    target: &Target,
    keep_old_in: Option<&Path>,
) -> Result<(), UpdateError> {
    if let Some(dir) = keep_old_in {
        keep_old(target.program(), dir)?;
    }
    match target {
        Target::Windows(_) => replace_running(new_program, target.program()),
        Target::AppImage(program) => install_appimage(new_program, program),
    }
}

/// Copies `program` to `<dir>/<its file name>`, replacing an older kept copy.
fn keep_old(program: &Path, dir: &Path) -> Result<(), UpdateError> {
    fs::create_dir_all(dir).map_err(|error| io_error(dir, &error))?;
    let kept = dir.join(file_name(program)?);
    fs::copy(program, &kept).map_err(|error| io_error(&kept, &error))?;
    Ok(())
}

/// On Windows, lets `self-replace` put `new_program` over the running program.
#[cfg(windows)]
fn replace_running(new_program: &Path, program: &Path) -> Result<(), UpdateError> {
    self_replace::self_replace(new_program)
        .map_err(|error| file_error(program, folder_of(program), &error))
}

/// A copy built for another system cannot replace the program it was started from.
#[cfg(not(windows))]
fn replace_running(_new_program: &Path, _program: &Path) -> Result<(), UpdateError> {
    Err(UpdateError::NotARelease)
}

/// Copies `new_program` beside `program`, makes it executable, and renames it over `program`.
fn install_appimage(new_program: &Path, program: &Path) -> Result<(), UpdateError> {
    let folder = folder_of(program);
    let new_file = folder.join(new_file_name(program)?);
    let result = copy_new(new_program, &new_file, folder).and_then(|()| {
        fs::rename(&new_file, program).map_err(|error| file_error(&new_file, folder, &error))
    });
    if result.is_err() {
        discard_new(&new_file);
    }
    result
}

/// Copies `new_program` to `new_file` and, on Unix, gives it the executable mode.
fn copy_new(new_program: &Path, new_file: &Path, folder: &Path) -> Result<(), UpdateError> {
    fs::copy(new_program, new_file).map_err(|error| file_error(new_file, folder, &error))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(new_file, fs::Permissions::from_mode(0o755))
            .map_err(|error| file_error(new_file, folder, &error))?;
    }
    Ok(())
}

/// Removes the `.new` file after a failed replacement. The first failure is the one reported.
fn discard_new(new_file: &Path) {
    // A cleanup failure has nothing new to tell the player: the replacement error already says
    // what went wrong, and the running program is still the old one.
    drop(fs::remove_file(new_file));
}

/// The file name of `path`, or an error when it has none.
fn file_name(path: &Path) -> Result<&OsStr, UpdateError> {
    path.file_name()
        .ok_or_else(|| UpdateError::Io(format!("{}: has no file name", path.display())))
}

/// The hidden `.new` file that is renamed over `program`.
fn new_file_name(program: &Path) -> Result<OsString, UpdateError> {
    let mut name = OsString::from(".");
    name.push(file_name(program)?);
    name.push(".new");
    Ok(name)
}

/// The folder that holds `path`, or the current folder when it has none.
fn folder_of(path: &Path) -> &Path {
    path.parent().unwrap_or_else(|| Path::new(""))
}

/// The file error for `path`, or the folder error when the system refused to write there.
fn file_error(path: &Path, folder: &Path, error: &io::Error) -> UpdateError {
    if error.kind() == io::ErrorKind::PermissionDenied {
        UpdateError::ReadOnlyFolder(folder.to_path_buf())
    } else {
        io_error(path, error)
    }
}

fn io_error(path: &Path, error: &io::Error) -> UpdateError {
    UpdateError::Io(format!("{}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};

    use tempfile::TempDir;

    use super::{Target, install};
    use crate::UpdateError;

    /// A temp folder with `apps/eve.AppImage` holding `b"old"` and `dl/new` holding `b"new"`.
    struct App {
        dir: TempDir,
        program: PathBuf,
        new_program: PathBuf,
    }

    impl App {
        fn new() -> Self {
            let dir = TempDir::new().unwrap();
            let apps = dir.path().join("apps");
            let dl = dir.path().join("dl");
            fs::create_dir_all(&apps).unwrap();
            fs::create_dir_all(&dl).unwrap();
            let program = apps.join("eve.AppImage");
            fs::write(&program, b"old").unwrap();
            let new_program = dl.join("new");
            fs::write(&new_program, b"new").unwrap();
            Self {
                dir,
                program,
                new_program,
            }
        }

        fn target(&self) -> Target {
            Target::AppImage(self.program.clone())
        }

        fn keep(&self) -> PathBuf {
            self.dir.path().join("keep")
        }
    }

    #[test]
    fn a_checked_download_replaces_the_appimage_and_keeps_the_old_one() {
        let app = App::new();
        let keep = app.keep();
        assert_eq!(
            install(&app.new_program, &app.target(), Some(&keep)),
            Ok(())
        );
        assert_eq!(fs::read(&app.program).unwrap(), b"new");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&app.program).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o755);
        }
        assert_eq!(fs::read(keep.join("eve.AppImage")).unwrap(), b"old");
        assert!(!app.dir.path().join("apps/.eve.AppImage.new").exists());
    }

    #[test]
    fn the_kept_copy_puts_the_old_program_back() {
        let app = App::new();
        let keep = app.keep();
        install(&app.new_program, &app.target(), Some(&keep)).unwrap();
        let kept = keep.join("eve.AppImage");
        assert_eq!(install(&kept, &app.target(), None), Ok(()));
        assert_eq!(fs::read(&app.program).unwrap(), b"old");
        assert!(!app.dir.path().join("apps/.eve.AppImage.new").exists());
    }

    #[test]
    fn a_target_in_a_folder_that_is_not_there_is_an_io_error() {
        let app = App::new();
        let missing = app.dir.path().join("missing");
        let error = install(
            &app.new_program,
            &Target::AppImage(missing.join("eve.AppImage")),
            None,
        )
        .unwrap_err();
        let expected = missing.display().to_string();
        let UpdateError::Io(text) = error else {
            panic!("expected Io, got {error:?}");
        };
        assert!(
            text.starts_with(expected.as_str()),
            "{text:?} should start with {expected:?}"
        );
        assert_eq!(fs::read(&app.new_program).unwrap(), b"new");
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_folder_is_named_and_leaves_the_program_alone() {
        use std::os::unix::fs::PermissionsExt;

        if running_as_root() {
            println!("skipping the read-only folder test: root ignores file modes");
            return;
        }
        let app = App::new();
        let folder = app.program.parent().unwrap();
        fs::set_permissions(folder, fs::Permissions::from_mode(0o555)).unwrap();
        let result = install(&app.new_program, &app.target(), None);
        fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            result,
            Err(UpdateError::ReadOnlyFolder(folder.to_path_buf()))
        );
        assert_eq!(fs::read(&app.program).unwrap(), b"old");
        assert!(!app.dir.path().join("apps/.eve.AppImage.new").exists());
    }

    fn running_as_root() -> bool {
        match std::process::Command::new("id").arg("-u").output() {
            Ok(output) => output.stdout == b"0\n",
            Err(_) => false,
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn a_windows_target_built_for_another_system_is_not_a_release() {
        let app = App::new();
        assert_eq!(
            install(
                &app.new_program,
                &Target::Windows(app.dir.path().join("eve.exe")),
                None,
            ),
            Err(UpdateError::NotARelease)
        );
    }

    #[test]
    fn from_parts_picks_the_running_release_file() {
        let exe = PathBuf::from("/unused");
        assert_eq!(
            Target::from_parts(
                false,
                Some(OsString::from("/home/pilot/Apps/eve.AppImage")),
                Ok(exe.clone()),
            ),
            Ok(Target::AppImage(PathBuf::from(
                "/home/pilot/Apps/eve.AppImage"
            )))
        );
        assert_eq!(
            Target::from_parts(false, Some(OsString::from("eve.AppImage")), Ok(exe.clone())),
            Err(UpdateError::NotARelease)
        );
        assert_eq!(
            Target::from_parts(false, None, Ok(exe)),
            Err(UpdateError::NotARelease)
        );
        assert_eq!(
            Target::from_parts(true, None, Ok(PathBuf::from("C:/Games/eve.exe"))),
            Ok(Target::Windows(PathBuf::from("C:/Games/eve.exe")))
        );
    }

    #[test]
    fn from_parts_turns_an_exe_error_into_io() {
        let error = io::Error::new(io::ErrorKind::NotFound, "gone");
        assert_eq!(
            Target::from_parts(true, None, Err(error)),
            Err(UpdateError::Io("gone".to_owned()))
        );
    }

    #[test]
    fn program_is_the_running_file() {
        assert_eq!(
            Target::Windows(PathBuf::from("eve.exe")).program(),
            Path::new("eve.exe")
        );
        assert_eq!(
            Target::AppImage(PathBuf::from("/opt/eve.AppImage")).program(),
            Path::new("/opt/eve.AppImage")
        );
    }

    #[test]
    fn the_new_error_texts_are_the_promised_ones() {
        assert_eq!(
            UpdateError::NotARelease.to_string(),
            "this copy was not started from a release file, so it cannot update itself"
        );
        assert_eq!(
            UpdateError::ReadOnlyFolder(PathBuf::from("/opt")).to_string(),
            "the app's folder /opt cannot be written to: move the app into a folder of your own, then update again"
        );
    }
}
