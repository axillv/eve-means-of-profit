//! The app's link to EVE: the login characters, their saved data, and the calls that fetch and name
//! things. [`LiveEve`] is the real one. [`NoEve`] has no characters and no login; the tests use it
//! where they do not need one.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mop_core::industry::TypeId;
use mop_core::stock::CharacterId;
use mop_esi::auth::{Auth, CLIENT_ID, LoginStart, SCOPES, UnsavedLogin};
use mop_esi::callback;
use mop_esi::character_data::{self, CharacterData, Kind, Refreshed};
use mop_esi::characters::{Character, ListProblem};
use mop_esi::error::EsiError;
use mop_esi::http::{Http, UreqHttp, encode};
use mop_esi::industry::{self, IndustryData, IndustryKind};
use mop_esi::layer::Layer;
use mop_esi::names::{self, NameReport, PartyNames};
use mop_esi::permissions;
use mop_esi::places::{self, NamingReport, StructureNames};
use mop_esi::saved;
use mop_esi::secrets::{fallback_warning, open_secrets};
use mop_esi::skills::{self, CharacterSkills, NpcStanding};
use mop_esi::wallet::{self, JournalEntry, WalletTransaction};
use mop_jeve::profiles_dir;
use serde_json::json;

/// How long the browser has to answer a login.
const LOGIN_WAIT: Duration = Duration::from_secs(300);
/// The ESI route that opens the market details window for an item.
const MARKET_DETAILS_PATH: &str = "/ui/openwindow/marketdetails/";
/// The text the login button shows when this build has no EVE client id.
pub(crate) const NO_CLIENT_ID: &str = "This build has no EVE login yet.";

/// The wait for the browser's answer: blocks until the code comes or the cancel flag is set.
type Waiter = Box<dyn FnOnce(&AtomicBool) -> Result<String, EsiError> + Send>;

/// A login the browser has been sent to. The wait for the browser's answer owns no shared state,
/// so it runs without any lock on the login.
pub struct PendingLogin {
    /// The address the browser opens.
    pub url: String,
    wait: Waiter,
}

impl PendingLogin {
    /// A login at `url` whose answer `wait` fetches: it blocks until the answer comes, `cancel` is
    /// set, or the time is up, and gives the code EVE sent.
    pub fn new(
        url: String,
        wait: impl FnOnce(&AtomicBool) -> Result<String, EsiError> + Send + 'static,
    ) -> Self {
        Self {
            url,
            wait: Box::new(wait),
        }
    }

    /// Waits for the browser's answer, for up to 300 seconds, or until `cancel` is set. Gives the
    /// code to pass to [`EveAccess::finish_login`].
    pub fn wait(self, cancel: &AtomicBool) -> Result<String, EsiError> {
        (self.wait)(cancel)
    }
}

/// A player structure's name, solar system and type as EVE reports them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructureInfo {
    pub name: String,
    pub system_id: u32,
    /// EVE may leave the type out.
    pub type_id: Option<TypeId>,
}

/// What the app needs from EVE and from the files next to it. The worker runs the calls that touch
/// the network or the disk; the pages never call it.
pub trait EveAccess: Send {
    /// The characters added to the login, in the order they were added.
    fn characters(&self) -> Vec<Character>;
    /// The logins that work but could not be saved, each given once until it is saved.
    fn take_unsaved(&mut self) -> Vec<UnsavedLogin> {
        Vec::new()
    }
    /// The app is closing: saves what is unsaved and gives the logins that stay unsaved. Nothing
    /// is renewed after this.
    fn close(&mut self) -> Vec<UnsavedLogin> {
        Vec::new()
    }
    /// Starts a login. The pending login holds the address the browser opens and the wait for the
    /// answer. The text is what the player reads when the login cannot start.
    fn begin_login(&mut self) -> Result<PendingLogin, String>;
    /// Starts a login that asks for the player's `scopes`, in the order given. The default asks
    /// for the app's full [`SCOPES`] list, so fakes need not implement it.
    fn begin_login_with(&mut self, _scopes: &[&str]) -> Result<PendingLogin, String> {
        self.begin_login()
    }
    /// Completes the login begun last with the code the wait gave: trades it for tokens and adds
    /// the character. Quick; the wait for the browser is [`PendingLogin::wait`].
    fn finish_login(&mut self, code: &str) -> Result<Character, EsiError>;
    /// Whether a keychain the player refused before may ask them once more: `true` while they wait
    /// for something they pressed. Use [`while_player_waits`](crate::session::while_player_waits).
    /// The default keeps no keychain, so fakes need not implement it.
    fn let_keychain_ask(&mut self, _may: bool) {}
    /// Fetches each kind of one character's data that is due, and gives one result per kind. When
    /// the shared ESI state cannot be opened, that is one result for assets, so the player reads one
    /// notice and the app counts one ask.
    fn refresh_all(
        &mut self,
        data: &mut CharacterData,
        now: i64,
    ) -> Vec<(Kind, Result<Refreshed, EsiError>)>;
    /// Fetches one kind of the shared industry data (cost indices or adjusted prices) when it is
    /// due, and saves it. The default does nothing, so fakes need not implement it.
    fn refresh_industry(
        &mut self,
        _data: &mut IndustryData,
        _kind: IndustryKind,
        now: i64,
    ) -> Result<Refreshed, EsiError> {
        Ok(Refreshed::NotYet { until: now })
    }
    /// Asks EVE to open the market details window for `type_id` as `character_id`. The default
    /// holds no login, so no character can be asked.
    fn open_market(
        &mut self,
        character_id: u64,
        _type_id: TypeId,
        _now: i64,
    ) -> Result<(), EsiError> {
        Err(EsiError::UnknownCharacter(character_id))
    }
    /// Finds the player structures whose names match `text` as `character_id`. The default holds
    /// no login, so no character can be searched.
    fn search_structures(
        &mut self,
        character_id: u64,
        _text: &str,
        _now: i64,
    ) -> Result<Vec<i64>, EsiError> {
        Err(EsiError::UnknownCharacter(character_id))
    }
    /// Reads `structure_id`'s name, solar system and type as `character_id`. The default holds no
    /// login, so no structure can be read.
    fn structure_info(
        &mut self,
        character_id: u64,
        _structure_id: i64,
        _now: i64,
    ) -> Result<Option<StructureInfo>, EsiError> {
        Err(EsiError::UnknownCharacter(character_id))
    }
    /// Reads every order at `structure_id`, which lies in `system`, as `character_id`. `None`
    /// means this character may not dock there. The default holds no login, so no structure can
    /// be read.
    fn structure_orders(
        &mut self,
        character_id: u64,
        _structure_id: u64,
        _system: u32,
        _now: i64,
    ) -> Result<Option<Vec<mop_market::book::Order>>, EsiError> {
        Err(EsiError::UnknownCharacter(character_id))
    }
    /// Reads one character's fee skills and standings with one token. Quick; call it on the
    /// worker. The default reads nothing, so a fake that does not need them answers empty.
    fn read_skills_and_standings(
        &mut self,
        _character_id: u64,
        _now: i64,
    ) -> Result<(CharacterSkills, Vec<NpcStanding>), EsiError> {
        Ok((
            CharacterSkills {
                levels: BTreeMap::new(),
                total_sp: 0,
            },
            Vec::new(),
        ))
    }
    /// Reads one character's skills alone, for a page that needs no standings. The default reads
    /// both and keeps the skills.
    fn read_skills(&mut self, character_id: u64, now: i64) -> Result<CharacterSkills, EsiError> {
        self.read_skills_and_standings(character_id, now)
            .map(|(skills, _)| skills)
    }
    /// Reads one character's wallet journal and market transactions. Quick; call it on the
    /// worker. The default holds no login, so it reads nothing.
    fn read_wallet_history(
        &mut self,
        _character_id: u64,
        _now: i64,
    ) -> Result<(Vec<JournalEntry>, Vec<WalletTransaction>), EsiError> {
        Ok((Vec::new(), Vec::new()))
    }
    /// Names the structures in `ids` that are due for a check, with the login characters.
    fn name_structures(
        &mut self,
        names: &mut StructureNames,
        ids: &[i64],
        now: i64,
    ) -> Result<NamingReport, EsiError>;
    /// Asks EVE for the names in `ids` that are due, keeps them, and returns every kept name.
    /// A failure while asking still returns the names already kept. The default keeps none.
    fn name_parties(&mut self, _ids: &BTreeSet<i64>, _now: i64) -> Result<PartyNames, EsiError> {
        Ok(PartyNames::new())
    }
    /// Like [`EveAccess::name_parties`], with the report of what the ask did: whether anything was
    /// learned, whether due ids are left, and why asking failed. The default reports no due ids
    /// left and no failure.
    fn name_parties_report(
        &mut self,
        ids: &BTreeSet<i64>,
        now: i64,
    ) -> Result<(PartyNames, NameReport), EsiError> {
        let names = self.name_parties(ids, now)?;
        Ok((
            names,
            NameReport {
                asked: 0,
                learned: false,
                due_left: false,
                failed: None,
            },
        ))
    }
    /// Writes one character's data to its saved file.
    fn save_character(&mut self, data: &CharacterData) -> Result<(), EsiError>;
    /// Removes a character from the login and forgets its saved data.
    fn remove(&mut self, character_id: u64) -> Result<(), EsiError>;
    /// The warning to show once when the login keeps its tokens in a plain file.
    fn keychain_warning(&self) -> Option<String>;
    /// The folder where jEveAssets keeps its profiles, or `None` when there is none to read.
    fn jeve_folder(&self) -> Option<PathBuf>;
}

/// The real login: the characters and tokens under `<data_dir>/esi`, EVE's servers, and jEve's
/// folder in the user's home.
pub struct LiveEve {
    auth: Auth,
    http: Box<dyn Http>,
    esi_dir: PathBuf,
    jeve_dir: Option<PathBuf>,
    warning: Option<String>,
    pending: Option<LoginStart>,
    /// The structures whose check failed since the app started, with the time of the last failure.
    /// They are asked after the others, the longest waiting first.
    unanswered: BTreeMap<i64, i64>,
}

impl LiveEve {
    /// Opens the logins kept under `data_dir/esi`.
    pub fn open(data_dir: &Path) -> Result<Self, EsiError> {
        let esi_dir = data_dir.join("esi");
        fs::create_dir_all(&esi_dir).map_err(|source| EsiError::Io {
            path: esi_dir.clone(),
            source,
        })?;
        let secrets = open_secrets(&esi_dir);
        let warning = secrets
            .fallback
            .as_ref()
            .map(|reason| fallback_warning(&esi_dir, reason));
        let auth = Auth::open(&esi_dir, Box::new(UreqHttp::new()), secrets, CLIENT_ID)?;
        Ok(Self {
            auth,
            http: Box::new(UreqHttp::new()),
            esi_dir,
            jeve_dir: profiles_dir(),
            warning,
            pending: None,
            unanswered: BTreeMap::new(),
        })
    }

    /// The switch [`close_logins`](crate::session::close_logins) sets to stop all renewals.
    pub fn closing_switch(&self) -> Arc<AtomicBool> {
        self.auth.closing_switch()
    }

    /// The start-up notice for the character list, when it could not be opened as it is.
    pub fn start_notice(&self) -> Option<String> {
        self.auth.list_problem().map(start_notice_text)
    }

    /// The text naming a character list that was set aside, when it still matters after a failed start.
    pub fn kept_list(&self) -> Option<String> {
        self.auth.list_problem().and_then(kept_list_text)
    }
}

/// What the player reads when a login works but could not be saved.
pub fn unsaved_text(login: &UnsavedLogin) -> String {
    let UnsavedLogin {
        name,
        reason,
        keychain,
    } = login;
    if *keychain {
        format!(
            "{name} is logged in, but the login could not be saved. Unlock your keychain, or you may have to log in again after a restart."
        )
    } else {
        format!(
            "{name} is logged in, but the login could not be saved: {reason}. You may have to log in again after a restart."
        )
    }
}

/// The start-up text for a character list problem. Pure, so tests need no real keychain.
pub fn start_notice_text(problem: &ListProblem) -> String {
    match problem {
        ListProblem::SetAside { to } => format!(
            "The list of your logged-in characters was damaged, so the app started without it. Add your characters again on the Characters page. The damaged file was kept: {}",
            to.display()
        ),
        ListProblem::Newer { path } => format!(
            "The list of your logged-in characters was made by a newer version of the app. Update the app to see them. Nothing was changed: {}",
            path.display()
        ),
        ListProblem::Unreadable { path, reason } => format!(
            "The list of your logged-in characters could not be read ({reason}), so the app started without it. Check that you can open this file, then restart the app. Nothing was changed: {}",
            path.display()
        ),
        ListProblem::Stuck { path, reason } => format!(
            "The list of your logged-in characters is damaged and could not be set aside ({reason}), so the app started without it. Check that the app may change files in this folder, then restart the app. Nothing was changed: {}",
            path.display()
        ),
    }
}

/// The text naming the damaged character list that was kept aside, or `None` for problems whose
/// file stays in place, so the next start tells it again.
pub fn kept_list_text(problem: &ListProblem) -> Option<String> {
    match problem {
        ListProblem::SetAside { to } => Some(format!(
            "The character list was damaged. It was kept as {}.",
            to.display()
        )),
        ListProblem::Newer { .. } | ListProblem::Unreadable { .. } | ListProblem::Stuck { .. } => {
            None
        }
    }
}

impl EveAccess for LiveEve {
    fn let_keychain_ask(&mut self, may: bool) {
        if may {
            self.auth.ask_again();
        } else {
            self.auth.stop_asking();
        }
    }

    fn characters(&self) -> Vec<Character> {
        self.auth.characters().to_vec()
    }

    fn take_unsaved(&mut self) -> Vec<UnsavedLogin> {
        self.auth.take_unsaved()
    }

    fn close(&mut self) -> Vec<UnsavedLogin> {
        self.auth.close()
    }

    fn begin_login(&mut self) -> Result<PendingLogin, String> {
        self.begin_login_with(&SCOPES)
    }

    fn begin_login_with(&mut self, scopes: &[&str]) -> Result<PendingLogin, String> {
        match self.auth.begin_login_with(scopes) {
            Ok(start) => {
                let url = start.url.clone();
                let state = start.pkce.state().to_owned();
                self.pending = Some(start);
                Ok(PendingLogin::new(url, move |cancel| {
                    let Some(deadline) = Instant::now().checked_add(LOGIN_WAIT) else {
                        return Err(EsiError::TimedOut);
                    };
                    callback::wait_for_code(&state, deadline, cancel)
                }))
            }
            Err(EsiError::NoClientId) => Err(NO_CLIENT_ID.to_owned()),
            Err(error) => Err(error.to_string()),
        }
    }

    fn finish_login(&mut self, code: &str) -> Result<Character, EsiError> {
        // Without a begun login no answer can belong to it.
        let start = self.pending.take().ok_or(EsiError::StateMismatch)?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| {
                i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
            });
        self.auth.finish_login(&start, code, now)
    }

    fn open_market(
        &mut self,
        character_id: u64,
        type_id: TypeId,
        now: i64,
    ) -> Result<(), EsiError> {
        open_market_with(
            &mut self.auth,
            &self.esi_dir,
            &*self.http,
            character_id,
            type_id,
            now,
        )
    }

    fn search_structures(
        &mut self,
        character_id: u64,
        text: &str,
        now: i64,
    ) -> Result<Vec<i64>, EsiError> {
        search_structures_with(
            &mut self.auth,
            &self.esi_dir,
            &*self.http,
            character_id,
            text,
            now,
        )
    }

    fn structure_info(
        &mut self,
        character_id: u64,
        structure_id: i64,
        now: i64,
    ) -> Result<Option<StructureInfo>, EsiError> {
        structure_info_with(
            &mut self.auth,
            &self.esi_dir,
            &*self.http,
            character_id,
            structure_id,
            now,
        )
    }

    fn structure_orders(
        &mut self,
        character_id: u64,
        structure_id: u64,
        system: u32,
        now: i64,
    ) -> Result<Option<Vec<mop_market::book::Order>>, EsiError> {
        structure_orders_with(
            &mut self.auth,
            &self.esi_dir,
            &*self.http,
            character_id,
            structure_id,
            system,
            now,
        )
    }

    fn refresh_all(
        &mut self,
        data: &mut CharacterData,
        now: i64,
    ) -> Vec<(Kind, Result<Refreshed, EsiError>)> {
        let mut layer = match Layer::open(&self.esi_dir, &*self.http) {
            Ok(layer) => layer,
            Err(error) => return vec![(Kind::Assets, Err(error))],
        };
        character_data::refresh_all(data, &mut self.auth, &mut layer, now)
    }

    fn refresh_industry(
        &mut self,
        data: &mut IndustryData,
        kind: IndustryKind,
        now: i64,
    ) -> Result<Refreshed, EsiError> {
        let mut layer = Layer::open(&self.esi_dir, &*self.http)?;
        let done = industry::refresh_industry(data, kind, &mut layer, now)?;
        save_fetched(&self.esi_dir, data, kind)?;
        Ok(done)
    }

    fn read_skills_and_standings(
        &mut self,
        character_id: u64,
        now: i64,
    ) -> Result<(CharacterSkills, Vec<NpcStanding>), EsiError> {
        read_skills_and_standings_with(
            &mut self.auth,
            &self.esi_dir,
            &*self.http,
            character_id,
            now,
        )
    }

    fn read_skills(&mut self, character_id: u64, now: i64) -> Result<CharacterSkills, EsiError> {
        read_skills_with(
            &mut self.auth,
            &self.esi_dir,
            &*self.http,
            character_id,
            now,
        )
    }

    fn read_wallet_history(
        &mut self,
        character_id: u64,
        now: i64,
    ) -> Result<(Vec<JournalEntry>, Vec<WalletTransaction>), EsiError> {
        read_wallet_history_with(
            &mut self.auth,
            &self.esi_dir,
            &*self.http,
            character_id,
            now,
        )
    }

    fn name_structures(
        &mut self,
        names: &mut StructureNames,
        ids: &[i64],
        now: i64,
    ) -> Result<NamingReport, EsiError> {
        let characters: Vec<CharacterId> = self
            .auth
            .characters()
            .iter()
            .filter(|character| character.permits(permissions::STRUCTURE_NAMES))
            .filter_map(|character| i64::try_from(character.id).ok())
            .collect();
        // A place that keeps failing would be first in line every time, and a refusal by one of
        // its characters counts toward the run's limit. So it waits until the others are asked.
        let mut ids = ids.to_vec();
        ids.sort_by_key(|id| self.unanswered.get(id).copied());
        let report = places::name_structures(
            &self.esi_dir,
            names,
            &ids,
            &characters,
            &mut self.auth,
            &*self.http,
            now,
        )?;
        self.unanswered
            .retain(|id, _| names.get(id).is_none_or(|entry| entry.checked_at != now));
        self.unanswered
            .extend(report.failed.iter().map(|(id, _)| (*id, now)));
        Ok(report)
    }

    fn name_parties(&mut self, ids: &BTreeSet<i64>, now: i64) -> Result<PartyNames, EsiError> {
        Ok(name_parties_in(&self.esi_dir, &*self.http, ids, now).0)
    }

    fn name_parties_report(
        &mut self,
        ids: &BTreeSet<i64>,
        now: i64,
    ) -> Result<(PartyNames, NameReport), EsiError> {
        Ok(name_parties_in(&self.esi_dir, &*self.http, ids, now))
    }

    fn save_character(&mut self, data: &CharacterData) -> Result<(), EsiError> {
        saved::save_character(&self.esi_dir, data)
    }

    fn remove(&mut self, character_id: u64) -> Result<(), EsiError> {
        self.auth.remove(character_id)?;
        saved::forget(&self.esi_dir, character_id)
    }

    fn keychain_warning(&self) -> Option<String> {
        self.warning.clone()
    }

    fn jeve_folder(&self) -> Option<PathBuf> {
        self.jeve_dir.clone()
    }
}

/// Checks that `character_id` is a login and holds `scope` before a token is asked for.
fn ensure_permitted(auth: &Auth, character_id: u64, scope: &'static str) -> Result<(), EsiError> {
    let Some(character) = auth
        .characters()
        .iter()
        .find(|character| character.id == character_id)
    else {
        return Err(EsiError::UnknownCharacter(character_id));
    };
    if character.permits(scope) {
        return Ok(());
    }
    let permission = match permissions::label(scope) {
        Some(label) => label,
        None => scope,
    };
    Err(EsiError::NoPermission { permission })
}

/// Opens the market details window as `character_id` through the shared ESI layer.
fn open_market_with(
    auth: &mut Auth,
    esi_dir: &Path,
    http: &dyn Http,
    character_id: u64,
    type_id: TypeId,
    now: i64,
) -> Result<(), EsiError> {
    ensure_permitted(auth, character_id, permissions::ITEM_WINDOWS)?;
    let token = auth.access_token(character_id, now)?;
    let mut layer = Layer::open(esi_dir, http)?;
    let group = format!("{character_id}/ui");
    let path = format!("{MARKET_DETAILS_PATH}?type_id={type_id}");
    match layer.post_json(now, &path, Some(&token), &group, &json!({})) {
        Ok(_) | Err(EsiError::Unexpected { status: 204, .. }) => Ok(()),
        Err(error) => Err(error),
    }
}

/// Searches player structures by name as `character_id` through the shared ESI layer.
fn search_structures_with(
    auth: &mut Auth,
    esi_dir: &Path,
    http: &dyn Http,
    character_id: u64,
    text: &str,
    now: i64,
) -> Result<Vec<i64>, EsiError> {
    let Ok(character) = u32::try_from(character_id) else {
        return Err(EsiError::UnknownCharacter(character_id));
    };
    ensure_permitted(auth, character_id, permissions::STRUCTURE_SEARCH)?;
    if text.chars().count() < 3 {
        return Ok(Vec::new());
    }
    let token = auth.access_token(character_id, now)?;
    let mut layer = Layer::open(esi_dir, http)?;
    let route = format!("/characters/{character}/search/");
    let path = format!("{route}?categories=structure&search={}", encode(text));
    let group = format!("{character}/search");
    let answer = match layer.get(now, &path, Some(&token), &group) {
        Ok(answer) => answer,
        Err(EsiError::Forbidden { .. }) => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let Some(value) = answer.body.get("structure") else {
        return Ok(Vec::new());
    };
    let Some(items) = value.as_array() else {
        return Err(EsiError::BadData {
            route,
            field: "structure",
            text: value.to_string(),
        });
    };
    let mut ids = Vec::with_capacity(items.len());
    for item in items {
        let Some(id) = item.as_i64() else {
            return Err(EsiError::BadData {
                route,
                field: "structure",
                text: item.to_string(),
            });
        };
        ids.push(id);
    }
    Ok(ids)
}

/// Reads `structure_id`'s name, solar system and type as `character_id` through the shared ESI
/// layer.
fn structure_info_with(
    auth: &mut Auth,
    esi_dir: &Path,
    http: &dyn Http,
    character_id: u64,
    structure_id: i64,
    now: i64,
) -> Result<Option<StructureInfo>, EsiError> {
    let Ok(character) = u32::try_from(character_id) else {
        return Err(EsiError::UnknownCharacter(character_id));
    };
    ensure_permitted(auth, character_id, permissions::STRUCTURE_NAMES)?;
    let token = auth.access_token(character_id, now)?;
    let mut layer = Layer::open(esi_dir, http)?;
    let route = format!("/universe/structures/{structure_id}/");
    let group = format!("{character}/structures");
    let answer = match layer.get(now, &route, Some(&token), &group) {
        Ok(answer) => answer,
        Err(EsiError::Forbidden { .. }) => return Ok(None),
        Err(error) => return Err(error),
    };
    let bad = |field: &'static str, text: String| EsiError::BadData {
        route: route.clone(),
        field,
        text,
    };
    let name = match answer.body.get("name") {
        Some(serde_json::Value::String(name)) if !name.is_empty() => name.clone(),
        Some(value) => return Err(bad("name", value.to_string())),
        None => return Err(bad("name", String::new())),
    };
    let system_id = match answer.body.get("solar_system_id") {
        Some(value) => value
            .as_u64()
            .and_then(|id| u32::try_from(id).ok())
            .ok_or_else(|| bad("solar_system_id", value.to_string()))?,
        None => return Err(bad("solar_system_id", String::new())),
    };
    let type_id = match answer.body.get("type_id") {
        None => None,
        Some(value) => Some(
            value
                .as_u64()
                .and_then(|id| u32::try_from(id).ok())
                .ok_or_else(|| bad("type_id", value.to_string()))?,
        ),
    };
    Ok(Some(StructureInfo {
        name,
        system_id,
        type_id,
    }))
}

/// Reads every order at `structure_id`, which lies in `system`, as `character_id` through the
/// shared ESI layer.
fn structure_orders_with(
    auth: &mut Auth,
    esi_dir: &Path,
    http: &dyn Http,
    character_id: u64,
    structure_id: u64,
    system: u32,
    now: i64,
) -> Result<Option<Vec<mop_market::book::Order>>, EsiError> {
    ensure_permitted(auth, character_id, permissions::STRUCTURE_MARKETS)?;
    let token = auth.access_token(character_id, now)?;
    let mut layer = Layer::open(esi_dir, http)?;
    match mop_market::structure::fetch_structure_orders(
        &mut layer,
        now,
        structure_id,
        system,
        &token,
    ) {
        Ok(orders) => Ok(Some(orders)),
        Err(mop_market::structure::StructureError::NoAccess { .. }) => Ok(None),
        Err(mop_market::structure::StructureError::Esi(error)) => Err(error),
        Err(error @ mop_market::structure::StructureError::BadPage { .. }) => {
            Err(EsiError::BadData {
                route: "/markets/structures/{id}/".to_owned(),
                field: "orders",
                text: error.to_string(),
            })
        }
    }
}

/// Reads `character_id`'s skills and standings through the shared ESI layer.
fn read_skills_and_standings_with(
    auth: &mut Auth,
    esi_dir: &Path,
    http: &dyn Http,
    character_id: u64,
    now: i64,
) -> Result<(CharacterSkills, Vec<NpcStanding>), EsiError> {
    let Ok(character) = u32::try_from(character_id) else {
        return Err(EsiError::UnknownCharacter(character_id));
    };
    ensure_permitted(auth, character_id, permissions::SKILLS)?;
    ensure_permitted(auth, character_id, permissions::STANDINGS)?;
    let token = auth.access_token(character_id, now)?;
    let mut layer = Layer::open(esi_dir, http)?;
    let skills = skills::read_skills(&mut layer, now, &token, character)?;
    let standings = skills::read_standings(&mut layer, now, &token, character)?;
    Ok((skills, standings))
}

/// Reads `character_id`'s skills through the shared ESI layer.
fn read_skills_with(
    auth: &mut Auth,
    esi_dir: &Path,
    http: &dyn Http,
    character_id: u64,
    now: i64,
) -> Result<CharacterSkills, EsiError> {
    let Ok(character) = u32::try_from(character_id) else {
        return Err(EsiError::UnknownCharacter(character_id));
    };
    ensure_permitted(auth, character_id, permissions::SKILLS)?;
    let token = auth.access_token(character_id, now)?;
    let mut layer = Layer::open(esi_dir, http)?;
    skills::read_skills(&mut layer, now, &token, character)
}

/// Reads `character_id`'s wallet journal and market transactions through the shared ESI layer.
fn read_wallet_history_with(
    auth: &mut Auth,
    esi_dir: &Path,
    http: &dyn Http,
    character_id: u64,
    now: i64,
) -> Result<(Vec<JournalEntry>, Vec<WalletTransaction>), EsiError> {
    let Ok(character) = u32::try_from(character_id) else {
        return Err(EsiError::UnknownCharacter(character_id));
    };
    ensure_permitted(auth, character_id, permissions::WALLET)?;
    let token = auth.access_token(character_id, now)?;
    let mut layer = Layer::open(esi_dir, http)?;
    let journal = wallet::read_journal(&mut layer, &token, character, now)?;
    let transactions = wallet::read_transactions(&mut layer, &token, character, now)?;
    Ok((journal.data, transactions.data))
}

/// Saves the `kind` just fetched into `data` to the industry file in `dir`. Only that kind is
/// merged into what is on disk, so a job that started earlier with an older copy of the other
/// kind cannot write that copy back over a newer file. A saved file that cannot be read is
/// replaced by `data`, so the fetch is not lost and later refreshes can save again.
///
/// # Errors
/// The file cannot be written.
pub fn save_fetched(dir: &Path, data: &IndustryData, kind: IndustryKind) -> Result<(), EsiError> {
    let mut saved = industry::load_industry(dir).unwrap_or_else(|_unreadable| data.clone());
    match kind {
        IndustryKind::Systems => saved.systems.clone_from(&data.systems),
        IndustryKind::Prices => saved.prices.clone_from(&data.prices),
    }
    industry::save_industry(dir, &saved)
}

/// Loads the kept party names from `esi_dir`, asks EVE for the due ones in `ids`, and returns
/// every kept name with the ask's report. A names file that cannot be read counts as empty. A
/// failed ask is left in the names it already has.
fn name_parties_in(
    esi_dir: &Path,
    http: &dyn Http,
    ids: &BTreeSet<i64>,
    now: i64,
) -> (PartyNames, NameReport) {
    let mut names = names::load_names(esi_dir).unwrap_or_default();
    let report = names::name_parties(esi_dir, &mut names, ids, http, now);
    (names, report)
}

/// No characters and no login. Holds nothing and reads nothing.
#[derive(Debug, Default)]
pub struct NoEve;

impl EveAccess for NoEve {
    fn characters(&self) -> Vec<Character> {
        Vec::new()
    }

    fn begin_login(&mut self) -> Result<PendingLogin, String> {
        Err(NO_CLIENT_ID.to_owned())
    }

    fn finish_login(&mut self, _code: &str) -> Result<Character, EsiError> {
        Err(EsiError::StateMismatch)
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

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::Ordering;
    use std::sync::{Mutex, MutexGuard, PoisonError};

    use mop_core::money::Money;
    use mop_esi::auth::TOKEN_URL;
    use mop_esi::http::{Http, HttpRequest, HttpResponse, Method};
    use mop_esi::places::FIRST_STRUCTURE_ID;
    use mop_esi::secrets::{FileStore, SecretStore, Secrets};
    use mop_esi::token::RefreshToken;

    use super::*;
    use crate::session::{close_logins, lock_eve, while_player_waits};

    const NOW: i64 = 1_800_000_000;
    const ONE: u64 = 90_000_001;
    const TWO: u64 = 90_000_002;

    fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Answers token refreshes with an access token named after the refresh token's character,
    /// recording every request it receives.
    struct AuthFake {
        calls: Arc<Mutex<Vec<HttpRequest>>>,
    }

    impl Http for AuthFake {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            locked(&self.calls).push(request.clone());
            if request.method != Method::Post || request.url != TOKEN_URL {
                return Err(EsiError::Network("unexpected auth request".to_owned()));
            }
            let body = String::from_utf8_lossy(request.body.as_deref().unwrap_or_default());
            let Some(refresh) = body
                .split('&')
                .find_map(|field| field.strip_prefix("refresh_token="))
            else {
                return Err(EsiError::Network("missing refresh token".to_owned()));
            };
            let id = refresh.strip_prefix("refresh-").unwrap_or(refresh);
            let reply = json!({
                "access_token": format!("access-{id}"),
                "expires_in": 3600,
                "refresh_token": format!("refresh-{id}"),
            });
            Ok(HttpResponse {
                status: 200,
                headers: Vec::new(),
                body: serde_json::to_vec(&reply)
                    .map_err(|error| EsiError::Network(error.to_string()))?,
            })
        }
    }

    fn open_auth(dir: &Path) -> Auth {
        open_auth_recording(dir).0
    }

    fn open_auth_recording(dir: &Path) -> (Auth, Arc<Mutex<Vec<HttpRequest>>>) {
        open_auth_with(dir, &SCOPES, &SCOPES)
    }

    /// Auth with the given scopes for One and Two, recording every request the auth client sees.
    fn open_auth_with(
        dir: &Path,
        one: &[&str],
        two: &[&str],
    ) -> (Auth, Arc<Mutex<Vec<HttpRequest>>>) {
        let characters = json!({
            "version": 1,
            "characters": [
                {"id": ONE, "name": "One", "scopes": one, "added_at": 1, "login": "ok"},
                {"id": TWO, "name": "Two", "scopes": two, "added_at": 1, "login": "ok"},
            ],
        });
        let tokens = json!({
            "version": 1,
            "tokens": {
                "90000001": "refresh-90000001",
                "90000002": "refresh-90000002",
            },
        });
        fs::write(dir.join("characters.json"), characters.to_string()).expect("characters");
        fs::write(dir.join("tokens.json"), tokens.to_string()).expect("tokens");
        let calls: Arc<Mutex<Vec<HttpRequest>>> = Arc::default();
        let auth = Auth::open(
            dir,
            Box::new(AuthFake {
                calls: Arc::clone(&calls),
            }),
            Secrets {
                store: Box::new(FileStore::new(dir)),
                fallback: None,
            },
            CLIENT_ID,
        )
        .expect("auth");
        (auth, calls)
    }

    /// Records every ESI request and answers each with one canned status and body.
    struct FakeHttp {
        status: u16,
        body: Vec<u8>,
        calls: Arc<Mutex<Vec<HttpRequest>>>,
    }

    impl FakeHttp {
        fn replying(status: u16) -> Self {
            Self::replying_with(status, "")
        }

        fn replying_with(status: u16, body: &str) -> Self {
            Self {
                status,
                body: body.as_bytes().to_vec(),
                calls: Arc::default(),
            }
        }

        fn calls(&self) -> Vec<HttpRequest> {
            locked(&self.calls).clone()
        }
    }

    impl Http for FakeHttp {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            locked(&self.calls).push(request.clone());
            Ok(HttpResponse {
                status: self.status,
                headers: Vec::new(),
                body: self.body.clone(),
            })
        }
    }

    /// Names one structure. Every other one is refused to One and fails for Two.
    struct OneOpenStructure {
        open: i64,
        /// While set, the open one fails like the others.
        down: Arc<AtomicBool>,
    }

    impl Http for OneOpenStructure {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            let open =
                request.url.contains(&self.open.to_string()) && !self.down.load(Ordering::SeqCst);
            let one = request
                .headers
                .iter()
                .any(|(_, value)| value.ends_with(&format!("access-{ONE}")));
            let (status, body) = match (open, one) {
                (true, _) => (200, r#"{"name":"Open Fort"}"#),
                (false, true) => (403, ""),
                (false, false) => (500, ""),
            };
            Ok(HttpResponse {
                status,
                headers: Vec::new(),
                body: body.as_bytes().to_vec(),
            })
        }
    }

    #[test]
    fn a_place_that_failed_once_is_asked_before_the_ones_that_failed_since() {
        let dir = tempfile::tempdir().expect("dir");
        let auth = open_auth_with(
            dir.path(),
            &[permissions::STRUCTURE_NAMES],
            &[permissions::STRUCTURE_NAMES],
        )
        .0;
        // Twenty places that fail every time, and one after them that failed once.
        let ids: Vec<i64> = (0..=20).map(|n| FIRST_STRUCTURE_ID + n).collect();
        let open = FIRST_STRUCTURE_ID + 20;
        let down = Arc::new(AtomicBool::new(true));
        let mut eve = LiveEve {
            auth,
            http: Box::new(OneOpenStructure {
                open,
                down: Arc::clone(&down),
            }),
            esi_dir: dir.path().to_path_buf(),
            jeve_dir: None,
            warning: None,
            pending: None,
            unanswered: BTreeMap::new(),
        };
        let mut names = StructureNames::new();
        eve.name_structures(&mut names, &[open], NOW)
            .expect("the run while it is down");
        down.store(false, Ordering::SeqCst);
        eve.name_structures(&mut names, &ids, NOW + 60)
            .expect("the run that meets the others first");
        assert!(!names.contains_key(&open), "the others come first once");
        eve.name_structures(&mut names, &ids, NOW + 120)
            .expect("the run after");
        assert_eq!(
            names.get(&open).and_then(|entry| entry.name.as_deref()),
            Some("Open Fort")
        );
    }

    #[test]
    fn places_that_keep_failing_do_not_keep_the_later_ones_unasked() {
        let dir = tempfile::tempdir().expect("dir");
        let auth = open_auth_with(
            dir.path(),
            &[permissions::STRUCTURE_NAMES],
            &[permissions::STRUCTURE_NAMES],
        )
        .0;
        // As many failing places as one run may refuse, and one after them.
        let ids: Vec<i64> = (0..=20).map(|n| FIRST_STRUCTURE_ID + n).collect();
        let open = FIRST_STRUCTURE_ID + 20;
        let mut eve = LiveEve {
            auth,
            http: Box::new(OneOpenStructure {
                open,
                down: Arc::default(),
            }),
            esi_dir: dir.path().to_path_buf(),
            jeve_dir: None,
            warning: None,
            pending: None,
            unanswered: BTreeMap::new(),
        };
        let mut names = StructureNames::new();
        eve.name_structures(&mut names, &ids, NOW)
            .expect("the first run");
        assert!(!names.contains_key(&open), "the first run stops before it");
        eve.name_structures(&mut names, &ids, NOW + 60)
            .expect("the second run");
        assert_eq!(
            names.get(&open).and_then(|entry| entry.name.as_deref()),
            Some("Open Fort")
        );
    }

    /// Records every ESI request and answers each from a queue of canned responses.
    struct ScriptedHttp {
        replies: Arc<Mutex<VecDeque<HttpResponse>>>,
        calls: Arc<Mutex<Vec<HttpRequest>>>,
    }

    impl ScriptedHttp {
        fn new(replies: Vec<HttpResponse>) -> Self {
            Self {
                replies: Arc::new(Mutex::new(replies.into())),
                calls: Arc::default(),
            }
        }

        fn reply(status: u16, headers: &[(&str, &str)], body: &str) -> HttpResponse {
            HttpResponse {
                status,
                headers: headers
                    .iter()
                    .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                    .collect(),
                body: body.as_bytes().to_vec(),
            }
        }

        fn calls(&self) -> Vec<HttpRequest> {
            locked(&self.calls).clone()
        }
    }

    impl Http for ScriptedHttp {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            locked(&self.calls).push(request.clone());
            locked(&self.replies)
                .pop_front()
                .ok_or_else(|| EsiError::Network("no answer in the test".to_owned()))
        }
    }

    /// Refuses every save until `works` is set, and holds one key per character.
    #[derive(Clone, Default)]
    struct LockedStore {
        works: Arc<AtomicBool>,
        may_ask: Arc<AtomicBool>,
        saved: Arc<Mutex<Vec<(u64, String)>>>,
    }

    impl SecretStore for LockedStore {
        fn ask_again(&self) {
            self.may_ask.store(true, Ordering::SeqCst);
        }

        fn stop_asking(&self) {
            self.may_ask.store(false, Ordering::SeqCst);
        }

        fn get(&self, character_id: u64) -> Result<Option<RefreshToken>, EsiError> {
            Ok(Some(RefreshToken::new(format!("refresh-{character_id}"))))
        }

        fn set(&self, character_id: u64, token: &RefreshToken) -> Result<(), EsiError> {
            if !self.works.load(Ordering::SeqCst) {
                return Err(EsiError::Keychain("locked".to_owned()));
            }
            locked(&self.saved).push((character_id, token.as_str().to_owned()));
            Ok(())
        }

        fn delete(&self, _character_id: u64) -> Result<(), EsiError> {
            Ok(())
        }
    }

    /// Renews once, then is offline: every later step fails before it could reach the network.
    struct RenewsOnce {
        login: AuthFake,
        used: AtomicBool,
    }

    impl Http for RenewsOnce {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            if self.used.swap(true, Ordering::SeqCst) {
                return Err(EsiError::Network("offline".to_owned()));
            }
            self.login.send(request)
        }
    }

    /// The real login over fakes, with One's key renewed and refused by the keychain.
    fn live_with_an_unsaved_login(dir: &Path) -> (LiveEve, LockedStore) {
        drop(open_auth(dir));
        let store = LockedStore::default();
        let mut auth = Auth::open(
            dir,
            Box::new(RenewsOnce {
                login: AuthFake {
                    calls: Arc::default(),
                },
                used: AtomicBool::new(false),
            }),
            Secrets {
                store: Box::new(store.clone()),
                fallback: None,
            },
            CLIENT_ID,
        )
        .expect("auth");
        auth.access_token(ONE, NOW).expect("renewed");
        let live = LiveEve {
            auth,
            http: Box::new(UreqHttp::new()),
            esi_dir: dir.to_path_buf(),
            jeve_dir: None,
            warning: None,
            pending: None,
            unanswered: BTreeMap::new(),
        };
        (live, store)
    }

    #[test]
    fn a_job_the_player_waits_for_reaches_the_real_login_and_ends_also_on_a_panic() {
        let dir = tempfile::tempdir().expect("dir");
        let (live, store) = live_with_an_unsaved_login(dir.path());
        let may_ask = || store.may_ask.load(Ordering::SeqCst);
        let eve: Mutex<Box<dyn EveAccess>> = Mutex::new(Box::new(live));
        assert!(!may_ask());
        assert!(while_player_waits(&eve, may_ask));
        assert!(!may_ask());
        let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            while_player_waits(&eve, || panic!("the job broke"));
        }));
        assert!(ended.is_err());
        assert!(!may_ask());
    }

    #[test]
    fn the_real_login_tells_about_an_unsaved_login() {
        let dir = tempfile::tempdir().expect("dir");
        let (mut live, _store) = live_with_an_unsaved_login(dir.path());
        let told = live.take_unsaved();
        assert_eq!(told.len(), 1);
        assert_eq!(told[0].name, "One");
        assert!(live.start_notice().is_none());
    }

    #[test]
    fn closing_waits_for_a_running_job_and_then_saves_the_login() {
        let dir = tempfile::tempdir().expect("dir");
        let (live, store) = live_with_an_unsaved_login(dir.path());
        store.works.store(true, Ordering::SeqCst);
        let closing = live.closing_switch();
        let eve: Arc<Mutex<Box<dyn EveAccess>>> = Arc::new(Mutex::new(Box::new(live)));
        let job = Arc::clone(&eve);
        let (held, holding) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let worker = std::thread::spawn(move || {
            let login = lock_eve(&job);
            held.send(()).expect("held");
            released.recv().expect("released");
            drop(login);
        });
        holding.recv().expect("the job holds the login");

        let late = close_logins(&eve, &closing, Duration::from_millis(50));
        assert_eq!(
            late,
            vec!["The app closed while a login was in use, so a login may not be saved."]
        );
        assert!(locked(&store.saved).is_empty());

        release.send(()).expect("release");
        assert!(close_logins(&eve, &closing, Duration::from_secs(30)).is_empty());
        assert_eq!(
            *locked(&store.saved),
            vec![(ONE, "refresh-90000001".to_owned())]
        );
        worker.join().expect("the job ends");
    }

    // A refresh of many characters takes the login again at once after each one. It must stop at
    // the switch, or the closing app never gets its turn.
    #[test]
    fn closing_stops_a_refresh_that_keeps_taking_the_login() {
        let dir = tempfile::tempdir().expect("dir");
        let (live, store) = live_with_an_unsaved_login(dir.path());
        let closing = live.closing_switch();
        let eve: Arc<Mutex<Box<dyn EveAccess>>> = Arc::new(Mutex::new(Box::new(live)));
        let job = Arc::clone(&eve);
        let (started, running) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut started = Some(started);
            let mut now = NOW;
            loop {
                let mut login = lock_eve(&job);
                if let Some(first) = started.take() {
                    first.send(()).expect("started");
                }
                std::thread::sleep(Duration::from_millis(5));
                // Each round is late enough to need a renewal, which fails offline.
                now += 7_200;
                match login.search_structures(ONE, "Perimeter", now) {
                    Err(EsiError::Cancelled) => return,
                    Err(EsiError::Network(_)) => {}
                    other => panic!("nothing may get past the renewal: {other:?}"),
                }
            }
        });
        running.recv().expect("the refresh runs");
        store.works.store(true, Ordering::SeqCst);

        assert!(close_logins(&eve, &closing, Duration::from_secs(30)).is_empty());
        assert_eq!(
            *locked(&store.saved),
            vec![(ONE, "refresh-90000001".to_owned())]
        );
        worker.join().expect("the refresh stops");
    }

    #[test]
    fn no_eve_has_no_character_to_open_the_market_for() {
        let mut eve = NoEve;

        let result = eve.open_market(ONE, 34, NOW);

        assert!(matches!(
            result,
            Err(EsiError::UnknownCharacter(id)) if id == ONE
        ));
    }

    #[test]
    fn opening_the_market_posts_the_type_in_the_query_with_an_empty_object() {
        let dir = tempfile::tempdir().expect("dir");
        let mut auth = open_auth(dir.path());
        let http = FakeHttp::replying(204);

        open_market_with(&mut auth, dir.path(), &http, ONE, 34, NOW).expect("open");

        let calls = http.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].method, Method::Post);
        assert_eq!(
            calls[0].url,
            "https://esi.evetech.net/ui/openwindow/marketdetails/?type_id=34"
        );
        assert_eq!(calls[0].body.as_deref(), Some(&b"{}"[..]));
    }

    #[test]
    fn opening_the_market_uses_the_chosen_characters_token() {
        let dir = tempfile::tempdir().expect("dir");
        let mut auth = open_auth(dir.path());
        let http = FakeHttp::replying(204);

        open_market_with(&mut auth, dir.path(), &http, TWO, 34, NOW).expect("open");

        let calls = http.calls();
        assert_eq!(calls.len(), 1);
        assert!(
            calls[0]
                .headers
                .iter()
                .any(|(name, value)| name == "Authorization" && value == "Bearer access-90000002")
        );
        assert!(
            !calls[0]
                .headers
                .iter()
                .any(|(_, value)| value == "Bearer access-90000001")
        );
    }

    #[test]
    fn a_forbidden_market_open_returns_the_route_without_the_query() {
        let dir = tempfile::tempdir().expect("dir");
        let mut auth = open_auth(dir.path());
        let http = FakeHttp::replying(403);

        let result = open_market_with(&mut auth, dir.path(), &http, ONE, 34, NOW);

        assert!(matches!(
            result,
            Err(EsiError::Forbidden { route }) if route == "/ui/openwindow/marketdetails/"
        ));
        assert_eq!(http.calls().len(), 1);
    }

    #[test]
    fn a_no_content_answer_means_the_market_window_opened() {
        let dir = tempfile::tempdir().expect("dir");
        let mut auth = open_auth(dir.path());
        let http = FakeHttp::replying(204);

        open_market_with(&mut auth, dir.path(), &http, ONE, 34, NOW).expect("opened");
    }

    #[test]
    fn no_eve_has_no_character_to_search_structures_or_read_structure_info() {
        let mut eve = NoEve;

        let search = eve.search_structures(ONE, "Jita", NOW);
        assert!(matches!(
            search,
            Err(EsiError::UnknownCharacter(id)) if id == ONE
        ));

        let info = eve.structure_info(ONE, 1_028_858_195_912, NOW);
        assert!(matches!(
            info,
            Err(EsiError::UnknownCharacter(id)) if id == ONE
        ));
    }

    #[test]
    fn a_short_structure_search_asks_nothing() {
        let dir = tempfile::tempdir().expect("dir");
        let (mut auth, auth_calls) = open_auth_recording(dir.path());
        let http = FakeHttp::replying(200);

        let ids =
            search_structures_with(&mut auth, dir.path(), &http, ONE, "Ji", NOW).expect("search");

        assert!(ids.is_empty());
        assert_eq!(http.calls().len(), 0);
        assert_eq!(locked(&auth_calls).len(), 0);
    }

    #[test]
    fn searching_structures_asks_with_the_chosen_characters_token() {
        let dir = tempfile::tempdir().expect("dir");
        let mut auth = open_auth(dir.path());
        let http = FakeHttp::replying_with(200, r#"{"structure":[1028858195912]}"#);

        let ids = search_structures_with(&mut auth, dir.path(), &http, TWO, "Jita Hub", NOW)
            .expect("search");

        let calls = http.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].method, Method::Get);
        assert_eq!(
            calls[0].url,
            "https://esi.evetech.net/characters/90000002/search/?categories=structure&search=Jita%20Hub"
        );
        assert!(
            calls[0]
                .headers
                .iter()
                .any(|(name, value)| name == "Authorization" && value == "Bearer access-90000002")
        );
        assert!(
            !calls[0]
                .headers
                .iter()
                .any(|(_, value)| value == "Bearer access-90000001")
        );
        assert_eq!(ids, vec![1_028_858_195_912]);
    }

    #[test]
    fn a_forbidden_structure_search_returns_no_ids() {
        let dir = tempfile::tempdir().expect("dir");
        let mut auth = open_auth(dir.path());
        let http = FakeHttp::replying(403);

        let ids =
            search_structures_with(&mut auth, dir.path(), &http, ONE, "Jita", NOW).expect("search");

        assert!(ids.is_empty());
        assert_eq!(http.calls().len(), 1);
    }

    #[test]
    fn reading_a_structure_returns_its_name_system_and_type() {
        let dir = tempfile::tempdir().expect("dir");
        let mut auth = open_auth(dir.path());
        let http = FakeHttp::replying_with(
            200,
            r#"{"name":"Jita Trade Hub","solar_system_id":30000142,"type_id":35832}"#,
        );

        let info = structure_info_with(&mut auth, dir.path(), &http, ONE, 1_028_858_195_912, NOW)
            .expect("info");

        assert_eq!(
            info,
            Some(StructureInfo {
                name: "Jita Trade Hub".into(),
                system_id: 30_000_142,
                type_id: Some(35_832),
            })
        );
        let calls = http.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].method, Method::Get);
        assert_eq!(
            calls[0].url,
            "https://esi.evetech.net/universe/structures/1028858195912/"
        );
        assert!(
            calls[0]
                .headers
                .iter()
                .any(|(name, value)| name == "Authorization" && value == "Bearer access-90000001")
        );
    }

    #[test]
    fn reading_a_structure_without_a_type_leaves_the_type_out() {
        let dir = tempfile::tempdir().expect("dir");
        let mut auth = open_auth(dir.path());
        let http = FakeHttp::replying_with(
            200,
            r#"{"name":"Jita Trade Hub","solar_system_id":30000142}"#,
        );

        let info = structure_info_with(&mut auth, dir.path(), &http, ONE, 1_028_858_195_912, NOW)
            .expect("info");

        assert_eq!(
            info,
            Some(StructureInfo {
                name: "Jita Trade Hub".into(),
                system_id: 30_000_142,
                type_id: None,
            })
        );
    }

    #[test]
    fn a_forbidden_structure_read_returns_none() {
        let dir = tempfile::tempdir().expect("dir");
        let mut auth = open_auth(dir.path());
        let http = FakeHttp::replying(403);

        let info = structure_info_with(&mut auth, dir.path(), &http, ONE, 1_028_858_195_912, NOW)
            .expect("info");

        assert_eq!(info, None);
        assert_eq!(http.calls().len(), 1);
    }

    const STRUCTURE: u64 = 1_028_858_195_912;
    const SYSTEM: u32 = 30_000_142;
    const PAGE_1: &str = r#"[{"duration":90,"is_buy_order":false,"issued":"2026-12-19T10:00:00Z","location_id":1028858195912,"min_volume":1,"order_id":11,"price":5.50,"range":"station","type_id":34,"volume_remain":100,"volume_total":500}]"#;
    const PAGE_2: &str = r#"[{"duration":90,"is_buy_order":true,"issued":"2026-12-19T10:00:00Z","location_id":1028858195912,"min_volume":1,"order_id":12,"price":4.25,"range":"region","type_id":35,"volume_remain":250,"volume_total":400}]"#;

    #[test]
    fn structure_orders_reads_every_page_with_the_characters_token() {
        let dir = tempfile::tempdir().expect("dir");
        let mut auth = open_auth(dir.path());
        let http = ScriptedHttp::new(vec![
            ScriptedHttp::reply(200, &[("x-pages", "2")], PAGE_1),
            ScriptedHttp::reply(200, &[], PAGE_2),
        ]);

        let orders =
            structure_orders_with(&mut auth, dir.path(), &http, TWO, STRUCTURE, SYSTEM, NOW)
                .expect("orders")
                .expect("some orders");

        assert_eq!(orders.len(), 2);
        assert_eq!(orders[0].order_id, 11);
        assert_eq!(orders[0].system_id, SYSTEM);
        assert_eq!(orders[0].price, Money::parse_isk("5.50").expect("price"));
        assert_eq!(orders[1].order_id, 12);
        assert_eq!(orders[1].system_id, SYSTEM);
        assert_eq!(orders[1].price, Money::parse_isk("4.25").expect("price"));
        let calls = http.calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(
            calls[0].url,
            "https://esi.evetech.net/markets/structures/1028858195912/?page=1"
        );
        assert_eq!(
            calls[1].url,
            "https://esi.evetech.net/markets/structures/1028858195912/?page=2"
        );
        assert!(
            calls
                .iter()
                .all(|call| call.headers.iter().any(|(name, value)| {
                    name == "Authorization" && value == "Bearer access-90000002"
                }))
        );
        assert!(calls.iter().all(|call| {
            !call
                .headers
                .iter()
                .any(|(_, value)| value == "Bearer access-90000001")
        }));
    }

    #[test]
    fn a_forbidden_structure_orders_read_returns_none() {
        let dir = tempfile::tempdir().expect("dir");
        let mut auth = open_auth(dir.path());
        let http = FakeHttp::replying(403);

        let orders =
            structure_orders_with(&mut auth, dir.path(), &http, ONE, STRUCTURE, SYSTEM, NOW)
                .expect("orders");

        assert_eq!(orders, None);
        assert_eq!(http.calls().len(), 1);
    }

    #[test]
    fn a_server_error_reading_structure_orders_is_an_error() {
        let dir = tempfile::tempdir().expect("dir");
        let mut auth = open_auth(dir.path());
        let http = FakeHttp::replying(500);

        let result =
            structure_orders_with(&mut auth, dir.path(), &http, ONE, STRUCTURE, SYSTEM, NOW);

        assert!(matches!(result, Err(EsiError::Server(500))));
    }

    #[test]
    fn a_structure_order_without_a_price_is_bad_data() {
        let dir = tempfile::tempdir().expect("dir");
        let mut auth = open_auth(dir.path());
        let http = FakeHttp::replying_with(
            200,
            r#"[{"duration":90,"is_buy_order":false,"issued":"2026-12-19T10:00:00Z","location_id":1028858195912,"min_volume":1,"order_id":42,"range":"region","type_id":34,"volume_remain":5,"volume_total":500}]"#,
        );

        let result =
            structure_orders_with(&mut auth, dir.path(), &http, ONE, STRUCTURE, SYSTEM, NOW);

        assert!(matches!(
            result,
            Err(EsiError::BadData { route, field, text })
                if route == "/markets/structures/{id}/"
                    && field == "orders"
                    && text.contains("order page 1 is unreadable")
                    && text.contains("price")
        ));
    }

    #[test]
    fn no_eve_has_no_character_to_read_structure_orders() {
        let mut eve = NoEve;

        let orders = eve.structure_orders(ONE, STRUCTURE, SYSTEM, NOW);

        assert!(matches!(
            orders,
            Err(EsiError::UnknownCharacter(id)) if id == ONE
        ));
    }

    fn assert_no_permission<T: std::fmt::Debug>(result: Result<T, EsiError>, expected: &str) {
        match result {
            Err(EsiError::NoPermission { permission }) => assert_eq!(permission, expected),
            other => panic!("expected NoPermission for {expected}, got {other:?}"),
        }
    }

    #[test]
    fn opening_the_market_without_item_windows_is_refused_and_sends_nothing() {
        let dir = tempfile::tempdir().expect("dir");
        let (mut auth, auth_calls) =
            open_auth_with(dir.path(), &[permissions::ASSETS], &[permissions::ASSETS]);
        let http = FakeHttp::replying(204);

        let result = open_market_with(&mut auth, dir.path(), &http, ONE, 34, NOW);

        assert_no_permission(result, "Item windows");
        assert_eq!(http.calls().len(), 0);
        assert_eq!(locked(&auth_calls).len(), 0);
    }

    #[test]
    fn opening_the_market_with_only_item_windows_still_posts() {
        let dir = tempfile::tempdir().expect("dir");
        let (mut auth, _calls) = open_auth_with(
            dir.path(),
            &[permissions::ITEM_WINDOWS],
            &[permissions::ITEM_WINDOWS],
        );
        let http = FakeHttp::replying(204);

        open_market_with(&mut auth, dir.path(), &http, ONE, 34, NOW).expect("open");

        assert_eq!(http.calls().len(), 1);
    }

    #[test]
    fn searching_structures_without_structure_search_is_refused_and_sends_nothing() {
        let dir = tempfile::tempdir().expect("dir");
        let (mut auth, auth_calls) =
            open_auth_with(dir.path(), &[permissions::ASSETS], &[permissions::ASSETS]);
        let http = FakeHttp::replying_with(200, r#"{"structure":[1028858195912]}"#);

        let result = search_structures_with(&mut auth, dir.path(), &http, ONE, "Jita", NOW);

        assert_no_permission(result, "Structure search");
        assert_eq!(http.calls().len(), 0);
        assert_eq!(locked(&auth_calls).len(), 0);
    }

    #[test]
    fn searching_structures_with_only_structure_search_still_searches() {
        let dir = tempfile::tempdir().expect("dir");
        let (mut auth, _calls) = open_auth_with(
            dir.path(),
            &[permissions::STRUCTURE_SEARCH],
            &[permissions::STRUCTURE_SEARCH],
        );
        let http = FakeHttp::replying_with(200, r#"{"structure":[1028858195912]}"#);

        let ids =
            search_structures_with(&mut auth, dir.path(), &http, ONE, "Jita", NOW).expect("search");

        assert_eq!(ids, vec![1_028_858_195_912]);
        assert_eq!(http.calls().len(), 1);
    }

    #[test]
    fn reading_a_structure_without_structure_names_is_refused_and_sends_nothing() {
        let dir = tempfile::tempdir().expect("dir");
        let (mut auth, auth_calls) =
            open_auth_with(dir.path(), &[permissions::ASSETS], &[permissions::ASSETS]);
        let http = FakeHttp::replying_with(
            200,
            r#"{"name":"Jita Trade Hub","solar_system_id":30000142}"#,
        );

        let result = structure_info_with(&mut auth, dir.path(), &http, ONE, 1_028_858_195_912, NOW);

        assert_no_permission(result, "Structure names");
        assert_eq!(http.calls().len(), 0);
        assert_eq!(locked(&auth_calls).len(), 0);
    }

    #[test]
    fn reading_a_structure_with_only_structure_names_still_reads() {
        let dir = tempfile::tempdir().expect("dir");
        let (mut auth, _calls) = open_auth_with(
            dir.path(),
            &[permissions::STRUCTURE_NAMES],
            &[permissions::STRUCTURE_NAMES],
        );
        let http = FakeHttp::replying_with(
            200,
            r#"{"name":"Jita Trade Hub","solar_system_id":30000142}"#,
        );

        let info = structure_info_with(&mut auth, dir.path(), &http, ONE, 1_028_858_195_912, NOW)
            .expect("info");

        assert_eq!(
            info.map(|info| info.name),
            Some("Jita Trade Hub".to_owned())
        );
        assert_eq!(http.calls().len(), 1);
    }

    #[test]
    fn reading_structure_orders_without_structure_markets_is_refused_and_sends_nothing() {
        let dir = tempfile::tempdir().expect("dir");
        let (mut auth, auth_calls) =
            open_auth_with(dir.path(), &[permissions::ASSETS], &[permissions::ASSETS]);
        let http = FakeHttp::replying_with(200, PAGE_1);

        let result =
            structure_orders_with(&mut auth, dir.path(), &http, ONE, STRUCTURE, SYSTEM, NOW);

        assert_no_permission(result, "Structure markets");
        assert_eq!(http.calls().len(), 0);
        assert_eq!(locked(&auth_calls).len(), 0);
    }

    #[test]
    fn reading_structure_orders_with_only_structure_markets_still_reads() {
        let dir = tempfile::tempdir().expect("dir");
        let (mut auth, _calls) = open_auth_with(
            dir.path(),
            &[permissions::STRUCTURE_MARKETS],
            &[permissions::STRUCTURE_MARKETS],
        );
        let http = FakeHttp::replying_with(200, PAGE_1);

        let orders =
            structure_orders_with(&mut auth, dir.path(), &http, ONE, STRUCTURE, SYSTEM, NOW)
                .expect("orders")
                .expect("some orders");

        assert_eq!(orders.len(), 1);
        assert_eq!(http.calls().len(), 1);
    }

    #[test]
    fn reading_skills_and_standings_without_either_permission_is_refused_and_sends_nothing() {
        let dir = tempfile::tempdir().expect("dir");
        let (mut auth, auth_calls) = open_auth_with(
            dir.path(),
            &[permissions::STANDINGS],
            &[permissions::STANDINGS],
        );
        let http = ScriptedHttp::new(Vec::new());

        let result = read_skills_and_standings_with(&mut auth, dir.path(), &http, ONE, NOW);

        assert_no_permission(result, "Skills");
        assert_eq!(http.calls().len(), 0);
        assert_eq!(locked(&auth_calls).len(), 0);

        let dir = tempfile::tempdir().expect("dir");
        let (mut auth, auth_calls) =
            open_auth_with(dir.path(), &[permissions::SKILLS], &[permissions::SKILLS]);
        let http = ScriptedHttp::new(Vec::new());

        let result = read_skills_and_standings_with(&mut auth, dir.path(), &http, ONE, NOW);

        assert_no_permission(result, "Standings");
        assert_eq!(http.calls().len(), 0);
        assert_eq!(locked(&auth_calls).len(), 0);
    }

    #[test]
    fn skills_alone_need_no_standings_permission() {
        let dir = tempfile::tempdir().expect("dir");
        let (mut auth, _calls) =
            open_auth_with(dir.path(), &[permissions::SKILLS], &[permissions::SKILLS]);
        let http = FakeHttp::replying_with(200, r#"{"skills":[],"total_sp":0}"#);
        read_skills_with(&mut auth, dir.path(), &http, ONE, NOW).expect("the skills");
        assert_eq!(http.calls().len(), 1, "only the skills are asked for");

        let dir = tempfile::tempdir().expect("dir");
        let (mut auth, auth_calls) = open_auth_with(
            dir.path(),
            &[permissions::STANDINGS],
            &[permissions::STANDINGS],
        );
        let http = FakeHttp::replying_with(200, r#"{"skills":[],"total_sp":0}"#);
        assert_no_permission(
            read_skills_with(&mut auth, dir.path(), &http, ONE, NOW),
            "Skills",
        );
        assert_eq!(http.calls().len(), 0);
        assert_eq!(locked(&auth_calls).len(), 0);
    }

    #[test]
    fn reading_skills_and_standings_with_both_permissions_still_reads() {
        let dir = tempfile::tempdir().expect("dir");
        let scopes = [permissions::SKILLS, permissions::STANDINGS];
        let (mut auth, _calls) = open_auth_with(dir.path(), &scopes, &scopes);
        let http = ScriptedHttp::new(vec![
            ScriptedHttp::reply(
                200,
                &[],
                r#"{"skills":[{"skill_id":3327,"active_skill_level":4}],"total_sp":12345}"#,
            ),
            ScriptedHttp::reply(200, &[], "[]"),
        ]);

        let (skills, standings) =
            read_skills_and_standings_with(&mut auth, dir.path(), &http, ONE, NOW)
                .expect("skills and standings");

        assert_eq!(skills.total_sp, 12_345);
        assert_eq!(skills.levels.get(&3327), Some(&4));
        assert!(standings.is_empty());
        assert_eq!(http.calls().len(), 2);
    }

    #[test]
    fn reading_wallet_history_without_wallet_is_refused_and_sends_nothing() {
        let dir = tempfile::tempdir().expect("dir");
        let (mut auth, auth_calls) =
            open_auth_with(dir.path(), &[permissions::ASSETS], &[permissions::ASSETS]);
        let http = ScriptedHttp::new(Vec::new());

        let result = read_wallet_history_with(&mut auth, dir.path(), &http, ONE, NOW);

        assert_no_permission(result, "Wallet");
        assert_eq!(http.calls().len(), 0);
        assert_eq!(locked(&auth_calls).len(), 0);
    }

    #[test]
    fn reading_wallet_history_with_only_wallet_still_reads() {
        let dir = tempfile::tempdir().expect("dir");
        let (mut auth, _calls) =
            open_auth_with(dir.path(), &[permissions::WALLET], &[permissions::WALLET]);
        let http = ScriptedHttp::new(vec![
            ScriptedHttp::reply(200, &[], "[]"),
            ScriptedHttp::reply(200, &[], "[]"),
        ]);

        let (journal, transactions) =
            read_wallet_history_with(&mut auth, dir.path(), &http, ONE, NOW)
                .expect("wallet history");

        assert!(journal.is_empty());
        assert!(transactions.is_empty());
        assert_eq!(http.calls().len(), 2);
    }

    #[test]
    fn naming_structures_asks_only_the_permitted_character() {
        let dir = tempfile::tempdir().expect("dir");
        let (auth, auth_calls) = open_auth_with(
            dir.path(),
            &[permissions::STRUCTURE_NAMES],
            &[permissions::ITEM_WINDOWS],
        );
        let calls: Arc<Mutex<Vec<HttpRequest>>> = Arc::default();
        let http = FakeHttp {
            status: 200,
            body: br#"{"name":"Home Fort","solar_system_id":30004759}"#.to_vec(),
            calls: Arc::clone(&calls),
        };
        let mut live = LiveEve {
            auth,
            http: Box::new(http),
            esi_dir: dir.path().to_path_buf(),
            jeve_dir: None,
            warning: None,
            pending: None,
            unanswered: BTreeMap::new(),
        };
        let structure = i64::try_from(STRUCTURE).expect("structure id");
        let mut names = StructureNames::new();

        let report = live
            .name_structures(&mut names, &[structure], NOW)
            .expect("named");

        assert_eq!(report.asked, 1);
        assert!(report.failed.is_empty());
        let sent = locked(&calls);
        assert_eq!(sent.len(), 1);
        assert_eq!(
            sent[0].url,
            "https://esi.evetech.net/universe/structures/1028858195912"
        );
        assert!(
            sent[0].headers.iter().any(|(name, value)| {
                name == "Authorization" && value == "Bearer access-90000001"
            })
        );
        let auth_sent = locked(&auth_calls);
        assert_eq!(auth_sent.len(), 1);
        assert!(
            String::from_utf8_lossy(auth_sent[0].body.as_deref().unwrap_or_default())
                .contains("refresh-90000001")
        );
    }

    #[test]
    fn naming_structures_with_no_permitted_character_asks_nothing_and_keeps_the_names() {
        let dir = tempfile::tempdir().expect("dir");
        let (auth, auth_calls) = open_auth_with(
            dir.path(),
            &[permissions::ITEM_WINDOWS],
            &[permissions::ITEM_WINDOWS],
        );
        let calls: Arc<Mutex<Vec<HttpRequest>>> = Arc::default();
        let http = FakeHttp {
            status: 200,
            body: br#"{"name":"Home Fort","solar_system_id":30004759}"#.to_vec(),
            calls: Arc::clone(&calls),
        };
        let mut live = LiveEve {
            auth,
            http: Box::new(http),
            esi_dir: dir.path().to_path_buf(),
            jeve_dir: None,
            warning: None,
            pending: None,
            unanswered: BTreeMap::new(),
        };
        let structure = i64::try_from(STRUCTURE).expect("structure id");
        let mut names = StructureNames::from([(
            structure,
            places::StructureEntry {
                name: Some("Held".to_owned()),
                system_id: Some(SYSTEM),
                refused: false,
                checked_at: 1,
            },
        )]);
        let before = names.clone();

        let report = live
            .name_structures(&mut names, &[structure], NOW)
            .expect("nothing asked");

        assert_eq!(report.asked, 0);
        assert!(report.failed.is_empty());
        assert!(locked(&calls).is_empty());
        assert!(locked(&auth_calls).is_empty());
        assert_eq!(names, before);
    }

    #[test]
    fn named_parties_are_kept_and_a_failed_ask_still_returns_them() {
        let dir = tempfile::tempdir().expect("dir");
        let ids = BTreeSet::from([123]);
        let http = FakeHttp::replying_with(
            200,
            r#"[{"category":"character","id":123,"name":"Pilot One"}]"#,
        );

        let (names, report) = name_parties_in(dir.path(), &http, &ids, NOW);
        assert_eq!(names[&123].name.as_deref(), Some("Pilot One"));
        assert!(report.learned);
        assert!(!report.due_left);
        assert!(report.failed.is_none());
        assert_eq!(http.calls().len(), 1);

        let cached = FakeHttp::replying(500);
        let (again, report) = name_parties_in(dir.path(), &cached, &ids, NOW);
        assert_eq!(again, names);
        assert!(!report.learned);
        assert!(!report.due_left);
        assert!(cached.calls().is_empty());

        let failed = FakeHttp::replying(500);
        let with_new = BTreeSet::from([123, 456]);
        let (kept, report) = name_parties_in(dir.path(), &failed, &with_new, NOW);
        assert_eq!(kept, names);
        assert!(report.failed.is_some());
        assert!(report.due_left);
        assert_eq!(failed.calls().len(), 1);
    }

    #[test]
    fn a_damaged_names_file_counts_as_empty_and_is_replaced_by_the_next_save() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("names.json");
        fs::write(&path, "not json").expect("write");
        let ids = BTreeSet::from([123]);
        let http = FakeHttp::replying_with(
            200,
            r#"[{"category":"character","id":123,"name":"Pilot One"}]"#,
        );

        let (names, report) = name_parties_in(dir.path(), &http, &ids, NOW);

        assert_eq!(names[&123].name.as_deref(), Some("Pilot One"));
        assert!(report.learned);
        assert_eq!(http.calls().len(), 1);
        assert_eq!(names::load_names(dir.path()).expect("replaced"), names);
    }

    #[test]
    fn no_eve_keeps_no_party_names() {
        let mut eve = NoEve;

        let names = eve
            .name_parties(&BTreeSet::from([123]), NOW)
            .expect("empty names");

        assert!(names.is_empty());
    }
}
