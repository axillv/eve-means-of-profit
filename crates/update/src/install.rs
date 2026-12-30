//! Putting a checked download in place of the running program and keeping the old one aside.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::UpdateError;
use crate::release::Platform;

/// The file in the keep folder that names the kept program when it is a plain Linux program. Its
/// content is the kept program's file name.
pub const KEPT_PLAIN: &str = "kept-plain";

/// The system the app is running on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum System {
    Windows,
    Mac,
    Other,
}

/// The program the player started, on this system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// The `.exe` file that was started.
    Windows(PathBuf),
    /// The AppImage file that was started.
    AppImage(PathBuf),
    /// The plain Linux program file that was started.
    LinuxProgram(PathBuf),
    /// The `.app` bundle folder that was started.
    MacApp(PathBuf),
}

impl Target {
    /// The program the player started, on this system.
    pub fn running() -> Result<Target, UpdateError> {
        let system = if cfg!(windows) {
            System::Windows
        } else if cfg!(target_os = "macos") {
            System::Mac
        } else {
            System::Other
        };
        Target::from_parts(
            system,
            std::env::var_os("APPIMAGE"),
            std::env::var_os("APPDIR"),
            std::env::current_exe(),
            std::env::home_dir(),
        )
    }

    /// [`Target::running`]'s rule with its inputs passed in, for tests.
    pub fn from_parts(
        system: System,
        appimage: Option<OsString>,
        appdir: Option<OsString>,
        exe: io::Result<PathBuf>,
        home: Option<PathBuf>,
    ) -> Result<Target, UpdateError> {
        match system {
            System::Windows => exe
                .map(Target::Windows)
                .map_err(|error| UpdateError::Io(error.to_string())),
            System::Mac => {
                let exe = exe.map_err(|error| UpdateError::Io(error.to_string()))?;
                let bundle = mac_bundle_path(&exe).ok_or(UpdateError::NotARelease)?;
                if has_translocation_component(&bundle)
                    || home.is_some_and(|home| bundle.starts_with(home.join("Downloads")))
                {
                    return Err(UpdateError::MoveToApplications);
                }
                Ok(Target::MacApp(bundle))
            }
            System::Other => linux_target(appimage, appdir, exe),
        }
    }

    /// The release file that updates this program.
    pub fn platform(&self) -> Platform {
        match self {
            Target::Windows(_) => Platform::Windows,
            Target::AppImage(_) => Platform::LinuxAppImage,
            Target::LinuxProgram(_) => Platform::LinuxPlain,
            Target::MacApp(_) => Platform::MacApp,
        }
    }

    /// The file or bundle the player started.
    pub fn program(&self) -> &Path {
        match self {
            Target::Windows(path)
            | Target::AppImage(path)
            | Target::LinuxProgram(path)
            | Target::MacApp(path) => path,
        }
    }
}

/// The Linux rule. The AppImage runtime sets `APPIMAGE` to the file that was started and `APPDIR`
/// to the folder it mounted. Programs started from an AppImage inherit both, so `APPIMAGE` is this
/// app's own file only when this program runs from inside `APPDIR`. Otherwise an update would
/// overwrite another app's file.
fn linux_target(
    appimage: Option<OsString>,
    appdir: Option<OsString>,
    exe: io::Result<PathBuf>,
) -> Result<Target, UpdateError> {
    let Some(appimage) = appimage.map(PathBuf::from) else {
        let exe = exe.map_err(|error| UpdateError::Io(error.to_string()))?;
        return plain_program(exe);
    };
    if !appimage.is_absolute() {
        return Err(UpdateError::NotARelease);
    }
    let appdir = appdir.map(PathBuf::from).filter(|dir| dir.is_absolute());
    if let (Some(appdir), Ok(exe)) = (appdir, exe)
        && !lies_inside(&without_deleted_mark(exe.clone()), &appdir)
    {
        return plain_program(exe);
    }
    Ok(Target::AppImage(appimage))
}

/// The plain program at `exe`, which must be an absolute path.
fn plain_program(exe: PathBuf) -> Result<Target, UpdateError> {
    let exe = without_deleted_mark(exe);
    if exe.is_absolute() {
        Ok(Target::LinuxProgram(exe))
    } else {
        Err(UpdateError::NotARelease)
    }
}

/// Whether `path` is inside `folder`, comparing the real paths where they can be resolved.
fn lies_inside(path: &Path, folder: &Path) -> bool {
    let real = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_error| path.to_path_buf());
    real(path).starts_with(real(folder))
}

/// Linux reports a running program whose file was replaced as `<path> (deleted)`. This gives the
/// path without that mark, so a second update in one session still replaces the real file.
#[cfg(unix)]
fn without_deleted_mark(exe: PathBuf) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;

    let mut bytes = exe.into_os_string().into_vec();
    if let Some(length) = bytes.strip_suffix(b" (deleted)").map(<[u8]>::len) {
        bytes.truncate(length);
    }
    PathBuf::from(OsString::from_vec(bytes))
}

/// The same rule where paths are not bytes. Only tests of the Linux rule reach it there.
#[cfg(not(unix))]
fn without_deleted_mark(exe: PathBuf) -> PathBuf {
    let stripped = exe
        .to_str()
        .and_then(|text| text.strip_suffix(" (deleted)"))
        .map(PathBuf::from);
    match stripped {
        Some(path) => path,
        None => exe,
    }
}

/// The `.app` bundle that holds `exe` in its `Contents/MacOS`, or `None` for any other shape.
fn mac_bundle_path(exe: &Path) -> Option<PathBuf> {
    if !exe.is_absolute() {
        return None;
    }
    let file = exe.file_name()?;
    if file == OsStr::new(".") || file == OsStr::new("..") {
        return None;
    }
    let macos = exe.parent()?;
    if macos.file_name()? != OsStr::new("MacOS") {
        return None;
    }
    let contents = macos.parent()?;
    if contents.file_name()? != OsStr::new("Contents") {
        return None;
    }
    let bundle = contents.parent()?;
    let name = bundle.file_name()?.to_str()?;
    if !name.ends_with(".app") || name.len() == ".app".len() {
        return None;
    }
    Some(bundle.to_path_buf())
}

fn has_translocation_component(bundle: &Path) -> bool {
    bundle
        .components()
        .any(|component| component.as_os_str() == OsStr::new("AppTranslocation"))
}

/// Puts `new_program` in place of `target`'s program, first copying the old program into
/// `keep_old_in` when it is given.
///
/// The first failure wins. A failed replacement of an AppImage or a plain Linux program removes its
/// `.new` file and leaves the running program as it was. On Linux the keep folder also records which
/// kind was kept, for [`kept_fits`].
pub fn install(
    new_program: &Path,
    target: &Target,
    keep_old_in: Option<&Path>,
) -> Result<(), UpdateError> {
    match target {
        Target::Windows(_) => {
            keep_if_given(target.program(), keep_old_in)?;
            replace_running(new_program, target.program())
        }
        Target::AppImage(program) => {
            if let Some(dir) = keep_old_in {
                keep_linux(program, dir)?;
                unmark_plain(dir)?;
            }
            replace_by_rename(new_program, program)
        }
        Target::LinuxProgram(program) => {
            if let Some(dir) = keep_old_in {
                keep_linux(program, dir)?;
                mark_plain(dir, file_name(program)?)?;
            }
            replace_by_rename(new_program, program)
        }
        Target::MacApp(bundle) => install_mac(new_program, bundle, keep_old_in),
    }
}

/// Whether the copy called `kept_name` in `keep_dir` is of the same kind as `target`, so that a
/// rollback never puts an AppImage in place of a plain program or the reverse. A copy without the
/// plain mark counts as an AppImage, as older versions kept only those on Linux.
pub fn kept_fits(keep_dir: &Path, kept_name: &OsStr, target: &Target) -> bool {
    let marked_plain = || {
        fs::read(keep_dir.join(KEPT_PLAIN)).is_ok_and(|held| held == kept_name.as_encoded_bytes())
    };
    match target {
        Target::LinuxProgram(_) => marked_plain(),
        Target::AppImage(_) => !marked_plain(),
        Target::Windows(_) | Target::MacApp(_) => true,
    }
}

/// [`keep_old`] for the Linux kinds. A program that has the mark's own name is refused, since the
/// mark would overwrite or remove its kept copy.
fn keep_linux(program: &Path, dir: &Path) -> Result<(), UpdateError> {
    if file_name(program)? == OsStr::new(KEPT_PLAIN) {
        return Err(UpdateError::Io(format!(
            "{}: rename the program, the app uses this name itself",
            program.display()
        )));
    }
    keep_old(program, dir)
}

/// Records in `dir` that the kept copy called `name` is a plain Linux program.
fn mark_plain(dir: &Path, name: &OsStr) -> Result<(), UpdateError> {
    let mark = dir.join(KEPT_PLAIN);
    fs::write(&mark, name.as_encoded_bytes()).map_err(|error| io_error(&mark, &error))
}

/// Removes the plain mark in `dir`; there not being one is fine.
fn unmark_plain(dir: &Path) -> Result<(), UpdateError> {
    let mark = dir.join(KEPT_PLAIN);
    match fs::remove_file(&mark) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_error(&mark, &error)),
    }
}

fn keep_if_given(program: &Path, dir: Option<&Path>) -> Result<(), UpdateError> {
    match dir {
        Some(dir) => keep_old(program, dir),
        None => Ok(()),
    }
}

/// Copies `program` to `<dir>/<its file name>`, replacing an older kept copy.
fn keep_old(program: &Path, dir: &Path) -> Result<(), UpdateError> {
    fs::create_dir_all(dir).map_err(|error| io_error(dir, &error))?;
    let kept = dir.join(file_name(program)?);
    fs::copy(program, &kept).map_err(|error| io_error(&kept, &error))?;
    Ok(())
}

/// On Windows, replaces the running program through a synced copy beside it and a rename, so its
/// path is never left empty.
#[cfg(windows)]
fn replace_running(new_program: &Path, program: &Path) -> Result<(), UpdateError> {
    replace_windows_program(new_program, program)
}

/// A copy built for another system cannot replace the program it was started from.
#[cfg(not(windows))]
fn replace_running(_new_program: &Path, _program: &Path) -> Result<(), UpdateError> {
    Err(UpdateError::NotARelease)
}

/// Replaces `program` with `new_program`: copies the new program to `.<name>.new` beside it and
/// syncs the copy, removes a left-over `.<name>.old`, renames the program to `.<name>.old`, then
/// renames the copy over the program. A failed copy or sync removes the partial `.new`. If the last
/// rename fails, the old program is renamed back; when that rename fails too, the old program is
/// copied back and synced. If that also fails, both `.old` and `.new` are kept and the error names
/// `.old`; `.new` is never removed while the program's path is empty. The first error is reported
/// through `file_error`.
#[cfg_attr(
    not(any(windows, test)),
    expect(dead_code, reason = "used on Windows and by tests on every system")
)]
fn replace_windows_program(new_program: &Path, program: &Path) -> Result<(), UpdateError> {
    replace_windows_program_with(
        new_program,
        program,
        &mut |path| fs::remove_file(path),
        &mut |from, to| fs::rename(from, to),
        &mut copy_and_sync,
    )
}

/// Copies `from` to `to` and syncs `to`.
fn copy_and_sync(from: &Path, to: &Path) -> io::Result<()> {
    fs::copy(from, to)?;
    fs::File::options().write(true).open(to)?.sync_all()
}

#[cfg_attr(
    not(any(windows, test)),
    expect(dead_code, reason = "used on Windows and by tests on every system")
)]
fn replace_windows_program_with(
    new_program: &Path,
    program: &Path,
    remove_old: &mut dyn FnMut(&Path) -> io::Result<()>,
    rename: &mut dyn FnMut(&Path, &Path) -> io::Result<()>,
    copy_old: &mut dyn FnMut(&Path, &Path) -> io::Result<()>,
) -> Result<(), UpdateError> {
    let folder = folder_of(program);
    let new_file = folder.join(hidden_beside(program, ".new")?);
    let old_file = folder.join(hidden_beside(program, ".old")?);
    if let Err(error) =
        copy_and_sync(new_program, &new_file).map_err(|error| file_error(&new_file, folder, &error))
    {
        discard_new(&new_file);
        return Err(error);
    }
    match remove_old(&old_file) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            discard_new(&new_file);
            return Err(file_error(&old_file, folder, &error));
        }
    }
    if let Err(error) = fs::rename(program, &old_file) {
        discard_new(&new_file);
        return Err(file_error(program, folder, &error));
    }
    if let Err(error) = rename(&new_file, program) {
        if rename(&old_file, program).is_err()
            && let Err(copy_error) = copy_old(&old_file, program)
        {
            return Err(io_error(&old_file, &copy_error));
        }
        discard_new(&new_file);
        return Err(file_error(&new_file, folder, &error));
    }
    Ok(())
}

/// Removes the left-over `.<name>.old` beside a Windows program, best effort.
pub fn remove_replaced(target: &Target) {
    let Target::Windows(program) = target else {
        return;
    };
    let Ok(name) = hidden_beside(program, ".old") else {
        return;
    };
    drop(fs::remove_file(folder_of(program).join(name)));
}

/// Copies `new_program` beside `program`, makes it executable, syncs it, and renames it over
/// `program`. The program's path is never left empty.
fn replace_by_rename(new_program: &Path, program: &Path) -> Result<(), UpdateError> {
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

/// Copies `new_program` to `new_file`, on Unix gives it the executable mode, and syncs it.
fn copy_new(new_program: &Path, new_file: &Path, folder: &Path) -> Result<(), UpdateError> {
    fs::copy(new_program, new_file).map_err(|error| file_error(new_file, folder, &error))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(new_file, fs::Permissions::from_mode(0o755))
            .map_err(|error| file_error(new_file, folder, &error))?;
    }
    fs::File::options()
        .write(true)
        .open(new_file)
        .and_then(|file| file.sync_all())
        .map_err(|error| file_error(new_file, folder, &error))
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

/// The hidden file called `.<name><suffix>` beside `program`.
fn hidden_beside(program: &Path, suffix: &str) -> Result<OsString, UpdateError> {
    let mut name = OsString::from(".");
    name.push(file_name(program)?);
    name.push(suffix);
    Ok(name)
}

/// The hidden `.new` file that is renamed over `program`.
fn new_file_name(program: &Path) -> Result<OsString, UpdateError> {
    hidden_beside(program, ".new")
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

#[cfg(target_os = "macos")]
const DITTO: &str = "/usr/bin/ditto";
#[cfg(target_os = "macos")]
const CODESIGN: &str = "/usr/bin/codesign";
#[cfg(target_os = "macos")]
const EPERM: i32 = 1;
#[cfg(target_os = "macos")]
const EACCES: i32 = 13;

/// Replaces the running `.app` bundle with `new_program`, which is a checked zip or a kept app.
#[cfg(target_os = "macos")]
fn install_mac(
    new_program: &Path,
    bundle: &Path,
    keep_old_in: Option<&Path>,
) -> Result<(), UpdateError> {
    let bundle_name = file_name(bundle)?;
    let folder = folder_of(bundle);
    let staging = folder.join(staging_name(bundle_name));
    let result = install_mac_steps(new_program, bundle, &staging, folder, keep_old_in);
    // A cleanup failure has nothing new to tell the player: the update's own result says it all.
    drop(fs::remove_dir_all(&staging));
    result
}

/// A copy built for another system cannot replace the bundle it was started from.
#[cfg(not(target_os = "macos"))]
fn install_mac(
    _new_program: &Path,
    _bundle: &Path,
    _keep_old_in: Option<&Path>,
) -> Result<(), UpdateError> {
    Err(UpdateError::NotARelease)
}

#[cfg(target_os = "macos")]
fn staging_name(bundle_name: &OsStr) -> OsString {
    let mut name = OsString::from(".");
    name.push(bundle_name);
    name.push(".new");
    name
}

#[cfg(target_os = "macos")]
fn install_mac_steps(
    new_program: &Path,
    bundle: &Path,
    staging: &Path,
    folder: &Path,
    keep_old_in: Option<&Path>,
) -> Result<(), UpdateError> {
    prepare_staging(staging, folder)?;
    if let Some(dir) = keep_old_in {
        keep_old_bundle(bundle, dir)?;
    }
    stage_new(new_program, staging)?;
    let new_app = single_app(staging, new_program, folder)?;
    verify_signature(&new_app)?;
    swap_apps(&new_app, bundle, folder)
}

/// Removes a leftover staging folder and creates a fresh one beside the bundle.
#[cfg(target_os = "macos")]
fn prepare_staging(staging: &Path, folder: &Path) -> Result<(), UpdateError> {
    match remove_path(staging) {
        Ok(()) => {}
        Err(error) => return Err(mac_error(staging, folder, &error)),
    }
    fs::create_dir(staging).map_err(|error| mac_error(staging, folder, &error))
}

/// Copies the running bundle into `dir` under its own name, replacing an older kept copy.
#[cfg(target_os = "macos")]
fn keep_old_bundle(bundle: &Path, dir: &Path) -> Result<(), UpdateError> {
    fs::create_dir_all(dir).map_err(|error| io_error(dir, &error))?;
    let kept = dir.join(file_name(bundle)?);
    if let Err(error) = remove_path(&kept) {
        return Err(io_error(&kept, &error));
    }
    let result = run_tool(
        DITTO,
        &[
            OsStr::new("--norsrc"),
            OsStr::new("--noextattr"),
            bundle.as_os_str(),
            kept.as_os_str(),
        ],
        &kept,
    );
    if result.is_err() {
        // Never leave a half-written kept copy behind.
        drop(remove_path(&kept));
    }
    result
}

/// Puts the new app into `staging`: copies a kept app folder, or extracts the checked zip.
#[cfg(target_os = "macos")]
fn stage_new(new_program: &Path, staging: &Path) -> Result<(), UpdateError> {
    let metadata = fs::metadata(new_program).map_err(|error| io_error(new_program, &error))?;
    if metadata.is_dir() {
        let destination = staging.join(file_name(new_program)?);
        run_tool(
            DITTO,
            &[
                OsStr::new("--norsrc"),
                OsStr::new("--noextattr"),
                new_program.as_os_str(),
                destination.as_os_str(),
            ],
            &destination,
        )
    } else {
        run_tool(
            DITTO,
            &[
                OsStr::new("-x"),
                OsStr::new("-k"),
                new_program.as_os_str(),
                staging.as_os_str(),
            ],
            new_program,
        )
    }
}

/// Returns the one real `.app` folder in `staging`.
#[cfg(target_os = "macos")]
fn single_app(staging: &Path, source: &Path, folder: &Path) -> Result<PathBuf, UpdateError> {
    let mut entries = Vec::new();
    let read = fs::read_dir(staging).map_err(|error| mac_error(staging, folder, &error))?;
    for entry in read {
        let entry = entry.map_err(|error| mac_error(staging, folder, &error))?;
        let name = entry.file_name();
        if name.as_os_str() == OsStr::new(".DS_Store") {
            continue;
        }
        entries.push(name);
    }
    let not_one = || {
        UpdateError::Io(format!(
            "{}: does not hold exactly one app",
            source.display()
        ))
    };
    let [name] = entries.as_slice() else {
        return Err(not_one());
    };
    let path = staging.join(name.as_os_str());
    let metadata = fs::symlink_metadata(&path).map_err(|error| mac_error(&path, folder, &error))?;
    let is_app = name
        .to_str()
        .is_some_and(|name| name.ends_with(".app") && name.len() > ".app".len());
    if !metadata.file_type().is_dir() || !is_app {
        return Err(not_one());
    }
    Ok(path)
}

/// Checks the new bundle's code signature, so a broken bundle is never swapped in.
#[cfg(target_os = "macos")]
fn verify_signature(new_app: &Path) -> Result<(), UpdateError> {
    let output = std::process::Command::new(CODESIGN)
        .args([
            OsStr::new("--verify"),
            OsStr::new("--deep"),
            OsStr::new("--strict"),
            new_app.as_os_str(),
        ])
        .output()
        .map_err(|error| io_error(new_app, &error))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(UpdateError::Io(format!(
            "{}: its code signature is broken",
            new_app.display()
        )))
    }
}

/// Swaps the staged app and the running bundle in one system call.
#[cfg(target_os = "macos")]
fn swap_apps(new_app: &Path, bundle: &Path, folder: &Path) -> Result<(), UpdateError> {
    rustix::fs::renameat_with(
        rustix::fs::CWD,
        new_app,
        rustix::fs::CWD,
        bundle,
        rustix::fs::RenameFlags::EXCHANGE,
    )
    .map_err(|error| {
        let error = io::Error::from(error);
        mac_error(bundle, folder, &error)
    })
}

/// Runs `tool` with its arguments passed separately and captures its output.
#[cfg(target_os = "macos")]
fn run_tool(tool: &str, args: &[&OsStr], path: &Path) -> Result<(), UpdateError> {
    let output = std::process::Command::new(tool)
        .args(args)
        .output()
        .map_err(|error| io_error(path, &error))?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(UpdateError::Io(format!(
            "{}: {}",
            path.display(),
            stderr.trim()
        )))
    }
}

/// Removes `path` whether it is a folder, a file or a link; not being there is fine.
#[cfg(target_os = "macos")]
fn remove_path(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// The error for a write or swap failure, naming macOS's refusals in their own words.
#[cfg(target_os = "macos")]
fn mac_error(path: &Path, folder: &Path, error: &io::Error) -> UpdateError {
    match error.raw_os_error() {
        Some(EPERM) => {
            use std::os::macos::fs::MetadataExt;
            const UF_IMMUTABLE: u32 = 0x2;
            const SF_IMMUTABLE: u32 = 0x20000;
            let locked = |candidate: &Path| {
                fs::metadata(candidate)
                    .is_ok_and(|metadata| metadata.st_flags() & (UF_IMMUTABLE | SF_IMMUTABLE) != 0)
            };
            if locked(path) {
                UpdateError::Locked(path.to_path_buf())
            } else if locked(folder) {
                UpdateError::Locked(folder.to_path_buf())
            } else {
                UpdateError::BlockedBySystem
            }
        }
        Some(EACCES) => UpdateError::ReadOnlyFolder(folder.to_path_buf()),
        _ => io_error(path, error),
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    #[cfg(unix)]
    use std::ffi::OsString;
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};

    use tempfile::TempDir;

    use super::{
        System, Target, copy_and_sync, install, kept_fits, remove_replaced,
        replace_windows_program, replace_windows_program_with,
    };
    use crate::UpdateError;
    use crate::release::Platform;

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

    impl App {
        /// The same folder holding a plain program instead of an AppImage.
        fn plain() -> Self {
            let mut app = Self::new();
            let program = app.program.with_file_name("eve-means-of-profit");
            fs::rename(&app.program, &program).unwrap();
            app.program = program;
            app
        }

        fn plain_target(&self) -> Target {
            Target::LinuxProgram(self.program.clone())
        }

        fn new_file(&self) -> PathBuf {
            self.dir.path().join("apps/.eve-means-of-profit.new")
        }
    }

    #[test]
    fn a_plain_program_is_replaced_and_rolled_back() {
        let app = App::plain();
        let keep = app.keep();
        assert_eq!(
            install(&app.new_program, &app.plain_target(), Some(&keep)),
            Ok(())
        );
        assert_eq!(fs::read(&app.program).unwrap(), b"new");
        let kept = keep.join("eve-means-of-profit");
        assert_eq!(fs::read(&kept).unwrap(), b"old");
        assert!(!app.new_file().exists());

        assert_eq!(install(&kept, &app.plain_target(), None), Ok(()));
        assert_eq!(fs::read(&app.program).unwrap(), b"old");
        assert!(!app.new_file().exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_replaced_plain_program_is_executable() {
        use std::os::unix::fs::PermissionsExt;

        let app = App::plain();
        fs::set_permissions(&app.new_program, fs::Permissions::from_mode(0o444)).unwrap();
        install(&app.new_program, &app.plain_target(), None).unwrap();
        let mode = fs::metadata(&app.program).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);
    }

    #[test]
    fn a_missing_new_plain_program_leaves_the_old_one() {
        let app = App::plain();
        let missing = app.dir.path().join("dl/missing");
        assert!(matches!(
            install(&missing, &app.plain_target(), None),
            Err(UpdateError::Io(_))
        ));
        assert_eq!(fs::read(&app.program).unwrap(), b"old");
        assert!(!app.new_file().exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_plain_program_in_a_read_only_folder_stays() {
        use std::os::unix::fs::PermissionsExt;

        if running_as_root() {
            println!("skipping the read-only folder test: root ignores file modes");
            return;
        }
        let app = App::plain();
        let folder = app.program.parent().unwrap();
        fs::set_permissions(folder, fs::Permissions::from_mode(0o555)).unwrap();
        let result = install(&app.new_program, &app.plain_target(), None);
        fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            result,
            Err(UpdateError::ReadOnlyFolder(folder.to_path_buf()))
        );
        assert_eq!(fs::read(&app.program).unwrap(), b"old");
        assert!(!app.new_file().exists());
    }

    const PLAIN_NAME: &str = "eve-means-of-profit";
    const APPIMAGE_NAME: &str = "eve.AppImage";

    fn fits(keep: &Path, name: &str, target: &Target) -> bool {
        kept_fits(keep, OsStr::new(name), target)
    }

    #[test]
    fn a_kept_plain_program_fits_only_a_plain_program() {
        let app = App::plain();
        let keep = app.keep();
        install(&app.new_program, &app.plain_target(), Some(&keep)).unwrap();

        assert_eq!(
            fs::read(keep.join("kept-plain")).unwrap(),
            b"eve-means-of-profit"
        );
        assert!(fits(&keep, PLAIN_NAME, &app.plain_target()));
        assert!(!fits(&keep, PLAIN_NAME, &app.target()));

        let kept = keep.join(PLAIN_NAME);
        assert_eq!(install(&kept, &app.plain_target(), None), Ok(()));
        assert_eq!(fs::read(&app.program).unwrap(), b"old");
        assert!(fits(&keep, PLAIN_NAME, &app.plain_target()));
    }

    #[test]
    fn a_kept_appimage_fits_only_an_appimage() {
        let app = App::new();
        let keep = app.keep();
        install(&app.new_program, &app.target(), Some(&keep)).unwrap();

        assert!(!keep.join("kept-plain").exists());
        assert!(fits(&keep, APPIMAGE_NAME, &app.target()));
        assert!(!fits(&keep, APPIMAGE_NAME, &app.plain_target()));

        let kept = keep.join(APPIMAGE_NAME);
        assert_eq!(install(&kept, &app.target(), None), Ok(()));
        assert_eq!(fs::read(&app.program).unwrap(), b"old");
    }

    #[test]
    fn keeping_an_appimage_after_a_plain_program_removes_the_mark() {
        let plain = App::plain();
        let appimage = App::new();
        let keep = plain.keep();
        install(&plain.new_program, &plain.plain_target(), Some(&keep)).unwrap();
        install(&appimage.new_program, &appimage.target(), Some(&keep)).unwrap();

        assert!(!keep.join("kept-plain").exists());
        assert!(fits(&keep, APPIMAGE_NAME, &appimage.target()));
        assert!(!fits(&keep, APPIMAGE_NAME, &plain.plain_target()));
        assert!(!fits(&keep, PLAIN_NAME, &plain.plain_target()));
    }

    #[test]
    fn keeping_a_plain_program_after_an_appimage_marks_only_its_name() {
        let appimage = App::new();
        let plain = App::plain();
        let keep = appimage.keep();
        install(&appimage.new_program, &appimage.target(), Some(&keep)).unwrap();
        install(&plain.new_program, &plain.plain_target(), Some(&keep)).unwrap();

        assert!(fits(&keep, PLAIN_NAME, &plain.plain_target()));
        assert!(!fits(&keep, PLAIN_NAME, &appimage.target()));
        // The mark names another file, so it says nothing about the AppImage's copy.
        assert!(fits(&keep, APPIMAGE_NAME, &appimage.target()));
        assert!(!fits(&keep, APPIMAGE_NAME, &plain.plain_target()));
    }

    #[test]
    fn a_missing_or_stale_mark_counts_as_an_appimage() {
        let app = App::new();
        let keep = app.keep();
        assert!(fits(&keep, APPIMAGE_NAME, &app.target()));
        assert!(!fits(&keep, APPIMAGE_NAME, &app.plain_target()));

        fs::create_dir_all(&keep).unwrap();
        for held in [
            "other",
            "eve.AppImage.old",
            "eve.AppImag",
            "eve.AppImage\n",
            "",
        ] {
            fs::write(keep.join("kept-plain"), held).unwrap();
            assert!(fits(&keep, APPIMAGE_NAME, &app.target()), "{held:?}");
            assert!(!fits(&keep, APPIMAGE_NAME, &app.plain_target()), "{held:?}");
        }
    }

    #[test]
    fn windows_and_mac_copies_always_fit() {
        let app = App::new();
        let keep = app.keep();
        fs::create_dir_all(&keep).unwrap();
        fs::write(keep.join("kept-plain"), "eve.exe").unwrap();
        for target in [
            Target::Windows(PathBuf::from("eve.exe")),
            Target::MacApp(PathBuf::from("EVE.app")),
        ] {
            assert!(fits(&keep, "eve.exe", &target), "{target:?}");
            assert!(fits(&keep, "EVE.app", &target), "{target:?}");
        }
    }

    #[test]
    fn a_mark_that_cannot_be_written_or_removed_stops_before_the_program() {
        for (app, plain) in [(App::plain(), true), (App::new(), false)] {
            let keep = app.keep();
            let mark = keep.join("kept-plain");
            fs::create_dir_all(&mark).unwrap();
            let target = if plain {
                app.plain_target()
            } else {
                app.target()
            };

            let error = install(&app.new_program, &target, Some(&keep)).unwrap_err();

            let UpdateError::Io(text) = error else {
                panic!("expected Io, got {error:?}");
            };
            assert!(
                text.starts_with(&mark.display().to_string()),
                "{text:?} should name {mark:?}"
            );
            assert_eq!(fs::read(&app.program).unwrap(), b"old");
            let folder = app.program.parent().unwrap();
            assert_eq!(fs::read_dir(folder).unwrap().count(), 1);
        }
    }

    #[test]
    fn a_program_named_like_the_mark_is_refused() {
        let app = App::new();
        let program = app.program.with_file_name("kept-plain");
        fs::rename(&app.program, &program).unwrap();
        let keep = app.keep();
        for target in [
            Target::LinuxProgram(program.clone()),
            Target::AppImage(program.clone()),
        ] {
            let result = install(&app.new_program, &target, Some(&keep));
            assert!(matches!(result, Err(UpdateError::Io(_))), "{result:?}");
            assert_eq!(fs::read(&program).unwrap(), b"old");
            assert!(!keep.exists());
        }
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

    #[cfg(unix)]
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

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_mac_target_built_for_another_system_is_not_a_release() {
        let app = App::new();
        let bundle = app.dir.path().join("EVE.app");
        assert_eq!(
            install(&app.new_program, &Target::MacApp(bundle), None),
            Err(UpdateError::NotARelease)
        );
        assert_eq!(fs::read(&app.program).unwrap(), b"old");
    }

    #[test]
    fn a_leftover_old_path_that_cannot_be_removed_stops_the_windows_replacement() {
        let app = App::new();
        let folder = app.dir.path().join("apps");
        let old_program = folder.join(".eve.AppImage.old");
        let mut renames = 0;

        let result = replace_windows_program_with(
            &app.new_program,
            &app.program,
            &mut |_path| Err(io::Error::new(io::ErrorKind::PermissionDenied, "refused")),
            &mut |from, to| {
                renames += 1;
                fs::rename(from, to)
            },
            &mut copy_and_sync,
        );

        assert_eq!(result, Err(UpdateError::ReadOnlyFolder(folder.clone())));
        assert_eq!(
            renames, 0,
            "the program must not be renamed while the old path cannot be removed"
        );
        assert_eq!(fs::read(&app.program).unwrap(), b"old");
        assert!(!folder.join(".eve.AppImage.new").exists());
        assert!(!old_program.exists());
    }

    #[test]
    fn the_windows_replacement_leaves_the_exact_new_bytes_and_the_old_program_aside() {
        let app = App::new();
        let old_program = app.dir.path().join("apps/.eve.AppImage.old");

        assert_eq!(
            replace_windows_program(&app.new_program, &app.program),
            Ok(())
        );

        assert_eq!(fs::read(&app.program).unwrap(), b"new");
        assert_eq!(fs::read(&old_program).unwrap(), b"old");
        assert!(!app.dir.path().join("apps/.eve.AppImage.new").exists());
    }

    #[test]
    fn a_failing_last_windows_rename_puts_the_old_program_back() {
        let app = App::new();
        let old_program = app.dir.path().join("apps/.eve.AppImage.old");
        let program = app.program.clone();
        let mut renames = 0;

        let result = replace_windows_program_with(
            &app.new_program,
            &app.program,
            &mut |path| fs::remove_file(path),
            &mut |from, to| {
                renames += 1;
                if renames == 1 {
                    Err(io::Error::new(io::ErrorKind::PermissionDenied, "blocked"))
                } else {
                    fs::rename(from, to)
                }
            },
            &mut copy_and_sync,
        );

        assert!(
            matches!(result, Err(UpdateError::ReadOnlyFolder(_))),
            "{result:?}"
        );
        assert_eq!(renames, 2);
        assert_eq!(fs::read(&program).unwrap(), b"old");
        assert!(!old_program.exists());
        assert!(!app.dir.path().join("apps/.eve.AppImage.new").exists());
    }

    #[test]
    fn a_failing_put_back_rename_copies_the_old_program_back() {
        let app = App::new();
        let old_program = app.dir.path().join("apps/.eve.AppImage.old");
        let program = app.program.clone();
        let mut renames = 0;

        let result = replace_windows_program_with(
            &app.new_program,
            &app.program,
            &mut |path| fs::remove_file(path),
            &mut |_from, _to| {
                renames += 1;
                Err(io::Error::other("rename blocked"))
            },
            &mut copy_and_sync,
        );

        assert!(result.is_err(), "{result:?}");
        assert_eq!(renames, 2);
        assert_eq!(fs::read(&program).unwrap(), b"old");
        assert_eq!(fs::read(&old_program).unwrap(), b"old");
        assert!(!app.dir.path().join("apps/.eve.AppImage.new").exists());
    }

    #[test]
    fn when_put_back_rename_and_copy_fail_both_files_stay_and_the_error_names_old() {
        let app = App::new();
        let old_program = app.dir.path().join("apps").join(".eve.AppImage.old");
        let new_file = app.dir.path().join("apps/.eve.AppImage.new");
        let mut renames = 0;

        let result = replace_windows_program_with(
            &app.new_program,
            &app.program,
            &mut |path| fs::remove_file(path),
            &mut |_from, _to| {
                renames += 1;
                Err(io::Error::other("rename failed"))
            },
            &mut |_from, _to| Err(io::Error::other("disk full")),
        );

        let error = result.expect_err("everything failed");
        assert_eq!(renames, 2);
        assert!(
            error
                .to_string()
                .contains(&old_program.display().to_string()),
            "{error}"
        );
        assert_eq!(fs::read(&old_program).unwrap(), b"old");
        assert_eq!(fs::read(&new_file).unwrap(), b"new");
        assert!(!app.program.exists());
    }

    #[test]
    fn a_missing_windows_replacement_source_leaves_the_program_as_it_was() {
        let app = App::new();
        let old_program = app.dir.path().join("apps/.eve.AppImage.old");
        let new_program = app.dir.path().join("apps/.eve.AppImage.new");
        fs::write(&old_program, b"older").unwrap();
        fs::write(&new_program, b"prior").unwrap();
        let missing = app.dir.path().join("dl/missing");

        assert!(replace_windows_program(&missing, &app.program).is_err());

        assert_eq!(fs::read(&app.program).unwrap(), b"old");
        assert_eq!(fs::read(&old_program).unwrap(), b"older");
        assert!(!new_program.exists());
    }

    #[test]
    fn remove_replaced_removes_only_the_windows_old_file() {
        let app = App::new();
        let old_program = app.dir.path().join("apps/.eve.AppImage.old");
        fs::write(&old_program, b"old").unwrap();

        remove_replaced(&app.target());
        assert_eq!(fs::read(&old_program).unwrap(), b"old");

        remove_replaced(&Target::Windows(app.program));
        assert!(!old_program.exists());
    }

    #[cfg(unix)]
    #[test]
    fn from_parts_picks_the_running_release_file() {
        let exe = PathBuf::from("/unused");
        assert_eq!(
            Target::from_parts(
                System::Other,
                Some(OsString::from("/home/pilot/Apps/eve.AppImage")),
                None,
                Ok(exe.clone()),
                None,
            ),
            Ok(Target::AppImage(PathBuf::from(
                "/home/pilot/Apps/eve.AppImage"
            )))
        );
        assert_eq!(
            Target::from_parts(
                System::Other,
                Some(OsString::from("eve.AppImage")),
                None,
                Ok(exe.clone()),
                None,
            ),
            Err(UpdateError::NotARelease)
        );
        assert_eq!(
            Target::from_parts(System::Other, None, None, Ok(exe.clone()), None),
            Ok(Target::LinuxProgram(exe))
        );
    }

    #[cfg(unix)]
    fn linux(
        appimage: Option<&str>,
        appdir: Option<&str>,
        exe: io::Result<PathBuf>,
    ) -> Result<Target, UpdateError> {
        Target::from_parts(
            System::Other,
            appimage.map(OsString::from),
            appdir.map(OsString::from),
            exe,
            None,
        )
    }

    #[cfg(unix)]
    fn plain(path: &str) -> Target {
        Target::LinuxProgram(PathBuf::from(path))
    }

    #[cfg(unix)]
    #[test]
    fn without_appimage_the_running_program_is_the_target() {
        let exe = "/home/pilot/eve/eve-means-of-profit";
        assert_eq!(linux(None, None, Ok(PathBuf::from(exe))), Ok(plain(exe)));
        assert_eq!(
            linux(None, Some("/tmp/.mount_x"), Ok(PathBuf::from(exe))),
            Ok(plain(exe))
        );
        assert_eq!(
            linux(None, None, Ok(PathBuf::from("eve-means-of-profit"))),
            Err(UpdateError::NotARelease)
        );
        assert_eq!(
            linux(None, None, Err(io::Error::other("gone"))),
            Err(UpdateError::Io("gone".to_owned()))
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_replaced_programs_deleted_mark_is_stripped() {
        for (reported, path) in [
            ("/opt/eve (deleted)", "/opt/eve"),
            ("/opt/eve (deleted) (deleted)", "/opt/eve (deleted)"),
            ("/opt/eve(deleted)", "/opt/eve(deleted)"),
            ("/opt/eve (deleted) 2", "/opt/eve (deleted) 2"),
            ("/opt/a (deleted)/eve", "/opt/a (deleted)/eve"),
        ] {
            assert_eq!(
                linux(None, None, Ok(PathBuf::from(reported))),
                Ok(plain(path)),
                "{reported:?}"
            );
        }
        assert_eq!(
            linux(
                Some("/apps/terminal.AppImage"),
                Some("/tmp/.mount_term"),
                Ok(PathBuf::from("/opt/eve (deleted)")),
            ),
            Ok(plain("/opt/eve"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_program_inside_appdir_updates_its_appimage() {
        let appimage = "/home/pilot/eve.AppImage";
        let own = Ok(Target::AppImage(PathBuf::from(appimage)));
        let inside = PathBuf::from("/tmp/.mount_eve/usr/bin/eve-means-of-profit");
        assert_eq!(
            linux(Some(appimage), Some("/tmp/.mount_eve"), Ok(inside.clone())),
            own
        );
        assert_eq!(linux(Some(appimage), None, Ok(inside.clone())), own);
        assert_eq!(
            linux(Some(appimage), Some("mount"), Ok(inside.clone())),
            own
        );
        assert_eq!(linux(Some(appimage), Some(""), Ok(inside)), own);
        assert_eq!(
            linux(
                Some(appimage),
                Some("/tmp/.mount_eve"),
                Err(io::Error::other("gone")),
            ),
            own
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_inherited_appimage_is_never_the_target() {
        let other = "/apps/terminal.AppImage";
        for exe in [
            "/home/pilot/eve/eve-means-of-profit",
            "/tmp/.mount_terminal/eve-means-of-profit",
        ] {
            assert_eq!(
                linux(
                    Some(other),
                    Some("/tmp/.mount_term"),
                    Ok(PathBuf::from(exe))
                ),
                Ok(plain(exe)),
                "{exe:?}"
            );
        }
        assert_eq!(
            linux(
                Some(other),
                Some("/tmp/.mount_term"),
                Ok(PathBuf::from("eve-means-of-profit")),
            ),
            Err(UpdateError::NotARelease)
        );
        assert_eq!(
            linux(
                Some("terminal.AppImage"),
                Some("/tmp/.mount_term"),
                Ok(PathBuf::from("/opt/eve")),
            ),
            Err(UpdateError::NotARelease)
        );
    }

    #[cfg(unix)]
    #[test]
    fn appdir_is_compared_by_real_path() {
        let dir = TempDir::new().unwrap();
        let mount = dir.path().join("mount");
        fs::create_dir(&mount).unwrap();
        let exe = mount.join("eve-means-of-profit");
        fs::write(&exe, b"program").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&mount, &link).unwrap();
        let appimage = "/home/pilot/eve.AppImage";
        let own = Ok(Target::AppImage(PathBuf::from(appimage)));

        assert_eq!(linux(Some(appimage), link.to_str(), Ok(exe)), own);
        assert_eq!(
            linux(
                Some(appimage),
                mount.to_str(),
                Ok(link.join("eve-means-of-profit")),
            ),
            own
        );

        // A link inside the folder that leads out of it is not inside it.
        let outside = dir.path().join("outside");
        fs::write(&outside, b"program").unwrap();
        let escape = mount.join("escape");
        std::os::unix::fs::symlink(&outside, &escape).unwrap();
        assert_eq!(
            linux(Some(appimage), mount.to_str(), Ok(escape.clone())),
            Ok(Target::LinuxProgram(escape))
        );
    }

    #[test]
    fn each_target_names_its_release_file() {
        let path = PathBuf::from("eve");
        assert_eq!(Target::Windows(path.clone()).platform(), Platform::Windows);
        assert_eq!(
            Target::AppImage(path.clone()).platform(),
            Platform::LinuxAppImage
        );
        assert_eq!(
            Target::LinuxProgram(path.clone()).platform(),
            Platform::LinuxPlain
        );
        assert_eq!(Target::MacApp(path).platform(), Platform::MacApp);
    }

    #[test]
    fn from_parts_picks_the_windows_program_file() {
        assert_eq!(
            Target::from_parts(
                System::Windows,
                None,
                None,
                Ok(PathBuf::from("C:/Games/eve.exe")),
                None,
            ),
            Ok(Target::Windows(PathBuf::from("C:/Games/eve.exe")))
        );
    }

    #[cfg(unix)]
    #[test]
    fn from_parts_finds_the_mac_bundle_from_its_executable() {
        let bundle = "/Users/pilot/Applications/EVE Means of Profit.app";
        let exe = format!("{bundle}/Contents/MacOS/eve-means-of-profit");
        assert_eq!(
            Target::from_parts(
                System::Mac,
                None,
                None,
                Ok(PathBuf::from(exe)),
                Some(PathBuf::from("/Users/pilot")),
            ),
            Ok(Target::MacApp(PathBuf::from(bundle)))
        );
        assert_eq!(
            Target::from_parts(
                System::Mac,
                Some(OsString::from("/opt/eve.AppImage")),
                None,
                Ok(PathBuf::from(format!(
                    "{bundle}/Contents/MacOS/eve-means-of-profit"
                ))),
                None,
            ),
            Ok(Target::MacApp(PathBuf::from(bundle)))
        );
    }

    #[cfg(unix)]
    #[test]
    fn from_parts_refuses_mac_executables_outside_an_app_bundle() {
        for exe in [
            "Applications/EVE.app/Contents/MacOS/eve-means-of-profit",
            "/Applications/EVE.app/Contents/MacOS",
            "/Applications/EVE.app/Contents/eve-means-of-profit",
            "/Applications/EVE.app/MacOS/eve-means-of-profit",
            "/Applications/EVE/Contents/MacOS/eve-means-of-profit",
            "/Applications/.app/Contents/MacOS/eve-means-of-profit",
            "/Applications/EVE.app/Contents/MacOS/sub/eve-means-of-profit",
        ] {
            assert_eq!(
                Target::from_parts(System::Mac, None, None, Ok(PathBuf::from(exe)), None),
                Err(UpdateError::NotARelease),
                "{exe:?} should be refused"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn from_parts_sends_translocated_and_downloaded_mac_apps_to_applications() {
        let home = Some(PathBuf::from("/Users/pilot"));
        for (exe, home) in [
            (
                "/private/var/folders/x/T/AppTranslocation/ABC/d/EVE.app/Contents/MacOS/eve",
                home.clone(),
            ),
            (
                "/Users/pilot/Downloads/EVE.app/Contents/MacOS/eve",
                home.clone(),
            ),
            (
                "/Users/pilot/Downloads/Games/EVE.app/Contents/MacOS/eve",
                home,
            ),
            (
                "/private/var/folders/x/T/AppTranslocation/XYZ/EVE.app/Contents/MacOS/eve",
                None,
            ),
        ] {
            assert_eq!(
                Target::from_parts(System::Mac, None, None, Ok(PathBuf::from(exe)), home,),
                Err(UpdateError::MoveToApplications),
                "{exe:?} should be sent to Applications"
            );
        }
        for exe in [
            "/Users/pilot/Downloads-old/EVE.app/Contents/MacOS/eve",
            "/Users/other/Downloads/EVE.app/Contents/MacOS/eve",
            "/Users/pilot/Applications/EVE.app/Contents/MacOS/eve",
        ] {
            let bundle = PathBuf::from(exe)
                .parent()
                .and_then(Path::parent)
                .and_then(Path::parent)
                .map(Path::to_path_buf);
            assert_eq!(
                Target::from_parts(
                    System::Mac,
                    None,
                    None,
                    Ok(PathBuf::from(exe)),
                    Some(PathBuf::from("/Users/pilot")),
                ),
                Ok(Target::MacApp(bundle.unwrap())),
                "{exe:?} should be a normal Mac target"
            );
        }
    }

    #[test]
    fn from_parts_turns_an_exe_error_into_io() {
        let error = io::Error::new(io::ErrorKind::NotFound, "gone");
        assert_eq!(
            Target::from_parts(System::Windows, None, None, Err(error), None),
            Err(UpdateError::Io("gone".to_owned()))
        );
        let error = io::Error::new(io::ErrorKind::NotFound, "gone");
        assert_eq!(
            Target::from_parts(System::Mac, None, None, Err(error), None),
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
        assert_eq!(
            Target::MacApp(PathBuf::from("/Applications/EVE.app")).program(),
            Path::new("/Applications/EVE.app")
        );
        assert_eq!(
            Target::LinuxProgram(PathBuf::from("/opt/eve")).program(),
            Path::new("/opt/eve")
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
        assert_eq!(
            UpdateError::MoveToApplications.to_string(),
            "move EVE Means of Profit to the Applications folder first, then open it from there"
        );
        assert_eq!(
            UpdateError::BlockedBySystem.to_string(),
            "macOS blocked the change: allow EVE Means of Profit in System Settings > Privacy & Security > App Management, then try again"
        );
        assert_eq!(
            UpdateError::Locked(PathBuf::from("/Applications/EVE.app")).to_string(),
            "/Applications/EVE.app is locked: untick Locked in Finder's Get Info window, then try again"
        );
    }

    #[cfg(target_os = "macos")]
    mod mac {
        use std::fs;
        use std::io;
        use std::os::unix::fs::PermissionsExt;
        use std::path::{Path, PathBuf};
        use std::process::Command;

        use tempfile::TempDir;

        use super::super::{Target, install, mac_error};
        use crate::UpdateError;

        const DITTO: &str = "/usr/bin/ditto";
        const CODESIGN: &str = "/usr/bin/codesign";

        fn codesign(path: &Path) {
            let output = Command::new(CODESIGN)
                .args(["--force", "--sign", "-"])
                .arg(path)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "codesign failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }

        fn verify_codesign(path: &Path) {
            let output = Command::new(CODESIGN)
                .args(["--verify", "--deep", "--strict"])
                .arg(path)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "codesign --verify failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }

        fn codesign_verifies(path: &Path) -> bool {
            Command::new(CODESIGN)
                .args(["--verify", "--deep", "--strict"])
                .arg(path)
                .output()
                .unwrap()
                .status
                .success()
        }

        fn has_xattr(path: &Path, name: &str) -> bool {
            Command::new("/usr/bin/xattr")
                .args(["-p", name])
                .arg(path)
                .output()
                .unwrap()
                .status
                .success()
        }

        fn chflags(path: &Path, flags: &str) {
            let output = Command::new("/usr/bin/chflags")
                .arg(flags)
                .arg(path)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "chflags {flags} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }

        fn tag_with_finder_colour(path: &Path) {
            let hex = "0000000000000000000C00000000000000000000000000000000000000000000";
            assert_eq!(hex.len(), 64, "FinderInfo is 32 bytes of hex");
            let output = Command::new("/usr/bin/xattr")
                .args(["-wx", "com.apple.FinderInfo", hex])
                .arg(path)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "xattr failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }

        fn make_bundle(at: &Path, marker: &str) {
            let contents = at.join("Contents");
            fs::create_dir_all(contents.join("MacOS")).unwrap();
            fs::create_dir_all(contents.join("Resources")).unwrap();
            fs::write(
                contents.join("Info.plist"),
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>eve-means-of-profit</string>
<key>CFBundleIdentifier</key><string>test.example.eve</string>
<key>CFBundleName</key><string>EVE</string>
<key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>
"#,
            )
            .unwrap();
            let program = contents.join("MacOS/eve-means-of-profit");
            fs::copy("/usr/bin/true", &program).unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
            fs::write(contents.join("Resources/marker.txt"), marker).unwrap();
            codesign(at);
        }

        fn zip_bundle(bundle: &Path, zip: &Path) {
            let output = Command::new(DITTO)
                .args(["-c", "-k", "--keepParent"])
                .arg(bundle)
                .arg(zip)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "ditto zip failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }

        fn zip_folder(folder: &Path, zip: &Path) {
            let output = Command::new(DITTO)
                .args(["-c", "-k"])
                .arg(folder)
                .arg(zip)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "ditto zip failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }

        fn marker(bundle: &Path) -> String {
            fs::read_to_string(bundle.join("Contents/Resources/marker.txt")).unwrap()
        }

        struct MacApp {
            dir: TempDir,
            bundle_name: String,
            new_name: String,
            zip: PathBuf,
        }

        impl MacApp {
            fn new() -> Self {
                Self::named("EVE Means of Profit.app", "EVE Means of Profit.app")
            }

            fn named(bundle_name: &str, new_name: &str) -> Self {
                let dir = TempDir::new().unwrap();
                let apps = dir.path().join("Applications");
                let dl = dir.path().join("dl");
                let build = dir.path().join("build");
                fs::create_dir_all(&apps).unwrap();
                fs::create_dir_all(&dl).unwrap();
                fs::create_dir_all(&build).unwrap();
                make_bundle(&apps.join(bundle_name), "old");
                let source = build.join(new_name);
                make_bundle(&source, "new");
                let zip = dl.join("eve-means-of-profit-0.2.0-macos-arm64.zip");
                zip_bundle(&source, &zip);
                Self {
                    dir,
                    bundle_name: bundle_name.to_owned(),
                    new_name: new_name.to_owned(),
                    zip,
                }
            }

            fn apps(&self) -> PathBuf {
                self.dir.path().join("Applications")
            }

            fn bundle(&self) -> PathBuf {
                self.apps().join(&self.bundle_name)
            }

            fn target(&self) -> Target {
                Target::MacApp(self.bundle())
            }

            fn keep(&self) -> PathBuf {
                self.dir.path().join("previous")
            }

            fn staging(&self) -> PathBuf {
                self.apps().join(format!(".{}.new", self.bundle_name))
            }

            fn staged_app(&self) -> PathBuf {
                self.staging().join(&self.new_name)
            }
        }

        #[test]
        fn a_zip_install_swaps_the_bundle_and_keeps_the_old_one() {
            let app = MacApp::new();
            let keep = app.keep();
            assert_eq!(install(&app.zip, &app.target(), Some(&keep)), Ok(()));
            assert_eq!(marker(&app.bundle()), "new");
            let program = app.bundle().join("Contents/MacOS/eve-means-of-profit");
            let mode = fs::metadata(&program).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o755);
            let kept = keep.join("EVE Means of Profit.app");
            assert_eq!(marker(&kept), "old");
            verify_codesign(&kept);
            assert!(!app.staging().exists());
        }

        #[test]
        fn rolling_back_from_the_kept_folder_brings_the_old_marker_back() {
            let app = MacApp::new();
            let keep = app.keep();
            install(&app.zip, &app.target(), Some(&keep)).unwrap();
            let kept = keep.join("EVE Means of Profit.app");
            assert_eq!(install(&kept, &app.target(), None), Ok(()));
            assert_eq!(marker(&app.bundle()), "old");
            assert_eq!(marker(&kept), "old");
            assert!(!app.staging().exists());
        }

        #[test]
        fn a_finder_tag_on_the_installed_bundle_does_not_stop_update_or_rollback() {
            let app = MacApp::new();
            tag_with_finder_colour(&app.bundle());
            assert!(
                !codesign_verifies(&app.bundle()),
                "codesign --verify should refuse a bundle with a Finder tag"
            );
            let keep = app.keep();
            assert_eq!(install(&app.zip, &app.target(), Some(&keep)), Ok(()));
            let kept = keep.join("EVE Means of Profit.app");
            assert_eq!(marker(&kept), "old");
            assert!(!has_xattr(&kept, "com.apple.FinderInfo"));
            verify_codesign(&kept);
            assert_eq!(install(&kept, &app.target(), None), Ok(()));
            assert_eq!(marker(&app.bundle()), "old");
            assert!(!app.staging().exists());
        }

        #[test]
        fn a_quarantine_attribute_on_the_installed_bundle_is_not_kept() {
            let app = MacApp::new();
            let output = Command::new("/usr/bin/xattr")
                .args(["-w", "com.apple.quarantine", "0081;00000000;Safari;"])
                .arg(app.bundle())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "xattr failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(has_xattr(&app.bundle(), "com.apple.quarantine"));
            let keep = app.keep();
            assert_eq!(install(&app.zip, &app.target(), Some(&keep)), Ok(()));
            let kept = keep.join("EVE Means of Profit.app");
            assert_eq!(marker(&kept), "old");
            assert!(!has_xattr(&kept, "com.apple.quarantine"));
            assert_eq!(marker(&app.bundle()), "new");
        }

        #[test]
        fn a_second_install_replaces_the_older_kept_copy() {
            let app = MacApp::new();
            let old_only = app.bundle().join("Contents/Resources/old-only.txt");
            fs::write(&old_only, "old only").unwrap();
            codesign(&app.bundle());
            let keep = app.keep();
            install(&app.zip, &app.target(), Some(&keep)).unwrap();
            let kept = keep.join("EVE Means of Profit.app");
            assert_eq!(marker(&kept), "old");
            assert!(kept.join("Contents/Resources/old-only.txt").exists());

            install(&app.zip, &app.target(), Some(&keep)).unwrap();
            assert_eq!(marker(&kept), "new");
            assert_eq!(marker(&app.bundle()), "new");
            assert!(!kept.join("Contents/Resources/old-only.txt").exists());
        }

        #[test]
        fn a_renamed_app_keeps_its_own_name() {
            let app = MacApp::named("EVE.app", "EVE Means of Profit.app");
            let keep = app.keep();
            assert_eq!(install(&app.zip, &app.target(), Some(&keep)), Ok(()));
            assert_eq!(marker(&app.bundle()), "new");
            assert!(!app.apps().join("EVE Means of Profit.app").exists());
            assert_eq!(marker(&keep.join("EVE.app")), "old");
            assert!(!app.staging().exists());
        }

        #[test]
        fn a_zip_with_two_apps_is_refused_and_changes_nothing() {
            let app = MacApp::new();
            let container = app.dir.path().join("two");
            fs::create_dir_all(&container).unwrap();
            make_bundle(&container.join("One.app"), "one");
            make_bundle(&container.join("Two.app"), "two");
            let zip = app.dir.path().join("dl/two.zip");
            zip_folder(&container, &zip);
            let error = install(&zip, &app.target(), Some(&app.keep())).unwrap_err();
            assert_eq!(
                error,
                UpdateError::Io(format!("{}: does not hold exactly one app", zip.display()))
            );
            assert_eq!(marker(&app.bundle()), "old");
            assert!(!app.staging().exists());
        }

        #[test]
        fn a_zip_with_no_app_is_refused_and_changes_nothing() {
            let app = MacApp::new();
            let folder = app.dir.path().join("no-app");
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("readme.txt"), "not an app").unwrap();
            let zip = app.dir.path().join("dl/none.zip");
            zip_folder(&folder, &zip);
            let error = install(&zip, &app.target(), Some(&app.keep())).unwrap_err();
            assert_eq!(
                error,
                UpdateError::Io(format!("{}: does not hold exactly one app", zip.display()))
            );
            assert_eq!(marker(&app.bundle()), "old");
            assert!(!app.staging().exists());
        }

        #[test]
        fn a_corrupted_zip_is_refused_and_changes_nothing() {
            let app = MacApp::new();
            let zip = app.dir.path().join("dl/broken.zip");
            fs::write(&zip, b"not a zip").unwrap();
            let error = install(&zip, &app.target(), Some(&app.keep())).unwrap_err();
            let prefix = format!("{}: ", zip.display());
            let UpdateError::Io(text) = error else {
                panic!("expected Io, got {error:?}");
            };
            assert!(
                text.starts_with(&prefix),
                "{text:?} should start with {prefix:?}"
            );
            assert_eq!(marker(&app.bundle()), "old");
            assert!(!app.staging().exists());
        }

        #[test]
        fn a_zip_whose_app_was_changed_after_signing_is_refused() {
            let app = MacApp::new();
            let source = app.dir.path().join("build").join(&app.new_name);
            fs::write(
                source.join("Contents/Resources/marker.txt"),
                "changed after signing",
            )
            .unwrap();
            let zip = app.dir.path().join("dl/changed.zip");
            zip_bundle(&source, &zip);
            let error = install(&zip, &app.target(), Some(&app.keep())).unwrap_err();
            assert_eq!(
                error,
                UpdateError::Io(format!(
                    "{}: its code signature is broken",
                    app.staged_app().display()
                ))
            );
            assert_eq!(marker(&app.bundle()), "old");
            assert!(!app.staging().exists());
        }

        #[test]
        fn a_read_only_folder_is_named_and_the_app_stays() {
            let app = MacApp::new();
            let folder = app.apps();
            fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
            let result = install(&app.zip, &app.target(), Some(&app.keep()));
            fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(result, Err(UpdateError::ReadOnlyFolder(folder)));
            assert_eq!(marker(&app.bundle()), "old");
            assert!(!app.staging().exists());
            assert!(!app.keep().exists());
        }

        #[test]
        fn a_read_only_parent_of_the_kept_folder_is_an_io_error() {
            let app = MacApp::new();
            let parent = app.dir.path().join("readonly");
            fs::create_dir(&parent).unwrap();
            fs::set_permissions(&parent, fs::Permissions::from_mode(0o555)).unwrap();
            let keep = parent.join("previous");
            let result = install(&app.zip, &app.target(), Some(&keep));
            fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).unwrap();
            let error = match result {
                Ok(()) => panic!("expected an Io error"),
                Err(error) => error,
            };
            let prefix = format!("{}: ", keep.display());
            let UpdateError::Io(text) = error else {
                panic!("expected Io, got {error:?}");
            };
            assert!(
                text.starts_with(&prefix),
                "{text:?} should start with {prefix:?}"
            );
            assert_eq!(marker(&app.bundle()), "old");
            assert!(!app.staging().exists());
        }

        #[test]
        fn a_leftover_staging_folder_does_not_stop_an_update() {
            let app = MacApp::new();
            let staging = app.staging();
            fs::create_dir_all(staging.join("junk")).unwrap();
            fs::write(staging.join("junk/left.txt"), "from a crash").unwrap();
            assert_eq!(install(&app.zip, &app.target(), Some(&app.keep())), Ok(()));
            assert_eq!(marker(&app.bundle()), "new");
            assert!(!staging.exists());
        }

        #[test]
        fn a_dot_ds_store_beside_the_app_is_ignored() {
            let app = MacApp::new();
            let container = app.dir.path().join("with-store");
            fs::create_dir_all(&container).unwrap();
            make_bundle(&container.join(&app.new_name), "new");
            fs::write(container.join(".DS_Store"), b"junk").unwrap();
            let zip = app.dir.path().join("dl/store.zip");
            zip_folder(&container, &zip);
            assert_eq!(install(&zip, &app.target(), None), Ok(()));
            assert_eq!(marker(&app.bundle()), "new");
            assert!(!app.staging().exists());
        }

        #[test]
        fn system_refusals_map_to_their_errors() {
            let folder = Path::new("/Applications");
            let path = Path::new("/Applications/EVE.app");
            assert_eq!(
                mac_error(path, folder, &io::Error::from_raw_os_error(1)),
                UpdateError::BlockedBySystem
            );
            assert_eq!(
                mac_error(path, folder, &io::Error::from_raw_os_error(13)),
                UpdateError::ReadOnlyFolder(folder.to_path_buf())
            );
            assert!(matches!(
                mac_error(path, folder, &io::Error::from_raw_os_error(2)),
                UpdateError::Io(text) if text.starts_with("/Applications/EVE.app: ")
            ));
        }

        #[test]
        fn a_locked_bundle_is_named_and_keeps_the_old_marker() {
            let app = MacApp::new();
            let bundle = app.bundle();
            chflags(&bundle, "uchg");
            let result = install(&app.zip, &app.target(), Some(&app.keep()));
            chflags(&bundle, "nouchg");
            assert_eq!(result, Err(UpdateError::Locked(bundle)));
            assert_eq!(marker(&app.bundle()), "old");
            assert!(!app.staging().exists());
        }

        #[test]
        fn a_locked_folder_is_named_and_keeps_the_old_marker() {
            let app = MacApp::new();
            let folder = app.apps();
            chflags(&folder, "uchg");
            let result = install(&app.zip, &app.target(), Some(&app.keep()));
            chflags(&folder, "nouchg");
            assert_eq!(result, Err(UpdateError::Locked(folder)));
            assert_eq!(marker(&app.bundle()), "old");
            assert!(!app.staging().exists());
        }
    }
}
