//! Records what each character holds when its data has changed, and the Forge prices of those
//! items at that moment, so the net worth chart can value the past.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use egui::Context;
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
use crate::build::prices::Held;
use crate::session::{Said, Session, lock_said};
use crate::status::{Notice, logfile};

/// The category of blueprints: their stacks are not valued.
const CATEGORY_BLUEPRINT: u32 = 9;
const TOO_LARGE: &str = "the sum is too large";

/// How long a change that could not be read for waits before it is tried again. Each try ends
/// with a new frame, so without a wait a broken file would keep the app busy.
const RETRY_AFTER: u64 = 10;

/// What the window remembers between frames about the records it asked for.
pub struct Recorder {
    /// The revision of each character a record was last asked for.
    seen: BTreeMap<u64, u64>,
    /// Kept apart from `seen`: a first call that sees no characters still counts as the first
    /// call, so the characters that appear later are recorded.
    started: bool,
    /// The errors already shown since a record was last written: a change that could not be
    /// recorded is tried again, and its error is said once.
    said: BTreeSet<String>,
    /// When a change last had to be left for another try.
    failed_at: Option<i64>,
    queue: Arc<Queue>,
    answers: Receiver<Answer>,
    answers_tx: Sender<Answer>,
}

impl Default for Recorder {
    fn default() -> Self {
        let (answers_tx, answers) = mpsc::channel();
        Self {
            seen: BTreeMap::new(),
            started: false,
            said: BTreeSet::new(),
            failed_at: None,
            queue: Arc::default(),
            answers,
            answers_tx,
        }
    }
}

impl Recorder {
    /// Writes the records that still wait for the worker, before the program ends. Waits for one
    /// that is being written. Their prices are not copied, which would ask EVE for PLEX's.
    pub fn finish(&self) {
        while let Some((answer, _)) = self.queue.write_next() {
            for error in &answer.errors {
                logfile::write("error", error);
            }
        }
    }

    /// Takes in what the worker answered about the records written since the last frame.
    fn take_answers(&mut self, shared: &mut Shared) {
        for answer in self.answers.try_iter() {
            for error in answer.errors {
                say(&mut shared.notices, &mut self.said, error);
            }
            if answer.recorded {
                self.said.clear();
                // The pages read the store again when its revision rises, which another
                // connection's save does not do by itself.
                shared.store.note_outside_saves();
            }
            for (id, revision) in answer.again {
                self.failed_at = Some((shared.clock)());
                // A newer change of the character has its own record.
                if self.seen.get(&id) == Some(&revision) {
                    self.seen.remove(&id);
                }
            }
        }
    }
}

/// Asks the worker to record the holdings of each character whose data changed since the last
/// call, then to copy the prices of the items of the latest point. The data is copied here, so a
/// record holds what was known at its own moment however long the worker is busy. The first call
/// only fills the revisions seen so far.
pub fn tick(shared: &mut Shared, recorder: &mut Recorder, ctx: &Context) {
    // The price-copy jobs run on the worker and leave their errors here; each of them asks for
    // a repaint, so the next frame shows them.
    let pending: Vec<Notice> = std::mem::take(&mut *lock(&shared.copy_notices));
    shared.notices.extend(pending);
    recorder.take_answers(shared);
    let first = !recorder.started;
    recorder.started = true;
    // Without game data nothing can be valued, and blueprints would be counted as items. Nothing
    // is said and `seen` is left as it was, so the change is recorded once the data loads. Where
    // the data cannot be had, the download or the open already told the player.
    if shared.sde.is_none() {
        return;
    }
    let revisions: Vec<(u64, u64)> = shared
        .session
        .characters()
        .iter()
        .map(|character| (character.id, shared.session.revision(character.id)))
        .collect();
    let changed: Vec<(u64, u64)> = revisions
        .iter()
        .filter(|(id, revision)| recorder.seen.get(id) != Some(revision))
        .copied()
        .collect();
    if first || changed.is_empty() {
        recorder.seen.extend(revisions);
        return;
    }
    let now = (shared.clock)();
    if recorder
        .failed_at
        .is_some_and(|at| now.abs_diff(at) < RETRY_AFTER)
    {
        return;
    }
    recorder.failed_at = None;
    recorder.seen.extend(revisions);
    lock(&recorder.queue.waiting).push_back(Request {
        at: now,
        changed,
        characters: held_data(&shared.session),
        market: shared.market.held(),
        sde: shared.data_dir.join(crate::SDE_DB),
        db: shared.data_dir.join(crate::USER_DB),
        dir: shared.data_dir.join("esi"),
        plex_http: Arc::clone(&shared.plex_http),
        notices: Arc::clone(&shared.copy_notices),
        said: shared.session.said(),
    });
    let queue = Arc::clone(&recorder.queue);
    let answers = recorder.answers_tx.clone();
    let repaint = ctx.clone();
    let queued = shared.worker.run(Box::new(move || {
        // One job per request. It finds none when the app is closing and wrote it itself.
        if let Some((answer, copy)) = queue.write_next() {
            // The receiver is gone only when the app is closing.
            drop(answers.send(answer));
            repaint.request_repaint();
            if let Some(copy) = copy {
                copy.run();
            }
        }
    }));
    if !queued {
        shared.notices.push(Notice::error(
            "The background worker has stopped. Restart the app.",
        ));
        // What the player held is never lost, even if this frame has to write it.
        while let Some((answer, _)) = recorder.queue.write_next() {
            drop(recorder.answers_tx.send(answer));
        }
        recorder.take_answers(shared);
    }
}

/// The records asked for and not written yet, oldest first.
#[derive(Default)]
struct Queue {
    waiting: Mutex<VecDeque<Request>>,
    /// Held while a record is taken and written, so the closing app waits for it and records are
    /// written in the order they were asked for.
    writing: Mutex<()>,
}

impl Queue {
    /// Writes the oldest waiting record. `None` when none waits.
    fn write_next(&self) -> Option<(Answer, Option<CopyJob>)> {
        let _writing = lock(&self.writing);
        let request = lock(&self.waiting).pop_front()?;
        Some(request.write())
    }
}

/// What came of one request.
struct Answer {
    errors: Vec<String>,
    /// Whether any record was written.
    recorded: bool,
    /// The changes to ask for again, with their revisions: nothing could be read for them.
    again: Vec<(u64, u64)>,
}

/// One login character's last data, in the order of the login.
struct CharacterHeld {
    id: u64,
    data: Option<CharacterData>,
}

fn held_data(session: &Session) -> Vec<CharacterHeld> {
    session
        .characters()
        .iter()
        .map(|character| CharacterHeld {
            id: character.id,
            data: session.character_data(character.id).cloned(),
        })
        .collect()
}

fn data_of(characters: &[CharacterHeld], id: u64) -> Option<&CharacterData> {
    characters
        .iter()
        .find(|held| held.id == id)
        .and_then(|held| held.data.as_ref())
}

/// The data of one change, as it was at that moment, and where to record it.
struct Request {
    at: i64,
    /// The changed characters with the revisions of their data.
    changed: Vec<(u64, u64)>,
    characters: Vec<CharacterHeld>,
    market: Arc<Held>,
    sde: PathBuf,
    db: PathBuf,
    dir: PathBuf,
    plex_http: Arc<dyn Http + Send + Sync>,
    notices: Arc<Mutex<Vec<Notice>>>,
    said: Arc<Mutex<Said>>,
}

impl Request {
    /// Opens the game data and the user database on connections of their own. A failed read is an
    /// error, not an empty recipe book: nothing is recorded from it.
    fn open(&self) -> Result<(Sde, RecipeBook, Store), String> {
        let sde = Sde::open(&self.sde).map_err(|error| error.to_string())?;
        let recipes = sde.recipe_book().map_err(|error| error.to_string())?;
        let store = Store::open(&self.db, self.at)
            .map_err(|error| error.to_string())?
            .store;
        Ok((sde, recipes, store))
    }

    /// Writes one record for each changed character and each other side of a changed contract.
    /// Gives the price copy to make when any was written.
    fn write(self) -> (Answer, Option<CopyJob>) {
        let (sde, recipes, mut store) = match self.open() {
            Ok(opened) => opened,
            Err(error) => {
                let answer = Answer {
                    errors: vec![format!("Could not record net worth: {error}")],
                    recorded: false,
                    again: self.changed,
                };
                return (answer, None);
            }
        };
        let kinds = Kinds::new(&sde);
        let now = self.at;
        let mut errors = Vec::new();
        let changed: Vec<u64> = self.changed.iter().map(|(id, _)| *id).collect();
        let others = sharing(&self.characters, &changed);
        // What the other sides of a changed contract were last recorded with, to record them
        // again only when the newer copy changes that.
        let last: BTreeMap<CharacterKey, Snapshot> = if others.is_empty() {
            BTreeMap::new()
        } else {
            match store.records(now, now) {
                Ok(records) => records
                    .into_iter()
                    .map(|record| (record.character, record.snapshot))
                    .collect(),
                Err(error) => {
                    errors.push(format!("Could not record net worth: {error}"));
                    BTreeMap::new()
                }
            }
        };
        let mut recorded = Vec::new();
        for id in changed.iter().chain(&others).copied() {
            let list = own_contracts(&self.characters, id);
            let data = data_of(&self.characters, id);
            let snapshot = match holdings(data, list.as_deref(), &kinds, &recipes) {
                Ok(Some((holdings, missing_recipe))) => {
                    if missing_recipe {
                        let text = concat!(
                            "Could not record net worth: a job's product has no recipe ",
                            "for its activity in the game data, so the job adds nothing",
                        );
                        errors.push(text.to_owned());
                    }
                    Snapshot::Seen(holdings)
                }
                Ok(None) => continue,
                Err(message) => {
                    errors.push(format!("Could not record net worth: {message}"));
                    continue;
                }
            };
            if others.contains(&id) && last.get(&CharacterKey::Id(id)) == Some(&snapshot) {
                continue;
            }
            // The window writes a removal at once, so it can be stored before a record that waited.
            // Of two records of one second the later one counts: this one would bring the
            // character back.
            match removed_at(&mut store, id, now) {
                Ok(false) => {}
                Ok(true) => continue,
                Err(error) => errors.push(format!("Could not record net worth: {error}")),
            }
            let record = Record {
                character: CharacterKey::Id(id),
                at: now,
                snapshot,
            };
            match store.add_record(&record) {
                Ok(_) => recorded.push(id),
                Err(error) => errors.push(format!("Could not record net worth: {error}")),
            }
        }
        let answer = Answer {
            errors,
            recorded: !recorded.is_empty(),
            again: Vec::new(),
        };
        let copy = if recorded.is_empty() {
            None
        } else {
            self.price_copy(&mut store, &recorded)
        };
        (answer, copy)
    }

    /// The held prices of the assets, the job outputs and the orders' items at this moment, to
    /// save with PLEX's price of the same moment.
    fn price_copy(self, store: &mut Store, recorded: &[u64]) -> Option<CopyJob> {
        let mut rows: BTreeMap<(TypeId, Side), SummaryRow> = BTreeMap::new();
        // Without a held download the copy holds the fetched PLEX price alone, so no file row is
        // read and nothing of the file's types is needed.
        if self.market.published_at.is_some() {
            let mut types = match latest_types(store, self.at) {
                Ok(types) => types,
                Err(error) => {
                    lock(&self.notices).push(Notice::error(format!(
                        "Could not save the prices of this point: {error}"
                    )));
                    return None;
                }
            };
            for id in recorded {
                let orders = data_of(&self.characters, *id).and_then(|data| data.orders.as_ref());
                if let Some(orders) = orders {
                    types.extend(orders.data.iter().map(|order| order.type_id));
                }
            }
            rows = self
                .market
                .rows
                .iter()
                .filter(|((type_id, _), _)| types.contains(type_id))
                .map(|(key, row)| (*key, row.clone()))
                .collect();
        }
        Some(CopyJob {
            at: self.at,
            published_at: self.market.published_at,
            rows,
            plex_http: self.plex_http,
            notices: self.notices,
            said: self.said,
            db: self.db,
            dir: self.dir,
        })
    }
}

/// Whether the character's removal is stored at the moment `at`.
fn removed_at(store: &mut Store, id: u64, at: i64) -> mop_store::Result<bool> {
    Ok(store.records(at, at)?.iter().any(|record| {
        record.at == at
            && record.character == CharacterKey::Id(id)
            && matches!(record.snapshot, Snapshot::Removed)
    }))
}

/// Which types are blueprints, each asked of the game data once.
struct Kinds<'a> {
    sde: &'a Sde,
    known: RefCell<HashMap<TypeId, bool>>,
}

impl<'a> Kinds<'a> {
    fn new(sde: &'a Sde) -> Self {
        Self {
            sde,
            known: RefCell::default(),
        }
    }

    fn is_blueprint(&self, type_id: TypeId) -> Result<bool, String> {
        if let Some(known) = self.known.borrow().get(&type_id) {
            return Ok(*known);
        }
        let blueprint = is_blueprint(type_id, self.sde)?;
        self.known.borrow_mut().insert(type_id, blueprint);
        Ok(blueprint)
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
fn own_contracts(characters: &[CharacterHeld], id: u64) -> Option<Vec<Contract>> {
    let list = contract_list(data_of(characters, id))?;
    let newest = contracts::newest(
        characters
            .iter()
            .filter_map(|held| contract_list(held.data.as_ref())),
    );
    Some(contracts::up_to_date(
        list,
        i64::try_from(id).ok()?,
        &newest,
    ))
}

/// The characters whose contracts a changed character's newer list brings up to date.
fn sharing(characters: &[CharacterHeld], changed: &[u64]) -> Vec<u64> {
    let newest = contracts::newest(
        changed
            .iter()
            .filter_map(|id| contract_list(data_of(characters, *id))),
    );
    characters
        .iter()
        .filter(|held| !changed.contains(&held.id))
        .filter(|held| {
            contract_list(held.data.as_ref())
                .zip(i64::try_from(held.id).ok())
                .is_some_and(|(list, character)| {
                    contracts::up_to_date(list, character, &newest) != list.contracts
                })
        })
        .map(|held| held.id)
        .collect()
}

/// The holdings of a character, and whether a job had no recipe for its activity. `None` when the
/// session holds no data at all for the character.
fn holdings(
    data: Option<&CharacterData>,
    contracts: Option<&[Contract]>,
    kinds: &Kinds<'_>,
    recipes: &RecipeBook,
) -> Result<Option<(Holdings, bool)>, String> {
    let Some(data) = data else {
        return Ok(None);
    };
    let orders = data.orders.as_ref().map(|fetched| fetched.data.as_slice());
    let mut assets = match data.assets.as_ref() {
        Some(fetched) => Some(asset_units(&fetched.data.assets.assets, kinds)?),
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
            kinds,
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
    kinds: &Kinds<'_>,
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
        for (type_id, units) in without_blueprints(counted.received, kinds)? {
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
        items: without_blueprints(counted.items, kinds)?,
        collateral: counted.collateral,
    })
}

fn without_blueprints(
    units: BTreeMap<TypeId, u64>,
    kinds: &Kinds<'_>,
) -> Result<BTreeMap<TypeId, u64>, String> {
    let mut kept = BTreeMap::new();
    for (type_id, count) in units {
        if !kinds.is_blueprint(type_id)? {
            kept.insert(type_id, count);
        }
    }
    Ok(kept)
}

/// The units held by type, blueprints left out. A failed SDE lookup is an error, since the
/// blueprint check would otherwise be wrong.
fn asset_units(assets: &[Asset], kinds: &Kinds<'_>) -> Result<BTreeMap<TypeId, u64>, String> {
    let mut units: BTreeMap<TypeId, u64> = BTreeMap::new();
    for asset in assets {
        if kinds.is_blueprint(asset.type_id)? {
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

/// Locks what the window and the worker share. A lock poisoned by a panicked job is still used.
fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::Path;
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::{Arc, Mutex, mpsc};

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

    use super::Recorder;

    /// One frame, and the worker's answer to it taken in.
    fn tick(
        shared: &mut Shared,
        seen: &mut BTreeMap<u64, u64>,
        started: &mut bool,
        said: &mut BTreeSet<String>,
    ) {
        let ctx = Context::default();
        let mut recorder = Recorder {
            seen: std::mem::take(seen),
            started: *started,
            said: std::mem::take(said),
            ..Recorder::default()
        };
        super::tick(shared, &mut recorder, &ctx);
        let (done, wait) = mpsc::channel();
        assert!(shared.worker.run(Box::new(move || {
            done.send(()).expect("the test waits for the marker");
        })));
        wait.recv().expect("the worker reaches the marker");
        recorder.take_answers(shared);
        *seen = recorder.seen;
        *started = recorder.started;
        *said = recorder.said;
    }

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
