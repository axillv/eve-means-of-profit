//! The log file in the data folder: one file per start, the last few starts kept, and every
//! notice the app shows written into it. Login tokens never reach the file, and the user's home
//! folder is written as `~`.
//!
//! A log must never stop the app: a failed write is dropped, and with no log installed (tests, or
//! before start-up) [`write`] does nothing.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// How many start files are kept; the oldest is deleted when another start opens a log.
pub const KEEP: usize = 5;
/// The largest size of one start's file. One line that says no more follows may pass it.
pub const MAX_BYTES: u64 = 1_048_576;

const LAST_SECOND: i64 = 253_402_300_799;
const SECONDS_PER_DAY: i64 = 86_400;

/// The log the process writes to, set once at start-up.
static LOG: Mutex<Option<Log>> = Mutex::new(None);

/// One start's log file: the open file and the bytes written into it so far.
pub struct Log {
    file: File,
    written: u64,
    full: bool,
}

/// The folder that holds the start files, `logs` inside the data folder.
pub fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join("logs")
}

impl Log {
    /// Opens `data_dir/logs/start-<now>.log` for appending, creating the folder and the file when
    /// missing, then deletes the oldest start files so that at most [`KEEP`] remain.
    pub fn open(data_dir: &Path, now: i64) -> io::Result<(Log, PathBuf)> {
        let folder = folder(data_dir);
        fs::create_dir_all(&folder)?;
        let path = folder.join(format!("start-{now}.log"));
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let written = file.metadata()?.len();
        prune(&folder)?;
        let log = Log {
            file,
            written,
            full: false,
        };
        Ok((log, path))
    }

    /// Appends one line: the UTC time, the level, then the text with its own newlines indented.
    /// When the line would take the file past [`MAX_BYTES`], one line saying so is written
    /// instead and nothing follows it. Write errors are ignored.
    pub fn line(&mut self, now: i64, level: &str, text: &str) {
        if self.full {
            return;
        }
        let text = redact(text).replace('\n', "\n  ");
        let line = format!("{} {level} {text}\n", utc(now));
        let size = u64::try_from(line.len()).unwrap_or(u64::MAX);
        if self
            .written
            .checked_add(size)
            .is_some_and(|total| total <= MAX_BYTES)
        {
            self.append(&line);
        } else {
            // This one short line is allowed past the limit: it says why nothing follows it.
            let full = format!("{} log full: later lines are dropped\n", utc(now));
            self.append(&full);
            self.full = true;
        }
    }

    fn append(&mut self, line: &str) {
        if self.file.write_all(line.as_bytes()).is_ok() {
            let size = u64::try_from(line.len()).unwrap_or(u64::MAX);
            // At most the one short full notice ever goes past MAX_BYTES, so nothing overflows.
            self.written = self.written.saturating_add(size);
        }
    }
}

/// Keeps `log` for [`write`] to use; a second call replaces the first.
pub fn install(log: Log) {
    *slot() = Some(log);
}

/// Closes the installed log by dropping its file. Later [`write`] calls do nothing until a new log
/// is installed; a start that launches another program calls this first so the log file is free.
pub fn close() {
    *slot() = None;
}

/// Writes one line to the installed log, stamped with the current time. Does nothing when no log
/// is installed, and never panics: a poisoned lock is taken over.
pub fn write(level: &str, text: &str) {
    let mut slot = slot();
    if let Some(log) = slot.as_mut() {
        log.line(now_unix(), level, text);
    }
}

/// The text of every start file in `data_dir/logs`, oldest first, each after a line naming it.
/// A missing `logs` folder gives an empty string.
pub fn kept_text(data_dir: &Path) -> io::Result<String> {
    let folder = folder(data_dir);
    if !folder.is_dir() {
        return Ok(String::new());
    }
    let mut starts = starts(&folder)?;
    starts.sort_by_key(|(time, _)| *time);
    let mut text = String::new();
    for (_, name) in starts {
        text.push_str(&format!("=== {name} ===\n"));
        text.push_str(&fs::read_to_string(folder.join(&name))?);
    }
    Ok(text)
}

/// The time as `YYYY-MM-DD HH:MM:SS` in UTC. A time outside the years 1970 to 9999 is written as
/// the number itself.
pub fn utc(now: i64) -> String {
    if !(0..=LAST_SECOND).contains(&now) {
        return now.to_string();
    }
    // `now` is in `0..=LAST_SECOND`, so Euclidean rounding matches plain division.
    let Some((year, month, day)) = civil_from_days(now.div_euclid(SECONDS_PER_DAY)) else {
        return now.to_string();
    };
    let seconds = now.rem_euclid(SECONDS_PER_DAY);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        seconds.div_euclid(3_600),
        seconds.rem_euclid(3_600).div_euclid(60),
        seconds.rem_euclid(60)
    )
}

/// `text` with tokens, secret values and bearer values replaced by `[hidden]`, and the user's
/// home folder by `~`.
pub fn redact(text: &str) -> String {
    let text = hide_secrets(text);
    match home() {
        Some(home) => hide_home(&text, home),
        None => text,
    }
}

fn hide_secrets(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(byte) = bytes.get(index) {
        if let Some((after, end)) = hidden_at(bytes, index) {
            if let Some(part) = bytes.get(index..after) {
                out.extend_from_slice(part);
            }
            out.extend_from_slice(b"[hidden]");
            index = end;
        } else {
            out.push(*byte);
            // `bytes.get(index)` matched, so `index` is below the length.
            index = index.saturating_add(1);
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The user's home folder, asked for once.
fn home() -> Option<&'static str> {
    static HOME: OnceLock<Option<String>> = OnceLock::new();
    HOME.get_or_init(|| std::env::home_dir().map(|home| home.to_string_lossy().into_owned()))
        .as_deref()
}

/// `text` with the folder `home` written as `~`, also where the path has `/` for `\` or its `\`
/// doubled, as in the `Debug` form of a path. A Windows path is matched in any letter case. A root
/// is left alone: it names nobody.
fn hide_home(text: &str, home: &str) -> String {
    let home = home.trim_end_matches(['/', '\\']);
    let windows = home.as_bytes().get(1) == Some(&b':');
    if home.is_empty() || (windows && home.len() == 2) {
        return text.to_owned();
    }
    let forms = [
        home.to_owned(),
        home.replace('\\', "/"),
        home.replace('\\', "\\\\"),
    ];
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        if let Some(after) = forms
            .iter()
            .find_map(|path| after_path(rest, path, windows))
        {
            out.push('~');
            rest = after;
        } else {
            out.push(first);
            rest = rest.get(first.len_utf8()..).unwrap_or_default();
        }
    }
    out
}

/// What follows `path` when `text` starts with it and the path's last name ends there, so that
/// `/Users/al` is not found in `/Users/alice`.
fn after_path<'a>(text: &'a str, path: &str, any_case: bool) -> Option<&'a str> {
    let (head, after) = text.split_at_checked(path.len())?;
    let same = if any_case {
        head.eq_ignore_ascii_case(path)
    } else {
        head == path
    };
    if !same {
        return None;
    }
    let mut next = after.chars();
    let name_goes_on = match next.next() {
        // A dot can also end a sentence.
        Some('.') => next.next().is_some_and(char::is_alphanumeric),
        Some(other) => other.is_alphanumeric() || other == '_' || other == '-',
        None => false,
    };
    (!name_goes_on).then_some(after)
}

/// The time of the day and the civil date for a count of days since 1970, or `None` on overflow.
fn civil_from_days(days: i64) -> Option<(i64, i64, i64)> {
    let z = days.checked_add(719_468)?;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era = day_of_era
        .checked_sub(day_of_era.div_euclid(1_460))?
        .checked_add(day_of_era.div_euclid(36_524))?
        .checked_sub(day_of_era.div_euclid(146_096))?
        .div_euclid(365);
    let year = year_of_era.checked_add(era.checked_mul(400)?)?;
    let day_of_year = day_of_era
        .checked_sub(year_of_era.checked_mul(365)?)?
        .checked_sub(year_of_era.div_euclid(4))?
        .checked_add(year_of_era.div_euclid(100))?;
    let month_zero = day_of_year.checked_mul(5)?.checked_add(2)?.div_euclid(153);
    let day = day_of_year
        .checked_sub(month_zero.checked_mul(153)?.checked_add(2)?.div_euclid(5))?
        .checked_add(1)?;
    let month = if month_zero < 10 {
        month_zero.checked_add(3)?
    } else {
        month_zero.checked_sub(9)?
    };
    let year = if month <= 2 {
        year.checked_add(1)?
    } else {
        year
    };
    Some((year, month, day))
}

/// The current Unix time; a clock before 1970 counts as the epoch.
fn now_unix() -> i64 {
    let Ok(elapsed) = SystemTime::now().duration_since(UNIX_EPOCH) else {
        return 0;
    };
    i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
}

fn slot() -> MutexGuard<'static, Option<Log>> {
    match LOG.lock() {
        Ok(slot) => slot,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// The start files in `folder` with the time from their name.
fn starts(folder: &Path) -> io::Result<Vec<(u64, String)>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(time) = start_time(name) else {
            continue;
        };
        found.push((time, name.to_owned()));
    }
    Ok(found)
}

/// The Unix time in a file named `start-<digits>.log`, or `None` for any other name.
fn start_time(name: &str) -> Option<u64> {
    let digits = name.strip_prefix("start-")?.strip_suffix(".log")?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Deletes the oldest start files so that at most [`KEEP`] remain. Other files are left alone.
fn prune(folder: &Path) -> io::Result<()> {
    let mut starts = starts(folder)?;
    starts.sort_by_key(|(time, _)| *time);
    while starts.len() > KEEP {
        let (_, name) = starts.remove(0);
        fs::remove_file(folder.join(name))?;
    }
    Ok(())
}

/// Where to start writing `[hidden]` and where to carry on, when a secret starts at `start`;
/// `after` is the end of the part kept before it.
fn hidden_at(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    if let Some(end) = token_end(bytes, start) {
        return Some((start, end));
    }
    if let Some(found) = secret_value(bytes, start) {
        return Some(found);
    }
    bearer_value(bytes, start)
}

/// `eyJ` then three parts of token characters separated by dots: a login token.
fn token_end(bytes: &[u8], start: usize) -> Option<usize> {
    if !bytes.get(start..)?.starts_with(b"eyJ") {
        return None;
    }
    let mut index = start.checked_add(3)?;
    index = token_run(bytes, index)?;
    index = expect_byte(bytes, index, b'.')?;
    index = token_run(bytes, index)?;
    index = expect_byte(bytes, index, b'.')?;
    Some(token_run_or_end(bytes, index))
}

fn expect_byte(bytes: &[u8], index: usize, wanted: u8) -> Option<usize> {
    if bytes.get(index).copied() == Some(wanted) {
        index.checked_add(1)
    } else {
        None
    }
}

/// The end of one or more token characters, or `None` when there are none.
fn token_run(bytes: &[u8], mut index: usize) -> Option<usize> {
    let start = index;
    index = token_run_or_end(bytes, index);
    (index > start).then_some(index)
}

/// The end of zero or more token characters.
fn token_run_or_end(bytes: &[u8], mut index: usize) -> usize {
    while bytes.get(index).is_some_and(|byte| is_token_byte(*byte)) {
        // `bytes.get(index)` matched, so `index` is below the length.
        index = index.saturating_add(1);
    }
    index
}

fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

/// The value after a secret's key, as kept-prefix end and value end. The key must not follow a
/// letter, digit or `_`, and the value runs to the next stop character.
fn secret_value(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    if let Some(previous) = start.checked_sub(1).and_then(|at| bytes.get(at))
        && (previous.is_ascii_alphanumeric() || *previous == b'_')
    {
        return None;
    }
    let rest = bytes.get(start..)?;
    let key = SECRET_KEYS.iter().find(|key| rest.starts_with(key))?;
    let mut index = start.checked_add(key.len())?;
    if bytes.get(index).copied() == Some(b'=') {
        index = index.checked_add(1)?;
    } else if bytes.get(index).copied() == Some(b'"')
        && index.checked_add(1).and_then(|at| bytes.get(at).copied()) == Some(b':')
    {
        index = index.checked_add(2)?;
    } else {
        return None;
    }
    while bytes.get(index).copied() == Some(b' ') {
        index = index.checked_add(1)?;
    }
    if bytes.get(index).copied() == Some(b'"') {
        index = index.checked_add(1)?;
    }
    let value = index;
    while bytes.get(index).is_some_and(|byte| !is_stop_byte(*byte)) {
        index = index.checked_add(1)?;
    }
    Some((value, index))
}

/// The keys whose value is a secret, longest first so `code_verifier` is not read as `code`.
const SECRET_KEYS: [&[u8]; 5] = [
    b"client_secret",
    b"code_verifier",
    b"refresh_token",
    b"access_token",
    b"code",
];

fn is_stop_byte(byte: u8) -> bool {
    byte.is_ascii_whitespace() || matches!(byte, b'&' | b'"' | b',')
}

/// The value after `Bearer `, as kept-prefix end and value end.
fn bearer_value(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    if !bytes.get(start..)?.starts_with(b"Bearer ") {
        return None;
    }
    let value = start.checked_add(7)?;
    let mut end = value;
    while bytes
        .get(end)
        .is_some_and(|byte| !byte.is_ascii_whitespace())
    {
        end = end.checked_add(1)?;
    }
    (end > value).then_some((value, end))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use tempfile::tempdir;

    use super::{
        KEEP, Log, MAX_BYTES, close, folder, hide_home, install, kept_text, redact, utc, write,
    };

    const START: i64 = 1_765_450_923;

    #[test]
    fn utc_writes_the_civil_time_and_leaves_out_of_range_numbers_alone() {
        assert_eq!(utc(0), "1970-01-01 00:00:00");
        assert_eq!(utc(951_782_400), "2000-02-29 00:00:00");
        assert_eq!(utc(1_796_947_199), "2026-12-10 23:59:59");
        assert_eq!(utc(-5), "-5");
        assert_eq!(utc(253_402_300_800), "253402300800");
    }

    #[test]
    fn open_names_the_file_after_the_start_and_line_writes_time_level_and_text() {
        let dir = tempdir().expect("tempdir");
        let (mut log, path) = Log::open(dir.path(), START).expect("open");
        assert_eq!(
            path,
            dir.path().join("logs").join(format!("start-{START}.log"))
        );
        log.line(
            START,
            "error",
            "Could not refresh Main orders.\nEVE is down",
        );
        assert_eq!(
            fs::read_to_string(&path).expect("read"),
            "2025-12-11 11:02:03 error Could not refresh Main orders.\n  EVE is down\n"
        );
    }

    #[test]
    fn open_keeps_the_newest_starts_and_leaves_other_files_alone() {
        let dir = tempdir().expect("tempdir");
        let logs = dir.path().join("logs");
        fs::create_dir_all(&logs).expect("logs");
        for start in [100, 200, 300, 400, 500, 600, 99] {
            fs::write(logs.join(format!("start-{start}.log")), "old").expect("write");
        }
        fs::write(logs.join("notes.txt"), "keep").expect("write");
        let (_log, path) = Log::open(dir.path(), 700).expect("open");
        assert_eq!(path, logs.join("start-700.log"));
        let mut names: Vec<String> = fs::read_dir(&logs)
            .expect("read")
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
            [
                "notes.txt",
                "start-300.log",
                "start-400.log",
                "start-500.log",
                "start-600.log",
                "start-700.log",
            ]
        );
        assert_eq!(
            fs::read_dir(&logs).expect("read").count(),
            KEEP + 1,
            "five starts and the notes file"
        );
    }

    #[test]
    fn redact_hides_tokens_secrets_and_bearer_values_and_leaves_lookalikes() {
        assert_eq!(
            redact("token eyJhbGciOi.eyJzdWIi.c2lnbmF0dXJl end"),
            "token [hidden] end"
        );
        assert_eq!(
            redact("GET /callback?code=Ab12-xY&state=AAAA"),
            "GET /callback?code=[hidden]&state=AAAA"
        );
        assert_eq!(
            redact("{\"refresh_token\": \"abc+/=\", \"x\": 1}"),
            "{\"refresh_token\": \"[hidden]\", \"x\": 1}"
        );
        assert_eq!(
            redact("Authorization: Bearer abc.def"),
            "Authorization: Bearer [hidden]"
        );
        assert_eq!(
            redact("error_code=403 barcode=5"),
            "error_code=403 barcode=5"
        );
    }

    #[test]
    fn redact_writes_the_home_folder_of_this_computer_as_a_tilde() {
        let home = std::env::home_dir().expect("a home folder");
        let path = home.join("eve").join("user.sqlite");
        let line = redact(&format!("cannot open {}", path.display()));
        assert!(line.starts_with("cannot open ~"), "{line}");
        assert!(!line.contains(&*home.to_string_lossy()), "{line}");
    }

    #[test]
    fn hide_home_finds_the_path_as_written_with_slashes_and_in_debug_form() {
        let home = r"C:\Users\Al";
        assert_eq!(
            hide_home(r"open C:\Users\Al\eve.db failed", home),
            r"open ~\eve.db failed"
        );
        assert_eq!(hide_home("open C:/Users/Al/eve.db", home), "open ~/eve.db");
        assert_eq!(
            hide_home(&format!("{:?}", r"C:\Users\Al\eve.db"), home),
            r#""~\\eve.db""#
        );
        assert_eq!(hide_home(r"c:\users\AL and C:\USERS\al.", home), "~ and ~.");
        assert_eq!(
            hide_home("/home/al: /home/al/x, \"/home/al\"", "/home/al/"),
            "~: ~/x, \"~\""
        );
    }

    #[test]
    fn hide_home_matches_whole_names_only_and_leaves_a_root_alone() {
        for other in [
            "/Users/alice/x",
            "/Users/al-2",
            "/Users/al_old",
            "/Users/al.bak",
            "/users/al",
        ] {
            assert_eq!(hide_home(other, "/Users/al"), other);
        }
        assert_eq!(
            hide_home(r"C:\Users\Alice", r"C:\Users\Al"),
            r"C:\Users\Alice"
        );
        for root in ["", "/", r"\", "C:", r"C:\"] {
            assert_eq!(
                hide_home(r"C:\data and /var/x", root),
                r"C:\data and /var/x"
            );
        }
    }

    #[test]
    fn a_line_past_the_limit_is_replaced_by_one_full_notice_and_nothing_follows_it() {
        let dir = tempdir().expect("tempdir");
        let (mut log, path) = Log::open(dir.path(), START).expect("open");
        log.line(START, "notice", "short");
        let long = "x".repeat(usize::try_from(MAX_BYTES).expect("fits"));
        log.line(START, "notice", &long);
        let after_full = fs::read_to_string(&path).expect("read");
        assert!(after_full.contains("notice short"));
        assert_eq!(
            after_full
                .matches("log full: later lines are dropped")
                .count(),
            1
        );
        log.line(START, "error", "later");
        assert_eq!(fs::read_to_string(&path).expect("read"), after_full);
    }

    #[test]
    fn folder_is_the_logs_folder_inside_the_data_folder() {
        assert_eq!(folder(Path::new("data")), Path::new("data").join("logs"));
    }

    #[test]
    fn kept_text_reads_the_starts_oldest_first_and_a_missing_folder_is_empty() {
        let dir = tempdir().expect("tempdir");
        assert_eq!(kept_text(dir.path()).expect("kept"), "");
        let logs = dir.path().join("logs");
        fs::create_dir_all(&logs).expect("logs");
        fs::write(logs.join("start-200.log"), "second\n").expect("write");
        fs::write(logs.join("start-100.log"), "first\n").expect("write");
        fs::write(logs.join("notes.txt"), "skip\n").expect("write");
        assert_eq!(
            kept_text(dir.path()).expect("kept"),
            "=== start-100.log ===\nfirst\n=== start-200.log ===\nsecond\n"
        );
    }

    #[test]
    fn write_with_no_log_installed_does_nothing() {
        write("error", "nothing installed");
    }

    #[test]
    fn close_drops_the_installed_log_and_later_writes_do_nothing() {
        let dir = tempdir().expect("tempdir");
        let (log, path) = Log::open(dir.path(), START).expect("open");
        install(log);
        close();
        write("error", "after close");
        fs::remove_file(&path).expect("the log file is no longer held open");
    }
}
