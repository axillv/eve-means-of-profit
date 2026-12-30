use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use mop_update::Version;
use mop_update::pending::{self, Stage};
use tempfile::TempDir;

use super::lock::{self, Lock};
use super::*;
use crate::status::Level;

/// The files the app made in the old folder of a test.
const APP_FILES: [&str; 12] = [
    "user.sqlite",
    "user.sqlite-wal",
    "user.sqlite-shm",
    "sde.sqlite",
    "order-books.json",
    "backups/user-step-1-100.sqlite",
    "logs/start-1.log",
    "esi/characters.json",
    "esi/data-1.json",
    "images/types-34-icon.png",
    "update/pending.txt",
    "update/previous/user.sqlite",
];

/// Files of the player's own, some inside the app's folders.
const OTHER_FILES: [&str; 5] = [
    "notes.txt",
    "photos/2026/holiday.jpg",
    "esi/mine.json",
    "logs/notes.log",
    "backups/mine.sqlite",
];

struct Tree {
    dir: TempDir,
    config: PathBuf,
    default: PathBuf,
    old: PathBuf,
    new: PathBuf,
}

impl Tree {
    fn new() -> Self {
        let dir = TempDir::new().expect("temp dir");
        let config = dir.path().join("config");
        fs::create_dir_all(&config).expect("config");
        Self {
            config,
            default: dir.path().join("default"),
            old: dir.path().join("old-data"),
            new: dir.path().join("new-data"),
            dir,
        }
    }

    /// The old folder with the app's files and the player's, pointed at.
    fn populate(&self) {
        for rel in APP_FILES.iter().chain(&OTHER_FILES) {
            put(&self.old, rel, rel.as_bytes());
        }
        write_pointer(&self.config, &self.old).expect("pointer");
    }

    fn pend_move(&self, to: &Path) {
        write_change(
            &self.config,
            &FolderChange::Move {
                from: self.old.clone(),
                to: to.to_path_buf(),
            },
        )
        .expect("pending");
    }

    fn start(&self) -> Start {
        prepare_start(&self.config, &self.default)
    }

    fn pointer(&self) -> Pointer {
        read_pointer(&self.config)
    }

    fn gate(&self, folder: &Path, state: FolderState) -> Gate {
        Gate::new(
            self.config.clone(),
            self.default.clone(),
            folder.to_path_buf(),
            state,
        )
    }
}

fn put(root: &Path, rel: &str, bytes: &[u8]) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().expect("a parent")).expect("folders");
    fs::write(path, bytes).expect("file");
}

/// The note of an update at `stage`, in `folder`.
pub(super) fn put_note(folder: &Path, stage: Stage) {
    let note = pending::Pending {
        from: Version::parse("0.1.0").expect("a version"),
        to: Version::parse("0.2.0").expect("a version"),
        program: folder.join("eve.AppImage"),
        stage,
        restart: false,
    };
    pending::write(&folder.join("update"), &note).expect("the note");
}

/// Every file under `root` with its bytes, without the lock and the markers.
fn files_in(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, map: &mut BTreeMap<String, Vec<u8>>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries {
            let entry = entry.expect("entry");
            let path = entry.path();
            if entry.file_type().expect("type").is_dir() {
                walk(root, &path, map);
                continue;
            }
            let rel = path
                .strip_prefix(root)
                .expect("relative")
                .to_string_lossy()
                .replace('\\', "/");
            if !rel.starts_with(".eve-mop") {
                map.insert(rel, fs::read(&path).expect("read file"));
            }
        }
    }
    let mut map = BTreeMap::new();
    walk(root, root, &mut map);
    map
}

fn of(names: &[&str]) -> BTreeMap<String, Vec<u8>> {
    names
        .iter()
        .map(|rel| ((*rel).to_owned(), rel.as_bytes().to_vec()))
        .collect()
}

/// Whether `folder` holds every app file as it was, and no journal that was not there.
fn complete(folder: &Path) -> bool {
    let found = files_in(folder);
    of(&APP_FILES)
        .iter()
        .all(|(rel, bytes)| found.get(rel) == Some(bytes))
        && !found.contains_key("user.sqlite-journal")
}

fn moved(to: &Path) -> Start {
    Start::Open {
        data_dir: to.to_path_buf(),
        notices: vec![Notice::info(moved_notice(to))],
    }
}

fn gate(folder: &Path, state: FolderState) -> Start {
    Start::Gate {
        folder: folder.to_path_buf(),
        state,
        notices: Vec::new(),
    }
}

/// A start with the given file operations in place of the real ones.
fn start_with(
    tree: &Tree,
    default: &Path,
    copy_file: &mut dyn FnMut(&Path, &Path) -> io::Result<u64>,
    sync: &mut dyn FnMut(&Path) -> io::Result<()>,
    step: &mut dyn FnMut(&'static str),
) -> Start {
    let mut remove_file = |path: &Path| files::remove_entry(path);
    let folders = Folders {
        config: &tree.config,
        default,
    };
    prepare_start_with(
        folders,
        &mut Hooks {
            program: None,
            copy_file,
            sync,
            remove_file: &mut remove_file,
            step,
        },
    )
}

fn start_copying(tree: &Tree, copy: &mut dyn FnMut(&Path, &Path) -> io::Result<u64>) -> Start {
    start_with(
        tree,
        &tree.default,
        copy,
        &mut |path| files::sync(path),
        &mut |_| {},
    )
}

/// Removes the old copy with `remove_file` in place of the real removal.
fn remove_with(
    tree: &Tree,
    data_dir: &Path,
    remove_file: &mut dyn FnMut(&Path) -> io::Result<()>,
) -> Option<Notice> {
    let mut copy_file = |from: &Path, to: &Path| fs::copy(from, to);
    let mut sync = |path: &Path| files::sync(path);
    let mut step = |_: &'static str| {};
    remove_old_copy_with(
        &tree.config,
        data_dir,
        false,
        &mut Hooks {
            program: None,
            copy_file: &mut copy_file,
            sync: &mut sync,
            remove_file,
            step: &mut step,
        },
    )
}

#[test]
fn a_move_takes_only_the_apps_files_and_keeps_the_old_copy_until_it_is_opened() {
    let tree = Tree::new();
    tree.populate();
    let before = files_in(&tree.old);
    tree.pend_move(&tree.new);

    assert_eq!(tree.start(), moved(&tree.new));

    assert_eq!(files_in(&tree.new), of(&APP_FILES));
    assert_eq!(files_in(&tree.old), before, "the start removes nothing");
    assert_eq!(tree.pointer(), Pointer::Folder(tree.new.clone()));
    assert_eq!(read_change(&tree.config).expect("read"), None);
    assert!(!tree.new.join(MOVING_MARKER).exists());

    assert_eq!(remove_old_copy(&tree.config, &tree.new, false), None);

    assert_eq!(files_in(&tree.old), of(&OTHER_FILES));
    assert!(tree.old.is_dir(), "the old folder itself stays");
    assert!(!tree.old.join(MOVED_MARKER).exists());
    assert!(
        !tree.old.join("images").exists(),
        "an emptied app folder goes"
    );
    assert!(!tree.old.join("update").exists());
    assert!(!old_copy_path(&tree.config).exists());
    assert_eq!(files_in(&tree.new), of(&APP_FILES));
}

#[test]
fn everything_copied_is_synced_before_the_pointer_changes() {
    let tree = Tree::new();
    tree.populate();
    tree.pend_move(&tree.new);
    // What is synced while the pointer still names the old folder.
    let synced = RefCell::new(Vec::new());
    let mut sync = |path: &Path| {
        if read_pointer(&tree.config) == Pointer::Folder(tree.old.clone()) {
            synced.borrow_mut().push(path.to_path_buf());
        }
        files::sync(path)
    };
    let mut copy = |from: &Path, to: &Path| fs::copy(from, to);

    let start = start_with(&tree, &tree.default, &mut copy, &mut sync, &mut |_| {});

    assert_eq!(start, moved(&tree.new));
    let synced = synced.into_inner();
    for rel in APP_FILES {
        let path = tree.new.join(rel);
        assert!(synced.contains(&path), "{rel} was not synced");
        let folder = path.parent().expect("a folder");
        assert!(synced.contains(&folder.to_path_buf()), "{rel}'s folder");
    }
    assert!(synced.contains(&tree.new));
    assert!(synced.contains(&tree.dir.path().to_path_buf()));
}

#[test]
fn a_move_is_not_applied_while_another_window_has_the_data_folder() {
    let tree = Tree::new();
    tree.populate();
    let before = files_in(&tree.old);
    tree.pend_move(&tree.new);
    let other = lock::lock_data_folder(&tree.old);
    assert!(matches!(other, Lock::Held(_)));

    let start = tree.start();

    assert_eq!(
        start,
        Start::Stop {
            text: SOURCE_BUSY_TEXT.to_owned()
        }
    );
    assert!(!tree.new.exists(), "nothing is written");
    assert_eq!(files_in(&tree.old), before);
    assert_eq!(tree.pointer(), Pointer::Folder(tree.old.clone()));
    assert_eq!(read_change(&tree.config).expect("read"), None);
}

#[test]
fn a_destination_another_window_has_open_fails_the_move() {
    let tree = Tree::new();
    tree.populate();
    tree.pend_move(&tree.new);
    let other = lock::lock_data_folder(&tree.new);
    assert!(matches!(other, Lock::Held(_)));

    let start = tree.start();

    let notice = move_failed_notice(
        &tree.new,
        &tree.old,
        "another window of the app has that folder open",
    );
    assert_eq!(
        start,
        Start::Open {
            data_dir: tree.old.clone(),
            notices: vec![Notice::error(notice)],
        }
    );
    assert_eq!(files_in(&tree.new), BTreeMap::new());
}

/// Every start after a stop must open a whole copy or show the start box.
fn check_after_stop(tree: &Tree, default: &Path, what: &str) {
    match prepare_start(&tree.config, default) {
        Start::Open { data_dir, .. } => {
            assert!(complete(&data_dir), "{what}: opened {}", data_dir.display());
            drop(remove_old_copy(&tree.config, &data_dir, false));
            assert!(complete(&data_dir), "{what}: after removing the old copy");
        }
        Start::Gate { .. } => {}
        Start::Stop { text } => panic!("{what}: {text}"),
    }
}

fn unplugged(folder: &Path) -> PathBuf {
    let mut name = folder.as_os_str().to_owned();
    name.push(".unplugged");
    PathBuf::from(name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gone {
    Nothing,
    Old,
    New,
}

impl Gone {
    fn folder(self, tree: &Tree) -> Option<&Path> {
        match self {
            Self::Nothing => None,
            Self::Old => Some(&tree.old),
            Self::New => Some(&tree.new),
        }
    }
}

/// Starts again with `gone` disconnected, then once more with it back.
fn start_again(tree: &Tree, default: &Path, gone: Gone, what: &str) {
    let away = gone.folder(tree).filter(|folder| folder.exists());
    if let Some(folder) = away {
        fs::rename(folder, unplugged(folder)).expect("unplug");
    }
    check_after_stop(tree, default, what);
    if let Some(folder) = away {
        // A start may have made a folder at the path meanwhile; the disk mounts elsewhere then.
        if !folder.exists() {
            fs::rename(unplugged(folder), folder).expect("plug in");
        }
    }
    check_after_stop(tree, default, what);
    assert!(
        [&tree.old, &tree.new]
            .iter()
            .any(|folder| complete(folder) || complete(&unplugged(folder))),
        "{what}: a whole copy is left"
    );
}

#[test]
fn after_a_stop_at_any_step_of_a_move_a_whole_copy_opens_or_the_start_box_shows() {
    for to_default in [false, true] {
        for gone in [Gone::Nothing, Gone::Old, Gone::New] {
            let mut stop = 1_usize;
            loop {
                let tree = Tree::new();
                tree.populate();
                let default = if to_default { &tree.new } else { &tree.default };
                tree.pend_move(&tree.new);
                let mut count = 0_usize;
                let mut at = "";
                let finished = panic::catch_unwind(AssertUnwindSafe(|| {
                    let mut copy = |from: &Path, to: &Path| fs::copy(from, to);
                    start_with(
                        &tree,
                        default,
                        &mut copy,
                        &mut |path| files::sync(path),
                        &mut |name| {
                            count += 1;
                            at = name;
                            assert!(count != stop, "stopped on purpose");
                        },
                    )
                }))
                .is_ok();
                if finished {
                    break;
                }
                let what = format!("to_default {to_default}, gone {gone:?}, stopped at {at}");
                start_again(&tree, default, gone, &what);
                stop += 1;
            }
            assert!(stop > 20, "the move has its steps: {stop}");
        }
    }
}

#[test]
fn after_a_stop_halfway_through_a_file_copy_the_old_folder_opens() {
    for gone in [Gone::Nothing, Gone::New] {
        let tree = Tree::new();
        tree.populate();
        tree.pend_move(&tree.new);
        let mut copies = 0_usize;
        let stopped = panic::catch_unwind(AssertUnwindSafe(|| {
            start_copying(&tree, &mut |from, to| {
                copies += 1;
                if copies == 4 {
                    fs::write(to, b"half")?;
                    panic!("stopped on purpose");
                }
                fs::copy(from, to)
            })
        }));
        stopped.expect_err("the start stops");
        start_again(&tree, &tree.default, gone, "half a file");
        assert_eq!(tree.pointer(), Pointer::Folder(tree.old.clone()));
    }
}

#[test]
fn after_a_stop_while_the_old_copy_is_removed_the_new_folder_opens() {
    let mut finished = false;
    let mut stop = 1_usize;
    while !finished {
        for gone in [Gone::Nothing, Gone::Old, Gone::New] {
            let tree = Tree::new();
            tree.populate();
            tree.pend_move(&tree.new);
            assert_eq!(tree.start(), moved(&tree.new));
            let mut count = 0_usize;
            finished = panic::catch_unwind(AssertUnwindSafe(|| {
                remove_with(&tree, &tree.new, &mut |path| {
                    count += 1;
                    assert!(count != stop, "stopped on purpose");
                    files::remove_entry(path)
                })
            }))
            .is_ok();
            start_again(
                &tree,
                &tree.default,
                gone,
                &format!("removal {stop}, gone {gone:?}"),
            );
            if gone == Gone::Nothing {
                assert_eq!(files_in(&tree.old), of(&OTHER_FILES), "removal {stop}");
            }
        }
        stop += 1;
    }
    assert!(stop > APP_FILES.len());
}

#[test]
fn a_move_already_switched_to_a_missing_folder_shows_the_start_box() {
    let tree = Tree::new();
    tree.populate();
    let before = files_in(&tree.old);
    tree.pend_move(&tree.new);
    write_pointer(&tree.config, &tree.new).expect("switched");

    assert_eq!(tree.start(), gate(&tree.new, FolderState::Missing));

    assert_eq!(files_in(&tree.old), before, "nothing is removed");
    assert_eq!(tree.pointer(), Pointer::Folder(tree.new));
}

#[test]
fn a_move_that_was_cut_off_is_not_taken_up_again() {
    let tree = Tree::new();
    tree.populate();
    let change = FolderChange::Move {
        from: tree.old.clone(),
        to: tree.new.clone(),
    };
    write_pending(&tree.config, &change, true).expect("pending");

    let start = tree.start();

    assert_eq!(
        start,
        Start::Open {
            data_dir: tree.old.clone(),
            notices: vec![Notice::error(INTERRUPTED_NOTICE)],
        }
    );
    assert!(!tree.new.exists());
    assert_eq!(read_change(&tree.config).expect("read"), None);
}

#[test]
fn a_change_for_another_folder_than_the_pointed_one_moves_nothing() {
    let tree = Tree::new();
    tree.populate();
    tree.pend_move(&tree.new);
    let elsewhere = tree.dir.path().join("elsewhere");
    put(&elsewhere, "user.sqlite", b"other");
    write_pointer(&tree.config, &elsewhere).expect("pointer");

    let start = tree.start();

    assert_eq!(
        start,
        Start::Open {
            data_dir: elsewhere,
            notices: vec![Notice::error(INTERRUPTED_NOTICE)],
        }
    );
    assert!(!tree.new.exists());
    assert!(complete(&tree.old));
}

#[test]
fn an_empty_or_missing_source_is_never_moved() {
    let tree = Tree::new();
    fs::create_dir_all(&tree.old).expect("an empty mount point");
    write_pointer(&tree.config, &tree.old).expect("pointer");
    tree.pend_move(&tree.new);

    let start = tree.start();

    assert_eq!(
        start,
        Start::Gate {
            folder: tree.old.clone(),
            state: FolderState::NoData,
            notices: vec![Notice::error(nothing_to_move_notice(&tree.old))],
        }
    );
    assert!(!tree.new.exists());
    assert_eq!(tree.pointer(), Pointer::Folder(tree.old.clone()));
    assert_eq!(read_change(&tree.config).expect("read"), None);

    fs::remove_dir(&tree.old).expect("gone");
    put(&tree.new, "user.sqlite", b"another");
    tree.pend_move(&tree.new);
    assert!(matches!(
        tree.start(),
        Start::Gate {
            state: FolderState::Missing,
            ..
        }
    ));
    assert_eq!(tree.pointer(), Pointer::Folder(tree.old));
}

#[test]
fn a_failed_copy_leaves_the_old_folder_and_takes_the_copy_back() {
    for existing in [false, true] {
        let tree = Tree::new();
        tree.populate();
        let before = files_in(&tree.old);
        if existing {
            fs::create_dir_all(&tree.new).expect("an empty destination");
        }
        tree.pend_move(&tree.new);
        let mut copies = 0_usize;

        let start = start_copying(&tree, &mut |from, to| {
            copies += 1;
            if copies > 5 {
                fs::write(to, b"partial")?;
                return Err(io::Error::other("disk full"));
            }
            fs::copy(from, to)
        });

        let notice = move_failed_notice(&tree.new, &tree.old, "disk full");
        assert_eq!(
            start,
            Start::Open {
                data_dir: tree.old.clone(),
                notices: vec![Notice::error(notice)],
            }
        );
        assert_eq!(files_in(&tree.old), before);
        assert_eq!(tree.new.exists(), existing);
        if existing {
            assert_eq!(fs::read_dir(&tree.new).expect("new").count(), 0);
        }
        assert_eq!(tree.pointer(), Pointer::Folder(tree.old.clone()));
        assert_eq!(read_change(&tree.config).expect("read"), None);
        assert!(!old_copy_path(&tree.config).exists());
        assert!(!tree.old.join(MOVED_MARKER).exists());
    }
}

#[test]
fn a_file_that_appears_in_the_destination_is_never_written_over() {
    let tree = Tree::new();
    tree.populate();
    tree.pend_move(&tree.new);
    let new = tree.new.clone();
    let mut first = true;

    let start = start_copying(&tree, &mut |from, to| {
        if first {
            first = false;
            put(&new, "user.sqlite", b"someone else's");
        }
        fs::copy(from, to)
    });

    assert!(matches!(start, Start::Open { data_dir, .. } if data_dir == tree.old));
    assert_eq!(
        fs::read(tree.new.join("user.sqlite")).expect("kept"),
        b"someone else's"
    );
    assert!(complete(&tree.old));
}

#[test]
fn a_kept_programs_system_files_are_not_copied_but_go_with_the_old_copy() {
    const BUNDLE: &str = "update/previous/EVE Means of Profit.app";
    let tree = Tree::new();
    tree.populate();
    let info = format!("{BUNDLE}/Contents/Info.plist");
    let side = format!("{BUNDLE}/Contents/._Info.plist");
    put(&tree.old, &info, b"info");
    put(&tree.old, &side, b"old side file");
    tree.pend_move(&tree.new);
    let new = tree.new.clone();
    let mut first = true;

    let start = start_copying(&tree, &mut |from, to| {
        if first {
            first = false;
            put(&new, &side, b"the drive's own");
        }
        fs::copy(from, to)
    });

    assert_eq!(start, moved(&tree.new));
    assert_eq!(fs::read(tree.new.join(&info)).expect("copied"), b"info");
    assert_eq!(
        fs::read(tree.new.join(&side)).expect("left alone"),
        b"the drive's own"
    );
    // The system takes such a file away with its main file, before the app gets to it.
    let notice = remove_with(&tree, &tree.new, &mut |path| {
        if path.ends_with("._Info.plist") {
            fs::remove_file(path)?;
        }
        files::remove_entry(path)
    });
    assert_eq!(notice, None);
    assert!(!tree.old.join(BUNDLE).exists());
}

#[test]
fn a_copy_that_differs_fails_the_move() {
    let tree = Tree::new();
    tree.populate();
    tree.pend_move(&tree.new);

    let start = start_copying(&tree, &mut |from, to| {
        let length = fs::copy(from, to)?;
        if from.file_name() == Some(OsStr::new("user.sqlite")) {
            fs::write(to, vec![b'X'; usize::try_from(length).expect("fits")])?;
        }
        Ok(length)
    });

    let Start::Open { data_dir, notices } = start else {
        panic!("the old folder opens");
    };
    assert_eq!(data_dir, tree.old);
    assert!(notices[0].text.contains("did not match"), "{notices:?}");
    assert!(!tree.new.exists());
    assert!(complete(&tree.old));
}

#[test]
fn a_pointer_that_cannot_be_written_fails_the_move() {
    let tree = Tree::new();
    tree.populate();
    tree.pend_move(&tree.new);
    fs::create_dir(tree.config.join("data-folder.txt.tmp")).expect("in the way");

    let start = tree.start();

    assert!(matches!(start, Start::Open { data_dir, .. } if data_dir == tree.old));
    assert_eq!(tree.pointer(), Pointer::Folder(tree.old.clone()));
    assert!(!tree.new.exists());
    assert!(!old_copy_path(&tree.config).exists());
    assert!(!tree.old.join(MOVED_MARKER).exists());
    assert!(complete(&tree.old));
}

#[test]
fn an_unfinished_copy_is_cleared_before_the_data_is_copied_again() {
    let tree = Tree::new();
    put(&tree.old, "user.sqlite", b"data");
    write_pointer(&tree.config, &tree.old).expect("pointer");
    put(&tree.new, MOVING_MARKER, b"1");
    put(&tree.new, "user.sqlite", b"half");
    put(&tree.new, "user.sqlite-wal", b"a stale journal");
    put(&tree.new, "esi/characters.json", b"stale");
    tree.pend_move(&tree.new);

    assert_eq!(tree.start(), moved(&tree.new));

    let expected = BTreeMap::from([("user.sqlite".to_owned(), b"data".to_vec())]);
    assert_eq!(files_in(&tree.new), expected);
}

#[test]
fn moving_back_to_the_folder_of_the_settings_files_works() {
    let tree = Tree::new();
    tree.populate();
    let default = tree.dir.path().join("mac");
    put(&default, ".DS_Store", b"finder");
    put(&default, lock::INSTANCE_LOCK_FILE, b"");
    write_pointer(&default, &tree.old).expect("pointer");
    write_change(
        &default,
        &FolderChange::Move {
            from: tree.old.clone(),
            to: default.clone(),
        },
    )
    .expect("pending");

    assert_eq!(prepare_start(&default, &default), moved(&default));

    assert_eq!(read_pointer(&default), Pointer::Absent);
    assert_eq!(remove_old_copy(&default, &default, false), None);
    assert_eq!(files_in(&tree.old), of(&OTHER_FILES));
    assert!(complete(&default));

    // And away again: the settings files stay.
    write_change(
        &default,
        &FolderChange::Move {
            from: default.clone(),
            to: tree.new.clone(),
        },
    )
    .expect("pending");
    assert_eq!(prepare_start(&default, &default), moved(&tree.new));
    assert_eq!(remove_old_copy(&default, &tree.new, false), None);
    assert!(pointer_path(&default).exists());
    assert!(default.join(".DS_Store").exists());
    assert!(default.join(lock::INSTANCE_LOCK_FILE).exists());
    assert!(!default.join("user.sqlite").exists());
}

/// A finished move, with the old copy still there.
fn moved_tree() -> Tree {
    let tree = Tree::new();
    tree.populate();
    tree.pend_move(&tree.new);
    assert_eq!(tree.start(), moved(&tree.new));
    tree
}

#[test]
fn a_new_database_keeps_the_old_copy_and_says_where_it_is() {
    let tree = moved_tree();

    let notice = remove_old_copy(&tree.config, &tree.new, true);

    assert_eq!(notice, Some(Notice::info(old_data_notice(&tree.old))));
    assert!(complete(&tree.old));
    assert!(!old_copy_path(&tree.config).exists());
}

#[test]
fn opening_another_folder_keeps_the_old_copy_for_good() {
    let tree = moved_tree();

    assert_eq!(remove_old_copy(&tree.config, &tree.old, false), None);

    assert!(complete(&tree.old));
    assert!(complete(&tree.new));
    assert!(!old_copy_path(&tree.config).exists());
}

#[test]
fn the_old_copy_stays_while_it_cannot_be_told_to_be_the_one_that_was_moved() {
    for case in ["no marker", "another marker", "in use", "new data gone"] {
        let tree = moved_tree();
        let mut held = None;
        match case {
            "no marker" => fs::remove_file(tree.old.join(MOVED_MARKER)).expect("removed"),
            "another marker" => fs::write(tree.old.join(MOVED_MARKER), b"9-9").expect("written"),
            "in use" => held = Some(lock::lock_data_folder(&tree.old)),
            _ => {
                for mark in ["user.sqlite", "update/previous/user.sqlite"] {
                    fs::remove_file(tree.new.join(mark)).expect("removed");
                }
            }
        }

        assert_eq!(remove_old_copy(&tree.config, &tree.new, false), None);

        assert!(complete(&tree.old), "{case}");
        assert!(old_copy_path(&tree.config).exists(), "{case}");
        drop(held);
    }
}

#[test]
fn an_unreadable_record_removes_nothing() {
    let tree = moved_tree();
    fs::write(old_copy_path(&tree.config), b"{").expect("damaged");

    assert_eq!(remove_old_copy(&tree.config, &tree.new, false), None);

    assert!(complete(&tree.old));
    assert!(!old_copy_path(&tree.config).exists());
}

#[test]
fn a_file_that_cannot_be_removed_is_tried_again_at_the_next_start() {
    let tree = moved_tree();
    let failed = Cell::new(false);

    remove_with(&tree, &tree.new, &mut |path| {
        if path.ends_with("esi/data-1.json") {
            failed.set(true);
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "busy"));
        }
        files::remove_entry(path)
    });

    assert!(failed.get());
    assert!(old_copy_path(&tree.config).exists());
    assert!(tree.old.join(MOVED_MARKER).exists());
    assert!(
        !tree.old.join("user.sqlite").exists(),
        "the database goes first"
    );
    assert_eq!(remove_old_copy(&tree.config, &tree.new, false), None);
    assert_eq!(files_in(&tree.old), of(&OTHER_FILES));
    assert!(!old_copy_path(&tree.config).exists());
}

#[test]
fn a_pointer_that_is_there_but_names_no_folder_shows_the_start_box() {
    for bytes in [b"".as_slice(), b"\n", b"relative/folder", b"\xff\xfe\x00"] {
        let tree = Tree::new();
        put(&tree.default, "user.sqlite", b"default data");
        fs::write(pointer_path(&tree.config), bytes).expect("pointer");

        assert_eq!(tree.pointer(), Pointer::Unreadable, "{bytes:?}");
        assert_eq!(
            tree.start(),
            gate(&tree.default, FolderState::Unreadable),
            "{bytes:?}"
        );
    }
    let tree = Tree::new();
    fs::create_dir(pointer_path(&tree.config)).expect("a folder where the pointer goes");
    assert_eq!(tree.start(), gate(&tree.default, FolderState::Unreadable));
    assert!(!tree.default.exists(), "nothing is created");
}

#[test]
fn only_the_line_break_is_taken_off_the_pointer() {
    let tree = Tree::new();
    let folder = tree.dir.path().join("ends in a space ");
    for ending in ["", "\n", "\r\n"] {
        let text = format!("{}{ending}", folder.display());
        fs::write(pointer_path(&tree.config), text).expect("pointer");
        assert_eq!(tree.pointer(), Pointer::Folder(folder.clone()));
    }
}

#[test]
fn a_pointer_that_cannot_be_written_whole_keeps_what_it_said() {
    let tree = Tree::new();
    write_pointer(&tree.config, &tree.old).expect("pointer");
    fs::create_dir(tree.config.join("data-folder.txt.tmp")).expect("in the way");

    write_pointer(&tree.config, &tree.new).expect_err("cannot write");

    assert_eq!(tree.pointer(), Pointer::Folder(tree.old.clone()));
    write_pointer(&tree.config, Path::new("relative")).expect_err("not a full path");
}

#[test]
fn a_first_start_opens_the_default_folder() {
    let tree = Tree::new();

    assert_eq!(
        tree.start(),
        Start::Open {
            data_dir: tree.default,
            notices: Vec::new(),
        }
    );
}

#[test]
fn a_chosen_folder_without_the_database_is_not_opened_as_a_new_save() {
    let tree = Tree::new();
    put(&tree.new, "esi/characters.json", b"only this");
    put(&tree.new, "user.sqlite", b"");
    write_pointer(&tree.config, &tree.new).expect("pointer");

    assert_eq!(tree.start(), gate(&tree.new, FolderState::NoData));
    let mut start_box = tree.gate(&tree.new, FolderState::NoData);
    assert_eq!(
        start_box.message(),
        format!(
            "No app data was found in {}: user.sqlite is not there. Connect the drive with your data and try again, or choose another folder.",
            tree.new.display()
        )
    );
    assert_eq!(start_box.try_again(), GateAction::None);
    assert_eq!(start_box.state(), FolderState::NoData);

    put(&tree.new, "user.sqlite", b"data");
    assert_eq!(start_box.try_again(), GateAction::Open(tree.new));
}

#[test]
fn a_default_folder_that_lost_the_moved_data_is_not_opened_as_a_new_save() {
    let tree = Tree::new();
    tree.populate();
    write_change(
        &tree.config,
        &FolderChange::Move {
            from: tree.old.clone(),
            to: tree.default.clone(),
        },
    )
    .expect("pending");
    assert_eq!(tree.start(), moved(&tree.default));
    fs::remove_file(tree.default.join("user.sqlite")).expect("lost");
    fs::remove_file(tree.default.join("update/previous/user.sqlite")).expect("lost");

    assert_eq!(tree.start(), gate(&tree.default, FolderState::NoData));
    let mut start_box = tree.gate(&tree.default, FolderState::NoData);
    assert_eq!(start_box.try_again(), GateAction::None);
    assert!(complete(&tree.old));
}

#[test]
fn a_missing_folder_shows_the_start_box_and_creates_nothing() {
    let tree = Tree::new();
    write_pointer(&tree.config, &tree.new).expect("pointer");

    assert_eq!(tree.start(), gate(&tree.new, FolderState::Missing));
    assert!(!tree.new.exists());

    let mut start_box = tree.gate(&tree.new, FolderState::Missing);
    assert_eq!(
        start_box.message(),
        format!(
            "The data folder {} is not available. Connect the drive and try again, or choose another folder.",
            tree.new.display()
        )
    );
    assert_eq!(start_box.try_again(), GateAction::None);
    assert!(!tree.new.exists(), "Try again creates nothing");

    put(&tree.new, "user.sqlite", b"data");
    assert_eq!(start_box.try_again(), GateAction::Open(tree.new.clone()));
    assert_eq!(tree.pointer(), Pointer::Folder(tree.new));
}

#[test]
fn reconnecting_the_moved_folder_keeps_the_old_copy_to_remove() {
    let tree = moved_tree();
    fs::rename(&tree.new, unplugged(&tree.new)).expect("unplug");
    assert_eq!(tree.start(), gate(&tree.new, FolderState::Missing));
    fs::rename(unplugged(&tree.new), &tree.new).expect("plug in");

    let mut start_box = tree.gate(&tree.new, FolderState::Missing);
    assert_eq!(start_box.try_again(), GateAction::Open(tree.new.clone()));

    assert!(old_copy_path(&tree.config).exists());
}

#[test]
fn a_pending_switch_takes_a_folder_with_app_data_and_forgets_the_old_copy() {
    let tree = moved_tree();
    let other = tree.dir.path().join("other");
    put(&other, "user.sqlite", b"other data");
    put(&other, MOVED_MARKER, b"1");
    write_change(&tree.config, &FolderChange::Use { to: other.clone() }).expect("pending");

    let start = tree.start();

    assert_eq!(
        start,
        Start::Open {
            data_dir: other.clone(),
            notices: vec![Notice::info(using_notice(&other))],
        }
    );
    assert_eq!(tree.pointer(), Pointer::Folder(other.clone()));
    assert_eq!(read_change(&tree.config).expect("read"), None);
    assert!(!old_copy_path(&tree.config).exists());
    assert!(!other.join(MOVED_MARKER).exists());
    assert!(complete(&tree.old));
}

#[test]
fn a_pending_switch_to_a_folder_that_is_not_ready_shows_the_start_box() {
    for (case, state) in [
        ("missing", FolderState::Missing),
        ("no data", FolderState::NoData),
        ("unfinished", FolderState::Unfinished),
    ] {
        let tree = Tree::new();
        tree.populate();
        if case != "missing" {
            put(&tree.new, "notes.txt", b"x");
        }
        if case == "unfinished" {
            put(&tree.new, "user.sqlite", b"half");
            put(&tree.new, MOVING_MARKER, b"1");
        }
        let change = FolderChange::Use {
            to: tree.new.clone(),
        };
        write_change(&tree.config, &change).expect("pending");

        assert_eq!(tree.start(), gate(&tree.new, state), "{case}");
        let mut start_box = tree.gate(&tree.new, state);
        assert_eq!(start_box.try_again(), GateAction::None, "{case}");
        assert_eq!(tree.pointer(), Pointer::Folder(tree.old.clone()));
        assert_eq!(read_change(&tree.config).expect("read"), Some(change));
        assert_eq!(tree.new.join(MOVING_MARKER).exists(), case == "unfinished");
    }
}

#[cfg(unix)]
#[test]
fn a_read_only_folder_is_read_only() {
    use std::os::unix::fs::PermissionsExt;

    if running_as_root() {
        return;
    }
    let tree = Tree::new();
    put(&tree.new, "user.sqlite", b"data");
    write_pointer(&tree.config, &tree.new).expect("pointer");
    fs::set_permissions(&tree.new, fs::Permissions::from_mode(0o555)).expect("chmod");

    let start = tree.start();
    let mut start_box = tree.gate(&tree.new, FolderState::ReadOnly);
    let message = start_box.message();
    let again = start_box.try_again();
    let picked = tree.new.clone();
    let mut other = tree.gate(&tree.old, FolderState::Missing);
    let chosen = other.choose_folder(&mut || Some(picked.clone()));
    fs::set_permissions(&tree.new, fs::Permissions::from_mode(0o755)).expect("chmod back");

    assert_eq!(start, gate(&tree.new, FolderState::ReadOnly));
    assert_eq!(message, read_only_message(&tree.new));
    assert_eq!(again, GateAction::None);
    assert_eq!(chosen, GateAction::None);
    assert_eq!(other.folder(), tree.old.as_path());
    assert_eq!(other.state(), FolderState::Missing);
    assert_eq!(
        other.error(),
        Some(
            format!(
                "{} cannot be written to. Choose another folder.",
                picked.display()
            )
            .as_str()
        )
    );
}

#[cfg(unix)]
fn running_as_root() -> bool {
    match std::process::Command::new("id").arg("-u").output() {
        Ok(output) => output.stdout == b"0\n",
        Err(_) => false,
    }
}

#[test]
fn choosing_an_empty_folder_points_at_it_and_forgets_the_change_and_the_old_copy() {
    let tree = moved_tree();
    tree.pend_move(&tree.dir.path().join("third"));
    let picked = tree.dir.path().join("picked");
    fs::create_dir_all(&picked).expect("picked");
    let mut start_box = tree.gate(&tree.new, FolderState::Missing);

    let action = start_box.choose_folder(&mut || Some(picked.clone()));

    assert_eq!(action, GateAction::Open(picked.clone()));
    assert_eq!(tree.pointer(), Pointer::Folder(picked));
    assert_eq!(read_change(&tree.config).expect("read"), None);
    assert!(!old_copy_path(&tree.config).exists());
    assert_eq!(start_box.choose_folder(&mut || None), GateAction::None);
    assert_eq!(Gate::quit(), GateAction::Quit);
}

#[test]
fn choosing_the_default_folder_removes_the_pointer() {
    let tree = Tree::new();
    fs::create_dir_all(&tree.default).expect("default");
    write_pointer(&tree.config, &tree.new).expect("pointer");
    let mut start_box = tree.gate(&tree.new, FolderState::Missing);

    let action = start_box.choose_folder(&mut || Some(tree.default.clone()));

    assert_eq!(action, GateAction::Open(tree.default.clone()));
    assert_eq!(tree.pointer(), Pointer::Absent);
}

#[test]
fn an_unfinished_copy_cannot_be_chosen() {
    let tree = Tree::new();
    put(&tree.new, "user.sqlite", b"half");
    put(&tree.new, MOVING_MARKER, b"1");
    write_pointer(&tree.config, &tree.old).expect("pointer");
    let mut start_box = tree.gate(&tree.old, FolderState::Missing);

    let action = start_box.choose_folder(&mut || Some(tree.new.clone()));

    assert_eq!(action, GateAction::None);
    assert_eq!(start_box.error(), Some(UNFINISHED_COPY_NOTICE));
    assert_eq!(start_box.folder(), tree.old.as_path());
    assert_eq!(tree.pointer(), Pointer::Folder(tree.old.clone()));
}

#[test]
fn a_rejected_pick_is_explained_and_try_again_still_checks_the_configured_folder() {
    let tree = Tree::new();
    write_pointer(&tree.config, &tree.new).expect("pointer");
    let picked = tree.dir.path().join("picked-file");
    fs::write(&picked, b"not a folder").expect("file");
    let mut start_box = tree.gate(&tree.new, FolderState::Missing);

    let action = start_box.choose_folder(&mut || Some(picked.clone()));

    assert_eq!(action, GateAction::None);
    assert_eq!(start_box.folder(), tree.new.as_path());
    assert_eq!(start_box.message(), missing_message(&tree.new));
    assert_eq!(
        start_box.error(),
        Some(
            format!(
                "{} is not a folder that can be opened. Choose another folder.",
                picked.display()
            )
            .as_str()
        )
    );
    assert_eq!(tree.pointer(), Pointer::Folder(tree.new.clone()));

    // The drive is plugged in.
    put(&tree.new, "user.sqlite", b"data");
    assert_eq!(start_box.try_again(), GateAction::Open(tree.new));
    assert_eq!(start_box.error(), None);
}

#[test]
fn a_pointer_that_cannot_be_saved_is_reported_and_keeps_the_change() {
    let tree = Tree::new();
    put(&tree.new, "user.sqlite", b"data");
    let change = FolderChange::Use {
        to: tree.new.clone(),
    };
    write_change(&tree.config, &change).expect("pending");
    fs::create_dir(tree.config.join("data-folder.txt.tmp")).expect("in the way");
    let mut start_box = tree.gate(&tree.new, FolderState::Missing);

    assert_eq!(start_box.try_again(), GateAction::None);
    assert!(start_box.error().is_some());
    let picked = tree.new.clone();
    assert_eq!(
        start_box.choose_folder(&mut || Some(picked.clone())),
        GateAction::None
    );
    assert!(start_box.error().is_some());
    assert_eq!(read_change(&tree.config).expect("read"), Some(change));
}

#[test]
fn try_again_reads_an_unreadable_pointer_again() {
    let tree = Tree::new();
    fs::write(pointer_path(&tree.config), b"").expect("empty");
    let mut start_box = tree.gate(&tree.default, FolderState::Unreadable);
    assert_eq!(
        start_box.message(),
        format!(
            "The app could not read which data folder to use ({}). Choose your data folder.",
            pointer_path(&tree.config).display()
        )
    );
    assert_eq!(start_box.try_again(), GateAction::None);
    assert_eq!(start_box.state(), FolderState::Unreadable);

    write_pointer(&tree.config, &tree.new).expect("pointer");
    assert_eq!(start_box.try_again(), GateAction::None);
    assert_eq!(start_box.state(), FolderState::Missing);

    put(&tree.new, "user.sqlite", b"data");
    assert_eq!(start_box.try_again(), GateAction::Open(tree.new));
}

#[test]
fn destination_checks_refuse_unsafe_and_used_folders() {
    let tree = Tree::new();
    fs::create_dir_all(tree.old.join("inside")).expect("inside");
    let refused = |text: &str| DestinationCheck::Refused(text.to_owned());
    assert_eq!(
        check_destination(&tree.old, &tree.old),
        refused(SAME_FOLDER_NOTICE)
    );
    assert_eq!(
        check_destination(&tree.old, &tree.old.join("inside")),
        refused(INSIDE_FOLDER_NOTICE)
    );
    assert_eq!(
        check_destination(&tree.old, tree.dir.path()),
        refused(CONTAINS_FOLDER_NOTICE)
    );
    assert_eq!(
        check_destination(&tree.old, &tree.new),
        DestinationCheck::Move
    );

    // What a drive or a file manager leaves does not count.
    for name in [
        ".DS_Store",
        "Desktop.ini",
        "THUMBS.DB",
        "System Volume Information/x",
        "$Recycle.Bin/x",
        ".Spotlight-V100/x",
        ".fseventsd/x",
        ".Trashes/x",
        "lost+found/x",
        "data-folder.txt",
        "data-folder-pending.json",
        "data-folder-old.json",
        "data-folder.lock",
        ".eve-mop.lock",
        ".eve-means-of-profit-write-test-1-0",
        "logs/.DS_Store",
    ] {
        put(&tree.new, name, b"x");
    }
    assert_eq!(
        check_destination(&tree.old, &tree.new),
        DestinationCheck::Move
    );

    put(&tree.new, "logs/start-1.log", b"x");
    assert_eq!(
        check_destination(&tree.old, &tree.new),
        refused(EMPTY_FOLDER_NOTICE),
        "app files without a database or a marker are not taken"
    );
    put(&tree.new, "user.sqlite", b"");
    assert_eq!(
        check_destination(&tree.old, &tree.new),
        refused(EMPTY_FOLDER_NOTICE),
        "an empty database is no app data"
    );
    put(&tree.new, "user.sqlite", b"data");
    assert_eq!(
        check_destination(&tree.old, &tree.new),
        DestinationCheck::UseExisting
    );
    put(&tree.new, "notes.txt", b"x");
    assert_eq!(
        check_destination(&tree.old, &tree.new),
        DestinationCheck::UseExisting
    );
    put(&tree.new, MOVING_MARKER, b"1");
    assert_eq!(
        check_destination(&tree.old, &tree.new),
        refused(EMPTY_FOLDER_NOTICE),
        "an unfinished copy beside other files is not touched"
    );
    fs::remove_file(tree.new.join("notes.txt")).expect("removed");
    assert_eq!(
        check_destination(&tree.old, &tree.new),
        DestinationCheck::Move,
        "an unfinished copy of ours"
    );
    fs::remove_file(tree.new.join(MOVING_MARKER)).expect("removed");
    put(&tree.new, MOVED_MARKER, b"1");
    assert_eq!(
        check_destination(&tree.old, &tree.new),
        DestinationCheck::UseExisting
    );
    fs::remove_file(tree.new.join("user.sqlite")).expect("removed");
    assert_eq!(
        check_destination(&tree.old, &tree.new),
        DestinationCheck::Move,
        "a half removed copy of ours"
    );
}

#[cfg(unix)]
#[test]
fn a_linked_app_folder_is_moved_and_removed_as_a_link() {
    use std::os::unix::fs::symlink;

    let tree = Tree::new();
    put(&tree.old, "user.sqlite", b"data");
    let elsewhere = tree.dir.path().join("pictures");
    put(&elsewhere, "types-34-icon.png", b"icon");
    symlink(&elsewhere, tree.old.join("images")).expect("link");
    write_pointer(&tree.config, &tree.old).expect("pointer");
    tree.pend_move(&tree.new);

    assert_eq!(tree.start(), moved(&tree.new));
    assert_eq!(remove_old_copy(&tree.config, &tree.new, false), None);

    assert_eq!(
        fs::read_link(tree.new.join("images")).expect("a link"),
        elsewhere
    );
    assert!(!tree.old.join("images").exists());
    assert_eq!(
        fs::read(elsewhere.join("types-34-icon.png")).expect("kept"),
        b"icon"
    );
}

#[cfg(unix)]
#[test]
fn a_relative_link_or_a_special_file_fails_the_move_before_the_switch() {
    use std::os::unix::fs::symlink;
    use std::os::unix::net::UnixListener;

    for case in ["relative link", "special file"] {
        let tree = Tree::new();
        put(&tree.old, "user.sqlite", b"data");
        write_pointer(&tree.config, &tree.old).expect("pointer");
        let _socket = if case == "relative link" {
            symlink("user.sqlite", tree.old.join("sde.sqlite")).expect("link");
            None
        } else {
            Some(UnixListener::bind(tree.old.join("sde.sqlite")).expect("socket"))
        };
        tree.pend_move(&tree.new);

        let start = tree.start();

        assert!(
            matches!(&start, Start::Open { data_dir, .. } if *data_dir == tree.old),
            "{case}: {start:?}"
        );
        assert!(!tree.new.exists(), "{case}");
        assert_eq!(tree.pointer(), Pointer::Folder(tree.old));
    }
}

#[test]
fn a_move_is_dropped_when_the_app_cannot_be_sure_it_runs_alone() {
    let tree = Tree::new();
    tree.populate();
    tree.pend_move(&tree.new);

    let notice = skip_move(&tree.config, &io::Error::other("no locks here"));

    assert_eq!(
        notice.map(|notice| (notice.level, notice.text)),
        Some((
            Level::Error,
            "The data was not moved: the app could not lock its settings folder (no locks here)."
                .to_owned()
        ))
    );
    assert_eq!(read_change(&tree.config).expect("read"), None);
    let change = FolderChange::Use { to: tree.new };
    write_change(&tree.config, &change).expect("pending");
    assert_eq!(skip_move(&tree.config, &io::Error::other("x")), None);
    assert_eq!(read_change(&tree.config).expect("read"), Some(change));
}

#[test]
fn an_unreadable_pending_change_is_cleared_with_a_notice() {
    let tree = Tree::new();
    fs::write(pending_path(&tree.config), b"{\"action\":\"move\"}").expect("damaged");

    let Start::Open { data_dir, notices } = tree.start() else {
        panic!("the default folder opens");
    };

    assert_eq!(data_dir, tree.default);
    assert!(
        notices[0]
            .text
            .starts_with("Could not read the pending data folder change: "),
        "{notices:?}"
    );
    assert!(!pending_path(&tree.config).exists());
}

#[test]
fn the_player_texts_are_the_promised_ones() {
    let to = Path::new("/new/folder");
    let old = Path::new("/old/folder");
    assert_eq!(moved_notice(to), "Data folder moved to /new/folder.");
    assert_eq!(using_notice(to), "Using data folder /new/folder.");
    assert_eq!(
        move_failed_notice(to, old, "disk full."),
        "Could not move the data to /new/folder: disk full. The app still uses /old/folder."
    );
    assert_eq!(
        use_failed_notice(to, "no app data"),
        "Could not use the data folder /new/folder: no app data."
    );
    assert_eq!(
        nothing_to_move_notice(old),
        "The data was not moved: no app data was found in /old/folder."
    );
    assert_eq!(
        old_data_notice(old),
        "Your old data is still in /old/folder."
    );
    assert_eq!(SAME_FOLDER_NOTICE, "That is the current data folder.");
    assert_eq!(
        INSIDE_FOLDER_NOTICE,
        "That folder is inside the current data folder."
    );
    assert_eq!(
        CONTAINS_FOLDER_NOTICE,
        "That folder holds the current data folder."
    );
    assert_eq!(EMPTY_FOLDER_NOTICE, "Choose an empty folder.");
    assert_eq!(
        UNFINISHED_COPY_NOTICE,
        "That folder holds an unfinished copy. Choose another folder."
    );
    assert_eq!(
        INTERRUPTED_NOTICE,
        "The data move was interrupted. Nothing was deleted. Change the folder again."
    );
    assert_eq!(
        SOURCE_BUSY_TEXT,
        "The data was not moved: another window of the app has the data folder open. Close it, then change the folder again."
    );
    assert_eq!(
        lock::ALREADY_OPEN_TEXT,
        "EVE Means of Profit is already open. Close it, or wait until it has finished moving your data, then start it again."
    );
    assert_eq!(NO_FILES_CHANGED, "No files were changed.");
}

#[test]
fn destination_writability_checks_a_new_folder_through_its_existing_parent() {
    let tree = Tree::new();
    let new_folder = tree.dir.path().join("parent/new-data");
    fs::create_dir_all(new_folder.parent().expect("parent")).expect("parent");
    check_destination_writable(&new_folder).expect("parent is writable");
    assert!(!new_folder.exists(), "the probe creates no folder");
    let file = tree.dir.path().join("not-a-folder");
    fs::write(&file, b"x").expect("file");
    check_destination_writable(&file).expect_err("a file is not writable");
    assert_eq!(check_folder(&file), FolderState::Missing);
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
fn a_permission_error_checking_the_folder_is_reported_as_read_only() {
    let folder = Path::new("/not/used");
    let mut probe = |_: &Path| Ok(());
    for (kind, state) in [
        (io::ErrorKind::PermissionDenied, FolderState::ReadOnly),
        (io::ErrorKind::NotFound, FolderState::Missing),
        (io::ErrorKind::NotADirectory, FolderState::Missing),
    ] {
        let mut metadata = |_: &Path| Err(io::Error::new(kind, "no"));
        assert_eq!(
            check_folder_with_metadata(folder, &mut metadata, &mut probe),
            state
        );
    }
}

#[test]
fn a_kept_copy_without_the_updates_note_is_not_the_players_data() {
    let tree = Tree::new();
    put(
        &tree.new,
        "update/previous/user.sqlite",
        b"from before an update",
    );
    put(&tree.new, "update/replaced/user.sqlite", b"from a rollback");
    put(&tree.new, "esi/characters.json", b"saved");
    write_pointer(&tree.config, &tree.new).expect("pointer");

    assert_eq!(tree.start(), gate(&tree.new, FolderState::NoData));
    let mut start_box = tree.gate(&tree.new, FolderState::NoData);
    assert_eq!(start_box.try_again(), GateAction::None);
    assert_eq!(
        check_destination(&tree.old, &tree.new),
        DestinationCheck::Refused(EMPTY_FOLDER_NOTICE.to_owned())
    );

    // An installed update that has not started yet leaves the box up.
    put_note(&tree.new, Stage::Installed);
    assert_eq!(tree.start(), gate(&tree.new, FolderState::NoData));

    // A rollback stopped between setting the database aside and putting the kept one back.
    put_note(&tree.new, Stage::GoingBack);
    assert_eq!(
        tree.start(),
        Start::Open {
            data_dir: tree.new,
            notices: Vec::new(),
        }
    );
}

#[test]
fn kept_copies_without_a_note_go_with_the_old_copy() {
    let tree = Tree::new();
    tree.populate();
    fs::remove_file(tree.old.join("update/pending.txt")).expect("no note");
    tree.pend_move(&tree.new);
    assert_eq!(tree.start(), moved(&tree.new));

    assert_eq!(remove_old_copy(&tree.config, &tree.new, false), None);

    assert_eq!(files_in(&tree.old), of(&OTHER_FILES));
    assert!(!old_copy_path(&tree.config).exists());
}

#[test]
fn a_folder_that_is_used_again_is_no_longer_marked_as_moved_away() {
    for way in ["start", "try again", "pending switch", "choose"] {
        let tree = moved_tree();
        assert!(tree.old.join(MOVED_MARKER).exists());
        // Another computer, with its own settings folder, opens the folder that was moved from.
        let other = tree.dir.path().join("other-config");
        fs::create_dir_all(&other).expect("config");
        let opened = Start::Open {
            data_dir: tree.old.clone(),
            notices: Vec::new(),
        };
        let mut start_box = Gate::new(
            other.clone(),
            tree.default.clone(),
            tree.old.clone(),
            FolderState::Missing,
        );
        match way {
            "start" => {
                write_pointer(&other, &tree.old).expect("pointer");
                assert_eq!(prepare_start(&other, &tree.default), opened);
            }
            "try again" => {
                write_pointer(&other, &tree.old).expect("pointer");
                assert_eq!(start_box.try_again(), GateAction::Open(tree.old.clone()));
            }
            "pending switch" => {
                let change = FolderChange::Use {
                    to: tree.old.clone(),
                };
                write_change(&other, &change).expect("pending");
                assert!(matches!(
                    prepare_start(&other, &tree.default),
                    Start::Open { .. }
                ));
            }
            _ => assert_eq!(
                start_box.choose_folder(&mut || Some(tree.old.clone())),
                GateAction::Open(tree.old.clone())
            ),
        }
        assert!(!tree.old.join(MOVED_MARKER).exists(), "{way}");
        put(&tree.old, "user.sqlite", b"saved on the other computer");

        assert_eq!(remove_old_copy(&tree.config, &tree.new, false), None);

        assert_eq!(
            fs::read(tree.old.join("user.sqlite")).expect("kept"),
            b"saved on the other computer",
            "{way}"
        );
    }
}

#[test]
fn a_removed_copy_marker_is_synced() {
    let tree = Tree::new();
    put(&tree.new, "user.sqlite", b"data");
    put(&tree.new, MOVING_MARKER, b"1");
    write_pointer(&tree.config, &tree.new).expect("pointer");
    let mut synced_without_marker = false;
    let mut copy = |from: &Path, to: &Path| fs::copy(from, to);

    let start = start_with(
        &tree,
        &tree.default,
        &mut copy,
        &mut |path| {
            synced_without_marker |= path == tree.new && !tree.new.join(MOVING_MARKER).exists();
            files::sync(path)
        },
        &mut |_| {},
    );

    assert!(matches!(start, Start::Open { .. }));
    assert!(synced_without_marker);

    // And after a move, which removes the marker last.
    let tree = Tree::new();
    tree.populate();
    tree.pend_move(&tree.new);
    let mut synced_after_switch = false;
    let start = start_with(
        &tree,
        &tree.default,
        &mut copy,
        &mut |path| {
            synced_after_switch |= path == tree.new
                && read_pointer(&tree.config) == Pointer::Folder(tree.new.clone())
                && !tree.new.join(MOVING_MARKER).exists();
            files::sync(path)
        },
        &mut |_| {},
    );
    assert_eq!(start, moved(&tree.new));
    assert!(synced_after_switch);
}

#[test]
fn a_sync_that_fails_fails_the_move_and_keeps_the_old_folder() {
    for failing in ["user.sqlite", "esi", ""] {
        let tree = Tree::new();
        tree.populate();
        let before = files_in(&tree.old);
        tree.pend_move(&tree.new);
        let target = if failing.is_empty() {
            tree.new.clone()
        } else {
            tree.new.join(failing)
        };
        let mut copy = |from: &Path, to: &Path| fs::copy(from, to);

        let start = start_with(
            &tree,
            &tree.default,
            &mut copy,
            &mut |path| {
                if path == target {
                    return Err(io::Error::other("the disk did not confirm"));
                }
                files::sync(path)
            },
            &mut |_| {},
        );

        let notice = move_failed_notice(&tree.new, &tree.old, "the disk did not confirm");
        assert_eq!(
            start,
            Start::Open {
                data_dir: tree.old.clone(),
                notices: vec![Notice::error(notice)],
            },
            "{failing}"
        );
        assert_eq!(files_in(&tree.old), before, "{failing}");
        assert_eq!(tree.pointer(), Pointer::Folder(tree.old.clone()));
        assert!(!tree.new.exists(), "{failing}: the copy is taken back");
        assert!(!old_copy_path(&tree.config).exists());
        assert!(!tree.old.join(MOVED_MARKER).exists());
    }
}

#[test]
fn names_a_system_leaves_do_not_fill_a_folder() {
    let tree = Tree::new();
    fs::create_dir_all(&tree.old).expect("old");
    for name in [
        "._.Trashes",
        "._user.sqlite",
        ".Trash-1000/files/x",
        ".trash-0/x",
        ".directory",
        "logs/._start-1.log",
    ] {
        put(&tree.new, name, b"x");
    }
    assert_eq!(
        check_destination(&tree.old, &tree.new),
        DestinationCheck::Move
    );
    // A half written copy of ours beside them is still known as ours.
    put(&tree.new, MOVING_MARKER, b"1");
    put(&tree.new, "user.sqlite", b"half");
    assert_eq!(
        check_destination(&tree.old, &tree.new),
        DestinationCheck::Move
    );
    put(&tree.new, "Trash-notes.txt", b"x");
    assert_eq!(
        check_destination(&tree.old, &tree.new),
        DestinationCheck::Refused(EMPTY_FOLDER_NOTICE.to_owned())
    );
}

#[test]
fn the_start_box_for_data_that_would_not_open_changes_the_folder_or_keeps_it() {
    let tree = Tree::new();
    put(&tree.new, "user.sqlite", b"made by a newer version");
    write_pointer(&tree.config, &tree.new).expect("pointer");
    assert!(is_chosen_folder(&tree.config, &tree.default, &tree.new));
    assert!(!is_chosen_folder(&tree.config, &tree.default, &tree.old));
    assert!(
        !is_chosen_folder(&tree.config, &tree.new, &tree.new),
        "the default folder"
    );
    let failed = || {
        Gate::open_failed(
            tree.config.clone(),
            tree.default.clone(),
            tree.new.clone(),
            "Made by a newer version. Update the app.".to_owned(),
        )
    };
    let mut start_box = failed();
    assert_eq!(
        start_box.message(),
        format!(
            "The app could not open the data in {}: Made by a newer version. Update the app. Choose another folder, or try again.",
            tree.new.display()
        )
    );
    assert_eq!(
        open_failed_message(&tree.new, "disk full"),
        format!(
            "The app could not open the data in {}: disk full. Choose another folder, or try again.",
            tree.new.display()
        )
    );

    assert_eq!(start_box.try_again(), GateAction::Open(tree.new.clone()));
    assert_eq!(tree.pointer(), Pointer::Folder(tree.new.clone()));

    // A pick that cannot be taken keeps this box as it was.
    let file = tree.dir.path().join("file");
    fs::write(&file, b"x").expect("file");
    let mut start_box = failed();
    assert_eq!(
        start_box.choose_folder(&mut || Some(file.clone())),
        GateAction::None
    );
    assert_eq!(start_box.state(), FolderState::OpenFailed);
    assert!(start_box.error().is_some());

    put(&tree.old, "user.sqlite", b"data");
    assert_eq!(
        start_box.choose_folder(&mut || Some(tree.old.clone())),
        GateAction::Open(tree.old.clone())
    );
    assert_eq!(tree.pointer(), Pointer::Folder(tree.old.clone()));

    let mut harness = gate_harness(failed());
    harness.run_steps(2);
    assert!(harness.query_by_label(&failed().message()).is_some());
    assert!(
        harness.query_by_label(NO_FILES_CHANGED).is_none(),
        "a failed open may have written to the folder"
    );
}

/// A start whose start box must not be shown.
fn begin(tree: &Tree) -> Begin {
    start::begin_waiting(
        &tree.config,
        &tree.default,
        &mut |folder, state| panic!("start box for {}: {state:?}", folder.display()),
        &mut |_| {},
    )
}

fn already_open(begin: &Begin) -> bool {
    matches!(begin, Begin::Stop { text } if text == lock::ALREADY_OPEN_TEXT)
}

#[test]
fn a_second_start_touches_nothing_while_the_first_one_runs() {
    let tree = Tree::new();
    tree.populate();
    tree.pend_move(&tree.new);
    let first = lock::lock_instance(&tree.config);
    assert!(matches!(first, Lock::Held(_)));

    let second = begin(&tree);

    assert!(already_open(&second), "{second:?}");
    assert!(!tree.new.exists(), "the pending move is not applied");
    assert_eq!(tree.pointer(), Pointer::Folder(tree.old.clone()));
    assert!(read_change(&tree.config).expect("read").is_some());
}

#[test]
fn a_start_holds_both_locks_from_before_the_move_until_the_app_ends() {
    let tree = Tree::new();
    tree.populate();
    tree.pend_move(&tree.new);
    let instance = tree.config.join(lock::INSTANCE_LOCK_FILE);
    let folder = tree.new.join(FOLDER_LOCK_FILE);

    let started = begin(&tree);

    let Begin::Open {
        data_dir,
        notices,
        locks,
    } = started
    else {
        panic!("{started:?}");
    };
    assert_eq!(data_dir, tree.new);
    assert_eq!(notices, vec![Notice::info(moved_notice(&tree.new))]);
    assert!(matches!(lock::try_lock(&instance), Lock::Busy));
    assert!(
        matches!(lock::try_lock(&folder), Lock::Busy),
        "the folder moved to is locked, so it was chosen first"
    );
    let second = begin(&tree);
    assert!(already_open(&second), "{second:?}");
    drop(locks);
    assert!(matches!(lock::try_lock(&instance), Lock::Held(_)));
    assert!(matches!(lock::try_lock(&folder), Lock::Held(_)));
}

#[test]
fn a_data_folder_another_copy_has_open_is_not_opened() {
    let tree = Tree::new();
    tree.populate();
    let other = lock::lock_data_folder(&tree.old);
    assert!(matches!(other, Lock::Held(_)));

    let start = begin(&tree);

    assert!(already_open(&start), "{start:?}");
}

#[test]
fn the_start_box_is_shown_while_no_other_copy_can_start() {
    let tree = Tree::new();
    write_pointer(&tree.config, &tree.new).expect("pointer");
    let instance = tree.config.join(lock::INSTANCE_LOCK_FILE);
    let mut shown = 0_u32;

    let quit = start::begin_waiting(
        &tree.config,
        &tree.default,
        &mut |folder, state| {
            shown += 1;
            assert_eq!(folder, tree.new);
            assert_eq!(state, FolderState::Missing);
            assert!(matches!(lock::try_lock(&instance), Lock::Busy));
            None
        },
        &mut |_| {},
    );

    assert!(matches!(quit, Begin::Quit), "{quit:?}");
    assert_eq!(shown, 1);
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
    let mut harness = gate_harness(tree.gate(&tree.new, FolderState::Missing));
    harness.run_steps(2);
    let message = missing_message(&tree.new);
    assert!(harness.query_by_label(&message).is_some());
    assert!(harness.query_by_label("No files were changed.").is_some());

    for (label, request) in [
        ("Try again", GateRequest::TryAgain),
        ("Choose folder…", GateRequest::ChooseFolder),
        ("Quit", GateRequest::Quit),
    ] {
        harness.state_mut().request = GateRequest::None;
        harness.get_by_label(label).click();
        harness.run_steps(2);
        assert_eq!(harness.state().request, request, "{label}");
    }
}
