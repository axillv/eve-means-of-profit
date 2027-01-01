//! Records what each character holds when its data has changed, and the Forge prices of those
//! items at that moment, so the net worth chart can value the past.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use mop_core::contracts::{self, Contract, ContractList, ReadTimes};
use mop_core::industry::{Activity, RecipeBook, TypeId};
use mop_core::money::Money;
use mop_core::net_worth::{CharacterKey, ContractHoldings, Holdings, Record, Snapshot, points};
use mop_core::stock::Asset;
use mop_esi::character_data::{CharacterData, Job, JobStatus, Order};
use mop_esi::http::Http;
use mop_esi::layer::Layer;
use mop_market::error::MarketError;
use mop_market::fuzzwork::{Side, SummaryRow};
use mop_market::plex::{self, PLEX};
use mop_sde::query::Sde;
use mop_store::Store;
use mop_store::price_history::PointPrices;

use crate::Shared;
use crate::session::{Said, Session, lock_said};
use crate::status::{Notice, logfile};

/// The category of blueprints: their stacks are not valued.
const CATEGORY_BLUEPRINT: u32 = 9;
const TOO_LARGE: &str = "the sum is too large";

/// Records the holdings of each character whose data changed since the last call, then copies the
/// prices of the items of the latest point. The first call only fills `seen`, the revisions of the
/// characters seen so far. `started` is kept apart from `seen`: a first call that sees no
/// characters still counts as the first call, so the characters that appear later are recorded.
/// `said` holds the errors already shown since a record was last written: a change that could
/// not be recorded is tried again every frame, and its error is said once.
pub fn tick(
    shared: &mut Shared,
    seen: &mut BTreeMap<u64, u64>,
    started: &mut bool,
    said: &mut BTreeSet<String>,
) {
    // The price-copy jobs run on the worker and leave their errors here; each of them asks for
    // a repaint, so the next frame shows them.
    let pending: Vec<Notice> = std::mem::take(&mut *lock(&shared.copy_notices));
    shared.notices.extend(pending);
    let first = !*started;
    *started = true;
    // Without game data nothing can be valued, and blueprints would be counted as items. Nothing
    // is said and `seen` is left as it was, so the change is recorded once the data loads. Where
    // the data cannot be had, the download or the open already told the player.
    let Some(sde) = shared.sde.as_ref() else {
        return;
    };
    let ids: Vec<u64> = shared.session.characters().iter().map(|c| c.id).collect();
    let mut changed = Vec::new();
    let mut revisions = Vec::new();
    for id in ids {
        let revision = shared.session.revision(id);
        if seen.get(&id) != Some(&revision) {
            changed.push(id);
        }
        revisions.push((id, revision));
    }
    if first || changed.is_empty() {
        seen.extend(revisions);
        return;
    }
    let now = (shared.clock)();
    // A failed SDE read is an error, not an empty recipe book: nothing is recorded from it, and
    // `seen` is left as it was.
    let recipes = match sde.recipe_book() {
        Ok(recipes) => recipes,
        Err(error) => {
            say(
                &mut shared.notices,
                said,
                format!("Could not record net worth: {error}"),
            );
            return;
        }
    };
    // The refresh goes through from here on, so the revisions are taken as seen.
    seen.extend(revisions);
    let others = sharing(&shared.session, &changed);
    // What the other sides of a changed contract were last recorded with, to record them again
    // only when the newer copy changes that.
    let last: BTreeMap<CharacterKey, Snapshot> = if others.is_empty() {
        BTreeMap::new()
    } else {
        match shared.store.records(now, now) {
            Ok(records) => records
                .into_iter()
                .map(|record| (record.character, record.snapshot))
                .collect(),
            Err(error) => {
                say(
                    &mut shared.notices,
                    said,
                    format!("Could not record net worth: {error}"),
                );
                BTreeMap::new()
            }
        }
    };
    let mut recorded = Vec::new();
    for id in changed.iter().chain(&others).copied() {
        let list = own_contracts(&shared.session, id);
        let data = shared.session.character_data(id);
        let snapshot = match holdings(data, list.as_deref(), sde, &recipes) {
            Ok(Some((holdings, missing_recipe))) => {
                if missing_recipe {
                    let text = concat!(
                        "Could not record net worth: a job's product has no recipe ",
                        "for its activity in the game data, so the job adds nothing",
                    );
                    say(&mut shared.notices, said, text.to_owned());
                }
                Snapshot::Seen(holdings)
            }
            Ok(None) => continue,
            Err(message) => {
                say(
                    &mut shared.notices,
                    said,
                    format!("Could not record net worth: {message}"),
                );
                continue;
            }
        };
        if others.contains(&id) && last.get(&CharacterKey::Id(id)) == Some(&snapshot) {
            continue;
        }
        let record = Record {
            character: CharacterKey::Id(id),
            at: now,
            snapshot,
        };
        match shared.store.add_record(&record) {
            Ok(_) => recorded.push(id),
            Err(error) => say(
                &mut shared.notices,
                said,
                format!("Could not record net worth: {error}"),
            ),
        }
    }
    if !recorded.is_empty() {
        said.clear();
        copy_prices(shared, now, &recorded);
    }
}

/// Shows an error, which also writes it to the log, unless it was said already.
fn say(notices: &mut Vec<Notice>, said: &mut BTreeSet<String>, text: String) {
    if !said.contains(&text) {
        notices.push(Notice::error(&text));
        said.insert(text);
    }
}

/// The contract list held for a character and when EVE made it; `None` when it was never read, or
/// may not be read any more.
pub(crate) fn contract_list(data: Option<&CharacterData>) -> Option<ContractList<'_>> {
    let held = data?.contracts.as_ref()?;
    Some(ContractList {
        at: held.last_modified.unwrap_or(held.fetched_at),
        contracts: &held.data,
    })
}

/// The held contract lists of every login character.
pub(crate) fn contract_lists(session: &Session) -> Vec<ContractList<'_>> {
    session
        .characters()
        .iter()
        .filter_map(|character| contract_list(session.character_data(character.id)))
        .collect()
}

/// A character's contracts, each brought up to the newest copy any own character holds, with the
/// ones made after its own list was.
fn own_contracts(session: &Session, id: u64) -> Option<Vec<Contract>> {
    let list = contract_list(session.character_data(id))?;
    let newest = contracts::newest(contract_lists(session));
    Some(contracts::up_to_date(
        list,
        i64::try_from(id).ok()?,
        &newest,
    ))
}

/// The characters whose contracts a changed character's newer list brings up to date.
fn sharing(session: &Session, changed: &[u64]) -> Vec<u64> {
    let newest = contracts::newest(
        changed
            .iter()
            .filter_map(|id| contract_list(session.character_data(*id))),
    );
    session
        .characters()
        .iter()
        .map(|character| character.id)
        .filter(|id| !changed.contains(id))
        .filter(|id| {
            contract_list(session.character_data(*id))
                .zip(i64::try_from(*id).ok())
                .is_some_and(|(list, character)| {
                    contracts::up_to_date(list, character, &newest) != list.contracts
                })
        })
        .collect()
}

/// The holdings of a character, and whether a job had no recipe for its activity. `None` when the
/// session holds no data at all for the character.
fn holdings(
    data: Option<&CharacterData>,
    contracts: Option<&[Contract]>,
    sde: &Sde,
    recipes: &RecipeBook,
) -> Result<Option<(Holdings, bool)>, String> {
    let Some(data) = data else {
        return Ok(None);
    };
    let orders = data.orders.as_ref().map(|fetched| fetched.data.as_slice());
    let mut assets = match data.assets.as_ref() {
        Some(fetched) => Some(asset_units(&fetched.data.assets.assets, sde)?),
        None => None,
    };
    let (jobs_output, missing_recipe) = match data.jobs.as_ref() {
        Some(fetched) => {
            let (output, missing_recipe) = jobs_output(&fetched.data, recipes)?;
            (Some(output), missing_recipe)
        }
        None => (None, false),
    };
    let mut wallet = data.wallet.as_ref().map(|fetched| fetched.data);
    let contracts = match contracts {
        Some(list) => Some(contract_holdings(
            data,
            list,
            sde,
            assets.as_mut(),
            wallet.as_mut(),
        )?),
        None => None,
    };
    let holdings = Holdings {
        wallet,
        assets,
        sell_orders: orders.map(sell_total).transpose()?,
        buy_escrow: orders.map(escrow_total).transpose()?,
        jobs_output,
        contracts,
    };
    Ok(Some((holdings, missing_recipe)))
}

/// When EVE made the asset list and the wallet balance held for a character.
pub(crate) fn read_times(data: Option<&CharacterData>) -> ReadTimes {
    ReadTimes {
        assets: data
            .and_then(|data| data.assets.as_ref())
            .map(|held| held.last_modified.unwrap_or(held.fetched_at)),
        wallet: data
            .and_then(|data| data.wallet.as_ref())
            .map(|held| held.last_modified.unwrap_or(held.fetched_at)),
    }
}

/// What the character's contracts add. `assets` is corrected where the asset list is older than a
/// contract that has ended: goods sold are taken out, goods bought or given back are put
/// in. `wallet` is corrected in the same way.
fn contract_holdings(
    data: &CharacterData,
    list: &[Contract],
    sde: &Sde,
    assets: Option<&mut BTreeMap<TypeId, u64>>,
    wallet: Option<&mut Money>,
) -> Result<ContractHoldings, String> {
    let character = i64::try_from(data.character_id).map_err(|error| error.to_string())?;
    let counted = contracts::count(list, character, read_times(Some(data)))
        .map_err(|error| error.to_string())?;
    if let Some(wallet) = wallet
        && counted.wallet != Money::ZERO
    {
        let sum = wallet
            .checked_add(counted.wallet)
            .ok_or_else(|| TOO_LARGE.to_owned())?;
        // A payment larger than the old balance was made from ISK that came in after it. What was
        // left is not known, and is at least nothing.
        *wallet = sum.max(Money::ZERO);
    }
    if let Some(assets) = assets {
        for (type_id, units) in without_blueprints(counted.received, sde)? {
            let held = assets.entry(type_id).or_insert(0);
            *held = held
                .checked_add(units)
                .ok_or_else(|| TOO_LARGE.to_owned())?;
        }
        for (type_id, units) in counted.given {
            // The list may hold fewer than were given, when some came in after it was made: those
            // were never counted, so there is nothing more to take out.
            let left = assets
                .get(&type_id)
                .and_then(|held| held.checked_sub(units))
                .filter(|left| *left > 0);
            match left {
                Some(left) => assets.insert(type_id, left),
                None => assets.remove(&type_id),
            };
        }
    }
    Ok(ContractHoldings {
        isk: counted.isk,
        items: without_blueprints(counted.items, sde)?,
        collateral: counted.collateral,
    })
}

fn without_blueprints(
    units: BTreeMap<TypeId, u64>,
    sde: &Sde,
) -> Result<BTreeMap<TypeId, u64>, String> {
    let mut kept = BTreeMap::new();
    for (type_id, count) in units {
        if !is_blueprint(type_id, sde)? {
            kept.insert(type_id, count);
        }
    }
    Ok(kept)
}

/// The units held by type, blueprints left out. A failed SDE lookup is an error, since the
/// blueprint check would otherwise be wrong.
fn asset_units(assets: &[Asset], sde: &Sde) -> Result<BTreeMap<TypeId, u64>, String> {
    let mut units: BTreeMap<TypeId, u64> = BTreeMap::new();
    for asset in assets {
        if is_blueprint(asset.type_id, sde)? {
            continue;
        }
        let total = units.entry(asset.type_id).or_insert(0);
        *total = total
            .checked_add(asset.quantity)
            .ok_or_else(|| TOO_LARGE.to_owned())?;
    }
    Ok(units)
}

pub(crate) fn is_blueprint(type_id: TypeId, sde: &Sde) -> Result<bool, String> {
    let item = sde.item(type_id).map_err(|error| error.to_string())?;
    Ok(item.is_some_and(|item| item.category_id == CATEGORY_BLUEPRINT))
}

/// The price times the units left, of the personal sell orders.
fn sell_total(orders: &[Order]) -> Result<Money, String> {
    let mut total: i128 = 0;
    for order in orders.iter().filter(|o| !o.is_buy && !o.is_corporation) {
        let line = i128::from(order.price.ten_thousandths())
            .checked_mul(i128::from(order.volume_remain))
            .ok_or_else(|| TOO_LARGE.to_owned())?;
        total = total
            .checked_add(line)
            .ok_or_else(|| TOO_LARGE.to_owned())?;
    }
    i64::try_from(total)
        .ok()
        .map(Money::from_ten_thousandths)
        .ok_or_else(|| TOO_LARGE.to_owned())
}

/// The escrow held by the personal buy orders.
fn escrow_total(orders: &[Order]) -> Result<Money, String> {
    let mut total = Money::ZERO;
    for order in orders.iter().filter(|o| o.is_buy && !o.is_corporation) {
        let escrow = order.escrow.unwrap_or(Money::ZERO);
        total = total
            .checked_add(escrow)
            .ok_or_else(|| TOO_LARGE.to_owned())?;
    }
    Ok(total)
}

/// The recipe activity a job's activity id runs: manufacturing, or the reactions (9 and 11).
fn activity_of(activity_id: u32) -> Option<Activity> {
    match activity_id {
        1 => Some(Activity::Manufacturing),
        9 | 11 => Some(Activity::Reaction),
        _ => None,
    }
}

/// The runs times the output per run, by product, of the jobs still making something. A job whose
/// product has no recipe for its activity adds nothing, and the flag is set.
fn jobs_output(
    jobs: &[Job],
    recipes: &RecipeBook,
) -> Result<(BTreeMap<TypeId, u64>, bool), String> {
    let mut output: BTreeMap<TypeId, u64> = BTreeMap::new();
    let mut missing_recipe = false;
    for job in jobs.iter().filter(|job| is_running(job)) {
        let Some(product) = job.product_type_id else {
            continue;
        };
        let Some(activity) = activity_of(job.activity_id) else {
            continue;
        };
        let Some(recipe) = recipes
            .get(product)
            .filter(|recipe| recipe.activity == activity)
        else {
            missing_recipe = true;
            continue;
        };
        let units = u64::from(job.runs)
            .checked_mul(recipe.output_per_run)
            .ok_or_else(|| TOO_LARGE.to_owned())?;
        let total = output.entry(product).or_insert(0);
        *total = total
            .checked_add(units)
            .ok_or_else(|| TOO_LARGE.to_owned())?;
    }
    Ok((output, missing_recipe))
}

fn is_running(job: &Job) -> bool {
    matches!(
        job.status,
        JobStatus::Active | JobStatus::Paused | JobStatus::Ready
    ) && activity_of(job.activity_id).is_some()
}

/// The types of the held assets, the job outputs and the goods on contract of every member of the latest point.
fn latest_types(store: &mut Store, now: i64) -> Result<BTreeSet<TypeId>, String> {
    let records = store.records(0, now).map_err(|error| error.to_string())?;
    let mut types = BTreeSet::new();
    let Some(point) = points(&records).points.last().cloned() else {
        return Ok(types);
    };
    for member in point.members.values() {
        if let Snapshot::Seen(holdings) = &member.snapshot {
            if let Some(assets) = &holdings.assets {
                types.extend(assets.keys().copied());
            }
            if let Some(jobs) = &holdings.jobs_output {
                types.extend(jobs.keys().copied());
            }
            if let Some(contracts) = &holdings.contracts {
                types.extend(contracts.items.keys().copied());
            }
        }
    }
    Ok(types)
}

/// Saves the held prices of the assets, the job outputs and the orders' items at `now`, with
/// PLEX's price of the same moment, on the worker. One job per frame that wrote records: the job
/// asks the global PLEX market and writes the copy through its own connection to the user
/// database, so neither the request nor the write holds up a frame.
fn copy_prices(shared: &mut Shared, now: i64, recorded: &[u64]) {
    let held = shared.market.held();
    let mut rows: BTreeMap<(TypeId, Side), SummaryRow> = BTreeMap::new();
    // Without a held download the copy holds the fetched PLEX price alone, so no file row is
    // read and nothing of the file's types is needed.
    if held.published_at.is_some() {
        let mut types = match latest_types(&mut shared.store, now) {
            Ok(types) => types,
            Err(error) => {
                shared.notices.push(Notice::error(format!(
                    "Could not save the prices of this point: {error}"
                )));
                return;
            }
        };
        for id in recorded {
            let orders = shared
                .session
                .character_data(*id)
                .and_then(|data| data.orders.as_ref());
            if let Some(orders) = orders {
                types.extend(orders.data.iter().map(|order| order.type_id));
            }
        }
        rows = held
            .rows
            .iter()
            .filter(|((type_id, _), _)| types.contains(type_id))
            .map(|(key, row)| (*key, row.clone()))
            .collect();
    }
    let job = CopyJob {
        at: now,
        published_at: held.published_at,
        rows,
        plex_http: Arc::clone(&shared.plex_http),
        notices: Arc::clone(&shared.copy_notices),
        said: shared.session.said(),
        db: shared.data_dir.join(crate::USER_DB),
        dir: shared.data_dir.join("esi"),
    };
    if !shared.worker.run(Box::new(move || job.run())) {
        shared.notices.push(Notice::error(
            "The background worker has stopped. Restart the app.",
        ));
    }
}

/// One price copy to save on the worker: the rows of the held download (none when no download is
/// held) and the client to ask for PLEX's price with.
struct CopyJob {
    at: i64,
    published_at: Option<i64>,
    rows: BTreeMap<(TypeId, Side), SummaryRow>,
    plex_http: Arc<dyn Http + Send + Sync>,
    notices: Arc<Mutex<Vec<Notice>>>,
    /// Whether PLEX's price failed the last time, to say it once.
    said: Arc<Mutex<Said>>,
    /// The user database, opened again on the worker for the save.
    db: PathBuf,
    /// The shared ESI layer's folder, opened on the worker for PLEX's orders.
    dir: PathBuf,
}

impl CopyJob {
    /// Runs on the worker: PLEX's price of the moment replaces the file's stale row, then the
    /// copy is saved. A failed fetch still saves a held download's copy, without PLEX rows;
    /// without a held download the PLEX price was all the copy would hold, so nothing is saved.
    fn run(mut self) {
        // The file held PLEX's row from before PLEX left it in July 2025; the live price from
        // the global market replaces it.
        self.rows.retain(|(type_id, _), _| *type_id != PLEX);
        let dir = self.dir.clone();
        let http = Arc::clone(&self.plex_http);
        let found = match Layer::open(&dir, &*http) {
            Ok(mut layer) => plex::fetch_plex(&mut layer, self.at),
            // A cache that cannot open counts as a failed fetch.
            Err(error) => Err(MarketError::from(error)),
        };
        match found {
            Ok(found) => {
                if std::mem::take(&mut lock_said(&self.said).plex) {
                    logfile::write("notice", "The PLEX price was fetched again.");
                }
                self.rows
                    .extend(found.into_iter().map(|(side, row)| ((PLEX, side), row)));
            }
            Err(error) => {
                if !std::mem::replace(&mut lock_said(&self.said).plex, true) {
                    self.say(format!("Could not fetch the PLEX price: {error}"));
                }
                if self.published_at.is_none() {
                    return;
                }
            }
        }
        self.save();
    }

    /// Saves the copy through a second connection to the user database, so the screen's
    /// connection is never held up by the worker.
    fn save(&mut self) {
        let prices = PointPrices {
            at: self.at,
            published_at: self.published_at,
            rows: std::mem::take(&mut self.rows),
        };
        let saved = Store::open(&self.db, self.at)
            .and_then(|mut opened| opened.store.save_point_prices(&prices));
        if let Err(error) = saved {
            self.say(format!("Could not save the prices of this point: {error}"));
        }
    }

    /// Leaves a notice for the next frame to show.
    fn say(&self, text: String) {
        lock(&self.notices).push(Notice::error(text));
    }
}

/// Locks the queue of notices the price-copy jobs leave. A lock poisoned by a panicked job is
/// still used.
fn lock(notices: &Mutex<Vec<Notice>>) -> MutexGuard<'_, Vec<Notice>> {
    notices.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::Path;
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::{Arc, Mutex};

    use egui::Context;
    use mop_core::money::Money;
    use mop_core::net_worth::{
        CharacterKey, ContractHoldings, Holdings, Part, Record, Snapshot, points, value_with,
    };
    use mop_esi::character_data::{CharacterData, Fetched};
    use mop_esi::characters::{Character, Login};
    use mop_esi::error::EsiError;
    use mop_esi::http::{Http, HttpRequest, HttpResponse};
    use mop_esi::industry::IndustryData;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError, Sde, import};
    use mop_store::{Density, Store};
    use tempfile::TempDir;

    use crate::Shared;
    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
    use crate::selection::Selection;
    use crate::session::{NoEve, Session};
    use crate::theme::Style;
    use crate::worker::Worker;

    use super::tick;

    const NOW: i64 = 1_000_000_000;
    const MAIN: u64 = 2_112_000_001;
    const FIXTURE: &str = "../sde/tests/fixtures/sde-3607705";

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

    struct NoPlex;

    impl Http for NoPlex {
        fn send(&self, _request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            Err(EsiError::Network("not in these tests".to_owned()))
        }
    }

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("a test amount")
    }

    fn character(id: u64) -> Character {
        Character {
            id,
            name: format!("Character {id}"),
            scopes: BTreeSet::new(),
            added_at: NOW,
            login: Login::Ok,
        }
    }

    fn wallet_data(wallet: &str) -> CharacterData {
        let mut data = CharacterData::new(MAIN);
        data.wallet = Some(Fetched {
            data: isk(wallet),
            fetched_at: 990_000,
            last_modified: None,
            expires: None,
        });
        data
    }

    fn shared(dir: &TempDir, clock: Arc<AtomicI64>) -> Shared {
        let root = dir.path().join("data");
        std::fs::create_dir_all(&root).expect("the data folder");
        let sde_path = root.join("sde.sqlite");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE);
        import(&fixture, &sde_path).expect("the fixture imports");
        let sde = Sde::open(&sde_path).expect("the game data opens");
        let store = Store::open(&root.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        let clock: crate::Clock = Box::new(move || clock.load(Ordering::SeqCst));
        Shared {
            sde: Some(sde),
            store,
            worker: Worker::spawn(Context::default(), Box::new(NoNetwork)),
            market: Arc::new(Prices::new(Box::new(NoHttp))),
            plex_http: Arc::new(NoPlex),
            copy_notices: Arc::new(Mutex::new(Vec::new())),
            style: Style::eve_dense(),
            density: Density::Normal,
            rail_icons_only: false,
            refresh_while_open: false,
            config_dir: root.clone(),
            data_dir: root,
            notices: Vec::new(),
            clock,
            session: Session::new(Box::new(NoEve)),
            selection: Selection::default(),
            industry: IndustryData::default(),
            claims: ClaimsState::default(),
        }
    }

    #[test]
    fn a_removed_character_leaves_later_points_but_not_earlier_ones() {
        let dir = TempDir::new().expect("a temp folder");
        let mut store = Store::open(&dir.path().join("user.sqlite"), 0)
            .expect("the store opens")
            .store;
        let key = CharacterKey::Id(MAIN);
        let holdings = Holdings {
            wallet: Some(isk("100.00")),
            assets: Some(BTreeMap::new()),
            sell_orders: Some(Money::ZERO),
            buy_escrow: Some(Money::ZERO),
            jobs_output: Some(BTreeMap::new()),
            contracts: Some(ContractHoldings::default()),
        };
        store
            .add_record(&Record {
                character: key.clone(),
                at: 10,
                snapshot: Snapshot::Seen(holdings),
            })
            .expect("the seen record is written");
        store
            .add_record(&Record {
                character: key.clone(),
                at: 20,
                snapshot: Snapshot::Removed,
            })
            .expect("the removal record is written");
        let records = store.records(0, 30).expect("records read");
        let built = points(&records).points;
        let at_10 = built
            .iter()
            .find(|point| point.at == 10)
            .expect("the point at 10");
        let at_20 = built
            .iter()
            .find(|point| point.at == 20)
            .expect("the point at 20");
        assert!(at_10.members.contains_key(&key));
        assert!(!at_20.members.contains_key(&key));
        let shown: BTreeSet<Part> = Part::ALL.iter().copied().collect();
        assert_eq!(
            value_with(at_10, &|_, _| None, &shown)
                .expect("the point values")
                .total,
            isk("100.00")
        );
        assert_eq!(
            value_with(at_20, &|_, _| None, &shown)
                .expect("the point values")
                .total,
            Money::ZERO
        );
    }

    #[test]
    fn a_character_without_data_writes_no_record_and_is_recorded_once_data_arrives() {
        let dir = TempDir::new().expect("a temp folder");
        let clock = Arc::new(AtomicI64::new(10));
        let mut shared = shared(&dir, Arc::clone(&clock));
        let mut seen = BTreeMap::new();
        let mut started = false;
        tick(&mut shared, &mut seen, &mut started, &mut BTreeSet::new());

        shared.session.put_character(character(MAIN));
        tick(&mut shared, &mut seen, &mut started, &mut BTreeSet::new());
        assert_eq!(shared.store.records(0, 100).expect("records read").len(), 0);

        clock.store(20, Ordering::SeqCst);
        shared.session.replace(wallet_data("100.00"));
        tick(&mut shared, &mut seen, &mut started, &mut BTreeSet::new());
        let records = shared.store.records(0, 100).expect("records read");
        assert_eq!(records.len(), 1);
        match &records[0].snapshot {
            Snapshot::Seen(holdings) => assert_eq!(holdings.wallet, Some(isk("100.00"))),
            Snapshot::Imported(_) | Snapshot::Removed => panic!("expected a seen record"),
        }

        clock.store(30, Ordering::SeqCst);
        shared.session.remove_character(MAIN);
        shared
            .store
            .add_record(&Record {
                character: CharacterKey::Id(MAIN),
                at: 30,
                snapshot: Snapshot::Removed,
            })
            .expect("the removal record is written");
        clock.store(40, Ordering::SeqCst);
        shared.session.put_character(character(MAIN));
        tick(&mut shared, &mut seen, &mut started, &mut BTreeSet::new());
        clock.store(50, Ordering::SeqCst);
        shared.session.replace(wallet_data("120.00"));
        tick(&mut shared, &mut seen, &mut started, &mut BTreeSet::new());
        let records = shared.store.records(0, 100).expect("records read");
        assert_eq!(records.len(), 3);
        assert!(matches!(records[1].snapshot, Snapshot::Removed));
        match &records[2].snapshot {
            Snapshot::Seen(holdings) => assert_eq!(holdings.wallet, Some(isk("120.00"))),
            Snapshot::Imported(_) | Snapshot::Removed => panic!("expected a seen record"),
        }
    }

    #[test]
    fn a_failing_recipe_book_is_said_once_and_the_point_is_recorded_after() {
        let dir = TempDir::new().expect("a temp folder");
        let mut shared = shared(&dir, Arc::new(AtomicI64::new(10)));
        let mut seen = BTreeMap::new();
        let mut started = false;
        let mut said = BTreeSet::new();
        tick(&mut shared, &mut seen, &mut started, &mut said);
        let game_data = rusqlite::Connection::open(dir.path().join("data").join("sde.sqlite"))
            .expect("the game data opens");
        game_data
            .execute_batch("ALTER TABLE recipes RENAME TO recipes_away")
            .expect("the recipes are moved away");
        shared.session.put_character(character(MAIN));
        shared.session.replace(wallet_data("100.00"));

        for _ in 0..100 {
            tick(&mut shared, &mut seen, &mut started, &mut said);
        }
        assert_eq!(shared.notices.len(), 1);
        assert!(
            shared.notices[0]
                .text
                .starts_with("Could not record net worth: ")
        );
        assert_eq!(shared.notices[0].times(), 1);
        assert_eq!(shared.store.records(0, 100).expect("records read").len(), 0);

        game_data
            .execute_batch("ALTER TABLE recipes_away RENAME TO recipes")
            .expect("the recipes are back");
        tick(&mut shared, &mut seen, &mut started, &mut said);
        assert_eq!(shared.store.records(0, 100).expect("records read").len(), 1);
        assert_eq!(shared.notices.len(), 1);
        assert!(
            said.is_empty(),
            "a written record lets the error be said again"
        );
    }
}
