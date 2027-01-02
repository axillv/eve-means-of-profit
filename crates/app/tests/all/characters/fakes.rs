use std::collections::BTreeMap;

use mop_esi::error::EsiError;
use mop_esi::http::{Http, HttpResponse};
use mop_esi::skills::{CharacterSkills, NpcStanding};

use super::*;

/// A PLEX market that answers with no orders, so a test's price copy never reaches the network.
pub(super) struct NoPlex;

impl Http for NoPlex {
    fn send(&self, _request: &HttpRequest) -> Result<HttpResponse, EsiError> {
        Ok(HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: b"[]".to_vec(),
        })
    }
}

pub(super) fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE)
}

pub(super) struct NoNetwork;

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

pub(super) struct NoForge;

impl BytesHttp for NoForge {
    fn get_bytes(
        &self,
        _url: &str,
        _if_none_match: Option<&str>,
    ) -> Result<BytesResponse, MarketError> {
        Err(MarketError::Network("not in these tests".to_owned()))
    }
}

/// An image server that never answers, so a test sees only the pictures it keeps itself.
pub(super) struct NoImages;

impl images::Fetch for NoImages {
    fn get(&self, _url: &str) -> Result<Vec<u8>, String> {
        Err("offline".to_owned())
    }
}

pub(super) struct Env {
    _dir: TempDir,
    pub(super) data: PathBuf,
    pub(super) cache: PathBuf,
}

pub(super) fn env() -> Env {
    let dir = TempDir::new().expect("a temp folder");
    let data = dir.path().join("data");
    let cache = dir.path().join("cache");
    fs::create_dir_all(&data).expect("the data folder");
    import(&fixture(), &data.join("sde.sqlite")).expect("the fixture imports");
    history_off(&data.join("user.sqlite"));
    let mut store = Store::open(&data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store;
    let mut settings = store.settings().expect("settings");
    settings.last_sde_check = Some(NOW);
    store.save_settings(&settings).expect("settings saved");
    Env {
        _dir: dir,
        data,
        cache,
    }
}

pub(super) fn esi_dir(env: &Env) -> PathBuf {
    env.data.join("esi")
}

pub(super) type Results = Vec<(Kind, Result<Refreshed, EsiError>)>;
/// What the fake's `refresh_all` does to the data and answers.
pub(super) type Script = fn(&mut CharacterData) -> Results;

#[derive(Default)]
pub(super) struct Log {
    pub(super) refreshed: Vec<u64>,
    pub(super) named: Vec<(Vec<i64>, Vec<u64>)>,
    pub(super) removed: Vec<u64>,
    pub(super) opened: Vec<String>,
    pub(super) begun: usize,
    /// Each character whose skills and standings the app read, in order.
    pub(super) skills_reads: Vec<u64>,
    /// The scopes each `begin_login_with` asked for, in order.
    pub(super) scopes: Vec<Vec<String>>,
    pub(super) keychain: usize,
    /// How often the app let the keychain ask again.
    pub(super) asked_again: usize,
    /// Whether the keychain may ask at this moment, and whether it could at each refresh.
    pub(super) may_ask: bool,
    pub(super) could_ask: Vec<bool>,
}

#[derive(Clone)]
pub(super) struct FakeEve {
    pub(super) characters: Vec<Character>,
    pub(super) jeve: Option<PathBuf>,
    pub(super) esi: PathBuf,
    pub(super) script: Script,
    pub(super) begin: Result<String, String>,
    /// Set to let the fake's login finish with Gamma.
    pub(super) release: Arc<AtomicBool>,
    pub(super) warning: Option<String>,
    /// Logins the fake could not save and has not told the app about yet.
    pub(super) unsaved: Arc<Mutex<Vec<UnsavedLogin>>>,
    /// Set to have a successful refresh mark the character's login Ok, as a renewal does.
    pub(super) renew_login_on_refresh: Arc<AtomicBool>,
    pub(super) failed_names: usize,
    /// While set, `refresh_all` waits.
    pub(super) hold: Arc<AtomicBool>,
    /// `refresh_all` and `remove` wait while the character's id is in here.
    pub(super) held_ids: Arc<Mutex<BTreeSet<u64>>>,
    /// The characters the next logins give, first first; Gamma once they are used up.
    pub(super) next_logins: Arc<Mutex<Vec<Character>>>,
    /// The fake's login ends with `Cancelled` at once, though the player did not cancel.
    pub(super) cancels_alone: bool,
    /// The fake's wait for the browser panics.
    pub(super) panics: bool,
    /// While set, reading skills and standings is refused for missing permission.
    pub(super) skills_fail: Arc<AtomicBool>,
    /// What the next finished login returns, when not the default new Gamma.
    pub(super) finish_character: Option<Character>,
    /// The fake's login fails because the PC clock is this many seconds ahead.
    pub(super) clock_ahead: Option<u64>,
    pub(super) log: Arc<Mutex<Log>>,
}

impl FakeEve {
    pub(super) fn new(env: &Env, script: Script) -> Self {
        Self {
            characters: vec![character(MAIN, "Main", Login::Ok), alt()],
            jeve: None,
            esi: esi_dir(env),
            script,
            begin: Ok("https://login.example/start".to_owned()),
            release: Arc::new(AtomicBool::new(false)),
            warning: None,
            unsaved: Arc::default(),
            renew_login_on_refresh: Arc::new(AtomicBool::new(false)),
            failed_names: 0,
            hold: Arc::new(AtomicBool::new(false)),
            held_ids: Arc::default(),
            next_logins: Arc::default(),
            cancels_alone: false,
            panics: false,
            skills_fail: Arc::new(AtomicBool::new(false)),
            finish_character: None,
            clock_ahead: None,
            log: Arc::new(Mutex::new(Log::default())),
        }
    }

    pub(super) fn log<T>(&self, read: impl FnOnce(&Log) -> T) -> T {
        read(&self.log.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub(super) fn write(&self, change: impl FnOnce(&mut Log)) {
        change(&mut self.log.lock().unwrap_or_else(PoisonError::into_inner));
    }

    pub(super) fn hold_on(&self, id: u64) {
        self.held_ids.lock().expect("the held ids").insert(id);
    }

    pub(super) fn let_go(&self, id: u64) {
        self.held_ids.lock().expect("the held ids").remove(&id);
    }

    fn wait_while_held(&self, id: u64) {
        while self.hold.load(Ordering::Relaxed)
            || self.held_ids.lock().expect("the held ids").contains(&id)
        {
            thread::sleep(Duration::from_millis(5));
        }
    }
}

impl EveAccess for FakeEve {
    fn characters(&self) -> Vec<Character> {
        self.characters.clone()
    }

    fn begin_login(&mut self) -> Result<PendingLogin, String> {
        self.begin_login_with(&[])
    }

    fn begin_login_with(&mut self, scopes: &[&str]) -> Result<PendingLogin, String> {
        self.write(|log| {
            log.begun += 1;
            log.scopes
                .push(scopes.iter().map(|scope| (*scope).to_owned()).collect());
        });
        let url = self.begin.clone()?;
        let release = Arc::clone(&self.release);
        let cancels_alone = self.cancels_alone;
        let panics = self.panics;
        Ok(PendingLogin::new(url, move |cancel| {
            if panics {
                std::panic::resume_unwind(Box::new("the wait breaks"));
            }
            if cancels_alone {
                return Err(EsiError::Cancelled);
            }
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return Err(EsiError::Cancelled);
                }
                if release.load(Ordering::Relaxed) {
                    return Ok("the code".to_owned());
                }
                thread::sleep(Duration::from_millis(5));
            }
        }))
    }

    fn finish_login(&mut self, code: &str) -> Result<Character, EsiError> {
        if code != "the code" {
            return Err(EsiError::StateMismatch);
        }
        if let Some(seconds) = self.clock_ahead {
            return Err(EsiError::ClockAhead { seconds });
        }
        let mut next = self
            .next_logins
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        Ok(if next.is_empty() {
            self.finish_character
                .clone()
                .unwrap_or_else(|| character(GAMMA, "Gamma", Login::Ok))
        } else {
            next.remove(0)
        })
    }

    fn let_keychain_ask(&mut self, may: bool) {
        self.write(|log| {
            if may {
                log.asked_again += 1;
            }
            log.may_ask = may;
        });
    }

    fn refresh_all(&mut self, data: &mut CharacterData, _now: i64) -> Results {
        self.write(|log| {
            log.refreshed.push(data.character_id);
            log.could_ask.push(log.may_ask);
        });
        self.wait_while_held(data.character_id);
        let results = (self.script)(data);
        if self.renew_login_on_refresh.load(Ordering::Relaxed)
            && results.iter().any(|(_, result)| result.is_ok())
            && let Some(held) = self
                .characters
                .iter_mut()
                .find(|held| held.id == data.character_id)
        {
            held.login = Login::Ok;
        }
        results
    }

    fn take_unsaved(&mut self) -> Vec<UnsavedLogin> {
        std::mem::take(&mut *self.unsaved.lock().expect("the unsaved logins"))
    }

    fn read_skills_and_standings(
        &mut self,
        character_id: u64,
        _now: i64,
    ) -> Result<(CharacterSkills, Vec<NpcStanding>), EsiError> {
        self.write(|log| log.skills_reads.push(character_id));
        if self.skills_fail.load(Ordering::Relaxed) {
            Err(EsiError::NoPermission {
                permission: "Skills",
            })
        } else {
            Ok((
                CharacterSkills {
                    levels: BTreeMap::new(),
                    total_sp: 0,
                },
                Vec::new(),
            ))
        }
    }

    fn name_structures(
        &mut self,
        names: &mut StructureNames,
        ids: &[i64],
        _now: i64,
    ) -> Result<NamingReport, EsiError> {
        let logins: Vec<u64> = self.characters.iter().map(|held| held.id).collect();
        self.write(|log| log.named.push((ids.to_vec(), logins)));
        for id in ids {
            names.insert(
                *id,
                StructureEntry {
                    name: Some("Home Fort".to_owned()),
                    system_id: None,
                    refused: false,
                    checked_at: NOW,
                },
            );
        }
        Ok(NamingReport {
            asked: ids.len(),
            failed: (0..self.failed_names)
                .map(|_| (HOME_FORT, EsiError::Network("down".to_owned())))
                .collect(),
        })
    }

    fn save_character(&mut self, data: &CharacterData) -> Result<(), EsiError> {
        saved::save_character(&self.esi, data)
    }

    fn remove(&mut self, character_id: u64) -> Result<(), EsiError> {
        self.write(|log| log.removed.push(character_id));
        self.wait_while_held(character_id);
        self.characters.retain(|held| held.id != character_id);
        Ok(())
    }

    fn keychain_warning(&self) -> Option<String> {
        self.write(|log| log.keychain += 1);
        self.warning.clone()
    }

    fn jeve_folder(&self) -> Option<PathBuf> {
        self.jeve.clone()
    }
}

pub(super) fn character(id: u64, name: &str, login: Login) -> Character {
    Character {
        id,
        name: name.to_owned(),
        scopes: BTreeSet::new(),
        added_at: NOW,
        login,
    }
}

pub(super) fn alt() -> Character {
    character(ALT, "Alt", Login::Expired)
}
