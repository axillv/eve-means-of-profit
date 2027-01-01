//! Tests of the start after an update that reads other game data: who gets the welcome, what the
//! download screen says, and the net worth point that waits for the data.

use std::collections::BTreeSet;
use std::io::{Cursor, Write};
use std::ops::ControlFlow;
use std::thread;
use std::time::{Duration, Instant};

use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use mop_core::money::Money;
use mop_esi::character_data::{CharacterData, Fetched, Kind, Refreshed};
use mop_esi::characters::{Character, Login};
use mop_esi::error::EsiError;
use mop_esi::places::{NamingReport, StructureNames};
use mop_market::error::MarketError;
use mop_market::fuzzwork::{BytesHttp, BytesResponse};
use mop_sde::{Fetch, FetchError, LATEST_URL};
use tempfile::TempDir;

use super::*;
use crate::session::{NoEve, PendingLogin};
use crate::status::Level;

const NOW: i64 = 1_000_000;
const CHARACTER: u64 = 90_000_001;
const RETURNING_HINT: &str =
    "This version needs new game data. Your characters and settings are kept.";
const NEW_PLAYER_HINT: &str =
    "When the game data is ready, try without logging in or import from jEve.";

/// Holds its waiters until the sender is dropped.
struct Gate(Receiver<()>);

impl Gate {
    fn new() -> (Sender<()>, Self) {
        let (open, wait) = mpsc::channel();
        (open, Self(wait))
    }

    fn wait(&self) {
        // Nothing is ever sent: the wait ends when the test drops the sender.
        assert!(self.0.recv().is_err(), "nothing is sent through a gate");
    }
}

/// CCP's server with the small test game data, whose download waits at a gate.
struct GameData {
    gate: Gate,
}

impl Fetch for GameData {
    fn get_text(&self, url: &str) -> Result<String, FetchError> {
        if url != LATEST_URL {
            return Err(FetchError::Http { status: 503 });
        }
        Ok(concat!(
            r#"{"_key": "sde", "buildNumber": 3607705, "#,
            r#""releaseDate": "2026-10-12T11:08:38Z"}"#
        )
        .to_owned())
    }

    fn download(
        &self,
        _url: &str,
        dest: &mut dyn Write,
        progress: &mut dyn FnMut(u64, Option<u64>) -> ControlFlow<()>,
    ) -> Result<u64, FetchError> {
        self.gate.wait();
        let zip = fixture_zip();
        let length = zip.len().try_into().unwrap_or(u64::MAX);
        if progress(0, Some(length)).is_break() {
            return Err(FetchError::Cancelled);
        }
        if dest.write_all(&zip).is_err() {
            return Err(FetchError::Http { status: 500 });
        }
        if progress(length, Some(length)).is_break() {
            return Err(FetchError::Cancelled);
        }
        Ok(length)
    }
}

/// The test game data, zipped with the files at the root.
fn fixture_zip() -> Vec<u8> {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sde/tests/fixtures/sde-3607705");
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for entry in fs::read_dir(fixture).expect("the fixture folder") {
        let entry = entry.expect("a fixture file");
        let name = entry.file_name().to_string_lossy().into_owned();
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .expect("the file starts");
        writer
            .write_all(&fs::read(entry.path()).expect("the file reads"))
            .expect("the file is zipped");
    }
    writer.finish().expect("the zip finishes").into_inner()
}

/// No price is read in these tests.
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

/// One login character, read only once the gate is open, as after the macOS password box.
struct Logins {
    gate: Gate,
}

impl EveAccess for Logins {
    fn characters(&self) -> Vec<Character> {
        self.gate.wait();
        vec![Character {
            id: CHARACTER,
            name: "Aura".to_owned(),
            scopes: BTreeSet::new(),
            added_at: NOW,
            login: Login::Ok,
        }]
    }

    fn begin_login(&mut self) -> Result<PendingLogin, String> {
        Err("Logins are not started in these tests.".to_owned())
    }

    fn finish_login(&mut self, _code: &str) -> Result<Character, EsiError> {
        Err(EsiError::Cancelled)
    }

    fn refresh_all(
        &mut self,
        _data: &mut CharacterData,
        _now: i64,
    ) -> Vec<(Kind, Result<Refreshed, EsiError>)> {
        Vec::new()
    }

    fn name_structures(
        &mut self,
        _names: &mut StructureNames,
        _ids: &[i64],
        _now: i64,
    ) -> Result<NamingReport, EsiError> {
        Ok(NamingReport {
            asked: 0,
            failed: Vec::new(),
        })
    }

    fn save_character(&mut self, _data: &CharacterData) -> Result<(), EsiError> {
        Ok(())
    }

    fn remove(&mut self, character_id: u64) -> Result<(), EsiError> {
        Err(EsiError::UnknownCharacter(character_id))
    }

    fn keychain_warning(&self) -> Option<String> {
        None
    }

    fn jeve_folder(&self) -> Option<PathBuf> {
        None
    }
}

fn start(dir: &TempDir, eve: Box<dyn EveAccess>, download: Gate) -> Harness<'static, App> {
    let data_dir = dir.path().join("data");
    let cache_dir = dir.path().join("cache");
    let config = AppConfig {
        data_dir,
        cache_dir,
        fetch: Box::new(GameData { gate: download }),
        clock: Box::new(|| NOW),
        eve,
        market: Box::new(NoPrices),
    };
    Harness::builder()
        .with_size(vec2(1280.0, 720.0))
        .build_eframe(move |cc| App::new(&cc.egui_ctx, config).expect("the app starts"))
}

/// Runs frames until `done`.
fn run_until(harness: &mut Harness<'_, App>, what: &str, done: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done(harness.state()) {
        assert!(Instant::now() < deadline, "{what} in time");
        harness.run_steps(1);
        thread::sleep(Duration::from_millis(1));
    }
    harness.run_steps(2);
}

fn downloading(app: &App) -> bool {
    matches!(app.startup, Startup::Downloading { .. })
}

fn ready_or_welcome(app: &App) -> bool {
    matches!(app.startup, Startup::Ready | Startup::Welcome)
}

fn error_notices(app: &App) -> Vec<String> {
    app.shared
        .notices
        .iter()
        .filter(|notice| notice.level == Level::Error)
        .map(|notice| notice.text.clone())
        .collect()
}

fn saved_page_setting(dir: &TempDir) -> Option<String> {
    Store::open(&dir.path().join("data").join(USER_DB), NOW)
        .expect("the store opens")
        .store
        .setting("page")
        .expect("the setting reads")
}

fn records(dir: &TempDir) -> usize {
    Store::open(&dir.path().join("data").join(USER_DB), NOW)
        .expect("the store opens")
        .store
        .records(0, NOW)
        .expect("the records read")
        .len()
}

/// A player's folder as an earlier version left it: game data of the layout before this one.
fn earlier_game_data(dir: &TempDir) {
    let data = dir.path().join("data");
    fs::create_dir_all(&data).expect("the data folder");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sde/tests/fixtures/sde-3607705");
    mop_sde::import(&fixture, &data.join(SDE_DB)).expect("the game data imports");
    let older = mop_sde::schema::SCHEMA_VERSION
        .checked_sub(1)
        .expect("an earlier layout");
    rusqlite::Connection::open(data.join(SDE_DB))
        .expect("the game data opens")
        .pragma_update(None, "user_version", older)
        .expect("the layout is set");
}

fn save_page(dir: &TempDir, page: Page) {
    let data = dir.path().join("data");
    fs::create_dir_all(&data).expect("the data folder");
    Store::open(&data.join(USER_DB), NOW)
        .expect("the store opens")
        .store
        .set_setting("page", page.saved_name())
        .expect("the page saves");
}

fn save_wallet(dir: &TempDir) {
    let esi = dir.path().join("data").join("esi");
    fs::create_dir_all(&esi).expect("the folder");
    let mut data = CharacterData::new(CHARACTER);
    data.wallet = Some(Fetched {
        data: Money::from_ten_thousandths(50_000_000),
        fetched_at: NOW,
        last_modified: None,
        expires: None,
    });
    mop_esi::saved::save_character(&esi, &data).expect("the data saves");
}

#[test]
fn a_returning_player_gets_new_game_data_and_their_page_without_a_welcome() {
    let dir = TempDir::new().expect("a temp folder");
    earlier_game_data(&dir);
    save_page(&dir, Page::Jobs);
    save_wallet(&dir);
    let (logins_open, logins) = Gate::new();
    let (download_open, download) = Gate::new();

    // The first frames are drawn while the logins still wait.
    let mut harness = start(&dir, Box::new(Logins { gate: logins }), download);
    harness.run_steps(2);
    assert!(harness.state().shared.session.characters().is_empty());
    drop(logins_open);

    run_until(&mut harness, "the download starts", |app| {
        downloading(app) && app.shared.session.loaded()
    });
    assert!(harness.query_by_label(RETURNING_HINT).is_some());
    assert!(harness.query_by_label(NEW_PLAYER_HINT).is_none());
    assert_eq!(records(&dir), 0, "nothing is valued without game data");
    assert_eq!(error_notices(harness.state()), Vec::<String>::new());

    drop(download_open);
    run_until(&mut harness, "the import ends", ready_or_welcome);
    assert_eq!(harness.state().startup, Startup::Ready);
    assert_eq!(harness.state().page, Page::Jobs);
    run_until(&mut harness, "the net worth point is written", |_| {
        records(&dir) == 1
    });
    assert_eq!(error_notices(harness.state()), Vec::<String>::new());
}

#[test]
fn a_player_known_only_by_a_login_gets_no_welcome() {
    let dir = TempDir::new().expect("a temp folder");
    let (logins_open, logins) = Gate::new();
    let (download_open, download) = Gate::new();
    drop(logins_open);
    drop(download_open);
    let mut harness = start(&dir, Box::new(Logins { gate: logins }), download);
    run_until(&mut harness, "the import ends", ready_or_welcome);
    assert_eq!(harness.state().startup, Startup::Ready);
    assert_eq!(harness.state().page, Page::Markets);
}

#[test]
fn a_saved_page_alone_is_enough_for_no_welcome() {
    let dir = TempDir::new().expect("a temp folder");
    save_page(&dir, Page::Jobs);
    let (download_open, download) = Gate::new();
    let mut harness = start(&dir, Box::new(NoEve), download);
    run_until(&mut harness, "the download starts", downloading);
    assert!(harness.query_by_label(RETURNING_HINT).is_some());
    drop(download_open);
    run_until(&mut harness, "the import ends", ready_or_welcome);
    assert_eq!(harness.state().startup, Startup::Ready);
    assert_eq!(harness.state().page, Page::Jobs);
}

#[test]
fn a_new_player_gets_the_welcome() {
    let dir = TempDir::new().expect("a temp folder");
    let (download_open, download) = Gate::new();
    let mut harness = start(&dir, Box::new(NoEve), download);
    run_until(&mut harness, "the download starts", downloading);
    assert!(harness.query_by_label(NEW_PLAYER_HINT).is_some());
    assert!(harness.query_by_label(RETURNING_HINT).is_none());
    drop(download_open);
    run_until(&mut harness, "the import ends", ready_or_welcome);
    assert_eq!(harness.state().startup, Startup::Welcome);
    assert_eq!(saved_page_setting(&dir), None);
}

#[test]
fn a_new_player_who_cancels_still_gets_the_welcome_at_the_second_start() {
    let dir = TempDir::new().expect("a temp folder");
    let (download_open, download) = Gate::new();
    let mut first = start(&dir, Box::new(NoEve), download);
    run_until(&mut first, "the download starts", downloading);
    first.get_by_label("Cancel").click();
    first.run_steps(2);
    drop(download_open);
    run_until(&mut first, "the download stops", |app| {
        app.startup == Startup::Cancelled
    });
    assert!(first.query_by_label("Try again").is_some());
    drop(first);
    assert_eq!(saved_page_setting(&dir), None);

    let (download_open, download) = Gate::new();
    drop(download_open);
    let mut second = start(&dir, Box::new(NoEve), download);
    run_until(&mut second, "the import ends", ready_or_welcome);
    assert_eq!(second.state().startup, Startup::Welcome);
}
