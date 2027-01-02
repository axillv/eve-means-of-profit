//! Reads the order books of the open orders' markets and keeps them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use mop_core::industry::TypeId;
use mop_esi::error::EsiError;
use mop_esi::http::Http;
use mop_esi::layer::Layer;
use mop_esi::places::FIRST_STRUCTURE_ID;
use mop_market::book::{self, Order};
use mop_market::plex::GLOBAL_PLEX_REGION;
use mop_sde::Sde;
use mop_store::{OrderBook, Store};

use crate::orders::kept::Kept;
use crate::session::{EveAccess, lock_eve};

/// Advanced Broker Relations, the skill that lowers the fee for changing an order's price.
const RELIST_SKILL: TypeId = 16_597;
/// How many books in a row may fail before the app treats EVE as down and stops asking.
const FAILED_ITEMS_TO_STOP: usize = 5;

/// One open order's market: its item, region, location and the character that placed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wanted {
    pub type_id: TypeId,
    pub region: u32,
    pub location_id: i64,
    pub character_id: u64,
}

/// The markets to read and the paths the worker uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub wanted: Vec<Wanted>,
    pub characters: Vec<u64>,
    pub now: i64,
    /// The player's own orders now, also those of a corporation.
    pub own: BTreeSet<u64>,
    /// The file of this page's own reads, see [`crate::orders::kept::FILE`].
    pub books_file: PathBuf,
    pub data_dir: PathBuf,
}

/// What one update did: books read, items skipped, why it stopped early, and relist levels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub read: usize,
    pub skipped: BTreeSet<TypeId>,
    /// Structures with an open order where none of the characters may dock.
    pub refused: BTreeSet<i64>,
    pub stopped: Option<String>,
    pub relist_levels: BTreeMap<u64, u8>,
}

/// The saved books of a set of markets, keyed by region and item: up to two of each, newest first.
pub type Books = BTreeMap<(u32, TypeId), Vec<OrderBook>>;

/// What the page compares its orders with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Loaded {
    pub books: Books,
    /// Orders in the books that were the player's own when the books were read.
    pub own: BTreeSet<u64>,
}

/// What came of trying to read one structure.
enum StructureState {
    Read { region: u32, orders: Vec<Order> },
    Refused,
    Failed { message: String, stops: bool },
}

/// Reads each wanted market's order book, merges the structures' orders, and saves them.
pub fn update(
    request: &Request,
    http: &dyn Http,
    eve: &Mutex<Box<dyn EveAccess>>,
) -> Result<Outcome, String> {
    // This page's reads stay apart from the books of the Markets page, which hold other
    // structures' orders and are only good together with that page's own update.
    let mut kept = Kept::read(&request.books_file);
    let pairs = distinct_pairs(&request.wanted);
    let structures = structures_to_read(request);
    let mut structure_states = BTreeMap::new();
    let mut stopped_from_structures = None;
    if !structures.is_empty() {
        let sde = Sde::open(&request.data_dir.join("sde.sqlite"))
            .map_err(|error| format!("Could not open the game data: {error}"))?;
        for (&id, preferred) in &structures {
            let state = read_structure(id, *preferred, request, &sde, eve);
            let stop_message = if let StructureState::Failed {
                message,
                stops: true,
            } = &state
            {
                Some(message.clone())
            } else {
                None
            };
            structure_states.insert(id, state);
            if let Some(message) = stop_message {
                stopped_from_structures = Some(message);
                break;
            }
        }
    }
    let mut outcome = Outcome {
        read: 0,
        skipped: BTreeSet::new(),
        refused: structure_states
            .iter()
            .filter(|(_, state)| matches!(state, StructureState::Refused))
            .map(|(&id, _)| id)
            .collect(),
        stopped: None,
        relist_levels: BTreeMap::new(),
    };
    if let Some(message) = stopped_from_structures {
        for &(_, type_id) in &pairs {
            outcome.skipped.insert(type_id);
        }
        outcome.stopped = Some(message);
    } else {
        outcome.stopped = update_pairs(
            request,
            http,
            &pairs,
            &structure_states,
            &mut kept,
            &mut outcome,
        )?;
    }
    kept.own.extend(&request.own);
    kept.keep_only(&pairs);
    kept.write(&request.books_file)
        .map_err(|error| format!("Could not save the order books: {error}"))?;
    outcome.relist_levels = relist_levels(request, eve);
    Ok(outcome)
}

/// The distinct (region, item) pairs the wanted orders need, in first-seen order.
fn distinct_pairs(wanted: &[Wanted]) -> Vec<(u32, TypeId)> {
    let mut seen = BTreeSet::new();
    let mut pairs = Vec::new();
    for item in wanted {
        let pair = (item.region, item.type_id);
        if seen.insert(pair) {
            pairs.push(pair);
        }
    }
    pairs
}

/// The structures to read once each, with the character that placed an order there. PLEX trades in
/// one market for all of EVE, which needs no login, so its orders name no structure.
fn structures_to_read(request: &Request) -> BTreeMap<i64, u64> {
    let mut structures = BTreeMap::new();
    for item in &request.wanted {
        let global = u64::from(item.region) == GLOBAL_PLEX_REGION;
        if item.location_id >= FIRST_STRUCTURE_ID && !global {
            structures
                .entry(item.location_id)
                .or_insert(item.character_id);
        }
    }
    structures
}

/// Reads one structure's info and orders, trying the preferred character first and then the rest.
fn read_structure(
    id: i64,
    preferred: u64,
    request: &Request,
    sde: &Sde,
    eve: &Mutex<Box<dyn EveAccess>>,
) -> StructureState {
    let characters = character_order(preferred, &request.characters);
    let mut last_error = None;
    let mut stops = false;
    let mut answered_by = None;
    for &character in &characters {
        let answer = {
            let mut login = lock_eve(eve);
            login.structure_info(character, id, request.now)
        };
        match answer {
            Ok(Some(info)) => {
                answered_by = Some((character, info.system_id));
                break;
            }
            Ok(None) => {}
            Err(error) => {
                if stops_every_request(&error) {
                    stops = true;
                }
                last_error = Some(error.to_string());
                if stops {
                    break;
                }
            }
        }
    }
    let Some((answered_by, system)) = answered_by else {
        return match last_error {
            Some(message) => StructureState::Failed {
                message: format!("Could not read structure {id}: {message}"),
                stops,
            },
            None => StructureState::Refused,
        };
    };
    let region = match sde.system(system) {
        Ok(Some(system)) => system.region_id,
        Ok(None) => {
            return StructureState::Failed {
                message: format!("The system of structure {id} is not in the game data."),
                stops: false,
            };
        }
        Err(error) => {
            return StructureState::Failed {
                message: format!("Could not read the system of structure {id}: {error}"),
                stops: false,
            };
        }
    };
    let Ok(structure_id) = u64::try_from(id) else {
        return StructureState::Failed {
            message: "A structure id is outside the supported range.".to_owned(),
            stops: false,
        };
    };
    let mut order_tries = Vec::with_capacity(characters.len());
    order_tries.push(answered_by);
    for &character in &characters {
        if character != answered_by {
            order_tries.push(character);
        }
    }
    let mut last_error = None;
    let mut stops = false;
    for character in order_tries {
        let answer = {
            let mut login = lock_eve(eve);
            login.structure_orders(character, structure_id, system, request.now)
        };
        match answer {
            Ok(Some(orders)) => {
                return StructureState::Read { region, orders };
            }
            Ok(None) => {}
            Err(error) => {
                if stops_every_request(&error) {
                    stops = true;
                }
                last_error = Some(error.to_string());
                if stops {
                    break;
                }
            }
        }
    }
    match last_error {
        Some(message) => StructureState::Failed {
            message: format!("Could not read structure {id}: {message}"),
            stops,
        },
        None => StructureState::Refused,
    }
}

/// The characters to ask, with the preferred one first and each character once.
fn character_order(preferred: u64, characters: &[u64]) -> Vec<u64> {
    let mut seen = BTreeSet::new();
    let mut order = Vec::new();
    for character in std::iter::once(preferred).chain(characters.iter().copied()) {
        if seen.insert(character) {
            order.push(character);
        }
    }
    order
}

/// Reads and saves each needed region book, skipping a failed item and stopping when EVE asks.
fn update_pairs(
    request: &Request,
    http: &dyn Http,
    pairs: &[(u32, TypeId)],
    structures: &BTreeMap<i64, StructureState>,
    kept: &mut Kept,
    outcome: &mut Outcome,
) -> Result<Option<String>, String> {
    let mut layer = Layer::open(&request.data_dir.join("esi"), http)
        .map_err(|error| format!("Could not open the market books: {error}"))?;
    let mut stopped = None;
    let mut failures_in_a_row: usize = 0;
    for &(region, type_id) in pairs {
        if stopped.is_some() {
            outcome.skipped.insert(type_id);
            continue;
        }
        // No request was made for this item, so it says nothing about whether EVE is down.
        if failed_structure((region, type_id), request, structures) {
            outcome.skipped.insert(type_id);
            continue;
        }
        match book::fetch_orders(&mut layer, request.now, region, type_id) {
            Ok(fetched) => {
                let mut orders = fetched.orders;
                add_read_structures(&mut orders, region, type_id, structures);
                let book = OrderBook {
                    region,
                    type_id,
                    fetched_at: request.now,
                    orders,
                };
                kept.books.insert((region, type_id), book);
                outcome.read = outcome
                    .read
                    .checked_add(1)
                    .ok_or_else(|| "The read count is outside the supported range.".to_owned())?;
                failures_in_a_row = 0;
            }
            Err(error) => {
                let message = format!(
                    "Could not read the order book for item {type_id} in region {region}: {error}"
                );
                outcome.skipped.insert(type_id);
                if stops_item_requests(&error) {
                    stopped = Some(message);
                } else {
                    record_failure(&mut failures_in_a_row, &mut stopped, message)?;
                }
            }
        }
    }
    Ok(stopped)
}

/// Adds one failure to the streak, stopping once the streak is long enough.
fn record_failure(
    failures_in_a_row: &mut usize,
    stopped: &mut Option<String>,
    message: String,
) -> Result<(), String> {
    let next = failures_in_a_row
        .checked_add(1)
        .ok_or_else(|| "The failure count is outside the supported range.".to_owned())?;
    *failures_in_a_row = next;
    if *failures_in_a_row >= FAILED_ITEMS_TO_STOP {
        *stopped = Some(message);
    }
    Ok(())
}

/// Whether a structure with one of this pair's orders could not be read. Its older book stays then.
fn failed_structure(
    pair: (u32, TypeId),
    request: &Request,
    structures: &BTreeMap<i64, StructureState>,
) -> bool {
    request
        .wanted
        .iter()
        .filter(|item| {
            (item.region, item.type_id) == pair && u64::from(item.region) != GLOBAL_PLEX_REGION
        })
        .any(|item| {
            matches!(
                structures.get(&item.location_id),
                Some(StructureState::Failed { .. })
            )
        })
}

/// Appends the read structures' orders of this item in this region, skipping ids already there.
fn add_read_structures(
    orders: &mut Vec<Order>,
    region: u32,
    type_id: TypeId,
    structures: &BTreeMap<i64, StructureState>,
) {
    if u64::from(region) == GLOBAL_PLEX_REGION {
        return;
    }
    let mut seen: BTreeSet<u64> = orders.iter().map(|order| order.order_id).collect();
    for state in structures.values() {
        let StructureState::Read {
            region: structure_region,
            orders: extra,
        } = state
        else {
            continue;
        };
        if *structure_region != region {
            continue;
        }
        for order in extra.iter().filter(|order| order.type_id == type_id) {
            if seen.insert(order.order_id) {
                orders.push(order.clone());
            }
        }
    }
}

/// Whether EVE asks the app as a whole to wait. A refused or expired login is one character's own
/// trouble: the next character may still read the structure, and a region's book needs no login.
fn stops_every_request(error: &EsiError) -> bool {
    matches!(
        error,
        EsiError::ErrorLimited { .. } | EsiError::RateLimited { .. }
    )
}

/// Whether an ESI answer means asking for more items would only fail too.
fn stops_item_requests(error: &EsiError) -> bool {
    matches!(
        error,
        EsiError::ErrorLimited { .. }
            | EsiError::RateLimited { .. }
            | EsiError::Forbidden { .. }
            | EsiError::LoginExpired
    )
}

/// Each wanted character's Advanced Broker Relations level; an error leaves it out.
fn relist_levels(request: &Request, eve: &Mutex<Box<dyn EveAccess>>) -> BTreeMap<u64, u8> {
    let characters: BTreeSet<u64> = request
        .wanted
        .iter()
        .map(|item| item.character_id)
        .collect();
    let mut levels = BTreeMap::new();
    for character in characters {
        let answer = {
            let mut login = lock_eve(eve);
            login.read_skills_and_standings(character, request.now)
        };
        if let Ok((skills, _standings)) = answer {
            let level = skills.levels.get(&RELIST_SKILL).copied().unwrap_or(0);
            levels.insert(character, level);
        }
    }
    levels
}

/// Reads the saved books of the keys from the player's data, where the Markets page keeps its own,
/// and from this page's file; a missing one is left out.
pub fn load(
    user_db: &Path,
    books_file: &Path,
    now: i64,
    keys: &BTreeSet<(u32, TypeId)>,
) -> Result<Loaded, String> {
    let kept = Kept::read(books_file);
    let store = Store::open(user_db, now)
        .map_err(|error| format!("Could not open the store: {error}"))?
        .store;
    let mut books = Books::new();
    for &key in keys {
        let markets = store
            .order_book(key.0, key.1)
            .map_err(|error| format!("Could not read the saved order book: {error}"))?;
        let mut held: Vec<OrderBook> = kept.books.get(&key).cloned().into_iter().collect();
        held.extend(markets);
        held.sort_by_key(|book| std::cmp::Reverse(book.fetched_at));
        if !held.is_empty() {
            books.insert(key, held);
        }
    }
    Ok(Loaded {
        books,
        own: kept.own,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

    use mop_core::money::Money;
    use mop_esi::character_data::{CharacterData, Kind, Refreshed};
    use mop_esi::characters::Character;
    use mop_esi::error::EsiError;
    use mop_esi::http::{Http, HttpRequest, HttpResponse};
    use mop_esi::places::{NamingReport, StructureNames};
    use mop_esi::skills::{CharacterSkills, NpcStanding};
    use mop_sde::import;
    use mop_store::Store;
    use rusqlite::{Connection, params};
    use tempfile::TempDir;

    use super::*;
    use crate::session::eve::StructureInfo;
    use crate::session::{EveAccess, PendingLogin};

    const NOW: i64 = 1_800_000_000;
    const EARLIER: i64 = NOW - 100;
    const AT_NOW: &str = "Mon, 12 Jan 1970 13:46:40 GMT";
    const FORGE: u32 = 10_000_002;
    const DOMAIN: u32 = 10_000_043;
    const JITA_SYSTEM: u32 = 30_000_142;
    const AMARR_SYSTEM: u32 = 30_002_187;
    const JITA: i64 = 60_003_760;
    const AMARR: i64 = 60_008_494;
    const STRUCTURE: i64 = 1_035_466_617_946;
    const TRITANIUM: TypeId = 34;
    const PYERITE: TypeId = 35;
    const MEXALLON: TypeId = 36;
    const EXPIRED: &str = "expired";
    const LIMITED: &str = "limited";

    type MarketKey = (u32, TypeId);
    type OrderAnswer = Result<Option<Vec<Order>>, String>;

    fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn id_u64(id: i64) -> u64 {
        u64::try_from(id).expect("a positive id")
    }

    struct Env {
        _dir: TempDir,
        data: PathBuf,
        user_db: PathBuf,
        books_file: PathBuf,
    }

    fn env() -> Env {
        let dir = TempDir::new().expect("a temporary directory");
        let data = dir.path().join("data");
        std::fs::create_dir_all(data.join("esi")).expect("the esi folder");
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../sde/tests/fixtures/sde-3607705");
        import(&fixture, &data.join("sde.sqlite")).expect("the fixture imports");
        let db = Connection::open(data.join("sde.sqlite")).expect("the game data opens");
        db.execute(
            "INSERT INTO regions (region_id, name) VALUES (?1, ?2)",
            params![i64::from(DOMAIN), "Domain"],
        )
        .expect("the region is named");
        db.execute(
            "INSERT INTO systems (system_id, name, name_lower, region_id, security_millionths) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                i64::from(AMARR_SYSTEM),
                "Amarr",
                "amarr",
                i64::from(DOMAIN),
                1_000_000_i32
            ],
        )
        .expect("the system is named");
        db.execute(
            "INSERT INTO stations (id, name, system_id) VALUES (?1, ?2, ?3)",
            params![
                AMARR,
                "Amarr VIII (FromOris) - Emperor Family Academy",
                i64::from(AMARR_SYSTEM)
            ],
        )
        .expect("the station is named");
        drop(db);
        let user_db = dir.path().join("user.sqlite");
        let books_file = dir.path().join(crate::orders::kept::FILE);
        Env {
            _dir: dir,
            data,
            user_db,
            books_file,
        }
    }

    #[derive(Clone)]
    enum Reply {
        Orders(String),
        Status(u16, Vec<(String, String)>),
    }

    impl Reply {
        fn orders(orders: &[String]) -> Self {
            Reply::Orders(format!("[{}]", orders.join(",")))
        }

        fn status(status: u16, headers: &[(&str, &str)]) -> Self {
            Reply::Status(
                status,
                headers
                    .iter()
                    .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                    .collect(),
            )
        }
    }

    #[derive(Clone, Default)]
    struct EsiFake {
        calls: Arc<Mutex<Vec<String>>>,
        replies: Arc<BTreeMap<MarketKey, Reply>>,
    }

    impl EsiFake {
        fn new(replies: BTreeMap<MarketKey, Reply>) -> Self {
            Self {
                calls: Arc::default(),
                replies: Arc::new(replies),
            }
        }

        fn calls(&self) -> Vec<String> {
            locked(&self.calls).clone()
        }
    }

    fn market_key(url: &str) -> MarketKey {
        let region = url
            .split("/markets/")
            .nth(1)
            .and_then(|rest| rest.split('/').next())
            .and_then(|text| text.parse::<u32>().ok())
            .expect("a region in the URL");
        let type_id = url
            .split("type_id=")
            .nth(1)
            .and_then(|rest| rest.split('&').next())
            .and_then(|text| text.parse::<TypeId>().ok())
            .expect("a type id in the URL");
        (region, type_id)
    }

    impl Http for EsiFake {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            locked(&self.calls).push(request.url.clone());
            let key = market_key(&request.url);
            match self.replies.get(&key) {
                Some(Reply::Orders(body)) => Ok(HttpResponse {
                    status: 200,
                    headers: vec![("last-modified".to_owned(), AT_NOW.to_owned())],
                    body: body.clone().into_bytes(),
                }),
                Some(Reply::Status(status, headers)) => Ok(HttpResponse {
                    status: *status,
                    headers: headers.clone(),
                    body: Vec::new(),
                }),
                None => Err(EsiError::Network(format!(
                    "unexpected request {}",
                    request.url
                ))),
            }
        }
    }

    /// A scripted failure: the two named texts give an expired login and an error limit, any
    /// other one a network error.
    fn failure(text: String) -> EsiError {
        match text.as_str() {
            EXPIRED => EsiError::LoginExpired,
            LIMITED => EsiError::ErrorLimited { reset_seconds: 30 },
            _ => EsiError::Network(text),
        }
    }

    #[derive(Default)]
    struct EveState {
        infos: BTreeMap<(u64, i64), Result<Option<StructureInfo>, String>>,
        orders: BTreeMap<(u64, u64), OrderAnswer>,
        skills: BTreeMap<u64, Result<(CharacterSkills, Vec<NpcStanding>), String>>,
        info_calls: Vec<(u64, i64)>,
        order_calls: Vec<(u64, u64, u32)>,
        skill_calls: Vec<u64>,
    }

    #[derive(Clone, Default)]
    struct EveFake {
        state: Arc<Mutex<EveState>>,
    }

    impl EveFake {
        fn set_info(
            &self,
            character: u64,
            structure: i64,
            answer: Result<Option<StructureInfo>, String>,
        ) {
            locked(&self.state)
                .infos
                .insert((character, structure), answer);
        }

        fn set_orders(&self, character: u64, structure: u64, answer: OrderAnswer) {
            locked(&self.state)
                .orders
                .insert((character, structure), answer);
        }

        fn set_skills(
            &self,
            character: u64,
            answer: Result<(CharacterSkills, Vec<NpcStanding>), String>,
        ) {
            locked(&self.state).skills.insert(character, answer);
        }

        fn info_calls(&self) -> Vec<(u64, i64)> {
            locked(&self.state).info_calls.clone()
        }

        fn order_calls(&self) -> Vec<(u64, u64, u32)> {
            locked(&self.state).order_calls.clone()
        }

        fn skill_calls(&self) -> Vec<u64> {
            locked(&self.state).skill_calls.clone()
        }
    }

    impl EveAccess for EveFake {
        fn characters(&self) -> Vec<Character> {
            Vec::new()
        }

        fn begin_login(&mut self) -> Result<PendingLogin, String> {
            Err("no login in tests".to_owned())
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

        fn structure_info(
            &mut self,
            character_id: u64,
            structure_id: i64,
            _now: i64,
        ) -> Result<Option<StructureInfo>, EsiError> {
            let mut state = locked(&self.state);
            state.info_calls.push((character_id, structure_id));
            state
                .infos
                .get(&(character_id, structure_id))
                .cloned()
                .unwrap_or(Ok(None))
                .map_err(failure)
        }

        fn structure_orders(
            &mut self,
            character_id: u64,
            structure_id: u64,
            system: u32,
            _now: i64,
        ) -> Result<Option<Vec<Order>>, EsiError> {
            let mut state = locked(&self.state);
            state.order_calls.push((character_id, structure_id, system));
            state
                .orders
                .get(&(character_id, structure_id))
                .cloned()
                .unwrap_or(Ok(None))
                .map_err(failure)
        }

        fn read_skills_and_standings(
            &mut self,
            character_id: u64,
            _now: i64,
        ) -> Result<(CharacterSkills, Vec<NpcStanding>), EsiError> {
            let mut state = locked(&self.state);
            state.skill_calls.push(character_id);
            match state.skills.get(&character_id).cloned() {
                Some(Ok(answer)) => Ok(answer),
                Some(Err(message)) => Err(EsiError::Network(message)),
                None => Ok((
                    CharacterSkills {
                        levels: BTreeMap::new(),
                        total_sp: 0,
                    },
                    Vec::new(),
                )),
            }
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

    fn raw_order(
        order_id: u64,
        type_id: TypeId,
        location_id: i64,
        system_id: u32,
        is_buy: bool,
        price: &str,
        units: u64,
    ) -> Order {
        Order {
            order_id,
            type_id,
            location_id: id_u64(location_id),
            system_id,
            is_buy,
            price: Money::parse_isk(price).expect("a price"),
            volume_remain: units,
            range: book::Range::Station,
        }
    }

    fn esi_order(
        order_id: u64,
        type_id: TypeId,
        location_id: i64,
        system_id: u32,
        is_buy: bool,
        price: &str,
        units: u64,
    ) -> String {
        let location_id = id_u64(location_id);
        format!(
            r#"{{"order_id":{order_id},"type_id":{type_id},"location_id":{location_id},"system_id":{system_id},"is_buy_order":{is_buy},"price":{price},"volume_remain":{units},"range":"station"}}"#
        )
    }

    fn wanted(type_id: TypeId, region: u32, location_id: i64, character_id: u64) -> Wanted {
        Wanted {
            type_id,
            region,
            location_id,
            character_id,
        }
    }

    fn request(env: &Env, wanted: Vec<Wanted>) -> Request {
        Request {
            wanted,
            characters: Vec::new(),
            now: NOW,
            own: BTreeSet::new(),
            books_file: env.books_file.clone(),
            data_dir: env.data.clone(),
        }
    }

    fn save(path: &Path, region: u32, type_id: TypeId, at: i64, orders: &[Order]) {
        Store::open(path, NOW)
            .expect("the store opens")
            .store
            .save_order_book(region, type_id, at, orders)
            .expect("the book saves");
    }

    fn login(fake: &EveFake) -> Mutex<Box<dyn EveAccess>> {
        Mutex::new(Box::new(fake.clone()))
    }

    fn skills(levels: &[(TypeId, u8)]) -> (CharacterSkills, Vec<NpcStanding>) {
        (
            CharacterSkills {
                levels: levels.iter().copied().collect(),
                total_sp: 0,
            },
            Vec::new(),
        )
    }

    fn structure_info(system: u32) -> StructureInfo {
        StructureInfo {
            name: "Trade Fort".to_owned(),
            system_id: system,
            type_id: None,
        }
    }

    #[test]
    fn one_pair_is_asked_once_for_two_orders() {
        let env = env();
        let esi = EsiFake::new(BTreeMap::from([(
            (FORGE, TRITANIUM),
            Reply::orders(&[
                esi_order(1, TRITANIUM, JITA, JITA_SYSTEM, false, "4.00", 100),
                esi_order(2, TRITANIUM, JITA, JITA_SYSTEM, true, "3.90", 50),
            ]),
        )]));
        let eve = login(&EveFake::default());
        let request = request(
            &env,
            vec![
                wanted(TRITANIUM, FORGE, JITA, 9001),
                wanted(TRITANIUM, FORGE, JITA, 9002),
            ],
        );
        let outcome = update(&request, &esi, &eve).expect("the update answers");
        assert_eq!(outcome.read, 1);
        assert!(outcome.skipped.is_empty());
        assert!(outcome.stopped.is_none());
        assert_eq!(esi.calls().len(), 1);
        let keys = BTreeSet::from([(FORGE, TRITANIUM)]);
        let books = load(&env.user_db, &env.books_file, NOW, &keys)
            .expect("the books load")
            .books;
        let book = books[&(FORGE, TRITANIUM)].first().expect("the book");
        assert_eq!(book.fetched_at, NOW);
        let ids: Vec<u64> = book.orders.iter().map(|order| order.order_id).collect();
        assert_eq!(ids, vec![1, 2]);
    }

    #[test]
    fn two_regions_are_each_read_and_saved() {
        let env = env();
        let esi = EsiFake::new(BTreeMap::from([
            (
                (FORGE, TRITANIUM),
                Reply::orders(&[esi_order(
                    1,
                    TRITANIUM,
                    JITA,
                    JITA_SYSTEM,
                    false,
                    "4.00",
                    100,
                )]),
            ),
            (
                (DOMAIN, TRITANIUM),
                Reply::orders(&[esi_order(
                    2,
                    TRITANIUM,
                    AMARR,
                    AMARR_SYSTEM,
                    true,
                    "5.00",
                    50,
                )]),
            ),
        ]));
        let eve = login(&EveFake::default());
        let request = request(
            &env,
            vec![
                wanted(TRITANIUM, FORGE, JITA, 9001),
                wanted(TRITANIUM, DOMAIN, AMARR, 9001),
            ],
        );
        let outcome = update(&request, &esi, &eve).expect("the update answers");
        assert_eq!(outcome.read, 2);
        assert!(outcome.skipped.is_empty());
        assert_eq!(esi.calls().len(), 2);
        let keys = BTreeSet::from([(FORGE, TRITANIUM), (DOMAIN, TRITANIUM)]);
        let books = load(&env.user_db, &env.books_file, NOW, &keys)
            .expect("the books load")
            .books;
        assert_eq!(books[&(FORGE, TRITANIUM)][0].orders[0].order_id, 1);
        assert_eq!(books[&(DOMAIN, TRITANIUM)][0].orders[0].order_id, 2);
    }

    #[test]
    fn a_structure_merges_its_orders_and_skips_duplicate_ids() {
        let env = env();
        let esi = EsiFake::new(BTreeMap::from([(
            (FORGE, TRITANIUM),
            Reply::orders(&[
                esi_order(1, TRITANIUM, JITA, JITA_SYSTEM, false, "4.00", 100),
                esi_order(2, TRITANIUM, JITA, JITA_SYSTEM, true, "3.90", 50),
            ]),
        )]));
        let eve_fake = EveFake::default();
        eve_fake.set_info(222, STRUCTURE, Ok(Some(structure_info(JITA_SYSTEM))));
        eve_fake.set_orders(
            222,
            id_u64(STRUCTURE),
            Ok(Some(vec![
                raw_order(1, TRITANIUM, STRUCTURE, JITA_SYSTEM, false, "9.00", 10),
                raw_order(3, TRITANIUM, STRUCTURE, JITA_SYSTEM, false, "4.10", 20),
                raw_order(4, PYERITE, STRUCTURE, JITA_SYSTEM, false, "1.00", 30),
            ])),
        );
        let eve = login(&eve_fake);
        let mut request = request(
            &env,
            vec![
                wanted(TRITANIUM, FORGE, JITA, 111),
                wanted(TRITANIUM, FORGE, STRUCTURE, 222),
            ],
        );
        request.characters = vec![111, 222];
        let outcome = update(&request, &esi, &eve).expect("the update answers");
        assert_eq!(outcome.read, 1);
        assert!(outcome.skipped.is_empty());
        assert_eq!(eve_fake.info_calls(), vec![(222, STRUCTURE)]);
        assert_eq!(
            eve_fake.order_calls(),
            vec![(222, id_u64(STRUCTURE), JITA_SYSTEM)]
        );
        let books = load(
            &env.user_db,
            &env.books_file,
            NOW,
            &BTreeSet::from([(FORGE, TRITANIUM)]),
        )
        .expect("the books load")
        .books;
        let book = books[&(FORGE, TRITANIUM)].first().expect("the book");
        let ids: Vec<u64> = book.orders.iter().map(|order| order.order_id).collect();
        assert_eq!(ids, vec![1, 2, 3]);
        let duplicate = book
            .orders
            .iter()
            .find(|order| order.order_id == 1)
            .expect("order 1");
        assert_eq!(duplicate.price, Money::parse_isk("4.00").expect("a price"));
    }

    #[test]
    fn a_plex_order_at_a_structure_reads_only_the_market_of_all_of_eve() {
        let env = env();
        let region = u32::try_from(GLOBAL_PLEX_REGION).expect("a region id");
        let plex = mop_market::plex::PLEX;
        let esi = EsiFake::new(BTreeMap::from([(
            (region, plex),
            Reply::orders(&[esi_order(
                1,
                plex,
                JITA,
                JITA_SYSTEM,
                true,
                "5166000.00",
                110,
            )]),
        )]));
        let eve = EveFake::default();
        eve.set_info(111, STRUCTURE, Ok(Some(structure_info(JITA_SYSTEM))));
        eve.set_orders(111, id_u64(STRUCTURE), Err("down".to_owned()));
        let asked = request(&env, vec![wanted(plex, region, STRUCTURE, 111)]);
        let outcome = update(&asked, &esi, &login(&eve)).expect("the update answers");
        assert_eq!((outcome.read, outcome.stopped), (1, None));
        assert!(outcome.skipped.is_empty());
        assert!(outcome.refused.is_empty());
        assert!(eve.info_calls().is_empty());
        assert!(eve.order_calls().is_empty());
        let keys = BTreeSet::from([(region, plex)]);
        let books = load(&env.user_db, &env.books_file, NOW, &keys)
            .expect("the books load")
            .books;
        let held = &books[&(region, plex)][0].orders;
        assert_eq!(held.len(), 1);
        assert_eq!(
            held[0].price,
            Money::parse_isk("5166000.00").expect("a price")
        );
    }

    #[test]
    fn a_plex_order_keeps_its_price_when_a_structure_at_the_same_place_fails() {
        let env = env();
        let region = u32::try_from(GLOBAL_PLEX_REGION).expect("a region id");
        let plex = mop_market::plex::PLEX;
        let esi = EsiFake::new(BTreeMap::from([(
            (region, plex),
            Reply::orders(&[esi_order(
                1,
                plex,
                JITA,
                JITA_SYSTEM,
                true,
                "5166000.00",
                110,
            )]),
        )]));
        let eve = EveFake::default();
        eve.set_info(111, STRUCTURE, Err("down".to_owned()));
        let asked = request(
            &env,
            vec![
                wanted(plex, region, STRUCTURE, 111),
                wanted(TRITANIUM, FORGE, STRUCTURE, 111),
            ],
        );
        let outcome = update(&asked, &esi, &login(&eve)).expect("the update answers");
        assert_eq!((outcome.read, outcome.stopped), (1, None));
        assert_eq!(outcome.skipped, BTreeSet::from([TRITANIUM]));
        let keys = BTreeSet::from([(region, plex)]);
        let books = load(&env.user_db, &env.books_file, NOW, &keys)
            .expect("the books load")
            .books;
        let held = &books[&(region, plex)][0].orders;
        assert_eq!(held.len(), 1);
        assert_eq!(
            held[0].price,
            Money::parse_isk("5166000.00").expect("a price")
        );
    }

    #[test]
    fn a_failed_structure_read_leaves_the_old_book_as_it_was() {
        let env = env();
        let old = vec![raw_order(
            50,
            TRITANIUM,
            STRUCTURE,
            JITA_SYSTEM,
            false,
            "6.00",
            40,
        )];
        let mut kept = Kept::default();
        kept.books.insert(
            (FORGE, TRITANIUM),
            OrderBook {
                region: FORGE,
                type_id: TRITANIUM,
                fetched_at: EARLIER,
                orders: old.clone(),
            },
        );
        kept.write(&env.books_file).expect("the old book saves");
        let esi = EsiFake::new(BTreeMap::new());
        let eve = EveFake::default();
        eve.set_info(111, STRUCTURE, Ok(Some(structure_info(JITA_SYSTEM))));
        eve.set_orders(111, id_u64(STRUCTURE), Err("down".to_owned()));
        let asked = request(&env, vec![wanted(TRITANIUM, FORGE, STRUCTURE, 111)]);
        let outcome = update(&asked, &esi, &login(&eve)).expect("the update answers");
        assert_eq!((outcome.read, outcome.stopped), (0, None));
        assert_eq!(outcome.skipped, BTreeSet::from([TRITANIUM]));
        assert!(esi.calls().is_empty());
        let keys = BTreeSet::from([(FORGE, TRITANIUM)]);
        let books = load(&env.user_db, &env.books_file, NOW, &keys)
            .expect("the books load")
            .books;
        let held = &books[&(FORGE, TRITANIUM)];
        assert_eq!(held.len(), 1);
        assert_eq!((held[0].fetched_at, &held[0].orders), (EARLIER, &old));
    }

    #[test]
    fn an_update_leaves_the_books_of_the_markets_page_as_they_were() {
        let env = env();
        let markets = vec![raw_order(
            50,
            TRITANIUM,
            STRUCTURE,
            JITA_SYSTEM,
            false,
            "6.00",
            40,
        )];
        save(&env.user_db, FORGE, TRITANIUM, EARLIER, &markets);
        let esi = EsiFake::new(BTreeMap::from([(
            (FORGE, TRITANIUM),
            Reply::orders(&[esi_order(1, TRITANIUM, JITA, JITA_SYSTEM, false, "4.00", 9)]),
        )]));
        let asked = request(&env, vec![wanted(TRITANIUM, FORGE, JITA, 111)]);
        let outcome = update(&asked, &esi, &login(&EveFake::default())).expect("it answers");
        assert_eq!(outcome.read, 1);
        let store = Store::open(&env.user_db, NOW).expect("the store").store;
        let kept = store
            .order_book(FORGE, TRITANIUM)
            .expect("the read")
            .expect("the Markets book");
        assert_eq!((kept.fetched_at, kept.orders), (EARLIER, markets));
        let keys = BTreeSet::from([(FORGE, TRITANIUM)]);
        let books = load(&env.user_db, &env.books_file, NOW, &keys)
            .expect("the books load")
            .books;
        let times: Vec<i64> = books[&(FORGE, TRITANIUM)]
            .iter()
            .map(|book| book.fetched_at)
            .collect();
        assert_eq!(times, vec![NOW, EARLIER], "newest first");
    }

    #[test]
    fn a_refused_structure_still_saves_the_region_book() {
        let env = env();
        let esi = EsiFake::new(BTreeMap::from([(
            (FORGE, TRITANIUM),
            Reply::orders(&[esi_order(
                1,
                TRITANIUM,
                JITA,
                JITA_SYSTEM,
                false,
                "4.00",
                100,
            )]),
        )]));
        let eve_fake = EveFake::default();
        eve_fake.set_info(111, STRUCTURE, Ok(Some(structure_info(JITA_SYSTEM))));
        eve_fake.set_orders(111, id_u64(STRUCTURE), Ok(None));
        eve_fake.set_orders(222, id_u64(STRUCTURE), Ok(None));
        let eve = login(&eve_fake);
        let mut request = request(&env, vec![wanted(TRITANIUM, FORGE, STRUCTURE, 111)]);
        request.characters = vec![111, 222];
        let outcome = update(&request, &esi, &eve).expect("the update answers");
        assert_eq!(outcome.refused, BTreeSet::from([STRUCTURE]));
        assert_eq!(outcome.read, 1);
        assert!(outcome.skipped.is_empty());
        assert!(outcome.stopped.is_none());
        assert_eq!(eve_fake.info_calls(), vec![(111, STRUCTURE)]);
        assert_eq!(
            eve_fake.order_calls(),
            vec![
                (111, id_u64(STRUCTURE), JITA_SYSTEM),
                (222, id_u64(STRUCTURE), JITA_SYSTEM),
            ]
        );
        let books = load(
            &env.user_db,
            &env.books_file,
            NOW,
            &BTreeSet::from([(FORGE, TRITANIUM)]),
        )
        .expect("the books load")
        .books;
        let book = books[&(FORGE, TRITANIUM)].first().expect("the book");
        let ids: Vec<u64> = book.orders.iter().map(|order| order.order_id).collect();
        assert_eq!(ids, vec![1]);
    }

    #[test]
    fn one_failed_item_is_skipped_and_the_rest_are_saved() {
        let env = env();
        let esi = EsiFake::new(BTreeMap::from([
            (
                (FORGE, TRITANIUM),
                Reply::orders(&[esi_order(
                    1,
                    TRITANIUM,
                    JITA,
                    JITA_SYSTEM,
                    false,
                    "4.00",
                    100,
                )]),
            ),
            (
                (FORGE, MEXALLON),
                Reply::orders(&[esi_order(3, MEXALLON, JITA, JITA_SYSTEM, false, "1.00", 50)]),
            ),
        ]));
        let eve = login(&EveFake::default());
        let request = request(
            &env,
            vec![
                wanted(TRITANIUM, FORGE, JITA, 9001),
                wanted(PYERITE, FORGE, JITA, 9001),
                wanted(MEXALLON, FORGE, JITA, 9001),
            ],
        );
        let outcome = update(&request, &esi, &eve).expect("the update answers");
        assert_eq!(outcome.read, 2);
        assert_eq!(outcome.skipped, BTreeSet::from([PYERITE]));
        assert!(outcome.stopped.is_none());
        assert_eq!(esi.calls().len(), 3);
        let keys = BTreeSet::from([(FORGE, TRITANIUM), (FORGE, PYERITE), (FORGE, MEXALLON)]);
        let books = load(&env.user_db, &env.books_file, NOW, &keys)
            .expect("the books load")
            .books;
        assert_eq!(books.len(), 2);
        assert!(!books.contains_key(&(FORGE, PYERITE)));
    }

    #[test]
    fn five_failures_in_a_row_stop_the_rest() {
        let env = env();
        let esi = EsiFake::new(BTreeMap::new());
        let eve = login(&EveFake::default());
        let types = [TRITANIUM, PYERITE, MEXALLON, 37, 38, 39, 40];
        let wanted: Vec<Wanted> = types
            .iter()
            .map(|&type_id| wanted(type_id, FORGE, JITA, 9001))
            .collect();
        let request = request(&env, wanted);
        let outcome = update(&request, &esi, &eve).expect("the update answers");
        assert_eq!(outcome.read, 0);
        assert_eq!(
            outcome.skipped,
            types.iter().copied().collect::<BTreeSet<_>>()
        );
        let stopped = outcome.stopped.expect("stopped");
        assert!(
            stopped.contains("Could not read the order book"),
            "{stopped}"
        );
        assert_eq!(esi.calls().len(), 5, "no request after the fifth failure");
    }

    #[test]
    fn an_error_limit_stops_at_once_with_earlier_books_saved() {
        let env = env();
        let esi = EsiFake::new(BTreeMap::from([
            (
                (FORGE, TRITANIUM),
                Reply::orders(&[esi_order(
                    1,
                    TRITANIUM,
                    JITA,
                    JITA_SYSTEM,
                    false,
                    "4.00",
                    100,
                )]),
            ),
            (
                (FORGE, PYERITE),
                Reply::status(420, &[("x-esi-error-limit-reset", "41")]),
            ),
            (
                (FORGE, MEXALLON),
                Reply::orders(&[esi_order(3, MEXALLON, JITA, JITA_SYSTEM, false, "1.00", 50)]),
            ),
        ]));
        let eve = login(&EveFake::default());
        let request = request(
            &env,
            vec![
                wanted(TRITANIUM, FORGE, JITA, 9001),
                wanted(PYERITE, FORGE, JITA, 9001),
                wanted(MEXALLON, FORGE, JITA, 9001),
            ],
        );
        let outcome = update(&request, &esi, &eve).expect("the update answers");
        assert_eq!(outcome.read, 1);
        assert_eq!(outcome.skipped, BTreeSet::from([PYERITE, MEXALLON]));
        let stopped = outcome.stopped.expect("stopped");
        assert!(
            stopped.contains("Could not read the order book"),
            "{stopped}"
        );
        assert!(stopped.contains("41 s"), "{stopped}");
        assert_eq!(esi.calls().len(), 2);
        let keys = BTreeSet::from([(FORGE, TRITANIUM), (FORGE, PYERITE), (FORGE, MEXALLON)]);
        let books = load(&env.user_db, &env.books_file, NOW, &keys)
            .expect("the books load")
            .books;
        assert_eq!(books.len(), 1);
        assert_eq!(books[&(FORGE, TRITANIUM)][0].fetched_at, NOW);
    }

    #[test]
    fn relist_levels_read_skill_five_zero_and_leave_an_error_out() {
        let env = env();
        let esi = EsiFake::new(BTreeMap::from([(
            (FORGE, TRITANIUM),
            Reply::orders(&[esi_order(
                1,
                TRITANIUM,
                JITA,
                JITA_SYSTEM,
                false,
                "4.00",
                100,
            )]),
        )]));
        let eve_fake = EveFake::default();
        eve_fake.set_skills(9001, Ok(skills(&[(RELIST_SKILL, 5)])));
        eve_fake.set_skills(9002, Ok(skills(&[(34, 4)])));
        eve_fake.set_skills(9003, Err("skills down".to_owned()));
        let eve = login(&eve_fake);
        let request = request(
            &env,
            vec![
                wanted(TRITANIUM, FORGE, JITA, 9001),
                wanted(TRITANIUM, FORGE, JITA, 9002),
                wanted(TRITANIUM, FORGE, JITA, 9003),
            ],
        );
        let outcome = update(&request, &esi, &eve).expect("the update answers");
        assert_eq!(
            outcome.relist_levels,
            BTreeMap::from([(9001, 5), (9002, 0)])
        );
        assert!(outcome.stopped.is_none());
        assert!(outcome.skipped.is_empty());
        assert_eq!(outcome.read, 1);
        assert_eq!(eve_fake.skill_calls(), vec![9001, 9002, 9003]);
    }

    #[test]
    fn load_reads_the_saved_books_and_leaves_missing_ones_out() {
        let env = env();
        let trit = raw_order(1, TRITANIUM, JITA, JITA_SYSTEM, false, "4.00", 100);
        let pye = raw_order(2, PYERITE, AMARR, AMARR_SYSTEM, true, "5.00", 50);
        {
            let mut store = Store::open(&env.user_db, NOW)
                .expect("the store opens")
                .store;
            store
                .save_order_book(FORGE, TRITANIUM, EARLIER, std::slice::from_ref(&trit))
                .expect("first saves");
            store
                .save_order_book(DOMAIN, PYERITE, NOW, std::slice::from_ref(&pye))
                .expect("second saves");
        }
        let keys = BTreeSet::from([(FORGE, TRITANIUM), (FORGE, PYERITE), (DOMAIN, PYERITE)]);
        let books = load(&env.user_db, &env.books_file, NOW, &keys)
            .expect("the books load")
            .books;
        assert_eq!(books.len(), 2);
        assert_eq!(books[&(FORGE, TRITANIUM)][0].orders, vec![trit]);
        assert_eq!(books[&(FORGE, TRITANIUM)][0].fetched_at, EARLIER);
        assert_eq!(books[&(DOMAIN, PYERITE)][0].orders, vec![pye]);
        assert!(!books.contains_key(&(FORGE, PYERITE)));
    }

    #[test]
    fn a_failed_structure_with_many_items_does_not_stop_the_other_markets() {
        let env = env();
        let esi = EsiFake::new(BTreeMap::from([(
            (FORGE, TRITANIUM),
            Reply::orders(&[esi_order(
                1,
                TRITANIUM,
                JITA,
                JITA_SYSTEM,
                false,
                "5.50",
                10,
            )]),
        )]));
        let eve = EveFake::default();
        eve.set_info(7, STRUCTURE, Err("down".to_owned()));
        let mut items: Vec<Wanted> = (100..106)
            .map(|type_id| wanted(type_id, FORGE, STRUCTURE, 7))
            .collect();
        items.push(wanted(TRITANIUM, FORGE, JITA, 7));
        let outcome = update(&request(&env, items), &esi, &login(&eve)).expect("the update runs");
        assert_eq!(outcome.read, 1);
        assert_eq!(outcome.stopped, None);
        assert_eq!(outcome.skipped, (100..106).collect());
        assert_eq!(esi.calls().len(), 1);
    }

    #[test]
    fn an_expired_login_at_a_structure_leaves_it_to_the_next_character() {
        let env = env();
        let esi = EsiFake::new(BTreeMap::from([((FORGE, TRITANIUM), Reply::orders(&[]))]));
        let eve = EveFake::default();
        eve.set_info(7, STRUCTURE, Err(EXPIRED.to_owned()));
        eve.set_info(8, STRUCTURE, Ok(Some(structure_info(JITA_SYSTEM))));
        let own = raw_order(5, TRITANIUM, STRUCTURE, JITA_SYSTEM, false, "5.40", 20);
        eve.set_orders(8, id_u64(STRUCTURE), Ok(Some(vec![own.clone()])));
        let mut asked = request(&env, vec![wanted(TRITANIUM, FORGE, STRUCTURE, 7)]);
        asked.characters = vec![7, 8];
        let outcome = update(&asked, &esi, &login(&eve)).expect("the update runs");
        assert_eq!((outcome.read, outcome.stopped), (1, None));
        let books = load(
            &env.user_db,
            &env.books_file,
            NOW,
            &BTreeSet::from([(FORGE, TRITANIUM)]),
        )
        .expect("books")
        .books;
        assert_eq!(books[&(FORGE, TRITANIUM)][0].orders, vec![own]);
    }

    #[test]
    fn an_error_limit_at_a_structure_stops_the_whole_update() {
        let env = env();
        let esi = EsiFake::new(BTreeMap::new());
        let eve = EveFake::default();
        eve.set_info(7, STRUCTURE, Err(LIMITED.to_owned()));
        let mut asked = request(
            &env,
            vec![
                wanted(TRITANIUM, FORGE, STRUCTURE, 7),
                wanted(PYERITE, FORGE, JITA, 7),
            ],
        );
        asked.characters = vec![7, 8];
        let outcome = update(&asked, &esi, &login(&eve)).expect("the update runs");
        assert_eq!(outcome.read, 0);
        assert!(outcome.stopped.is_some());
        assert_eq!(outcome.skipped, BTreeSet::from([TRITANIUM, PYERITE]));
        assert_eq!(eve.info_calls(), vec![(7, STRUCTURE)]);
        assert!(esi.calls().is_empty());
    }

    #[test]
    fn own_orders_are_remembered_while_their_book_is_kept() {
        let env = env();
        let esi = EsiFake::new(BTreeMap::from([(
            (FORGE, TRITANIUM),
            Reply::orders(&[
                esi_order(1, TRITANIUM, JITA, JITA_SYSTEM, false, "5.00", 9),
                esi_order(2, TRITANIUM, JITA, JITA_SYSTEM, false, "5.10", 9),
            ]),
        )]));
        let mut asked = request(&env, vec![wanted(TRITANIUM, FORGE, JITA, 111)]);
        asked.own = BTreeSet::from([1, 2, 77]);
        let eve = login(&EveFake::default());
        update(&asked, &esi, &eve).expect("the update answers");
        let keys = BTreeSet::from([(FORGE, TRITANIUM)]);
        let loaded = load(&env.user_db, &env.books_file, NOW, &keys).expect("it loads");
        assert_eq!(loaded.own, BTreeSet::from([1, 2]));
    }
}
