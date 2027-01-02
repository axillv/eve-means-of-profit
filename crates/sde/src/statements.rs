//! Counts the game data's database statements per thread, so a test can tell that drawing a frame runs
//! none: a statement on the window's thread makes the window wait for the disk.

use std::cell::Cell;

use rusqlite::Connection;
use rusqlite::trace::{TraceEvent, TraceEventCodes};

thread_local! {
    static RUN: Cell<u64> = const { Cell::new(0) };
}

/// How many statements this thread has run on these connections since it started.
pub fn run_on_this_thread() -> u64 {
    RUN.get()
}

/// Counts every statement `conn` runs from now on, on the thread that runs it.
pub(crate) fn count(conn: &mut Connection) -> rusqlite::Result<()> {
    conn.trace_v2(
        TraceEventCodes::SQLITE_TRACE_STMT,
        // A thread cannot run 2^64 statements, so the count never saturates.
        Some(|_: TraceEvent<'_>| RUN.set(RUN.get().saturating_add(1))),
    )
}
