//! Choosing where the app keeps its data: the pointer, a pending folder change, moving the data
//! folder, removing the old copy, and the small start-up window shown when the chosen folder
//! cannot be opened.
//!
//! In the OS config folder: the pointer (`data-folder.txt`), a change waiting for the next start
//! (`data-folder-pending.json`), the old copy still to remove (`data-folder-old.json`) and the
//! instance lock. The Settings page validates a destination with [`check_destination`], writes a
//! pending [`FolderChange`] with [`write_change`], and asks the app to close with
//! [`crate::request_folder_restart`]. The next start calls [`prepare_start`] before opening the
//! log, database or session.
//!
//! A move copies the app's own files, syncs and compares them, then rewrites the pointer. The old
//! copy stays until [`remove_old_copy`] is called, after the app has opened the new folder.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use egui::{Frame, Label, Margin, RichText, Ui, vec2};
use mop_update::install::Target;

use crate::kit::{self, ButtonKind};
use crate::status::Notice;
use crate::theme::{Style, space, text};

mod files;
pub mod lock;
mod start;
#[cfg(test)]
mod tests;

use files::{MOVED_MARKER, MOVING_MARKER, PROBE_PREFIX};
use lock::{FOLDER_LOCK_FILE, Lock};
pub use start::{Begin, StartLocks, begin_start};

/// The file in the OS config folder that names the chosen data folder, as plain UTF-8 text.
pub const POINTER_FILE: &str = "data-folder.txt";
/// The file in the OS config folder that records a folder change waiting for the next start.
pub const PENDING_FILE: &str = "data-folder-pending.json";
/// The file in the OS config folder that records the old copy left by the last move.
pub const OLD_COPY_FILE: &str = "data-folder-old.json";
/// The muted line under either start-up message: nothing in the chosen folder was touched.
pub const NO_FILES_CHANGED: &str = "No files were changed.";
/// The refusal notice when the chosen folder is the current data folder.
pub const SAME_FOLDER_NOTICE: &str = "That is the current data folder.";
/// The refusal notice when the chosen folder is inside the current data folder.
pub const INSIDE_FOLDER_NOTICE: &str = "That folder is inside the current data folder.";
/// The refusal notice when the chosen folder holds the current data folder.
pub const CONTAINS_FOLDER_NOTICE: &str = "That folder holds the current data folder.";
/// The refusal notice when the chosen folder is not empty and holds no app data.
pub const EMPTY_FOLDER_NOTICE: &str = "Choose an empty folder.";
/// The refusal when the chosen folder holds a copy that was never finished.
pub const UNFINISHED_COPY_NOTICE: &str =
    "That folder holds an unfinished copy. Choose another folder.";
/// The notice after a start finds a move that was cut off.
pub const INTERRUPTED_NOTICE: &str =
    "The data move was interrupted. Nothing was deleted. Change the folder again.";
/// The text of the box when another window has the folder a move would take.
pub const SOURCE_BUSY_TEXT: &str = "The data was not moved: another window of the app has the data folder open. Close it, then change the folder again.";
/// The start of the notice shown after a successful move.
const MOVED_PREFIX: &str = "Data folder moved to ";
/// The start of the notice shown after switching to an existing data folder.
const USING_PREFIX: &str = "Using data folder ";
/// The start of the error notice shown when a move fails; the old folder stays in use.
const MOVE_FAILED_PREFIX: &str = "Could not move the data to ";
/// The middle of the failed-move notice, between the folder and the reason.
const MOVE_FAILED_AFTER_TO: &str = ": ";
/// The part of the failed-move notice after the reason, naming the old folder.
const MOVE_FAILED_BEFORE_OLD: &str = ". The app still uses ";
/// The start of the error notice shown when switching to a folder fails.
const USE_FAILED_PREFIX: &str = "Could not use the data folder ";

/// A counter for the unique probe file name; it only keeps two probes from sharing a name.
static PROBE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// The state of a chosen data folder at start-up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderState {
    /// The folder exists, is a directory and can be written to.
    Ready,
    /// The folder is missing or is not a directory.
    Missing,
    /// The folder exists, but a write probe failed.
    ReadOnly,
    /// The folder can be written to but `user.sqlite` is not in it.
    NoData,
    /// The pointer is there but does not name a folder.
    Unreadable,
    /// The folder holds a copy that was never finished.
    Unfinished,
    /// The app could not open the data in the folder.
    OpenFailed,
}

/// What the app must do with the folder the player chose, before any restart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DestinationCheck {
    /// The folder is missing, empty or holds an unfinished copy: move the data into it.
    Move,
    /// The folder already holds app data: switch to it without moving anything.
    UseExisting,
    /// The folder cannot be used; the text is the notice shown in the dialog.
    Refused(String),
}

/// A folder change written before the restart and applied at the next start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderChange {
    /// Move the app's files from `from` to `to`, then use `to`.
    Move { from: PathBuf, to: PathBuf },
    /// Use the existing app-data folder `to` without moving or touching the old folder.
    Use { to: PathBuf },
}

/// What the start must do with the data folder before anything is opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Start {
    /// Open the app on `data_dir`, showing `notices` when the window opens.
    Open {
        data_dir: PathBuf,
        notices: Vec<Notice>,
    },
    /// The chosen folder cannot be opened: show the start box and touch nothing.
    Gate {
        folder: PathBuf,
        state: FolderState,
        notices: Vec<Notice>,
    },
    /// Show `text` in an information box and exit without opening anything.
    Stop { text: String },
}

/// What the pointer says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pointer {
    /// There is no pointer: the default folder.
    Absent,
    /// The chosen folder.
    Folder(PathBuf),
    /// The pointer is there but cannot be read, is empty or is not a full path.
    Unreadable,
}

/// What the network says when a start has settled a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateAction {
    /// Stay on the gate window.
    None,
    /// Open the app on the given folder.
    Open(PathBuf),
    /// Close without opening the app.
    Quit,
}

/// What the player asked for in one frame of the gate window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateRequest {
    /// No button was pressed.
    None,
    /// Re-check the chosen folder without creating or changing anything.
    TryAgain,
    /// Ask for another folder with the native picker.
    ChooseFolder,
    /// Close without opening the app.
    Quit,
}

/// The text shown when the chosen data folder is missing or not a directory.
pub fn missing_message(folder: &Path) -> String {
    format!(
        "The data folder {} is not available. Connect the drive and try again, or choose another folder.",
        folder.display()
    )
}

/// The text shown when the chosen data folder cannot be written to.
pub fn read_only_message(folder: &Path) -> String {
    format!(
        "The data folder {} cannot be written to. Fix its permissions and try again, or choose another folder.",
        folder.display()
    )
}

/// The text shown when the chosen data folder does not hold the player's data.
pub fn no_data_message(folder: &Path) -> String {
    format!(
        "No app data was found in {}: user.sqlite is not there. Connect the drive with your data and try again, or choose another folder.",
        folder.display()
    )
}

/// The text shown when the pointer file does not name a folder.
pub fn unreadable_message(pointer: &Path) -> String {
    format!(
        "The app could not read which data folder to use ({}). Choose your data folder.",
        pointer.display()
    )
}

/// The text shown when the app could not open the data in the chosen folder.
pub fn open_failed_message(folder: &Path, reason: &str) -> String {
    let reason = reason.trim_end();
    let stop = if reason.ends_with(['.', '!', '?']) {
        ""
    } else {
        "."
    };
    format!(
        "The app could not open the data in {}: {reason}{stop} Choose another folder, or try again.",
        folder.display()
    )
}

/// The error line of the start box when the picked folder cannot be taken.
pub fn rejected_pick_message(folder: &Path, state: FolderState) -> String {
    let why = if state == FolderState::ReadOnly {
        "cannot be written to"
    } else {
        "is not a folder that can be opened"
    };
    format!("{} {why}. Choose another folder.", folder.display())
}

/// The notice after a successful move to `to`.
pub fn moved_notice(to: &Path) -> String {
    format!("{MOVED_PREFIX}{}.", to.display())
}

/// The notice after switching to an existing data folder `to`.
pub fn using_notice(to: &Path) -> String {
    format!("{USING_PREFIX}{}.", to.display())
}

/// The error notice after a failed move from `old` to `to`, with the system's reason.
pub fn move_failed_notice(to: &Path, old: &Path, reason: &str) -> String {
    format!(
        "{MOVE_FAILED_PREFIX}{}{MOVE_FAILED_AFTER_TO}{}{MOVE_FAILED_BEFORE_OLD}{}.",
        to.display(),
        reason.trim_end_matches('.'),
        old.display()
    )
}

/// The error notice after a failed switch to `to`, with the reason.
pub fn use_failed_notice(to: &Path, reason: &str) -> String {
    format!(
        "{USE_FAILED_PREFIX}{}{MOVE_FAILED_AFTER_TO}{}.",
        to.display(),
        reason.trim_end_matches('.')
    )
}

/// The notice when a move finds no app data in the folder it would move.
pub fn nothing_to_move_notice(from: &Path) -> String {
    format!(
        "The data was not moved: no app data was found in {}.",
        from.display()
    )
}

/// The notice when the old copy is kept because the app started with a new database.
pub fn old_data_notice(from: &Path) -> String {
    format!("Your old data is still in {}.", from.display())
}

/// The pointer file path inside `config_dir`.
pub fn pointer_path(config_dir: &Path) -> PathBuf {
    config_dir.join(POINTER_FILE)
}

/// The pending record path inside `config_dir`.
pub fn pending_path(config_dir: &Path) -> PathBuf {
    config_dir.join(PENDING_FILE)
}

/// The old-copy record path inside `config_dir`.
pub fn old_copy_path(config_dir: &Path) -> PathBuf {
    config_dir.join(OLD_COPY_FILE)
}

/// Removes the markers of a copy or a move from a folder the app is about to use, and syncs the
/// folder so that a removed marker stays removed.
fn clear_markers(folder: &Path, sync: &mut dyn FnMut(&Path) -> io::Result<()>) {
    let mut removed = false;
    for marker in [MOVING_MARKER, MOVED_MARKER] {
        removed |= fs::remove_file(folder.join(marker)).is_ok();
    }
    if removed {
        // The folder is in use either way; a failed sync must not stop it from opening.
        drop(sync(folder));
    }
}

/// Writes `path` whole or not at all: a temporary file beside it, synced, then renamed over it.
fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let folder = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    fs::create_dir_all(folder)?;
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".tmp");
    let temporary = PathBuf::from(temporary);
    let written = File::create(&temporary)
        .and_then(|mut file| {
            file.write_all(bytes)?;
            file.sync_all()
        })
        .and_then(|()| fs::rename(&temporary, path));
    if written.is_err() {
        drop(fs::remove_file(&temporary));
        return written;
    }
    // The new file is in place. A folder that cannot be synced does not undo that.
    drop(files::sync(folder));
    Ok(())
}

/// What the pointer in `config_dir` says. Only a trailing line break is taken off the path.
pub fn read_pointer(config_dir: &Path) -> Pointer {
    let bytes = match fs::read(pointer_path(config_dir)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Pointer::Absent,
        Err(_) => return Pointer::Unreadable,
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Pointer::Unreadable;
    };
    let text = match text.strip_suffix('\n') {
        Some(line) => line.strip_suffix('\r').unwrap_or(line),
        None => text,
    };
    let folder = PathBuf::from(text);
    if folder.is_absolute() {
        Pointer::Folder(folder)
    } else {
        Pointer::Unreadable
    }
}

/// Writes the pointer in `config_dir` to `folder`, creating `config_dir` when missing.
pub fn write_pointer(config_dir: &Path, folder: &Path) -> io::Result<()> {
    if !folder.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the folder path is not a full path",
        ));
    }
    write_atomic(&pointer_path(config_dir), path_text(folder)?.as_bytes())
}

/// Removes the pointer file from `config_dir`; a missing pointer is fine.
pub fn clear_pointer(config_dir: &Path) -> io::Result<()> {
    remove_file_if_present(&pointer_path(config_dir))?;
    drop(files::sync(config_dir));
    Ok(())
}

/// A pending change, and whether a start has begun to apply it.
struct Pending {
    change: FolderChange,
    started: bool,
}

fn read_json(path: &Path) -> io::Result<Option<serde_json::Value>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn text_field<'a>(value: &'a serde_json::Value, name: &str) -> io::Result<&'a str> {
    value
        .get(name)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the data folder record is unreadable: no {name}"),
            )
        })
}

fn read_pending(config_dir: &Path) -> io::Result<Option<Pending>> {
    let Some(value) = read_json(&pending_path(config_dir))? else {
        return Ok(None);
    };
    let to = PathBuf::from(text_field(&value, "to")?);
    let change = match text_field(&value, "action")? {
        "move" => FolderChange::Move {
            from: PathBuf::from(text_field(&value, "from")?),
            to,
        },
        "use" => FolderChange::Use { to },
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the pending data folder change is unreadable: unknown action",
            ));
        }
    };
    let started = value
        .get("started")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    Ok(Some(Pending { change, started }))
}

fn write_pending(config_dir: &Path, change: &FolderChange, started: bool) -> io::Result<()> {
    let value = match change {
        FolderChange::Move { from, to } => serde_json::json!({
            "action": "move",
            "from": path_text(from)?,
            "to": path_text(to)?,
            "started": started,
        }),
        FolderChange::Use { to } => serde_json::json!({
            "action": "use",
            "to": path_text(to)?,
            "started": started,
        }),
    };
    write_atomic(&pending_path(config_dir), value.to_string().as_bytes())
}

/// Reads the pending folder change from `config_dir`; `None` when there is none.
pub fn read_change(config_dir: &Path) -> io::Result<Option<FolderChange>> {
    Ok(read_pending(config_dir)?.map(|pending| pending.change))
}

/// Writes the pending folder change into `config_dir` for the next start to apply.
pub fn write_change(config_dir: &Path, change: &FolderChange) -> io::Result<()> {
    write_pending(config_dir, change, false)
}

/// Removes the pending record from `config_dir`; a missing record is fine.
pub fn clear_change(config_dir: &Path) -> io::Result<()> {
    remove_file_if_present(&pending_path(config_dir))
}

/// Whether a pending folder change is recorded in `config_dir`.
pub fn has_pending(config_dir: &Path) -> bool {
    matches!(read_change(config_dir), Ok(Some(_)))
}

/// The old copy a move left behind: where it is, where the data went, and the token that the
/// marker in the old folder must hold.
struct OldCopy {
    from: PathBuf,
    to: PathBuf,
    token: String,
}

fn read_old_copy(config_dir: &Path) -> io::Result<Option<OldCopy>> {
    let Some(value) = read_json(&old_copy_path(config_dir))? else {
        return Ok(None);
    };
    Ok(Some(OldCopy {
        from: PathBuf::from(text_field(&value, "from")?),
        to: PathBuf::from(text_field(&value, "to")?),
        token: text_field(&value, "token")?.to_owned(),
    }))
}

fn write_old_copy(config_dir: &Path, old: &OldCopy) -> io::Result<()> {
    let value = serde_json::json!({
        "from": path_text(&old.from)?,
        "to": path_text(&old.to)?,
        "token": old.token,
    });
    write_atomic(&old_copy_path(config_dir), value.to_string().as_bytes())
}

fn clear_old_copy(config_dir: &Path) -> io::Result<()> {
    remove_file_if_present(&old_copy_path(config_dir))
}

/// The config folder and the default data folder of this computer.
#[derive(Clone, Copy)]
struct Folders<'a> {
    config: &'a Path,
    default: &'a Path,
}

/// The file operations a move and the removal of an old copy go through, so tests can watch or
/// cut them.
struct Hooks<'a> {
    /// The running program's file name; a kept older version has it too.
    program: Option<OsString>,
    copy_file: &'a mut dyn FnMut(&Path, &Path) -> io::Result<u64>,
    sync: &'a mut dyn FnMut(&Path) -> io::Result<()>,
    remove_file: &'a mut dyn FnMut(&Path) -> io::Result<()>,
    /// Called at each point where a stop would leave a different state behind.
    step: &'a mut dyn FnMut(&'static str),
}

/// Runs `run` with the real file operations.
fn with_hooks<R>(run: impl FnOnce(&mut Hooks<'_>) -> R) -> R {
    let mut copy_file = |from: &Path, to: &Path| fs::copy(from, to);
    let mut sync = |path: &Path| files::sync(path);
    let mut remove_file = |path: &Path| files::remove_entry(path);
    let mut step = |_: &'static str| {};
    run(&mut Hooks {
        program: program_name(),
        copy_file: &mut copy_file,
        sync: &mut sync,
        remove_file: &mut remove_file,
        step: &mut step,
    })
}

fn program_name() -> Option<OsString> {
    match Target::running() {
        Ok(target) => target.program().file_name().map(OsStr::to_os_string),
        Err(_) => None,
    }
}

/// Checks a chosen destination against the current data folder and what it holds.
pub fn check_destination(current: &Path, chosen: &Path) -> DestinationCheck {
    check_destination_for(current, chosen, program_name().as_deref())
}

fn check_destination_for(
    current: &Path,
    chosen: &Path,
    program: Option<&OsStr>,
) -> DestinationCheck {
    if let Some(notice) = unsafe_destination_notice(current, chosen) {
        return DestinationCheck::Refused(notice);
    }
    match destination_contents(chosen, program) {
        Ok(DestinationContents::Free) => DestinationCheck::Move,
        Ok(DestinationContents::AppData) => DestinationCheck::UseExisting,
        Ok(DestinationContents::OtherFiles) => {
            DestinationCheck::Refused(EMPTY_FOLDER_NOTICE.to_owned())
        }
        Err(error) => DestinationCheck::Refused(format!(
            "Could not read the folder {}: {error}.",
            chosen.display()
        )),
    }
}

/// A destination folder's contents, from the point of view of the move rules.
enum DestinationContents {
    /// Missing, empty, or holding only what an unfinished or half removed copy of ours left.
    Free,
    AppData,
    OtherFiles,
}

fn destination_contents(chosen: &Path, program: Option<&OsStr>) -> io::Result<DestinationContents> {
    let metadata = match fs::metadata(chosen) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(DestinationContents::Free);
        }
        Err(error) => return Err(error),
    };
    if !metadata.is_dir() {
        return Ok(DestinationContents::OtherFiles);
    }
    if files::holds_nothing(chosen)? {
        return Ok(DestinationContents::Free);
    }
    let moving = files::exists(&chosen.join(MOVING_MARKER));
    let moved = files::exists(&chosen.join(MOVED_MARKER));
    let data = files::has_app_data(chosen);
    if (moving || (moved && !data)) && files::holds_only_app_files(chosen, program)? {
        return Ok(DestinationContents::Free);
    }
    Ok(if data && !moving {
        DestinationContents::AppData
    } else {
        DestinationContents::OtherFiles
    })
}

/// The refusal for a destination related to the current folder, or `None` when they are separate.
fn unsafe_destination_notice(current: &Path, chosen: &Path) -> Option<String> {
    if paths_equal(current, chosen) {
        return Some(SAME_FOLDER_NOTICE.to_owned());
    }
    let current_real = resolve_path(current);
    let chosen_real = resolve_path(chosen);
    if chosen_real.starts_with(&current_real) {
        return Some(INSIDE_FOLDER_NOTICE.to_owned());
    }
    if current_real.starts_with(&chosen_real) {
        return Some(CONTAINS_FOLDER_NOTICE.to_owned());
    }
    None
}

/// The folder `next_to_app` resolves to on this system, or `None` when it cannot be found.
///
/// Windows: `<exe folder>/data`. Linux: the `APPIMAGE` file's folder when set, otherwise the
/// running program's folder, then `data`. macOS: the `.app` bundle's folder, then
/// `eve-means-of-profit-data`.
pub fn next_to_app() -> Option<PathBuf> {
    let target_program = match Target::running() {
        Ok(target) => Some(target.program().to_path_buf()),
        Err(_) => None,
    };
    let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from);
    let system = if cfg!(windows) {
        AppPlatform::Windows
    } else if cfg!(target_os = "macos") {
        AppPlatform::Mac
    } else {
        AppPlatform::Linux
    };
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(_) => appimage.clone()?,
    };
    next_to_app_path(system, appimage.as_deref(), &exe, target_program.as_deref())
}

/// The current state of `folder`, using a real write probe. Never creates or changes files.
pub fn check_folder(folder: &Path) -> FolderState {
    check_folder_with(folder, &mut probe_writable)
}

/// Checks that the app could write in `folder` or create it, without creating anything.
pub fn check_destination_writable(folder: &Path) -> io::Result<()> {
    if let Ok(metadata) = fs::metadata(folder) {
        if !metadata.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the path is not a folder",
            ));
        }
        return probe_writable(folder);
    }
    let ancestor = existing_ancestor(folder).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "no parent folder can be written to",
        )
    })?;
    let metadata = fs::metadata(&ancestor)?;
    if !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a parent of the folder is not a folder",
        ));
    }
    probe_writable(&ancestor)
}

/// Settles the data folder for a start: applies any pending change, reads the pointer, and checks
/// the chosen folder. A chosen folder that cannot be opened as the player's data returns
/// [`Start::Gate`] and nothing is created or changed. The default folder with no pointer returns
/// [`Start::Open`] and is created later by the app. Call it only while holding the instance lock.
pub fn prepare_start(config_dir: &Path, default_data_dir: &Path) -> Start {
    let folders = Folders {
        config: config_dir,
        default: default_data_dir,
    };
    with_hooks(|hooks| prepare_start_with(folders, hooks))
}

fn prepare_start_with(folders: Folders<'_>, hooks: &mut Hooks<'_>) -> Start {
    let mut notices = Vec::new();
    let pending = match read_pending(folders.config) {
        Ok(pending) => pending,
        Err(error) => {
            let mut message = format!("Could not read the pending data folder change: {error}.");
            if let Err(clear_error) = clear_change(folders.config) {
                message.push_str(&format!(" Could not clear it: {clear_error}."));
            }
            notices.push(Notice::error(message));
            None
        }
    };
    match pending {
        None => normal_open(folders, notices, hooks.sync),
        Some(Pending {
            change: FolderChange::Move { from, to },
            started,
        }) => apply_move(folders, &from, &to, started, notices, hooks),
        Some(Pending {
            change: FolderChange::Use { to },
            ..
        }) => apply_use(folders, &to, notices, hooks.sync),
    }
}

/// Drops a pending move when the app cannot make sure it is the only copy running, and says why.
pub fn skip_move(config_dir: &Path, reason: &io::Error) -> Option<Notice> {
    if !matches!(read_change(config_dir), Ok(Some(FolderChange::Move { .. }))) {
        return None;
    }
    let mut text =
        format!("The data was not moved: the app could not lock its settings folder ({reason}).");
    if let Err(error) = clear_change(config_dir) {
        text.push_str(&format!(" Could not clear the change: {error}."));
    }
    Some(Notice::error(text))
}

/// Opens the folder the pointer names, or says why it cannot be opened.
fn normal_open(
    folders: Folders<'_>,
    notices: Vec<Notice>,
    sync: &mut dyn FnMut(&Path) -> io::Result<()>,
) -> Start {
    let chosen = match read_pointer(folders.config) {
        Pointer::Unreadable => {
            return Start::Gate {
                folder: folders.default.to_path_buf(),
                state: FolderState::Unreadable,
                notices,
            };
        }
        Pointer::Absent => folders.default.to_path_buf(),
        Pointer::Folder(folder) if paths_equal(&folder, folders.default) => {
            folders.default.to_path_buf()
        }
        Pointer::Folder(folder) => folder,
    };
    let state = current_state(folders, &chosen);
    if state != FolderState::Ready {
        return Start::Gate {
            folder: chosen,
            state,
            notices,
        };
    }
    // The pointer names this folder, so a marker left in it is out of date. A "moved away" marker
    // would let another computer's start delete what is saved here from now on.
    clear_markers(&chosen, sync);
    Start::Open {
        data_dir: chosen,
        notices,
    }
}

/// The state of the folder the app is pointed at. The default folder is opened as it is, so a
/// first start can create it, unless the last move put the data there.
fn current_state(folders: Folders<'_>, folder: &Path) -> FolderState {
    let moved_here = matches!(
        read_old_copy(folders.config),
        Ok(Some(old)) if paths_equal(&old.to, folder)
    );
    if paths_equal(folder, folders.default) && !moved_here {
        return FolderState::Ready;
    }
    let state = check_folder(folder);
    if state == FolderState::Ready && !files::has_app_data(folder) {
        return FolderState::NoData;
    }
    state
}

/// The state of a folder the app is not pointed at yet, before switching to it.
fn existing_state(folder: &Path) -> FolderState {
    let state = check_folder(folder);
    if state != FolderState::Ready {
        state
    } else if files::exists(&folder.join(MOVING_MARKER)) {
        FolderState::Unfinished
    } else if files::has_app_data(folder) {
        state
    } else {
        FolderState::NoData
    }
}

/// Clears the pending record for a start that has already settled a folder, noting any error.
fn clear_change_notice(config_dir: &Path, notices: &mut Vec<Notice>) {
    if let Err(error) = clear_change(config_dir) {
        notices.push(Notice::error(format!(
            "Could not clear the pending data folder change: {error}."
        )));
    }
}

/// Points the app at `to`, or removes the pointer when `to` is the default folder.
fn set_pointer(folders: Folders<'_>, to: &Path) -> io::Result<()> {
    if paths_equal(to, folders.default) {
        clear_pointer(folders.config)
    } else {
        write_pointer(folders.config, to)
    }
}

/// Points the app at a folder the player picked that is used as it is. No old copy is removed
/// after this.
fn switch_to(
    folders: Folders<'_>,
    to: &Path,
    sync: &mut dyn FnMut(&Path) -> io::Result<()>,
) -> io::Result<()> {
    set_pointer(folders, to)?;
    // The pointer is switched, so nothing here may fail the switch. A start drops a record that
    // does not name the folder in use.
    drop(clear_old_copy(folders.config));
    clear_markers(to, sync);
    Ok(())
}

/// Switches the pointer to an existing app-data folder without moving or touching the old one.
fn apply_use(
    folders: Folders<'_>,
    to: &Path,
    mut notices: Vec<Notice>,
    sync: &mut dyn FnMut(&Path) -> io::Result<()>,
) -> Start {
    let state = existing_state(to);
    if state != FolderState::Ready {
        return Start::Gate {
            folder: to.to_path_buf(),
            state,
            notices,
        };
    }
    if let Err(error) = switch_to(folders, to, sync) {
        notices.push(Notice::error(use_failed_notice(to, &error.to_string())));
        clear_change_notice(folders.config, &mut notices);
        return normal_open(folders, notices, sync);
    }
    notices.push(Notice::info(using_notice(to)));
    clear_change_notice(folders.config, &mut notices);
    Start::Open {
        data_dir: to.to_path_buf(),
        notices,
    }
}

/// Applies a pending move, unless it was made already, was cut off, or has nothing to move. A
/// move that was cut off is never taken up again by itself.
fn apply_move(
    folders: Folders<'_>,
    from: &Path,
    to: &Path,
    started: bool,
    mut notices: Vec<Notice>,
    hooks: &mut Hooks<'_>,
) -> Start {
    let chosen = match read_pointer(folders.config) {
        // The start box clears the change once a folder is chosen.
        Pointer::Unreadable => return normal_open(folders, notices, hooks.sync),
        Pointer::Absent => folders.default.to_path_buf(),
        Pointer::Folder(folder) => folder,
    };
    if paths_equal(&chosen, to) {
        clear_change_notice(folders.config, &mut notices);
        return normal_open(folders, notices, hooks.sync);
    }
    if started || !paths_equal(&chosen, from) {
        notices.push(Notice::error(INTERRUPTED_NOTICE));
        clear_change_notice(folders.config, &mut notices);
        return normal_open(folders, notices, hooks.sync);
    }
    if !files::has_app_data(from) {
        notices.push(Notice::error(nothing_to_move_notice(from)));
        clear_change_notice(folders.config, &mut notices);
        return normal_open(folders, notices, hooks.sync);
    }
    // Kept until the move is over, so no other window can use the data while it is copied.
    let _source_lock = match lock::wait_for_folder(from) {
        Lock::Busy => {
            clear_change_notice(folders.config, &mut notices);
            return Start::Stop {
                text: SOURCE_BUSY_TEXT.to_owned(),
            };
        }
        Lock::Held(file) => Some(file),
        Lock::Unavailable(_) => None,
    };
    let data_dir = match move_data(folders, from, to, hooks) {
        Ok(()) => {
            notices.push(Notice::info(moved_notice(to)));
            to
        }
        Err(error) => {
            notices.push(Notice::error(move_failed_notice(
                to,
                from,
                &error.to_string(),
            )));
            from
        }
    };
    clear_change_notice(folders.config, &mut notices);
    (hooks.step)("change cleared");
    clear_markers(data_dir, hooks.sync);
    Start::Open {
        data_dir: data_dir.to_path_buf(),
        notices,
    }
}

/// What a move has made so far, so a failure before the switch can take it back.
#[derive(Default)]
struct Made {
    created_folder: bool,
    lock: Option<File>,
    /// The lock file in the destination, when this move made it.
    new_lock_file: Option<PathBuf>,
    /// The copy marker is in the destination and nothing but this move's files are beside it.
    marker: bool,
    written: files::Written,
    record: bool,
}

/// Copies the data to `to`, syncs and compares it, records the old copy and rewrites the pointer.
/// On an error the pointer still names `from`, and what was written into `to` is removed. Nothing
/// in `from` is removed here.
fn move_data(
    folders: Folders<'_>,
    from: &Path,
    to: &Path,
    hooks: &mut Hooks<'_>,
) -> io::Result<()> {
    (hooks.step)("begin");
    let change = FolderChange::Move {
        from: from.to_path_buf(),
        to: to.to_path_buf(),
    };
    write_pending(folders.config, &change, true)?;
    (hooks.step)("started");
    match check_destination_for(from, to, hooks.program.as_deref()) {
        DestinationCheck::Move => {}
        DestinationCheck::UseExisting => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "the folder already holds app data",
            ));
        }
        DestinationCheck::Refused(text) => {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, text));
        }
    }
    let mut made = Made {
        created_folder: !files::exists(to),
        ..Made::default()
    };
    let result = copy_and_switch(folders, from, to, &mut made, hooks);
    if result.is_err() {
        take_back(folders, from, to, made);
    }
    result
}

fn copy_and_switch(
    folders: Folders<'_>,
    from: &Path,
    to: &Path,
    made: &mut Made,
    hooks: &mut Hooks<'_>,
) -> io::Result<()> {
    fs::create_dir_all(to)?;
    let lock_path = to.join(FOLDER_LOCK_FILE);
    let new_lock_file = !files::exists(&lock_path);
    made.lock = match lock::try_lock(&lock_path) {
        Lock::Held(file) => {
            made.new_lock_file = new_lock_file.then_some(lock_path);
            Some(file)
        }
        Lock::Busy => {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "another window of the app has that folder open",
            ));
        }
        Lock::Unavailable(_) => None,
    };
    (hooks.step)("destination locked");
    let token = new_token();
    let moving = to.join(MOVING_MARKER);
    let moved = to.join(MOVED_MARKER);
    let leftover = files::exists(&moving) || files::exists(&moved);
    write_atomic(&moving, token.as_bytes())?;
    (hooks.step)("marker written");
    if leftover {
        // A journal of an earlier try beside a new database would damage it.
        let stale = files::list(to, hooks.program.as_deref())?;
        files::remove(to, &stale, hooks.remove_file)?;
        files::remove_empty_dirs(to, &stale.dirs);
        remove_file_if_present(&moved)?;
    }
    made.marker = true;
    (hooks.step)("destination cleared");

    let listing = files::list(from, hooks.program.as_deref())?;
    let step = &mut hooks.step;
    files::copy(
        from,
        to,
        &listing,
        &mut made.written,
        hooks.copy_file,
        &mut || step("copying"),
    )?;
    (hooks.step)("copied");
    for path in &made.written.files {
        if !fs::symlink_metadata(path)?.file_type().is_symlink() {
            (hooks.sync)(path)?;
        }
    }
    // Every folder that took a file, also one that was there before the copy.
    for dir in listing.dirs.iter().rev() {
        (hooks.sync)(&to.join(dir))?;
    }
    (hooks.sync)(to)?;
    sync_parent(to, made.created_folder, hooks)?;
    (hooks.step)("synced");
    files::verify(from, to, &listing)?;
    (hooks.step)("verified");

    made.record = true;
    write_old_copy(
        folders.config,
        &OldCopy {
            from: from.to_path_buf(),
            to: to.to_path_buf(),
            token: token.clone(),
        },
    )?;
    (hooks.step)("old copy recorded");
    write_atomic(&from.join(MOVED_MARKER), token.as_bytes())?;
    (hooks.step)("old folder marked");
    // This is the switch. Nothing after it can fail the move.
    set_pointer(folders, to)?;
    (hooks.step)("switched");
    Ok(())
}

/// Syncs the folder that holds `to`. A folder that was there already needs no new entry in its
/// parent, so a parent that cannot be opened does not fail the move then.
fn sync_parent(to: &Path, created: bool, hooks: &mut Hooks<'_>) -> io::Result<()> {
    let Some(parent) = to.parent().filter(|parent| !parent.as_os_str().is_empty()) else {
        return Ok(());
    };
    match (hooks.sync)(parent) {
        Err(error) if created => Err(error),
        _ => Ok(()),
    }
}

/// Removes what a failed move wrote. When something cannot be removed, the copy marker stays, so
/// the folder is still known as an unfinished copy.
fn take_back(folders: Folders<'_>, from: &Path, to: &Path, made: Made) {
    if made.record {
        drop(clear_old_copy(folders.config));
        drop(fs::remove_file(from.join(MOVED_MARKER)));
    }
    let mut removed = true;
    for path in made.written.files.iter().rev() {
        if let Err(error) = files::remove_entry(path)
            && error.kind() != io::ErrorKind::NotFound
        {
            removed = false;
        }
    }
    for dir in made.written.dirs.iter().rev() {
        drop(fs::remove_dir(dir));
    }
    if made.marker && removed {
        drop(fs::remove_file(to.join(MOVING_MARKER)));
    }
    drop(made.lock);
    if removed && let Some(lock_file) = made.new_lock_file {
        drop(fs::remove_file(lock_file));
    }
    if made.created_folder {
        drop(fs::remove_dir(to));
    }
}

/// A value that differs between moves, to tell this move's old folder from another one that
/// later sits at the same path.
fn new_token() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    format!("{nanos}-{}", std::process::id())
}

/// Removes the old copy the last move left, once the app has opened the database in `data_dir`.
/// `started_fresh` says the app made a new database there, so the old copy is kept. Only the
/// app's own files are removed, and only while the old folder still carries that move's token.
pub fn remove_old_copy(config_dir: &Path, data_dir: &Path, started_fresh: bool) -> Option<Notice> {
    with_hooks(|hooks| remove_old_copy_with(config_dir, data_dir, started_fresh, hooks))
}

fn remove_old_copy_with(
    config_dir: &Path,
    data_dir: &Path,
    started_fresh: bool,
    hooks: &mut Hooks<'_>,
) -> Option<Notice> {
    let old = match read_old_copy(config_dir) {
        Ok(Some(old)) => old,
        Ok(None) => return None,
        Err(_) => {
            drop(clear_old_copy(config_dir));
            return None;
        }
    };
    if started_fresh {
        drop(clear_old_copy(config_dir));
        return Some(Notice::info(old_data_notice(&old.from)));
    }
    let from_real = resolve_path(&old.from);
    let data_real = resolve_path(data_dir);
    if !paths_equal(&old.to, data_dir)
        || from_real.starts_with(&data_real)
        || data_real.starts_with(&from_real)
    {
        drop(clear_old_copy(config_dir));
        return None;
    }
    let marker = old.from.join(MOVED_MARKER);
    let ours = fs::read_to_string(&marker).is_ok_and(|token| token == old.token);
    if !ours || !files::has_app_data(&old.to) {
        return None;
    }
    let held = match lock::try_lock(&old.from.join(FOLDER_LOCK_FILE)) {
        Lock::Busy => return None,
        Lock::Held(file) => Some(file),
        Lock::Unavailable(_) => None,
    };
    // The pointer must be on disk before the only other copy goes.
    if (hooks.sync)(config_dir).is_err() {
        return None;
    }
    // A failure keeps the record and the marker, so the next start goes on from here.
    let listing = files::list(&old.from, hooks.program.as_deref()).ok()?;
    files::remove(&old.from, &listing, hooks.remove_file).ok()?;
    (hooks.step)("old files removed");
    remove_file_if_present(&marker).ok()?;
    drop(held);
    drop(fs::remove_file(old.from.join(FOLDER_LOCK_FILE)));
    files::remove_empty_dirs(&old.from, &listing.dirs);
    drop(clear_old_copy(config_dir));
    None
}

fn path_text(path: &Path) -> io::Result<&str> {
    path.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "the folder path is not valid UTF-8",
        )
    })
}

fn remove_file_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// The system whose folder rule [`next_to_app_path`] applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppPlatform {
    Windows,
    Linux,
    Mac,
}

fn next_to_app_path(
    platform: AppPlatform,
    appimage: Option<&Path>,
    exe: &Path,
    target_program: Option<&Path>,
) -> Option<PathBuf> {
    match platform {
        AppPlatform::Windows => exe.parent().map(|folder| folder.join("data")),
        AppPlatform::Linux => {
            let program = appimage.unwrap_or(exe);
            program.parent().map(|folder| folder.join("data"))
        }
        AppPlatform::Mac => target_program
            .and_then(Path::parent)
            .map(|folder| folder.join("eve-means-of-profit-data")),
    }
}

fn check_folder_with(folder: &Path, probe: &mut dyn FnMut(&Path) -> io::Result<()>) -> FolderState {
    let mut metadata = |path: &Path| fs::metadata(path);
    check_folder_with_metadata(folder, &mut metadata, probe)
}

fn check_folder_with_metadata(
    folder: &Path,
    metadata: &mut dyn FnMut(&Path) -> io::Result<fs::Metadata>,
    probe: &mut dyn FnMut(&Path) -> io::Result<()>,
) -> FolderState {
    let metadata = match metadata(folder) {
        Ok(metadata) => metadata,
        Err(error) => {
            let kind = error.kind();
            if kind == io::ErrorKind::NotFound || kind == io::ErrorKind::NotADirectory {
                return FolderState::Missing;
            }
            return FolderState::ReadOnly;
        }
    };
    if !metadata.is_dir() {
        return FolderState::Missing;
    }
    match probe(folder) {
        Ok(()) => FolderState::Ready,
        Err(_) => FolderState::ReadOnly,
    }
}

fn probe_writable(folder: &Path) -> io::Result<()> {
    let id = PROBE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let name = format!("{PROBE_PREFIX}{}-{id}", std::process::id());
    let path = folder.join(name);
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    drop(file);
    fs::remove_file(path)
}

fn existing_ancestor(path: &Path) -> Option<PathBuf> {
    let mut current = path.to_path_buf();
    loop {
        if fs::metadata(&current).is_ok() {
            return Some(current);
        }
        let parent = current.parent()?;
        let next = if parent.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            parent.to_path_buf()
        };
        if next == current {
            return None;
        }
        current = next;
    }
}

/// Whether the pointer names `folder` and it is not the default folder: a folder the player chose.
pub fn is_chosen_folder(config_dir: &Path, default_data_dir: &Path, folder: &Path) -> bool {
    matches!(
        read_pointer(config_dir),
        Pointer::Folder(pointed)
            if paths_equal(&pointed, folder) && !paths_equal(&pointed, default_data_dir)
    )
}

fn paths_equal(a: &Path, b: &Path) -> bool {
    resolve_path(a) == resolve_path(b)
}

/// Resolves a path to an absolute, symlink-free form when it or one of its parents exists.
fn resolve_path(path: &Path) -> PathBuf {
    let mut existing = path.to_path_buf();
    let mut tail: Vec<OsString> = Vec::new();
    loop {
        if let Ok(real) = fs::canonicalize(&existing) {
            let mut result = real;
            for part in tail.iter().rev() {
                result.push(part);
            }
            return result;
        }
        let Some(name) = existing.file_name().map(|name| name.to_os_string()) else {
            return path.to_path_buf();
        };
        tail.push(name);
        let Some(parent) = existing.parent() else {
            return path.to_path_buf();
        };
        let next = if parent.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            parent.to_path_buf()
        };
        if next == existing {
            return path.to_path_buf();
        }
        existing = next;
    }
}

/// The gate window's state: the chosen folder, its check result, and any picker error.
#[derive(Debug, Clone)]
pub struct Gate {
    config_dir: PathBuf,
    default_data_dir: PathBuf,
    folder: PathBuf,
    state: FolderState,
    /// Why the app could not open the data, in the state [`FolderState::OpenFailed`].
    reason: String,
    error: Option<String>,
}

impl Gate {
    /// A gate window for `folder`, which was found in `state` at start-up.
    pub fn new(
        config_dir: PathBuf,
        default_data_dir: PathBuf,
        folder: PathBuf,
        state: FolderState,
    ) -> Self {
        Self {
            config_dir,
            default_data_dir,
            folder,
            state,
            reason: String::new(),
            error: None,
        }
    }

    /// A gate window for a chosen `folder` whose data the app could not open, for `reason`. A
    /// choice made here takes effect when the program is started again.
    pub fn open_failed(
        config_dir: PathBuf,
        default_data_dir: PathBuf,
        folder: PathBuf,
        reason: String,
    ) -> Self {
        Self {
            reason,
            ..Self::new(
                config_dir,
                default_data_dir,
                folder,
                FolderState::OpenFailed,
            )
        }
    }

    /// The folder the gate is showing.
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// The folder's state when last checked.
    pub fn state(&self) -> FolderState {
        self.state
    }

    /// The error from the last button press, if it failed.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The message shown for the folder's current state.
    pub fn message(&self) -> String {
        match self.state {
            FolderState::Missing => missing_message(&self.folder),
            FolderState::ReadOnly => read_only_message(&self.folder),
            FolderState::NoData => no_data_message(&self.folder),
            FolderState::Unreadable => unreadable_message(&pointer_path(&self.config_dir)),
            FolderState::Unfinished => UNFINISHED_COPY_NOTICE.to_owned(),
            FolderState::OpenFailed => open_failed_message(&self.folder, &self.reason),
            FolderState::Ready => String::new(),
        }
    }

    fn folders(&self) -> Folders<'_> {
        Folders {
            config: &self.config_dir,
            default: &self.default_data_dir,
        }
    }

    /// Checks the folder again as a start does; `Open` when it can now be opened. A folder that
    /// could not be read from the pointer is read from the pointer again first.
    pub fn try_again(&mut self) -> GateAction {
        self.error = None;
        // Only a new program can try the open again, with the same folder.
        if self.state == FolderState::OpenFailed {
            return GateAction::Open(self.folder.clone());
        }
        if self.state == FolderState::Unreadable {
            match read_pointer(&self.config_dir) {
                Pointer::Unreadable => return GateAction::None,
                Pointer::Absent => self.folder = self.default_data_dir.clone(),
                Pointer::Folder(folder) => self.folder = folder,
            }
        }
        let pointed = match read_pointer(&self.config_dir) {
            Pointer::Unreadable => false,
            Pointer::Absent => paths_equal(&self.folder, &self.default_data_dir),
            Pointer::Folder(folder) => paths_equal(&folder, &self.folder),
        };
        self.state = if pointed {
            current_state(self.folders(), &self.folder)
        } else {
            existing_state(&self.folder)
        };
        if self.state != FolderState::Ready {
            return GateAction::None;
        }
        // Reconnecting the folder the app already points at keeps the record of an old copy.
        let saved = if pointed {
            clear_change(&self.config_dir)
        } else {
            switch_to(self.folders(), &self.folder, &mut files::sync)
                .and_then(|()| clear_change(&self.config_dir))
        };
        match saved {
            Ok(()) => {
                clear_markers(&self.folder, &mut files::sync);
                GateAction::Open(self.folder.clone())
            }
            Err(error) => {
                self.error = Some(format!("Could not save the chosen folder: {error}"));
                GateAction::None
            }
        }
    }

    /// Asks `pick` for another folder; when one is picked, points the app at it and returns it.
    /// Any folder that can be written to is taken: an empty one starts with no saved data.
    pub fn choose_folder(&mut self, pick: &mut dyn FnMut() -> Option<PathBuf>) -> GateAction {
        let Some(folder) = pick() else {
            return GateAction::None;
        };
        let state = check_folder(&folder);
        // The configured folder stays the one "Try again" checks.
        if state != FolderState::Ready {
            self.error = Some(rejected_pick_message(&folder, state));
            return GateAction::None;
        }
        if files::exists(&folder.join(MOVING_MARKER)) {
            self.error = Some(UNFINISHED_COPY_NOTICE.to_owned());
            return GateAction::None;
        }
        let saved = switch_to(self.folders(), &folder, &mut files::sync)
            .and_then(|()| clear_change(&self.config_dir));
        match saved {
            Ok(()) => {
                self.error = None;
                self.folder = folder;
                self.state = state;
                GateAction::Open(self.folder.clone())
            }
            Err(error) => {
                self.error = Some(format!("Could not save the chosen folder: {error}"));
                GateAction::None
            }
        }
    }

    /// The action for Quit: close without opening the app.
    pub fn quit() -> GateAction {
        GateAction::Quit
    }
}

/// Draws one frame of the gate window and returns the button the player pressed, if any.
pub fn gate_view(ui: &mut Ui, style: &Style, gate: &Gate) -> GateRequest {
    let mut request = GateRequest::None;
    egui::Panel::top("folder gate title")
        .exact_size(text::TITLE.size + 22.0)
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::NONE.fill(style.panel).inner_margin(Margin {
            left: 16,
            right: 16,
            top: 0,
            bottom: 0,
        }))
        .show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.add(
                    Label::new(
                        RichText::new("EVE Means of Profit")
                            .font(text::TITLE.font())
                            .color(style.text),
                    )
                    .selectable(false),
                );
            });
        });
    egui::Panel::bottom("folder gate footer")
        .exact_size(48.0)
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::NONE.fill(style.panel).inner_margin(Margin {
            left: 16,
            right: 16,
            top: 0,
            bottom: 0,
        }))
        .show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                if kit::add_button(ui, style, "Quit", ButtonKind::Plain).clicked() {
                    request = GateRequest::Quit;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if kit::add_button(ui, style, "Try again", ButtonKind::Primary).clicked() {
                        request = GateRequest::TryAgain;
                    }
                    if kit::add_button(ui, style, "Choose folder…", ButtonKind::Plain).clicked() {
                        request = GateRequest::ChooseFolder;
                    }
                });
            });
        });
    egui::CentralPanel::default()
        .frame(
            Frame::NONE
                .fill(style.bg)
                .inner_margin(vec2(space::L, 14.0)),
        )
        .show(ui, |ui| {
            ui.add(
                Label::new(
                    RichText::new(gate.message())
                        .font(text::BODY.font())
                        .color(style.text),
                )
                .wrap(),
            );
            // A failed open may have written to the folder, so the line would not be true.
            if gate.state() != FolderState::OpenFailed {
                ui.add_space(space::S);
                ui.add(
                    Label::new(
                        RichText::new(NO_FILES_CHANGED)
                            .font(text::BODY.font())
                            .color(style.mute),
                    )
                    .selectable(false),
                );
            }
            if let Some(error) = gate.error() {
                ui.add_space(space::XS);
                ui.add(
                    Label::new(
                        RichText::new(error)
                            .font(text::BODY.font())
                            .color(style.neg),
                    )
                    .wrap(),
                );
            }
        });
    request
}
