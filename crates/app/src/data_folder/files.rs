//! The files the app makes in a data folder, and how they are copied, checked, synced and removed.
//! Nothing that is not listed here is ever copied or deleted.
//!
//! A symbolic link is never followed: a link with one of these names is copied or removed as a
//! link, and a folder that is a link is not entered.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use mop_update::pending::Stage;

use super::{PENDING_FILE, POINTER_FILE, resolve_path};

/// The player's own database.
pub(super) const USER_DB: &str = "user.sqlite";
/// The marker in a folder a copy is being written into: the copy is not complete.
pub(super) const MOVING_MARKER: &str = ".eve-mop-moving";
/// The marker in a folder the data was moved away from, holding the token of that move.
pub(super) const MOVED_MARKER: &str = ".eve-mop-moved";
/// The start of the name of a write test file.
pub(super) const PROBE_PREFIX: &str = ".eve-means-of-profit-write-test-";

const DATABASES: [&str; 2] = [USER_DB, "sde.sqlite"];
/// The working copies the app makes of a database. `.tmp.tmp` is the temporary file of a copy
/// written over a `.tmp` file.
const DATABASE_COPIES: [&str; 5] = ["", ".tmp", ".tmp.tmp", ".new", ".old-test"];
const DATABASE_SIDECARS: [&str; 4] = ["", "-journal", "-wal", "-shm"];

/// The databases whose presence makes a folder count as app data. The last one is the live
/// database; the other two hold it while an update goes back, and count only while the update's
/// note says so: they stay in a folder long after that.
const DATA_MARKS: [&str; 3] = [
    "update/previous/user.sqlite",
    "update/replaced/user.sqlite",
    USER_DB,
];

/// Names that do not make a destination folder count as used, compared without case.
const IGNORABLE: [&str; 11] = [
    ".DS_Store",
    ".directory",
    "desktop.ini",
    "Thumbs.db",
    "System Volume Information",
    "$RECYCLE.BIN",
    ".Spotlight-V100",
    ".fseventsd",
    ".Trashes",
    "lost+found",
    super::lock::FOLDER_LOCK_FILE,
];

/// The starts of other such names: macOS's side files and a Linux drive's own trash.
const IGNORABLE_STARTS: [&str; 2] = ["._", ".Trash-"];

/// The files the app keeps in the config folder, which on macOS is the default data folder.
const CONFIG_FILES: [&str; 4] = [
    POINTER_FILE,
    PENDING_FILE,
    super::OLD_COPY_FILE,
    super::lock::INSTANCE_LOCK_FILE,
];

/// The folders the app makes inside a data folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppDir {
    Root,
    Backups,
    Logs,
    Esi,
    Images,
    Update,
    Replaced,
    Previous,
}

/// One app file or link, relative to its data folder.
#[derive(Debug)]
pub(super) struct Entry {
    pub(super) path: PathBuf,
    /// Whether it is part of a kept program, whose own links are copied as they are.
    in_program: bool,
    /// A `._` file inside a kept program. A drive without macOS file attributes makes these
    /// itself, so they are removed with the old copy but never copied or compared.
    system_made: bool,
}

/// The app's folders and files found in one data folder.
#[derive(Debug, Default)]
pub(super) struct Listing {
    /// Relative folder paths, each after the folder that holds it.
    pub(super) dirs: Vec<PathBuf>,
    /// Files and links, in the order they are removed: what makes a folder count as app data
    /// goes first.
    pub(super) files: Vec<Entry>,
}

/// Every app file under `folder`. `program` is the file name of the running program, which a
/// kept older version has too.
pub(super) fn list(folder: &Path, program: Option<&OsStr>) -> io::Result<Listing> {
    let mut listing = Listing::default();
    list_dir(folder, Path::new(""), AppDir::Root, program, &mut listing)?;
    listing.files.sort_by_key(|entry| removal_rank(&entry.path));
    Ok(listing)
}

fn list_dir(
    root: &Path,
    rel: &Path,
    kind: AppDir,
    program: Option<&OsStr>,
    listing: &mut Listing,
) -> io::Result<()> {
    for entry in sorted_entries(&root.join(rel))? {
        let name = entry.file_name();
        let path = rel.join(&name);
        let file_type = entry.file_type()?;
        if let Some(child) = app_dir(kind, &name) {
            if file_type.is_dir() {
                listing.dirs.push(path.clone());
                list_dir(root, &path, child, program, listing)?;
            } else if file_type.is_symlink() {
                listing.files.push(Entry {
                    path,
                    in_program: false,
                    system_made: false,
                });
            }
        } else if kind == AppDir::Previous && is_kept_program(&name, program) {
            if file_type.is_dir() {
                listing.dirs.push(path.clone());
                list_tree(root, &path, listing)?;
            } else {
                listing.files.push(Entry {
                    path,
                    in_program: false,
                    system_made: false,
                });
            }
        } else if !file_type.is_dir() && is_app_file(kind, &name) {
            listing.files.push(Entry {
                path,
                in_program: false,
                system_made: false,
            });
        }
    }
    Ok(())
}

/// Everything under a kept program that is a folder.
fn list_tree(root: &Path, rel: &Path, listing: &mut Listing) -> io::Result<()> {
    for entry in sorted_entries(&root.join(rel))? {
        let name = entry.file_name();
        let path = rel.join(&name);
        if entry.file_type()?.is_dir() {
            listing.dirs.push(path.clone());
            list_tree(root, &path, listing)?;
        } else {
            listing.files.push(Entry {
                path,
                in_program: true,
                system_made: name.as_encoded_bytes().starts_with(b"._"),
            });
        }
    }
    Ok(())
}

/// Lower ranks are removed first, so a folder left half removed never counts as app data.
fn removal_rank(path: &Path) -> usize {
    if let Some(rank) = DATA_MARKS.iter().position(|mark| path == Path::new(mark)) {
        return rank;
    }
    let database = path
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(is_database);
    if database { 3 } else { 4 }
}

fn app_dir(parent: AppDir, name: &OsStr) -> Option<AppDir> {
    match (parent, name.to_str()?) {
        (AppDir::Root, "backups") => Some(AppDir::Backups),
        (AppDir::Root, "logs") => Some(AppDir::Logs),
        (AppDir::Root, "esi") => Some(AppDir::Esi),
        (AppDir::Root, "images") => Some(AppDir::Images),
        (AppDir::Root, "update") => Some(AppDir::Update),
        (AppDir::Update, "replaced") => Some(AppDir::Replaced),
        (AppDir::Update, "previous") => Some(AppDir::Previous),
        _ => None,
    }
}

fn is_app_file(kind: AppDir, name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    match kind {
        AppDir::Root => {
            is_database(name)
                || name == crate::orders::kept::FILE
                || name.strip_suffix(".new") == Some(crate::orders::kept::FILE)
                || name.starts_with(PROBE_PREFIX)
        }
        AppDir::Backups => name
            .strip_prefix("user-step-")
            .and_then(|rest| rest.strip_suffix(".sqlite"))
            .and_then(|rest| rest.split_once('-'))
            .is_some_and(|(step, time)| is_number(step) && is_number(time)),
        AppDir::Logs => name
            .strip_prefix("start-")
            .and_then(|rest| rest.strip_suffix(".log"))
            .is_some_and(is_number),
        AppDir::Esi => is_saved_answer(name),
        AppDir::Images => is_picture(name),
        AppDir::Update => {
            matches!(
                name,
                "pending.txt" | "pending.txt.tmp" | "failed.txt" | "starting.lock"
            ) || name.starts_with("eve-means-of-profit")
        }
        AppDir::Replaced | AppDir::Previous => is_database(name),
    }
}

fn is_kept_program(name: &OsStr, program: Option<&OsStr>) -> bool {
    // The plain mark travels with the kept program: without it a plain copy cannot go back.
    if program == Some(name) || name == mop_update::install::KEPT_PLAIN {
        return true;
    }
    name.to_str().is_some_and(|name| {
        name.starts_with("eve-means-of-profit") || name.starts_with("EVE Means of Profit")
    })
}

fn is_database(name: &str) -> bool {
    DATABASES.iter().any(|base| {
        name.strip_prefix(base).is_some_and(|rest| {
            DATABASE_COPIES.iter().any(|copy| {
                rest.strip_prefix(copy)
                    .is_some_and(|sidecar| DATABASE_SIDECARS.contains(&sidecar))
            })
        })
    })
}

fn is_number(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// A file of `esi/`: the saved answers, the character list and the plain login file.
fn is_saved_answer(name: &str) -> bool {
    let name = name.strip_suffix(".tmp").unwrap_or(name);
    let Some(stem) = name.strip_suffix(".json") else {
        return false;
    };
    matches!(
        stem,
        "characters"
            | "characters.damaged"
            | "esi-http"
            | "industry"
            | "names"
            | "places"
            | "tokens"
    ) || stem.strip_prefix("data-").is_some_and(is_number)
        || stem
            .strip_prefix("characters.damaged-")
            .is_some_and(is_number)
}

/// A file of `images/`: a kept icon, portrait, SKIN icon or login button, or the SKIN icon index.
fn is_picture(name: &str) -> bool {
    let name = name.strip_suffix(".tmp").unwrap_or(name);
    if matches!(name, "login-white-large.png" | "login-black-large.png") {
        return true;
    }
    if let Some(build) = name
        .strip_prefix("skins-index-")
        .and_then(|rest| rest.strip_suffix(".txt"))
    {
        return is_number(build);
    }
    let Some(stem) = name.strip_suffix(".png") else {
        return false;
    };
    if let Some(rest) = stem.strip_prefix("types-") {
        return ["-icon", "-bp", "-relic"]
            .iter()
            .any(|kind| rest.strip_suffix(kind).is_some_and(is_number));
    }
    if let Some(material) = stem.strip_prefix("skins-") {
        return material == "grey" || is_number(material);
    }
    stem.strip_prefix("characters-")
        .and_then(|rest| rest.split_once("-portrait"))
        .is_some_and(|(id, size)| {
            is_number(id) && (size.is_empty() || size.strip_prefix('-').is_some_and(is_number))
        })
}

/// Whether `folder` holds the player's data: a database with something in it, where the app
/// keeps it or where an update going back holds it.
pub(super) fn has_app_data(folder: &Path) -> bool {
    // A note that cannot be read does not count.
    let going_back = matches!(
        mop_update::pending::read(&folder.join("update")),
        Ok(Some(note)) if note.stage == Stage::GoingBack
    );
    DATA_MARKS
        .iter()
        .filter(|mark| going_back || **mark == USER_DB)
        .any(|mark| {
            fs::metadata(folder.join(mark))
                .is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0)
        })
}

/// Whether a marker file is there.
pub(super) fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn is_ignorable(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    if name.starts_with(PROBE_PREFIX) {
        return true;
    }
    if IGNORABLE_STARTS.iter().any(|start| {
        name.get(..start.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(start))
    }) {
        return true;
    }
    if IGNORABLE
        .iter()
        .any(|known| name.eq_ignore_ascii_case(known))
    {
        return true;
    }
    // The config files and the markers, each with the temporary file it is written through.
    let name = name.strip_suffix(".tmp").unwrap_or(name);
    CONFIG_FILES
        .iter()
        .chain(&[MOVING_MARKER, MOVED_MARKER])
        .any(|known| name.eq_ignore_ascii_case(known))
}

/// Whether `folder` holds nothing that counts: only ignorable names, and app folders that hold
/// nothing else. A marker is not ignored here; the caller looks for it.
pub(super) fn holds_nothing(folder: &Path) -> io::Result<bool> {
    holds_only(folder, AppDir::Root, None, false)
}

/// Whether `folder` holds only app files and ignorable names.
pub(super) fn holds_only_app_files(folder: &Path, program: Option<&OsStr>) -> io::Result<bool> {
    holds_only(folder, AppDir::Root, program, true)
}

fn holds_only(
    folder: &Path,
    kind: AppDir,
    program: Option<&OsStr>,
    app_files_too: bool,
) -> io::Result<bool> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        let file_type = entry.file_type()?;
        if is_ignorable(&name) {
            let marker = name == MOVING_MARKER || name == MOVED_MARKER;
            if marker && !app_files_too {
                return Ok(false);
            }
            continue;
        }
        let only = if let Some(child) = app_dir(kind, &name) {
            if file_type.is_dir() {
                holds_only(&entry.path(), child, program, app_files_too)?
            } else {
                app_files_too && file_type.is_symlink()
            }
        } else if !app_files_too {
            false
        } else if kind == AppDir::Previous && is_kept_program(&name, program) {
            true
        } else {
            !file_type.is_dir() && is_app_file(kind, &name)
        };
        if !only {
            return Ok(false);
        }
    }
    Ok(true)
}

/// What a copy has written into its destination so far, so a failed move can take it back.
#[derive(Debug, Default)]
pub(super) struct Written {
    pub(super) dirs: Vec<PathBuf>,
    pub(super) files: Vec<PathBuf>,
}

/// Copies the listed folders, files and links of `from` into `to`, which must not hold any of the
/// files. `before_each` is called before each file.
pub(super) fn copy(
    from: &Path,
    to: &Path,
    listing: &Listing,
    written: &mut Written,
    copy_file: &mut dyn FnMut(&Path, &Path) -> io::Result<u64>,
    before_each: &mut dyn FnMut(),
) -> io::Result<()> {
    for dir in &listing.dirs {
        let target = to.join(dir);
        match fs::symlink_metadata(&target) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err(changed(&target)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&target)?;
                written.dirs.push(target);
            }
            Err(error) => return Err(error),
        }
    }
    for entry in listing.files.iter().filter(|entry| !entry.system_made) {
        before_each();
        let source = from.join(&entry.path);
        let target = to.join(&entry.path);
        let file_type = fs::symlink_metadata(&source)?.file_type();
        // A file that is already there is not ours to write over or to take back.
        match fs::symlink_metadata(&target) {
            Ok(_) => return Err(changed(&target)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        if file_type.is_file() {
            written.files.push(target.clone());
            copy_file(&source, &target)?;
        } else if file_type.is_symlink() {
            if !entry.in_program {
                check_link(from, &source)?;
            }
            written.files.push(target.clone());
            copy_link(&source, &target)?;
        } else {
            return Err(unsupported_entry(&source));
        }
    }
    Ok(())
}

fn changed(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!(
            "the destination folder changed during the move ({})",
            path.display()
        ),
    )
}

/// Refuses a link whose copy would not reach the same file once the old copy is removed.
fn check_link(from: &Path, link: &Path) -> io::Result<()> {
    let target = fs::read_link(link)?;
    if target.is_absolute() && !resolve_path(&target).starts_with(resolve_path(from)) {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!(
            "cannot move the link {}, which points into the data folder or is relative",
            link.display()
        ),
    ))
}

/// Recreates the symbolic link `from` at `to`.
fn copy_link(from: &Path, to: &Path) -> io::Result<()> {
    let target = fs::read_link(from)?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&target, to)
    }
    #[cfg(windows)]
    {
        let metadata = fs::metadata(from).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "cannot read the target of the link {}: {error}",
                    from.display()
                ),
            )
        })?;
        if metadata.is_dir() {
            std::os::windows::fs::symlink_dir(&target, to)
        } else {
            std::os::windows::fs::symlink_file(&target, to)
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "symbolic links are not supported",
        ))
    }
}

fn unsupported_entry(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        format!("cannot move the special file {}", path.display()),
    )
}

/// Checks that every copied file of `from` is in `to` with the same kind, bytes and link target.
pub(super) fn verify(from: &Path, to: &Path, listing: &Listing) -> io::Result<()> {
    for entry in listing.files.iter().filter(|entry| !entry.system_made) {
        let source = from.join(&entry.path);
        let target = to.join(&entry.path);
        let kind = fs::symlink_metadata(&source)?;
        let copied = fs::symlink_metadata(&target)?;
        let same = if kind.file_type().is_symlink() {
            copied.file_type().is_symlink() && fs::read_link(&source)? == fs::read_link(&target)?
        } else {
            copied.is_file() && copied.len() == kind.len() && files_equal(&source, &target)?
        };
        if !same {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the copy of {} did not match", target.display()),
            ));
        }
    }
    Ok(())
}

/// Whether two regular files hold the same bytes, read in chunks.
fn files_equal(first: &Path, second: &Path) -> io::Result<bool> {
    let mut first_file = File::open(first)?;
    let mut second_file = File::open(second)?;
    let mut first_buffer = [0_u8; 8192];
    let mut second_buffer = [0_u8; 8192];
    loop {
        let first_read = read_chunk(&mut first_file, &mut first_buffer)?;
        let second_read = read_chunk(&mut second_file, &mut second_buffer)?;
        if first_read != second_read {
            return Ok(false);
        }
        if first_read == 0 {
            return Ok(true);
        }
        if first_buffer.get(..first_read) != second_buffer.get(..second_read) {
            return Ok(false);
        }
    }
}

/// Fills `buffer` as far as the file allows, returning the bytes read.
fn read_chunk(file: &mut File, buffer: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0_usize;
    while filled < buffer.len() {
        let Some(available) = buffer.get_mut(filled..) else {
            break;
        };
        match file.read(available) {
            Ok(0) => break,
            // At most the buffer's length is ever added, so this cannot saturate.
            Ok(read) => filled = filled.saturating_add(read),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(filled)
}

/// Writes a file or a folder's list of names through to the disk.
pub(super) fn sync(path: &Path) -> io::Result<()> {
    if fs::metadata(path)?.is_dir() {
        sync_dir(path)
    } else {
        sync_file(path)
    }
}

#[cfg(unix)]
fn sync_file(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

/// Windows only flushes a file that is open for writing.
#[cfg(not(unix))]
fn sync_file(path: &Path) -> io::Result<()> {
    fs::OpenOptions::new().write(true).open(path)?.sync_all()
}

/// Some file systems cannot sync a folder and say so; that is not a failed write.
#[cfg(unix)]
fn sync_dir(path: &Path) -> io::Result<()> {
    /// "Inappropriate ioctl for device", the answer of some mounted drives.
    const ENOTTY: i32 = 25;
    /// "Operation not supported" on macOS.
    const MAC_ENOTSUP: i32 = 45;
    match File::open(path)?.sync_all() {
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput
            ) || error.raw_os_error() == Some(ENOTTY)
                || (cfg!(target_os = "macos") && error.raw_os_error() == Some(MAC_ENOTSUP)) =>
        {
            Ok(())
        }
        other => other,
    }
}

/// Folders cannot be synced on Windows.
#[cfg(not(unix))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the same signature as on systems that sync folders"
)]
fn sync_dir(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Removes one file or link.
pub(super) fn remove_entry(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        // Windows removes a link to a folder as a folder, leaving what it points at.
        Err(_)
            if cfg!(windows)
                && fs::symlink_metadata(path)
                    .is_ok_and(|metadata| metadata.file_type().is_symlink()) =>
        {
            fs::remove_dir(path)
        }
        other => other,
    }
}

/// Removes the listed files and links under `folder` in order, stopping at the first failure.
pub(super) fn remove(
    folder: &Path,
    listing: &Listing,
    remove_file: &mut dyn FnMut(&Path) -> io::Result<()>,
) -> io::Result<()> {
    for entry in &listing.files {
        match remove_file(&folder.join(&entry.path)) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Removes the listed folders under `folder` that are empty, the deepest first. A folder that
/// still holds something stays.
pub(super) fn remove_empty_dirs(folder: &Path, dirs: &[PathBuf]) {
    for dir in dirs.iter().rev() {
        drop(fs::remove_dir(folder.join(dir)));
    }
}

fn sorted_entries(dir: &Path) -> io::Result<Vec<fs::DirEntry>> {
    let mut entries = fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::fs;
    use std::path::{Path, PathBuf};

    use mop_update::pending::Stage;
    use tempfile::TempDir;

    use super::super::tests::put_note;
    use super::{has_app_data, list};

    fn put(root: &Path, rel: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().expect("a parent")).expect("folders");
        fs::write(path, b"x").expect("file");
    }

    fn listed(root: &Path, program: Option<&str>) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = list(root, program.map(OsStr::new))
            .expect("lists")
            .files
            .into_iter()
            .map(|entry| entry.path)
            .collect();
        paths.sort();
        paths
    }

    #[test]
    fn every_file_the_app_writes_is_listed_and_no_other() {
        let ours = [
            "user.sqlite",
            "user.sqlite-journal",
            "user.sqlite-wal",
            "user.sqlite-shm",
            "user.sqlite.tmp",
            "user.sqlite.tmp.tmp",
            "user.sqlite.tmp-journal",
            "user.sqlite.old-test",
            "sde.sqlite",
            "sde.sqlite.new",
            "sde.sqlite.new-journal",
            "order-books.json",
            "order-books.json.new",
            ".eve-means-of-profit-write-test-12-0",
            "backups/user-step-3-1765450923.sqlite",
            "logs/start-1765450923.log",
            "esi/characters.json",
            "esi/characters.json.tmp",
            "esi/characters.damaged.json",
            "esi/characters.damaged-2.json",
            "esi/data-90000001.json",
            "esi/data-90000001.json.tmp",
            "esi/esi-http.json",
            "esi/industry.json",
            "esi/names.json",
            "esi/places.json",
            "esi/tokens.json",
            "images/types-34-icon.png",
            "images/types-34-icon.png.tmp",
            "images/types-683-bp.png",
            "images/types-683-bp.png.tmp",
            "images/types-99902-relic.png",
            "images/types-99902-relic.png.tmp",
            "images/skins-2555.png",
            "images/skins-2555.png.tmp",
            "images/skins-grey.png",
            "images/skins-grey.png.tmp",
            "images/skins-index-3857798.txt",
            "images/skins-index-3857798.txt.tmp",
            "images/characters-90000001-portrait.png",
            "images/characters-90000001-portrait-64.png",
            "images/login-white-large.png",
            "images/login-black-large.png",
            "update/pending.txt",
            "update/pending.txt.tmp",
            "update/failed.txt",
            "update/starting.lock",
            "update/eve-means-of-profit-0.2.0-linux-x86_64.AppImage.part",
            "update/replaced/user.sqlite",
            "update/replaced/user.sqlite-wal",
            "update/previous/user.sqlite",
            "update/previous/eve-means-of-profit.exe",
            "update/previous/EVE Means of Profit.app/Contents/MacOS/eve",
            "update/previous/renamed.AppImage",
            "update/previous/kept-plain",
        ];
        let theirs = [
            "notes.txt",
            "user.sqlite.backup",
            "my-user.sqlite",
            "eve-backup.sqlite",
            "extra/deep/file.txt",
            "layouts.json",
            "data-folder.txt",
            "data-folder-pending.json",
            "data-folder-old.json",
            "data-folder.lock",
            ".eve-mop.lock",
            "backups/mine.sqlite",
            "backups/user-step-a-1.sqlite",
            "logs/notes.log",
            "esi/mine.json",
            "esi/data-.json",
            "images/holiday.png",
            "images/types-x-icon.png",
            "images/types-x-bp.png",
            "images/types-34-render.png",
            "images/skins-mine.png",
            "images/skins-grey.txt",
            "images/skins-index-.txt",
            "images/skins-index-old.txt",
            "images/skins-index-3857798.png",
            "images/nested/types-34-icon.png",
            "update/readme.txt",
            "update/previous/other-program",
            "update/replaced/notes.txt",
        ];
        let dir = TempDir::new().expect("temp dir");
        for rel in ours.iter().chain(&theirs) {
            put(dir.path(), rel);
        }
        let mut expected: Vec<PathBuf> = ours.iter().map(PathBuf::from).collect();
        expected.sort();

        assert_eq!(listed(dir.path(), Some("renamed.AppImage")), expected);
    }

    #[test]
    fn what_makes_a_folder_app_data_is_removed_first() {
        let dir = TempDir::new().expect("temp dir");
        for rel in [
            "esi/characters.json",
            "images/types-34-icon.png",
            "sde.sqlite",
            "user.sqlite",
            "user.sqlite-wal",
            "update/previous/user.sqlite",
            "update/replaced/user.sqlite",
        ] {
            put(dir.path(), rel);
        }
        let order: Vec<PathBuf> = list(dir.path(), None)
            .expect("lists")
            .files
            .into_iter()
            .map(|entry| entry.path)
            .collect();
        assert_eq!(
            order[..3],
            [
                PathBuf::from("update/previous/user.sqlite"),
                PathBuf::from("update/replaced/user.sqlite"),
                PathBuf::from("user.sqlite"),
            ]
        );
        assert!(order[3..5].contains(&PathBuf::from("sde.sqlite")));
        assert!(order[3..5].contains(&PathBuf::from("user.sqlite-wal")));
    }

    #[test]
    fn app_data_is_a_database_with_something_in_it() {
        let dir = TempDir::new().expect("temp dir");
        assert!(!has_app_data(dir.path()));
        fs::write(dir.path().join("user.sqlite"), b"").expect("empty");
        assert!(!has_app_data(dir.path()), "an empty file is no data");
        for kept in ["update/replaced/user.sqlite", "update/previous/user.sqlite"] {
            put(dir.path(), kept);
            assert!(!has_app_data(dir.path()), "{kept} stays after an update");
            for stage in [Stage::Installed, Stage::Starting, Stage::RolledBack] {
                put_note(dir.path(), stage);
                assert!(!has_app_data(dir.path()), "{kept}: {stage:?}");
            }
            put(dir.path(), "update/pending.txt");
            assert!(!has_app_data(dir.path()), "{kept}: an unreadable note");
            put_note(dir.path(), Stage::GoingBack);
            assert!(has_app_data(dir.path()), "{kept}: an update going back");
            fs::remove_file(dir.path().join("update/pending.txt")).expect("removed");
            fs::remove_file(dir.path().join(kept)).expect("removed");
        }
    }
}
