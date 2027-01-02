//! Counts the store's database statements per thread, so a test can tell that drawing a frame runs
//! none: a statement on the window's thread makes the window wait for the disk.
//!
//! The same watch counts, for each database file, the saves this program makes, so that a store
//! asks for the data version again only after one.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use rusqlite::Connection;
use rusqlite::trace::{TraceEvent, TraceEventCodes};

thread_local! {
    static RUN: Cell<u64> = const { Cell::new(0) };
}

/// How many statements this thread has run on these connections since it started.
pub fn run_on_this_thread() -> u64 {
    RUN.get()
}

/// The count of saves for each database file, by the path SQLite gives it.
static SAVES: Mutex<BTreeMap<String, Arc<AtomicU64>>> = Mutex::new(BTreeMap::new());

/// A count that moves each time a connection of this program to the file of `conn` finishes a
/// statement that may have saved something.
pub(crate) fn saves_to(conn: &Connection) -> Arc<AtomicU64> {
    let file = conn.path().unwrap_or_default().to_owned();
    let mut saves = SAVES.lock().unwrap_or_else(PoisonError::into_inner);
    Arc::clone(saves.entry(file).or_default())
}

/// Counts every statement `conn` runs from now on, on the thread that runs it, and every save it
/// makes.
pub(crate) fn count(conn: &mut Connection) -> rusqlite::Result<()> {
    let saves = saves_to(conn);
    conn.trace_v2(
        TraceEventCodes::SQLITE_TRACE_STMT | TraceEventCodes::SQLITE_TRACE_PROFILE,
        Some(move |event: TraceEvent<'_>| {
            // A thread cannot run 2^64 statements, so the count never saturates.
            if let TraceEvent::Stmt(..) = event {
                RUN.set(RUN.get().saturating_add(1));
            }
            // Called when the statement has finished, so a commit is on disk by now.
            if let TraceEvent::Profile(statement, _) = event
                && may_save(&statement.sql())
            {
                saves.fetch_add(1, Ordering::Release);
            }
        }),
    )
}

/// Whether a finished statement can have saved something. Only the reads named here are ruled out,
/// so an unknown statement counts.
fn may_save(sql: &str) -> bool {
    let sql = sql.trim_start();
    !["SELECT", "BEGIN", "PRAGMA data_version"]
        .iter()
        .any(|read| {
            sql.get(..read.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(read))
        })
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::run_on_this_thread;
    use crate::Store;

    #[test]
    fn another_stores_save_shows_and_nothing_new_runs_no_statement() {
        let dir = TempDir::new().expect("a temp folder");
        let path = dir.path().join("user.sqlite");
        let mut window = Store::open(&path, 1_000).expect("opens").store;
        let mut job = Store::open(&path, 1_000).expect("opens").store;
        assert!(window.plans().expect("the plans").is_empty());
        let version = window.data_version();

        let before = run_on_this_thread();
        assert_eq!(window.data_version(), version);
        assert!(window.plans().expect("the plans").is_empty());
        assert_eq!(run_on_this_thread(), before, "nothing was saved");

        job.set_setting("a.test", "1").expect("the setting saves");
        assert_ne!(window.data_version(), version);
        let before = run_on_this_thread();
        window.plans().expect("the plans");
        assert!(run_on_this_thread() > before, "the list was read again");
    }

    #[test]
    fn a_write_from_outside_a_store_shows() {
        let dir = TempDir::new().expect("a temp folder");
        let path = dir.path().join("user.sqlite");
        let window = Store::open(&path, 1_000).expect("opens").store;
        let version = window.data_version();

        rusqlite::Connection::open(&path)
            .expect("a plain connection")
            .execute_batch("CREATE TABLE outside (value TEXT)")
            .expect("a table");

        assert_ne!(window.data_version(), version);
    }

    /// A file's time and length can stay the same across a save, where the clock behind the time
    /// is coarse. The save is counted, so it shows anyway.
    #[test]
    fn a_save_shows_when_the_files_time_and_length_stay() {
        let dir = TempDir::new().expect("a temp folder");
        let path = dir.path().join("user.sqlite");
        let mut job = Store::open(&path, 1_000).expect("opens").store;
        job.set_setting("a.test", "1").expect("the setting saves");
        let window = Store::open(&path, 1_000).expect("opens").store;
        let version = window.data_version();
        let before = std::fs::metadata(&path).expect("the file");
        let modified = before.modified().expect("a time");

        job.set_setting("a.test", "2").expect("the setting saves");
        // No save is going, so closing this second handle drops no lock.
        std::fs::File::options()
            .write(true)
            .open(&path)
            .expect("the file opens")
            .set_modified(modified)
            .expect("the old time");
        let after = std::fs::metadata(&path).expect("the file");
        assert_eq!(after.modified().expect("a time"), modified);
        assert_eq!(after.len(), before.len());

        assert_ne!(window.data_version(), version);
    }

    #[test]
    fn a_save_to_another_file_asks_nothing() {
        let dir = TempDir::new().expect("a temp folder");
        let window = Store::open(&dir.path().join("one.sqlite"), 1_000)
            .expect("opens")
            .store;
        let mut other = Store::open(&dir.path().join("two.sqlite"), 1_000)
            .expect("opens")
            .store;
        let version = window.data_version();
        other.set_setting("a.test", "1").expect("the setting saves");

        let before = run_on_this_thread();
        assert_eq!(window.data_version(), version);
        assert_eq!(run_on_this_thread(), before);
    }
}
