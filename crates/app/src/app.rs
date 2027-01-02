//! The app: start-up, the results the worker sends back, and one frame of the window.
//!
//! [`App::new`] opens the two databases, then starts the first-run download or the daily check.
//! Each frame, [`App::show`] takes the results the worker has sent, then draws the menu bar, the
//! status line, and either the first-run screen or the rail and the page.

pub mod assets;
pub mod build;
pub mod card_page;
pub mod characters;
pub mod claims;
pub mod contracts;
pub mod data_folder;
pub mod dock;
pub mod empty;
pub mod first_run;
pub mod history;
pub mod images;
pub mod item_panel;
pub mod jobs;
pub mod kit;
pub mod markets;
pub mod net_worth;
pub mod orders;
pub mod permission_line;
pub mod permissions;
pub mod rail;
pub mod selection;
pub mod session;
pub mod settings_window;
pub mod setup;
#[cfg(test)]
mod start_tests;
pub mod status;
pub mod stockpiles;
pub mod table;
pub mod theme;
pub mod today;
pub mod wallet;
pub mod what_to_build;
mod whats_new;
pub mod worker;

use std::error::Error;
use std::fs;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use egui::{Context, InputState, Key, Modifiers, Ui, ViewportCommand, vec2};
use mop_esi::character_data::Refreshed;
use mop_esi::error::EsiError;
use mop_esi::http::Http;
use mop_esi::industry::{self as esi_industry, IndustryData, IndustryKind};
use mop_market::fuzzwork::MIN_GAP_SECS;
use mop_sde::{
    Fetch, FetchError, ImportReport, Sde, SdeBuild, SdeError, download_and_import,
    download_and_prepare, install as install_sde, latest_build, needs_update, update_due,
};
use mop_store::{Density, InterfaceSize, Settings, Store};
use mop_update::github::{self, Check};
use mop_update::install::{Target, install, kept_fits, remove_replaced};
use mop_update::release::{Platform, Release};
use mop_update::{UpdateError, Version, flow, pending, verify};

use assets::AssetsPage;
use build::BuildPage;
use claims::ClaimsState;
use first_run::{Reply, Startup};
use jobs::JobsPage;
use net_worth::NetWorthPage;
use orders::OrdersPage;
use rail::Page;
use selection::Selection;
use session::{EveAccess, Loaded, Session};
use setup::SetupPage;
use status::{Action, Notice};
use stockpiles::StockpilesPage;
use theme::Style;
use what_to_build::WhatToBuildPage;
use worker::{Job, Worker, lock};

const USER_DB: &str = "user.sqlite";
const SDE_DB: &str = "sde.sqlite";
/// The lock a first start holds while its window is open, so a second copy leaves the update
/// alone.
const STARTING_LOCK: &str = "starting.lock";
/// The folder inside the update folder where the replaced live database is set aside.
const REPLACED_DIR: &str = "replaced";
/// The sidecar files SQLite keeps beside a database.
const DATABASE_SIDECARS: [&str; 3] = ["-journal", "-wal", "-shm"];
/// How often a copy retries the update lock while a note is there.
const LOCK_RETRY_DELAY: Duration = Duration::from_millis(100);
/// How long a copy waits for the update lock before it stops; this many retries of the delay.
const LOCK_RETRIES: u32 = 20;
/// How long the download job waits for the UI thread to put the new game data in place, so the
/// next job does not wait forever if that thread is stuck.
const SWAP_WAIT: Duration = Duration::from_secs(10);
/// The message shown when another copy still holds the update lock.
const UPDATE_STILL_FINISHING: &str =
    "EVE Means of Profit is still finishing an update. Wait for its window.";
/// Seconds between the version checks of an app left open.
const VERSION_CHECK_SECS: i64 = 6 * 3_600;
/// The saved setting that holds the last version whose `What's new` window was opened.
const WHATS_NEW_OPENED: &str = "whats_new_opened";
/// Seconds before a kind of industry data is fetched again after a fetch.
const INDUSTRY_RETRY_SECS: i64 = 60;
/// Seconds before a kind of industry data is fetched again after a failed fetch.
const INDUSTRY_ERROR_RETRY_SECS: i64 = 300;
/// The age a fetched kind of industry data is treated as fresh for, when ESI gave no expiry. The
/// Steps total line shows an older age in amber.
pub(crate) const INDUSTRY_AGE_SECS: i64 = 3_600;
/// Character data older than this (one day, in seconds) is worth a warning at start.
pub(crate) const STALE_DATA_SECS: i64 = 86_400;
/// Unix seconds, from the system or a fixed value in tests.
pub type Clock = Box<dyn Fn() -> i64 + Send>;

/// Put in the egui context's temporary memory (under `Id::NULL`) to show this text in place of a
/// folder or file path in a picture. A normal start never sets it, so the real path shows.
#[derive(Debug, Clone)]
pub struct ShownPath(pub String);

/// The [`ShownPath`] set by a picture, or `real`, the page's own text for the path.
pub(crate) fn shown_path_or(ui: &Ui, real: impl FnOnce() -> String) -> String {
    ui.data(|data| data.get_temp::<ShownPath>(egui::Id::NULL))
        .map_or_else(real, |shown| shown.0)
}

/// Where the app keeps its files, and the network and the clock it uses.
pub struct AppConfig {
    /// Holds `sde.sqlite` (the game data) and `user.sqlite` (the user's own data).
    pub data_dir: PathBuf,
    /// Holds the download while it is checked and imported.
    pub cache_dir: PathBuf,
    pub fetch: Box<dyn Fetch + Send>,
    pub clock: Clock,
    /// The EVE login and the files next to it: the real one in the app, a fake in tests.
    pub eve: Box<dyn EveAccess>,
    /// The price file's HTTP client: the real one in the app, a fake in tests.
    pub market: Box<dyn mop_market::fuzzwork::BytesHttp + Send + Sync>,
}

/// What a job reports back to the UI thread.
pub enum Event {
    /// The saved character data and jEve's profile, read at start.
    Loaded(Loaded),
    /// The latest-build check finished. `first_run` is true when no game data exists yet.
    Checked {
        first_run: bool,
        result: Result<SdeBuild, FetchError>,
    },
    /// Bytes of a download so far, and the total when the server announced it.
    Progress {
        update: bool,
        done: u64,
        total: Option<u64>,
    },
    /// The saved industry data, read at start; the error text when it could not be read.
    IndustryLoaded(Result<IndustryData, String>),
    /// A refresh of one kind of industry data finished: the copy it worked on, its outcome, and
    /// whether the saved file could not be read before the refresh (so the refresh replaces it).
    Industry {
        kind: IndustryKind,
        data: IndustryData,
        result: Result<Refreshed, EsiError>,
        unreadable: bool,
    },
    /// A download, check and import finished, or failed. When an update is ready, `answer` is held
    /// until the UI thread has put the new file in place, so the worker waits before its next job.
    Finished {
        update: bool,
        build: u64,
        result: Result<ImportReport, FetchError>,
        answer: Option<Sender<()>>,
    },
    /// The version check finished; `manual` is true when the player asked for it.
    NewVersion {
        manual: bool,
        result: Result<Check, UpdateError>,
    },
    /// Bytes of the release download so far, and the release's size.
    VersionProgress { done: u64, total: u64 },
    /// The version update finished, or failed before installing; the text says why.
    VersionFinished(Result<(), String>),
}

/// State the pages and the windows share.
pub struct Shared {
    /// The game data, `None` until the first download has been imported.
    pub sde: Option<Sde>,
    pub store: Store,
    pub worker: Worker,
    /// The Forge prices the Build page reads, shared with the Items and the Orders pages.
    pub market: Arc<build::prices::Prices>,
    /// The client for the one global PLEX market, and the notices the price-copy jobs leave for
    /// the next frame, which `net_worth::record::tick` moves into `notices`.
    pub plex_http: Arc<dyn Http + Send + Sync>,
    pub copy_notices: Arc<Mutex<Vec<Notice>>>,
    pub style: Style,
    pub density: Density,
    /// Whether the rail shows icons alone, saved by an earlier run.
    pub rail_icons_only: bool,
    /// Whether the app keeps asking for the login characters and The Forge prices while it is
    /// open, no more often than the market's 15-minute minimum. Saved as `refresh_while_open`.
    pub refresh_while_open: bool,
    /// The data folder, shown on the Settings page.
    pub data_dir: PathBuf,
    /// The OS config folder that holds the data-folder pointer and any pending folder change.
    pub config_dir: PathBuf,
    pub notices: Vec<Notice>,
    pub clock: Clock,
    /// The characters and their saved data, jEve's profile, and the structure names.
    pub session: Session,
    /// The item, place and character picked on the pages. Not saved.
    pub selection: Selection,
    /// The EVE industry data the Build page reads: cost indices and adjusted prices.
    pub industry: IndustryData,
    /// The live plan reservations and the running jobs, read by every page.
    pub claims: ClaimsState,
}

impl Shared {
    /// Changes the saved settings. Returns whether the change was saved; a save that fails
    /// becomes an error notice.
    pub fn change_settings(&mut self, change: impl FnOnce(&mut Settings)) -> bool {
        let saved = self.store.settings().and_then(|mut settings| {
            change(&mut settings);
            self.store.save_settings(&settings)
        });
        match saved {
            Ok(()) => true,
            Err(error) => {
                self.notices.push(Notice::error(format!(
                    "Could not save the settings: {error}"
                )));
                false
            }
        }
    }

    /// Saves the `Keep refreshing while open` choice under `refresh_while_open`: `"1"` when the
    /// app keeps refreshing while it is open, `"0"` when it does not. Returns whether the choice
    /// was saved; a save that fails becomes an error notice and leaves the saved value alone.
    pub fn save_refresh_while_open(&mut self, on: bool) -> bool {
        let saved = self
            .store
            .set_setting("refresh_while_open", if on { "1" } else { "0" });
        match saved {
            Ok(()) => true,
            Err(error) => {
                self.notices.push(Notice::error(format!(
                    "Could not save the settings: {error}"
                )));
                false
            }
        }
    }
}

/// Asks the next frame to check for a new version as the player's own request.
pub fn request_new_version_check(ctx: &Context) {
    ctx.data_mut(|data| data.insert_temp(new_version_check_id(), true));
}

/// The egui temp flag a player's version-check request leaves for the next frame.
fn new_version_check_id() -> egui::Id {
    egui::Id::new("new version check asked")
}

/// Asks the next frame to close the window and start the app again, so the next start applies the
/// pending data-folder change written with [`data_folder::write_change`], then closes the window.
pub fn request_folder_restart(ctx: &Context) {
    ctx.data_mut(|data| data.insert_temp(folder_restart_id(), true));
}

/// The egui temp flag a folder-change restart leaves for the next frame.
fn folder_restart_id() -> egui::Id {
    egui::Id::new("folder restart asked")
}

/// Whether the rail shows icons alone: when the player asked for it, or when the window is
/// narrower than 1,280 points, where the labelled rail no longer leaves the page its room.
fn rail_icons_only(setting: bool, width: f32) -> bool {
    setting || width < 1280.0
}

/// The page's frame: the page background, with the mock-up's padding at the sides and top and
/// bottom.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "the theme's page margins are whole points"
)]
fn page_frame(style: &Style) -> egui::Frame {
    egui::Frame::new()
        .fill(style.bg)
        .inner_margin(egui::Margin {
            left: style.sizes.page_margin_x as i8,
            right: style.sizes.page_margin_x as i8,
            top: style.sizes.page_margin_y as i8,
            bottom: style.sizes.page_margin_y as i8,
        })
}

/// The size and position of the main window, saved as `"1280x800"` or `"1280x800@100,50"`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct WindowGeometry {
    size: egui::Vec2,
    position: Option<egui::Pos2>,
}

impl WindowGeometry {
    /// Reads a saved geometry. Malformed text is no geometry at all.
    fn parse(text: &str) -> Option<Self> {
        let (size_text, position_text) = match text.split_once('@') {
            Some((size, position)) => (size, Some(position)),
            None => (text, None),
        };
        let (width, height) = size_text.split_once('x')?;
        let size = vec2(width.parse().ok()?, height.parse().ok()?);
        if !size.is_finite() || size.x <= 0.0 || size.y <= 0.0 {
            return None;
        }
        let position = match position_text {
            Some(position) => {
                let (x, y) = position.split_once(',')?;
                let position = egui::pos2(x.parse().ok()?, y.parse().ok()?);
                if !position.is_finite() {
                    return None;
                }
                Some(position)
            }
            None => None,
        };
        Some(Self { size, position })
    }

    /// The text form, with the position only when one was saved.
    fn text(&self) -> String {
        match self.position {
            Some(position) => {
                format!(
                    "{}x{}@{},{}",
                    self.size.x, self.size.y, position.x, position.y
                )
            }
            None => format!("{}x{}", self.size.x, self.size.y),
        }
    }
}

/// The commands that put a saved geometry back on the first frame.
fn restore_window(geometry: WindowGeometry) -> Vec<ViewportCommand> {
    let mut commands = vec![ViewportCommand::InnerSize(geometry.size)];
    if let Some(position) = geometry.position {
        commands.push(ViewportCommand::OuterPosition(position));
    }
    commands
}

/// Saves `geometry` under `window`. A save that fails becomes an error notice.
fn save_window(store: &mut Store, notices: &mut Vec<Notice>, geometry: WindowGeometry) {
    let text = geometry.text();
    if let Err(error) = store.set_setting("window", &text) {
        notices.push(Notice::error(format!(
            "Could not save the settings: {error}"
        )));
    }
}

/// The window geometry a saved earlier run opens with, `None` when none was saved or the text is
/// malformed.
fn saved_window(store: &Store) -> Result<Option<WindowGeometry>, mop_store::StoreError> {
    Ok(store
        .setting("window")?
        .as_deref()
        .and_then(WindowGeometry::parse))
}

/// The saved settings, the keep-refreshing choice and the window geometry, read once at start.
fn saved_start(
    store: &mut Store,
) -> Result<(Settings, bool, Option<WindowGeometry>), mop_store::StoreError> {
    let settings = store.settings()?;
    let keep_refreshing = store.setting("refresh_while_open")?.as_deref() == Some("1");
    Ok((settings, keep_refreshing, saved_window(store)?))
}

/// The window's current size and position, as the toolkit reports them. `None` for a minimised
/// window, which has neither.
fn window_geometry(ctx: &Context, mac: bool) -> Option<WindowGeometry> {
    let (inner, outer, minimized) = ctx.input(|input| {
        let viewport = input.viewport();
        (viewport.inner_rect, viewport.outer_rect, viewport.minimized)
    });
    // Wayland never reports a place, so a missing one does not mean minimised there. The Mac
    // always reports one unless minimised, and does not keep the minimised flag up to date.
    if inner.is_none() && (mac || minimized == Some(true)) {
        return None;
    }
    Some(WindowGeometry {
        size: inner.map_or_else(|| ctx.viewport_rect().size(), |rect| rect.size()),
        position: outer.map(|rect| rect.min),
    })
}

/// The page the last run closed on, or Markets when it has no entry on the rail, and whether an
/// earlier run saved one. A page is only saved while the pages show, so a saved one means the
/// player got past the first start.
fn saved_page(store: &Store) -> Result<(Page, bool), mop_store::StoreError> {
    let saved = store.setting("page")?;
    Ok((Page::at_start(saved.as_deref()), saved.is_some()))
}

/// When the keep-refreshing setting's first refresh falls due, `None` when the setting is off or
/// the sum overflows (then the refresh is due once the session loads).
fn first_refresh_at(keep_refreshing: bool, now: i64) -> Option<i64> {
    keep_refreshing
        .then_some(now.checked_add(MIN_GAP_SECS))
        .flatten()
}

/// Holds the update lock until it is dropped, after the new version's window closes.
#[derive(Debug)]
pub struct UpdateLock {
    _file: fs::File,
}

/// What the app must do before it opens its window, given the update note this start finds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BeforeWindow {
    /// Open the window, showing `notices`; a first start clears the note after the first frame.
    Run {
        notices: Vec<Notice>,
        first_start: bool,
    },
    /// Start `start` instead and exit without opening a window.
    Exit { start: PathBuf },
    /// Show `text` in an information box and exit without opening a window or touching any data.
    Stop { text: String },
}

/// The update folder inside the data folder.
fn update_folder(data_dir: &Path) -> PathBuf {
    data_dir.join("update")
}

/// What trying the update lock gave.
enum LockAttempt {
    Held(UpdateLock),
    WouldBlock,
    NotHeld,
}

/// Tries the exclusive lock on `<update>/starting.lock`. A held lock or any other failure to
/// take it is not an error here; the caller decides what each means.
fn lock_update(folder: &Path) -> LockAttempt {
    let path = folder.join(STARTING_LOCK);
    let Ok(file) = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
    else {
        return LockAttempt::NotHeld;
    };
    match file.try_lock() {
        Ok(()) => LockAttempt::Held(UpdateLock { _file: file }),
        Err(fs::TryLockError::WouldBlock) => LockAttempt::WouldBlock,
        Err(fs::TryLockError::Error(_)) => LockAttempt::NotHeld,
    }
}

/// Reads the note and does what this start must do about it: keep the user database for a
/// rollback, put a failed new version back, or report that the old version is running again.
///
/// When there is a note, the update lock is tried before the note that is acted on is read. A
/// start that had to wait for the lock and then got it stops without touching the note or any
/// data when the program could be replaced: its program may have been replaced while it waited,
/// so it starts that program and lets the fresh process act on the note. A first start and a
/// failed roll-back keep the lock until the note is cleared after the first frame, so a second
/// copy does nothing about the update meanwhile. Errors leave the note as it is and become a
/// notice.
pub fn before_window(
    data_dir: &Path,
    running: Version,
    target: Result<Target, UpdateError>,
) -> (BeforeWindow, Option<UpdateLock>) {
    let mut wait = || std::thread::sleep(LOCK_RETRY_DELAY);
    before_window_waiting(data_dir, running, target, LOCK_RETRIES, &mut wait)
}

/// What waiting for the update lock gave, and whether it had to wait for it.
enum WaitLock {
    Held {
        lock: Option<UpdateLock>,
        waited: bool,
    },
    TimedOut,
}

/// Takes the update lock, retrying through `wait`, and gives up after `retries` waits. `waited`
/// records that at least one try found the lock held by another copy.
fn wait_for_update_lock(folder: &Path, retries: u32, wait: &mut dyn FnMut()) -> WaitLock {
    match lock_update(folder) {
        LockAttempt::Held(lock) => WaitLock::Held {
            lock: Some(lock),
            waited: false,
        },
        LockAttempt::NotHeld => WaitLock::Held {
            lock: None,
            waited: false,
        },
        LockAttempt::WouldBlock => {
            for _ in 0..retries {
                wait();
                match lock_update(folder) {
                    LockAttempt::Held(lock) => {
                        return WaitLock::Held {
                            lock: Some(lock),
                            waited: true,
                        };
                    }
                    LockAttempt::WouldBlock => {}
                    LockAttempt::NotHeld => {
                        return WaitLock::Held {
                            lock: None,
                            waited: true,
                        };
                    }
                }
            }
            WaitLock::TimedOut
        }
    }
}

/// [`before_window`] with its lock wait passed in, so tests do not sleep.
fn before_window_waiting(
    data_dir: &Path,
    running: Version,
    target: Result<Target, UpdateError>,
    retries: u32,
    wait: &mut dyn FnMut(),
) -> (BeforeWindow, Option<UpdateLock>) {
    let folder = update_folder(data_dir);
    match pending::read(&folder) {
        Ok(None) => return (ordinary(&target), None),
        Ok(Some(_)) => {}
        Err(error) => return (failure(&error), None),
    }
    let (lock, waited) = match wait_for_update_lock(&folder, retries, wait) {
        WaitLock::Held { lock, waited } => (lock, waited),
        WaitLock::TimedOut => {
            return (
                BeforeWindow::Stop {
                    text: UPDATE_STILL_FINISHING.to_owned(),
                },
                None,
            );
        }
    };
    if waited && let Ok(target) = &target {
        return (
            BeforeWindow::Exit {
                start: target.program().to_path_buf(),
            },
            lock,
        );
    }
    let note = match pending::read(&folder) {
        Ok(note) => note,
        Err(error) => return (failure(&error), None),
    };
    match pending::start_step(note.as_ref(), running) {
        pending::StartStep::Normal => (ordinary(&target), None),
        pending::StartStep::Stale => stale_start(data_dir, &folder, &target, note.as_ref()),
        pending::StartStep::FirstStart => {
            let Some(note) = note else {
                return (ordinary(&target), None);
            };
            match keep_database(data_dir, &folder.join(flow::PREVIOUS_DIR)) {
                Ok(()) => match first_start(&folder, &note) {
                    Ok(started) => (started, lock),
                    Err(error) => (failure(&error), None),
                },
                Err(error) => (failure(&error), None),
            }
        }
        pending::StartStep::RollBack => {
            let Some(note) = note else {
                return (ordinary(&target), None);
            };
            // The kept program may be the other Linux download, an AppImage beside a plain
            // program. It must not overwrite this copy, so the note is not about this one.
            if let (Ok(running_copy), Some(name)) = (&target, note.program.file_name())
                && !kept_fits(&folder.join(flow::PREVIOUS_DIR), name, running_copy)
            {
                return stale_start(data_dir, &folder, &target, Some(&note));
            }
            match roll_back(data_dir, &folder, target, &note) {
                Ok(start) => (BeforeWindow::Exit { start }, lock),
                Err(RollBackError::BeforeGoingBack(error) | RollBackError::BroughtBack(error)) => {
                    (run_failure(&error, true), lock)
                }
                Err(RollBackError::BringBackFailed) => stop_going_back(&folder),
            }
        }
        pending::StartStep::StartOld => {
            let Some(note) = note else {
                return (ordinary(&target), None);
            };
            let mut restart = note.clone();
            restart.restart = true;
            match pending::write(&folder, &restart) {
                Ok(()) => (
                    BeforeWindow::Exit {
                        start: note.program,
                    },
                    lock,
                ),
                Err(error) => (
                    BeforeWindow::Stop {
                        text: error.to_string(),
                    },
                    None,
                ),
            }
        }
        pending::StartStep::CameBack {
            failed: failed_version,
            back_on,
        } => came_back(
            data_dir,
            &folder,
            &target,
            note.as_ref(),
            failed_version,
            back_on,
        ),
    }
}

/// A start of a copy the note does not name, which may still have to finish another version's
/// going back before the note is cleared.
fn stale_start(
    data_dir: &Path,
    folder: &Path,
    target: &Result<Target, UpdateError>,
    note: Option<&pending::Pending>,
) -> (BeforeWindow, Option<UpdateLock>) {
    let going_back = note.is_some_and(|note| note.stage == pending::Stage::GoingBack);
    if going_back && finish_going_back(data_dir, folder, false).is_err() {
        return stop_going_back(folder);
    }
    match pending::clear(folder) {
        Ok(()) => (ordinary(target), None),
        Err(error) => (failure(&error), None),
    }
}

/// The old version coming back after a failed update; a `GoingBack` note may still need the
/// kept database or the journal files put back before the note is cleared.
fn came_back(
    data_dir: &Path,
    folder: &Path,
    target: &Result<Target, UpdateError>,
    note: Option<&pending::Pending>,
    failed_version: Version,
    back_on: Version,
) -> (BeforeWindow, Option<UpdateLock>) {
    let going_back = note.is_some_and(|note| note.stage == pending::Stage::GoingBack);
    if going_back && finish_going_back(data_dir, folder, true).is_err() {
        return stop_going_back(folder);
    }
    match pending::clear(folder) {
        Ok(()) => {
            // Without this the start-up check would offer the failed version again at once. Going back
            // matters more, so a failed write only reaches the log.
            if let Err(error) = pending::write_failed(folder, failed_version) {
                status::logfile::write("error", &format!("Update: {error}"));
            }
            if let Ok(target) = target {
                remove_replaced(target);
            }
            (
                BeforeWindow::Run {
                    notices: vec![
                        Notice::info(format!(
                            "Version {failed_version} did not start, so the app went back to {back_on}."
                        ))
                        .in_view(),
                    ],
                    first_start: false,
                },
                None,
            )
        }
        Err(error) => (failure(&error), None),
    }
}

fn stop_going_back(folder: &Path) -> (BeforeWindow, Option<UpdateLock>) {
    (
        BeforeWindow::Stop {
            text: bring_back_failed_text(folder),
        },
        None,
    )
}

/// An ordinary start: no update bookkeeping, and no notice unless the app cannot update itself
/// because it was started outside the Applications folder.
fn ordinary(target: &Result<Target, UpdateError>) -> BeforeWindow {
    if let Ok(target) = target {
        remove_replaced(target);
    }
    let notices = match target {
        Err(UpdateError::MoveToApplications) => vec![Notice::info(
            "Move EVE Means of Profit to the Applications folder. Updates do not work from here.",
        )],
        _ => Vec::new(),
    };
    BeforeWindow::Run {
        notices,
        first_start: false,
    }
}

/// The start-up failure notice; the note stays as it is.
fn failure(error: &UpdateError) -> BeforeWindow {
    run_failure(error, false)
}

fn run_failure(error: &UpdateError, first_start: bool) -> BeforeWindow {
    BeforeWindow::Run {
        notices: vec![Notice::error(format!("Update: {error}"))],
        first_start,
    }
}

fn bring_back_failed_text(folder: &Path) -> String {
    format!(
        "EVE Means of Profit could not finish going back to the version before. Your data is safe in {}. Close other copies of the app and start it again.",
        folder.join(REPLACED_DIR).display()
    )
}

/// Copies the user database aside, with any unfinished save, so a failed first start can put it
/// back. With no database in the data folder, an older kept copy is removed so it is never put
/// back.
fn keep_database(data_dir: &Path, previous: &Path) -> Result<(), UpdateError> {
    let database = data_dir.join(USER_DB);
    let kept = previous.join(USER_DB);
    let has_database = match fs::metadata(&database) {
        Ok(meta) => meta.is_file() && meta.len() > 0,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(update_io(&database, &error)),
    };
    if !has_database {
        return remove_file_if_present(&kept).map_err(|error| update_io(&kept, &error));
    }
    fs::create_dir_all(previous).map_err(|error| update_io(previous, &error))?;
    mop_store::copy_database(&database, &kept).map_err(|error| store_update_error(&error))
}

/// Marks the installed version as started and asks the window's first frame to clear the note.
fn first_start(folder: &Path, note: &pending::Pending) -> Result<BeforeWindow, UpdateError> {
    let mut started = note.clone();
    started.stage = pending::Stage::Starting;
    pending::write(folder, &started)?;
    Ok(BeforeWindow::Run {
        notices: Vec::new(),
        first_start: true,
    })
}

/// Where the kept database is copied before it replaces the live one.
fn restored_database_temp(data_dir: &Path) -> PathBuf {
    data_dir.join(format!("{USER_DB}.tmp"))
}

fn sidecar_of(database: &Path, suffix: &str) -> PathBuf {
    let mut sidecar = database.as_os_str().to_owned();
    sidecar.push(suffix);
    PathBuf::from(sidecar)
}

/// Why going back failed, and whether `replaced` was brought back.
enum RollBackError {
    /// The note still said `Starting`; `replaced` belongs to an older update and was left alone.
    BeforeGoingBack(UpdateError),
    /// The note said `GoingBack`; the newer database and its journals are back in the live place.
    BroughtBack(UpdateError),
    /// The note said `GoingBack` and the newer database could not be put back.
    BringBackFailed,
}

fn path_exists(path: &Path) -> Result<bool, UpdateError> {
    path.try_exists().map_err(|error| update_io(path, &error))
}

/// Removes an older set-aside database and its journal files, then the folder when it is empty.
fn remove_old_replaced(replaced_folder: &Path, replaced: &Path) -> Result<(), UpdateError> {
    for suffix in std::iter::once("").chain(DATABASE_SIDECARS) {
        let path = sidecar_of(replaced, suffix);
        remove_file_if_present(&path).map_err(|error| update_io(&path, &error))?;
    }
    drop(fs::remove_dir(replaced_folder));
    Ok(())
}

/// Moves `from` over `to`, removing `to` first when the system cannot rename over it.
fn move_over(from: &Path, to: &Path) -> std::io::Result<()> {
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(first) => {
            if fs::symlink_metadata(to).is_ok() {
                remove_file_if_present(to)?;
                fs::rename(from, to)
            } else {
                Err(first)
            }
        }
    }
}

/// Moves the live database and its journal files into `replaced`, so the kept copy can take the
/// live place. With a set-aside database already there and no live database, the live journal
/// files belong to it and are moved there. With a live database and a set-aside one, the live one
/// is an earlier restored copy: its journal files are removed and `replaced` is left alone.
fn prepare_replaced_database(
    replaced_folder: &Path,
    replaced: &Path,
    database: &Path,
) -> Result<(), UpdateError> {
    let has_replaced = path_exists(replaced)?;
    let has_live = path_exists(database)?;
    if !has_replaced {
        if has_live {
            fs::create_dir_all(replaced_folder)
                .map_err(|error| update_io(replaced_folder, &error))?;
            fs::rename(database, replaced).map_err(|error| update_io(database, &error))?;
        }
        for suffix in DATABASE_SIDECARS {
            let from = sidecar_of(database, suffix);
            if path_exists(&from)? {
                fs::create_dir_all(replaced_folder)
                    .map_err(|error| update_io(replaced_folder, &error))?;
                move_over(&from, &sidecar_of(replaced, suffix))
                    .map_err(|error| update_io(&from, &error))?;
            }
        }
    } else if !has_live {
        for suffix in DATABASE_SIDECARS {
            let from = sidecar_of(database, suffix);
            if path_exists(&from)? {
                move_over(&from, &sidecar_of(replaced, suffix))
                    .map_err(|error| update_io(&from, &error))?;
            }
        }
    } else {
        for suffix in DATABASE_SIDECARS {
            let from = sidecar_of(database, suffix);
            if path_exists(&from)? {
                remove_file_if_present(&from).map_err(|error| update_io(&from, &error))?;
            }
        }
    }
    Ok(())
}

/// Moves the set-aside newer database and its journal files back to `database`, the database
/// first, over the live one, and its journal files only when that worked. Stops at the first
/// failure. When the set-aside database is not there but its journal files are, an earlier
/// bring-back moved the database and died there: the journal files belong to the live database
/// and are moved back.
fn bring_back(replaced_folder: &Path, database: &Path) -> Result<(), UpdateError> {
    let replaced = replaced_folder.join(USER_DB);
    if path_exists(&replaced)? {
        move_over(&replaced, database).map_err(|error| update_io(&replaced, &error))?;
    }
    for suffix in DATABASE_SIDECARS {
        let from = sidecar_of(&replaced, suffix);
        if path_exists(&from)? {
            move_over(&from, &sidecar_of(database, suffix))
                .map_err(|error| update_io(&from, &error))?;
        }
    }
    drop(fs::remove_dir(replaced_folder));
    let live_is_file = match fs::metadata(database) {
        Ok(meta) => meta.is_file(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(update_io(database, &error)),
    };
    if !live_is_file {
        return Err(UpdateError::Io(format!(
            "{}: the live database is missing",
            database.display()
        )));
    }
    Ok(())
}

/// Whether `path` is a non-empty database file.
fn has_database_file(path: &Path) -> Result<bool, UpdateError> {
    match fs::metadata(path) {
        Ok(meta) => Ok(meta.is_file() && meta.len() > 0),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(update_io(path, &error)),
    }
}

/// Whether the set-aside database has any journal files beside it.
fn has_replaced_journals(replaced: &Path) -> Result<bool, UpdateError> {
    for suffix in DATABASE_SIDECARS {
        if path_exists(&sidecar_of(replaced, suffix))? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Moves live journal files beside the set-aside database when there is one, or removes them
/// when there is not, so a restored kept database opens without another database's journals.
fn clear_live_sidecars(
    replaced_folder: &Path,
    replaced: &Path,
    database: &Path,
    has_replaced: bool,
) -> Result<(), UpdateError> {
    for suffix in DATABASE_SIDECARS {
        let from = sidecar_of(database, suffix);
        if !path_exists(&from)? {
            continue;
        }
        if has_replaced {
            fs::create_dir_all(replaced_folder)
                .map_err(|error| update_io(replaced_folder, &error))?;
            move_over(&from, &sidecar_of(replaced, suffix))
                .map_err(|error| update_io(&from, &error))?;
        } else {
            remove_file_if_present(&from).map_err(|error| update_io(&from, &error))?;
        }
    }
    Ok(())
}

/// Finishes a `GoingBack` left by another version before its note is cleared. A third version
/// gets the newest set-aside database back; the old version gets its kept database back when the
/// live one is gone, leaving the set-aside database in `replaced` when it can. When the set-aside
/// database was already moved back and only its journal files are left, they are moved back too.
fn finish_going_back(data_dir: &Path, folder: &Path, coming_back: bool) -> Result<(), UpdateError> {
    let database = data_dir.join(USER_DB);
    let replaced_folder = folder.join(REPLACED_DIR);
    let replaced = replaced_folder.join(USER_DB);
    let kept = folder.join(flow::PREVIOUS_DIR).join(USER_DB);
    let has_live = has_database_file(&database)?;
    let has_kept = has_database_file(&kept)?;
    let has_replaced = has_database_file(&replaced)?;
    let replaced_journals = has_replaced_journals(&replaced)?;

    if !has_live {
        if coming_back && has_kept {
            clear_live_sidecars(&replaced_folder, &replaced, &database, has_replaced)?;
            mop_store::copy_database(&kept, &database)
                .map_err(|error| store_update_error(&error))?;
            return Ok(());
        }
        if !has_kept && !has_replaced {
            return Ok(());
        }
        bring_back(&replaced_folder, &database)?;
        return Ok(());
    }

    if replaced_journals && !has_replaced {
        bring_back(&replaced_folder, &database)?;
    }
    Ok(())
}

fn roll_back_error(
    error: UpdateError,
    going_back: bool,
    replaced_folder: &Path,
    database: &Path,
) -> RollBackError {
    if !going_back {
        return RollBackError::BeforeGoingBack(error);
    }
    match bring_back(replaced_folder, database) {
        Ok(()) => RollBackError::BroughtBack(error),
        Err(_) => RollBackError::BringBackFailed,
    }
}

/// Puts the kept old user database and program back, then records that the update was rolled
/// back. Gives the program path to start. Going back is written to the note first, and the live
/// database and its journal files are set aside, so they are put back if going back fails.
fn roll_back(
    data_dir: &Path,
    folder: &Path,
    target: Result<Target, UpdateError>,
    note: &pending::Pending,
) -> Result<PathBuf, RollBackError> {
    let database = data_dir.join(USER_DB);
    let replaced_folder = folder.join(REPLACED_DIR);
    let replaced = replaced_folder.join(USER_DB);
    let mut going_back = note.stage == pending::Stage::GoingBack;
    let target =
        target.map_err(|error| roll_back_error(error, going_back, &replaced_folder, &database))?;
    let previous = folder.join(flow::PREVIOUS_DIR);
    let name = note.program.file_name().ok_or_else(|| {
        roll_back_error(
            UpdateError::Io(format!("{}: has no file name", note.program.display())),
            going_back,
            &replaced_folder,
            &database,
        )
    })?;
    let kept_program = previous.join(name);
    fs::metadata(&kept_program).map_err(|error| {
        roll_back_error(
            update_io(&kept_program, &error),
            going_back,
            &replaced_folder,
            &database,
        )
    })?;
    let kept = previous.join(USER_DB);
    let has_kept_database = match fs::metadata(&kept) {
        Ok(meta) => meta.is_file() && meta.len() > 0,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => {
            return Err(roll_back_error(
                update_io(&kept, &error),
                going_back,
                &replaced_folder,
                &database,
            ));
        }
    };
    if !has_kept_database && note.stage == pending::Stage::GoingBack {
        return Err(roll_back_error(
            UpdateError::Io(format!("{}: the kept database is missing", kept.display())),
            true,
            &replaced_folder,
            &database,
        ));
    }
    if has_kept_database {
        let temporary = restored_database_temp(data_dir);
        discard_file(&temporary);
        if let Err(error) = mop_store::copy_database(&kept, &temporary) {
            discard_file(&temporary);
            return Err(roll_back_error(
                store_update_error(&error),
                going_back,
                &replaced_folder,
                &database,
            ));
        }
        if note.stage == pending::Stage::Starting {
            if let Err(error) = remove_old_replaced(&replaced_folder, &replaced) {
                discard_file(&temporary);
                return Err(RollBackError::BeforeGoingBack(error));
            }
            let mut going_note = note.clone();
            going_note.stage = pending::Stage::GoingBack;
            if let Err(error) = pending::write(folder, &going_note) {
                discard_file(&temporary);
                return Err(RollBackError::BeforeGoingBack(error));
            }
            going_back = true;
        }
        let swapped =
            prepare_replaced_database(&replaced_folder, &replaced, &database).and_then(|()| {
                move_over(&temporary, &database).map_err(|error| update_io(&database, &error))
            });
        if let Err(error) = swapped {
            discard_file(&temporary);
            return Err(roll_back_error(
                error,
                going_back,
                &replaced_folder,
                &database,
            ));
        }
    }
    if let Err(error) = install(&kept_program, &target, None) {
        return Err(roll_back_error(
            error,
            going_back,
            &replaced_folder,
            &database,
        ));
    }
    let program = target.program().to_path_buf();
    let mut rolled_back = note.clone();
    rolled_back.program = program.clone();
    rolled_back.stage = pending::Stage::RolledBack;
    rolled_back.restart = false;
    // A failed last note still starts the old program: it reads `GoingBack` and clears it.
    drop(pending::write(folder, &rolled_back));
    Ok(program)
}

fn remove_file_if_present(path: &Path) -> Result<(), std::io::Error> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn discard_file(path: &Path) {
    drop(fs::remove_file(path));
}

fn store_update_error(error: &mop_store::StoreError) -> UpdateError {
    UpdateError::Io(error.to_string())
}

/// Returns the program a restart-for-update note names, once the note no longer asks for one.
/// No note, no restart flag, a note another copy is changing, or an unreadable note all give
/// `None`. The flag is cleared under the update lock before the program is returned.
pub fn after_window(data_dir: &Path) -> Option<PathBuf> {
    let folder = update_folder(data_dir);
    match pending::read(&folder) {
        Ok(Some(note)) if note.restart => {}
        _ => return None,
    }
    let lock = match lock_update(&folder) {
        LockAttempt::Held(lock) => Some(lock),
        LockAttempt::WouldBlock => return None,
        LockAttempt::NotHeld => None,
    };
    let note = match pending::read(&folder) {
        Ok(Some(note)) if note.restart && note.stage == pending::Stage::Installed => note,
        _ => return None,
    };
    let program = note.program.clone();
    let mut kept = note;
    kept.restart = false;
    if pending::write(&folder, &kept).is_err() {
        return None;
    }
    drop(lock);
    Some(program)
}

fn update_io(path: &Path, error: &std::io::Error) -> UpdateError {
    UpdateError::Io(format!("{}: {error}", path.display()))
}

/// Opens the app on `config.data_dir`, and only once its database is open there removes the old
/// copy that a move left behind. When the app had to start a new database, the old copy is kept.
pub fn open_app(
    ctx: &Context,
    config: AppConfig,
    config_dir: &Path,
) -> Result<App, Box<dyn Error + Send + Sync>> {
    let data_dir = config.data_dir.clone();
    let mut app = App::new(ctx, config)?;
    if let Some(notice) = data_folder::remove_old_copy(config_dir, &data_dir, app.started_fresh) {
        status::logfile::write("notice", &notice.text);
        app.shared.notices.push(notice);
    }
    Ok(app)
}

/// Starts the image loader on the data folder's `images` folder.
fn start_images(ctx: &Context, data_dir: &Path) {
    images::init(ctx, data_dir.join("images"), Arc::new(images::Ureq::new()));
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "these flags each record a separate fact about the app"
)]
pub struct App {
    ctx: Context,
    shared: Shared,
    sde_path: PathBuf,
    cache_dir: PathBuf,
    startup: Startup,
    /// Set by the Cancel button; the download stops at its next chunk.
    cancel: Arc<AtomicBool>,
    /// The build of the game data in use.
    installed: Option<u64>,
    /// The GitHub version check: whether one runs and whether it must answer a player's request.
    version_check: VersionCheck,
    /// When an app left open checks for a new version again; `None` until the start asks.
    version_check_at: Option<i64>,
    /// The newest release found, kept for the update window.
    new_release: Option<Release>,
    /// Progress of a background update: bytes done and the total when known.
    update: Option<(u64, Option<u64>)>,
    /// The release update running on the worker, and the newest release's notes window.
    versions: Versions,
    /// Saves the readings of the downloads; the Setup panel reads the history through the shared store.
    recorder: Arc<history::Recorder>,
    events: Receiver<Event>,
    /// Results read while the window was hidden, for the next shown frame.
    held_events: Vec<Event>,
    events_tx: Sender<Event>,
    page: Page,
    what_to_build_page: WhatToBuildPage,
    build_page: BuildPage,
    assets_page: AssetsPage,
    net_worth_page: NetWorthPage,
    net_worth_recorder: net_worth::record::Recorder,
    orders_page: OrdersPage,
    wallet_page: wallet::page::WalletPage,
    contracts_page: contracts::page::ContractsPage,
    jobs_page: JobsPage,
    stockpiles_page: StockpilesPage,
    setup_page: SetupPage,
    /// The saved interface size, shown as the zoom factor.
    interface_size: InterfaceSize,
    /// Whether the saved industry data has been read.
    industry_loaded: bool,
    /// Per kind of industry data: whether a refresh is running and when it may run again.
    industry_timing: IndustryTimings,
    /// When the keep-refreshing setting's next automatic refresh falls due, `None` when one is
    /// due now or nothing is due at all (the setting off leaves it `None`).
    refresh_at: Option<i64>,
    /// The size and position a saved earlier run opens with, sent on the first frame.
    window_restore: Option<WindowGeometry>,
    /// The page the next start opens on, as last saved.
    page_saved: Page,
    /// Whether an earlier run had saved a page, read before this run could write one.
    saved_a_page_before: bool,
    /// Where clearing the update note stands.
    clear_update_note: NoteClear,
    /// Holds the update lock while the note is still there for this start to clear.
    update_lock: Option<UpdateLock>,
    /// Whether the player asked to quit or restart, so the next close really ends the app.
    quitting: bool,
    /// Whether a close that really ends the app was seen.
    close_handled: bool,
    /// Whether the start set an earlier test build's database aside and made a new one.
    started_fresh: bool,
    /// Hides the app instead of closing it; returns false when hiding is not possible.
    hide: Option<Box<dyn Fn() -> bool>>,
    /// Steps run once when the system ends the app without a close the app handled.
    end_steps: Option<Box<dyn FnOnce()>>,
}

/// How far clearing the update note after the first frame has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoteClear {
    /// No clear is needed, or the note was cleared.
    Done,
    /// The note still needs clearing; a failure has not been reported yet.
    Pending,
    /// The note still needs clearing and its first failure was reported.
    Failed,
}

/// Whether a GitHub version check is running, and whether a player asked for one while it runs.
#[derive(Debug, Default)]
struct VersionCheck {
    /// Whether a check is running.
    running: bool,
    /// Set by a player's request while a check runs, so that check answers as a manual one.
    answer: bool,
    /// Whether the running check is one an app left open makes by itself: its news shows on the
    /// bottom line alone.
    repeat: bool,
}

/// A release update running on the worker: the version being installed and the bytes so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VersionUpdate {
    version: Version,
    done: u64,
    total: u64,
}

/// The release-update state the app keeps between frames.
#[derive(Debug, Default)]
struct Versions {
    /// The release update running on the worker, once the player chose to install it.
    update: Option<VersionUpdate>,
    /// The release whose `What's new` window is open. A later check leaves it as it is.
    whats_new: Option<Release>,
    /// The version whose window opens by itself once the pages show.
    whats_new_due: Option<Version>,
}

/// When one kind of industry data may be fetched again, and whether a request is running.
#[derive(Debug, Default, Clone, Copy)]
struct IndustryTiming {
    busy: bool,
    next: i64,
}

#[derive(Debug, Default)]
struct IndustryTimings {
    systems: IndustryTiming,
    prices: IndustryTiming,
}

impl IndustryTimings {
    fn get_mut(&mut self, kind: IndustryKind) -> &mut IndustryTiming {
        match kind {
            IndustryKind::Systems => &mut self.systems,
            IndustryKind::Prices => &mut self.prices,
        }
    }
}

impl App {
    /// Opens the databases and starts the first-run download, or the daily check when the game
    /// data is due for one. Fails only when a database cannot be opened or read. An overflowing
    /// sum leaves the refresh `None`, so it falls due once the session loads.
    pub fn new(ctx: &Context, config: AppConfig) -> Result<Self, Box<dyn Error + Send + Sync>> {
        fs::create_dir_all(&config.data_dir)?;
        fs::create_dir_all(&config.cache_dir)?;
        start_images(ctx, &config.data_dir);
        let now = (config.clock)();
        let opened = Store::open(&config.data_dir.join(USER_DB), now)?;
        let notices = fresh_start_notice(opened.started_fresh.as_ref());
        let started_fresh = opened.started_fresh.is_some();
        let mut store = opened.store;
        let recorder = Arc::new(history::Recorder::open(
            &config.data_dir.join(USER_DB),
            now,
        )?);
        let (settings, keep_refreshing, window_restore) = saved_start(&mut store)?;
        let sde_path = config.data_dir.join(SDE_DB);
        let sde = open_sde(&sde_path)?;
        if let Some(sde) = &sde {
            images::set_types(ctx, images::TypeIcons::from_sde(sde)?);
        }
        let installed = sde
            .as_ref()
            .map(Sde::build)
            .transpose()?
            .map(|build| build.number);
        let style = start_style(ctx, settings.interface_size.percent());
        let (page, saved_a_page_before) = saved_page(&store)?;
        setup::number_style::start(ctx, &store)?;
        let (events_tx, events) = mpsc::channel();
        let config_dir = directories::ProjectDirs::from("", "", "eve-means-of-profit")
            .map(|dirs| dirs.config_dir().to_path_buf())
            .unwrap_or_else(|| config.data_dir.clone());
        let mut app = Self {
            ctx: ctx.clone(),
            shared: Shared {
                sde,
                store,
                worker: Worker::spawn(ctx.clone(), config.fetch),
                market: Arc::new(
                    build::prices::Prices::new(config.market).recording(Arc::clone(&recorder)),
                ),
                plex_http: Arc::new(mop_esi::http::UreqHttp::new()),
                copy_notices: Arc::new(Mutex::new(Vec::new())),
                style,
                density: settings.density,
                rail_icons_only: settings.rail_icons_only,
                refresh_while_open: keep_refreshing,
                data_dir: config.data_dir,
                config_dir,
                notices,
                clock: config.clock,
                session: Session::new(config.eve),
                selection: Selection::default(),
                industry: IndustryData::default(),
                claims: ClaimsState::default(),
            },
            sde_path,
            cache_dir: config.cache_dir,
            startup: Startup::Ready,
            cancel: Arc::new(AtomicBool::new(false)),
            installed,
            update: None,
            versions: Versions::default(),
            version_check: VersionCheck::default(),
            version_check_at: None,
            new_release: None,
            recorder,
            events,
            held_events: Vec::new(),
            events_tx,
            page,
            page_saved: page,
            saved_a_page_before,
            what_to_build_page: WhatToBuildPage::default(),
            build_page: BuildPage::default(),
            assets_page: AssetsPage::default(),
            net_worth_page: NetWorthPage::default(),
            net_worth_recorder: net_worth::record::Recorder::default(),
            orders_page: OrdersPage::default(),
            wallet_page: wallet::page::WalletPage::default(),
            contracts_page: contracts::page::ContractsPage::default(),
            jobs_page: JobsPage::default(),
            stockpiles_page: StockpilesPage::default(),
            setup_page: SetupPage::default(),
            interface_size: settings.interface_size,
            industry_loaded: false,
            industry_timing: IndustryTimings::default(),
            refresh_at: first_refresh_at(keep_refreshing, now),
            window_restore,
            clear_update_note: NoteClear::Done,
            update_lock: None,
            quitting: false,
            close_handled: false,
            started_fresh,
            hide: None,
            end_steps: None,
        };
        app.begin(settings.last_sde_check, now);
        Ok(app)
    }

    /// Starts the session and industry loads, then the first-run download, or the daily check when
    /// the game data is due for one.
    fn begin(&mut self, last_sde_check: Option<i64>, now: i64) {
        self.spawn_session_load();
        self.spawn_industry_load();
        if self.shared.sde.is_none() {
            self.start_first_run();
        } else if update_due(last_sde_check, now) {
            self.spawn_check(false);
        }
    }

    /// Whether a page is reading its data away from the window's thread and the worker.
    pub fn reading(&self) -> bool {
        self.assets_page.reading()
    }

    /// The state the pages and windows share, for code that drives the app from outside.
    pub fn shared_mut(&mut self) -> &mut Shared {
        &mut self.shared
    }

    /// Makes `page` the page on show, for code that drives the app from outside.
    pub fn show_page(&mut self, page: Page) {
        self.go_to(page);
    }

    /// How many times the Stockpiles page data was rebuilt.
    pub fn stockpiles_loads(&self) -> u64 {
        self.stockpiles_page.loads()
    }

    /// How many times the Jobs page read its jobs.
    pub fn jobs_reads(&self) -> u64 {
        self.jobs_page.reads
    }

    /// The plan on screen on the Build page.
    pub fn build_plan(&self) -> Option<i64> {
        self.build_page.selected
    }

    /// How many times the Build page was worked out.
    pub fn build_loads(&self) -> u64 {
        self.build_page.loads()
    }

    /// Sets what hides the app on a close request; returning false lets the close go through.
    pub fn hide_on_close(&mut self, hide: impl Fn() -> bool + 'static) {
        self.hide = Some(Box::new(hide));
    }

    /// Sets the steps that run once when the system ends the app without a close it handled.
    pub fn on_system_quit(&mut self, end_steps: impl FnOnce() + 'static) {
        self.end_steps = Some(Box::new(end_steps));
    }

    /// Asks the window to clear the update note from the end of its first frame, trying again on
    /// every later frame and once when closing until a clear works. The update lock stays held
    /// until the note is cleared or the window closes.
    pub fn clear_update_note_after_first_frame(&mut self, update_lock: Option<UpdateLock>) {
        self.update_lock = update_lock;
        self.clear_update_note = NoteClear::Pending;
    }

    /// Removes the note now that the window is up, unless the note is no longer this start's own
    /// `Starting` or `GoingBack` note. A failed clear becomes one error notice and is tried again
    /// at the end of each later frame.
    fn clear_note_after_first_frame(&mut self) {
        let folder = update_folder(&self.shared.data_dir);
        let running = Version::parse(settings_window::VERSION).ok();
        match pending::read(&folder) {
            Ok(None) => {
                self.clear_update_note = NoteClear::Done;
                self.update_lock = None;
                return;
            }
            Ok(Some(note))
                if running != Some(note.to)
                    || !matches!(
                        note.stage,
                        pending::Stage::Starting | pending::Stage::GoingBack
                    ) =>
            {
                self.clear_update_note = NoteClear::Done;
                self.update_lock = None;
                return;
            }
            Ok(Some(_)) | Err(_) => {}
        }
        if let Err(error) = pending::clear(&folder) {
            if self.clear_update_note == NoteClear::Pending {
                self.clear_update_note = NoteClear::Failed;
                self.shared
                    .notices
                    .push(Notice::error(format!("Update: {error}")));
            }
        } else {
            self.clear_update_note = NoteClear::Done;
            self.update_lock = None;
        }
    }

    /// Makes `page` the page on show.
    fn go_to(&mut self, page: Page) {
        self.page = page;
    }

    /// Saves the page on show when it changed, so the next start opens on it. It is saved at once,
    /// not at the close, because the system can end the program without one. A save that fails
    /// becomes one error notice and is tried again at the next change.
    fn remember_page(&mut self) {
        if self.page == self.page_saved || !matches!(self.startup, Startup::Ready) {
            return;
        }
        self.page_saved = self.page;
        if let Err(error) = self
            .shared
            .store
            .set_setting("page", self.page.saved_name())
        {
            self.shared.notices.push(Notice::error(format!(
                "Could not save the settings: {error}"
            )));
        }
    }

    /// Saves the window's current size and position, so the next run opens it there. A minimised
    /// window keeps what was saved before.
    fn save_window_now(&mut self, ctx: &Context) {
        if let Some(geometry) = window_geometry(ctx, cfg!(target_os = "macos")) {
            save_window(&mut self.shared.store, &mut self.shared.notices, geometry);
        }
    }

    /// Saves the window when the toolkit says it is closing, and hides instead of closing when a
    /// hide is set and the player did not ask to quit.
    fn remember_window_if_closing(&mut self, ctx: &Context) {
        if !ctx.input(|input| input.viewport().close_requested()) {
            return;
        }
        self.save_window_now(ctx);
        if !self.quitting
            && let Some(hide) = self.hide.as_deref()
            && hide()
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            return;
        }
        if self.clear_update_note != NoteClear::Done {
            self.clear_note_after_first_frame();
        }
        self.update_lock = None;
        self.close_handled = true;
    }

    /// One frame: take the worker's results, then draw.
    pub fn show(&mut self, ui: &mut Ui) {
        if let Some(geometry) = self.window_restore.take() {
            for command in restore_window(geometry) {
                ui.ctx().send_viewport_cmd(command);
            }
        }
        let ctx = ui.ctx().clone();
        self.remember_window_if_closing(&ctx);
        if ui.input_mut(|input| quit_shortcut(cfg!(target_os = "linux"), input)) {
            self.quitting = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        self.background();
        // A player's Settings button leaves this flag for the frame after the click.
        let asked = self
            .ctx
            .data_mut(|data| data.remove_temp::<bool>(new_version_check_id()))
            .unwrap_or(false);
        if asked {
            self.check_for_new_version(true);
        }
        let folder_restart = self
            .ctx
            .data_mut(|data| data.remove_temp::<bool>(folder_restart_id()))
            .unwrap_or(false);
        if folder_restart {
            self.quitting = true;
            self.ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        if ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::Comma)) {
            self.go_to(Page::Setup);
        }
        if ui.input_mut(|input| input.consume_key(Modifiers::MAC_CMD, Key::W)) {
            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
        }
        self.zoom_with_keys(ui);
        self.menu_bar(ui);
        let activity = self.activity();
        let idle = self.idle_text();
        let characters = status::characters_text(&self.shared.session, (self.shared.clock)());
        let clicked = status::show(
            ui,
            &self.shared.style,
            &mut self.shared.notices,
            activity.as_deref(),
            &idle,
            &characters,
        );
        match clicked {
            Some(Action::Update { build }) => self.start_update(build),
            Some(Action::WhatsNew) => self.open_whats_new(),
            Some(Action::RestartForUpdate) => self.restart_for_update(),
            Some(Action::RefreshAll) => {
                characters::refresh_all(&mut self.shared, &self.ctx, true);
            }
            None => {}
        }
        self.whats_new(ui);
        match self.startup {
            Startup::Ready => self.pages(ui),
            Startup::Welcome
            | Startup::Checking
            | Startup::Downloading { .. }
            | Startup::Importing { .. }
            | Startup::Cancelled
            | Startup::Failed(_) => self.first_run_screen(ui),
        }
        self.remember_page();
        table::sync_sorts(&ui.ctx().clone(), &mut self.shared);
        if self.clear_update_note != NoteClear::Done {
            self.clear_note_after_first_frame();
        }
    }

    /// Steps the interface size with Cmd +, Cmd − and Cmd 0 on the Mac and Ctrl +, Ctrl − and
    /// Ctrl 0 elsewhere, then saves it. At 200% + and at 100% − and 0 do nothing: no notice and
    /// no save.
    fn zoom_with_keys(&mut self, ui: &mut Ui) {
        let size = if ui.input_mut(|input| {
            input.consume_key(Modifiers::COMMAND, Key::Plus)
                || input.consume_key(Modifiers::COMMAND, Key::Equals)
        }) {
            stepped_size(self.interface_size, 1)
        } else if ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::Minus)) {
            stepped_size(self.interface_size, -1)
        } else if ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::Num0)) {
            (self.interface_size != InterfaceSize::P100).then_some(InterfaceSize::P100)
        } else {
            None
        };
        let Some(size) = size else {
            return;
        };
        // The zoom stays for this run even when the save fails; the notice says it was not saved.
        self.interface_size = size;
        ui.ctx().set_zoom_factor(f32::from(size.percent()) / 100.0);
        self.shared
            .change_settings(|settings| settings.interface_size = size);
    }

    fn menu_bar(&mut self, ui: &mut Ui) {
        egui::Panel::top("menu").show(ui, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Quit").clicked() {
                        let ctx = ui.ctx().clone();
                        self.quitting = true;
                        self.save_window_now(&ctx);
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                        ui.close();
                    }
                });
                ui.menu_button("View", |ui| {
                    if ui.button("Settings…").clicked() {
                        self.go_to(Page::Setup);
                        ui.close();
                    }
                });
            });
        });
    }

    /// Draws the `What's new` window while it is open, and takes the answer.
    /// `Later` closes the window but keeps the release for a check or the next start to announce.
    fn whats_new(&mut self, ui: &mut Ui) {
        self.open_whats_new_when_due();
        let Some(release) = self.versions.whats_new.clone() else {
            return;
        };
        match whats_new::show(ui.ctx(), &self.shared.style, &release) {
            Some(whats_new::Reply::Update) => {
                self.versions.whats_new = None;
                self.start_version_update(release);
            }
            Some(whats_new::Reply::Later) => self.versions.whats_new = None,
            None => {}
        }
    }

    /// Opens the window of a newly found version, once for that version and never over the
    /// first-run screens.
    fn open_whats_new_when_due(&mut self) {
        let Some(version) = self.versions.whats_new_due else {
            return;
        };
        let found = self.new_release.as_ref().map(|release| release.version);
        if !matches!(self.startup, Startup::Ready) || found != Some(version) {
            return;
        }
        self.versions.whats_new_due = None;
        match self.shared.store.setting(WHATS_NEW_OPENED) {
            Ok(opened) if opened == Some(version.to_string()) => {}
            Ok(_) => self.open_whats_new(),
            Err(error) => self.shared.notices.push(Notice::error(format!(
                "Could not read the settings: {error}"
            ))),
        }
    }

    /// Opens the newest release's `What's new` window and saves that this version's was shown.
    fn open_whats_new(&mut self) {
        let Some(release) = &self.new_release else {
            return;
        };
        let version = release.version.to_string();
        self.versions.whats_new = Some(release.clone());
        self.versions.whats_new_due = None;
        if let Err(error) = self.shared.store.set_setting(WHATS_NEW_OPENED, &version) {
            self.shared.notices.push(Notice::error(format!(
                "Could not save the settings: {error}"
            )));
        }
    }

    /// Reads the update note, asks the next start to restart into the new version, then closes
    /// the window. A missing or unreadable note leaves the window open with an error notice.
    fn restart_for_update(&mut self) {
        let dir = self.shared.data_dir.join("update");
        match pending::read(&dir) {
            Ok(Some(mut note)) => {
                note.restart = true;
                match pending::write(&dir, &note) {
                    Ok(()) => {
                        self.quitting = true;
                        self.ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                    Err(error) => self
                        .shared
                        .notices
                        .push(Notice::error(format!("Could not restart: {error}"))),
                }
            }
            Ok(None) => self.shared.notices.push(Notice::error(
                "Could not restart: the update note is missing",
            )),
            Err(error) => self
                .shared
                .notices
                .push(Notice::error(format!("Could not restart: {error}"))),
        }
    }

    /// Draws the rail and takes the page the player picked.
    fn rail(&mut self, ui: &mut Ui, style: &Style) {
        let width = ui.ctx().content_rect().width();
        let icons_only = rail_icons_only(self.shared.rail_icons_only, width);
        rail::show_with(ui, style, &mut self.page, icons_only);
    }

    fn pages(&mut self, ui: &mut Ui) {
        let style = self.shared.style;
        self.rail(ui, &style);
        if permission_line::show(ui, &self.shared, self.page) {
            characters::open_permissions(&mut self.shared, ui.ctx());
            self.go_to(Page::Characters);
        }
        let frame = page_frame(&style);
        let frame = if matches!(self.page, Page::Characters) {
            frame.inner_margin(egui::Margin::ZERO)
        } else {
            frame
        };
        let panel = egui::CentralPanel::default().frame(frame);
        panel.show(ui, |ui| match self.page {
            Page::Today => {
                if let Some(page) = today::show(ui, &mut self.shared) {
                    self.go_to(page);
                }
            }
            Page::Markets => markets::page::show(ui, &mut self.shared),
            Page::WhatToBuild => self.show_what_to_build(ui),
            Page::Build => {
                build::show(
                    &mut self.build_page,
                    &mut self.stockpiles_page,
                    ui,
                    &mut self.shared,
                );
                self.open_built_plan();
            }
            Page::Assets => {
                assets::page::show(ui, &mut self.shared, &mut self.assets_page);
            }
            Page::NetWorth => {
                net_worth::page::show(ui, &mut self.shared, &mut self.net_worth_page);
            }
            Page::Orders => {
                orders::page::show(ui, &mut self.shared, &mut self.orders_page);
            }
            Page::Wallet => {
                wallet::page::show(ui, &mut self.shared, &mut self.wallet_page);
            }
            Page::Contracts => {
                contracts::page::show(ui, &mut self.shared, &mut self.contracts_page);
            }
            Page::Jobs => {
                jobs::show(ui, &mut self.shared, &mut self.jobs_page);
                if let Some(id) = self.jobs_page.open_plan.take() {
                    self.show_plan(id);
                }
            }
            Page::Characters => {
                characters::show(ui, &mut self.shared);
            }
            Page::Stockpiles => {
                self.stockpiles_page.show(ui, &mut self.shared);
                self.open_built_plan();
            }
            Page::Setup => setup::show_page(&mut self.setup_page, ui, &mut self.shared),
        });
        // The inspector floats over the page, so it is drawn after the panels that fill it.
        if matches!(self.page, Page::Build | Page::Assets | Page::Stockpiles) {
            item_panel::inspector(ui, &mut self.shared);
        }
    }

    /// Draws the What could I build? page and follows a page its buttons ask for.
    fn show_what_to_build(&mut self, ui: &mut Ui) {
        if let Some(page) = what_to_build::show(ui, &mut self.what_to_build_page, &mut self.shared)
        {
            self.go_to(page);
        }
    }

    /// Opens the plan a `Build what is short` click made, once the page it was clicked on is drawn.
    fn open_built_plan(&mut self) {
        let Some(id) = self.stockpiles_page.open_plan.take() else {
            return;
        };
        self.show_plan(id);
    }

    /// Goes to Build with a saved plan on screen.
    fn show_plan(&mut self, id: i64) {
        self.go_to(Page::Build);
        self.build_page.open_plan(id);
        self.ctx.request_repaint();
    }

    /// Whether the player got past the first start before: an earlier run saved a page, or a
    /// character is logged in. The saved characters may still be loading, so the page counts too.
    fn returning(&self) -> bool {
        self.saved_a_page_before || !self.shared.session.characters().is_empty()
    }

    fn first_run_screen(&mut self, ui: &mut Ui) {
        let style = self.shared.style;
        let returning = self.returning();
        let reply = egui::CentralPanel::default()
            .show(ui, |ui| {
                first_run::show(ui, &style, &self.startup, returning)
            })
            .inner;
        match reply {
            Some(Reply::Cancel) => self.cancel.store(true, Ordering::Relaxed),
            Some(Reply::TryAgain) => self.start_first_run(),
            Some(Reply::TryWithoutLogin) => {
                self.startup = Startup::Ready;
                self.go_to(Page::Build);
            }
            Some(Reply::ImportFromJeve) => {
                self.startup = Startup::Ready;
                self.go_to(Page::Characters);
            }
            None => {}
        }
    }

    /// The activity text shown in the status line while a background update runs. A game-data
    /// update shows first; a release update shows only while no game-data update runs.
    fn activity(&self) -> Option<String> {
        if let Some((done, total)) = self.update {
            return Some(format!(
                "Updating game data: {}",
                first_run::progress_text(done, total)
            ));
        }
        self.versions.update.map(|running| {
            format!(
                "Downloading version {}: {}",
                running.version,
                first_run::progress_text(running.done, Some(running.total))
            )
        })
    }

    /// The idle text of the status line: the age of the oldest market price held, when there is one.
    fn idle_text(&self) -> String {
        match self.shared.market.published_at() {
            Some(published) => {
                let now = (self.shared.clock)();
                format!(
                    "Market data: oldest {}",
                    // A floor at 0 is meant here: a publish time in the future shows as an age of zero.
                    build::prices::age_text(now.saturating_sub(published))
                )
            }
            None => status::IDLE_TEXT.to_owned(),
        }
    }

    /// Puts a downloaded game data update in place while the window is hidden, because the worker
    /// waits for it. Every other result is kept for the next shown frame, so a hidden window
    /// starts no new work.
    fn install_ready_update(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            // The progress comes before its result, so it must not be left for later: it would show
            // an update that has already ended.
            let now = matches!(
                event,
                Event::Progress { .. }
                    | Event::Finished {
                        answer: Some(_),
                        ..
                    }
            );
            if now {
                self.apply(event);
            } else {
                self.held_events.push(event);
            }
        }
    }

    fn drain_events(&mut self) {
        for event in std::mem::take(&mut self.held_events) {
            self.apply(event);
        }
        while let Ok(event) = self.events.try_recv() {
            self.apply(event);
        }
    }

    /// One frame of background work: takes the worker's results and runs every timer. Shown frames
    /// call it in `show`; hidden frames call it from `eframe::App::logic` while the keep-refreshing
    /// setting is on.
    fn background(&mut self) {
        self.drain_events();
        characters::tick(&mut self.shared, &self.ctx);
        markets::history_import::tick(&mut self.shared, &self.ctx);
        markets::hub_update::tick(&mut self.shared, &self.ctx);
        orders::page::tick(&mut self.shared, &self.ctx, &mut self.orders_page);
        // The keep-refreshing setting's own tick: one quiet refresh each time its gap runs out.
        self.refresh_when_due();
        self.refresh_industry_when_due();
        self.check_version_when_due();
        net_worth::record::tick(&mut self.shared, &mut self.net_worth_recorder, &self.ctx);
        for error in self.recorder.take_errors() {
            self.shared.notices.push(Notice::error(error));
        }
        if self.shared.refresh_while_open
            && let Some(at) = self.refresh_at
        {
            let left = at.saturating_sub((self.shared.clock)());
            let seconds = u64::try_from(left).unwrap_or(1).max(1);
            self.ctx.request_repaint_after(Duration::from_secs(seconds));
        }
    }

    fn apply(&mut self, event: Event) {
        match event {
            Event::Loaded(loaded) => self.loaded(loaded),
            Event::Checked { first_run, result } => self.checked(first_run, result),
            Event::IndustryLoaded(result) => self.industry_loaded(result),
            Event::Industry {
                kind,
                data,
                result,
                unreadable,
            } => self.industry_refreshed(kind, &data, result, unreadable),
            Event::Progress {
                update,
                done,
                total,
            } => self.progress(update, done, total),
            Event::Finished {
                update,
                build,
                result,
                answer,
            } => self.finished(update, build, result, answer),
            Event::NewVersion { manual, result } => self.new_version(manual, result),
            Event::VersionProgress { done, total } => self.version_progress(done, total),
            Event::VersionFinished(result) => self.version_finished(result),
        }
    }

    /// Takes the start-up read: the login characters with their data, jEve's profile, and the
    /// typed names. Warns once when the oldest data is a day old or more. Fetches nothing.
    fn loaded(&mut self, loaded: Loaded) {
        let saved_ok = loaded.saved.is_ok();
        match loaded.saved {
            Ok(saved) => {
                self.shared.session.set_saved(saved);
                let now = (self.shared.clock)();
                if let Some(oldest) = self.shared.session.oldest_fetch() {
                    // A floor at 0 is meant here: a fetch time in the future (clock set back) gives a
                    // very small or zero age, which is the right answer, not an error.
                    let age = now.saturating_sub(oldest);
                    if age > STALE_DATA_SECS {
                        self.shared.notices.push(Notice::info(format!(
                            "Character data is {} old. Refresh it on the Characters page.",
                            build::prices::age_text(age)
                        )));
                    }
                }
            }
            Err(error) => {
                self.shared.session.clear();
                self.shared.notices.push(Notice::error(format!(
                    "Could not read the saved character data: {error}"
                )));
            }
        }
        match loaded.jeve {
            // With the saved data unreadable the pages show no characters at all, jEve's included.
            Ok(jeve) if saved_ok => self.shared.session.set_jeve(jeve),
            Ok(_) => {}
            Err(error) => self.shared.notices.push(Notice::error(format!(
                "Could not read jEve's data file: {error}"
            ))),
        }
        match self.shared.store.structure_names() {
            Ok(typed) => self.shared.session.set_typed_names(typed),
            Err(error) => self.shared.notices.push(Notice::error(format!(
                "Could not read the typed structure names: {error}"
            ))),
        }
        self.shared.session.mark_loaded();
        // The one automatic refresh: characters and prices are asked once, when the saved session
        // has loaded. After this only a player's button or a finished login asks again.
        characters::refresh_all(&mut self.shared, &self.ctx, false);
    }

    fn checked(&mut self, first_run: bool, result: Result<SdeBuild, FetchError>) {
        match result {
            Ok(latest) => {
                self.record_check();
                if first_run {
                    self.startup = Startup::Downloading {
                        build: latest.number,
                        done: 0,
                        total: None,
                    };
                    self.spawn_download(latest.number, false, Arc::clone(&self.cancel));
                } else if needs_update(self.installed, latest.number) {
                    self.shared.notices.push(
                        Notice::info(format!("Game data build {} is available.", latest.number))
                            .with_action(Action::Update {
                                build: latest.number,
                            }),
                    );
                }
            }
            Err(error) if first_run => {
                self.fail(format!("Could not get the game data: {error}"));
            }
            Err(error) => {
                self.shared.notices.push(Notice::error(format!(
                    "Could not check for new game data: {error}"
                )));
            }
        }
    }

    /// Saves the time of the check, so the next one waits a day.
    fn record_check(&mut self) {
        let now = (self.shared.clock)();
        self.shared
            .change_settings(|settings| settings.last_sde_check = Some(now));
    }

    fn progress(&mut self, update: bool, done: u64, total: Option<u64>) {
        if update {
            self.update = Some((done, total));
        } else if let Startup::Downloading { build, .. } = self.startup {
            self.startup = if total.is_some_and(|total| done >= total) {
                Startup::Importing { build }
            } else {
                Startup::Downloading { build, done, total }
            };
        }
    }

    fn finished(
        &mut self,
        update: bool,
        build: u64,
        result: Result<ImportReport, FetchError>,
        answer: Option<Sender<()>>,
    ) {
        if update {
            self.update = None;
        }
        match result {
            Ok(_) => {
                // An update is only prepared so far. Close the old connection before putting the
                // new file in place: Windows refuses to rename over an open file. A first download
                // is already in place, because nothing was open.
                let placed = if update {
                    self.shared.sde = None;
                    self.assets_page.close_game_data();
                    install_sde(&self.sde_path)
                } else {
                    Ok(())
                };
                match placed {
                    Ok(()) => match Sde::open(&self.sde_path) {
                        Ok(sde) => {
                            let types = images::TypeIcons::from_sde(&sde);
                            self.shared.sde = Some(sde);
                            match types {
                                Ok(types) => images::set_types(&self.ctx, types),
                                Err(error) => self.shared.notices.push(Notice::error(format!(
                                    "Could not read the game data: {error}"
                                ))),
                            }
                            self.installed = Some(build);
                            self.assets_page.game_data_changed();
                            self.contracts_page.game_data_changed();
                            if update {
                                self.shared.notices.push(Notice::info(format!(
                                    "Game data updated to build {build}."
                                )));
                            } else {
                                // A player who played before needs no welcome: a new version
                                // that reads other game data downloads it again.
                                self.startup = if self.returning() {
                                    Startup::Ready
                                } else {
                                    Startup::Welcome
                                };
                            }
                        }
                        Err(error) if update => {
                            self.shared.notices.push(Notice::error(format!(
                                "Could not open the game data: {error}"
                            )));
                        }
                        Err(error) => {
                            self.fail(format!("Could not open the game data: {error}"));
                        }
                    },
                    Err(error) => {
                        match Sde::open(&self.sde_path) {
                            Ok(old) => self.shared.sde = Some(old),
                            Err(reopen) => {
                                self.shared.notices.push(Notice::error(format!(
                                    "Could not open the game data: {reopen}"
                                )));
                            }
                        }
                        self.shared.notices.push(Notice::error(format!(
                            "Could not update the game data: {error}"
                        )));
                    }
                }
            }
            Err(FetchError::Cancelled) if !update => self.startup = Startup::Cancelled,
            Err(error) if update => {
                self.shared.notices.push(Notice::error(format!(
                    "Could not update the game data: {error}"
                )));
            }
            Err(error) => self.fail(format!("Could not get the game data: {error}")),
        }
        // Let the worker run its next job only now, after the swap and the new connection are done.
        drop(answer);
    }

    /// The first-run screen shows the error, and the status line shows it as an error too.
    fn fail(&mut self, text: String) {
        self.shared.notices.push(Notice::error(text.clone()));
        self.startup = Startup::Failed(text);
    }

    fn start_first_run(&mut self) {
        self.cancel = Arc::new(AtomicBool::new(false));
        self.startup = Startup::Checking;
        self.spawn_check(true);
    }

    fn start_update(&mut self, build: u64) {
        self.update = Some((0, None));
        self.spawn_download(build, true, Arc::new(AtomicBool::new(false)));
    }

    /// Downloads, checks and installs `release` on the worker. A second request while one runs
    /// does nothing.
    fn start_version_update(&mut self, release: Release) {
        if self.versions.update.is_some() {
            return;
        }
        self.versions.update = Some(VersionUpdate {
            version: release.version,
            done: 0,
            total: 0,
        });
        let fetch = self.shared.worker.fetch();
        let (tx, ctx) = (self.events_tx.clone(), self.ctx.clone());
        let update_dir = self.shared.data_dir.join("update");
        let job: Job = Box::new(move || {
            let result = install_version(
                &**lock(&fetch),
                &release,
                &update_dir,
                &mut |done, total| {
                    notify(&tx, &ctx, Event::VersionProgress { done, total });
                },
            );
            notify(&tx, &ctx, Event::VersionFinished(result));
        });
        if !self.shared.worker.run(job) {
            // The worker's thread is gone, so no event will come to clear the flag.
            self.versions.update = None;
        }
    }

    fn version_progress(&mut self, done: u64, total: u64) {
        if let Some(running) = self.versions.update.as_mut() {
            running.done = done;
            running.total = total;
        }
    }

    /// Takes the install's answer: the success offers a restart, and a failure says why.
    fn version_finished(&mut self, result: Result<(), String>) {
        let Some(running) = self.versions.update.take() else {
            return;
        };
        match result {
            Ok(()) => self.shared.notices.push(
                Notice::info(format!(
                    "Version {} is installed. Restart to use it.",
                    running.version
                ))
                .with_action(Action::RestartForUpdate),
            ),
            Err(text) => self.shared.notices.push(Notice::error(format!(
                "Could not update to {}: {text}",
                running.version
            ))),
        }
    }

    /// Reads the saved character data and jEve's profile on the worker.
    fn spawn_session_load(&self) {
        let eve = self.shared.session.eve();
        let (tx, ctx) = (self.events_tx.clone(), self.ctx.clone());
        let data_dir = self.shared.data_dir.clone();
        let job: Job = Box::new(move || {
            let loaded = session::load(&**session::lock_eve(&eve), &data_dir);
            notify(&tx, &ctx, Event::Loaded(loaded));
        });
        self.shared.worker.run(job);
    }

    /// Reads the saved industry data on the worker. Refreshes wait for it.
    fn spawn_industry_load(&self) {
        let (tx, ctx) = (self.events_tx.clone(), self.ctx.clone());
        let dir = self.shared.data_dir.join("esi");
        let job: Job = Box::new(move || {
            let loaded = esi_industry::load_industry(&dir).map_err(|error| error.to_string());
            notify(&tx, &ctx, Event::IndustryLoaded(loaded));
        });
        self.shared.worker.run(job);
    }

    /// Asks for every login character and The Forge prices again when the keep-refreshing setting
    /// is on, the session has loaded, and the market's 15-minute gap since the last ask has run
    /// out. The ask is not the player's, so a price answer that is too soon stays quiet. While the
    /// choice is off nothing is due and the old time is dropped, so a choice turned back on asks
    /// on the next frame instead of waiting out the gap it had left.
    fn refresh_when_due(&mut self) {
        if !self.shared.refresh_while_open {
            self.refresh_at = None;
            return;
        }
        if !self.shared.session.loaded() {
            return;
        }
        let now = (self.shared.clock)();
        if now < self.refresh_at.unwrap_or(now) {
            return;
        }
        // An overflowing sum leaves `None`, which is due again next frame.
        self.refresh_at = now.checked_add(MIN_GAP_SECS);
        characters::refresh_all(&mut self.shared, &self.ctx, false);
    }

    /// Starts a refresh of the industry kinds that are due, while a plan is shown on the Build
    /// page. One refresh per kind at a time; nothing is requested before the saved data is read.
    fn refresh_industry_when_due(&mut self) {
        if !self.industry_loaded
            || !matches!(self.page, Page::Build)
            || self.build_page.selected.is_none()
        {
            return;
        }
        let now = (self.shared.clock)();
        for kind in [IndustryKind::Systems, IndustryKind::Prices] {
            let timing = *self.industry_timing.get_mut(kind);
            if timing.busy || now < timing.next {
                continue;
            }
            let expiry = match kind {
                IndustryKind::Systems => self
                    .shared
                    .industry
                    .systems
                    .as_ref()
                    .map(|fetched| fetched.next_refresh(INDUSTRY_AGE_SECS)),
                IndustryKind::Prices => self
                    .shared
                    .industry
                    .prices
                    .as_ref()
                    .map(|fetched| fetched.next_refresh(INDUSTRY_AGE_SECS)),
            };
            let due = match expiry {
                None | Some(Err(_)) => true,
                Some(Ok(at)) => at <= now,
            };
            if due {
                self.spawn_industry_refresh(kind, now);
            }
        }
    }

    /// One job for one kind of industry data.
    fn spawn_industry_refresh(&mut self, kind: IndustryKind, now: i64) {
        self.industry_timing.get_mut(kind).busy = true;
        let eve = self.shared.session.eve();
        let mut data = self.shared.industry.clone();
        let (tx, ctx) = (self.events_tx.clone(), self.ctx.clone());
        let dir = self.shared.data_dir.join("esi");
        let job: Job = Box::new(move || {
            // Read before the refresh saves over the file, so a corrupt file can be reported.
            let unreadable = esi_industry::load_industry(&dir).is_err();
            let result = session::lock_eve(&eve).refresh_industry(&mut data, kind, now);
            notify(
                &tx,
                &ctx,
                Event::Industry {
                    kind,
                    data,
                    result,
                    unreadable,
                },
            );
        });
        self.shared.worker.run(job);
    }

    fn industry_loaded(&mut self, result: Result<IndustryData, String>) {
        self.industry_loaded = true;
        match result {
            Ok(data) => self.shared.industry = data,
            Err(error) => self.shared.notices.push(Notice::error(format!(
                "Could not read the saved industry data: {error}"
            ))),
        }
    }

    fn industry_refreshed(
        &mut self,
        kind: IndustryKind,
        data: &IndustryData,
        result: Result<Refreshed, EsiError>,
        unreadable: bool,
    ) {
        let now = (self.shared.clock)();
        let timing = self.industry_timing.get_mut(kind);
        timing.busy = false;
        match result {
            Ok(Refreshed::Fetched) => {
                match kind {
                    IndustryKind::Systems => self.shared.industry.systems.clone_from(&data.systems),
                    IndustryKind::Prices => self.shared.industry.prices.clone_from(&data.prices),
                }
                if unreadable {
                    self.shared.notices.push(Notice::error(
                        "The saved industry data could not be read and was replaced with fresh data.",
                    ));
                }
                // Cannot saturate: `now` is a Unix time in seconds, and adding 60 cannot reach i64::MAX.
                timing.next = now.saturating_add(INDUSTRY_RETRY_SECS);
            }
            // Never ask again before the retry interval, even when the answer says `now`: a
            // request answered with `now` would otherwise be asked again on every frame.
            Ok(Refreshed::NotYet { until }) => {
                // Cannot saturate: `now` is a Unix time in seconds, and adding 60 cannot reach i64::MAX.
                timing.next = until.max(now.saturating_add(INDUSTRY_RETRY_SECS));
            }
            Err(EsiError::RateLimited {
                retry_after_seconds,
            }) => {
                self.shared.notices.push(Notice::error(format!(
                    "EVE industry data paused for {retry_after_seconds} s (ESI rate limit)."
                )));
                // Cannot saturate: `now` is a Unix time in seconds, and adding 300 cannot reach i64::MAX.
                timing.next = now.saturating_add(INDUSTRY_ERROR_RETRY_SECS);
            }
            Err(error) => {
                self.shared.notices.push(Notice::error(format!(
                    "Could not get EVE industry data: {error}"
                )));
                // Cannot saturate: `now` is a Unix time in seconds, and adding 300 cannot reach i64::MAX.
                timing.next = now.saturating_add(INDUSTRY_ERROR_RETRY_SECS);
            }
        }
    }

    /// Asks GitHub in the background whether a newer release exists. A player's request while a
    /// check runs starts nothing and makes that check answer as a manual one.
    pub fn check_for_new_version(&mut self, manual: bool) {
        if self.version_check.running {
            if manual {
                self.version_check.answer = true;
            }
            return;
        }
        self.version_check.running = true;
        let fetch = self.shared.worker.fetch();
        let (tx, ctx) = (self.events_tx.clone(), self.ctx.clone());
        let job: Job = Box::new(move || {
            let result = Version::parse(settings_window::VERSION)
                .and_then(|running| github::check(&**lock(&fetch), running));
            notify(&tx, &ctx, Event::NewVersion { manual, result });
        });
        if !self.shared.worker.run(job) {
            // The worker's thread is gone, so no event will come to clear the flag.
            self.version_check.running = false;
        }
    }

    /// Asks at start unless the saved `new_version_check` setting is `"0"`, and starts the clock
    /// for the checks of an app left open.
    pub fn check_for_new_version_at_start(&mut self) {
        // A sum past the end of time leaves no later check.
        self.version_check_at = (self.shared.clock)().checked_add(VERSION_CHECK_SECS);
        if self.start_check_on() {
            self.check_for_new_version(false);
        }
    }

    /// Whether the player leaves the start check on. A failed read counts as on: a player who
    /// never chose sees the news, and one who turned it off does not.
    fn start_check_on(&mut self) -> bool {
        self.shared
            .store
            .setting("new_version_check")
            .map(|value| value.as_deref() != Some("0"))
            .unwrap_or(true)
    }

    /// Checks again each time six hours have passed, while the start check is on.
    fn check_version_when_due(&mut self) {
        let Some(at) = self.version_check_at else {
            return;
        };
        let now = (self.shared.clock)();
        // A clock set far back makes the check due at once.
        let left = at
            .checked_sub(now)
            .filter(|left| (1..=VERSION_CHECK_SECS).contains(left));
        if let Some(left) = left {
            let seconds = u64::try_from(left).unwrap_or(1);
            self.ctx.request_repaint_after(Duration::from_secs(seconds));
            return;
        }
        self.version_check_at = now.checked_add(VERSION_CHECK_SECS);
        if !self.version_check.running && self.start_check_on() {
            self.check_for_new_version(false);
            self.version_check.repeat = self.version_check.running;
        }
    }

    /// Turns on the daily sales history download with the given client. The next frame plans the
    /// first run and asks for its first day.
    pub fn import_sales_history_at_start(
        &mut self,
        bytes: Arc<dyn mop_market::fuzzwork::BytesHttp + Send + Sync>,
    ) {
        markets::history_import::enable(&mut self.shared, &self.ctx, bytes);
    }

    /// Takes a finished check. The player's own request always answers; the automatic one speaks
    /// only of news it has not already shown, and never of a version that failed to start here.
    fn new_version(&mut self, manual: bool, result: Result<Check, UpdateError>) {
        let manual = manual || self.version_check.answer;
        let repeat = self.version_check.repeat && !manual;
        self.version_check = VersionCheck::default();
        match result {
            Ok(Check::Newer(release)) => {
                let already = self
                    .new_release
                    .as_ref()
                    .is_some_and(|found| found.version == release.version);
                let failed = pending::read_failed(&update_folder(&self.shared.data_dir))
                    == Some(release.version);
                if manual || !(already || failed) {
                    let mut text = format!(
                        "Version {} is out (you have {}).",
                        release.version,
                        settings_window::VERSION
                    );
                    if failed {
                        text.push_str(" It did not start last time.");
                    }
                    self.shared
                        .notices
                        .push(Notice::info(text).with_action(Action::WhatsNew));
                }
                if !repeat && !failed {
                    self.versions.whats_new_due = Some(release.version);
                }
                self.new_release = Some(release);
            }
            Ok(Check::UpToDate { .. } | Check::NoRelease) => {
                if manual {
                    self.shared.notices.push(Notice::info(format!(
                        "You have the newest version, {}.",
                        settings_window::VERSION
                    )));
                }
            }
            Err(error) => {
                if manual {
                    self.shared.notices.push(Notice::error(format!(
                        "Could not check for a new version: {error}"
                    )));
                }
            }
        }
    }

    fn spawn_check(&self, first_run: bool) {
        let fetch = self.shared.worker.fetch();
        let (tx, ctx) = (self.events_tx.clone(), self.ctx.clone());
        let job: Job = Box::new(move || {
            let result = latest_build(&**lock(&fetch));
            notify(&tx, &ctx, Event::Checked { first_run, result });
        });
        self.shared.worker.run(job);
    }

    /// Downloads and imports `build`. The progress reports go to the UI; `cancel` stops the
    /// download when it is set.
    fn spawn_download(&self, build: u64, update: bool, cancel: Arc<AtomicBool>) {
        let fetch = self.shared.worker.fetch();
        let (tx, ctx) = (self.events_tx.clone(), self.ctx.clone());
        let (work, db) = (self.cache_dir.clone(), self.sde_path.clone());
        let job: Job = Box::new(move || {
            let result = {
                let guard = lock(&fetch);
                let mut progress = |done: u64, total: Option<u64>| {
                    notify(
                        &tx,
                        &ctx,
                        Event::Progress {
                            update,
                            done,
                            total,
                        },
                    );
                    if cancel.load(Ordering::Relaxed) {
                        ControlFlow::Break(())
                    } else {
                        ControlFlow::Continue(())
                    }
                };
                if update {
                    download_and_prepare(&**guard, build, &work, &db, &mut progress)
                } else {
                    download_and_import(&**guard, build, &work, &db, &mut progress)
                }
            };
            let (answer, wait) = if update && result.is_ok() {
                let (answer, wait) = mpsc::channel();
                (Some(answer), Some(wait))
            } else {
                (None, None)
            };
            notify(
                &tx,
                &ctx,
                Event::Finished {
                    update,
                    build,
                    result,
                    answer,
                },
            );
            if let Some(wait) = wait {
                match wait.recv_timeout(SWAP_WAIT) {
                    Ok(())
                    | Err(mpsc::RecvTimeoutError::Timeout)
                    | Err(mpsc::RecvTimeoutError::Disconnected) => {}
                }
            }
        });
        self.shared.worker.run(job);
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        if ctx.input(|input| input.viewport().visible()) != Some(false) {
            return;
        }
        self.remember_window_if_closing(ctx);
        if self.shared.refresh_while_open {
            self.background();
        } else {
            self.install_ready_update();
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }

    fn on_exit(&mut self) {
        self.net_worth_recorder.finish();
        if self.close_handled {
            return;
        }
        let ctx = self.ctx.clone();
        self.save_window_now(&ctx);
        if self.clear_update_note != NoteClear::Done {
            self.clear_note_after_first_frame();
        }
        self.update_lock = None;
        self.close_handled = true;
        if let Some(steps) = self.end_steps.take() {
            steps();
        }
    }
}

/// Whether this frame's input asks to quit: Cmd+Q on the Mac, Ctrl+Q elsewhere, and Ctrl+W on
/// Linux too. egui closes the window on the Q shortcut by itself, which would only hide the app on
/// the Mac, so the key is taken here first.
fn quit_shortcut(linux: bool, input: &mut InputState) -> bool {
    input.consume_key(Modifiers::COMMAND, Key::Q)
        || (linux && input.consume_key(Modifiers::CTRL, Key::W))
}

/// The interface size `steps` places from `size` in [`InterfaceSize::ALL`], or `None` past either
/// end.
pub(crate) fn stepped_size(size: InterfaceSize, steps: isize) -> Option<InterfaceSize> {
    let index = InterfaceSize::ALL.iter().position(|&each| each == size)?;
    let index = index.checked_add_signed(steps)?;
    InterfaceSize::ALL.get(index).copied()
}

/// The notice for saved data that an earlier test build left behind and that was set aside.
fn fresh_start_notice(started_fresh: Option<&PathBuf>) -> Vec<Notice> {
    started_fresh
        .map(|old| {
            Notice::info(format!(
                "Your saved data came from an earlier test build and was set aside as {}. Starting fresh.",
                old.display()
            ))
        })
        .into_iter()
        .collect()
}

/// Sends a job's result to the UI and wakes the UI up to read it.
fn notify(tx: &Sender<Event>, ctx: &Context, event: Event) {
    // The receiver is gone only when the app is closing, and then nobody needs the event.
    drop(tx.send(event));
    ctx.request_repaint();
}

/// The release update's work: find this system's target and key, then download, check and
/// install `release` into `update_dir`. Errors are the text the notice shows.
fn install_version(
    fetch: &dyn Fetch,
    release: &Release,
    update_dir: &Path,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<(), String> {
    if Platform::current().is_none() {
        return Err("there is no build of the app for this system".to_owned());
    }
    let target = Target::running().map_err(|error| error.to_string())?;
    let public_key = verify::release_key().map_err(|error| error.to_string())?;
    install_over(fetch, release, &target, public_key, update_dir, progress)
}

/// [`install_version`] for a given copy of the app and key, so tests choose them. The file
/// downloaded is the one that matches the copy: a plain Linux program and an AppImage differ.
fn install_over(
    fetch: &dyn Fetch,
    release: &Release,
    target: &Target,
    public_key: &str,
    update_dir: &Path,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<(), String> {
    let running = Version::parse(settings_window::VERSION).map_err(|error| error.to_string())?;
    let here = flow::Here {
        running,
        platform: target.platform(),
        target,
        public_key,
    };
    flow::install_release(fetch, release, &here, update_dir, progress)
        .map_err(|error| error.to_string())
}

/// The theme the run starts with: applied to the context, along with the zoom the saved interface
/// size asks for and the keyboard zoom turned off.
fn start_style(ctx: &Context, percent: u16) -> Style {
    let style = Style::eve_dense();
    style.apply(ctx);
    ctx.options_mut(|options| {
        options.zoom_with_keyboard = false;
        // A field is left when the mouse goes down elsewhere, not when it comes up: the click may
        // open another page, and what was typed must be saved before that.
        options.input_options.surrender_focus_on = egui::SurrenderFocusOn::Presses;
    });
    ctx.set_zoom_factor(f32::from(percent) / 100.0);
    style
}

/// The game data, or `None` when none has been imported yet.
fn open_sde(path: &Path) -> Result<Option<Sde>, SdeError> {
    match Sde::open(path) {
        Ok(sde) => Ok(Some(sde)),
        Err(SdeError::NotImported) => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::sync::Condvar;
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

    use egui::{RawInput, ViewportEvent, ViewportId, ViewportInfo};
    use egui_kittest::kittest::Queryable;
    use mop_esi::http::HttpResponse;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError};
    use rusqlite::{Connection, params};
    use tempfile::TempDir;

    use super::*;
    use crate::session::NoEve;

    const NOW: i64 = 1_000_000;

    /// Nothing is fetched in these tests.
    struct NoNetwork;

    impl Fetch for NoNetwork {
        fn get_text(&self, _url: &str) -> Result<String, FetchError> {
            Err(FetchError::Http { status: 503 })
        }

        fn download(
            &self,
            _url: &str,
            _dest: &mut dyn Write,
            _progress: &mut dyn FnMut(u64, Option<u64>) -> ControlFlow<()>,
        ) -> Result<u64, FetchError> {
            Err(FetchError::Http { status: 503 })
        }
    }

    /// A market that never answers: no price is read in these tests.
    struct NoHttp;

    impl BytesHttp for NoHttp {
        fn get_bytes(
            &self,
            _url: &str,
            _if_none_match: Option<&str>,
        ) -> Result<BytesResponse, MarketError> {
            Err(MarketError::Network("not in these tests".to_owned()))
        }
    }

    /// A market that stops inside a price download until its gate is opened.
    struct GatedHttp {
        gate: Arc<Gate>,
    }

    impl BytesHttp for GatedHttp {
        fn get_bytes(
            &self,
            _url: &str,
            _if_none_match: Option<&str>,
        ) -> Result<BytesResponse, MarketError> {
            self.gate.enter();
            Err(MarketError::Network("the gate opened".to_owned()))
        }
    }

    /// The PLEX market that never answers either.
    struct NoPlex;

    impl Http for NoPlex {
        fn send(&self, _request: &mop_esi::http::HttpRequest) -> Result<HttpResponse, EsiError> {
            Err(EsiError::Network("not in these tests".to_owned()))
        }
    }

    fn shared(dir: &TempDir) -> Shared {
        let store = Store::open(&dir.path().join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        Shared {
            sde: None,
            store,
            worker: Worker::spawn(Context::default(), Box::new(NoNetwork)),
            market: Arc::new(build::prices::Prices::new(Box::new(NoHttp))),
            plex_http: Arc::new(NoPlex),
            copy_notices: Arc::new(Mutex::new(Vec::new())),
            style: Style::eve_dense(),
            density: Density::Normal,
            rail_icons_only: false,
            refresh_while_open: false,
            data_dir: dir.path().to_path_buf(),
            config_dir: dir.path().to_path_buf(),
            notices: Vec::new(),
            clock: Box::new(|| NOW),
            session: Session::new(Box::new(NoEve)),
            selection: Selection::default(),
            industry: IndustryData::default(),
            claims: ClaimsState::default(),
        }
    }

    fn config(data: PathBuf, cache: PathBuf) -> AppConfig {
        AppConfig {
            data_dir: data,
            cache_dir: cache,
            fetch: Box::new(NoNetwork),
            clock: Box::new(|| NOW),
            eve: Box::new(NoEve),
            market: Box::new(NoHttp),
        }
    }

    /// What a fake GitHub answers a version check with.
    #[derive(Clone)]
    enum GithubAnswer {
        Text(&'static str),
        Http(u16),
    }

    /// A fake GitHub that records every address asked. Anything but the release answer is a 503,
    /// which is what the first-run game data check gets.
    #[derive(Clone)]
    struct FakeGithub {
        inner: Arc<FakeGithubInner>,
    }

    struct FakeGithubInner {
        answer: GithubAnswer,
        asked: Mutex<Vec<String>>,
        gate: Option<Arc<Gate>>,
    }

    impl FakeGithub {
        fn new(answer: GithubAnswer) -> Self {
            Self {
                inner: Arc::new(FakeGithubInner {
                    answer,
                    asked: Mutex::new(Vec::new()),
                    gate: None,
                }),
            }
        }

        /// A fake that stops inside the version check until [`Gate::open`] is called.
        fn gated(answer: GithubAnswer) -> (Self, Arc<Gate>) {
            let gate = Arc::new(Gate::default());
            let fake = Self {
                inner: Arc::new(FakeGithubInner {
                    answer,
                    asked: Mutex::new(Vec::new()),
                    gate: Some(Arc::clone(&gate)),
                }),
            };
            (fake, gate)
        }

        /// How many times the version check itself was asked.
        fn version_asks(&self) -> usize {
            self.inner
                .asked
                .lock()
                .expect("the asks lock")
                .iter()
                .filter(|url| *url == github::LATEST_URL)
                .count()
        }
    }

    impl Fetch for FakeGithub {
        fn get_text(&self, url: &str) -> Result<String, FetchError> {
            self.inner
                .asked
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(url.to_owned());
            if url != github::LATEST_URL {
                return Err(FetchError::Http { status: 503 });
            }
            if let Some(gate) = &self.inner.gate {
                gate.enter();
            }
            match self.inner.answer {
                GithubAnswer::Text(text) => Ok(text.to_owned()),
                GithubAnswer::Http(status) => Err(FetchError::Http { status }),
            }
        }

        fn download(
            &self,
            _url: &str,
            _dest: &mut dyn Write,
            _progress: &mut dyn FnMut(u64, Option<u64>) -> ControlFlow<()>,
        ) -> Result<u64, FetchError> {
            Err(FetchError::Http { status: 503 })
        }
    }

    /// Stops a fake fetch inside a version check until it is opened.
    #[derive(Default)]
    struct Gate {
        /// Whether the check has reached the gate, and whether the gate has been opened.
        state: Mutex<(bool, bool)>,
        ready: Condvar,
    }

    impl Gate {
        fn enter(&self) {
            let mut state = self.state.lock().expect("the gate lock");
            state.0 = true;
            self.ready.notify_all();
            while !state.1 {
                state = self.ready.wait(state).expect("the gate wait");
            }
        }

        fn wait_entered(&self) {
            let mut state = self.state.lock().expect("the gate lock");
            while !state.0 {
                state = self.ready.wait(state).expect("the gate wait");
            }
        }

        fn open(&self) {
            let mut state = self.state.lock().expect("the gate lock");
            state.1 = true;
            self.ready.notify_all();
        }
    }

    /// Draws one frame of `app`.
    fn run_frame(ctx: &Context, app: &mut App) {
        run_frame_output(ctx, app).drop_without_applying_deltas();
    }

    /// Draws one frame of `app`, returning what it asked the backend to do.
    fn run_frame_output(ctx: &Context, app: &mut App) -> egui::FullOutput {
        let raw = RawInput::default();
        ctx.run_ui(raw, |ui| app.show(ui))
    }

    /// Whether the frame asked for the window to close.
    fn asked_to_close(output: &egui::FullOutput) -> bool {
        output
            .viewport_output
            .values()
            .any(|viewport| viewport.commands.contains(&ViewportCommand::Close))
    }

    /// Whether the frame asked the toolkit to cancel a close request.
    fn asked_to_cancel(output: &egui::FullOutput) -> bool {
        output
            .viewport_output
            .values()
            .any(|viewport| viewport.commands.contains(&ViewportCommand::CancelClose))
    }

    /// An app on `dir` whose worker asks `fake`, with the start-up jobs already answered and the
    /// notice list cleared. The first-run game data check fails on this fake, which is harmless.
    fn app_with_fake(dir: &TempDir, fake: &FakeGithub) -> (Context, App) {
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(&data).expect("the data folder");
        let ctx = Context::default();
        let mut config = config(data, cache);
        config.fetch = Box::new(fake.clone());
        let mut app = App::new(&ctx, config).expect("the app starts");
        while matches!(app.startup, Startup::Checking) {
            run_frame(&ctx, &mut app);
        }
        app.shared.notices.clear();
        app.startup = Startup::Ready;
        (ctx, app)
    }

    /// An app whose session load has arrived, with its start-up events drained.
    fn loaded_app(dir: &TempDir) -> (Context, App) {
        let fake = FakeGithub::new(GithubAnswer::Text(SAME));
        let (ctx, mut app) = app_with_fake(dir, &fake);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !app.shared.session.loaded() {
            assert!(Instant::now() < deadline, "the session loads in time");
            run_frame(&ctx, &mut app);
            std::thread::sleep(Duration::from_millis(1));
        }
        for _ in 0..4 {
            run_frame(&ctx, &mut app);
        }
        (ctx, app)
    }

    /// Runs frames until the running version check has been answered.
    fn run_until_answered(ctx: &Context, app: &mut App) {
        assert!(app.version_check.running, "a check is running");
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.version_check.running {
            assert!(
                Instant::now() < deadline,
                "the version check answers in time"
            );
            run_frame(ctx, app);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    const NEWER: &str = r#"{"tag_name":"v0.2.0","body":null,"assets":[]}"#;
    const SAME: &str = concat!(
        r#"{"tag_name":"v"#,
        env!("CARGO_PKG_VERSION"),
        r#"","body":null,"assets":[]}"#
    );

    /// The name sent to EVE's servers takes its version from the core crate.
    #[test]
    fn eve_servers_are_told_this_apps_version() {
        let told = concat!("eve-means-of-profit/", env!("CARGO_PKG_VERSION"), " ");
        assert!(mop_core::user_agent::USER_AGENT.starts_with(told));
    }

    #[test]
    fn a_newer_release_is_announced_once_and_a_manual_check_answers_again() {
        let dir = TempDir::new().expect("a temp folder");
        let fake = FakeGithub::new(GithubAnswer::Text(NEWER));
        let (ctx, mut app) = app_with_fake(&dir, &fake);
        let notice =
            Notice::info("Version 0.2.0 is out (you have 0.1.2).").with_action(Action::WhatsNew);

        app.check_for_new_version(false);
        run_until_answered(&ctx, &mut app);
        assert_eq!(app.shared.notices, vec![notice.clone()]);
        assert_eq!(
            app.new_release.as_ref().map(|release| release.version),
            Some(Version::parse("0.2.0").expect("the version parses"))
        );

        app.check_for_new_version(false);
        run_until_answered(&ctx, &mut app);
        assert_eq!(
            app.shared.notices,
            vec![notice.clone()],
            "the same news is not shown twice"
        );

        app.check_for_new_version(true);
        run_until_answered(&ctx, &mut app);
        assert_eq!(
            app.shared.notices,
            vec![notice],
            "the repeated answer is one message"
        );
        assert_eq!(
            app.shared.notices[0].times(),
            2,
            "the player's own check always answers"
        );
        assert_eq!(fake.version_asks(), 3);
    }

    #[test]
    fn an_up_to_date_manual_check_answers_and_an_automatic_one_stays_quiet() {
        let manual_dir = TempDir::new().expect("a temp folder");
        let manual_fake = FakeGithub::new(GithubAnswer::Text(SAME));
        let (ctx, mut app) = app_with_fake(&manual_dir, &manual_fake);
        app.check_for_new_version(true);
        run_until_answered(&ctx, &mut app);
        assert_eq!(
            app.shared.notices,
            vec![Notice::info("You have the newest version, 0.1.2.")]
        );

        let auto_dir = TempDir::new().expect("a temp folder");
        let auto_fake = FakeGithub::new(GithubAnswer::Text(SAME));
        let (ctx, mut app) = app_with_fake(&auto_dir, &auto_fake);
        app.check_for_new_version(false);
        run_until_answered(&ctx, &mut app);
        assert!(app.shared.notices.is_empty(), "nothing new to say");
    }

    #[test]
    fn a_manual_request_during_a_check_answers_once_and_asks_nothing_more() {
        let dir = TempDir::new().expect("a temp folder");
        let (fake, gate) = FakeGithub::gated(GithubAnswer::Text(SAME));
        let (ctx, mut app) = app_with_fake(&dir, &fake);

        app.check_for_new_version(false);
        gate.wait_entered();
        app.check_for_new_version(true);
        assert!(app.version_check.running, "the running check keeps running");
        assert!(
            app.version_check.answer,
            "the running check will answer the request"
        );
        assert_eq!(fake.version_asks(), 1, "the request starts no second fetch");

        gate.open();
        run_until_answered(&ctx, &mut app);
        assert_eq!(
            app.shared.notices,
            vec![Notice::info("You have the newest version, 0.1.2.")]
        );
        assert_eq!(fake.version_asks(), 1, "one check, one fetch");
    }

    #[test]
    fn a_failed_manual_check_is_an_error_and_an_automatic_one_is_quiet() {
        let manual_dir = TempDir::new().expect("a temp folder");
        let manual_fake = FakeGithub::new(GithubAnswer::Http(503));
        let (ctx, mut app) = app_with_fake(&manual_dir, &manual_fake);
        app.check_for_new_version(true);
        run_until_answered(&ctx, &mut app);
        assert_eq!(
            app.shared.notices,
            vec![Notice::error(
                "Could not check for a new version: could not reach GitHub: the server answered with status 503"
            )]
        );

        let auto_dir = TempDir::new().expect("a temp folder");
        let auto_fake = FakeGithub::new(GithubAnswer::Http(503));
        let (ctx, mut app) = app_with_fake(&auto_dir, &auto_fake);
        app.check_for_new_version(false);
        run_until_answered(&ctx, &mut app);
        assert!(
            app.shared.notices.is_empty(),
            "a start-up check that fails says nothing"
        );
    }

    #[test]
    fn a_saved_off_setting_stops_the_start_up_check() {
        let off_dir = TempDir::new().expect("a temp folder");
        let off_fake = FakeGithub::new(GithubAnswer::Text(SAME));
        let (_ctx, mut app) = app_with_fake(&off_dir, &off_fake);
        app.shared
            .store
            .set_setting("new_version_check", "0")
            .expect("the setting saves");
        app.check_for_new_version_at_start();
        assert!(
            !app.version_check.running,
            "the setting turns the check off"
        );
        assert_eq!(off_fake.version_asks(), 0, "nothing is asked");

        let on_dir = TempDir::new().expect("a temp folder");
        let on_fake = FakeGithub::new(GithubAnswer::Text(SAME));
        let (ctx, mut app) = app_with_fake(&on_dir, &on_fake);
        app.check_for_new_version_at_start();
        run_until_answered(&ctx, &mut app);
        assert_eq!(on_fake.version_asks(), 1, "no setting means on");
    }

    #[test]
    fn a_player_request_is_taken_out_of_the_context_on_the_next_frame() {
        let dir = TempDir::new().expect("a temp folder");
        let fake = FakeGithub::new(GithubAnswer::Text(NEWER));
        let (ctx, mut app) = app_with_fake(&dir, &fake);

        request_new_version_check(&ctx);
        run_frame(&ctx, &mut app);
        run_until_answered(&ctx, &mut app);

        assert_eq!(
            app.shared.notices,
            vec![
                Notice::info("Version 0.2.0 is out (you have 0.1.2).")
                    .with_action(Action::WhatsNew)
            ]
        );
        assert_eq!(fake.version_asks(), 1);
        assert!(
            ctx.data(|data| data.get_temp::<bool>(new_version_check_id()))
                .is_none(),
            "the flag is used once"
        );
    }

    #[test]
    fn a_folder_restart_request_closes_the_window_and_really_quits() {
        let dir = TempDir::new().expect("a temp folder");
        let fake = FakeGithub::new(GithubAnswer::Text(SAME));
        let (ctx, mut app) = app_with_fake(&dir, &fake);

        request_folder_restart(&ctx);
        let output = run_frame_output(&ctx, &mut app);
        let closes = asked_to_close(&output);
        output.drop_without_applying_deltas();

        assert!(closes, "the window is asked to close");
        assert!(app.quitting, "the close goes through even with a hide");
        assert!(
            ctx.data(|data| data.get_temp::<bool>(folder_restart_id()))
                .is_none(),
            "the flag is used once"
        );
    }

    #[test]
    fn a_version_that_did_not_start_is_offered_only_when_asked_for() {
        let dir = TempDir::new().expect("a temp folder");
        let fake = FakeGithub::new(GithubAnswer::Text(NEWER));
        let (ctx, mut app) = app_with_fake(&dir, &fake);
        let update = update_folder(&app.shared.data_dir);
        pending::write_failed(
            &update,
            Version::parse("0.2.0").expect("the version parses"),
        )
        .expect("the failed version is saved");

        app.check_for_new_version(false);
        run_until_answered(&ctx, &mut app);
        assert!(app.shared.notices.is_empty(), "not offered again unasked");

        app.check_for_new_version(true);
        run_until_answered(&ctx, &mut app);
        assert_eq!(
            app.shared.notices,
            vec![
                Notice::info("Version 0.2.0 is out (you have 0.1.2). It did not start last time.")
                    .with_action(Action::WhatsNew)
            ]
        );
    }

    #[test]
    fn a_release_after_the_one_that_did_not_start_is_announced() {
        let dir = TempDir::new().expect("a temp folder");
        let fake = FakeGithub::new(GithubAnswer::Text(NEWER));
        let (ctx, mut app) = app_with_fake(&dir, &fake);
        let update = update_folder(&app.shared.data_dir);
        pending::write_failed(
            &update,
            Version::parse("0.1.9").expect("the version parses"),
        )
        .expect("the failed version is saved");

        app.check_for_new_version(false);
        run_until_answered(&ctx, &mut app);
        assert_eq!(
            app.shared.notices,
            vec![
                Notice::info("Version 0.2.0 is out (you have 0.1.2).")
                    .with_action(Action::WhatsNew)
            ]
        );
    }

    /// A release whose install can be exercised without a network answer.
    fn release(notes: &str) -> Release {
        Release {
            version: Version::parse("0.2.0").expect("the version parses"),
            notes: notes.to_owned(),
            assets: Vec::new(),
        }
    }

    /// Runs frames until the running release update has answered.
    fn run_until_version_update_answered(ctx: &Context, app: &mut App) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.versions.update.is_some() {
            assert!(Instant::now() < deadline, "the update answers in time");
            run_frame(ctx, app);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// A release download served from memory: the signature text and the archive.
    struct SignedArchive {
        signature: String,
        archive: Vec<u8>,
    }

    impl Fetch for SignedArchive {
        fn get_text(&self, _url: &str) -> Result<String, FetchError> {
            Ok(self.signature.clone())
        }

        fn download(
            &self,
            _url: &str,
            dest: &mut dyn Write,
            progress: &mut dyn FnMut(u64, Option<u64>) -> ControlFlow<()>,
        ) -> Result<u64, FetchError> {
            dest.write_all(&self.archive)
                .map_err(|error| FetchError::Network(error.to_string()))?;
            let got = u64::try_from(self.archive.len())
                .map_err(|error| FetchError::Network(error.to_string()))?;
            match progress(got, None) {
                ControlFlow::Break(()) => Err(FetchError::Cancelled),
                ControlFlow::Continue(()) => Ok(got),
            }
        }
    }

    /// A release's Linux archive: its one folder holding the program.
    fn linux_archive(version: &str, program: &[u8]) -> Vec<u8> {
        let gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(gzip);
        let mut header = tar::Header::new_gnu();
        header.set_size(u64::try_from(program.len()).expect("a small program"));
        header.set_mode(0o755);
        tar.append_data(
            &mut header,
            format!("eve-means-of-profit-{version}-linux-x86_64/eve-means-of-profit"),
            program,
        )
        .expect("the program is packed");
        tar.into_inner()
            .expect("the archive ends")
            .finish()
            .expect("the archive is compressed")
    }

    #[test]
    fn a_plain_linux_copy_updates_itself_from_the_archive_and_restarts_into_it() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().to_path_buf();
        let apps = data.join("apps");
        fs::create_dir_all(&apps).expect("the apps folder");
        let program = apps.join("eve-means-of-profit");
        fs::write(&program, b"old").expect("the running program");

        let name = "eve-means-of-profit-0.2.0-linux-x86_64.tar.gz";
        let archive = linux_archive("0.2.0", b"new program");
        let keys = minisign::KeyPair::generate_unencrypted_keypair().expect("a key pair");
        let signature = minisign::sign(
            Some(&keys.pk),
            &keys.sk,
            archive.as_slice(),
            Some(&format!("eve-means-of-profit 0.2.0 {name}")),
            None,
        )
        .expect("the archive is signed")
        .into_string();
        let mut newer = release("");
        newer.assets = [name.to_owned(), format!("{name}.minisig")]
            .into_iter()
            .map(|name| mop_update::release::Asset {
                size: u64::try_from(archive.len()).expect("a small archive"),
                url: format!("https://example.invalid/{name}"),
                name,
            })
            .collect();
        let fake = SignedArchive { signature, archive };

        install_over(
            &fake,
            &newer,
            &Target::LinuxProgram(program.clone()),
            &keys.pk.to_base64(),
            &data.join("update"),
            &mut |_done, _total| {},
        )
        .expect("the update installs");

        assert_eq!(fs::read(&program).expect("the program"), b"new program");
        assert_eq!(
            fs::read(data.join("update/previous/eve-means-of-profit")).expect("the old one"),
            b"old"
        );
        let mut written = pending::read(&data.join("update"))
            .expect("the note reads")
            .expect("a note is left");
        assert_eq!(written, {
            let mut expected = note(&program, pending::Stage::Installed, false);
            expected.from = running_version();
            expected
        });
        written.restart = true;
        pending::write(&data.join("update"), &written).expect("the restart is asked");
        assert_eq!(after_window(&data), Some(program));
    }

    #[test]
    fn a_release_without_this_copys_file_fails_the_update_without_a_note() {
        let dir = TempDir::new().expect("a temp folder");
        let fake = FakeGithub::new(GithubAnswer::Text(NEWER));
        let (ctx, mut app) = app_with_fake(&dir, &fake);

        app.start_version_update(release(""));
        run_until_version_update_answered(&ctx, &mut app);

        let reason = match Platform::current() {
            // Every `.exe` can be replaced, so on Windows the update stops at the empty release.
            Some(Platform::Windows) => {
                "the release has no file eve-means-of-profit-0.2.0-windows-x86_64.exe"
            }
            // The same on Linux, where the test program is a plain one.
            Some(Platform::LinuxAppImage | Platform::LinuxPlain) => {
                "the release has no file eve-means-of-profit-0.2.0-linux-x86_64.tar.gz"
            }
            Some(Platform::MacApp) => {
                "this copy was not started from a release file, so it cannot update itself"
            }
            None => "there is no build of the app for this system",
        };
        assert_eq!(
            app.shared.notices,
            vec![Notice::error(format!(
                "Could not update to 0.2.0: {reason}"
            ))]
        );
        assert!(
            !app.shared
                .data_dir
                .join("update")
                .join("pending.txt")
                .exists(),
            "nothing was installed"
        );
    }

    #[test]
    fn restart_for_update_rewrites_the_note_and_closes_the_window() {
        let dir = TempDir::new().expect("a temp folder");
        let fake = FakeGithub::new(GithubAnswer::Text(NEWER));
        let (ctx, mut app) = app_with_fake(&dir, &fake);
        let update_dir = app.shared.data_dir.join("update");
        let note = pending::Pending {
            from: Version::parse("0.1.0").expect("the version parses"),
            to: Version::parse("0.2.0").expect("the version parses"),
            program: PathBuf::from("/opt/eve-means-of-profit.AppImage"),
            stage: pending::Stage::Installed,
            restart: false,
        };
        pending::write(&update_dir, &note).expect("the note writes");

        app.restart_for_update();

        let rewritten = pending::read(&update_dir)
            .expect("the note reads")
            .expect("the note is there");
        assert!(rewritten.restart, "the next start is asked to restart");

        let output = run_frame_output(&ctx, &mut app);
        assert!(asked_to_close(&output), "the window is asked to close");
        output.drop_without_applying_deltas();
    }

    #[test]
    fn restart_for_update_without_a_note_says_so_and_keeps_the_window_open() {
        let dir = TempDir::new().expect("a temp folder");
        let fake = FakeGithub::new(GithubAnswer::Text(NEWER));
        let (ctx, mut app) = app_with_fake(&dir, &fake);

        app.restart_for_update();
        assert_eq!(
            app.shared.notices,
            vec![Notice::error(
                "Could not restart: the update note is missing"
            )]
        );

        let output = run_frame_output(&ctx, &mut app);
        assert!(!asked_to_close(&output), "the window stays open");
        output.drop_without_applying_deltas();
    }

    #[test]
    fn file_quit_really_closes_even_with_a_hide() {
        let dir = TempDir::new().expect("a temp folder");
        let mut harness = pages_harness(dir.path().join("data"), dir.path().join("cache"));
        let hides = Arc::new(AtomicUsize::new(0));
        let hides_in_app = Arc::clone(&hides);
        harness.state_mut().hide_on_close(move || {
            hides_in_app.fetch_add(1, Ordering::SeqCst);
            true
        });
        harness.get_by_label("File").click();
        harness.run_steps(2);
        harness.get_by_label("Quit").click();
        harness.run_steps(2);
        assert!(harness.state().quitting, "File > Quit asks to quit");
        assert_eq!(hides.load(Ordering::SeqCst), 0, "no hide yet");

        let ctx = harness.ctx.clone();
        let output = closing_frame_output(&ctx, harness.state_mut(), true);
        assert!(!asked_to_cancel(&output), "no close is cancelled");
        output.drop_without_applying_deltas();
        assert_eq!(hides.load(Ordering::SeqCst), 0, "the hide is never called");
        assert!(harness.state().close_handled, "the close goes through");
    }

    #[test]
    fn update_restart_really_closes_even_with_a_hide() {
        let dir = TempDir::new().expect("a temp folder");
        let fake = FakeGithub::new(GithubAnswer::Text(NEWER));
        let (ctx, mut app) = app_with_fake(&dir, &fake);
        let update_dir = app.shared.data_dir.join("update");
        let note = pending::Pending {
            from: Version::parse("0.1.0").expect("the version parses"),
            to: Version::parse("0.2.0").expect("the version parses"),
            program: PathBuf::from("/opt/eve-means-of-profit.AppImage"),
            stage: pending::Stage::Installed,
            restart: false,
        };
        pending::write(&update_dir, &note).expect("the note writes");
        let hides = Arc::new(AtomicUsize::new(0));
        let hides_in_app = Arc::clone(&hides);
        app.hide_on_close(move || {
            hides_in_app.fetch_add(1, Ordering::SeqCst);
            true
        });

        app.restart_for_update();
        assert!(app.quitting, "the restart asks to quit");
        assert_eq!(hides.load(Ordering::SeqCst), 0, "no hide yet");
        let output = closing_frame_output(&ctx, &mut app, true);
        assert!(!asked_to_cancel(&output), "no close is cancelled");
        output.drop_without_applying_deltas();
        assert_eq!(hides.load(Ordering::SeqCst), 0, "the hide is never called");
        assert!(app.close_handled, "the close goes through");
    }

    #[test]
    fn a_failed_update_restart_still_hides_on_close() {
        let dir = TempDir::new().expect("a temp folder");
        let fake = FakeGithub::new(GithubAnswer::Text(NEWER));
        let (ctx, mut app) = app_with_fake(&dir, &fake);
        let hides = Arc::new(AtomicUsize::new(0));
        let hides_in_app = Arc::clone(&hides);
        app.hide_on_close(move || {
            hides_in_app.fetch_add(1, Ordering::SeqCst);
            true
        });

        app.restart_for_update();
        assert!(!app.quitting, "a failed restart does not ask to quit");
        assert_eq!(
            app.shared.notices,
            vec![Notice::error(
                "Could not restart: the update note is missing"
            )]
        );
        let output = closing_frame_output(&ctx, &mut app, true);
        assert!(asked_to_cancel(&output), "the close is cancelled");
        output.drop_without_applying_deltas();
        assert_eq!(hides.load(Ordering::SeqCst), 1, "the close hides");
    }

    #[test]
    fn a_running_release_update_shows_its_progress_on_the_activity_line() {
        let dir = TempDir::new().expect("a temp folder");
        let fake = FakeGithub::new(GithubAnswer::Text(NEWER));
        let (_ctx, mut app) = app_with_fake(&dir, &fake);
        app.versions.update = Some(VersionUpdate {
            version: Version::parse("0.2.0").expect("the version parses"),
            done: 12_000_000,
            total: 46_000_000,
        });
        assert_eq!(
            app.activity().as_deref(),
            Some("Downloading version 0.2.0: 12.0 of 46.0 MB")
        );

        app.update = Some((1_000_000, None));
        assert_eq!(
            app.activity().as_deref(),
            Some("Updating game data: 1.0 MB"),
            "a game-data update shows first"
        );
    }

    #[test]
    fn a_window_geometry_parses_and_writes_back_its_text() {
        let geometry = WindowGeometry::parse("1280x800@100,50").expect("the geometry parses");
        assert_eq!(geometry.size, vec2(1280.0, 800.0));
        assert_eq!(geometry.position, Some(egui::pos2(100.0, 50.0)));

        let geometry =
            WindowGeometry::parse("1280.5x800.25@-100.5,50").expect("the geometry parses");
        assert_eq!(geometry.size, vec2(1280.5, 800.25));
        assert_eq!(geometry.position, Some(egui::pos2(-100.5, 50.0)));
        assert_eq!(geometry.text(), "1280.5x800.25@-100.5,50");

        let geometry = WindowGeometry::parse("1280x800").expect("the geometry parses");
        assert_eq!(geometry.position, None);

        for text in ["1280x800", "1280x800@100,50"] {
            assert_eq!(
                WindowGeometry::parse(text)
                    .expect("the geometry parses")
                    .text(),
                text,
                "the integral form round-trips exactly"
            );
        }

        for text in [
            "wide",
            "1280",
            "0x800",
            "NaNx800",
            "1e999x800",
            "1280x800@NaN,50",
            "1280x800@inf,50",
            "1280x800@1e999,50",
            "1280x800@100",
            "1280x800@a,b",
        ] {
            assert_eq!(WindowGeometry::parse(text), None, "{text:?} is no geometry");
        }
    }

    #[test]
    fn a_saved_window_geometry_restores_its_size_then_its_position() {
        let geometry = WindowGeometry::parse("1280x800@100,50").expect("the geometry parses");
        assert_eq!(
            restore_window(geometry),
            [
                ViewportCommand::InnerSize(vec2(1280.0, 800.0)),
                ViewportCommand::OuterPosition(egui::pos2(100.0, 50.0)),
            ]
        );

        let geometry = WindowGeometry::parse("1280x800").expect("the geometry parses");
        assert_eq!(
            restore_window(geometry),
            [ViewportCommand::InnerSize(vec2(1280.0, 800.0))]
        );
    }

    /// Stores the window geometry, as an earlier run of the app would have.
    fn set_window_geometry(data: &Path, value: &str) {
        let mut store = Store::open(&data.join(USER_DB), NOW)
            .expect("the store opens")
            .store;
        store
            .set_setting("window", value)
            .expect("the window saves");
    }

    #[test]
    fn a_new_app_reads_the_saved_window_geometry() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(&data).expect("the data folder");

        // No key at all: the window keeps the size from `main.rs`.
        let app = App::new(&Context::default(), config(data.clone(), cache.clone()))
            .expect("the app starts");
        assert_eq!(app.window_restore, None);
        drop(app);

        set_window_geometry(&data, "1280x800@100,50");
        let app = App::new(&Context::default(), config(data.clone(), cache.clone()))
            .expect("the app starts");
        assert_eq!(
            app.window_restore,
            Some(WindowGeometry {
                size: vec2(1280.0, 800.0),
                position: Some(egui::pos2(100.0, 50.0)),
            })
        );
        drop(app);

        // Malformed text is ignored, so the window opens at the size from `main.rs`.
        set_window_geometry(&data, "nonsense");
        let app = App::new(&Context::default(), config(data, cache)).expect("the app starts");
        assert_eq!(app.window_restore, None);
    }

    /// A finished move from `old` to `new` of a real database, its old copy not removed yet.
    fn moved_folders(dir: &TempDir) -> (PathBuf, PathBuf, PathBuf) {
        let config = dir.path().join("config");
        let old = dir.path().join("old");
        let new = dir.path().join("new");
        fs::create_dir_all(&old).expect("the old folder");
        drop(Store::open(&old.join("user.sqlite"), NOW).expect("a database"));
        data_folder::write_pointer(&config, &old).expect("pointer");
        let change = data_folder::FolderChange::Move {
            from: old.clone(),
            to: new.clone(),
        };
        data_folder::write_change(&config, &change).expect("pending");
        let start = data_folder::prepare_start(&config, &dir.path().join("default"));
        assert!(
            matches!(&start, data_folder::Start::Open { data_dir, .. } if *data_dir == new),
            "{start:?}"
        );
        (config, old, new)
    }

    fn change_database(database: &Path, sql: &str) {
        let connection = Connection::open(database).expect("opens");
        connection.execute_batch(sql).expect("changes");
    }

    #[test]
    fn the_old_copy_is_removed_once_the_app_has_opened_the_new_folder() {
        let dir = TempDir::new().expect("a temp folder");
        let (config_dir, old, new) = moved_folders(&dir);

        let app = open_app(
            &Context::default(),
            config(new, dir.path().join("cache")),
            &config_dir,
        )
        .expect("the app starts");

        assert!(!old.join("user.sqlite").exists());
        assert!(!data_folder::old_copy_path(&config_dir).exists());
        drop(app);
    }

    #[test]
    fn the_old_copy_stays_when_the_app_cannot_open_the_new_folder() {
        let dir = TempDir::new().expect("a temp folder");
        let (config_dir, old, new) = moved_folders(&dir);
        // The database's marker with a layout step far above this program's.
        change_database(
            &new.join("user.sqlite"),
            &format!("PRAGMA application_id = {}", 0x4D4F_5000 + 200),
        );

        let result = open_app(
            &Context::default(),
            config(new, dir.path().join("cache")),
            &config_dir,
        );

        let Err(error) = result else {
            panic!("a newer database is refused");
        };
        assert_eq!(
            error.to_string(),
            "Made by a newer version. Update the app."
        );
        assert!(old.join("user.sqlite").exists());
        assert!(data_folder::old_copy_path(&config_dir).exists());
    }

    #[test]
    fn the_old_copy_stays_when_the_app_had_to_start_a_new_database() {
        let dir = TempDir::new().expect("a temp folder");
        let (config_dir, old, new) = moved_folders(&dir);
        let database = new.join("user.sqlite");
        fs::remove_file(&database).expect("removed");
        change_database(&database, "CREATE TABLE other (id INTEGER)");

        let app = open_app(
            &Context::default(),
            config(new, dir.path().join("cache")),
            &config_dir,
        )
        .expect("the app starts");

        assert!(old.join("user.sqlite").exists());
        let kept = data_folder::old_data_notice(&old);
        assert!(
            app.shared.notices.iter().any(|notice| notice.text == kept),
            "{:?}",
            app.shared.notices
        );
    }

    /// A viewport at `(100, 50)` of `1280x800`, closing when `close` is true.
    fn closing_viewport(close: bool) -> ViewportInfo {
        let rect = egui::Rect::from_min_size(egui::pos2(100.0, 50.0), vec2(1280.0, 800.0));
        ViewportInfo {
            events: if close {
                vec![ViewportEvent::Close]
            } else {
                Vec::new()
            },
            inner_rect: Some(rect),
            outer_rect: Some(rect),
            ..Default::default()
        }
    }

    fn show_viewport(ctx: &Context, info: ViewportInfo) {
        let raw = RawInput {
            viewports: std::iter::once((ViewportId::ROOT, info)).collect(),
            ..Default::default()
        };
        ctx.run_ui(raw, |_| {}).drop_without_applying_deltas();
    }

    /// Runs one frame of `app` with `key` pressed under `modifiers`, as a real system sends it.
    fn run_frame_key(
        ctx: &Context,
        app: &mut App,
        key: Key,
        modifiers: Modifiers,
    ) -> egui::FullOutput {
        let raw = RawInput {
            events: vec![
                egui::Event::ModifiersChanged(modifiers),
                egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                },
                egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: false,
                    repeat: false,
                    modifiers,
                },
                egui::Event::ModifiersChanged(Modifiers::NONE),
            ],
            ..Default::default()
        };
        ctx.run_ui(raw, |ui| app.show(ui))
    }

    /// The modifiers a Mac sends for Cmd.
    fn mac_cmd() -> Modifiers {
        Modifiers {
            mac_cmd: true,
            command: true,
            ..Modifiers::NONE
        }
    }

    /// The modifiers Windows and Linux send for Ctrl.
    fn ctrl() -> Modifiers {
        Modifiers {
            ctrl: true,
            command: true,
            ..Modifiers::NONE
        }
    }

    /// Runs one frame where the viewport requests a close, or does not, and takes the close step.
    fn closing_frame_output(ctx: &Context, app: &mut App, close: bool) -> egui::FullOutput {
        let raw = RawInput {
            viewports: std::iter::once((ViewportId::ROOT, closing_viewport(close))).collect(),
            ..Default::default()
        };
        ctx.run_ui(raw, |ui| app.remember_window_if_closing(ui.ctx()))
    }

    fn hidden_viewport() -> ViewportInfo {
        ViewportInfo {
            minimized: Some(true),
            ..Default::default()
        }
    }

    fn visible_viewport() -> ViewportInfo {
        ViewportInfo {
            minimized: Some(false),
            occluded: Some(false),
            ..Default::default()
        }
    }

    /// Runs `eframe::App::logic` for one frame with the given viewport state.
    fn logic_output(ctx: &Context, app: &mut App, info: ViewportInfo) -> egui::LogicOutput {
        let raw = RawInput {
            viewports: std::iter::once((ViewportId::ROOT, info)).collect(),
            ..Default::default()
        };
        let mut frame = eframe::Frame::_new_kittest();
        ctx.run_logic(&raw, |ctx| {
            eframe::App::logic(app, ctx, &mut frame);
        })
    }

    #[test]
    fn a_close_request_saves_the_window_size_and_position() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(&data).expect("the data folder");
        let ctx = Context::default();
        let mut app = App::new(&ctx, config(data, cache)).expect("the app starts");

        show_viewport(&ctx, closing_viewport(true));
        app.remember_window_if_closing(&ctx);

        assert_eq!(
            app.shared
                .store
                .setting("window")
                .expect("the setting reads")
                .as_deref(),
            Some("1280x800@100,50")
        );
    }

    #[test]
    fn mac_cmd_w_asks_to_close_the_window() {
        let dir = TempDir::new().expect("a temp folder");
        let fake = FakeGithub::new(GithubAnswer::Text(SAME));
        let (ctx, mut app) = app_with_fake(&dir, &fake);

        let output = run_frame_key(&ctx, &mut app, Key::W, mac_cmd());
        assert!(
            asked_to_close(&output),
            "Cmd+W asks the window to close on the Mac"
        );
        output.drop_without_applying_deltas();
    }

    #[test]
    fn the_q_shortcut_quits_everywhere_and_ctrl_w_only_on_linux() {
        let linux = cfg!(target_os = "linux");
        for (key, modifiers, quits) in [
            (Key::Q, mac_cmd(), true),
            (Key::Q, ctrl(), true),
            (Key::W, ctrl(), linux),
        ] {
            let dir = TempDir::new().expect("a temp folder");
            let fake = FakeGithub::new(GithubAnswer::Text(SAME));
            let (ctx, mut app) = app_with_fake(&dir, &fake);

            let output = run_frame_key(&ctx, &mut app, key, modifiers);
            let closes = asked_to_close(&output);
            output.drop_without_applying_deltas();
            assert_eq!(closes, quits, "{modifiers:?} {key:?} closes the window");
            assert_eq!(app.quitting, quits, "{modifiers:?} {key:?} really quits");
        }
    }

    #[test]
    fn cmd_and_ctrl_comma_open_the_settings_page() {
        let dir = TempDir::new().expect("a temp folder");
        let fake = FakeGithub::new(GithubAnswer::Text(SAME));
        let (ctx, mut app) = app_with_fake(&dir, &fake);

        for (modifiers, name) in [(mac_cmd(), "Cmd+Comma"), (ctrl(), "Ctrl+Comma")] {
            app.page = Page::Today;
            let output = run_frame_key(&ctx, &mut app, Key::Comma, modifiers);
            output.drop_without_applying_deltas();
            assert_eq!(app.page, Page::Setup, "{name} opens the Settings page");
        }
    }

    #[test]
    fn a_start_opens_on_the_page_the_last_run_showed() {
        let dir = TempDir::new().expect("a temp folder");
        let fake = FakeGithub::new(GithubAnswer::Text(SAME));
        let (ctx, mut app) = app_with_fake(&dir, &fake);
        assert_eq!(app.page, Page::Markets, "the first start opens on Markets");

        for (last, next) in [
            (Page::Orders, Page::Orders),
            (Page::Contracts, Page::Contracts),
            (Page::Wallet, Page::Wallet),
            (Page::Characters, Page::Characters),
            (Page::Today, Page::Markets),
        ] {
            app.startup = Startup::Ready;
            app.go_to(last);
            run_frame(&ctx, &mut app);
            let again = App::new(
                &Context::default(),
                config(dir.path().join("data"), dir.path().join("cache")),
            )
            .expect("the app starts again");
            assert_eq!(again.page, next, "after closing on {last:?}");
        }
    }

    #[test]
    fn a_window_that_is_not_closing_is_not_saved() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(&data).expect("the data folder");
        let ctx = Context::default();
        let mut app = App::new(&ctx, config(data, cache)).expect("the app starts");

        show_viewport(&ctx, closing_viewport(false));
        app.remember_window_if_closing(&ctx);

        assert_eq!(
            app.shared
                .store
                .setting("window")
                .expect("the setting reads"),
            None
        );
    }

    #[test]
    fn a_close_with_a_hide_saves_the_window_and_cancels_the_close() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        fs::create_dir_all(&data).expect("the data folder");
        let ctx = Context::default();
        let mut app =
            App::new(&ctx, config(data.clone(), dir.path().join("cache"))).expect("the app starts");
        let hides = Arc::new(AtomicUsize::new(0));
        let hides_in_app = Arc::clone(&hides);
        app.hide_on_close(move || {
            hides_in_app.fetch_add(1, Ordering::SeqCst);
            true
        });
        let ends = Arc::new(AtomicUsize::new(0));
        let ends_in_app = Arc::clone(&ends);
        app.on_system_quit(move || {
            ends_in_app.fetch_add(1, Ordering::SeqCst);
        });
        fs::create_dir_all(update_folder(&data)).expect("the update folder");
        let LockAttempt::Held(lock) = lock_update(&update_folder(&data)) else {
            panic!("the update lock is taken");
        };
        app.clear_update_note_after_first_frame(Some(lock));

        let output = closing_frame_output(&ctx, &mut app, true);
        assert!(asked_to_cancel(&output), "the close is cancelled");
        assert!(!asked_to_close(&output), "the window is not sent a close");
        output.drop_without_applying_deltas();

        assert_eq!(hides.load(Ordering::SeqCst), 1, "the app hides once");
        assert_eq!(
            app.shared
                .store
                .setting("window")
                .expect("the setting reads")
                .as_deref(),
            Some("1280x800@100,50"),
            "the window is saved"
        );
        assert_eq!(
            app.clear_update_note,
            NoteClear::Pending,
            "the update note is left for a later frame"
        );
        assert!(app.update_lock.is_some(), "the update lock is kept");
        assert!(!app.close_handled, "no real close was handled");
        assert_eq!(ends.load(Ordering::SeqCst), 0, "the end steps do not run");
    }

    #[test]
    fn a_close_with_a_failing_hide_really_closes() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        fs::create_dir_all(&data).expect("the data folder");
        let ctx = Context::default();
        let mut app =
            App::new(&ctx, config(data, dir.path().join("cache"))).expect("the app starts");
        let hides = Arc::new(AtomicUsize::new(0));
        let hides_in_app = Arc::clone(&hides);
        app.hide_on_close(move || {
            hides_in_app.fetch_add(1, Ordering::SeqCst);
            false
        });
        let ends = Arc::new(AtomicUsize::new(0));
        let ends_in_app = Arc::clone(&ends);
        app.on_system_quit(move || {
            ends_in_app.fetch_add(1, Ordering::SeqCst);
        });
        app.clear_update_note_after_first_frame(None);

        let output = closing_frame_output(&ctx, &mut app, true);
        assert!(!asked_to_cancel(&output), "the close is not cancelled");
        output.drop_without_applying_deltas();

        assert_eq!(hides.load(Ordering::SeqCst), 1, "hiding was tried once");
        assert!(app.close_handled, "the close is handled");
        assert_eq!(app.clear_update_note, NoteClear::Done);
        assert_eq!(
            app.shared
                .store
                .setting("window")
                .expect("the setting reads")
                .as_deref(),
            Some("1280x800@100,50")
        );
        assert_eq!(ends.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_close_without_a_hide_really_closes() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        fs::create_dir_all(&data).expect("the data folder");
        let ctx = Context::default();
        let mut app =
            App::new(&ctx, config(data.clone(), dir.path().join("cache"))).expect("the app starts");
        let ends = Arc::new(AtomicUsize::new(0));
        let ends_in_app = Arc::clone(&ends);
        app.on_system_quit(move || {
            ends_in_app.fetch_add(1, Ordering::SeqCst);
        });
        fs::create_dir_all(update_folder(&data)).expect("the update folder");
        let LockAttempt::Held(lock) = lock_update(&update_folder(&data)) else {
            panic!("the update lock is taken");
        };
        app.clear_update_note_after_first_frame(Some(lock));

        let output = closing_frame_output(&ctx, &mut app, true);
        assert!(!asked_to_cancel(&output), "the close is not cancelled");
        output.drop_without_applying_deltas();

        assert!(app.close_handled, "the close is handled");
        assert_eq!(app.clear_update_note, NoteClear::Done);
        assert!(app.update_lock.is_none(), "the update lock is released");
        assert_eq!(
            app.shared
                .store
                .setting("window")
                .expect("the setting reads")
                .as_deref(),
            Some("1280x800@100,50")
        );
        assert_eq!(ends.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn on_exit_without_a_close_saves_the_window_and_runs_the_end_steps_once() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        fs::create_dir_all(&data).expect("the data folder");
        let ctx = Context::default();
        let mut app =
            App::new(&ctx, config(data.clone(), dir.path().join("cache"))).expect("the app starts");
        let ends = Arc::new(AtomicUsize::new(0));
        let ends_in_app = Arc::clone(&ends);
        app.on_system_quit(move || {
            ends_in_app.fetch_add(1, Ordering::SeqCst);
        });
        fs::create_dir_all(update_folder(&data)).expect("the update folder");
        let LockAttempt::Held(lock) = lock_update(&update_folder(&data)) else {
            panic!("the update lock is taken");
        };
        app.clear_update_note_after_first_frame(Some(lock));
        show_viewport(&ctx, closing_viewport(false));

        eframe::App::on_exit(&mut app);
        eframe::App::on_exit(&mut app);

        assert_eq!(ends.load(Ordering::SeqCst), 1, "the end steps run once");
        assert_eq!(app.clear_update_note, NoteClear::Done);
        assert!(app.update_lock.is_none());
        assert_eq!(
            app.shared
                .store
                .setting("window")
                .expect("the setting reads")
                .as_deref(),
            Some("1280x800@100,50")
        );
    }

    #[test]
    fn on_exit_after_a_handled_close_runs_no_end_steps() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        fs::create_dir_all(&data).expect("the data folder");
        let ctx = Context::default();
        let mut app =
            App::new(&ctx, config(data, dir.path().join("cache"))).expect("the app starts");
        let ends = Arc::new(AtomicUsize::new(0));
        let ends_in_app = Arc::clone(&ends);
        app.on_system_quit(move || {
            ends_in_app.fetch_add(1, Ordering::SeqCst);
        });
        let output = closing_frame_output(&ctx, &mut app, true);
        output.drop_without_applying_deltas();
        assert!(app.close_handled);

        eframe::App::on_exit(&mut app);
        assert_eq!(ends.load(Ordering::SeqCst), 0, "the close kept the steps");
    }

    #[test]
    fn on_exit_after_a_hide_runs_the_end_steps_once() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        fs::create_dir_all(&data).expect("the data folder");
        let ctx = Context::default();
        let mut app =
            App::new(&ctx, config(data, dir.path().join("cache"))).expect("the app starts");
        let hides = Arc::new(AtomicUsize::new(0));
        let hides_in_app = Arc::clone(&hides);
        app.hide_on_close(move || {
            hides_in_app.fetch_add(1, Ordering::SeqCst);
            true
        });
        let ends = Arc::new(AtomicUsize::new(0));
        let ends_in_app = Arc::clone(&ends);
        app.on_system_quit(move || {
            ends_in_app.fetch_add(1, Ordering::SeqCst);
        });
        let output = closing_frame_output(&ctx, &mut app, true);
        output.drop_without_applying_deltas();
        assert_eq!(hides.load(Ordering::SeqCst), 1);
        assert!(!app.close_handled);
        assert_eq!(ends.load(Ordering::SeqCst), 0);

        eframe::App::on_exit(&mut app);
        eframe::App::on_exit(&mut app);
        assert_eq!(ends.load(Ordering::SeqCst), 1, "the end steps run once");
    }

    fn ctrl_key(key: Key) -> InputState {
        let mut input = InputState::default();
        input.events.push(egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: ctrl(),
        });
        input
    }

    #[test]
    fn quit_shortcut_takes_q_everywhere_and_ctrl_w_only_on_linux() {
        let mut w = ctrl_key(Key::W);
        assert!(quit_shortcut(true, &mut w), "Ctrl+W quits Linux");
        assert!(w.events.is_empty(), "the key is consumed");
        assert!(
            quit_shortcut(true, &mut ctrl_key(Key::Q)),
            "Ctrl+Q quits Linux"
        );
        assert!(
            !quit_shortcut(false, &mut ctrl_key(Key::W)),
            "Ctrl+W does nothing elsewhere"
        );
        assert!(
            quit_shortcut(false, &mut ctrl_key(Key::Q)),
            "Ctrl+Q quits elsewhere too"
        );
        let mut plain = InputState::default();
        plain.events.push(egui::Event::Key {
            key: Key::W,
            physical_key: Some(Key::W),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        assert!(!quit_shortcut(true, &mut plain), "plain W is text");
    }

    #[test]
    fn ctrl_w_quits_with_a_focused_text_box() {
        let ctx = Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0));
        let mut text = "hello world".to_owned();
        let raw = RawInput {
            screen_rect: Some(screen),
            focused: true,
            ..Default::default()
        };
        ctx.run_ui(raw, |ui| {
            let response =
                ui.add(egui::TextEdit::singleline(&mut text).id(egui::Id::new("focused")));
            response.request_focus();
        })
        .drop_without_applying_deltas();
        assert!(
            ctx.memory(|memory| memory.focused().is_some()),
            "the text box has focus"
        );

        let raw = RawInput {
            screen_rect: Some(screen),
            focused: true,
            events: vec![egui::Event::Key {
                key: Key::W,
                physical_key: Some(Key::W),
                pressed: true,
                repeat: false,
                modifiers: Modifiers::CTRL,
            }],
            ..Default::default()
        };
        let mut quit = false;
        let mut focused_before = false;
        ctx.run_ui(raw, |ui| {
            focused_before = ui.ctx().memory(|memory| memory.focused().is_some());
            quit = ui.input_mut(|input| quit_shortcut(true, input));
            ui.add(egui::TextEdit::singleline(&mut text).id(egui::Id::new("focused")));
        })
        .drop_without_applying_deltas();

        assert!(focused_before, "the text box still has focus");
        assert!(quit, "Ctrl+W quits before the text box sees the key");
        assert_eq!(text, "hello world", "the text box deletes nothing");
    }

    #[test]
    fn a_failed_window_save_becomes_an_error_notice() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        // Another connection holds the database, so the save cannot write.
        let lock = Connection::open(dir.path().join(USER_DB)).expect("the second connection opens");
        lock.execute_batch("BEGIN EXCLUSIVE;")
            .expect("the database is locked");
        save_window(
            &mut cx.store,
            &mut cx.notices,
            WindowGeometry::parse("1280x800").expect("the geometry parses"),
        );
        assert_eq!(cx.notices.len(), 1);
        assert!(
            cx.notices[0]
                .text
                .starts_with("Could not save the settings:"),
            "the notice names the save failure"
        );
    }

    #[test]
    fn a_saved_characters_panel_list_is_left_alone_and_the_app_starts() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(&data).expect("the data folder");
        let mut store = Store::open(&data.join(USER_DB), NOW)
            .expect("the store opens")
            .store;
        store
            .set_setting("panels.characters", "Characters")
            .expect("the panel list saves");
        drop(store);

        let app = App::new(&Context::default(), config(data, cache)).expect("the app starts");
        let kept = app
            .shared
            .store
            .setting("panels.characters")
            .expect("the setting reads");
        assert_eq!(kept.as_deref(), Some("Characters"));
        assert_eq!(
            app.page,
            Page::Markets,
            "the Characters page no longer takes a dock layout"
        );
    }

    /// A saved plan of one Rifter, with everything else at its defaults.
    fn record(name: &str) -> mop_store::PlanRecord {
        mop_store::PlanRecord {
            id: 0,
            name: name.to_owned(),
            product: 587,
            quantity: 1,
            build: BTreeSet::new(),
            me: BTreeMap::new(),
            manufacturing: None,
            reactions: None,
            price_rule: Default::default(),
            route: None,
            service: None,
            packing: Default::default(),
            pasted_stock: String::new(),
            created_at: NOW,
            updated_at: NOW,
        }
    }

    #[test]
    fn a_plan_made_on_the_stockpiles_page_opens_on_build() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(&data).expect("the data folder");
        let mut app = App::new(&Context::default(), config(data, cache)).expect("the app starts");
        let id = app
            .shared
            .store
            .create_plan(&record("Kit (short)"), NOW)
            .expect("the plan is saved");
        app.page = Page::Stockpiles;
        app.stockpiles_page.open_plan = Some(id);

        app.open_built_plan();

        assert_eq!(app.page, Page::Build);
        assert_eq!(app.build_page.selected, Some(id));
        assert_eq!(app.stockpiles_page.open_plan, None);

        // Another click opens the plan it made over the one on screen.
        let other = app
            .shared
            .store
            .create_plan(&record("Kit (short) 2"), NOW)
            .expect("the other plan is saved");
        app.page = Page::Stockpiles;
        app.stockpiles_page.open_plan = Some(other);
        app.open_built_plan();
        assert_eq!(app.page, Page::Build);
        assert_eq!(app.build_page.selected, Some(other));
        assert_eq!(app.stockpiles_page.open_plan, None);
    }

    #[test]
    fn the_keep_refreshing_choice_saves_a_1_and_a_0() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        assert!(cx.save_refresh_while_open(true));
        assert_eq!(
            cx.store
                .setting("refresh_while_open")
                .expect("the setting reads")
                .as_deref(),
            Some("1")
        );
        assert!(cx.save_refresh_while_open(false));
        assert_eq!(
            cx.store
                .setting("refresh_while_open")
                .expect("the setting reads")
                .as_deref(),
            Some("0")
        );
        assert!(cx.notices.is_empty(), "both saves leave no notice");
    }

    /// Stores the keep-refreshing choice, as an earlier run of the app would have.
    fn set_refresh_choice(data: &Path, value: &str) {
        let mut store = Store::open(&data.join(USER_DB), NOW)
            .expect("the store opens")
            .store;
        store
            .set_setting("refresh_while_open", value)
            .expect("the choice saves");
    }

    #[test]
    fn a_new_app_reads_the_keep_refreshing_choice_into_its_next_refresh() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(&data).expect("the data folder");

        // No key at all: the choice is off and no refresh is due.
        let app = App::new(&Context::default(), config(data.clone(), cache.clone()))
            .expect("the app starts");
        assert!(!app.shared.refresh_while_open);
        assert_eq!(app.refresh_at, None);
        drop(app);

        // The saved 1 reads as on, with the first wait the market's own gap.
        set_refresh_choice(&data, "1");
        let app = App::new(&Context::default(), config(data.clone(), cache.clone()))
            .expect("the app starts");
        assert!(app.shared.refresh_while_open);
        assert_eq!(app.refresh_at, Some(NOW + MIN_GAP_SECS));
        drop(app);

        // Any other value reads as off again, with nothing due.
        set_refresh_choice(&data, "0");
        let app = App::new(&Context::default(), config(data, cache)).expect("the app starts");
        assert!(!app.shared.refresh_while_open);
        assert_eq!(app.refresh_at, None);
    }

    #[test]
    fn a_keep_refreshing_app_at_the_clock_ceiling_is_due_at_once() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(&data).expect("the data folder");
        set_refresh_choice(&data, "1");

        // The sum would overflow, so the refresh is due as soon as the session loads.
        let mut cfg = config(data, cache);
        cfg.clock = Box::new(|| i64::MAX);
        let app = App::new(&Context::default(), cfg).expect("the app starts");
        assert!(app.shared.refresh_while_open);
        assert_eq!(app.refresh_at, None);
    }

    #[test]
    fn a_due_refresh_near_the_clock_ceiling_falls_due_again_next_frame() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(&data).expect("the data folder");

        let mut cfg = config(data, cache);
        cfg.clock = Box::new(|| i64::MAX);
        let mut app = App::new(&Context::default(), cfg).expect("the app starts");
        app.shared.refresh_while_open = true;
        app.shared.session.mark_loaded();
        app.refresh_at = Some(i64::MAX - 1);

        app.refresh_when_due();
        assert_eq!(
            app.refresh_at, None,
            "the sum overflows, so the refresh is due again"
        );
    }

    #[test]
    fn a_due_refresh_well_below_the_clock_ceiling_gets_the_usual_gap() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(&data).expect("the data folder");

        let mut app = App::new(&Context::default(), config(data, cache)).expect("the app starts");
        app.shared.refresh_while_open = true;
        app.shared.session.mark_loaded();
        app.refresh_at = Some(NOW);

        app.refresh_when_due();
        assert_eq!(app.refresh_at, Some(NOW + MIN_GAP_SECS));
    }

    #[test]
    fn a_hidden_frame_with_the_setting_on_and_a_due_refresh_starts_one() {
        let dir = TempDir::new().expect("a temp folder");
        let (ctx, mut app) = loaded_app(&dir);
        let gate = Arc::new(Gate::default());
        app.shared.market = Arc::new(build::prices::Prices::new(Box::new(GatedHttp {
            gate: Arc::clone(&gate),
        })));
        app.shared.refresh_while_open = true;
        app.refresh_at = Some(NOW);

        drop(logic_output(&ctx, &mut app, hidden_viewport()));

        assert_eq!(
            app.refresh_at,
            Some(NOW + MIN_GAP_SECS),
            "the refresh gap starts again"
        );
        assert!(app.shared.market.running(), "a refresh started");
        gate.open();
    }

    #[test]
    fn a_hidden_frame_with_the_setting_off_changes_nothing() {
        let dir = TempDir::new().expect("a temp folder");
        let (ctx, mut app) = loaded_app(&dir);
        let gate = Arc::new(Gate::default());
        app.shared.market = Arc::new(build::prices::Prices::new(Box::new(GatedHttp {
            gate: Arc::clone(&gate),
        })));
        app.shared.refresh_while_open = false;
        app.refresh_at = Some(NOW);

        drop(logic_output(&ctx, &mut app, hidden_viewport()));

        assert_eq!(app.refresh_at, Some(NOW), "the refresh time is unchanged");
        assert!(!app.shared.market.running(), "no refresh starts");
    }

    #[test]
    fn a_result_that_arrives_while_hidden_with_the_setting_off_waits_for_the_next_shown_frame() {
        let dir = TempDir::new().expect("a temp folder");
        let (ctx, mut app) = loaded_app(&dir);
        app.shared.refresh_while_open = false;
        app.startup = Startup::Checking;
        app.events_tx
            .send(Event::Checked {
                first_run: true,
                result: Err(FetchError::Cancelled),
            })
            .expect("the app takes events");

        drop(logic_output(&ctx, &mut app, hidden_viewport()));
        assert!(
            matches!(app.startup, Startup::Checking),
            "a hidden window leaves the result alone"
        );

        app.drain_events();
        assert!(
            matches!(app.startup, Startup::Failed(_)),
            "the next shown frame takes it in"
        );
    }

    #[test]
    fn a_hidden_frame_asks_to_wake_when_the_next_refresh_is_due() {
        let dir = TempDir::new().expect("a temp folder");
        let (ctx, mut app) = loaded_app(&dir);
        app.shared.refresh_while_open = true;
        app.refresh_at = Some(NOW + 600);
        let delays = Arc::new(Mutex::new(Vec::new()));
        let delays_in_callback = Arc::clone(&delays);
        ctx.set_request_repaint_callback(move |info| {
            delays_in_callback
                .lock()
                .expect("the delays lock")
                .push(info.delay);
        });

        drop(logic_output(&ctx, &mut app, hidden_viewport()));

        let delays = delays.lock().expect("the delays lock");
        assert!(
            delays.iter().any(|delay| {
                (Duration::from_secs(599)..=Duration::from_secs(600)).contains(delay)
            }),
            "the frame asks to wake in 600 seconds: {delays:?}"
        );
    }

    #[test]
    fn closing_a_minimised_window_ends_the_app_and_keeps_the_saved_place() {
        let dir = TempDir::new().expect("a temp folder");
        let (ctx, mut app) = loaded_app(&dir);
        app.shared
            .store
            .set_setting("window", "1100x700@100,50")
            .expect("the setting writes");
        app.shared.refresh_while_open = false;
        let mut closing = hidden_viewport();
        closing.events.push(ViewportEvent::Close);

        drop(logic_output(&ctx, &mut app, closing));

        assert!(app.close_handled, "the close is handled while hidden");
        assert_eq!(
            app.shared
                .store
                .setting("window")
                .expect("the setting reads")
                .as_deref(),
            Some("1100x700@100,50"),
            "a minimised window has no place of its own to save"
        );
    }

    #[test]
    fn only_a_minimised_window_has_no_geometry() {
        let geometry = |minimized: bool, mac: bool| {
            let ctx = Context::default();
            let raw = RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(1100.0, 700.0),
                )),
                viewports: std::iter::once((
                    ViewportId::ROOT,
                    ViewportInfo {
                        minimized: Some(minimized),
                        ..Default::default()
                    },
                ))
                .collect(),
                ..Default::default()
            };
            ctx.run_ui(raw, |_| {}).drop_without_applying_deltas();
            window_geometry(&ctx, mac).map(|geometry| geometry.text())
        };

        assert_eq!(
            geometry(false, false).as_deref(),
            Some("1100x700"),
            "a Wayland window reports no place, and its size is still saved"
        );
        assert_eq!(geometry(true, false), None, "minimised on Windows or X11");
        assert_eq!(geometry(false, true), None, "minimised on the Mac");
    }

    #[test]
    fn a_visible_logic_frame_does_nothing() {
        let dir = TempDir::new().expect("a temp folder");
        let (ctx, mut app) = loaded_app(&dir);
        let gate = Arc::new(Gate::default());
        app.shared.market = Arc::new(build::prices::Prices::new(Box::new(GatedHttp {
            gate: Arc::clone(&gate),
        })));
        app.shared.refresh_while_open = true;
        app.refresh_at = Some(NOW);

        drop(logic_output(&ctx, &mut app, visible_viewport()));

        assert_eq!(
            app.refresh_at,
            Some(NOW),
            "logic leaves the refresh for the shown frame"
        );
        assert!(!app.shared.market.running(), "no refresh starts");
    }

    #[test]
    fn the_rail_folds_to_icons_when_the_window_is_narrow() {
        assert!(!rail_icons_only(false, 1280.0));
        assert!(rail_icons_only(false, 1279.0));
        assert!(!rail_icons_only(false, 1920.0));
        assert!(rail_icons_only(true, 2560.0));
    }

    #[test]
    fn the_page_frame_pads_the_page_and_fills_its_background() {
        let style = Style::eve_dense();
        let frame = page_frame(&style);
        assert_eq!(
            frame.inner_margin,
            egui::Margin {
                left: 16,
                right: 16,
                top: 12,
                bottom: 12,
            }
        );
        assert_eq!(frame.fill, style.bg);
    }

    /// The rects painted with `fill`.
    fn filled_rects<S>(
        harness: &egui_kittest::Harness<'_, S>,
        fill: egui::Color32,
    ) -> Vec<egui::Rect> {
        fn collect(shape: &egui::Shape, fill: egui::Color32, rects: &mut Vec<egui::Rect>) {
            if let egui::Shape::Vec(shapes) = shape {
                for shape in shapes {
                    collect(shape, fill, rects);
                }
            }
            if let egui::Shape::Rect(rect) = shape
                && rect.fill == fill
            {
                rects.push(rect.rect);
            }
        }
        let mut rects = Vec::new();
        for clipped in &harness.output().shapes {
            collect(&clipped.shape, fill, &mut rects);
        }
        rects
    }

    #[test]
    fn the_real_icons_only_rail_entry_is_34_tall_and_the_selected_one_carries_the_bar() {
        let dir = TempDir::new().expect("a temp folder");
        let mut harness = pages_harness(dir.path().join("data"), dir.path().join("cache"));
        harness.state_mut().shared_mut().rail_icons_only = true;
        harness.state_mut().show_page(Page::Orders);
        harness.run_steps(2);
        let style = Style::eve_dense();
        let entry = harness
            .get_by_role_and_label(egui::accesskit::Role::Button, Page::Orders.label())
            .rect();
        assert!(
            (entry.height() - 34.0).abs() < 0.01,
            "{} tall",
            entry.height()
        );
        assert!(entry.width() <= style.rail_narrow, "{} wide", entry.width());

        let accent = filled_rects(&harness, style.accent);
        let bars: Vec<egui::Rect> = accent
            .iter()
            .copied()
            .filter(|rect| (rect.min.x - entry.min.x).abs() < 0.01)
            .collect();
        assert_eq!(bars.len(), 1, "one bar at the entry's left edge");
        assert!((bars[0].width() - 3.0).abs() < 0.01, "3 px wide");
        assert!(
            (bars[0].height() - entry.height()).abs() < 0.01,
            "as tall as the entry"
        );
    }

    #[test]
    fn the_app_icons_only_rail_lines_up_with_the_labelled_rail() {
        let dir = TempDir::new().expect("a temp folder");
        let mut labelled = pages_harness(
            dir.path().join("labelled-data"),
            dir.path().join("labelled-cache"),
        );
        labelled.state_mut().show_page(Page::Orders);
        labelled.run_steps(2);
        let mut icons = pages_harness(
            dir.path().join("icons-data"),
            dir.path().join("icons-cache"),
        );
        icons.state_mut().shared_mut().rail_icons_only = true;
        icons.state_mut().show_page(Page::Orders);
        icons.run_steps(2);
        let style = Style::eve_dense();
        for page in [
            Page::Markets,
            Page::Orders,
            Page::Contracts,
            Page::Wallet,
            Page::Stockpiles,
            Page::Assets,
            Page::NetWorth,
            Page::Jobs,
            Page::Characters,
            Page::Setup,
        ] {
            let wide = labelled
                .get_by_role_and_label(egui::accesskit::Role::Button, page.label())
                .rect();
            let narrow = icons
                .get_by_role_and_label(egui::accesskit::Role::Button, page.label())
                .rect();
            assert!(
                (wide.top() - narrow.top()).abs() < 0.01,
                "{} has the same top: {} vs {}",
                page.label(),
                wide.top(),
                narrow.top()
            );
            assert!(
                (wide.bottom() - narrow.bottom()).abs() < 0.01,
                "{} has the same bottom: {} vs {}",
                page.label(),
                wide.bottom(),
                narrow.bottom()
            );
        }
        let settings = icons
            .get_by_role_and_label(egui::accesskit::Role::Button, Page::Setup.label())
            .rect();
        assert!(
            settings.bottom() > icons.ctx.content_rect().bottom() - style.sizes.rail_row,
            "Settings is anchored at the bottom: {} of {}",
            settings.bottom(),
            icons.ctx.content_rect().bottom()
        );
    }

    /// An app whose game data is installed, so its pages draw without a first run.
    fn pages_harness(data: PathBuf, cache: PathBuf) -> egui_kittest::Harness<'static, App> {
        fs::create_dir_all(&data).expect("the data folder");
        fs::create_dir_all(&cache).expect("the cache folder");
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../sde/tests/fixtures/sde-3607705");
        mop_sde::import(&fixture, &data.join(SDE_DB)).expect("the game data imports");
        let mut store = Store::open(&data.join(USER_DB), NOW)
            .expect("the store opens")
            .store;
        let mut settings = store.settings().expect("the settings read");
        settings.last_sde_check = Some(NOW);
        store.save_settings(&settings).expect("the settings save");
        drop(store);
        egui_kittest::Harness::builder()
            .with_size(vec2(1280.0, 800.0))
            .with_max_steps(16)
            .build_eframe(move |cc| {
                App::new(&cc.egui_ctx, config(data, cache)).expect("the app starts")
            })
    }

    #[test]
    fn no_page_draws_a_layout_button() {
        let dir = TempDir::new().expect("a temp folder");
        let mut harness = pages_harness(dir.path().join("data"), dir.path().join("cache"));
        for page in Page::ALL {
            harness.state_mut().show_page(page);
            harness.run_steps(2);
            assert!(
                harness.query_by_label("Layout").is_none(),
                "{} draws no Layout button",
                page.label()
            );
        }
        for page in [Page::Setup, Page::Build, Page::Stockpiles] {
            harness.state_mut().show_page(page);
            harness.run_steps(2);
            assert_eq!(
                harness.query_all_by_label("Panels").count(),
                0,
                "{} draws no Panels menu",
                page.label()
            );
        }
    }

    #[test]
    fn a_saved_layouts_file_is_left_as_it_is() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        fs::create_dir_all(&data).expect("the data folder");
        let layouts = data.join("layouts.txt");
        let saved = "EVE Means of Profit layout 1\nname: Market watch\nsplit down 50%\n  Orders\n  Net worth\n";
        fs::write(&layouts, saved).expect("the file is written");

        let mut harness = pages_harness(data, dir.path().join("cache"));
        assert_eq!(
            fs::read(&layouts).expect("the file is read"),
            saved.as_bytes(),
            "the file is left untouched"
        );
        assert!(
            harness
                .state()
                .shared
                .notices
                .iter()
                .all(|notice| !notice.text.to_lowercase().contains("layout")),
            "no notice mentions the file"
        );

        harness.get_by_label("File").click();
        harness.run_steps(2);
        assert_eq!(harness.query_all_by_label("Quit").count(), 1);
        for label in ["Open layout file…", "Paste layout", "Layout gallery…"] {
            assert!(
                harness.query_by_label(label).is_none(),
                "the File menu has no {label} item"
            );
        }
    }

    fn update_version(text: &str) -> Version {
        Version::parse(text).expect("the version parses")
    }

    /// A temp data folder with `apps/eve.AppImage` holding `b"new"` and
    /// `update/previous/eve.AppImage` holding `b"old"`.
    fn update_folder_with_a_kept_program() -> (TempDir, PathBuf, PathBuf) {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().to_path_buf();
        let apps = data.join("apps");
        fs::create_dir_all(&apps).expect("the apps folder");
        fs::create_dir_all(data.join("update/previous")).expect("the update folder");
        let program = apps.join("eve.AppImage");
        fs::write(&program, b"new").expect("the new program");
        fs::write(data.join("update/previous/eve.AppImage"), b"old").expect("the kept program");
        (dir, data, program)
    }

    fn note(program: &Path, stage: pending::Stage, restart: bool) -> pending::Pending {
        pending::Pending {
            from: update_version("0.1.0"),
            to: update_version("0.2.0"),
            program: program.to_path_buf(),
            stage,
            restart,
        }
    }

    fn running_version() -> Version {
        update_version(settings_window::VERSION)
    }

    /// A note for the version compiled into this build, as a first start leaves it.
    fn startup_note(program: &Path, stage: pending::Stage, restart: bool) -> pending::Pending {
        pending::Pending {
            from: update_version("0.0.1"),
            to: running_version(),
            program: program.to_path_buf(),
            stage,
            restart,
        }
    }

    fn write_database(path: &Path, marker: &str) {
        let mut store = Store::open(path, NOW)
            .expect("the test database opens")
            .store;
        store
            .set_setting("test.marker", marker)
            .expect("the marker is stored");
    }

    fn database_marker(path: &Path) -> Option<String> {
        let store = Store::open(path, NOW).expect("the database opens").store;
        store.setting("test.marker").expect("the marker reads")
    }

    fn sidecar_path(path: &Path, suffix: &str) -> PathBuf {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        PathBuf::from(sidecar)
    }

    fn committed_value(id: i64) -> String {
        format!("c-{id:05}-{}", "x".repeat(96))
    }

    /// Writes 5000 committed rows, starts a save that changes them all, and copies the database
    /// and its hot journal to `live` while the save is still open.
    fn crashed_database_pair(source: &Path, live: &Path) {
        let conn = Connection::open(source).expect("source opens");
        conn.execute_batch("CREATE TABLE rows (id INTEGER PRIMARY KEY, value TEXT NOT NULL)")
            .expect("table");
        conn.execute_batch("BEGIN").expect("begin insert");
        {
            let mut insert = conn
                .prepare("INSERT INTO rows (id, value) VALUES (?1, ?2)")
                .expect("insert prepares");
            for id in 1..=5000 {
                insert
                    .execute(params![id, committed_value(id)])
                    .expect("row");
            }
        }
        conn.execute_batch("COMMIT").expect("commit");
        conn.pragma_update(None, "cache_size", 5)
            .expect("small cache");
        conn.execute_batch("BEGIN").expect("begin save");
        conn.execute("UPDATE rows SET value = 'u' || substr(value, 2)", [])
            .expect("update");
        let journal = sidecar_path(source, "-journal");
        assert!(
            fs::metadata(&journal).is_ok_and(|meta| meta.len() > 0),
            "the hot journal reached the disk"
        );
        fs::copy(source, live).expect("database copied");
        fs::copy(&journal, sidecar_path(live, "-journal")).expect("journal copied");
        conn.execute_batch("ROLLBACK").expect("rollback");
    }

    /// Checks a database holding the crashed pair's committed rows and nothing from its save.
    fn assert_committed_database(path: &Path) {
        let conn = Connection::open(path).expect("the database opens");
        let integrity: String = conn
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .expect("integrity check");
        assert_eq!(integrity, "ok");
        let mut stmt = conn
            .prepare("SELECT id, value FROM rows ORDER BY id")
            .expect("rows select");
        let rows: Vec<(i64, String)> = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .expect("rows query")
            .collect::<rusqlite::Result<Vec<_>>>()
            .expect("rows");
        assert_eq!(rows.len(), 5000);
        for (id, value) in rows {
            assert_eq!(value, committed_value(id));
        }
    }

    fn hold_update_lock(data: &Path) -> fs::File {
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(update_folder(data).join(STARTING_LOCK))
            .expect("the lock file opens");
        file.lock().expect("the test holds the lock");
        file
    }

    #[cfg(unix)]
    fn running_as_root() -> bool {
        match std::process::Command::new("id").arg("-u").output() {
            Ok(output) => output.stdout == b"0\n",
            Err(_) => false,
        }
    }

    fn snapshot_tree(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        fn walk(dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
            let read = match fs::read_dir(dir) {
                Ok(read) => read,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
                Err(error) => panic!("{}: {error}", dir.display()),
            };
            for entry in read {
                let entry = entry.expect("a folder entry");
                let path = entry.path();
                if fs::metadata(&path).expect("the metadata").is_dir() {
                    walk(&path, out);
                } else {
                    // A held update lock blocks reading starting.lock through a second handle on
                    // Windows, so record that file without reading its bytes on every system.
                    let bytes = if path.ends_with(STARTING_LOCK) {
                        Vec::new()
                    } else {
                        fs::read(&path).expect("the file bytes")
                    };
                    out.push((path.clone(), bytes));
                }
            }
        }
        let mut files = Vec::new();
        walk(root, &mut files);
        files.sort();
        files
    }

    fn write_kept_database(path: &Path) {
        let conn = Connection::open(path).expect("the kept database opens");
        conn.execute_batch(
            "CREATE TABLE kept (value TEXT NOT NULL);
             INSERT INTO kept (value) VALUES ('first'), ('second'), ('third');",
        )
        .expect("the kept rows");
    }

    fn assert_kept_database(path: &Path) {
        let conn = Connection::open(path).expect("the kept database opens");
        let integrity: String = conn
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .expect("integrity check");
        assert_eq!(integrity, "ok");
        let mut stmt = conn
            .prepare("SELECT value FROM kept ORDER BY rowid")
            .expect("kept select");
        let rows: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .expect("kept query")
            .collect::<rusqlite::Result<Vec<_>>>()
            .expect("kept rows");
        assert_eq!(rows, ["first", "second", "third"]);
    }

    #[derive(Debug, Clone, Copy)]
    enum RollBackPoint {
        Note,
        DatabaseMoved,
        Journals,
        Rename,
        Install,
    }

    const ROLL_BACK_POINTS: [RollBackPoint; 5] = [
        RollBackPoint::Note,
        RollBackPoint::DatabaseMoved,
        RollBackPoint::Journals,
        RollBackPoint::Rename,
        RollBackPoint::Install,
    ];

    struct RollBackState {
        _dir: TempDir,
        data: PathBuf,
        program: PathBuf,
        update: PathBuf,
        newest_db: Vec<u8>,
        newest_journal: Vec<u8>,
    }

    #[test]
    fn a_start_passes_a_folder_whose_update_is_going_back_and_the_database_returns() {
        for point in ROLL_BACK_POINTS {
            let state = build_roll_back_state(point);
            let settings = TempDir::new().expect("a temp folder");
            let config_dir = settings.path().join("config");
            data_folder::write_pointer(&config_dir, &state.data).expect("pointer");

            let start = data_folder::prepare_start(&config_dir, &settings.path().join("default"));

            assert!(
                matches!(&start, data_folder::Start::Open { data_dir, .. } if *data_dir == state.data),
                "{start:?}"
            );
            let (before, _update_lock) = before_window(
                &state.data,
                update_version("0.2.0"),
                Ok(Target::AppImage(state.program.clone())),
            );
            assert!(matches!(before, BeforeWindow::Exit { .. }));
            assert!(state.data.join(USER_DB).is_file());
        }
    }

    /// Builds by hand the files a roll-back leaves at `point`.
    fn build_roll_back_state(point: RollBackPoint) -> RollBackState {
        let (dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        write_kept_database(&update.join("previous/user.sqlite"));
        let live = data.join(USER_DB);
        crashed_database_pair(&data.join("crashed-source.sqlite"), &live);
        let newest_db = fs::read(&live).expect("the newest database");
        let live_journal = sidecar_path(&live, "-journal");
        let newest_journal = fs::read(&live_journal).expect("the newest journal");
        let temporary = restored_database_temp(&data);
        mop_store::copy_database(&update.join("previous/user.sqlite"), &temporary)
            .expect("the temporary copy");
        pending::write(&update, &note(&program, pending::Stage::GoingBack, false))
            .expect("the note is written");
        let replaced_folder = update.join("replaced");
        let replaced = replaced_folder.join(USER_DB);
        let set_aside = |from_db: bool, from_journal: bool| {
            fs::create_dir_all(&replaced_folder).expect("the replaced folder");
            if from_db {
                fs::rename(&live, &replaced).expect("the database is set aside");
            }
            if from_journal {
                fs::rename(&live_journal, sidecar_path(&replaced, "-journal"))
                    .expect("the journal is set aside");
            }
        };
        match point {
            RollBackPoint::Note => {}
            RollBackPoint::DatabaseMoved => set_aside(true, false),
            RollBackPoint::Journals => set_aside(true, true),
            RollBackPoint::Rename => {
                set_aside(true, true);
                fs::rename(&temporary, &live).expect("the kept database is restored");
            }
            RollBackPoint::Install => {
                set_aside(true, true);
                fs::rename(&temporary, &live).expect("the kept database is restored");
                fs::write(&program, b"old").expect("the old program is installed");
            }
        }
        RollBackState {
            _dir: dir,
            data,
            program,
            update,
            newest_db,
            newest_journal,
        }
    }

    #[test]
    fn the_first_start_keeps_the_database_and_clears_the_note_after_one_frame() {
        let (dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        pending::write(
            &update,
            &startup_note(&program, pending::Stage::Installed, false),
        )
        .expect("the note is written");
        write_database(&data.join(USER_DB), "kept");

        let (before, update_lock) =
            before_window(&data, running_version(), Ok(Target::AppImage(program)));
        assert_eq!(
            before,
            BeforeWindow::Run {
                notices: Vec::new(),
                first_start: true,
            }
        );
        assert!(update_lock.is_some(), "the first start keeps the lock");
        assert_eq!(
            database_marker(&update.join("previous/user.sqlite")),
            Some("kept".to_owned())
        );
        assert_eq!(
            pending::read(&update)
                .expect("the note is read")
                .map(|note| note.stage),
            Some(pending::Stage::Starting)
        );

        // The window opens on a real database, and the note goes at the end of its first frame.
        fs::remove_file(data.join(USER_DB)).expect("the placeholder is removed");
        let ctx = Context::default();
        let mut app =
            App::new(&ctx, config(data, dir.path().join("cache"))).expect("the app starts");
        app.clear_update_note_after_first_frame(update_lock);
        assert!(
            update.join(pending::PENDING_FILE).exists(),
            "the note waits for the frame"
        );
        run_frame(&ctx, &mut app);
        assert_eq!(pending::read(&update), Ok(None));
    }

    /// Waits until no one holds the update lock. Another test that starts a program holds a copy
    /// of every open file, the lock included, until that program runs, and the next start would
    /// then see another copy of the app.
    fn wait_for_free_lock(update: &Path) {
        let started = Instant::now();
        loop {
            match lock_update(update) {
                // Unlocked by name: a copy of this handle would otherwise keep it.
                LockAttempt::Held(lock) => return lock._file.unlock().expect("the lock is let go"),
                LockAttempt::NotHeld => return,
                LockAttempt::WouldBlock => {}
            }
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "the lock stays held"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn a_failed_first_start_is_rolled_back_and_the_old_version_says_so() {
        let (_dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        pending::write(&update, &note(&program, pending::Stage::Starting, false))
            .expect("the note is written");
        write_database(&update.join("previous/user.sqlite"), "old");
        write_database(&data.join(USER_DB), "new");
        let live = data.join(USER_DB);
        fs::write(sidecar_path(&live, "-wal"), b"wal").expect("the wal file");
        fs::write(sidecar_path(&live, "-shm"), b"shm").expect("the shm file");

        let (before, update_lock) = before_window(
            &data,
            update_version("0.2.0"),
            Ok(Target::AppImage(program.clone())),
        );
        assert_eq!(
            before,
            BeforeWindow::Exit {
                start: program.clone(),
            }
        );
        drop(update_lock);
        assert_eq!(fs::read(&program).expect("the program"), b"old");
        assert_eq!(database_marker(&live).as_deref(), Some("old"));
        assert!(!sidecar_path(&live, "-wal").exists());
        assert!(!sidecar_path(&live, "-shm").exists());
        let replaced = update.join("replaced/user.sqlite");
        assert_eq!(
            fs::read(sidecar_path(&replaced, "-wal")).expect("the set-aside wal"),
            b"wal"
        );
        assert_eq!(
            fs::read(sidecar_path(&replaced, "-shm")).expect("the set-aside shm"),
            b"shm"
        );
        let rolled_back = pending::read(&update)
            .expect("the note is read")
            .expect("a note is left");
        assert_eq!(rolled_back.stage, pending::Stage::RolledBack);
        assert!(!rolled_back.restart);

        wait_for_free_lock(&update);
        assert_eq!(
            before_window(
                &data,
                update_version("0.1.0"),
                Ok(Target::AppImage(program))
            )
            .0,
            BeforeWindow::Run {
                notices: vec![Notice::info(
                    "Version 0.2.0 did not start, so the app went back to 0.1.0."
                )],
                first_start: false,
            }
        );
        assert_eq!(pending::read(&update), Ok(None));
    }

    #[test]
    fn roll_back_after_the_app_was_renamed_starts_the_renamed_file() {
        let (_dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        let renamed = data.join("apps/renamed.AppImage");
        fs::rename(&program, &renamed).expect("the app is renamed");
        pending::write(&update, &note(&program, pending::Stage::Starting, false))
            .expect("the note is written");

        assert_eq!(
            before_window(
                &data,
                update_version("0.2.0"),
                Ok(Target::AppImage(renamed.clone()))
            )
            .0,
            BeforeWindow::Exit {
                start: renamed.clone(),
            }
        );
        assert_eq!(fs::read(&renamed).expect("the program"), b"old");
        assert!(!program.exists(), "the old path is not created");
        let rolled_back = pending::read(&update)
            .expect("the note is read")
            .expect("a note is left");
        assert_eq!(rolled_back.program, renamed);
        assert_eq!(rolled_back.stage, pending::Stage::RolledBack);
    }

    #[test]
    fn roll_back_after_the_app_moved_starts_it_where_it_is() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().to_path_buf();
        let update = data.join("update");
        let old = data.join("apps/eve.AppImage");
        let moved = data.join("moved/eve.AppImage");
        fs::create_dir_all(moved.parent().expect("the moved folder"))
            .expect("the moved folder is created");
        fs::create_dir_all(update.join("previous")).expect("the update folder is created");
        fs::write(&moved, b"new").expect("the new program");
        fs::write(update.join("previous/eve.AppImage"), b"old").expect("the kept program");
        pending::write(&update, &note(&old, pending::Stage::Starting, false))
            .expect("the note is written");

        assert_eq!(
            before_window(
                &data,
                update_version("0.2.0"),
                Ok(Target::AppImage(moved.clone()))
            )
            .0,
            BeforeWindow::Exit {
                start: moved.clone(),
            }
        );
        assert_eq!(fs::read(&moved).expect("the program"), b"old");
        assert!(!old.exists(), "the old path is not created");
        let rolled_back = pending::read(&update)
            .expect("the note is read")
            .expect("a note is left");
        assert_eq!(rolled_back.program, moved);
        assert_eq!(rolled_back.stage, pending::Stage::RolledBack);
    }

    #[test]
    fn after_window_asks_for_the_restart_once() {
        let (_dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        pending::write(&update, &note(&program, pending::Stage::Installed, true))
            .expect("the note is written");

        assert_eq!(after_window(&data), Some(program));
        assert!(
            !pending::read(&update)
                .expect("the note is read")
                .expect("a note is left")
                .restart
        );
        assert_eq!(after_window(&data), None);
    }

    #[test]
    fn after_window_leaves_a_note_alone_when_another_copy_holds_the_lock() {
        let (_dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        pending::write(&update, &note(&program, pending::Stage::Installed, true))
            .expect("the note is written");
        let held = hold_update_lock(&data);
        let before = fs::read(update.join(pending::PENDING_FILE)).expect("the note bytes");

        assert_eq!(after_window(&data), None);
        assert_eq!(
            fs::read(update.join(pending::PENDING_FILE)).expect("the note bytes"),
            before,
            "the note is unchanged"
        );
        drop(held);
    }

    #[test]
    fn after_window_does_nothing_when_the_note_was_cleared() {
        let (_dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        pending::write(&update, &note(&program, pending::Stage::Installed, true))
            .expect("the note is written");
        pending::clear(&update).expect("the note is cleared");

        assert_eq!(after_window(&data), None);
        assert!(!update.join(STARTING_LOCK).exists(), "no lock file is made");
    }

    #[test]
    fn after_window_leaves_other_stages_alone() {
        for stage in [
            pending::Stage::Starting,
            pending::Stage::GoingBack,
            pending::Stage::RolledBack,
        ] {
            let (_dir, data, program) = update_folder_with_a_kept_program();
            let update = data.join("update");
            pending::write(&update, &note(&program, stage, true)).expect("the note is written");
            let before = fs::read(update.join(pending::PENDING_FILE)).expect("the note bytes");

            assert_eq!(after_window(&data), None, "{stage:?} does not restart");
            assert_eq!(
                fs::read(update.join(pending::PENDING_FILE)).expect("the note bytes"),
                before,
                "{stage:?} leaves the note unchanged"
            );
        }
    }

    #[test]
    fn after_window_without_a_note_makes_no_lock_file() {
        let (_dir, data, _program) = update_folder_with_a_kept_program();
        let update = data.join("update");

        assert_eq!(after_window(&data), None);
        assert!(!update.join(STARTING_LOCK).exists(), "no lock file is made");
    }

    #[test]
    fn after_window_does_nothing_when_the_restart_flag_is_cleared() {
        let (_dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        pending::write(&update, &note(&program, pending::Stage::Installed, false))
            .expect("the note is written");
        let before = fs::read(update.join(pending::PENDING_FILE)).expect("the note bytes");

        assert_eq!(after_window(&data), None);
        assert_eq!(
            fs::read(update.join(pending::PENDING_FILE)).expect("the note bytes"),
            before,
            "the note is unchanged"
        );
        assert!(!update.join(STARTING_LOCK).exists(), "no lock file is made");
    }

    #[test]
    fn on_exit_releases_a_held_update_lock_before_the_end_steps() {
        let (dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        pending::write(
            &update,
            &startup_note(&program, pending::Stage::Installed, true),
        )
        .expect("the note is written");
        let ctx = Context::default();
        let mut app =
            App::new(&ctx, config(data.clone(), dir.path().join("cache"))).expect("the app starts");
        let LockAttempt::Held(lock) = lock_update(&update) else {
            panic!("the update lock is taken");
        };
        app.clear_update_note_after_first_frame(Some(lock));
        let got = Arc::new(Mutex::new(None));
        let got_in_steps = Arc::clone(&got);
        app.on_system_quit(move || {
            *got_in_steps.lock().expect("the result lock") = after_window(&data);
        });

        eframe::App::on_exit(&mut app);

        assert_eq!(
            *got.lock().expect("the result lock"),
            Some(program),
            "the end steps get the program while the lock is free"
        );
        assert!(app.update_lock.is_none());
    }

    #[test]
    fn an_unreadable_note_becomes_a_notice_and_stays_as_it_is() {
        let (_dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        let text = "from 0.1.0\nto 0.2.0\nprogram /p\nstage done\nrestart no\n";
        fs::write(update.join(pending::PENDING_FILE), text).expect("the broken note");

        assert_eq!(
            before_window(
                &data,
                update_version("0.2.0"),
                Ok(Target::AppImage(program))
            )
            .0,
            BeforeWindow::Run {
                notices: vec![Notice::error(
                    "Update: the pending-update note is unreadable at line 4"
                )],
                first_start: false,
            }
        );
        assert_eq!(
            fs::read_to_string(update.join(pending::PENDING_FILE)).expect("the note is read"),
            text
        );
    }

    #[test]
    fn an_ordinary_start_outside_applications_shows_a_move_notice() {
        let dir = TempDir::new().expect("a temp folder");
        assert_eq!(
            before_window(
                dir.path(),
                update_version("0.1.0"),
                Err(UpdateError::MoveToApplications)
            )
            .0,
            BeforeWindow::Run {
                notices: vec![Notice::info(
                    "Move EVE Means of Profit to the Applications folder. Updates do not work from here."
                )],
                first_start: false,
            }
        );
    }

    #[test]
    fn a_stale_start_outside_applications_shows_the_move_notice_and_clears_the_note() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path();
        let update = data.join("update");
        pending::write(
            &update,
            &note(
                Path::new("/Applications/EVE.app"),
                pending::Stage::Installed,
                false,
            ),
        )
        .expect("the note is written");

        assert_eq!(
            before_window(
                data,
                update_version("0.3.0"),
                Err(UpdateError::MoveToApplications)
            )
            .0,
            BeforeWindow::Run {
                notices: vec![Notice::info(
                    "Move EVE Means of Profit to the Applications folder. Updates do not work from here."
                )],
                first_start: false,
            }
        );
        assert_eq!(pending::read(&update), Ok(None));
    }

    #[test]
    fn other_start_up_target_errors_stay_silent() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path();
        assert_eq!(
            before_window(data, update_version("0.1.0"), Err(UpdateError::NotARelease)).0,
            BeforeWindow::Run {
                notices: Vec::new(),
                first_start: false,
            }
        );
        assert_eq!(
            before_window(
                data,
                update_version("0.1.0"),
                Ok(Target::AppImage(PathBuf::from("/opt/eve.AppImage")))
            )
            .0,
            BeforeWindow::Run {
                notices: Vec::new(),
                first_start: false,
            }
        );
    }

    #[cfg(target_os = "macos")]
    fn make_mac_bundle(bundle: &Path, marker: &str) {
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;

        let contents = bundle.join("Contents");
        fs::create_dir_all(contents.join("MacOS")).expect("the bundle folders");
        fs::create_dir_all(contents.join("Resources")).expect("the resources folder");
        fs::write(
            contents.join("Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>eve-means-of-profit</string>
<key>CFBundleIdentifier</key><string>test.example.eve</string>
<key>CFBundleName</key><string>EVE</string>
<key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>
"#,
        )
        .expect("Info.plist is written");
        let program = contents.join("MacOS/eve-means-of-profit");
        fs::copy("/usr/bin/true", &program).expect("the program copy");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("the program mode");
        fs::write(contents.join("Resources/marker.txt"), marker).expect("the marker is written");
        let output = Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .arg(bundle)
            .output()
            .expect("codesign runs");
        assert!(
            output.status.success(),
            "codesign failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_failed_first_start_with_a_mac_app_rolls_back_and_the_old_version_says_so() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path();
        let bundle = data.join("Applications/EVE Means of Profit.app");
        let previous = data.join("update/previous");
        make_mac_bundle(&previous.join("EVE Means of Profit.app"), "old");
        fs::create_dir_all(bundle.parent().expect("the applications folder"))
            .expect("the applications folder is created");
        make_mac_bundle(&bundle, "new");
        let update = data.join("update");
        pending::write(&update, &note(&bundle, pending::Stage::Starting, false))
            .expect("the note is written");
        write_database(&update.join("previous/user.sqlite"), "old");
        write_database(&data.join(USER_DB), "new");

        let (before, update_lock) = before_window(
            data,
            update_version("0.2.0"),
            Ok(Target::MacApp(bundle.clone())),
        );
        assert_eq!(
            before,
            BeforeWindow::Exit {
                start: bundle.clone(),
            }
        );
        drop(update_lock);
        assert_eq!(
            fs::read_to_string(bundle.join("Contents/Resources/marker.txt"))
                .expect("the old marker"),
            "old"
        );
        assert_eq!(database_marker(&data.join(USER_DB)).as_deref(), Some("old"));
        let rolled_back = pending::read(&update)
            .expect("the note is read")
            .expect("a note is left");
        assert_eq!(rolled_back.stage, pending::Stage::RolledBack);
        assert!(!rolled_back.restart);

        assert_eq!(
            before_window(data, update_version("0.1.0"), Ok(Target::MacApp(bundle))).0,
            BeforeWindow::Run {
                notices: vec![Notice::info(
                    "Version 0.2.0 did not start, so the app went back to 0.1.0."
                )],
                first_start: false,
            }
        );
        assert_eq!(pending::read(&update), Ok(None));
    }

    #[test]
    fn roll_back_restores_the_kept_database_and_keeps_the_newer_one_set_aside() {
        let (_dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        pending::write(&update, &note(&program, pending::Stage::Starting, false))
            .expect("the note is written");
        let kept = update.join("previous/user.sqlite");
        {
            let conn = Connection::open(&kept).expect("the kept database opens");
            conn.execute_batch(
                "CREATE TABLE kept (value TEXT NOT NULL);
                 INSERT INTO kept (value) VALUES ('first'), ('second'), ('third');",
            )
            .expect("the kept rows");
        }
        let live = data.join(USER_DB);
        crashed_database_pair(&data.join("crashed-source.sqlite"), &live);

        let (before, update_lock) = before_window(
            &data,
            update_version("0.2.0"),
            Ok(Target::AppImage(program.clone())),
        );
        assert_eq!(
            before,
            BeforeWindow::Exit {
                start: program.clone(),
            }
        );
        drop(update_lock);

        assert_eq!(fs::read(&program).expect("the program"), b"old");
        assert!(!sidecar_path(&live, "-journal").exists());
        let conn = Connection::open(&live).expect("the restored database opens");
        let integrity: String = conn
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .expect("integrity check");
        assert_eq!(integrity, "ok");
        let mut stmt = conn
            .prepare("SELECT value FROM kept ORDER BY rowid")
            .expect("kept select");
        let rows: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .expect("kept query")
            .collect::<rusqlite::Result<Vec<_>>>()
            .expect("kept rows");
        assert_eq!(rows, ["first", "second", "third"]);
        drop(stmt);
        drop(conn);

        let replaced = update.join("replaced/user.sqlite");
        assert!(
            sidecar_path(&replaced, "-journal").exists(),
            "the newer database's journal is beside it"
        );
        assert_committed_database(&replaced);
    }

    #[test]
    fn a_missing_kept_program_keeps_the_live_database_and_clears_the_note_after_one_frame() {
        let (dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        pending::write(
            &update,
            &startup_note(&program, pending::Stage::Starting, false),
        )
        .expect("the note is written");
        write_database(&update.join("previous/user.sqlite"), "kept");
        fs::remove_file(update.join("previous/eve.AppImage")).expect("the kept program is missing");
        write_database(&data.join(USER_DB), "live");
        let live = data.join(USER_DB);
        let live_before = fs::read(&live).expect("the live database");

        let (before, update_lock) = before_window(
            &data,
            running_version(),
            Ok(Target::AppImage(program.clone())),
        );
        let BeforeWindow::Run {
            notices,
            first_start,
        } = before
        else {
            panic!("a failed roll-back opens the window");
        };
        assert!(first_start);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].level, status::Level::Error);
        assert!(notices[0].text.starts_with("Update: "));
        assert_eq!(fs::read(&live).expect("the live database"), live_before);
        assert_eq!(
            pending::read(&update)
                .expect("the note is read")
                .map(|note| note.stage),
            Some(pending::Stage::Starting)
        );

        let ctx = Context::default();
        let mut app =
            App::new(&ctx, config(data.clone(), dir.path().join("cache"))).expect("the app starts");
        app.clear_update_note_after_first_frame(update_lock);
        run_frame(&ctx, &mut app);
        assert_eq!(pending::read(&update), Ok(None));

        let (before, next_lock) =
            before_window(&data, running_version(), Ok(Target::AppImage(program)));
        assert_eq!(
            before,
            BeforeWindow::Run {
                notices: Vec::new(),
                first_start: false,
            }
        );
        assert!(next_lock.is_none());
        assert_eq!(fs::read(&live).expect("the live database"), live_before);
    }

    #[test]
    fn a_temporary_database_copy_that_cannot_be_made_leaves_the_update_alone() {
        let (_dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        pending::write(&update, &note(&program, pending::Stage::Starting, false))
            .expect("the note is written");
        write_database(&update.join("previous/user.sqlite"), "kept");
        write_database(&data.join(USER_DB), "live");
        let live = data.join(USER_DB);
        let temporary = restored_database_temp(&data);
        fs::create_dir(&temporary).expect("the obstacle folder");
        let live_before = fs::read(&live).expect("the live database");
        let program_before = fs::read(&program).expect("the program");
        let kept_before = fs::read(update.join("previous/user.sqlite")).expect("the kept");
        let note_before = fs::read(update.join(pending::PENDING_FILE)).expect("the note");

        let (before, update_lock) = before_window(
            &data,
            update_version("0.2.0"),
            Ok(Target::AppImage(program.clone())),
        );
        let BeforeWindow::Run {
            notices,
            first_start,
        } = before
        else {
            panic!("a failed roll-back opens the window");
        };
        assert!(first_start);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].level, status::Level::Error);
        assert!(notices[0].text.starts_with("Update: "));
        assert_eq!(fs::read(&program).expect("the program"), program_before);
        assert_eq!(fs::read(&live).expect("the live database"), live_before);
        assert_eq!(
            fs::read(update.join("previous/user.sqlite")).expect("the kept"),
            kept_before
        );
        assert_eq!(
            fs::read(update.join(pending::PENDING_FILE)).expect("the note"),
            note_before
        );
        assert!(temporary.is_dir());
        assert!(!sidecar_path(&temporary, ".tmp").exists());
        drop(update_lock);
    }

    #[test]
    fn a_held_update_lock_stops_the_second_copy_without_touching_any_file() {
        let (_dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        pending::write(&update, &note(&program, pending::Stage::Starting, false))
            .expect("the note is written");
        write_database(&update.join("previous/user.sqlite"), "kept");
        write_database(&data.join(USER_DB), "live");
        let held = hold_update_lock(&data);
        let before_files = snapshot_tree(&data);

        let (before, update_lock) = before_window_waiting(
            &data,
            update_version("0.2.0"),
            Ok(Target::AppImage(program)),
            3,
            &mut || {},
        );

        assert_eq!(
            before,
            BeforeWindow::Stop {
                text: "EVE Means of Profit is still finishing an update. Wait for its window."
                    .to_owned(),
            }
        );
        assert!(update_lock.is_none());
        assert_eq!(snapshot_tree(&data), before_files);
        assert_eq!(
            pending::read(&update)
                .expect("the note is read")
                .map(|note| note.stage),
            Some(pending::Stage::Starting)
        );
        drop(held);
    }

    #[test]
    fn a_lock_let_go_during_the_wait_with_the_note_cleared_starts_the_program() {
        let (_dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        pending::write(&update, &note(&program, pending::Stage::Starting, false))
            .expect("the note is written");
        write_database(&update.join("previous/user.sqlite"), "kept");
        write_database(&data.join(USER_DB), "live");
        let live = data.join(USER_DB);
        let live_before = fs::read(&live).expect("the live database");
        let mut held = Some(hold_update_lock(&data));
        let before_files = snapshot_tree(&data);
        let mut waited = 0;

        let (before, update_lock) = before_window_waiting(
            &data,
            update_version("0.2.0"),
            Ok(Target::AppImage(program.clone())),
            5,
            &mut || {
                waited += 1;
                pending::clear(&update).expect("the other copy clears the note");
                drop(held.take());
            },
        );

        assert_eq!(waited, 1);
        assert_eq!(before, BeforeWindow::Exit { start: program });
        assert!(update_lock.is_some());
        drop(update_lock);
        assert_eq!(pending::read(&update), Ok(None));
        let note_path = update.join(pending::PENDING_FILE);
        let expected: Vec<(PathBuf, Vec<u8>)> = before_files
            .into_iter()
            .filter(|(path, _)| path != &note_path)
            .collect();
        assert_eq!(snapshot_tree(&data), expected);
        assert_eq!(fs::read(&live).expect("the live database"), live_before);
    }

    #[test]
    fn a_waited_start_with_a_rolled_back_note_leaves_the_note_and_files_alone() {
        let (_dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        pending::write(&update, &note(&program, pending::Stage::RolledBack, false))
            .expect("the note is written");
        let mut held = Some(hold_update_lock(&data));
        let before_files = snapshot_tree(&data);

        let (before, update_lock) = before_window_waiting(
            &data,
            update_version("0.2.0"),
            Ok(Target::AppImage(program.clone())),
            5,
            &mut || drop(held.take()),
        );

        assert_eq!(before, BeforeWindow::Exit { start: program });
        assert!(update_lock.is_some());
        assert_eq!(snapshot_tree(&data), before_files);
        let kept = pending::read(&update)
            .expect("the note is read")
            .expect("the note stays");
        assert_eq!(kept.stage, pending::Stage::RolledBack);
        assert!(!kept.restart);
    }

    #[test]
    fn three_waited_starts_of_the_failed_version_leave_a_going_back_note_alone() {
        let state = build_roll_back_state(RollBackPoint::Rename);
        let live = state.data.join(USER_DB);
        let note_path = state.update.join(pending::PENDING_FILE);
        let note_before = fs::read(&note_path).expect("the note");
        let live_before = fs::read(&live).expect("the restored database");
        let mut held_file = Some(hold_update_lock(&state.data));
        let mut held_lock: Option<UpdateLock> = None;

        for _ in 0..3 {
            let (before, update_lock) = before_window_waiting(
                &state.data,
                update_version("0.2.0"),
                Ok(Target::AppImage(state.program.clone())),
                3,
                &mut || {
                    drop(held_file.take());
                    drop(held_lock.take());
                },
            );
            assert_eq!(
                before,
                BeforeWindow::Exit {
                    start: state.program.clone(),
                }
            );
            assert_eq!(fs::read(&note_path).expect("the note"), note_before);
            assert_eq!(fs::read(&live).expect("the restored database"), live_before);
            held_lock = Some(update_lock.expect("the waited start holds the lock"));
        }
        drop(held_lock);
    }

    #[test]
    fn a_waited_start_with_a_target_error_goes_on_as_today() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path();
        let update = data.join("update");
        pending::write(
            &update,
            &note(
                Path::new("/Applications/EVE.app"),
                pending::Stage::Installed,
                false,
            ),
        )
        .expect("the note is written");
        let mut held = Some(hold_update_lock(data));

        let (before, update_lock) = before_window_waiting(
            data,
            update_version("0.3.0"),
            Err(UpdateError::MoveToApplications),
            5,
            &mut || drop(held.take()),
        );

        assert_eq!(
            before,
            BeforeWindow::Run {
                notices: vec![Notice::info(
                    "Move EVE Means of Profit to the Applications folder. Updates do not work from here."
                )],
                first_start: false,
            }
        );
        assert!(update_lock.is_none());
        assert_eq!(pending::read(&update), Ok(None));
    }

    #[test]
    fn a_note_that_cannot_be_cleared_is_reported_once_and_retried_until_it_clears() {
        let (dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        pending::write(
            &update,
            &startup_note(&program, pending::Stage::Installed, false),
        )
        .expect("the note is written");
        write_database(&data.join(USER_DB), "live");
        let (before, update_lock) =
            before_window(&data, running_version(), Ok(Target::AppImage(program)));
        assert_eq!(
            before,
            BeforeWindow::Run {
                notices: Vec::new(),
                first_start: true,
            }
        );
        drop(update_lock);
        let note_path = update.join(pending::PENDING_FILE);
        let note_bytes = fs::read(&note_path).expect("the note");
        fs::remove_file(&note_path).expect("the note is removed");
        fs::create_dir(&note_path).expect("the obstacle folder");
        fs::write(note_path.join("blocker"), b"x").expect("the obstacle is non-empty");

        let ctx = Context::default();
        let mut app =
            App::new(&ctx, config(data, dir.path().join("cache"))).expect("the app starts");
        app.clear_update_note_after_first_frame(None);
        for frame in 0..3 {
            run_frame(&ctx, &mut app);
            let update_errors = app
                .shared
                .notices
                .iter()
                .filter(|notice| {
                    notice.level == status::Level::Error && notice.text.starts_with("Update: ")
                })
                .count();
            assert_eq!(update_errors, 1, "frame {frame}");
        }
        fs::remove_dir_all(&note_path).expect("the obstacle is gone");
        fs::write(&note_path, &note_bytes).expect("a real note is back");

        run_frame(&ctx, &mut app);
        assert_eq!(pending::read(&update), Ok(None));
        let update_errors = app
            .shared
            .notices
            .iter()
            .filter(|notice| {
                notice.level == status::Level::Error && notice.text.starts_with("Update: ")
            })
            .count();
        assert_eq!(update_errors, 1);
    }

    #[test]
    fn a_first_start_without_a_database_removes_an_older_kept_one() {
        for empty in [false, true] {
            let (_dir, data, program) = update_folder_with_a_kept_program();
            let update = data.join("update");
            pending::write(&update, &note(&program, pending::Stage::Installed, false))
                .expect("the note is written");
            let kept = update.join("previous/user.sqlite");
            write_database(&kept, "stale");
            if empty {
                fs::write(data.join(USER_DB), b"").expect("an empty database");
            }

            let (before, update_lock) = before_window(
                &data,
                update_version("0.2.0"),
                Ok(Target::AppImage(program)),
            );
            assert_eq!(
                before,
                BeforeWindow::Run {
                    notices: Vec::new(),
                    first_start: true,
                }
            );
            assert!(!kept.exists(), "no older kept database is left");
            drop(update_lock);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_install_brings_the_live_database_and_journal_back() {
        use std::os::unix::fs::PermissionsExt;

        if running_as_root() {
            println!("skipping the read-only folder test: root ignores file modes");
            return;
        }
        let (_dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        pending::write(&update, &note(&program, pending::Stage::Starting, false))
            .expect("the note is written");
        write_database(&update.join("previous/user.sqlite"), "kept");
        let live = data.join(USER_DB);
        crashed_database_pair(&data.join("crashed-source.sqlite"), &live);
        let journal = sidecar_path(&live, "-journal");
        let live_before = fs::read(&live).expect("the live database");
        let journal_before = fs::read(&journal).expect("the live journal");
        let folder = program.parent().expect("the apps folder").to_path_buf();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o555))
            .expect("the program folder is read-only");

        let (before, update_lock) = before_window(
            &data,
            update_version("0.2.0"),
            Ok(Target::AppImage(program.clone())),
        );
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755))
            .expect("the program folder is writable again");
        let BeforeWindow::Run {
            notices,
            first_start,
        } = before
        else {
            panic!("a failed roll-back opens the window");
        };
        assert!(first_start);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].level, status::Level::Error);
        assert!(notices[0].text.starts_with("Update: "));
        assert_eq!(fs::read(&program).expect("the program"), b"new");
        assert_eq!(fs::read(&live).expect("the live database"), live_before);
        assert_eq!(
            fs::read(&journal).expect("the live journal"),
            journal_before
        );
        assert!(!update.join("replaced").exists());
        let temporary = restored_database_temp(&data);
        assert!(!temporary.exists());
        assert!(!sidecar_path(&temporary, ".tmp").exists());
        drop(update_lock);
    }

    #[test]
    fn roll_back_finishes_when_the_live_database_was_already_set_aside() {
        let (_dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        pending::write(&update, &note(&program, pending::Stage::GoingBack, false))
            .expect("the note is written");
        write_database(&update.join("previous/user.sqlite"), "kept");
        let live = data.join(USER_DB);
        crashed_database_pair(&data.join("crashed-source.sqlite"), &live);
        let replaced_folder = update.join("replaced");
        fs::create_dir_all(&replaced_folder).expect("the replaced folder");
        let replaced = replaced_folder.join(USER_DB);
        fs::rename(&live, &replaced).expect("the live database is set aside");
        let live_journal = sidecar_path(&live, "-journal");
        assert!(
            live_journal.exists(),
            "the journal waits beside the missing database"
        );

        let (before, update_lock) = before_window(
            &data,
            update_version("0.2.0"),
            Ok(Target::AppImage(program.clone())),
        );
        assert_eq!(
            before,
            BeforeWindow::Exit {
                start: program.clone(),
            }
        );
        drop(update_lock);

        assert!(
            !live_journal.exists(),
            "the journal moved beside the set-aside database"
        );
        assert!(sidecar_path(&replaced, "-journal").exists());
        assert_eq!(fs::read(&program).expect("the program"), b"old");
        assert_eq!(database_marker(&live).as_deref(), Some("kept"));
        assert_committed_database(&replaced);
        let rolled_back = pending::read(&update)
            .expect("the note is read")
            .expect("a note is left");
        assert_eq!(rolled_back.stage, pending::Stage::RolledBack);
    }

    #[test]
    fn a_failed_copy_after_going_back_moves_the_live_journal_beside_the_set_aside_database() {
        let state = build_roll_back_state(RollBackPoint::DatabaseMoved);
        let live = state.data.join(USER_DB);
        let replaced_folder = state.update.join("replaced");
        let replaced = replaced_folder.join(USER_DB);
        let live_journal = sidecar_path(&live, "-journal");
        let replaced_journal = sidecar_path(&replaced, "-journal");
        let temporary = restored_database_temp(&state.data);
        fs::remove_file(&temporary).expect("the temporary copy is removed");
        fs::create_dir(&temporary).expect("the obstacle folder");
        fs::write(temporary.join("blocker"), b"x").expect("the obstacle is non-empty");
        let note_path = state.update.join(pending::PENDING_FILE);
        let note_before = fs::read(&note_path).expect("the note");

        let (before, update_lock) = before_window(
            &state.data,
            update_version("0.1.0"),
            Ok(Target::AppImage(state.program.clone())),
        );
        assert_eq!(
            before,
            BeforeWindow::Stop {
                text: bring_back_failed_text(&state.update),
            }
        );
        assert!(update_lock.is_none());
        assert_eq!(fs::read(&note_path).expect("the note stays"), note_before);
        assert_eq!(
            pending::read(&state.update)
                .expect("the note is read")
                .map(|note| note.stage),
            Some(pending::Stage::GoingBack)
        );
        assert_eq!(
            fs::read(&replaced_journal).expect("the set-aside journal"),
            state.newest_journal
        );
        assert!(!live_journal.exists());

        fs::remove_dir_all(&temporary).expect("the obstacle is gone");
        wait_for_free_lock(&state.update);
        let (before, update_lock) = before_window(
            &state.data,
            update_version("0.1.0"),
            Ok(Target::AppImage(state.program.clone())),
        );
        assert_eq!(
            before,
            BeforeWindow::Run {
                notices: vec![Notice::info(
                    "Version 0.2.0 did not start, so the app went back to 0.1.0."
                )],
                first_start: false,
            }
        );
        assert!(update_lock.is_none());
        assert_eq!(pending::read(&state.update), Ok(None));
        assert_kept_database(&live);
    }

    #[test]
    fn roll_back_with_the_kept_database_missing_puts_the_newest_database_back() {
        let state = build_roll_back_state(RollBackPoint::Journals);
        let live = state.data.join(USER_DB);
        let kept = state.update.join("previous").join(USER_DB);
        fs::remove_file(&kept).expect("the kept database is gone");
        let (before, update_lock) = before_window(
            &state.data,
            update_version("0.2.0"),
            Ok(Target::AppImage(state.program.clone())),
        );
        let BeforeWindow::Run {
            notices,
            first_start,
        } = before
        else {
            panic!("a failed roll-back opens the window");
        };
        assert!(first_start);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].level, status::Level::Error);
        assert_eq!(
            notices[0].text,
            format!(
                "Update: {}",
                UpdateError::Io(format!("{}: the kept database is missing", kept.display()))
            )
        );
        drop(update_lock);

        assert_eq!(fs::read(&state.program).expect("the program"), b"new");
        assert_eq!(fs::read(&live).expect("the live database"), state.newest_db);
        assert_eq!(
            fs::read(sidecar_path(&live, "-journal")).expect("the live journal"),
            state.newest_journal
        );
        assert!(!state.update.join("replaced").exists());
    }

    #[test]
    fn clearing_after_the_first_frame_leaves_other_notes_untouched() {
        let (dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        write_database(&data.join(USER_DB), "live");
        let ctx = Context::default();
        let mut app =
            App::new(&ctx, config(data, dir.path().join("cache"))).expect("the app starts");
        for untouched in [
            note(&program, pending::Stage::Installed, false),
            startup_note(&program, pending::Stage::Installed, false),
            note(&program, pending::Stage::Starting, false),
        ] {
            pending::write(&update, &untouched).expect("the other note is written");
            let note_path = update.join(pending::PENDING_FILE);
            let note_before = fs::read(&note_path).expect("the other note");
            app.clear_update_note_after_first_frame(None);
            run_frame(&ctx, &mut app);
            assert_eq!(fs::read(&note_path).expect("the other note"), note_before);
            assert_eq!(pending::read(&update), Ok(Some(untouched)));
        }
    }

    #[test]
    fn roll_back_finishes_from_every_kill_point() {
        for point in ROLL_BACK_POINTS {
            let state = build_roll_back_state(point);
            let live = state.data.join(USER_DB);
            let replaced = state.update.join("replaced").join(USER_DB);
            let (before, update_lock) = before_window(
                &state.data,
                update_version("0.2.0"),
                Ok(Target::AppImage(state.program.clone())),
            );
            assert_eq!(
                before,
                BeforeWindow::Exit {
                    start: state.program.clone(),
                },
                "{point:?}"
            );
            drop(update_lock);
            assert_eq!(
                fs::read(&state.program).expect("the program"),
                b"old",
                "{point:?}"
            );
            assert_kept_database(&live);
            assert!(!sidecar_path(&live, "-journal").exists(), "{point:?}");
            assert_eq!(
                fs::read(&replaced).expect("the replaced database"),
                state.newest_db,
                "{point:?}"
            );
            assert_eq!(
                fs::read(sidecar_path(&replaced, "-journal")).expect("the replaced journal"),
                state.newest_journal,
                "{point:?}"
            );
            assert_committed_database(&replaced);
            let rolled_back = pending::read(&state.update)
                .expect("the note is read")
                .expect("a note is left");
            assert_eq!(rolled_back.stage, pending::Stage::RolledBack, "{point:?}");
            assert!(!rolled_back.restart, "{point:?}");
        }
    }

    #[test]
    fn a_missing_kept_program_brings_the_newest_database_back_from_every_kill_point() {
        for point in ROLL_BACK_POINTS {
            let state = build_roll_back_state(point);
            let live = state.data.join(USER_DB);
            fs::remove_file(state.update.join("previous/eve.AppImage"))
                .expect("the kept program is missing");
            let (before, update_lock) = before_window(
                &state.data,
                update_version("0.2.0"),
                Ok(Target::AppImage(state.program.clone())),
            );
            let BeforeWindow::Run {
                notices,
                first_start,
            } = before
            else {
                panic!("{point:?}: a failed roll-back opens the window");
            };
            assert!(first_start, "{point:?}");
            assert_eq!(notices.len(), 1, "{point:?}");
            assert_eq!(notices[0].level, status::Level::Error, "{point:?}");
            assert!(notices[0].text.starts_with("Update: "), "{point:?}");
            assert!(update_lock.is_some(), "{point:?}");
            drop(update_lock);
            assert_eq!(
                fs::read(&live).expect("the live database"),
                state.newest_db,
                "{point:?}"
            );
            assert_eq!(
                fs::read(sidecar_path(&live, "-journal")).expect("the live journal"),
                state.newest_journal,
                "{point:?}"
            );
            assert_committed_database(&live);
            let replaced_folder = state.update.join("replaced");
            assert!(
                !replaced_folder.exists()
                    || fs::read_dir(&replaced_folder)
                        .expect("the replaced folder")
                        .next()
                        .is_none(),
                "{point:?}"
            );
            assert_eq!(
                pending::read(&state.update)
                    .expect("the note is read")
                    .map(|note| note.stage),
                Some(pending::Stage::GoingBack),
                "{point:?}"
            );
        }
    }

    #[test]
    fn a_plain_copy_never_rolls_back_to_a_kept_appimage() {
        let (_dir, data, appimage) = update_folder_with_a_kept_program();
        let update = data.join("update");
        let plain = data.join("apps/eve-means-of-profit");
        fs::write(&plain, b"plain").expect("the plain program");
        // The AppImage updated itself, the new version never got its window up, and now the
        // player runs a plain copy of the same version.
        pending::write(&update, &note(&appimage, pending::Stage::Starting, false))
            .expect("the note is written");

        let (before, update_lock) = before_window(
            &data,
            update_version("0.2.0"),
            Ok(Target::LinuxProgram(plain.clone())),
        );

        assert_eq!(
            before,
            BeforeWindow::Run {
                notices: Vec::new(),
                first_start: false,
            }
        );
        assert!(update_lock.is_none());
        assert_eq!(fs::read(&plain).expect("the plain program"), b"plain");
        assert_eq!(fs::read(&appimage).expect("the AppImage"), b"new");
        assert_eq!(pending::read(&update), Ok(None));
    }

    #[test]
    fn a_failed_bring_back_stops_and_the_next_start_finishes() {
        let state = build_roll_back_state(RollBackPoint::Journals);
        let live = state.data.join(USER_DB);
        let replaced_folder = state.update.join("replaced");
        let replaced = replaced_folder.join(USER_DB);
        fs::create_dir(&live).expect("the obstacle folder");
        fs::write(live.join("blocker"), b"x").expect("the obstacle is non-empty");

        let (before, update_lock) = before_window(
            &state.data,
            update_version("0.2.0"),
            Ok(Target::AppImage(state.program.clone())),
        );
        assert_eq!(
            before,
            BeforeWindow::Stop {
                text: format!(
                    "EVE Means of Profit could not finish going back to the version before. Your data is safe in {}. Close other copies of the app and start it again.",
                    replaced_folder.display()
                ),
            }
        );
        assert!(update_lock.is_none());
        assert_eq!(
            pending::read(&state.update)
                .expect("the note is read")
                .map(|note| note.stage),
            Some(pending::Stage::GoingBack)
        );
        assert_eq!(
            fs::read(&replaced).expect("the replaced database"),
            state.newest_db
        );
        assert_eq!(
            fs::read(sidecar_path(&replaced, "-journal")).expect("the replaced journal"),
            state.newest_journal
        );

        fs::remove_dir_all(&live).expect("the obstacle is gone");
        wait_for_free_lock(&state.update);
        let (before, update_lock) = before_window(
            &state.data,
            update_version("0.2.0"),
            Ok(Target::AppImage(state.program.clone())),
        );
        assert_eq!(
            before,
            BeforeWindow::Exit {
                start: state.program.clone(),
            }
        );
        drop(update_lock);
        assert_eq!(fs::read(&state.program).expect("the program"), b"old");
        assert_kept_database(&live);
        assert_eq!(
            fs::read(&replaced).expect("the replaced database"),
            state.newest_db
        );
        assert!(sidecar_path(&replaced, "-journal").exists());
        assert_committed_database(&replaced);
    }

    #[test]
    fn another_version_finishes_a_going_back_note_with_the_right_database() {
        for point in [RollBackPoint::DatabaseMoved, RollBackPoint::Journals] {
            let state = build_roll_back_state(point);
            let live = state.data.join(USER_DB);
            let (before, update_lock) = before_window(
                &state.data,
                update_version("0.3.0"),
                Ok(Target::AppImage(state.program.clone())),
            );
            assert_eq!(
                before,
                BeforeWindow::Run {
                    notices: Vec::new(),
                    first_start: false,
                },
                "Stale {point:?}"
            );
            assert!(update_lock.is_none(), "Stale {point:?}");
            assert_eq!(pending::read(&state.update), Ok(None), "Stale {point:?}");
            assert_committed_database(&live);

            let state = build_roll_back_state(point);
            let live = state.data.join(USER_DB);
            let replaced = state.update.join("replaced").join(USER_DB);
            let (before, update_lock) = before_window(
                &state.data,
                update_version("0.1.0"),
                Ok(Target::AppImage(state.program.clone())),
            );
            assert_eq!(
                before,
                BeforeWindow::Run {
                    notices: vec![Notice::info(
                        "Version 0.2.0 did not start, so the app went back to 0.1.0."
                    )],
                    first_start: false,
                },
                "CameBack {point:?}"
            );
            assert!(update_lock.is_none(), "CameBack {point:?}");
            assert_eq!(pending::read(&state.update), Ok(None), "CameBack {point:?}");
            assert_kept_database(&live);
            assert!(
                !sidecar_path(&live, "-journal").exists(),
                "CameBack {point:?}"
            );
            assert_eq!(
                fs::read(&replaced).expect("the replaced database stays"),
                state.newest_db,
                "CameBack {point:?}"
            );
            assert!(
                sidecar_path(&replaced, "-journal").exists(),
                "CameBack {point:?}"
            );
        }
    }

    #[test]
    fn a_going_back_note_that_cannot_be_finished_stops_and_keeps_the_note() {
        for running in ["0.3.0", "0.1.0"] {
            let state = build_roll_back_state(RollBackPoint::Journals);
            let live = state.data.join(USER_DB);
            fs::create_dir(&live).expect("the obstacle folder");
            fs::write(live.join("blocker"), b"x").expect("the obstacle is non-empty");
            let note_path = state.update.join(pending::PENDING_FILE);
            let note_before = fs::read(&note_path).expect("the note");

            let (before, update_lock) = before_window(
                &state.data,
                update_version(running),
                Ok(Target::AppImage(state.program.clone())),
            );

            assert_eq!(
                before,
                BeforeWindow::Stop {
                    text: bring_back_failed_text(&state.update),
                },
                "{running}"
            );
            assert!(update_lock.is_none(), "{running}");
            assert_eq!(
                fs::read(&note_path).expect("the note stays"),
                note_before,
                "{running}"
            );
            assert_eq!(
                pending::read(&state.update)
                    .expect("the note is read")
                    .map(|note| note.stage),
                Some(pending::Stage::GoingBack),
                "{running}"
            );
        }
    }

    #[test]
    fn a_going_back_note_with_no_databases_left_is_cleared() {
        for running in ["0.3.0", "0.1.0"] {
            let (_dir, data, program) = update_folder_with_a_kept_program();
            let update = data.join("update");
            pending::write(&update, &note(&program, pending::Stage::GoingBack, false))
                .expect("the note is written");

            let (before, update_lock) = before_window(
                &data,
                update_version(running),
                Ok(Target::AppImage(program)),
            );

            let expected = if running == "0.3.0" {
                BeforeWindow::Run {
                    notices: Vec::new(),
                    first_start: false,
                }
            } else {
                BeforeWindow::Run {
                    notices: vec![Notice::info(
                        "Version 0.2.0 did not start, so the app went back to 0.1.0.",
                    )],
                    first_start: false,
                }
            };
            assert_eq!(before, expected, "{running}");
            assert!(update_lock.is_none(), "{running}");
            assert_eq!(pending::read(&update), Ok(None), "{running}");
        }
    }

    #[test]
    fn an_old_replaced_set_is_not_touched_by_an_early_error_while_starting() {
        let (_dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        pending::write(&update, &note(&program, pending::Stage::Starting, false))
            .expect("the note is written");
        write_database(&update.join("previous/user.sqlite"), "kept");
        let live = data.join(USER_DB);
        write_database(&live, "live");
        fs::write(sidecar_path(&live, "-journal"), b"live-journal").expect("the live journal");
        let old_replaced_folder = update.join("replaced");
        fs::create_dir(&old_replaced_folder).expect("the old replaced folder");
        let old_replaced = old_replaced_folder.join(USER_DB);
        write_database(&old_replaced, "older-set");
        fs::write(sidecar_path(&old_replaced, "-journal"), b"older-journal")
            .expect("the old replaced journal");
        let live_before = fs::read(&live).expect("the live database");
        let live_journal_before =
            fs::read(sidecar_path(&live, "-journal")).expect("the live journal");
        let replaced_before = fs::read(&old_replaced).expect("the old replaced database");
        let replaced_journal_before =
            fs::read(sidecar_path(&old_replaced, "-journal")).expect("the old replaced journal");
        let note_path = update.join(pending::PENDING_FILE);
        let note_before = fs::read(&note_path).expect("the note");
        fs::remove_file(update.join("previous/eve.AppImage")).expect("the kept program is missing");

        let (before, update_lock) = before_window_waiting(
            &data,
            update_version("0.2.0"),
            Ok(Target::AppImage(program)),
            0,
            &mut || {},
        );

        let BeforeWindow::Run {
            notices,
            first_start,
        } = before
        else {
            panic!("an early error opens the window");
        };
        assert!(first_start);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].level, status::Level::Error);
        assert!(notices[0].text.starts_with("Update: "));
        assert!(update_lock.is_some());
        drop(update_lock);
        assert_eq!(fs::read(&live).expect("the live database"), live_before);
        assert_eq!(
            fs::read(sidecar_path(&live, "-journal")).expect("the live journal"),
            live_journal_before
        );
        assert_eq!(
            fs::read(&old_replaced).expect("the old replaced database"),
            replaced_before
        );
        assert_eq!(
            fs::read(sidecar_path(&old_replaced, "-journal")).expect("the old replaced journal"),
            replaced_journal_before
        );
        assert_eq!(fs::read(&note_path).expect("the note"), note_before);
    }

    #[test]
    fn a_last_note_that_cannot_be_written_still_starts_the_old_program_which_clears_it() {
        let state = build_roll_back_state(RollBackPoint::Install);
        let obstacle = state.update.join(format!("{}.tmp", pending::PENDING_FILE));
        fs::create_dir(&obstacle).expect("the obstacle folder");

        let (before, update_lock) = before_window(
            &state.data,
            update_version("0.2.0"),
            Ok(Target::AppImage(state.program.clone())),
        );

        assert_eq!(
            before,
            BeforeWindow::Exit {
                start: state.program.clone(),
            }
        );
        drop(update_lock);
        assert_eq!(
            pending::read(&state.update)
                .expect("the note is read")
                .map(|note| note.stage),
            Some(pending::Stage::GoingBack)
        );
        fs::remove_dir(&obstacle).expect("the obstacle is gone");

        let (before, update_lock) = before_window(
            &state.data,
            update_version("0.1.0"),
            Ok(Target::AppImage(state.program.clone())),
        );
        assert_eq!(
            before,
            BeforeWindow::Run {
                notices: vec![Notice::info(
                    "Version 0.2.0 did not start, so the app went back to 0.1.0."
                )],
                first_start: false,
            }
        );
        assert!(update_lock.is_none());
        assert_eq!(pending::read(&state.update), Ok(None));
        assert_eq!(
            pending::read_failed(&state.update),
            Some(update_version("0.2.0"))
        );
        assert_eq!(fs::read(&state.program).expect("the program"), b"old");
    }

    #[test]
    fn coming_back_works_when_the_failed_version_cannot_be_saved() {
        let (_dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        pending::write(&update, &note(&program, pending::Stage::RolledBack, true))
            .expect("the note is written");
        fs::create_dir(update.join(pending::FAILED_FILE)).expect("the obstacle folder");

        let (before, update_lock) = before_window(
            &data,
            update_version("0.1.0"),
            Ok(Target::AppImage(program)),
        );
        let BeforeWindow::Run { notices, .. } = &before else {
            panic!("the window does not open: {before:?}");
        };
        assert!(
            notices.iter().all(Notice::must_show),
            "an error may not cover the message"
        );
        assert_eq!(
            before,
            BeforeWindow::Run {
                notices: vec![Notice::info(
                    "Version 0.2.0 did not start, so the app went back to 0.1.0."
                )],
                first_start: false,
            }
        );
        assert!(update_lock.is_none());
        assert_eq!(pending::read(&update), Ok(None));
        assert_eq!(pending::read_failed(&update), None);
    }

    #[test]
    fn start_old_runs_once_then_the_same_start_is_stale() {
        let (_dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        pending::write(&update, &note(&program, pending::Stage::RolledBack, false))
            .expect("the note is written");

        let (before, update_lock) = before_window(
            &data,
            update_version("0.2.0"),
            Ok(Target::AppImage(program.clone())),
        );
        assert_eq!(
            before,
            BeforeWindow::Exit {
                start: program.clone(),
            }
        );
        assert!(update_lock.is_some());
        drop(update_lock);
        let written = pending::read(&update)
            .expect("the note is read")
            .expect("a note is left");
        assert_eq!(written.stage, pending::Stage::RolledBack);
        assert!(written.restart);

        let (before, update_lock) = before_window(
            &data,
            update_version("0.2.0"),
            Ok(Target::AppImage(program)),
        );
        assert_eq!(
            before,
            BeforeWindow::Run {
                notices: Vec::new(),
                first_start: false,
            }
        );
        assert!(update_lock.is_none());
        assert_eq!(pending::read(&update), Ok(None));
    }

    #[test]
    fn start_old_that_cannot_write_its_note_stops_with_the_error_text() {
        let (_dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        pending::write(&update, &note(&program, pending::Stage::RolledBack, false))
            .expect("the note is written");
        let obstacle = update.join(format!("{}.tmp", pending::PENDING_FILE));
        fs::create_dir(&obstacle).expect("the obstacle folder");

        let (before, update_lock) = before_window_waiting(
            &data,
            update_version("0.2.0"),
            Ok(Target::AppImage(program)),
            0,
            &mut || {},
        );

        let BeforeWindow::Stop { text } = before else {
            panic!("a failed note write stops the start");
        };
        assert!(
            text.starts_with("could not update the app's files:"),
            "{text}"
        );
        assert!(update_lock.is_none());
        assert_eq!(
            pending::read(&update)
                .expect("the note is read")
                .map(|note| note.stage),
            Some(pending::Stage::RolledBack)
        );
    }

    #[test]
    fn the_update_lock_is_held_before_the_first_frame_and_free_after_the_clearing_frame() {
        let (dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        pending::write(
            &update,
            &startup_note(&program, pending::Stage::Installed, false),
        )
        .expect("the note is written");
        write_database(&data.join(USER_DB), "kept");
        let (before, update_lock) =
            before_window(&data, running_version(), Ok(Target::AppImage(program)));
        assert_eq!(
            before,
            BeforeWindow::Run {
                notices: Vec::new(),
                first_start: true,
            }
        );
        let update_lock = update_lock.expect("the first start holds the lock");
        let lock_path = update.join(STARTING_LOCK);
        let lock_is_held = || {
            let file = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&lock_path)
                .expect("the lock file opens");
            match file.try_lock() {
                Ok(()) => false,
                Err(fs::TryLockError::WouldBlock) => true,
                Err(fs::TryLockError::Error(error)) => panic!("lock probe failed: {error}"),
            }
        };
        assert!(lock_is_held(), "the lock is held before the first frame");

        let ctx = Context::default();
        let mut app =
            App::new(&ctx, config(data, dir.path().join("cache"))).expect("the app starts");
        app.clear_update_note_after_first_frame(Some(update_lock));
        assert!(
            update.join(pending::PENDING_FILE).exists(),
            "the note waits for the frame"
        );
        assert!(lock_is_held(), "the lock is still held before the frame");
        run_frame(&ctx, &mut app);
        assert_eq!(pending::read(&update), Ok(None));
        assert!(!lock_is_held(), "the lock is free after the clearing frame");
    }

    #[test]
    fn clearing_after_the_first_frame_accepts_a_going_back_note() {
        let (dir, data, program) = update_folder_with_a_kept_program();
        let update = data.join("update");
        pending::write(
            &update,
            &startup_note(&program, pending::Stage::GoingBack, false),
        )
        .expect("the note is written");
        write_database(&data.join(USER_DB), "live");
        let ctx = Context::default();
        let mut app =
            App::new(&ctx, config(data, dir.path().join("cache"))).expect("the app starts");
        app.clear_update_note_after_first_frame(None);
        run_frame(&ctx, &mut app);
        assert_eq!(pending::read(&update), Ok(None));
    }

    #[test]
    fn a_left_over_windows_old_file_is_removed_on_an_ordinary_start_and_after_coming_back() {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().to_path_buf();
        let apps = data.join("apps");
        fs::create_dir_all(&apps).expect("the apps folder");
        let program = apps.join("eve.exe");
        fs::write(&program, b"old").expect("the program");
        let old_file = apps.join(".eve.exe.old");
        fs::write(&old_file, b"older").expect("the old file");

        let (before, update_lock) = before_window_waiting(
            &data,
            update_version("0.1.0"),
            Ok(Target::Windows(program.clone())),
            0,
            &mut || {},
        );
        assert_eq!(
            before,
            BeforeWindow::Run {
                notices: Vec::new(),
                first_start: false,
            }
        );
        assert!(update_lock.is_none());
        assert!(!old_file.exists());

        let update = data.join("update");
        pending::write(&update, &note(&program, pending::Stage::RolledBack, false))
            .expect("the note is written");
        fs::write(&old_file, b"older").expect("the old file is back");
        let (before, update_lock) = before_window_waiting(
            &data,
            update_version("0.1.0"),
            Ok(Target::Windows(program)),
            0,
            &mut || {},
        );
        assert_eq!(
            before,
            BeforeWindow::Run {
                notices: vec![Notice::info(
                    "Version 0.2.0 did not start, so the app went back to 0.1.0."
                )],
                first_start: false,
            }
        );
        assert!(update_lock.is_none());
        assert!(!old_file.exists());
        assert_eq!(pending::read(&update), Ok(None));
    }

    /// When the window opens by itself, and the checks of an app left open.
    mod whats_new_opening {
        use std::io::Write;
        use std::ops::ControlFlow;
        use std::path::Path;
        use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex, PoisonError};
        use std::thread;
        use std::time::{Duration, Instant};

        use egui::vec2;
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        use mop_market::error::MarketError;
        use mop_market::fuzzwork::{BytesHttp, BytesResponse};
        use mop_sde::{Fetch, FetchError};
        use mop_update::{Version, github, pending};
        use tempfile::TempDir;

        use crate::first_run::Startup;
        use crate::session::NoEve;
        use crate::status::Action;
        use crate::{App, AppConfig, VERSION_CHECK_SECS, WHATS_NEW_OPENED, update_folder};

        const NOW: i64 = 1_000_000;
        const SAME: &str = concat!("v", env!("CARGO_PKG_VERSION"));
        const NEWER: &str = "v9.0.0";

        /// A GitHub whose newest release is `tag`; it counts the version checks it was asked.
        #[derive(Clone)]
        struct Github {
            tag: Arc<Mutex<&'static str>>,
            asked: Arc<AtomicUsize>,
        }

        impl Fetch for Github {
            fn get_text(&self, url: &str) -> Result<String, FetchError> {
                if url != github::LATEST_URL {
                    return Err(FetchError::Http { status: 503 });
                }
                self.asked.fetch_add(1, Ordering::SeqCst);
                let tag = *self.tag.lock().unwrap_or_else(PoisonError::into_inner);
                Ok(format!(
                    r#"{{"tag_name":"{tag}","body":"Faster Today page.","assets":[]}}"#
                ))
            }

            fn download(
                &self,
                _url: &str,
                _dest: &mut dyn Write,
                _progress: &mut dyn FnMut(u64, Option<u64>) -> ControlFlow<()>,
            ) -> Result<u64, FetchError> {
                Err(FetchError::Http { status: 503 })
            }
        }

        struct NoPrices;

        impl BytesHttp for NoPrices {
            fn get_bytes(
                &self,
                _url: &str,
                _if_none_match: Option<&str>,
            ) -> Result<BytesResponse, MarketError> {
                Err(MarketError::Network("not in these tests".to_owned()))
            }
        }

        /// An app on the pages, on a folder that outlives it, with a clock the test turns.
        struct Run {
            harness: Harness<'static, App>,
            github: Github,
            clock: Arc<AtomicI64>,
        }

        impl Run {
            fn start(dir: &Path, tag: &'static str) -> Self {
                let github = Github {
                    tag: Arc::new(Mutex::new(tag)),
                    asked: Arc::default(),
                };
                let clock = Arc::new(AtomicI64::new(NOW));
                let turned = Arc::clone(&clock);
                let config = AppConfig {
                    data_dir: dir.join("data"),
                    cache_dir: dir.join("cache"),
                    fetch: Box::new(github.clone()),
                    clock: Box::new(move || turned.load(Ordering::SeqCst)),
                    eve: Box::new(NoEve),
                    market: Box::new(NoPrices),
                };
                let mut harness = Harness::builder()
                    .with_size(vec2(1280.0, 720.0))
                    .build_eframe(move |cc| {
                        App::new(&cc.egui_ctx, config).expect("the app starts")
                    });
                // There is no game data, so the first run fails; these tests are about the pages.
                let deadline = Instant::now() + Duration::from_secs(10);
                while !matches!(harness.state().startup, Startup::Failed(_)) {
                    assert!(Instant::now() < deadline, "the start ends");
                    harness.run_steps(1);
                    thread::sleep(Duration::from_millis(1));
                }
                harness.state_mut().startup = Startup::Ready;
                harness.state_mut().shared.notices.clear();
                Self {
                    harness,
                    github,
                    clock,
                }
            }

            /// Runs frames until no version check runs, then a few more.
            fn settle(&mut self) {
                let deadline = Instant::now() + Duration::from_secs(10);
                self.harness.run_steps(1);
                while self.harness.state().version_check.running {
                    assert!(Instant::now() < deadline, "the check answers");
                    self.harness.run_steps(1);
                    thread::sleep(Duration::from_millis(1));
                }
                self.harness.run_steps(3);
            }

            fn check_at_start(&mut self) {
                self.harness.state_mut().check_for_new_version_at_start();
                self.settle();
            }

            fn pass(&mut self, seconds: i64) {
                self.clock.fetch_add(seconds, Ordering::SeqCst);
                self.settle();
            }

            fn asked(&self) -> usize {
                self.github.asked.load(Ordering::SeqCst)
            }

            fn open(&self) -> bool {
                self.harness.query_by_label("Later").is_some()
            }

            /// The new-version messages on the bottom line, and how often each was said.
            fn news(&self) -> Vec<u32> {
                self.harness
                    .state()
                    .shared
                    .notices
                    .iter()
                    .filter(|notice| notice.action == Some(Action::WhatsNew))
                    .map(crate::status::Notice::times)
                    .collect()
            }

            fn opened_setting(&self) -> Option<String> {
                self.harness
                    .state()
                    .shared
                    .store
                    .setting(WHATS_NEW_OPENED)
                    .expect("the setting reads")
            }
        }

        #[test]
        fn the_window_opens_by_itself_once_and_not_again_at_the_next_start() {
            let dir = TempDir::new().expect("a temp folder");
            let mut first = Run::start(dir.path(), NEWER);
            first.check_at_start();
            assert!(first.open());
            assert_eq!(first.news(), [1]);
            assert_eq!(first.opened_setting().as_deref(), Some("9.0.0"));
            first.harness.get_by_label("Later").click();
            first.harness.run_steps(3);
            assert!(!first.open());
            // The player's own check answers and leaves the window closed.
            first.harness.state_mut().check_for_new_version(true);
            first.settle();
            assert!(!first.open());
            drop(first);

            let mut second = Run::start(dir.path(), NEWER);
            second.check_at_start();
            assert!(!second.open());
            assert_eq!(second.news(), [1], "the bottom line says it at every start");
        }

        #[test]
        fn a_later_check_leaves_the_open_window_as_it_is() {
            let dir = TempDir::new().expect("a temp folder");
            let mut run = Run::start(dir.path(), NEWER);
            run.check_at_start();
            *run.github
                .tag
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = "v9.1.0";
            run.pass(VERSION_CHECK_SECS);
            assert_eq!(run.news(), [1, 1], "the bottom line names the newer one");
            assert!(run.harness.query_by_label("Update to 9.0.0").is_some());
            assert!(run.harness.query_by_label("Update to 9.1.0").is_none());
        }

        #[test]
        fn the_window_waits_for_the_pages() {
            let dir = TempDir::new().expect("a temp folder");
            let mut run = Run::start(dir.path(), NEWER);
            run.harness.state_mut().startup = Startup::Downloading {
                build: 1,
                done: 0,
                total: None,
            };
            run.check_at_start();
            assert!(!run.open());
            assert_eq!(run.opened_setting(), None);
            run.harness.state_mut().startup = Startup::Ready;
            run.harness.run_steps(3);
            assert!(run.open());
        }

        #[test]
        fn a_version_that_failed_to_start_never_opens_by_itself() {
            let dir = TempDir::new().expect("a temp folder");
            let mut run = Run::start(dir.path(), NEWER);
            let failed = Version::parse("9.0.0").expect("the version parses");
            pending::write_failed(&update_folder(&run.harness.state().shared.data_dir), failed)
                .expect("the note is written");
            run.check_at_start();
            assert!(!run.open());
            // It is not announced by itself either, as before.
            assert_eq!(run.news(), Vec::<u32>::new());
            // The player's own check names it and still leaves the window closed.
            run.harness.state_mut().check_for_new_version(true);
            run.settle();
            assert_eq!(run.news(), [1]);
            assert!(!run.open());
        }

        #[test]
        fn an_app_left_open_checks_every_six_hours_and_only_tells_the_bottom_line() {
            let dir = TempDir::new().expect("a temp folder");
            let mut run = Run::start(dir.path(), SAME);
            run.check_at_start();
            assert_eq!(run.asked(), 1);
            run.pass(VERSION_CHECK_SECS - 1);
            assert_eq!(run.asked(), 1);
            run.pass(1);
            assert_eq!(run.asked(), 2);
            assert_eq!(run.news(), Vec::<u32>::new());

            *run.github.tag.lock().expect("the tag") = NEWER;
            run.pass(VERSION_CHECK_SECS);
            assert_eq!(run.asked(), 3);
            assert_eq!(run.news(), [1]);
            assert!(!run.open());
            run.pass(VERSION_CHECK_SECS);
            assert_eq!(run.asked(), 4);
            assert_eq!(run.news(), [1], "the same version is not said again");
            assert!(!run.open());
            assert_eq!(run.opened_setting(), None);
            drop(run);

            let mut next = Run::start(dir.path(), NEWER);
            next.check_at_start();
            assert!(next.open(), "the window opens at the next start");
        }

        #[test]
        fn an_app_left_open_does_not_check_while_the_start_check_is_off() {
            let dir = TempDir::new().expect("a temp folder");
            let mut run = Run::start(dir.path(), NEWER);
            run.harness
                .state_mut()
                .shared
                .store
                .set_setting("new_version_check", "0")
                .expect("the setting saves");
            run.check_at_start();
            run.pass(VERSION_CHECK_SECS);
            run.pass(VERSION_CHECK_SECS);
            assert_eq!(run.asked(), 0);
            assert!(!run.open());
        }
    }
}
