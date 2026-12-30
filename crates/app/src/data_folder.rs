//! Choosing where the app keeps its data: the pointer, a pending folder change, moving the data
//! folder, and the small start-up window shown when a chosen folder is missing or read-only.
//!
//! The pointer (`data-folder.txt`) and the pending record (`data-folder-pending.json`) live in the
//! OS config folder. The Settings page validates a destination with [`check_destination`], writes
//! a pending [`FolderChange`] with [`write_change`], and asks the app to close with
//! [`crate::request_folder_restart`]. The next start calls [`prepare_start`] before opening the log,
//! database or session.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use egui::{Frame, Label, Margin, RichText, Ui, vec2};
use mop_update::install::Target;

use crate::kit::{self, ButtonKind};
use crate::status::Notice;
use crate::theme::{Style, space, text};

/// The file in the OS config folder that names the chosen data folder, as plain UTF-8 text.
pub const POINTER_FILE: &str = "data-folder.txt";
/// The file in the OS config folder that records a folder change waiting for the next start.
pub const PENDING_FILE: &str = "data-folder-pending.json";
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
/// The folder holding the app's own database, used to tell app data from other files.
const USER_DB: &str = "user.sqlite";
/// How many extra times a move retries after a busy or permission error.
const MOVE_RETRIES: u32 = 10;
/// How long one retry waits for the old process to let go of its files.
const MOVE_RETRY_DELAY: Duration = Duration::from_millis(200);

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
}

/// What the app must do with the folder the player chose, before any restart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DestinationCheck {
    /// The folder is missing or empty: move everything into it and restart.
    Move,
    /// The folder already holds `user.sqlite`: switch to it without moving anything.
    UseExisting,
    /// The folder cannot be used; the text is the notice shown in the dialog.
    Refused(String),
}

/// A folder change written before the restart and applied at the next start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderChange {
    /// Move every entry of `from` to `to`, then use `to`.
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
    /// The chosen folder is missing or read-only: show the gate window and touch nothing.
    Gate {
        folder: PathBuf,
        state: FolderState,
        notices: Vec<Notice>,
    },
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

/// The pointer file path inside `config_dir`.
pub fn pointer_path(config_dir: &Path) -> PathBuf {
    config_dir.join(POINTER_FILE)
}

/// The pending record path inside `config_dir`.
pub fn pending_path(config_dir: &Path) -> PathBuf {
    config_dir.join(PENDING_FILE)
}

/// The folder named by the pointer in `config_dir`, or `None` when there is none or it is empty.
pub fn read_pointer(config_dir: &Path) -> Option<PathBuf> {
    let Ok(text) = fs::read_to_string(pointer_path(config_dir)) else {
        return None;
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    }
}

/// Writes the pointer in `config_dir` to `folder`, creating `config_dir` when missing.
pub fn write_pointer(config_dir: &Path, folder: &Path) -> io::Result<()> {
    let folder_text = folder.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "the folder path is not valid UTF-8",
        )
    })?;
    fs::create_dir_all(config_dir)?;
    fs::write(pointer_path(config_dir), folder_text)
}

/// Removes the pointer file from `config_dir`; a missing pointer is fine.
pub fn clear_pointer(config_dir: &Path) -> io::Result<()> {
    remove_file_if_present(&pointer_path(config_dir))
}

/// Reads the pending folder change from `config_dir`; `None` when there is none.
pub fn read_change(config_dir: &Path) -> io::Result<Option<FolderChange>> {
    let text = match fs::read_to_string(pending_path(config_dir)) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let action = value
        .get("action")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| bad_record("no action"))?;
    let to = value
        .get("to")
        .and_then(serde_json::Value::as_str)
        .map(PathBuf::from)
        .ok_or_else(|| bad_record("no destination"))?;
    match action {
        "move" => {
            let from = value
                .get("from")
                .and_then(serde_json::Value::as_str)
                .map(PathBuf::from)
                .ok_or_else(|| bad_record("no source"))?;
            Ok(Some(FolderChange::Move { from, to }))
        }
        "use" => Ok(Some(FolderChange::Use { to })),
        _ => Err(bad_record("unknown action")),
    }
}

/// Writes the pending folder change into `config_dir` for the next start to apply.
pub fn write_change(config_dir: &Path, change: &FolderChange) -> io::Result<()> {
    let value = match change {
        FolderChange::Move { from, to } => serde_json::json!({
            "action": "move",
            "from": path_text(from)?,
            "to": path_text(to)?,
        }),
        FolderChange::Use { to } => serde_json::json!({
            "action": "use",
            "to": path_text(to)?,
        }),
    };
    fs::create_dir_all(config_dir)?;
    fs::write(pending_path(config_dir), value.to_string())
}

/// Removes the pending record from `config_dir`; a missing record is fine.
pub fn clear_change(config_dir: &Path) -> io::Result<()> {
    remove_file_if_present(&pending_path(config_dir))
}

/// Whether a pending folder change is recorded in `config_dir`.
pub fn has_pending(config_dir: &Path) -> bool {
    matches!(read_change(config_dir), Ok(Some(_)))
}

/// Checks a chosen destination against the current data folder and what it holds.
pub fn check_destination(current: &Path, chosen: &Path) -> DestinationCheck {
    if paths_equal(current, chosen) {
        return DestinationCheck::Refused(SAME_FOLDER_NOTICE.to_owned());
    }
    let current_real = resolve_path(current);
    let chosen_real = resolve_path(chosen);
    if chosen_real.starts_with(&current_real) {
        return DestinationCheck::Refused(INSIDE_FOLDER_NOTICE.to_owned());
    }
    if current_real.starts_with(&chosen_real) {
        return DestinationCheck::Refused(CONTAINS_FOLDER_NOTICE.to_owned());
    }
    match destination_contents(chosen) {
        Ok(DestinationContents::Missing | DestinationContents::Empty) => DestinationCheck::Move,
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
/// the chosen folder. A folder named by the pointer that is missing or read-only returns
/// [`Start::Gate`] and nothing is created or changed. The default folder with no pointer returns
/// [`Start::Open`] and is created later by the app.
pub fn prepare_start(config_dir: &Path, default_data_dir: &Path) -> Start {
    prepare_start_with(
        config_dir,
        default_data_dir,
        &mut |path: &Path| probe_writable(path),
        &mut |from: &Path, to: &Path| fs::copy(from, to),
        &mut std::thread::sleep,
    )
}

/// [`prepare_start`] with its write probe, file copy and retry sleep passed in for tests.
fn prepare_start_with(
    config_dir: &Path,
    default_data_dir: &Path,
    probe: &mut dyn FnMut(&Path) -> io::Result<()>,
    copy_file: &mut dyn FnMut(&Path, &Path) -> io::Result<u64>,
    sleep: &mut dyn FnMut(Duration),
) -> Start {
    let mut pending_notice = None;
    let change = match read_change(config_dir) {
        Ok(change) => change,
        Err(error) => {
            drop(clear_change(config_dir));
            pending_notice = Some(Notice::error(format!(
                "Could not read the pending data folder change: {error}."
            )));
            None
        }
    };
    if let Some(change) = change {
        return apply_change(config_dir, default_data_dir, &change, copy_file, sleep);
    }
    let chosen = chosen_folder(config_dir, default_data_dir);
    let mut notices = Vec::new();
    if let Some(notice) = pending_notice {
        notices.push(notice);
    }
    if paths_equal(&chosen, default_data_dir) {
        return Start::Open {
            data_dir: default_data_dir.to_path_buf(),
            notices,
        };
    }
    let state = check_folder_with(&chosen, probe);
    if state == FolderState::Ready {
        Start::Open {
            data_dir: chosen,
            notices,
        }
    } else {
        Start::Gate {
            folder: chosen,
            state,
            notices,
        }
    }
}

/// Applies a pending folder change and returns the start that follows it.
fn apply_change(
    config_dir: &Path,
    default_data_dir: &Path,
    change: &FolderChange,
    copy_file: &mut dyn FnMut(&Path, &Path) -> io::Result<u64>,
    sleep: &mut dyn FnMut(Duration),
) -> Start {
    match change {
        FolderChange::Move { from, to } => {
            match move_data_with(
                from,
                to,
                config_dir,
                Some(default_data_dir),
                copy_file,
                sleep,
            ) {
                Ok(moved) => {
                    drop(clear_change(config_dir));
                    Start::Open {
                        data_dir: moved,
                        notices: vec![Notice::info(moved_notice(to))],
                    }
                }
                Err(error) => {
                    drop(clear_change(config_dir));
                    Start::Open {
                        data_dir: from.clone(),
                        notices: vec![Notice::error(move_failed_notice(
                            to,
                            from,
                            &error.to_string(),
                        ))],
                    }
                }
            }
        }
        FolderChange::Use { to } => apply_use(config_dir, default_data_dir, to),
    }
}

/// Switches the pointer to an existing app-data folder without moving or touching the old one.
fn apply_use(config_dir: &Path, default_data_dir: &Path, to: &Path) -> Start {
    let old = chosen_folder(config_dir, default_data_dir);
    if !to.join(USER_DB).is_file() {
        drop(clear_change(config_dir));
        return Start::Open {
            data_dir: old,
            notices: vec![Notice::error(use_failed_notice(
                to,
                "the folder does not hold app data",
            ))],
        };
    }
    if let Err(error) = set_pointer(config_dir, default_data_dir, to) {
        drop(clear_change(config_dir));
        return Start::Open {
            data_dir: old,
            notices: vec![Notice::error(use_failed_notice(to, &error.to_string()))],
        };
    }
    drop(clear_change(config_dir));
    Start::Open {
        data_dir: to.to_path_buf(),
        notices: vec![Notice::info(using_notice(to))],
    }
}

/// Moves every entry of `from` to `to` and points the app at `to`, with rollback on failure.
pub fn move_data(from: &Path, to: &Path, config_dir: &Path) -> io::Result<PathBuf> {
    move_data_with(
        from,
        to,
        config_dir,
        None,
        &mut |source: &Path, dest: &Path| fs::copy(source, dest),
        &mut std::thread::sleep,
    )
}

/// [`move_data`] with a copy hook and a sleep hook for tests, and whether `to` means the default.
fn move_data_with(
    from: &Path,
    to: &Path,
    config_dir: &Path,
    default_data_dir: Option<&Path>,
    copy_file: &mut dyn FnMut(&Path, &Path) -> io::Result<u64>,
    sleep: &mut dyn FnMut(Duration),
) -> io::Result<PathBuf> {
    let mut attempt = 0_u32;
    loop {
        match move_once(from, to, config_dir, default_data_dir, copy_file) {
            Ok(moved) => return Ok(moved),
            Err(error) if attempt < MOVE_RETRIES && is_retryable(&error) => {
                sleep(MOVE_RETRY_DELAY);
                // `attempt` is below `MOVE_RETRIES` here, so adding one cannot overflow.
                attempt = attempt.saturating_add(1);
            }
            Err(error) => return Err(error),
        }
    }
}

/// One move attempt: copy, verify, point, delete, with every failure undone.
fn move_once(
    from: &Path,
    to: &Path,
    config_dir: &Path,
    default_data_dir: Option<&Path>,
    copy_file: &mut dyn FnMut(&Path, &Path) -> io::Result<u64>,
) -> io::Result<PathBuf> {
    let metadata = fs::metadata(from)?;
    if !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the old data folder is not a folder",
        ));
    }
    check_move_destination(from, to)?;
    let existed = match fs::metadata(to) {
        Ok(meta) if meta.is_dir() => true,
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                EMPTY_FOLDER_NOTICE,
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error),
    };
    let created_root = if existed {
        None
    } else {
        create_destination(to)?
    };
    let config_rel = config_relative_to_source(from, config_dir);
    if let Err(error) = copy_into(from, to, &config_rel, copy_file) {
        cleanup_destination(to, existed, created_root.as_deref());
        return Err(error);
    }
    if let Err(error) = verify_copy(from, to, &config_rel) {
        cleanup_destination(to, existed, created_root.as_deref());
        return Err(error);
    }
    let previous_pointer = read_pointer_bytes(config_dir)?;
    if let Err(error) = point_to(config_dir, to, default_data_dir) {
        restore_pointer_bytes(config_dir, previous_pointer.as_deref());
        cleanup_destination(to, existed, created_root.as_deref());
        return Err(error);
    }
    if let Err(error) = delete_old(from, &config_rel) {
        drop(copy_into(to, from, &None, &mut |source, dest| {
            fs::copy(source, dest)
        }));
        restore_pointer_bytes(config_dir, previous_pointer.as_deref());
        cleanup_destination(to, existed, created_root.as_deref());
        return Err(error);
    }
    Ok(to.to_path_buf())
}

/// Refuses a move destination the dialog rules refuse, as an IO error with the notice text.
fn check_move_destination(from: &Path, to: &Path) -> io::Result<()> {
    match check_destination(from, to) {
        DestinationCheck::Move => Ok(()),
        DestinationCheck::UseExisting => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "the folder already holds app data",
        )),
        DestinationCheck::Refused(text) => Err(io::Error::new(io::ErrorKind::InvalidInput, text)),
    }
}

/// The path of `config_dir` relative to `from`, when the config folder sits inside the data folder.
fn config_relative_to_source(from: &Path, config_dir: &Path) -> Option<PathBuf> {
    let from_real = resolve_path(from);
    let config_real = resolve_path(config_dir);
    let relative = config_real.strip_prefix(&from_real).ok()?;
    Some(relative.to_path_buf())
}

/// Copies every entry of `from` into `to`, skipping the pointer and pending files when they sit
/// inside the source folder.
fn copy_into(
    from: &Path,
    to: &Path,
    config_rel: &Option<PathBuf>,
    copy_file: &mut dyn FnMut(&Path, &Path) -> io::Result<u64>,
) -> io::Result<()> {
    copy_tree(from, to, Path::new(""), config_rel.as_deref(), copy_file)
}

fn copy_tree(
    src: &Path,
    dst: &Path,
    rel: &Path,
    config_rel: Option<&Path>,
    copy_file: &mut dyn FnMut(&Path, &Path) -> io::Result<u64>,
) -> io::Result<()> {
    for entry in sorted_entries(src)? {
        let name = entry.file_name();
        let child_rel = rel.join(&name);
        if is_config_file(&child_rel, config_rel) {
            continue;
        }
        let from_path = entry.path();
        let to_path = dst.join(&name);
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            fs::create_dir_all(&to_path)?;
            copy_tree(&from_path, &to_path, &child_rel, config_rel, copy_file)?;
        } else if file_type.is_file() {
            copy_file(&from_path, &to_path)?;
        } else if file_type.is_symlink() {
            copy_symlink(&from_path, &to_path)?;
        }
    }
    Ok(())
}

/// Recreates the symbolic link `from_path` at `to_path`.
fn copy_symlink(from_path: &Path, to_path: &Path) -> io::Result<()> {
    let target = fs::read_link(from_path)?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&target, to_path)
    }
    #[cfg(windows)]
    {
        let metadata = fs::metadata(from_path)?;
        if metadata.is_dir() {
            std::os::windows::fs::symlink_dir(&target, to_path)
        } else {
            std::os::windows::fs::symlink_file(&target, to_path)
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

/// Checks that every file copied has the source's length.
fn verify_copy(from: &Path, to: &Path, config_rel: &Option<PathBuf>) -> io::Result<()> {
    verify_tree(from, to, Path::new(""), config_rel.as_deref())
}

fn verify_tree(src: &Path, dst: &Path, rel: &Path, config_rel: Option<&Path>) -> io::Result<()> {
    for entry in sorted_entries(src)? {
        let name = entry.file_name();
        let child_rel = rel.join(&name);
        if is_config_file(&child_rel, config_rel) {
            continue;
        }
        let from_path = entry.path();
        let to_path = dst.join(&name);
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            if !fs::metadata(&to_path).is_ok_and(|meta| meta.is_dir()) {
                return Err(copy_mismatch(&to_path));
            }
            verify_tree(&from_path, &to_path, &child_rel, config_rel)?;
        } else if file_type.is_file() {
            let source_len = fs::metadata(&from_path)?.len();
            let copied = fs::metadata(&to_path)?;
            if !copied.is_file() || copied.len() != source_len {
                return Err(copy_mismatch(&to_path));
            }
        } else if file_type.is_symlink() && fs::symlink_metadata(&to_path).is_err() {
            return Err(copy_mismatch(&to_path));
        }
    }
    Ok(())
}

/// Deletes every entry of the old folder, skipping the pointer and pending files inside it.
fn delete_old(from: &Path, config_rel: &Option<PathBuf>) -> io::Result<()> {
    delete_tree(from, Path::new(""), config_rel.as_deref())
}

fn delete_tree(dir: &Path, rel: &Path, config_rel: Option<&Path>) -> io::Result<()> {
    for entry in sorted_entries(dir)? {
        let name = entry.file_name();
        let child_rel = rel.join(&name);
        if is_config_file(&child_rel, config_rel) {
            continue;
        }
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_dir() && config_rel.is_some_and(|c| c.starts_with(&child_rel)) {
            delete_tree(&path, &child_rel, config_rel)?;
            if let Err(error) = fs::remove_dir(&path)
                && error.kind() != io::ErrorKind::NotFound
                && error.kind() != io::ErrorKind::DirectoryNotEmpty
            {
                return Err(error);
            }
        } else if file_type.is_dir() {
            fs::remove_dir_all(&path)?;
        } else {
            fs::remove_file(&path)?;
        }
    }
    Ok(())
}

/// Points the app at `to`, or removes the pointer when `to` is the default folder.
fn point_to(config_dir: &Path, to: &Path, default_data_dir: Option<&Path>) -> io::Result<()> {
    if default_data_dir.is_some_and(|default| paths_equal(to, default)) {
        clear_pointer(config_dir)
    } else {
        write_pointer(config_dir, to)
    }
}

/// Points the app at `to`, or removes the pointer when `to` is the default folder.
fn set_pointer(config_dir: &Path, default_data_dir: &Path, to: &Path) -> io::Result<()> {
    point_to(config_dir, to, Some(default_data_dir))
}

/// Creates `to` and returns the highest folder that did not exist before, for cleanup.
fn create_destination(to: &Path) -> io::Result<Option<PathBuf>> {
    let mut missing_root = None;
    let mut current = to.to_path_buf();
    while !current.exists() {
        missing_root = Some(current.clone());
        let Some(parent) = current.parent() else {
            break;
        };
        if parent.as_os_str().is_empty() {
            break;
        }
        current = parent.to_path_buf();
    }
    fs::create_dir_all(to)?;
    Ok(missing_root)
}

/// Removes everything the failed move copied into `to`, and `to` itself when it was created.
fn cleanup_destination(to: &Path, existed: bool, created_root: Option<&Path>) {
    if let Some(root) = created_root {
        drop(remove_path(root));
    } else if existed && let Ok(entries) = fs::read_dir(to) {
        for entry in entries.flatten() {
            drop(remove_path(&entry.path()));
        }
    }
}

fn remove_path(path: &Path) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if metadata.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

/// Reads the pointer bytes so a failed move can put them back exactly.
fn read_pointer_bytes(config_dir: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(pointer_path(config_dir)) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn restore_pointer_bytes(config_dir: &Path, previous: Option<&[u8]>) {
    let path = pointer_path(config_dir);
    if let Some(bytes) = previous {
        drop(fs::create_dir_all(config_dir));
        drop(fs::write(&path, bytes));
    } else {
        drop(remove_file_if_present(&path));
    }
}

fn copy_mismatch(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("the copy of {} did not match", path.display()),
    )
}

fn is_retryable(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::PermissionDenied
        || error.kind() == io::ErrorKind::WouldBlock
        || matches!(error.raw_os_error(), Some(32 | 33))
}

fn sorted_entries(dir: &Path) -> io::Result<Vec<fs::DirEntry>> {
    let mut entries = fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    Ok(entries)
}

fn is_config_file(rel: &Path, config_rel: Option<&Path>) -> bool {
    let Some(config_rel) = config_rel else {
        return false;
    };
    rel == config_rel.join(POINTER_FILE) || rel == config_rel.join(PENDING_FILE)
}

fn path_text(path: &Path) -> io::Result<&str> {
    path.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "the folder path is not valid UTF-8",
        )
    })
}

fn bad_record(reason: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("the pending data folder change is unreadable: {reason}"),
    )
}

fn remove_file_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn chosen_folder(config_dir: &Path, default_data_dir: &Path) -> PathBuf {
    match read_pointer(config_dir) {
        Some(pointer) if !paths_equal(&pointer, default_data_dir) => pointer,
        _ => default_data_dir.to_path_buf(),
    }
}

/// A destination folder's contents, from the point of view of the move rules.
enum DestinationContents {
    Missing,
    Empty,
    AppData,
    OtherFiles,
}

fn destination_contents(chosen: &Path) -> io::Result<DestinationContents> {
    let metadata = match fs::metadata(chosen) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(DestinationContents::Missing);
        }
        Err(error) => return Err(error),
    };
    if !metadata.is_dir() {
        return Ok(DestinationContents::OtherFiles);
    }
    let mut entries = fs::read_dir(chosen)?;
    if entries.next().is_none() {
        return Ok(DestinationContents::Empty);
    }
    if chosen.join(USER_DB).is_file() {
        Ok(DestinationContents::AppData)
    } else {
        Ok(DestinationContents::OtherFiles)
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
    let Ok(metadata) = fs::metadata(folder) else {
        return FolderState::Missing;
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
    let name = format!(
        ".eve-means-of-profit-write-test-{}-{id}",
        std::process::id()
    );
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
    folder: PathBuf,
    state: FolderState,
    error: Option<String>,
}

impl Gate {
    /// A gate window for `folder`, which was found in `state` at start-up.
    pub fn new(config_dir: PathBuf, folder: PathBuf, state: FolderState) -> Self {
        Self {
            config_dir,
            folder,
            state,
            error: None,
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

    /// The error from the last Choose folder… attempt, if it failed.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The message shown for the folder's current state.
    pub fn message(&self) -> String {
        match self.state {
            FolderState::Missing => missing_message(&self.folder),
            FolderState::ReadOnly => read_only_message(&self.folder),
            FolderState::Ready => String::new(),
        }
    }

    /// Re-checks the folder through `check`; `Open` when it is now ready.
    pub fn try_again(&mut self, check: &mut dyn FnMut(&Path) -> FolderState) -> GateAction {
        self.state = check(&self.folder);
        if self.state == FolderState::Ready {
            self.error = None;
            GateAction::Open(self.folder.clone())
        } else {
            GateAction::None
        }
    }

    /// Asks `pick` for another folder; when one is picked, points the app at it and returns it.
    pub fn choose_folder(&mut self, pick: &mut dyn FnMut() -> Option<PathBuf>) -> GateAction {
        let Some(folder) = pick() else {
            return GateAction::None;
        };
        if let Err(error) = clear_change(&self.config_dir) {
            self.error = Some(format!("Could not save the chosen folder: {error}"));
            return GateAction::None;
        }
        if let Err(error) = write_pointer(&self.config_dir, &folder) {
            self.error = Some(format!("Could not save the chosen folder: {error}"));
            return GateAction::None;
        }
        self.error = None;
        GateAction::Open(folder)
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
            ui.add_space(space::S);
            ui.add(
                Label::new(
                    RichText::new(NO_FILES_CHANGED)
                        .font(text::BODY.font())
                        .color(style.mute),
                )
                .selectable(false),
            );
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use egui::vec2;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use tempfile::TempDir;

    use super::{
        AppPlatform, DestinationCheck, FolderChange, FolderState, Gate, GateAction, GateRequest,
        NO_FILES_CHANGED, Start, check_destination, check_folder, check_folder_with, clear_change,
        clear_pointer, gate_view, move_data, move_data_with, move_failed_notice, moved_notice,
        next_to_app_path, prepare_start, prepare_start_with, read_change, read_pointer,
        using_notice, write_change, write_pointer,
    };
    use crate::status::{Level, Notice};
    use crate::theme::Style;

    struct Tree {
        dir: TempDir,
        config: PathBuf,
        old: PathBuf,
        new: PathBuf,
    }

    impl Tree {
        fn new() -> Self {
            let dir = TempDir::new().expect("temp dir");
            let config = dir.path().join("config");
            let old = dir.path().join("old-data");
            let new = dir.path().join("new-data");
            fs::create_dir_all(&config).expect("config");
            Self {
                dir,
                config,
                old,
                new,
            }
        }

        fn populate(&self) {
            let old = &self.old;
            fs::create_dir_all(old.join("esi")).expect("esi");
            fs::create_dir_all(old.join("images")).expect("images");
            fs::create_dir_all(old.join("logs")).expect("logs");
            fs::create_dir_all(old.join("update")).expect("update");
            fs::create_dir_all(old.join("extra/deep")).expect("extra");
            fs::write(old.join("user.sqlite"), b"user-bytes").expect("user");
            fs::write(old.join("user.sqlite-wal"), b"wal-bytes").expect("wal");
            fs::write(old.join("user.sqlite-shm"), b"shm-bytes").expect("shm");
            fs::write(old.join("sde.sqlite"), b"sde-bytes").expect("sde");
            fs::write(old.join("esi/characters.json"), b"chars").expect("chars");
            fs::write(old.join("esi/data-1.json"), b"data-1").expect("data");
            fs::write(old.join("images/types-34-icon.png"), b"icon").expect("icon");
            fs::write(old.join("logs/start-1.log"), b"log").expect("log");
            fs::write(old.join("update/pending.txt"), b"pending").expect("pending");
            fs::write(old.join("extra/deep/file.txt"), b"deep").expect("deep");
        }

        fn snapshot(root: &Path) -> BTreeMap<String, Option<Vec<u8>>> {
            let mut map = BTreeMap::new();
            snapshot_dir(root, root, &mut map);
            map
        }
    }

    fn snapshot_dir(root: &Path, dir: &Path, map: &mut BTreeMap<String, Option<Vec<u8>>>) {
        for entry in fs::read_dir(dir).expect("read dir") {
            let entry = entry.expect("entry");
            let path = entry.path();
            let rel = path
                .strip_prefix(root)
                .expect("relative")
                .to_string_lossy()
                .into_owned();
            if entry.file_type().expect("type").is_dir() {
                map.insert(rel, None);
                snapshot_dir(root, &path, map);
            } else {
                map.insert(rel, Some(fs::read(&path).expect("read file")));
            }
        }
    }

    fn copy_failing_after(allowed: usize) -> impl FnMut(&Path, &Path) -> io::Result<u64> {
        let mut count = 0_usize;
        move |from, to| {
            count += 1;
            if count > allowed {
                fs::write(to, b"partial")?;
                return Err(io::Error::other("disk full"));
            }
            fs::copy(from, to)
        }
    }

    #[test]
    fn move_moves_every_entry_and_leaves_only_the_pointer_in_the_old_folder() {
        let tree = Tree::new();
        tree.populate();
        write_pointer(&tree.old, &tree.old).expect("pointer inside source");
        let before = Tree::snapshot(&tree.old);

        let moved = move_data(&tree.old, &tree.new, &tree.old).expect("moves");
        assert_eq!(moved, tree.new);

        for (rel, bytes) in &before {
            if rel == "data-folder.txt" {
                continue;
            }
            let target = tree.new.join(rel);
            match bytes {
                Some(content) => {
                    assert_eq!(&fs::read(&target).expect("new file"), content, "{rel}");
                }
                None => assert!(target.is_dir(), "{rel} is a directory"),
            }
        }
        assert!(
            !tree.new.join("data-folder.txt").exists(),
            "the pointer inside the source is not copied"
        );
        let old_entries: Vec<String> = fs::read_dir(&tree.old)
            .expect("old dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(old_entries, vec!["data-folder.txt".to_owned()]);
        assert_eq!(
            read_pointer(&tree.old),
            Some(tree.new.clone()),
            "the pointer points at the new folder"
        );
    }

    #[test]
    fn a_move_failing_halfway_rolls_back_the_old_folder_and_removes_the_new_one() {
        let tree = Tree::new();
        tree.populate();
        write_pointer(&tree.config, &tree.old).expect("pointer");
        let before = Tree::snapshot(&tree.old);
        let mut sleep_calls = 0_usize;

        let result = move_data_with(
            &tree.old,
            &tree.new,
            &tree.config,
            None,
            &mut copy_failing_after(2),
            &mut |_| sleep_calls += 1,
        );

        let error = result.expect_err("move fails");
        assert_eq!(error.to_string(), "disk full");
        assert_eq!(sleep_calls, 0, "a plain failure does not retry");
        assert_eq!(
            Tree::snapshot(&tree.old),
            before,
            "old folder is byte-identical"
        );
        assert!(!tree.new.exists(), "the created new folder is removed");
        assert_eq!(read_pointer(&tree.config), Some(tree.old.clone()));
    }

    #[test]
    fn a_move_retries_a_busy_error_and_then_succeeds() {
        let tree = Tree::new();
        tree.populate();
        let mut count = 0_usize;
        let mut sleep_calls = 0_usize;
        let mut copy = |from: &Path, to: &Path| -> io::Result<u64> {
            count += 1;
            if count == 1 {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "busy"));
            }
            fs::copy(from, to)
        };

        let result = move_data_with(
            &tree.old,
            &tree.new,
            &tree.config,
            None,
            &mut copy,
            &mut |_| sleep_calls += 1,
        );

        assert_eq!(result.expect("moves"), tree.new);
        assert_eq!(sleep_calls, 1);
        assert!(tree.new.join("user.sqlite").exists());
    }

    #[test]
    fn prepare_start_applies_a_pending_move_and_writes_the_pointer() {
        let tree = Tree::new();
        tree.populate();
        write_change(
            &tree.config,
            &FolderChange::Move {
                from: tree.old.clone(),
                to: tree.new.clone(),
            },
        )
        .expect("pending");

        let start = prepare_start(&tree.config, &tree.dir.path().join("default"));

        assert_eq!(
            start,
            Start::Open {
                data_dir: tree.new.clone(),
                notices: vec![Notice::info(moved_notice(&tree.new))],
            }
        );
        assert_eq!(read_pointer(&tree.config), Some(tree.new.clone()));
        assert_eq!(read_change(&tree.config).expect("read"), None);
        assert!(tree.new.join("user.sqlite").exists());
        assert!(!tree.old.join("user.sqlite").exists());
    }

    #[test]
    fn prepare_start_pending_move_failure_opens_the_old_folder_with_the_error_notice() {
        let tree = Tree::new();
        tree.populate();
        write_pointer(&tree.config, &tree.old).expect("pointer");
        write_change(
            &tree.config,
            &FolderChange::Move {
                from: tree.old.clone(),
                to: tree.new.clone(),
            },
        )
        .expect("pending");
        let before = Tree::snapshot(&tree.old);
        let mut probe = |_path: &Path| Ok(());
        let mut sleep = |_duration: Duration| panic!("no retry on a plain failure");

        let start = prepare_start_with(
            &tree.config,
            &tree.dir.path().join("default"),
            &mut probe,
            &mut copy_failing_after(3),
            &mut sleep,
        );

        let expected = move_failed_notice(&tree.new, &tree.old, "disk full");
        assert_eq!(
            start,
            Start::Open {
                data_dir: tree.old.clone(),
                notices: vec![Notice::error(expected)],
            }
        );
        assert_eq!(Tree::snapshot(&tree.old), before);
        assert!(!tree.new.exists());
        assert_eq!(read_pointer(&tree.config), Some(tree.old.clone()));
        assert_eq!(read_change(&tree.config).expect("read"), None);

        let next = prepare_start(&tree.config, &tree.dir.path().join("default"));
        assert_eq!(
            next,
            Start::Open {
                data_dir: tree.old.clone(),
                notices: Vec::new(),
            }
        );
    }

    #[test]
    fn prepare_start_pending_move_to_the_default_removes_the_pointer() {
        let tree = Tree::new();
        tree.populate();
        let default = tree.old.clone();
        write_pointer(&tree.config, &tree.old).expect("pointer");
        write_change(
            &tree.config,
            &FolderChange::Move {
                from: tree.old.clone(),
                to: tree.new.clone(),
            },
        )
        .expect("pending");
        let start = prepare_start(&tree.config, &default);
        assert!(matches!(start, Start::Open { data_dir, .. } if data_dir == tree.new));

        // Move back to the default folder clears the pointer again.
        write_change(
            &tree.config,
            &FolderChange::Move {
                from: tree.new.clone(),
                to: default.clone(),
            },
        )
        .expect("pending");
        let back = prepare_start(&tree.config, &default);
        assert_eq!(
            back,
            Start::Open {
                data_dir: default.clone(),
                notices: vec![Notice::info(moved_notice(&default))],
            }
        );
        assert_eq!(read_pointer(&tree.config), None);
    }

    #[test]
    fn prepare_start_use_switches_the_pointer_without_touching_the_old_folder() {
        let tree = Tree::new();
        fs::create_dir_all(&tree.old).expect("old");
        fs::write(tree.old.join("keep.txt"), b"old").expect("old file");
        fs::create_dir_all(&tree.new).expect("new");
        fs::write(tree.new.join("user.sqlite"), b"existing").expect("db");
        write_change(
            &tree.config,
            &FolderChange::Use {
                to: tree.new.clone(),
            },
        )
        .expect("pending");

        let start = prepare_start(&tree.config, &tree.dir.path().join("default"));

        assert_eq!(
            start,
            Start::Open {
                data_dir: tree.new.clone(),
                notices: vec![Notice::info(using_notice(&tree.new))],
            }
        );
        assert_eq!(read_pointer(&tree.config), Some(tree.new.clone()));
        assert_eq!(read_change(&tree.config).expect("read"), None);
        assert_eq!(fs::read(tree.old.join("keep.txt")).expect("old"), b"old");
        assert_eq!(
            fs::read(tree.new.join("user.sqlite")).expect("db"),
            b"existing"
        );
        assert!(!tree.old.join("user.sqlite").exists());
    }

    #[test]
    fn predict_a_use_without_app_data_fails_with_the_use_notice() {
        let tree = Tree::new();
        fs::create_dir_all(&tree.new).expect("new");
        fs::write(tree.new.join("other.txt"), b"x").expect("file");
        write_pointer(&tree.config, &tree.old).expect("pointer");
        write_change(
            &tree.config,
            &FolderChange::Use {
                to: tree.new.clone(),
            },
        )
        .expect("pending");

        let start = prepare_start(&tree.config, &tree.dir.path().join("default"));

        assert_eq!(
            start,
            Start::Open {
                data_dir: tree.old.clone(),
                notices: vec![Notice::error(super::use_failed_notice(
                    &tree.new,
                    "the folder does not hold app data"
                ))],
            }
        );
        assert_eq!(read_pointer(&tree.config), Some(tree.old.clone()));
        assert_eq!(read_change(&tree.config).expect("read"), None);
    }

    #[test]
    fn a_pointer_to_a_missing_folder_shows_the_gate_and_creates_nothing() {
        let tree = Tree::new();
        tree.populate();
        write_pointer(&tree.config, &tree.new).expect("pointer");

        let start = prepare_start(&tree.config, &tree.dir.path().join("default"));

        assert_eq!(
            start,
            Start::Gate {
                folder: tree.new.clone(),
                state: FolderState::Missing,
                notices: Vec::new(),
            }
        );
        assert!(!tree.new.exists(), "the missing folder stays missing");
        let mut gate = Gate::new(tree.config.clone(), tree.new.clone(), FolderState::Missing);
        assert_eq!(
            gate.message(),
            format!(
                "The data folder {} is not available. Connect the drive and try again, or choose another folder.",
                tree.new.display()
            )
        );
        let action = gate.try_again(&mut |_| FolderState::Missing);
        assert_eq!(action, GateAction::None);
        assert!(!tree.new.exists());

        fs::create_dir_all(&tree.new).expect("folder appears");
        fs::write(tree.new.join("user.sqlite"), b"db").expect("data");
        let action = gate.try_again(&mut check_folder);
        assert_eq!(action, GateAction::Open(tree.new));
    }

    #[test]
    fn read_only_folder_message_and_probe_hook() {
        let tree = Tree::new();
        fs::create_dir_all(&tree.new).expect("folder");
        let mut failing = |_path: &Path| Err(io::Error::new(io::ErrorKind::PermissionDenied, "no"));
        assert_eq!(
            check_folder_with(&tree.new, &mut failing),
            FolderState::ReadOnly
        );
        let gate = Gate::new(tree.config.clone(), tree.new.clone(), FolderState::ReadOnly);
        assert_eq!(
            gate.message(),
            format!(
                "The data folder {} cannot be written to. Fix its permissions and try again, or choose another folder.",
                tree.new.display()
            )
        );
        let file = tree.old.clone();
        fs::write(&file, b"not a folder").expect("file");
        assert_eq!(check_folder(&file), FolderState::Missing);
        assert_eq!(NO_FILES_CHANGED, "No files were changed.");
    }

    #[cfg(unix)]
    #[test]
    fn a_unix_read_only_folder_is_read_only() {
        use std::os::unix::fs::PermissionsExt;

        if running_as_root() {
            return;
        }
        let tree = Tree::new();
        fs::create_dir_all(&tree.new).expect("folder");
        fs::set_permissions(&tree.new, fs::Permissions::from_mode(0o555)).expect("chmod");
        let state = check_folder(&tree.new);
        fs::set_permissions(&tree.new, fs::Permissions::from_mode(0o755)).expect("chmod");
        assert_eq!(state, FolderState::ReadOnly);
    }

    #[cfg(unix)]
    fn running_as_root() -> bool {
        match std::process::Command::new("id").arg("-u").output() {
            Ok(output) => output.stdout == b"0\n",
            Err(_) => false,
        }
    }

    #[test]
    fn destination_checks_refuse_unsafe_folders_and_pick_move_or_use() {
        let tree = Tree::new();
        fs::create_dir_all(&tree.old).expect("old");
        fs::create_dir_all(tree.old.join("inside")).expect("inside");
        let parent = tree.old.parent().expect("parent").to_path_buf();

        assert_eq!(
            check_destination(&tree.old, &tree.old),
            DestinationCheck::Refused(super::SAME_FOLDER_NOTICE.to_owned())
        );
        assert_eq!(
            check_destination(&tree.old, &tree.old.join("inside")),
            DestinationCheck::Refused(super::INSIDE_FOLDER_NOTICE.to_owned())
        );
        assert_eq!(
            check_destination(&tree.old, &parent),
            DestinationCheck::Refused(super::CONTAINS_FOLDER_NOTICE.to_owned())
        );
        assert_eq!(
            check_destination(&tree.old, &tree.new),
            DestinationCheck::Move
        );
        fs::create_dir_all(&tree.new).expect("new");
        assert_eq!(
            check_destination(&tree.old, &tree.new),
            DestinationCheck::Move
        );
        fs::write(tree.new.join("user.sqlite"), b"db").expect("db");
        assert_eq!(
            check_destination(&tree.old, &tree.new),
            DestinationCheck::UseExisting
        );
        let other = tree.dir.path().join("other");
        fs::create_dir_all(&other).expect("other");
        fs::write(other.join("notes.txt"), b"x").expect("notes");
        assert_eq!(
            check_destination(&tree.old, &other),
            DestinationCheck::Refused(super::EMPTY_FOLDER_NOTICE.to_owned())
        );
    }

    #[test]
    fn the_player_texts_are_the_promised_ones() {
        let to = Path::new("/new/folder");
        let old = Path::new("/old/folder");
        assert_eq!(moved_notice(to), "Data folder moved to /new/folder.");
        assert_eq!(using_notice(to), "Using data folder /new/folder.");
        assert_eq!(
            move_failed_notice(to, old, "disk full"),
            "Could not move the data to /new/folder: disk full. The app still uses /old/folder."
        );
        assert_eq!(
            move_failed_notice(to, old, "disk full."),
            "Could not move the data to /new/folder: disk full. The app still uses /old/folder."
        );
        assert_eq!(
            super::use_failed_notice(to, "no app data"),
            "Could not use the data folder /new/folder: no app data."
        );
        assert_eq!(
            super::SAME_FOLDER_NOTICE,
            "That is the current data folder."
        );
        assert_eq!(
            super::INSIDE_FOLDER_NOTICE,
            "That folder is inside the current data folder."
        );
        assert_eq!(
            super::CONTAINS_FOLDER_NOTICE,
            "That folder holds the current data folder."
        );
        assert_eq!(super::EMPTY_FOLDER_NOTICE, "Choose an empty folder.");
    }

    #[test]
    fn destination_writability_checks_new_folder_through_its_existing_parent() {
        let tree = Tree::new();
        let new_folder = tree.dir.path().join("parent/new-data");
        fs::create_dir_all(new_folder.parent().expect("parent")).expect("parent");
        super::check_destination_writable(&new_folder).expect("parent is writable");
        assert!(!new_folder.exists(), "the probe creates no folder");
        let file = tree.dir.path().join("not-a-folder");
        fs::write(&file, b"x").expect("file");
        let error = super::check_destination_writable(&file).expect_err("a file is not writable");
        assert!(!error.to_string().is_empty());
    }

    #[test]
    fn next_to_app_follows_each_platforms_rule() {
        assert_eq!(
            next_to_app_path(
                AppPlatform::Windows,
                None,
                Path::new("C:/Games/EVE/eve.exe"),
                Some(Path::new("C:/Games/EVE/eve.exe")),
            ),
            Some(PathBuf::from("C:/Games/EVE/data"))
        );
        assert_eq!(
            next_to_app_path(
                AppPlatform::Linux,
                Some(Path::new("/home/pilot/Apps/eve.AppImage")),
                Path::new("/tmp/.mount/usr/bin/eve"),
                Some(Path::new("/home/pilot/Apps/eve.AppImage")),
            ),
            Some(PathBuf::from("/home/pilot/Apps/data"))
        );
        assert_eq!(
            next_to_app_path(
                AppPlatform::Linux,
                None,
                Path::new("/home/pilot/EVE/eve-means-of-profit"),
                None,
            ),
            Some(PathBuf::from("/home/pilot/EVE/data"))
        );
        assert_eq!(
            next_to_app_path(
                AppPlatform::Mac,
                None,
                Path::new("/Applications/EVE Means of Profit.app/Contents/MacOS/eve"),
                Some(Path::new("/Applications/EVE Means of Profit.app")),
            ),
            Some(PathBuf::from("/Applications/eve-means-of-profit-data"))
        );
    }

    #[test]
    fn choose_folder_with_an_injected_picker_writes_the_pointer_and_clears_pending() {
        let tree = Tree::new();
        fs::create_dir_all(&tree.new).expect("picked");
        write_change(
            &tree.config,
            &FolderChange::Move {
                from: tree.old.clone(),
                to: tree.dir.path().join("other"),
            },
        )
        .expect("pending");
        let mut gate = Gate::new(tree.config.clone(), tree.old.clone(), FolderState::Missing);
        let mut pick = || Some(tree.new.clone());

        let action = gate.choose_folder(&mut pick);

        assert_eq!(action, GateAction::Open(tree.new.clone()));
        assert_eq!(read_pointer(&tree.config), Some(tree.new.clone()));
        assert_eq!(read_change(&tree.config).expect("read"), None);
        assert_eq!(Gate::quit(), GateAction::Quit);

        let mut none = || None;
        assert_eq!(gate.choose_folder(&mut none), GateAction::None);
        assert_eq!(read_pointer(&tree.config), Some(tree.new.clone()));
    }

    struct GateUi {
        gate: Gate,
        request: GateRequest,
    }

    fn gate_harness(gate: Gate) -> Harness<'static, GateUi> {
        let style = Style::eve_dense();
        let ready = std::rc::Rc::new(std::cell::Cell::new(false));
        Harness::builder()
            .with_size(vec2(620.0, 260.0))
            .build_ui_state(
                move |ui, state: &mut GateUi| {
                    style.apply(ui.ctx());
                    if !ready.replace(true) {
                        return;
                    }
                    let request = gate_view(ui, &style, &state.gate);
                    if request != GateRequest::None {
                        state.request = request;
                    }
                },
                GateUi {
                    gate,
                    request: GateRequest::None,
                },
            )
    }

    #[test]
    fn gate_view_shows_the_exact_message_and_three_buttons() {
        let tree = Tree::new();
        let gate = Gate::new(tree.config.clone(), tree.new.clone(), FolderState::Missing);
        let mut harness = gate_harness(gate);
        harness.run_steps(2);
        let message = format!(
            "The data folder {} is not available. Connect the drive and try again, or choose another folder.",
            tree.new.display()
        );
        assert!(harness.query_by_label(&message).is_some());
        assert!(harness.query_by_label("No files were changed.").is_some());
        assert!(harness.query_by_label("Quit").is_some());
        assert!(harness.query_by_label("Choose folder…").is_some());
        assert!(harness.query_by_label("Try again").is_some());

        harness.get_by_label("Try again").click();
        harness.run_steps(2);
        assert_eq!(harness.state().request, GateRequest::TryAgain);

        harness.state_mut().request = GateRequest::None;
        harness.get_by_label("Choose folder…").click();
        harness.run_steps(2);
        assert_eq!(harness.state().request, GateRequest::ChooseFolder);

        harness.state_mut().request = GateRequest::None;
        harness.get_by_label("Quit").click();
        harness.run_steps(2);
        assert_eq!(harness.state().request, GateRequest::Quit);
    }

    #[test]
    fn missing_gate_try_again_does_not_create_the_folder_and_opens_after_it_appears() {
        let tree = Tree::new();
        let mut gate = Gate::new(tree.config.clone(), tree.new.clone(), FolderState::Missing);
        let action = gate.try_again(&mut check_folder);
        assert_eq!(action, GateAction::None);
        assert!(!tree.new.exists(), "Try again creates nothing");

        fs::create_dir_all(&tree.new).expect("drive connects");
        let action = gate.try_again(&mut check_folder);
        assert_eq!(action, GateAction::Open(tree.new));
    }

    #[test]
    fn gate_reports_a_pointer_write_failure_on_choose_folder() {
        let tree = Tree::new();
        fs::remove_dir_all(&tree.config).expect("remove config dir");
        fs::write(&tree.config, b"a file where the config folder goes").expect("file");
        let mut gate = Gate::new(tree.config.clone(), tree.old.clone(), FolderState::Missing);
        let mut pick = || Some(tree.new.clone());
        let action = gate.choose_folder(&mut pick);
        assert_eq!(action, GateAction::None);
        assert!(gate.error().is_some());
        assert_eq!(NO_FILES_CHANGED, "No files were changed.");
    }

    #[test]
    fn notice_levels_are_kept_for_start_notices() {
        let tree = Tree::new();
        tree.populate();
        write_change(
            &tree.config,
            &FolderChange::Move {
                from: tree.old.clone(),
                to: tree.new.clone(),
            },
        )
        .expect("pending");
        let start = prepare_start(&tree.config, &tree.dir.path().join("default"));
        let Start::Open { notices, .. } = start else {
            panic!("should open");
        };
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].level, Level::Notice);
        clear_pointer(&tree.config).expect("clear pointer");
        clear_change(&tree.config).expect("clear change");
    }
}
