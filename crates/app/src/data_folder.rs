//! Choosing where the app keeps its data: the pointer, a pending folder change, moving the data
//! folder, and the small start-up window shown when a chosen folder is missing or read-only.
//!
//! The pointer (`data-folder.txt`) and the pending record (`data-folder-pending.json`) live in the
//! OS config folder. The Settings page validates a destination with [`check_destination`], writes
//! a pending [`FolderChange`] with [`write_change`], and asks the app to close with
//! [`crate::request_folder_restart`]. The next start calls [`prepare_start`] before opening the log,
//! database or session.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Read};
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
/// The suffix of the staging folder the move builds beside its destination.
const STAGING_SUFFIX: &str = ".eve-mop-part";
/// The file inside the staging folder that lists the top-level entries being moved.
const MANIFEST_FILE: &str = ".eve-mop-manifest.json";
/// The temporary name of the manifest while it is being written.
const MANIFEST_TEMP_FILE: &str = ".eve-mop-manifest.tmp";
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
    if let Some(notice) = unsafe_destination_notice(current, chosen) {
        return DestinationCheck::Refused(notice);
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
            let mut message = format!("Could not read the pending data folder change: {error}.");
            if let Err(clear_error) = clear_change(config_dir) {
                message.push_str(&format!(" Could not clear it: {clear_error}."));
            }
            pending_notice = Some(Notice::error(message));
            None
        }
    };
    if let Some(change) = change {
        return apply_change(
            config_dir,
            default_data_dir,
            &change,
            probe,
            copy_file,
            sleep,
        );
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
    probe: &mut dyn FnMut(&Path) -> io::Result<()>,
    copy_file: &mut dyn FnMut(&Path, &Path) -> io::Result<u64>,
    sleep: &mut dyn FnMut(Duration),
) -> Start {
    match change {
        FolderChange::Move { from, to } => {
            let from_is_dir = fs::metadata(from).is_ok_and(|metadata| metadata.is_dir());
            if !from_is_dir {
                let from_state = check_folder_with(from, probe);
                let to_state = check_folder_with(to, probe);
                if to_state == FolderState::Ready
                    && to.join(USER_DB).is_file()
                    && point_to(config_dir, to, Some(default_data_dir)).is_ok()
                {
                    let mut notices = vec![Notice::info(moved_notice(to))];
                    clear_change_notice(config_dir, &mut notices);
                    return Start::Open {
                        data_dir: to.clone(),
                        notices,
                    };
                }
                return Start::Gate {
                    folder: from.clone(),
                    state: from_state,
                    notices: Vec::new(),
                };
            }
            let outcome = with_default_move_hooks(copy_file, sleep, |hooks| {
                move_data_with_hooks(from, to, config_dir, Some(default_data_dir), hooks)
            });
            match outcome {
                Ok(moved) => {
                    let mut notices = vec![Notice::info(moved_notice(to))];
                    clear_change_notice(config_dir, &mut notices);
                    Start::Open {
                        data_dir: moved,
                        notices,
                    }
                }
                Err(error) => {
                    let mut notices = vec![Notice::error(move_failed_notice(
                        to,
                        from,
                        &error.to_string(),
                    ))];
                    clear_change_notice(config_dir, &mut notices);
                    Start::Open {
                        data_dir: from.clone(),
                        notices,
                    }
                }
            }
        }
        FolderChange::Use { to } => apply_use(config_dir, default_data_dir, to, probe),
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

/// Switches the pointer to an existing app-data folder without moving or touching the old one.
fn apply_use(
    config_dir: &Path,
    default_data_dir: &Path,
    to: &Path,
    probe: &mut dyn FnMut(&Path) -> io::Result<()>,
) -> Start {
    let state = check_folder_with(to, probe);
    if state != FolderState::Ready {
        return Start::Gate {
            folder: to.to_path_buf(),
            state,
            notices: Vec::new(),
        };
    }
    let old = chosen_folder(config_dir, default_data_dir);
    if !to.join(USER_DB).is_file() {
        let mut notices = vec![Notice::error(use_failed_notice(
            to,
            "the folder does not hold app data",
        ))];
        clear_change_notice(config_dir, &mut notices);
        return Start::Open {
            data_dir: old,
            notices,
        };
    }
    if let Err(error) = set_pointer(config_dir, default_data_dir, to) {
        let mut notices = vec![Notice::error(use_failed_notice(to, &error.to_string()))];
        clear_change_notice(config_dir, &mut notices);
        return Start::Open {
            data_dir: old,
            notices,
        };
    }
    let mut notices = vec![Notice::info(using_notice(to))];
    clear_change_notice(config_dir, &mut notices);
    Start::Open {
        data_dir: to.to_path_buf(),
        notices,
    }
}

/// Hooks the move uses for copying, sleeping, renaming and deleting old entries.
struct MoveHooks<'a> {
    copy_file: &'a mut dyn FnMut(&Path, &Path) -> io::Result<u64>,
    sleep: &'a mut dyn FnMut(Duration),
    rename: &'a mut dyn FnMut(&Path, &Path) -> io::Result<()>,
    remove_old_file: &'a mut dyn FnMut(&Path) -> io::Result<()>,
    remove_old_dir_all: &'a mut dyn FnMut(&Path) -> io::Result<()>,
}

/// Runs `run` with the real file-system operations as move hooks.
fn with_default_move_hooks<R>(
    copy_file: &mut dyn FnMut(&Path, &Path) -> io::Result<u64>,
    sleep: &mut dyn FnMut(Duration),
    run: impl FnOnce(&mut MoveHooks<'_>) -> R,
) -> R {
    let mut rename = |from: &Path, to: &Path| fs::rename(from, to);
    let mut remove_old_file = |path: &Path| fs::remove_file(path);
    let mut remove_old_dir_all = |path: &Path| fs::remove_dir_all(path);
    let mut hooks = MoveHooks {
        copy_file,
        sleep,
        rename: &mut rename,
        remove_old_file: &mut remove_old_file,
        remove_old_dir_all: &mut remove_old_dir_all,
    };
    run(&mut hooks)
}

/// Moves every entry of `from` to `to` and points the app at `to`, with rollback on failure.
/// `default_data_dir` is the default data folder when `to` may be that folder, so the pointer is
/// cleared instead of written.
pub fn move_data(
    from: &Path,
    to: &Path,
    config_dir: &Path,
    default_data_dir: Option<&Path>,
) -> io::Result<PathBuf> {
    let mut copy = |source: &Path, dest: &Path| fs::copy(source, dest);
    let mut sleep = std::thread::sleep;
    move_data_with(
        from,
        to,
        config_dir,
        default_data_dir,
        &mut copy,
        &mut sleep,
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
    with_default_move_hooks(copy_file, sleep, |hooks| {
        move_data_with_hooks(from, to, config_dir, default_data_dir, hooks)
    })
}

/// [`move_data`] with all hooks passed in for tests.
fn move_data_with_hooks(
    from: &Path,
    to: &Path,
    config_dir: &Path,
    default_data_dir: Option<&Path>,
    hooks: &mut MoveHooks<'_>,
) -> io::Result<PathBuf> {
    let mut attempt = 0_u32;
    loop {
        match move_once(from, to, config_dir, default_data_dir, hooks) {
            Ok(moved) => return Ok(moved),
            Err(error) if attempt < MOVE_RETRIES && is_retryable(&error) => {
                (hooks.sleep)(MOVE_RETRY_DELAY);
                // `attempt` is below `MOVE_RETRIES` here, so adding one cannot overflow.
                attempt = attempt.saturating_add(1);
            }
            Err(error) => return Err(error),
        }
    }
}

/// One move attempt: copy into staging, verify, commit, point, then delete the old folder.
fn move_once(
    from: &Path,
    to: &Path,
    config_dir: &Path,
    default_data_dir: Option<&Path>,
    hooks: &mut MoveHooks<'_>,
) -> io::Result<PathBuf> {
    let metadata = fs::metadata(from)?;
    if !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the old data folder is not a folder",
        ));
    }
    if let Some(notice) = unsafe_destination_notice(from, to) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, notice));
    }
    let config_rel = config_relative_to_source(from, config_dir);
    let staging = staging_folder(to)?;
    if destination_matches_source(from, to, &config_rel)? {
        if path_exists(&staging)? {
            remove_path(&staging)?;
        }
        finish_recovered_move(from, to, config_dir, default_data_dir, &config_rel, hooks)?;
        return Ok(to.to_path_buf());
    }
    if path_exists(&staging)? {
        recover_staging(to, &staging)?;
    }
    check_move_destination(from, to)?;
    let previous_pointer = read_pointer_bytes(config_dir)?;
    let destination_existed = path_exists(to)?;
    fs::create_dir_all(destination_parent(to))?;
    fs::create_dir(&staging)?;
    let entries = match prepare_staging(from, &staging, &config_rel, hooks) {
        Ok(entries) => entries,
        Err(error) => {
            let cleanup = remove_staging(&staging);
            return Err(combine_errors(error, cleanup));
        }
    };
    commit_staging(to, &staging, &entries, hooks)?;
    if let Err(error) = point_to(config_dir, to, default_data_dir) {
        let restore = restore_pointer_bytes(config_dir, previous_pointer.as_deref());
        let rollback = rollback_committed(to, &entries, !destination_existed);
        let error = combine_errors(error, restore);
        return Err(combine_errors(error, rollback));
    }
    delete_old_with_retries(from, &config_rel, hooks);
    Ok(to.to_path_buf())
}

/// Finishes a move whose destination already holds a complete copy of the source.
fn finish_recovered_move(
    from: &Path,
    to: &Path,
    config_dir: &Path,
    default_data_dir: Option<&Path>,
    config_rel: &Option<PathBuf>,
    hooks: &mut MoveHooks<'_>,
) -> io::Result<()> {
    let previous_pointer = read_pointer_bytes(config_dir)?;
    if let Err(error) = point_to(config_dir, to, default_data_dir) {
        let restore = restore_pointer_bytes(config_dir, previous_pointer.as_deref());
        return Err(combine_errors(error, restore));
    }
    delete_old_with_retries(from, config_rel, hooks);
    Ok(())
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
        } else {
            return Err(unsupported_entry(&from_path));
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
        let link = fs::symlink_metadata(from_path)?;
        if !link.file_type().is_symlink() {
            return Err(unsupported_entry(from_path));
        }
        let metadata = fs::metadata(from_path).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "cannot read the target of the link {}: {error}",
                    from_path.display()
                ),
            )
        })?;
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

/// The error for a file entry the move cannot copy.
fn unsupported_entry(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        format!("cannot move the special file {}", path.display()),
    )
}

/// Checks that every copied entry matches the source's type, bytes and link target.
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
            if !destination_metadata(&to_path)?.is_some_and(|meta| meta.is_dir()) {
                return Err(copy_mismatch(&to_path));
            }
            verify_tree(&from_path, &to_path, &child_rel, config_rel)?;
        } else if file_type.is_file() {
            let Some(copied) = destination_metadata(&to_path)? else {
                return Err(copy_mismatch(&to_path));
            };
            let source_len = fs::metadata(&from_path)?.len();
            if !copied.is_file()
                || copied.len() != source_len
                || !files_equal(&from_path, &to_path)?
            {
                return Err(copy_mismatch(&to_path));
            }
        } else if file_type.is_symlink() {
            let Some(copied) = destination_metadata(&to_path)? else {
                return Err(copy_mismatch(&to_path));
            };
            if !copied.file_type().is_symlink()
                || fs::read_link(&from_path)? != fs::read_link(&to_path)?
            {
                return Err(copy_mismatch(&to_path));
            }
        } else {
            return Err(unsupported_entry(&from_path));
        }
    }
    Ok(())
}

/// The metadata of `path` itself, or `None` when it does not exist.
fn destination_metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Whether `path` exists, counting a broken symbolic link.
fn path_exists(path: &Path) -> io::Result<bool> {
    Ok(destination_metadata(path)?.is_some())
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
            Ok(read) => filled = filled.saturating_add(read),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(filled)
}

/// Whether `to` holds every entry of `from` with the same type, bytes and link target.
fn destination_matches_source(
    from: &Path,
    to: &Path,
    config_rel: &Option<PathBuf>,
) -> io::Result<bool> {
    match fs::metadata(to) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Ok(false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    }
    tree_matches(from, to, Path::new(""), config_rel.as_deref())
}

fn tree_matches(src: &Path, dst: &Path, rel: &Path, config_rel: Option<&Path>) -> io::Result<bool> {
    for entry in sorted_entries(src)? {
        let name = entry.file_name();
        let child_rel = rel.join(&name);
        if is_config_file(&child_rel, config_rel) {
            continue;
        }
        let from_path = entry.path();
        let to_path = dst.join(&name);
        let file_type = entry.file_type()?;
        let Some(copied) = destination_metadata(&to_path)? else {
            return Ok(false);
        };
        if file_type.is_dir() {
            if !copied.is_dir() || !tree_matches(&from_path, &to_path, &child_rel, config_rel)? {
                return Ok(false);
            }
        } else if file_type.is_file() {
            if !copied.is_file() || !files_equal(&from_path, &to_path)? {
                return Ok(false);
            }
        } else if file_type.is_symlink() {
            if !copied.file_type().is_symlink()
                || fs::read_link(&from_path)? != fs::read_link(&to_path)?
            {
                return Ok(false);
            }
        } else {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Deletes every entry of the old folder, skipping the pointer and pending files inside it.
fn delete_old(
    from: &Path,
    config_rel: &Option<PathBuf>,
    hooks: &mut MoveHooks<'_>,
) -> io::Result<()> {
    delete_tree(from, Path::new(""), config_rel.as_deref(), hooks)
}

fn delete_tree(
    dir: &Path,
    rel: &Path,
    config_rel: Option<&Path>,
    hooks: &mut MoveHooks<'_>,
) -> io::Result<()> {
    for entry in sorted_entries(dir)? {
        let name = entry.file_name();
        let child_rel = rel.join(&name);
        if is_config_file(&child_rel, config_rel) {
            continue;
        }
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_dir() && config_rel.is_some_and(|c| c.starts_with(&child_rel)) {
            delete_tree(&path, &child_rel, config_rel, hooks)?;
            if let Err(error) = fs::remove_dir(&path)
                && error.kind() != io::ErrorKind::NotFound
                && error.kind() != io::ErrorKind::DirectoryNotEmpty
            {
                return Err(error);
            }
        } else if file_type.is_dir() {
            match (hooks.remove_old_dir_all)(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        } else {
            match (hooks.remove_old_file)(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

/// Deletes the old folder after a complete committed copy, retrying busy errors and leaving any
/// entries still locked as a harmless duplicate.
fn delete_old_with_retries(from: &Path, config_rel: &Option<PathBuf>, hooks: &mut MoveHooks<'_>) {
    let mut attempt = 0_u32;
    loop {
        match delete_old(from, config_rel, hooks) {
            Ok(()) => return,
            Err(error) => {
                if attempt >= MOVE_RETRIES || !is_retryable(&error) {
                    return;
                }
                (hooks.sleep)(MOVE_RETRY_DELAY);
                // `attempt` is below `MOVE_RETRIES` here, so adding one cannot overflow.
                attempt = attempt.saturating_add(1);
            }
        }
    }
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

/// Where the staging folder for `to` lives, beside `to` with a deterministic app-owned name.
fn staging_folder(to: &Path) -> io::Result<PathBuf> {
    let name = to.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "the destination folder has no name",
        )
    })?;
    let mut staging_name = OsString::from(".");
    staging_name.push(name);
    staging_name.push(STAGING_SUFFIX);
    Ok(to.with_file_name(staging_name))
}

/// The parent folder of `to`, using `.` for a bare file name.
fn destination_parent(to: &Path) -> PathBuf {
    match to.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// The manifest path inside a staging folder.
fn manifest_path(staging: &Path) -> PathBuf {
    staging.join(MANIFEST_FILE)
}

/// Writes the top-level entry names the staging folder holds, before any commit starts.
fn write_manifest(staging: &Path, entries: &[OsString]) -> io::Result<()> {
    let names: Vec<&str> = entries
        .iter()
        .map(|name| {
            name.to_str().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "a moved entry name is not valid UTF-8",
                )
            })
        })
        .collect::<io::Result<_>>()?;
    let text = serde_json::to_string(&names).map_err(io::Error::other)?;
    let temporary = staging.join(MANIFEST_TEMP_FILE);
    fs::write(&temporary, text)?;
    if let Err(error) = fs::rename(&temporary, manifest_path(staging)) {
        let cleanup = remove_file_if_present(&temporary);
        return Err(combine_errors(error, cleanup));
    }
    Ok(())
}

/// Reads the top-level entry names from a staging folder's manifest; a missing one is empty.
fn read_manifest(staging: &Path) -> io::Result<Vec<OsString>> {
    let text = match fs::read_to_string(manifest_path(staging)) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let names: Vec<String> = serde_json::from_str(&text)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let mut entries = Vec::with_capacity(names.len());
    for name in names {
        let mut parts = Path::new(&name).components();
        let valid =
            matches!(parts.next(), Some(std::path::Component::Normal(_))) && parts.next().is_none();
        if !valid || name == POINTER_FILE || name == PENDING_FILE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the move manifest has an unsafe entry name",
            ));
        }
        entries.push(OsString::from(name));
    }
    Ok(entries)
}

/// The top-level names of `from` the move copies, in sorted order.
fn top_level_entries(from: &Path, config_rel: &Option<PathBuf>) -> io::Result<Vec<OsString>> {
    let mut names = Vec::new();
    for entry in sorted_entries(from)? {
        let name = entry.file_name();
        let rel = PathBuf::from(&name);
        if !is_config_file(&rel, config_rel.as_deref()) {
            names.push(name);
        }
    }
    Ok(names)
}

/// Copies `from` into staging, verifies every byte and link, then writes the manifest.
fn prepare_staging(
    from: &Path,
    staging: &Path,
    config_rel: &Option<PathBuf>,
    hooks: &mut MoveHooks<'_>,
) -> io::Result<Vec<OsString>> {
    copy_into(from, staging, config_rel, hooks.copy_file)?;
    verify_copy(from, staging, config_rel)?;
    let entries = top_level_entries(from, config_rel)?;
    write_manifest(staging, &entries)?;
    Ok(entries)
}

/// What a destination folder holds at the moment of commit.
enum DestinationEntries {
    Empty,
    ConfigOnly,
    Other,
}

/// Inspects a destination folder's entries, counting the app's config files as ignored.
fn inspect_destination(to: &Path) -> io::Result<DestinationEntries> {
    let mut has_entry = false;
    for entry in fs::read_dir(to)? {
        let entry = entry?;
        if !is_destination_config_name(&entry.file_name()) {
            return Ok(DestinationEntries::Other);
        }
        has_entry = true;
    }
    if has_entry {
        Ok(DestinationEntries::ConfigOnly)
    } else {
        Ok(DestinationEntries::Empty)
    }
}

/// Commits a prepared staging folder into `to`, cleaning staging on any failure.
fn commit_staging(
    to: &Path,
    staging: &Path,
    entries: &[OsString],
    hooks: &mut MoveHooks<'_>,
) -> io::Result<()> {
    let to_exists = match fs::metadata(to) {
        Ok(metadata) if metadata.is_dir() => true,
        Ok(_) => {
            let error = io::Error::new(io::ErrorKind::AlreadyExists, EMPTY_FOLDER_NOTICE);
            return Err(combine_errors(error, remove_staging(staging)));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(combine_errors(error, remove_staging(staging))),
    };
    if !to_exists {
        return commit_by_rename(to, staging, hooks);
    }
    match inspect_destination(to) {
        Ok(DestinationEntries::Empty) => commit_existing_empty(to, staging, hooks),
        Ok(DestinationEntries::ConfigOnly) => commit_entries(to, staging, entries, hooks),
        Ok(DestinationEntries::Other) => {
            let error = io::Error::new(
                io::ErrorKind::AlreadyExists,
                "the destination folder changed during the move",
            );
            Err(combine_errors(error, remove_staging(staging)))
        }
        Err(error) => Err(combine_errors(error, remove_staging(staging))),
    }
}

/// Commits into a missing destination with one folder rename.
fn commit_by_rename(to: &Path, staging: &Path, hooks: &mut MoveHooks<'_>) -> io::Result<()> {
    if let Err(error) = fs::remove_file(manifest_path(staging)) {
        return Err(combine_errors(error, remove_staging(staging)));
    }
    rename_staging_into_place(to, staging, hooks)
}

/// Commits into an existing empty destination: remove the empty folder, then rename staging.
fn commit_existing_empty(to: &Path, staging: &Path, hooks: &mut MoveHooks<'_>) -> io::Result<()> {
    if let Err(error) = fs::remove_file(manifest_path(staging)) {
        return Err(combine_errors(error, remove_staging(staging)));
    }
    match fs::remove_dir(to) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(combine_errors(error, remove_staging(staging))),
    }
    rename_staging_into_place(to, staging, hooks)
}

/// Renames staging to `to`, leaving any folder that appeared meanwhile untouched.
fn rename_staging_into_place(
    to: &Path,
    staging: &Path,
    hooks: &mut MoveHooks<'_>,
) -> io::Result<()> {
    match path_exists(to) {
        Ok(true) => {
            let error = io::Error::new(
                io::ErrorKind::AlreadyExists,
                "the destination folder appeared before the move finished",
            );
            return Err(combine_errors(error, remove_staging(staging)));
        }
        Ok(false) => {}
        Err(error) => return Err(combine_errors(error, remove_staging(staging))),
    }
    if let Err(error) = (hooks.rename)(staging, to) {
        return Err(combine_errors(error, remove_staging(staging)));
    }
    Ok(())
}

/// Commits into an existing empty or config-only destination entry by entry.
fn commit_entries(
    to: &Path,
    staging: &Path,
    entries: &[OsString],
    hooks: &mut MoveHooks<'_>,
) -> io::Result<()> {
    match destination_contents(to) {
        Ok(DestinationContents::Empty) => {}
        Ok(_) => {
            let error = io::Error::new(
                io::ErrorKind::AlreadyExists,
                "the destination folder changed during the move",
            );
            return Err(combine_errors(error, remove_staging(staging)));
        }
        Err(error) => return Err(combine_errors(error, remove_staging(staging))),
    }
    let mut moved: Vec<OsString> = Vec::new();
    for name in entries {
        let from_entry = staging.join(name);
        let to_entry = to.join(name);
        match path_exists(&to_entry) {
            Ok(false) => {}
            Ok(true) => {
                let error = io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "the destination folder changed during the move",
                );
                return Err(rollback_entries_error(error, to, staging, &moved));
            }
            Err(error) => return Err(rollback_entries_error(error, to, staging, &moved)),
        }
        match (hooks.rename)(&from_entry, &to_entry) {
            Ok(()) => moved.push(name.clone()),
            Err(error) => return Err(rollback_entries_error(error, to, staging, &moved)),
        }
    }
    if let Err(error) = fs::remove_file(manifest_path(staging)) {
        return Err(rollback_entries_error(error, to, staging, entries));
    }
    match fs::remove_dir(staging) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(rollback_entries_error(error, to, staging, entries)),
    }
}

/// Moves already-committed entries back into staging, removes staging, and keeps `primary`.
fn rollback_entries_error(
    primary: io::Error,
    to: &Path,
    staging: &Path,
    moved: &[OsString],
) -> io::Error {
    let moved_back = move_entries_back(to, staging, moved);
    let cleanup = remove_staging(staging);
    let error = combine_errors(primary, moved_back);
    combine_errors(error, cleanup)
}

fn move_entries_back(to: &Path, staging: &Path, moved: &[OsString]) -> io::Result<()> {
    let mut first_error = None;
    for name in moved.iter().rev() {
        let from_path = to.join(name);
        let back_path = staging.join(name);
        if let Err(error) = fs::rename(&from_path, &back_path)
            && error.kind() != io::ErrorKind::NotFound
            && first_error.is_none()
        {
            first_error = Some(error);
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Removes the staging folder; a missing one is fine.
fn remove_staging(staging: &Path) -> io::Result<()> {
    remove_path(staging)
}

/// Rolls back a stale staging folder: removes only manifest entries from `to`, then staging.
fn recover_staging(to: &Path, staging: &Path) -> io::Result<()> {
    let entries = read_manifest(staging)?;
    for name in entries.iter().rev() {
        let destination = to.join(name);
        if path_exists(&destination)? {
            remove_path(&destination)?;
        }
    }
    remove_staging(staging)
}

/// Removes only the committed manifest entries after a pointer update failure.
fn rollback_committed(
    to: &Path,
    entries: &[OsString],
    created_destination: bool,
) -> io::Result<()> {
    let mut first_error = None;
    for name in entries.iter().rev() {
        if let Err(error) = remove_path(&to.join(name))
            && first_error.is_none()
        {
            first_error = Some(error);
        }
    }
    if created_destination
        && let Err(error) = fs::remove_dir(to)
        && error.kind() != io::ErrorKind::NotFound
        && error.kind() != io::ErrorKind::DirectoryNotEmpty
        && first_error.is_none()
    {
        first_error = Some(error);
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

fn combine_errors(primary: io::Error, cleanup: io::Result<()>) -> io::Error {
    match cleanup {
        Ok(()) => primary,
        Err(error) => io::Error::new(
            primary.kind(),
            format!("{primary}; cleanup failed: {error}"),
        ),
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

fn restore_pointer_bytes(config_dir: &Path, previous: Option<&[u8]>) -> io::Result<()> {
    let path = pointer_path(config_dir);
    if let Some(bytes) = previous {
        fs::create_dir_all(config_dir)?;
        fs::write(&path, bytes)
    } else {
        remove_file_if_present(&path)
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
    let mut has_entry = false;
    for entry in fs::read_dir(chosen)? {
        let entry = entry?;
        if is_destination_config_name(&entry.file_name()) {
            continue;
        }
        has_entry = true;
        break;
    }
    if !has_entry {
        return Ok(DestinationContents::Empty);
    }
    if chosen.join(USER_DB).is_file() {
        Ok(DestinationContents::AppData)
    } else {
        Ok(DestinationContents::OtherFiles)
    }
}

/// Whether `name` is one of the app's own config files at a destination root.
fn is_destination_config_name(name: &OsStr) -> bool {
    name == OsStr::new(POINTER_FILE) || name == OsStr::new(PENDING_FILE)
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

    /// Re-checks the folder through `check`; `Open` when it is now ready, after writing the
    /// pointer and clearing any pending record.
    pub fn try_again(&mut self, check: &mut dyn FnMut(&Path) -> FolderState) -> GateAction {
        self.state = check(&self.folder);
        if self.state != FolderState::Ready {
            return GateAction::None;
        }
        match self.save_pointer_and_clear_pending() {
            Ok(()) => {
                self.error = None;
                GateAction::Open(self.folder.clone())
            }
            Err(error) => {
                self.error = Some(format!("Could not save the chosen folder: {error}"));
                GateAction::None
            }
        }
    }

    /// Asks `pick` for another folder; when one is picked, points the app at it and returns it.
    pub fn choose_folder(&mut self, pick: &mut dyn FnMut() -> Option<PathBuf>) -> GateAction {
        let Some(folder) = pick() else {
            return GateAction::None;
        };
        let state = check_folder(&folder);
        if state != FolderState::Ready {
            self.folder = folder;
            self.state = state;
            self.error = None;
            return GateAction::None;
        }
        let previous_folder = self.folder.clone();
        let previous_state = self.state;
        self.folder = folder;
        self.state = state;
        match self.save_pointer_and_clear_pending() {
            Ok(()) => {
                self.error = None;
                GateAction::Open(self.folder.clone())
            }
            Err(error) => {
                self.folder = previous_folder;
                self.state = previous_state;
                self.error = Some(format!("Could not save the chosen folder: {error}"));
                GateAction::None
            }
        }
    }

    /// Writes the pointer to the shown folder, then clears any pending record.
    fn save_pointer_and_clear_pending(&self) -> io::Result<()> {
        write_pointer(&self.config_dir, &self.folder)?;
        clear_change(&self.config_dir)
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
    use std::cell::Cell;
    use std::collections::BTreeMap;
    use std::ffi::OsString;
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

    fn copy_full(from: &Path, to: &Path) -> io::Result<()> {
        fs::create_dir_all(to)?;
        super::copy_into(from, to, &None, &mut |source: &Path, dest: &Path| {
            fs::copy(source, dest)
        })
    }

    #[test]
    fn move_moves_every_entry_and_leaves_only_the_pointer_in_the_old_folder() {
        let tree = Tree::new();
        tree.populate();
        write_pointer(&tree.old, &tree.old).expect("pointer inside source");
        let before = Tree::snapshot(&tree.old);

        let moved = move_data(&tree.old, &tree.new, &tree.old, None).expect("moves");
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
        let ready = std::rc::Rc::new(Cell::new(false));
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
        fs::create_dir_all(&tree.new).expect("picked folder");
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

    #[test]
    fn moving_back_to_the_default_folder_ignores_pointer_and_pending_files() {
        let tree = Tree::new();
        let default = tree.dir.path().join("default");
        fs::create_dir_all(&default).expect("default");
        tree.populate();
        let before = Tree::snapshot(&tree.old);
        write_pointer(&default, &tree.old).expect("pointer in default");
        write_change(
            &default,
            &FolderChange::Move {
                from: tree.old.clone(),
                to: default.clone(),
            },
        )
        .expect("pending in default");

        assert_eq!(
            check_destination(&tree.old, &default),
            DestinationCheck::Move,
            "the pointer and pending files are ignored at the destination"
        );
        let start = prepare_start(&default, &default);

        assert_eq!(
            start,
            Start::Open {
                data_dir: default.clone(),
                notices: vec![Notice::info(moved_notice(&default))],
            }
        );
        assert_eq!(Tree::snapshot(&default), before);
        assert_eq!(fs::read_dir(&tree.old).expect("old").count(), 0);
        assert_eq!(read_pointer(&default), None);
        assert_eq!(read_change(&default).expect("read change"), None);
        assert!(!super::staging_folder(&default).expect("staging").exists());
    }

    #[test]
    fn delete_old_failure_is_retried_then_succeeds() {
        let tree = Tree::new();
        tree.populate();
        write_pointer(&tree.config, &tree.old).expect("pointer");
        let before = Tree::snapshot(&tree.old);
        let fail = Cell::new(true);
        let mut sleep_calls = 0_usize;
        let mut copy = |source: &Path, dest: &Path| fs::copy(source, dest);
        let mut sleep = |_: Duration| sleep_calls += 1;
        let mut rename = |from: &Path, to: &Path| fs::rename(from, to);
        let mut remove_file = |path: &Path| {
            if fail.replace(false) {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "busy"));
            }
            fs::remove_file(path)
        };
        let mut remove_dir_all = |path: &Path| {
            if fail.replace(false) {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "busy"));
            }
            fs::remove_dir_all(path)
        };
        let mut hooks = super::MoveHooks {
            copy_file: &mut copy,
            sleep: &mut sleep,
            rename: &mut rename,
            remove_old_file: &mut remove_file,
            remove_old_dir_all: &mut remove_dir_all,
        };

        let moved =
            super::move_data_with_hooks(&tree.old, &tree.new, &tree.config, None, &mut hooks)
                .expect("moves after retry");

        assert_eq!(moved, tree.new);
        assert_eq!(sleep_calls, 1);
        assert_eq!(Tree::snapshot(&tree.new), before);
        assert_eq!(fs::read_dir(&tree.old).expect("old").count(), 0);
        assert_eq!(read_pointer(&tree.config), Some(tree.new.clone()));
    }

    #[test]
    fn permanent_delete_failure_keeps_the_new_copy_and_pointer_and_succeeds() {
        let tree = Tree::new();
        tree.populate();
        write_pointer(&tree.config, &tree.old).expect("pointer");
        let before = Tree::snapshot(&tree.old);
        let mut sleep_calls = 0_usize;
        let mut copy = |source: &Path, dest: &Path| fs::copy(source, dest);
        let mut sleep = |_: Duration| sleep_calls += 1;
        let mut rename = |from: &Path, to: &Path| fs::rename(from, to);
        let mut remove_file = |_: &Path| {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "still open",
            ))
        };
        let mut remove_dir_all = |_: &Path| {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "still open",
            ))
        };
        let mut hooks = super::MoveHooks {
            copy_file: &mut copy,
            sleep: &mut sleep,
            rename: &mut rename,
            remove_old_file: &mut remove_file,
            remove_old_dir_all: &mut remove_dir_all,
        };

        let moved =
            super::move_data_with_hooks(&tree.old, &tree.new, &tree.config, None, &mut hooks)
                .expect("the complete copy is kept");

        assert_eq!(moved, tree.new);
        assert_eq!(
            sleep_calls,
            usize::try_from(super::MOVE_RETRIES).expect("fits")
        );
        assert_eq!(Tree::snapshot(&tree.new), before);
        assert_eq!(
            Tree::snapshot(&tree.old),
            before,
            "the old copy is left alone"
        );
        assert_eq!(read_pointer(&tree.config), Some(tree.new.clone()));
        assert!(!super::staging_folder(&tree.new).expect("staging").exists());
    }

    #[test]
    fn an_interrupted_move_with_staging_recovers_on_the_next_start() {
        let tree = Tree::new();
        tree.populate();
        let before = Tree::snapshot(&tree.old);
        write_pointer(&tree.config, &tree.old).expect("pointer");
        write_change(
            &tree.config,
            &FolderChange::Move {
                from: tree.old.clone(),
                to: tree.new.clone(),
            },
        )
        .expect("pending");
        let staging = super::staging_folder(&tree.new).expect("staging path");
        fs::create_dir_all(&staging).expect("staging");
        fs::write(staging.join("user.sqlite"), b"partial").expect("partial");
        super::write_manifest(&staging, &[OsString::from("user.sqlite")]).expect("manifest");

        let start = prepare_start(&tree.config, &tree.dir.path().join("default"));

        assert_eq!(
            start,
            Start::Open {
                data_dir: tree.new.clone(),
                notices: vec![Notice::info(moved_notice(&tree.new))],
            }
        );
        assert_eq!(Tree::snapshot(&tree.new), before);
        assert_eq!(fs::read_dir(&tree.old).expect("old").count(), 0);
        assert_eq!(read_pointer(&tree.config), Some(tree.new.clone()));
        assert_eq!(read_change(&tree.config).expect("read change"), None);
        assert!(!staging.exists());
    }

    #[test]
    fn stale_staging_and_partial_destination_are_rolled_back_and_retried() {
        let tree = Tree::new();
        let default = tree.dir.path().join("default");
        fs::create_dir_all(&default).expect("default");
        tree.populate();
        let before = Tree::snapshot(&tree.old);
        write_pointer(&default, &tree.old).expect("pointer");
        write_change(
            &default,
            &FolderChange::Move {
                from: tree.old.clone(),
                to: default.clone(),
            },
        )
        .expect("pending");
        let staging = super::staging_folder(&default).expect("staging path");
        fs::create_dir_all(staging.join("esi")).expect("staging esi");
        super::write_manifest(
            &staging,
            &[OsString::from("esi"), OsString::from("user.sqlite")],
        )
        .expect("manifest");
        fs::create_dir_all(default.join("esi")).expect("partial esi");
        fs::write(default.join("user.sqlite"), b"user-bytes").expect("partial db");

        let start = prepare_start(&default, &default);

        assert_eq!(
            start,
            Start::Open {
                data_dir: default.clone(),
                notices: vec![Notice::info(moved_notice(&default))],
            }
        );
        assert_eq!(Tree::snapshot(&default), before);
        assert_eq!(fs::read_dir(&tree.old).expect("old").count(), 0);
        assert_eq!(read_pointer(&default), None);
        assert_eq!(read_change(&default).expect("read change"), None);
        assert!(!staging.exists());
    }

    #[test]
    fn stale_staging_rollback_keeps_unrelated_destination_files() {
        let tree = Tree::new();
        let default = tree.dir.path().join("default");
        fs::create_dir_all(&default).expect("default");
        tree.populate();
        let before = Tree::snapshot(&tree.old);
        write_pointer(&default, &tree.old).expect("pointer");
        write_change(
            &default,
            &FolderChange::Move {
                from: tree.old.clone(),
                to: default.clone(),
            },
        )
        .expect("pending");
        let staging = super::staging_folder(&default).expect("staging path");
        fs::create_dir_all(&staging).expect("staging");
        super::write_manifest(&staging, &[OsString::from("user.sqlite")]).expect("manifest");
        fs::write(default.join("user.sqlite"), b"user-bytes").expect("partial db");
        fs::write(default.join("keep.txt"), b"keep").expect("unrelated");

        let start = prepare_start(&default, &default);

        let expected = move_failed_notice(&default, &tree.old, "Choose an empty folder");
        assert_eq!(
            start,
            Start::Open {
                data_dir: tree.old.clone(),
                notices: vec![Notice::error(expected)],
            }
        );
        assert_eq!(Tree::snapshot(&tree.old), before);
        assert_eq!(fs::read(default.join("keep.txt")).expect("keep"), b"keep");
        assert!(!default.join("user.sqlite").exists());
        assert!(!staging.exists());
        assert_eq!(read_pointer(&default).as_deref(), Some(tree.old.as_path()));
        assert_eq!(read_change(&default).expect("read change"), None);
    }

    #[test]
    fn complete_destination_with_pending_record_finishes_without_recopying() {
        let tree = Tree::new();
        tree.populate();
        copy_full(&tree.old, &tree.new).expect("complete copy");
        let before = Tree::snapshot(&tree.new);
        write_pointer(&tree.config, &tree.old).expect("pointer");
        write_change(
            &tree.config,
            &FolderChange::Move {
                from: tree.old.clone(),
                to: tree.new.clone(),
            },
        )
        .expect("pending");
        let mut probe = |_: &Path| Ok(());
        let mut copy_hook = |_: &Path, _: &Path| -> io::Result<u64> {
            panic!("a complete destination is not copied again");
        };
        let mut sleep = |_: Duration| panic!("no retry is needed");

        let start = prepare_start_with(
            &tree.config,
            &tree.dir.path().join("default"),
            &mut probe,
            &mut copy_hook,
            &mut sleep,
        );

        assert_eq!(
            start,
            Start::Open {
                data_dir: tree.new.clone(),
                notices: vec![Notice::info(moved_notice(&tree.new))],
            }
        );
        assert_eq!(Tree::snapshot(&tree.new), before);
        assert_eq!(fs::read_dir(&tree.old).expect("old").count(), 0);
        assert_eq!(read_pointer(&tree.config), Some(tree.new.clone()));
        assert_eq!(read_change(&tree.config).expect("read change"), None);
    }

    #[test]
    fn commit_failure_moves_entries_back_and_keeps_unrelated_file() {
        let tree = Tree::new();
        tree.populate();
        fs::create_dir_all(&tree.new).expect("config-only destination");
        fs::write(tree.new.join(super::POINTER_FILE), b"pointer").expect("dest pointer");
        fs::write(tree.new.join(super::PENDING_FILE), b"pending").expect("dest pending");
        write_pointer(&tree.config, &tree.old).expect("pointer");
        let before = Tree::snapshot(&tree.old);
        let new_for_hook = tree.new.clone();
        let mut calls = 0_usize;
        let mut copy = |source: &Path, dest: &Path| fs::copy(source, dest);
        let mut sleep = |_: Duration| panic!("a plain failure does not retry");
        let mut rename = |from: &Path, to: &Path| -> io::Result<()> {
            calls += 1;
            if calls == 1 {
                fs::rename(from, to)?;
                fs::write(new_for_hook.join("keep.txt"), b"keep")?;
                Ok(())
            } else {
                Err(io::Error::other("commit failed"))
            }
        };
        let mut remove_file = |path: &Path| fs::remove_file(path);
        let mut remove_dir_all = |path: &Path| fs::remove_dir_all(path);
        let mut hooks = super::MoveHooks {
            copy_file: &mut copy,
            sleep: &mut sleep,
            rename: &mut rename,
            remove_old_file: &mut remove_file,
            remove_old_dir_all: &mut remove_dir_all,
        };

        let error =
            super::move_data_with_hooks(&tree.old, &tree.new, &tree.config, None, &mut hooks)
                .expect_err("commit fails");

        assert_eq!(error.to_string(), "commit failed");
        let mut names: Vec<String> = fs::read_dir(&tree.new)
            .expect("new")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec![
                super::PENDING_FILE.to_owned(),
                super::POINTER_FILE.to_owned(),
                "keep.txt".to_owned(),
            ]
        );
        assert_eq!(fs::read(tree.new.join("keep.txt")).expect("keep"), b"keep");
        assert_eq!(
            fs::read(tree.new.join(super::POINTER_FILE)).expect("dest pointer"),
            b"pointer"
        );
        assert_eq!(
            fs::read(tree.new.join(super::PENDING_FILE)).expect("dest pending"),
            b"pending"
        );
        assert_eq!(Tree::snapshot(&tree.old), before);
        assert_eq!(read_pointer(&tree.config), Some(tree.old.clone()));
        assert!(!super::staging_folder(&tree.new).expect("staging").exists());
    }

    #[test]
    fn empty_destination_commit_failure_leaves_unrelated_file_and_no_app_files() {
        let tree = Tree::new();
        tree.populate();
        fs::create_dir_all(&tree.new).expect("empty destination");
        write_pointer(&tree.config, &tree.old).expect("pointer");
        let before = Tree::snapshot(&tree.old);
        let new_for_hook = tree.new.clone();
        let mut calls = 0_usize;
        let mut copy = |source: &Path, dest: &Path| fs::copy(source, dest);
        let mut sleep = |_: Duration| panic!("a plain failure does not retry");
        let mut rename = |_: &Path, _: &Path| -> io::Result<()> {
            calls += 1;
            fs::create_dir_all(&new_for_hook)?;
            fs::write(new_for_hook.join("keep.txt"), b"keep")?;
            Err(io::Error::other("commit failed"))
        };
        let mut remove_file = |path: &Path| fs::remove_file(path);
        let mut remove_dir_all = |path: &Path| fs::remove_dir_all(path);
        let mut hooks = super::MoveHooks {
            copy_file: &mut copy,
            sleep: &mut sleep,
            rename: &mut rename,
            remove_old_file: &mut remove_file,
            remove_old_dir_all: &mut remove_dir_all,
        };

        let error =
            super::move_data_with_hooks(&tree.old, &tree.new, &tree.config, None, &mut hooks)
                .expect_err("commit fails");

        assert_eq!(error.to_string(), "commit failed");
        assert_eq!(calls, 1);
        let names: Vec<String> = fs::read_dir(&tree.new)
            .expect("new")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, vec!["keep.txt".to_owned()]);
        assert_eq!(Tree::snapshot(&tree.old), before);
        assert_eq!(read_pointer(&tree.config), Some(tree.old.clone()));
        assert!(!super::staging_folder(&tree.new).expect("staging").exists());
    }

    #[test]
    fn copy_failure_keeps_unrelated_destination_file_and_old_data() {
        let tree = Tree::new();
        tree.populate();
        fs::create_dir_all(&tree.new).expect("empty destination");
        write_pointer(&tree.config, &tree.old).expect("pointer");
        let before = Tree::snapshot(&tree.old);
        let new_for_hook = tree.new.clone();
        let mut copy = |_: &Path, _: &Path| -> io::Result<u64> {
            fs::write(new_for_hook.join("keep.txt"), b"keep")?;
            Err(io::Error::other("disk full"))
        };
        let mut sleep = |_: Duration| panic!("a plain failure does not retry");

        let error = move_data_with(
            &tree.old,
            &tree.new,
            &tree.config,
            None,
            &mut copy,
            &mut sleep,
        )
        .expect_err("copy fails");

        assert_eq!(error.to_string(), "disk full");
        let names: Vec<String> = fs::read_dir(&tree.new)
            .expect("new")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, vec!["keep.txt".to_owned()]);
        assert_eq!(Tree::snapshot(&tree.old), before);
        assert_eq!(read_pointer(&tree.config), Some(tree.old.clone()));
        assert!(!super::staging_folder(&tree.new).expect("staging").exists());
    }

    #[test]
    fn pending_use_to_a_file_shows_the_gate_and_keeps_pending() {
        let tree = Tree::new();
        fs::create_dir_all(&tree.old).expect("old");
        fs::write(tree.old.join("keep.txt"), b"old").expect("old file");
        write_pointer(&tree.config, &tree.old).expect("pointer");
        fs::write(&tree.new, b"not a folder").expect("file");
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
            Start::Gate {
                folder: tree.new.clone(),
                state: FolderState::Missing,
                notices: Vec::new(),
            }
        );
        assert_eq!(read_pointer(&tree.config), Some(tree.old.clone()));
        assert_eq!(
            read_change(&tree.config).expect("read change"),
            Some(FolderChange::Use {
                to: tree.new.clone(),
            })
        );
        assert_eq!(fs::read(tree.old.join("keep.txt")).expect("old"), b"old");
    }

    #[test]
    fn pending_use_to_a_read_only_folder_shows_the_gate_and_keeps_pending() {
        let tree = Tree::new();
        fs::create_dir_all(&tree.old).expect("old");
        fs::create_dir_all(&tree.new).expect("new");
        fs::write(tree.new.join("user.sqlite"), b"existing").expect("db");
        write_pointer(&tree.config, &tree.old).expect("pointer");
        write_change(
            &tree.config,
            &FolderChange::Use {
                to: tree.new.clone(),
            },
        )
        .expect("pending");
        let target = tree.new.clone();
        let mut probe = |path: &Path| {
            if path == target {
                Err(io::Error::new(io::ErrorKind::PermissionDenied, "no"))
            } else {
                Ok(())
            }
        };
        let mut copy = |_: &Path, _: &Path| -> io::Result<u64> { panic!("no copy") };
        let mut sleep = |_: Duration| panic!("no sleep");

        let start = prepare_start_with(
            &tree.config,
            &tree.dir.path().join("default"),
            &mut probe,
            &mut copy,
            &mut sleep,
        );

        assert_eq!(
            start,
            Start::Gate {
                folder: tree.new.clone(),
                state: FolderState::ReadOnly,
                notices: Vec::new(),
            }
        );
        assert_eq!(read_pointer(&tree.config), Some(tree.old.clone()));
        assert_eq!(
            read_change(&tree.config).expect("read change"),
            Some(FolderChange::Use {
                to: tree.new.clone(),
            })
        );
    }

    #[test]
    fn gate_try_again_writes_pointer_and_clears_pending_when_ready() {
        let tree = Tree::new();
        fs::create_dir_all(&tree.new).expect("new");
        write_change(
            &tree.config,
            &FolderChange::Use {
                to: tree.new.clone(),
            },
        )
        .expect("pending");
        let mut gate = Gate::new(tree.config.clone(), tree.new.clone(), FolderState::Missing);

        assert_eq!(
            gate.try_again(&mut |_| FolderState::Missing),
            GateAction::None
        );
        assert_eq!(
            read_change(&tree.config).expect("read change"),
            Some(FolderChange::Use {
                to: tree.new.clone(),
            })
        );
        assert_eq!(
            gate.try_again(&mut |_| FolderState::Ready),
            GateAction::Open(tree.new.clone())
        );
        assert_eq!(read_pointer(&tree.config), Some(tree.new.clone()));
        assert_eq!(read_change(&tree.config).expect("read change"), None);
    }

    #[test]
    fn gate_try_again_keeps_pending_when_the_pointer_cannot_be_written() {
        let tree = Tree::new();
        fs::create_dir_all(&tree.new).expect("new");
        write_change(
            &tree.config,
            &FolderChange::Use {
                to: tree.new.clone(),
            },
        )
        .expect("pending");
        fs::create_dir(super::pointer_path(&tree.config)).expect("block pointer");
        let mut gate = Gate::new(tree.config.clone(), tree.new.clone(), FolderState::Missing);

        let action = gate.try_again(&mut |_| FolderState::Ready);

        assert_eq!(action, GateAction::None);
        assert!(gate.error().is_some());
        assert_eq!(
            read_change(&tree.config).expect("read change"),
            Some(FolderChange::Use {
                to: tree.new.clone(),
            })
        );
    }

    #[test]
    fn gate_choose_folder_with_a_non_directory_updates_the_gate_and_writes_nothing() {
        let tree = Tree::new();
        let picked = tree.dir.path().join("picked-file");
        fs::write(&picked, b"not a folder").expect("file");
        write_change(
            &tree.config,
            &FolderChange::Use {
                to: tree.old.clone(),
            },
        )
        .expect("pending");
        let mut gate = Gate::new(tree.config.clone(), tree.old.clone(), FolderState::Missing);
        let mut pick = || Some(picked.clone());

        let action = gate.choose_folder(&mut pick);

        assert_eq!(action, GateAction::None);
        assert_eq!(gate.folder(), picked.as_path());
        assert_eq!(gate.state(), FolderState::Missing);
        assert_eq!(gate.message(), super::missing_message(&picked));
        assert_eq!(gate.error(), None);
        assert_eq!(read_pointer(&tree.config), None);
        assert_eq!(
            read_change(&tree.config).expect("read change"),
            Some(FolderChange::Use {
                to: tree.old.clone(),
            })
        );
    }

    #[cfg(unix)]
    #[test]
    fn gate_choose_folder_with_a_read_only_unix_pick_shows_read_only_message() {
        use std::os::unix::fs::PermissionsExt;

        if running_as_root() {
            return;
        }
        let tree = Tree::new();
        let picked = tree.dir.path().join("read-only");
        fs::create_dir_all(&picked).expect("picked");
        fs::set_permissions(&picked, fs::Permissions::from_mode(0o555)).expect("chmod");
        let mut gate = Gate::new(tree.config.clone(), tree.old.clone(), FolderState::Missing);
        let mut pick = || Some(picked.clone());

        let action = gate.choose_folder(&mut pick);
        fs::set_permissions(&picked, fs::Permissions::from_mode(0o755)).expect("chmod back");

        assert_eq!(action, GateAction::None);
        assert_eq!(gate.folder(), picked.as_path());
        assert_eq!(gate.state(), FolderState::ReadOnly);
        assert_eq!(gate.message(), super::read_only_message(&picked));
        assert_eq!(read_pointer(&tree.config), None);
        assert!(!super::pending_path(&tree.config).exists());
    }

    #[test]
    fn gate_choose_folder_pointer_failure_keeps_pending() {
        let tree = Tree::new();
        fs::create_dir_all(&tree.new).expect("new");
        write_change(
            &tree.config,
            &FolderChange::Use {
                to: tree.old.clone(),
            },
        )
        .expect("pending");
        fs::create_dir(super::pointer_path(&tree.config)).expect("block pointer");
        let mut gate = Gate::new(tree.config.clone(), tree.old.clone(), FolderState::Missing);
        let mut pick = || Some(tree.new.clone());

        let action = gate.choose_folder(&mut pick);

        assert_eq!(action, GateAction::None);
        assert!(gate.error().is_some());
        assert_eq!(
            read_change(&tree.config).expect("read change"),
            Some(FolderChange::Use {
                to: tree.old.clone(),
            })
        );
    }

    #[test]
    fn pending_move_with_missing_source_uses_ready_destination_with_app_data() {
        let tree = Tree::new();
        fs::create_dir_all(&tree.new).expect("destination");
        fs::write(tree.new.join("user.sqlite"), b"existing").expect("db");
        write_pointer(&tree.config, &tree.old).expect("pointer");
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
        assert_eq!(read_change(&tree.config).expect("read change"), None);
        assert!(!tree.old.exists(), "the missing source is not created");
        assert_eq!(
            fs::read(tree.new.join("user.sqlite")).expect("db"),
            b"existing"
        );
    }

    #[test]
    fn pending_move_with_missing_source_to_default_clears_the_pointer() {
        let tree = Tree::new();
        let default = tree.dir.path().join("default");
        fs::create_dir_all(&default).expect("default");
        fs::write(default.join("user.sqlite"), b"existing").expect("db");
        write_pointer(&tree.config, &tree.old).expect("pointer");
        write_change(
            &tree.config,
            &FolderChange::Move {
                from: tree.old.clone(),
                to: default.clone(),
            },
        )
        .expect("pending");

        let start = prepare_start(&tree.config, &default);

        assert_eq!(
            start,
            Start::Open {
                data_dir: default.clone(),
                notices: vec![Notice::info(moved_notice(&default))],
            }
        );
        assert_eq!(read_pointer(&tree.config), None);
        assert_eq!(read_change(&tree.config).expect("read change"), None);
        assert!(!tree.old.exists());
    }

    #[test]
    fn pending_move_with_missing_source_without_data_shows_gate_and_keeps_pending() {
        let tree = Tree::new();
        write_pointer(&tree.config, &tree.old).expect("pointer");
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
            Start::Gate {
                folder: tree.old.clone(),
                state: FolderState::Missing,
                notices: Vec::new(),
            }
        );
        assert!(!tree.old.exists(), "the missing source is not created");
        assert_eq!(read_pointer(&tree.config), Some(tree.old.clone()));
        assert_eq!(
            read_change(&tree.config).expect("read change"),
            Some(FolderChange::Move {
                from: tree.old.clone(),
                to: tree.new.clone(),
            })
        );
        let mut gate = Gate::new(tree.config.clone(), tree.old.clone(), FolderState::Missing);
        fs::create_dir_all(&tree.old).expect("source appears");
        assert_eq!(
            gate.try_again(&mut check_folder),
            GateAction::Open(tree.old.clone())
        );
        assert_eq!(read_pointer(&tree.config), Some(tree.old.clone()));
        assert_eq!(read_change(&tree.config).expect("read change"), None);
    }

    #[test]
    fn same_length_wrong_bytes_fail_copy_verification() {
        let tree = Tree::new();
        tree.populate();
        write_pointer(&tree.config, &tree.old).expect("pointer");
        let before = Tree::snapshot(&tree.old);
        let mut copy = |from: &Path, to: &Path| -> io::Result<u64> {
            let len = fs::copy(from, to)?;
            if from.file_name() == Some(std::ffi::OsStr::new("user.sqlite")) {
                let size = usize::try_from(len).expect("fits");
                fs::write(to, vec![b'X'; size])?;
            }
            Ok(len)
        };
        let mut sleep = |_: Duration| panic!("a mismatch is not retried");

        let error = move_data_with(
            &tree.old,
            &tree.new,
            &tree.config,
            None,
            &mut copy,
            &mut sleep,
        )
        .expect_err("wrong bytes fail");

        assert!(error.to_string().contains("did not match"), "{error}");
        assert_eq!(Tree::snapshot(&tree.old), before);
        assert!(!tree.new.exists());
        assert_eq!(read_pointer(&tree.config), Some(tree.old.clone()));
        assert!(!super::staging_folder(&tree.new).expect("staging").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_entry_is_copied_with_its_target() {
        use std::os::unix::fs::symlink;

        let tree = Tree::new();
        tree.populate();
        symlink(Path::new("esi/characters.json"), tree.old.join("a-link")).expect("symlink");
        write_pointer(&tree.config, &tree.old).expect("pointer");

        let moved = move_data(&tree.old, &tree.new, &tree.config, None).expect("moves");

        assert_eq!(moved, tree.new);
        let link = tree.new.join("a-link");
        assert!(
            fs::symlink_metadata(&link)
                .expect("link")
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read_link(&link).expect("target"),
            PathBuf::from("esi/characters.json")
        );
        assert_eq!(fs::read(&link).expect("follows target"), b"chars");
        assert_eq!(fs::read_dir(&tree.old).expect("old").count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_with_a_different_target_fails_verification() {
        use std::os::unix::fs::symlink;

        let tree = Tree::new();
        tree.populate();
        symlink(Path::new("esi/characters.json"), tree.old.join("a-link")).expect("symlink");
        write_pointer(&tree.config, &tree.old).expect("pointer");
        let before = Tree::snapshot(&tree.old);
        let staging = super::staging_folder(&tree.new).expect("staging");
        let staging_for_hook = staging.clone();
        let mut changed = false;
        let mut copy = |from: &Path, to: &Path| -> io::Result<u64> {
            let len = fs::copy(from, to)?;
            if !changed {
                changed = true;
                let link = staging_for_hook.join("a-link");
                fs::remove_file(&link)?;
                symlink(Path::new("target-other"), &link)?;
            }
            Ok(len)
        };
        let mut sleep = |_: Duration| panic!("a mismatch is not retried");

        let error = move_data_with(
            &tree.old,
            &tree.new,
            &tree.config,
            None,
            &mut copy,
            &mut sleep,
        )
        .expect_err("different link target fails");

        assert!(error.to_string().contains("did not match"), "{error}");
        assert_eq!(Tree::snapshot(&tree.old), before);
        assert!(!tree.new.exists());
        assert_eq!(read_pointer(&tree.config), Some(tree.old.clone()));
        assert!(!staging.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_special_file_fails_the_move_before_touching_the_old_folder() {
        use std::os::unix::fs::FileTypeExt;
        use std::os::unix::net::UnixListener;

        let tree = Tree::new();
        tree.populate();
        let before = Tree::snapshot(&tree.old);
        let _listener = UnixListener::bind(tree.old.join("socket")).expect("socket");
        write_pointer(&tree.config, &tree.old).expect("pointer");

        let error =
            move_data(&tree.old, &tree.new, &tree.config, None).expect_err("special file fails");

        assert!(error.to_string().contains("special file"), "{error}");
        assert!(
            fs::symlink_metadata(tree.old.join("socket"))
                .expect("socket")
                .file_type()
                .is_socket()
        );
        for (rel, bytes) in &before {
            let target = tree.old.join(rel);
            match bytes {
                Some(content) => {
                    assert_eq!(&fs::read(&target).expect("old file"), content, "{rel}");
                }
                None => assert!(target.is_dir(), "{rel} is a directory"),
            }
        }
        assert!(!tree.new.exists());
        assert_eq!(read_pointer(&tree.config), Some(tree.old.clone()));
        assert!(!super::staging_folder(&tree.new).expect("staging").exists());
    }

    #[test]
    fn a_permission_error_checking_the_folder_is_reported_as_read_only() {
        let folder = Path::new("/not/used");
        let mut probe = |_: &Path| Ok(());
        let mut denied = |_: &Path| Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied"));
        assert_eq!(
            super::check_folder_with_metadata(folder, &mut denied, &mut probe),
            FolderState::ReadOnly
        );
        let mut missing = |_: &Path| Err(io::Error::new(io::ErrorKind::NotFound, "gone"));
        assert_eq!(
            super::check_folder_with_metadata(folder, &mut missing, &mut probe),
            FolderState::Missing
        );
        let mut not_dir = |_: &Path| Err(io::Error::new(io::ErrorKind::NotADirectory, "file"));
        assert_eq!(
            super::check_folder_with_metadata(folder, &mut not_dir, &mut probe),
            FolderState::Missing
        );
    }

    #[test]
    fn move_data_to_the_default_folder_clears_the_pointer() {
        let tree = Tree::new();
        tree.populate();
        let before = Tree::snapshot(&tree.old);
        write_pointer(&tree.config, &tree.old).expect("pointer");

        let moved = move_data(&tree.old, &tree.new, &tree.config, Some(&tree.new)).expect("moves");

        assert_eq!(moved, tree.new);
        assert_eq!(read_pointer(&tree.config), None);
        assert_eq!(Tree::snapshot(&tree.new), before);
        assert_eq!(fs::read_dir(&tree.old).expect("old").count(), 0);
    }
}
