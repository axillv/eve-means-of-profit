//! The note an install leaves behind, and what the next start makes of it.

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use crate::{UpdateError, Version};

/// The note's name inside the app's update folder.
pub const PENDING_FILE: &str = "pending.txt";

/// The file naming the version that last failed to start, inside the app's update folder.
pub const FAILED_FILE: &str = "failed.txt";

/// How far the update that wrote the note has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// The new version has been installed but has not started yet.
    Installed,
    /// The new version has started and is expected to get its window up.
    Starting,
    /// The new version failed and going back to the old one has begun.
    GoingBack,
    /// The updated version failed and the old one has been put back.
    RolledBack,
}

/// The note itself: which version replaced which, and how far it got.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub from: Version,
    pub to: Version,
    pub program: PathBuf,
    pub stage: Stage,
    pub restart: bool,
}

/// What this start means, given the note and the version that is running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartStep {
    /// No note: an ordinary start.
    Normal,
    /// The first start of the newly installed version.
    FirstStart,
    /// The new version never got its window up, so put the kept one back.
    RollBack,
    /// The old version is back in place and this start is a left-over one of the failed version.
    StartOld,
    /// The old version is running again after a failed update.
    CameBack { failed: Version, back_on: Version },
    /// The note belongs to another copy or is too old to act on.
    Stale,
}

impl Stage {
    fn as_text(self) -> &'static str {
        match self {
            Stage::Installed => "installed",
            Stage::Starting => "starting",
            Stage::GoingBack => "going-back",
            Stage::RolledBack => "rolled-back",
        }
    }
}

/// Reads the note in `dir`, or `None` when there is none.
pub fn read(dir: &Path) -> Result<Option<Pending>, UpdateError> {
    let path = dir.join(PENDING_FILE);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error(&path, &error)),
    };
    let lines = note_lines(&bytes);

    let from = version(lines.first().copied(), "from", 1)?;
    let to = version(lines.get(1).copied(), "to", 2)?;
    let program = program(lines.get(2).copied())?;
    let stage = stage(lines.get(3).copied())?;
    let restart = restart(lines.get(4).copied())?;
    if lines.len() > 5 {
        return Err(UpdateError::BadPending(6));
    }

    Ok(Some(Pending {
        from,
        to,
        program,
        stage,
        restart,
    }))
}

/// Writes the note in `dir`, replacing any older one.
pub fn write(dir: &Path, pending: &Pending) -> Result<(), UpdateError> {
    let program = pending
        .program
        .to_str()
        .ok_or_else(|| UpdateError::Io("program path is not text".to_owned()))?;
    let text = format!(
        "from {}\nto {}\nprogram {}\nstage {}\nrestart {}\n",
        pending.from,
        pending.to,
        program,
        pending.stage.as_text(),
        if pending.restart { "yes" } else { "no" },
    );

    fs::create_dir_all(dir).map_err(|error| io_error(dir, &error))?;
    let path = dir.join(PENDING_FILE);
    let temporary = dir.join(format!("{PENDING_FILE}.tmp"));
    let mut file = fs::File::create(&temporary).map_err(|error| io_error(&temporary, &error))?;
    file.write_all(text.as_bytes())
        .map_err(|error| io_error(&temporary, &error))?;
    file.sync_all()
        .map_err(|error| io_error(&temporary, &error))?;
    drop(file);
    fs::rename(&temporary, &path).map_err(|error| io_error(&path, &error))?;
    Ok(())
}

/// Removes the note in `dir`; there not being one is fine.
pub fn clear(dir: &Path) -> Result<(), UpdateError> {
    let path = dir.join(PENDING_FILE);
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_error(&path, &error)),
    }
}

/// Remembers in `dir` that `version` was installed and did not start, replacing any older one.
pub fn write_failed(dir: &Path, version: Version) -> Result<(), UpdateError> {
    fs::create_dir_all(dir).map_err(|error| io_error(dir, &error))?;
    let path = dir.join(FAILED_FILE);
    fs::write(&path, format!("{version}\n")).map_err(|error| io_error(&path, &error))
}

/// The version that last failed to start, or `None` when there is none or it cannot be read. A
/// damaged file must never hide a release, so it counts as none.
pub fn read_failed(dir: &Path) -> Option<Version> {
    let text = fs::read_to_string(dir.join(FAILED_FILE)).ok()?;
    Version::parse(text.trim_end()).ok()
}

/// Decides what this start is, given the note and the running version.
pub fn start_step(pending: Option<&Pending>, running: Version) -> StartStep {
    let Some(pending) = pending else {
        return StartStep::Normal;
    };

    if pending.to == running {
        match pending.stage {
            Stage::Installed => return StartStep::FirstStart,
            Stage::Starting | Stage::GoingBack => return StartStep::RollBack,
            Stage::RolledBack => {
                return if pending.restart {
                    StartStep::Stale
                } else {
                    StartStep::StartOld
                };
            }
        }
    }
    if pending.from == running && matches!(pending.stage, Stage::RolledBack | Stage::GoingBack) {
        return StartStep::CameBack {
            failed: pending.to,
            back_on: pending.from,
        };
    }
    StartStep::Stale
}

/// Splits the note into lines, dropping the single empty line a final `\n` leaves behind.
fn note_lines(bytes: &[u8]) -> Vec<&[u8]> {
    let mut lines: Vec<&[u8]> = bytes.split(|byte| *byte == b'\n').collect();
    if lines.last().is_some_and(|last| last.is_empty()) {
        lines.pop();
    }
    lines
}

/// The text after `key ` on a line, or the line's number as the error.
fn field<'a>(line: Option<&'a [u8]>, key: &str, number: usize) -> Result<&'a str, UpdateError> {
    let line = line.ok_or(UpdateError::BadPending(number))?;
    let Ok(text) = std::str::from_utf8(line) else {
        return Err(UpdateError::BadPending(number));
    };
    text.strip_prefix(key)
        .and_then(|rest| rest.strip_prefix(' '))
        .ok_or(UpdateError::BadPending(number))
}

fn version(line: Option<&[u8]>, key: &str, number: usize) -> Result<Version, UpdateError> {
    match Version::parse(field(line, key, number)?) {
        Ok(version) => Ok(version),
        Err(_) => Err(UpdateError::BadPending(number)),
    }
}

fn program(line: Option<&[u8]>) -> Result<PathBuf, UpdateError> {
    let line = line.ok_or(UpdateError::BadPending(3))?;
    let rest = line
        .strip_prefix(b"program ")
        .ok_or(UpdateError::BadPending(3))?;
    let Ok(text) = std::str::from_utf8(rest) else {
        return Err(UpdateError::BadPending(3));
    };
    if text.is_empty() {
        return Err(UpdateError::BadPending(3));
    }
    Ok(PathBuf::from(text))
}

fn stage(line: Option<&[u8]>) -> Result<Stage, UpdateError> {
    let text = field(line, "stage", 4)?;
    match text {
        "installed" => Ok(Stage::Installed),
        "starting" => Ok(Stage::Starting),
        "going-back" => Ok(Stage::GoingBack),
        "rolled-back" => Ok(Stage::RolledBack),
        _ => Err(UpdateError::BadPending(4)),
    }
}

fn restart(line: Option<&[u8]>) -> Result<bool, UpdateError> {
    match field(line, "restart", 5)? {
        "yes" => Ok(true),
        "no" => Ok(false),
        _ => Err(UpdateError::BadPending(5)),
    }
}

fn io_error(path: &Path, error: &std::io::Error) -> UpdateError {
    UpdateError::Io(format!("{}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::{
        FAILED_FILE, PENDING_FILE, Pending, Stage, StartStep, clear, read, read_failed, start_step,
        write, write_failed,
    };
    use crate::{UpdateError, Version};
    use std::fs;
    use std::path::PathBuf;
    use tempfile::tempdir;

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    fn note(stage: Stage) -> Pending {
        Pending {
            from: version("0.1.0"),
            to: version("0.2.0"),
            program: PathBuf::from("/home/pilot/My Apps/eve.AppImage"),
            stage,
            restart: true,
        }
    }

    #[test]
    fn write_then_read_gives_the_same_note_and_the_exact_text() {
        let temp = tempdir().unwrap();
        let dir = temp.path().join("update");
        let written = note(Stage::Starting);

        write(&dir, &written).unwrap();

        assert_eq!(read(&dir), Ok(Some(written)));
        let text = fs::read_to_string(dir.join(PENDING_FILE)).unwrap();
        assert_eq!(
            text,
            "from 0.1.0\nto 0.2.0\nprogram /home/pilot/My Apps/eve.AppImage\nstage starting\nrestart yes\n"
        );
    }

    #[test]
    fn write_replaces_an_older_note() {
        let temp = tempdir().unwrap();
        let dir = temp.path().join("update");
        write(&dir, &note(Stage::Installed)).unwrap();
        let mut second = note(Stage::RolledBack);
        second.restart = false;

        write(&dir, &second).unwrap();

        assert_eq!(read(&dir), Ok(Some(second)));
    }

    #[test]
    fn start_step_follows_the_note_and_the_running_version() {
        let running = version("0.2.0");
        assert_eq!(start_step(None, running), StartStep::Normal);

        let installed = note(Stage::Installed);
        assert_eq!(start_step(Some(&installed), running), StartStep::FirstStart);
        let starting = note(Stage::Starting);
        assert_eq!(start_step(Some(&starting), running), StartStep::RollBack);
        let going_back = note(Stage::GoingBack);
        assert_eq!(start_step(Some(&going_back), running), StartStep::RollBack);
        let mut rolled_back = note(Stage::RolledBack);
        rolled_back.restart = false;
        assert_eq!(start_step(Some(&rolled_back), running), StartStep::StartOld);
        rolled_back.restart = true;
        assert_eq!(start_step(Some(&rolled_back), running), StartStep::Stale);

        let back_on = version("0.1.0");
        let mut came_back = note(Stage::RolledBack);
        came_back.restart = false;
        assert_eq!(
            start_step(Some(&came_back), back_on),
            StartStep::CameBack {
                failed: version("0.2.0"),
                back_on,
            }
        );
        assert_eq!(
            start_step(Some(&going_back), back_on),
            StartStep::CameBack {
                failed: version("0.2.0"),
                back_on,
            }
        );
        assert_eq!(start_step(Some(&installed), back_on), StartStep::Stale);
    }

    #[test]
    fn going_back_writes_and_reads_its_own_text() {
        let temp = tempdir().unwrap();
        let dir = temp.path().join("update");
        let written = note(Stage::GoingBack);

        write(&dir, &written).unwrap();

        assert_eq!(read(&dir), Ok(Some(written)));
        let text = fs::read_to_string(dir.join(PENDING_FILE)).unwrap();
        assert!(text.contains("stage going-back\n"));
    }

    #[test]
    fn read_reports_the_line_of_a_bad_stage() {
        let temp = tempdir().unwrap();
        let dir = temp.path().join("update");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(PENDING_FILE),
            "from 0.1.0\nto 0.2.0\nprogram /p\nstage done\nrestart no\n",
        )
        .unwrap();

        assert_eq!(read(&dir), Err(UpdateError::BadPending(4)));
    }

    #[test]
    fn read_reports_the_first_missing_line() {
        let temp = tempdir().unwrap();
        let dir = temp.path().join("update");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(PENDING_FILE),
            "from 0.1.0\nto 0.2.0\nprogram /p\nstage installed\n",
        )
        .unwrap();

        assert_eq!(read(&dir), Err(UpdateError::BadPending(5)));
    }

    #[test]
    fn read_refuses_wrong_keys_values_and_extra_lines() {
        let temp = tempdir().unwrap();
        let dir = temp.path().join("update");
        fs::create_dir_all(&dir).unwrap();
        for (text, line) in [
            (
                "to 0.2.0\nfrom 0.1.0\nprogram /p\nstage installed\nrestart no\n",
                1,
            ),
            (
                "from 0.1\nprogram /p\nto 0.2.0\nstage installed\nrestart no\n",
                1,
            ),
            (
                "from 0.1.0\nto 0.2.0\nprogram /p\nstage installed\nrestart maybe\n",
                5,
            ),
            (
                "from 0.1.0\nto 0.2.0\nprogram /p\nstage installed\nrestart no\nmore\n",
                6,
            ),
        ] {
            fs::write(dir.join(PENDING_FILE), text).unwrap();
            assert_eq!(
                read(&dir),
                Err(UpdateError::BadPending(line)),
                "{text:?} should fail at line {line}"
            );
        }
    }

    #[test]
    fn bad_pending_names_its_line() {
        assert_eq!(
            UpdateError::BadPending(4).to_string(),
            "the pending-update note is unreadable at line 4"
        );
    }

    #[test]
    fn missing_note_is_none_and_clear_is_idempotent() {
        let temp = tempdir().unwrap();
        let dir = temp.path().join("update");

        assert_eq!(read(&dir), Ok(None));
        assert_eq!(clear(&dir), Ok(()));
        assert_eq!(clear(&dir), Ok(()));
    }

    #[test]
    fn clear_reports_a_pending_file_that_cannot_be_removed() {
        let temp = tempdir().unwrap();
        let dir = temp.path().join("update");
        fs::create_dir_all(dir.join(PENDING_FILE)).unwrap();

        let error = clear(&dir).unwrap_err();

        let UpdateError::Io(text) = error else {
            panic!("expected Io, got {error:?}");
        };
        assert!(
            text.starts_with(&dir.join(PENDING_FILE).display().to_string()),
            "{text:?} should name the pending file"
        );
    }

    #[test]
    fn note_without_a_trailing_newline_is_read() {
        let temp = tempdir().unwrap();
        let dir = temp.path().join("update");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(PENDING_FILE),
            "from 0.1.0\nto 0.2.0\nprogram /p\nstage installed\nrestart no",
        )
        .unwrap();

        assert_eq!(
            read(&dir),
            Ok(Some(Pending {
                from: version("0.1.0"),
                to: version("0.2.0"),
                program: PathBuf::from("/p"),
                stage: Stage::Installed,
                restart: false,
            }))
        );
    }

    #[cfg(unix)]
    #[test]
    fn write_refuses_a_program_path_that_is_not_text() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        let temp = tempdir().unwrap();
        let dir = temp.path().join("update");
        let mut written = note(Stage::Installed);
        written.program = PathBuf::from(OsString::from_vec(vec![b'/', 0xff]));

        assert_eq!(
            write(&dir, &written),
            Err(UpdateError::Io("program path is not text".to_owned()))
        );
    }

    #[cfg(unix)]
    #[test]
    fn read_reports_the_line_of_a_program_path_that_is_not_text() {
        let temp = tempdir().unwrap();
        let dir = temp.path().join("update");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(PENDING_FILE),
            b"from 0.1.0\nto 0.2.0\nprogram /\xff\nstage installed\nrestart no\n",
        )
        .unwrap();

        assert_eq!(read(&dir), Err(UpdateError::BadPending(3)));
    }

    #[test]
    fn the_version_that_did_not_start_is_remembered_and_replaced() {
        let temp = tempdir().unwrap();
        let dir = temp.path().join("update");
        assert_eq!(read_failed(&dir), None);

        write_failed(&dir, version("0.2.0")).unwrap();
        assert_eq!(read_failed(&dir), Some(version("0.2.0")));
        write_failed(&dir, version("0.3.0")).unwrap();
        assert_eq!(read_failed(&dir), Some(version("0.3.0")));
    }

    #[test]
    fn a_damaged_failed_version_counts_as_none() {
        let temp = tempdir().unwrap();
        for bytes in [&b""[..], b"0.2", b"0.2.0\n0.3.0\n", b"\xff"] {
            fs::write(temp.path().join(FAILED_FILE), bytes).unwrap();
            assert_eq!(read_failed(temp.path()), None, "{bytes:?}");
        }
    }
}
