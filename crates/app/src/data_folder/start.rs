//! The order of a start: the lock that makes this the only copy, then the pending change and the
//! choice of folder, then the lock on that folder.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::lock::{self, Lock};
use super::{FolderState, Start, prepare_start, skip_move};
use crate::status::Notice;

/// The locks a start took. The app keeps this until the process ends.
#[derive(Debug)]
pub struct StartLocks {
    _instance: Option<File>,
    _folder: Option<File>,
}

/// How a start goes on.
#[derive(Debug)]
pub enum Begin {
    /// Open the app on `data_dir`, keeping `locks` while it runs.
    Open {
        data_dir: PathBuf,
        notices: Vec<Notice>,
        locks: StartLocks,
    },
    /// Show `text` in an information box and exit.
    Stop { text: String },
    /// The player closed the start box.
    Quit,
}

/// Takes the locks and settles the data folder before anything in it is opened. `start_box` shows
/// the start box for a folder that cannot be opened and returns the folder to open instead.
pub fn begin_start(
    config_dir: &Path,
    default_data_dir: &Path,
    start_box: &mut dyn FnMut(&Path, FolderState) -> Option<PathBuf>,
) -> Begin {
    begin_waiting(
        config_dir,
        default_data_dir,
        start_box,
        &mut std::thread::sleep,
    )
}

/// [`begin_start`] with the wait for another copy passed in, so tests do not sleep.
pub(super) fn begin_waiting(
    config_dir: &Path,
    default_data_dir: &Path,
    start_box: &mut dyn FnMut(&Path, FolderState) -> Option<PathBuf>,
    sleep: &mut dyn FnMut(Duration),
) -> Begin {
    let already_open = || Begin::Stop {
        text: lock::ALREADY_OPEN_TEXT.to_owned(),
    };
    // Before anything is read or written: a second start must not touch a move in progress.
    let mut notices = Vec::new();
    let instance = match lock::lock_instance_waiting(config_dir, sleep) {
        Lock::Held(file) => Some(file),
        Lock::Busy => return already_open(),
        Lock::Unavailable(error) => {
            notices.extend(skip_move(config_dir, &error));
            None
        }
    };
    let (data_dir, start_notices) = match prepare_start(config_dir, default_data_dir) {
        Start::Open { data_dir, notices } => (data_dir, notices),
        Start::Gate {
            folder,
            state,
            notices,
        } => match start_box(&folder, state) {
            Some(folder) => (folder, notices),
            None => return Begin::Quit,
        },
        Start::Stop { text } => return Begin::Stop { text },
    };
    let folder = match lock::lock_data_folder(&data_dir) {
        Lock::Held(file) => Some(file),
        Lock::Busy => return already_open(),
        // A drive without locks: the lock on the settings folder still holds.
        Lock::Unavailable(_) => None,
    };
    notices.extend(start_notices);
    Begin::Open {
        data_dir,
        notices,
        locks: StartLocks {
            _instance: instance,
            _folder: folder,
        },
    }
}
