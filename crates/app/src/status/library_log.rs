//! The messages of the libraries (graphics, window and the rest), written into the start log.
//!
//! Warnings and errors are kept, and while the app starts also what the graphics and window
//! libraries report. A library can repeat a message every frame and a log file has a size limit,
//! so each message is written once and all of them share a budget.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use std::cell::Cell;
use std::collections::BTreeSet;
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use log::{Level, LevelFilter, Log, Metadata, Record};

use super::logfile;

/// The most that library lines take of one start's file; the rest is left to the app.
const BUDGET: usize = 262_144;
/// Kept back from the budget for the two lines that say messages are left out.
const NOTICE_ROOM: usize = 256;
const MESSAGE_BUDGET: usize = BUDGET - NOTICE_ROOM;
/// The longest message in bytes; the rest of a longer one is cut off.
const MESSAGE_BYTES: usize = 2_048;
/// What a line holds besides its level and text: the time, two spaces and the line end.
const LINE_BYTES: usize = 22;
/// The libraries whose information lines are kept while the app starts.
const START_TARGETS: [&str; 3] = ["wgpu", "egui_wgpu", "eframe"];
const REPEATS: &str = "repeated library messages are written once";
const FULL: &str = "no more library messages are written";

static LIBRARY: LibraryLog = LibraryLog::new(logfile::write);

thread_local! {
    /// Set while this thread is writing a library message.
    static INSIDE: Cell<bool> = const { Cell::new(false) };
}

/// Takes the libraries' messages from now on. Does nothing when something else already does.
pub fn listen() {
    if log::set_logger(&LIBRARY).is_ok() {
        log::set_max_level(LevelFilter::Info);
    }
}

/// The app has started: from now on only warnings and errors are kept.
pub fn started() {
    LIBRARY.started();
    log::set_max_level(LevelFilter::Warn);
}

struct LibraryLog {
    /// Writes one line: the level, then the text.
    sink: fn(&str, &str),
    started: AtomicBool,
    written: Mutex<Written>,
}

/// What the libraries have put into the log so far.
struct Written {
    messages: BTreeSet<(Level, String)>,
    bytes: usize,
    said_repeats: bool,
    full: bool,
}

impl LibraryLog {
    const fn new(sink: fn(&str, &str)) -> Self {
        Self {
            sink,
            started: AtomicBool::new(false),
            written: Mutex::new(Written {
                messages: BTreeSet::new(),
                bytes: 0,
                said_repeats: false,
                full: false,
            }),
        }
    }

    fn started(&self) {
        self.started.store(true, Ordering::SeqCst);
    }

    /// The line a message adds to the log: the message itself, the first time something is left
    /// out a line saying so, or nothing.
    fn admit(&self, level: Level, text: String) -> Option<(&'static str, String)> {
        let mut written = self.written.lock().unwrap_or_else(PoisonError::into_inner);
        if written.full {
            return None;
        }
        let message = (level, text);
        if written.messages.contains(&message) {
            if written.said_repeats {
                return None;
            }
            written.said_repeats = true;
            return Some(("info", REPEATS.to_owned()));
        }
        let name = level_name(level);
        let total = written
            .bytes
            .checked_add(line_bytes(name, &message.1))
            .filter(|total| *total <= MESSAGE_BUDGET);
        let Some(total) = total else {
            written.full = true;
            return Some(("info", FULL.to_owned()));
        };
        written.bytes = total;
        let text = message.1.clone();
        written.messages.insert(message);
        Some((name, text))
    }
}

impl Log for LibraryLog {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        match metadata.level() {
            Level::Error | Level::Warn => true,
            Level::Info => {
                !self.started.load(Ordering::SeqCst)
                    && START_TARGETS
                        .iter()
                        .any(|start| metadata.target().starts_with(start))
            }
            Level::Debug | Level::Trace => false,
        }
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        // Writing a message's text can itself log: such a call is dropped, or it would never end.
        let Some(_inside) = Inside::enter() else {
            return;
        };
        // The text is made before any lock is taken, as it runs the library's own code.
        let mut text = String::new();
        if write!(text, "{}: {}", record.target(), record.args()).is_err() {
            text.push_str(" (the rest could not be written)");
        }
        // Hidden first, then cut: a cut through a token would leave a part nothing recognises.
        let mut text = logfile::redact(&text);
        text.truncate(text.floor_char_boundary(MESSAGE_BYTES));
        if let Some((level, line)) = self.admit(record.level(), text) {
            (self.sink)(level, &line);
        }
    }

    fn flush(&self) {}
}

/// Marks this thread as writing a library message until dropped.
struct Inside;

impl Inside {
    /// `None` when this thread is already writing one.
    fn enter() -> Option<Self> {
        let first = INSIDE
            .try_with(|inside| !inside.replace(true))
            .unwrap_or(false);
        first.then(|| Self)
    }
}

impl Drop for Inside {
    fn drop(&mut self) {
        // A thread that is ending has no flag left to clear.
        INSIDE
            .try_with(|inside| inside.set(false))
            .unwrap_or_default();
    }
}

fn level_name(level: Level) -> &'static str {
    match level {
        Level::Error => "error",
        Level::Warn => "warn",
        Level::Info | Level::Debug | Level::Trace => "info",
    }
}

/// The bytes a message takes in the file, where each further line of it is indented by two.
fn line_bytes(level: &str, text: &str) -> usize {
    let breaks = text.matches('\n').count();
    [level.len(), text.len(), breaks, breaks]
        .iter()
        .try_fold(LINE_BYTES, |sum, part| sum.checked_add(*part))
        .unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::fmt;

    use log::{Level, Log, Record};

    use super::{BUDGET, FULL, LibraryLog, MESSAGE_BYTES, REPEATS, line_bytes};

    thread_local! {
        static LINES: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) };
    }

    fn keep(level: &str, text: &str) {
        LINES.with_borrow_mut(|lines| lines.push((level.to_owned(), text.to_owned())));
    }

    fn kept() -> Vec<(String, String)> {
        LINES.take()
    }

    fn line(level: &str, text: &str) -> (String, String) {
        (level.to_owned(), text.to_owned())
    }

    fn say(log: &LibraryLog, level: Level, target: &str, args: fmt::Arguments<'_>) {
        log.log(
            &Record::builder()
                .level(level)
                .target(target)
                .args(args)
                .build(),
        );
    }

    #[test]
    fn warnings_and_errors_are_kept_from_every_library_and_debug_from_none() {
        let log = LibraryLog::new(keep);
        say(&log, Level::Error, "ureq", format_args!("lost"));
        say(&log, Level::Warn, "keyring", format_args!("locked"));
        say(&log, Level::Debug, "wgpu", format_args!("detail"));
        say(&log, Level::Trace, "eframe", format_args!("detail"));
        assert_eq!(
            kept(),
            [line("error", "ureq: lost"), line("warn", "keyring: locked")]
        );
    }

    #[test]
    fn information_is_kept_only_from_the_graphics_libraries_and_only_during_the_start() {
        let log = LibraryLog::new(keep);
        for target in ["wgpu_hal::dx12", "egui_wgpu", "eframe::native", "ureq"] {
            say(&log, Level::Info, target, format_args!("ready"));
        }
        assert_eq!(
            kept(),
            [
                line("info", "wgpu_hal::dx12: ready"),
                line("info", "egui_wgpu: ready"),
                line("info", "eframe::native: ready"),
            ]
        );
        log.started();
        say(&log, Level::Info, "wgpu", format_args!("later"));
        say(&log, Level::Warn, "wgpu", format_args!("later"));
        assert_eq!(kept(), [line("warn", "wgpu: later")]);
    }

    #[test]
    fn a_repeated_message_is_written_once_with_one_line_saying_so() {
        let log = LibraryLog::new(keep);
        for _ in 0..3 {
            say(&log, Level::Warn, "wgpu", format_args!("surface lost"));
            say(&log, Level::Warn, "wgpu", format_args!("timed out"));
        }
        say(&log, Level::Error, "wgpu", format_args!("surface lost"));
        assert_eq!(
            kept(),
            [
                line("warn", "wgpu: surface lost"),
                line("warn", "wgpu: timed out"),
                line("info", REPEATS),
                line("error", "wgpu: surface lost"),
            ]
        );
    }

    #[test]
    fn library_lines_stay_within_the_budget_and_end_with_one_line_saying_so() {
        let log = LibraryLog::new(keep);
        let long = "x".repeat(1_000);
        for number in 0..400 {
            say(&log, Level::Warn, "wgpu", format_args!("{number}\n{long}"));
        }
        say(&log, Level::Error, "wgpu", format_args!("short"));
        let lines = kept();
        let bytes: usize = lines
            .iter()
            .map(|(level, text)| line_bytes(level, text))
            .sum();
        assert!(bytes <= BUDGET, "{bytes}");
        assert!(bytes > BUDGET - 2_000, "{bytes}");
        assert_eq!(lines.last(), Some(&line("info", FULL)));
        assert_eq!(lines.iter().filter(|(_, text)| text == FULL).count(), 1);
    }

    #[test]
    fn line_bytes_is_the_length_of_the_line_in_the_file() {
        let written = "2026-01-01 00:00:00 warn one\n  two\n";
        assert_eq!(line_bytes("warn", "one\ntwo"), written.len());
    }

    #[test]
    fn a_long_message_is_cut_between_characters_after_tokens_are_hidden() {
        let log = LibraryLog::new(keep);
        let filler = "é".repeat(MESSAGE_BYTES);
        say(&log, Level::Warn, "t", format_args!("{filler}"));
        let start = "a".repeat(MESSAGE_BYTES - 12);
        say(
            &log,
            Level::Warn,
            "t",
            format_args!("{start} eyJhbGciOi.eyJzdWIi.c2lnbmF0dXJl"),
        );
        let lines = kept();
        assert_eq!(lines[0].1.len(), MESSAGE_BYTES - 1);
        assert!(lines[0].1.ends_with('é'));
        assert_eq!(lines[1].1, format!("t: {start} [hidden]"));
    }

    #[test]
    fn tokens_bearer_values_and_the_home_folder_are_hidden() {
        let log = LibraryLog::new(keep);
        let home = std::env::home_dir().expect("a home folder");
        say(
            &log,
            Level::Error,
            "ureq",
            format_args!("eyJhbGciOi.eyJzdWIi.c2lnbmF0dXJl sent as Bearer abc.def"),
        );
        say(
            &log,
            Level::Error,
            "eframe",
            format_args!("no file {}", home.join("app.ron").display()),
        );
        let lines = kept();
        assert_eq!(lines[0].1, "ureq: [hidden] sent as Bearer [hidden]");
        assert!(
            lines[1].1.starts_with("eframe: no file ~"),
            "{}",
            lines[1].1
        );
        assert!(!lines[1].1.contains(&*home.to_string_lossy()));
    }

    /// Logs while it is being written, as a library's value could.
    struct Noisy<'a>(&'a LibraryLog);

    impl fmt::Display for Noisy<'_> {
        fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
            say(self.0, Level::Error, "inner", format_args!("from inside"));
            out.write_str("outer value")
        }
    }

    #[test]
    fn a_log_call_made_from_inside_a_log_call_is_dropped() {
        let log = LibraryLog::new(keep);
        say(&log, Level::Warn, "t", format_args!("{}", Noisy(&log)));
        say(&log, Level::Warn, "t", format_args!("next"));
        assert_eq!(
            kept(),
            [line("warn", "t: outer value"), line("warn", "t: next")]
        );
    }

    struct Failing;

    impl fmt::Display for Failing {
        fn fmt(&self, _out: &mut fmt::Formatter<'_>) -> fmt::Result {
            Err(fmt::Error)
        }
    }

    #[test]
    fn a_value_that_cannot_be_written_does_not_stop_the_line() {
        let log = LibraryLog::new(keep);
        say(&log, Level::Warn, "t", format_args!("got {Failing}"));
        assert_eq!(
            kept(),
            [line("warn", "t: got  (the rest could not be written)")]
        );
    }
}
