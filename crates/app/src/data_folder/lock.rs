//! The locks that keep one copy of the app on its settings and on its data folder.
//!
//! A lock is held as long as its file is open. The app keeps both until the process ends, and a
//! restarted program does not inherit them.

use std::fs::{self, File, TryLockError};
use std::io;
use std::path::Path;
use std::time::Duration;

/// The lock in the config folder: one copy of the app at a time.
pub const INSTANCE_LOCK_FILE: &str = "data-folder.lock";
/// The lock in a data folder: one copy of the app uses or moves it at a time.
pub const FOLDER_LOCK_FILE: &str = ".eve-mop.lock";
/// The text of the box a second start shows.
pub const ALREADY_OPEN_TEXT: &str = "EVE Means of Profit is already open. Close it, or wait until it has finished moving your data, then start it again.";

/// How long one wait for the other copy lasts.
const WAIT_STEP: Duration = Duration::from_millis(200);
/// How many waits a start makes, ten seconds in all: a restarting copy needs that to end.
const WAIT_STEPS: u32 = 50;
/// How many waits for a data folder, two seconds in all: an ending copy may let go of its folder a
/// moment after its instance lock.
const FOLDER_WAIT_STEPS: u32 = 10;

/// What trying a lock gave.
#[derive(Debug)]
pub enum Lock {
    /// The lock is ours while the file is kept.
    Held(File),
    /// Another copy holds it.
    Busy,
    /// The lock could not be tried, for example on a drive without locks.
    Unavailable(io::Error),
}

/// Tries the lock file at `path`, creating it when missing.
pub fn try_lock(path: &Path) -> Lock {
    let opened = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path);
    let file = match opened {
        Ok(file) => file,
        Err(error) => return Lock::Unavailable(error),
    };
    match file.try_lock() {
        Ok(()) => Lock::Held(file),
        Err(TryLockError::WouldBlock) => Lock::Busy,
        Err(TryLockError::Error(error)) => Lock::Unavailable(error),
    }
}

/// Takes the lock that makes this the only running copy, waiting up to ten seconds for another
/// copy to end.
pub fn lock_instance(config_dir: &Path) -> Lock {
    lock_instance_waiting(config_dir, &mut std::thread::sleep)
}

pub(super) fn lock_instance_waiting(config_dir: &Path, sleep: &mut dyn FnMut(Duration)) -> Lock {
    if let Err(error) = fs::create_dir_all(config_dir) {
        return Lock::Unavailable(error);
    }
    wait_for(&config_dir.join(INSTANCE_LOCK_FILE), WAIT_STEPS, sleep)
}

/// Tries the lock at `path` again, up to `steps` times, while another copy holds it.
fn wait_for(path: &Path, steps: u32, sleep: &mut dyn FnMut(Duration)) -> Lock {
    let mut lock = try_lock(path);
    for _ in 0..steps {
        if !matches!(lock, Lock::Busy) {
            break;
        }
        sleep(WAIT_STEP);
        lock = try_lock(path);
    }
    lock
}

/// Takes the lock of a data folder that is there, waiting a moment for an ending copy.
pub(super) fn wait_for_folder(folder: &Path) -> Lock {
    wait_for(
        &folder.join(FOLDER_LOCK_FILE),
        FOLDER_WAIT_STEPS,
        &mut std::thread::sleep,
    )
}

/// Takes the lock of the data folder the app is about to open, creating the folder when missing.
pub fn lock_data_folder(folder: &Path) -> Lock {
    match fs::create_dir_all(folder) {
        Ok(()) => wait_for_folder(folder),
        Err(error) => Lock::Unavailable(error),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tempfile::TempDir;

    use super::{Lock, WAIT_STEPS, lock_data_folder, lock_instance, lock_instance_waiting};

    #[test]
    fn a_second_start_waits_ten_seconds_and_then_finds_the_app_open() {
        let dir = TempDir::new().expect("temp dir");
        let config = dir.path().join("config");
        let first = lock_instance(&config);
        assert!(matches!(first, Lock::Held(_)));

        let mut waited = Duration::ZERO;
        let second = lock_instance_waiting(&config, &mut |step| waited += step);

        assert!(matches!(second, Lock::Busy), "{second:?}");
        assert_eq!(waited, Duration::from_secs(10));
    }

    #[test]
    fn a_restarted_app_gets_the_lock_once_the_old_one_has_ended() {
        let dir = TempDir::new().expect("temp dir");
        let mut first = Some(lock_instance(dir.path()));
        let mut waits = 0_u32;

        let second = lock_instance_waiting(dir.path(), &mut |_| {
            waits += 1;
            if waits == 3 {
                first = None;
            }
        });

        assert!(matches!(second, Lock::Held(_)), "{second:?}");
        assert!(waits < WAIT_STEPS);
    }

    #[test]
    fn a_data_folder_is_used_by_one_copy_at_a_time() {
        let dir = TempDir::new().expect("temp dir");
        let folder = dir.path().join("data");
        let first = lock_data_folder(&folder);
        assert!(matches!(first, Lock::Held(_)));
        assert!(matches!(lock_data_folder(&folder), Lock::Busy));
        drop(first);
        assert!(matches!(lock_data_folder(&folder), Lock::Held(_)));
    }
}
