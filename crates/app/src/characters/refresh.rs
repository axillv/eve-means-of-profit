//! Refresh on the worker: one character after another, in name order.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use mop_core::fees::Standing;
use mop_esi::character_data::{CharacterData, JobStatus, Kind, Refreshed};
use mop_esi::characters::Login;
use mop_esi::error::EsiError;
use mop_esi::places::{FIRST_STRUCTURE_ID, StructureNames};
use mop_esi::skills::{NpcStanding, StandingFrom};
use mop_esi::wallet::{JournalEntry, WalletTransaction};
use mop_store::changes::{AssetRow, JobRow, OrderRow};
use mop_store::hub_sales::Placement;
use mop_store::wallet::{JournalRow, TransactionRow};
use mop_store::{CharacterStanding, StandingKind, Store, StoreError};

use super::Msg;
use crate::build::prices::age_text;
use crate::session::{EveAccess, lock_eve};
use crate::status::{Notice, logfile};

/// A character to refresh, with a copy of the data it holds.
pub(super) struct Target {
    pub(super) id: u64,
    pub(super) name: String,
    pub(super) data: CharacterData,
}

/// What one character's refresh gives the page to apply.
pub(super) struct Outcome {
    pub(super) id: u64,
    /// The new data, when at least one kind was fetched or dropped.
    pub(super) data: Option<CharacterData>,
    /// The ids of the places the character's data names that may be structures.
    pub(super) places: Vec<i64>,
    /// The item ids of the character's assets.
    pub(super) items: Vec<i64>,
    pub(super) notices: Vec<Notice>,
    /// Whether skills or standings were saved for this character in the user database.
    pub(super) skills_changed: bool,
    /// The login state to show: expired after a refused kind, otherwise what the login says.
    pub(super) login: Option<Login>,
}

/// How many kinds answered and how many of those were not yet due.
#[derive(Debug, Default, Clone, Copy)]
struct Tally {
    asked: usize,
    not_yet: usize,
    soonest: Option<i64>,
    /// Whether at least one kind was fetched.
    fetched: bool,
    /// The longest wait EVE asked this character for, in seconds.
    limited: Option<u64>,
    /// Whether the skills are settled for this refresh: read, tried, or the login is expired.
    skills_done: bool,
}

/// What a refresh leaves for the skills read that a press asked for while it ran.
pub(super) struct Ran {
    /// Whether the refresh has said that EVE asks to wait.
    waited: bool,
    /// The characters whose skills are settled, so that they are not asked a second time.
    skills_done: BTreeSet<u64>,
}

/// The wait EVE asked for in a refresh, over all its characters.
pub(super) struct Wait {
    seconds: u64,
    characters: usize,
    /// The first character that met it.
    name: String,
}

impl Wait {
    pub(super) fn notice(&self) -> Notice {
        let who = match self.characters {
            1 => self.name.clone(),
            count => format!("{count} characters"),
        };
        Notice::error(format!(
            "Could not refresh {who}: EVE asks to wait {} s.",
            self.seconds
        ))
    }
}

/// What a whole refresh leaves for the page, after the characters' own outcomes.
pub(super) struct Done {
    /// Said when nothing was due.
    pub(super) nothing: Option<Notice>,
    pub(super) wait: Option<Wait>,
    /// Whether at least one kind of one character was fetched.
    pub(super) fetched: bool,
    /// The structure names after naming, when naming ran and EVE answered.
    pub(super) structures: Option<StructureNames>,
    pub(super) names: Option<Naming>,
}

/// How naming the structures went; not given when no place was asked or EVE asked to wait.
pub(super) struct Naming {
    /// What to tell the player; none when every place asked answered.
    pub(super) message: Option<String>,
    /// Why the first one failed, for the log.
    pub(super) reason: Option<String>,
}

/// The logins a refresh reads with, and the flag a login sets when it wants them in between.
#[derive(Clone, Copy)]
pub(super) struct Logins<'a> {
    pub(super) eve: &'a Mutex<Box<dyn EveAccess>>,
    pub(super) wanted: &'a AtomicBool,
}

/// Refreshes `targets` in the order given. Sends one [`Msg::Refreshed`] per character, then
/// names the structures of them all and sends [`Msg::RefreshDone`]. `others` are the item ids of
/// the characters not refreshed, whose containers may hold items of these.
#[expect(
    clippy::too_many_arguments,
    reason = "one refresh: its login, characters, other items, folder, time, skills retry and reply"
)]
pub(super) fn run(
    logins: Logins<'_>,
    targets: Vec<Target>,
    names: StructureNames,
    others: BTreeSet<i64>,
    data_dir: &Path,
    now: i64,
    retry_skills: bool,
    send: &dyn Fn(Msg),
) -> Ran {
    let Logins { eve, wanted } = logins;
    let mut store = match Store::open(&data_dir.join(crate::USER_DB), now) {
        Ok(opened) => Some(opened.store),
        Err(error) => {
            send(Msg::Notice(Notice::error(format!(
                "Could not open the user database: {error}"
            ))));
            None
        }
    };
    if retry_skills && let Some(store) = store.as_mut() {
        for target in &targets {
            if let Err(error) = store.clear_character_skills_attempt(target.id) {
                send(Msg::Notice(Notice::error(format!(
                    "Could not read {}: {error}",
                    target.name
                ))));
            }
        }
    }
    let mut all = Tally::default();
    let mut wait: Option<Wait> = None;
    let mut skills_done = BTreeSet::new();
    let mut places = BTreeSet::new();
    let mut items = others;
    for target in targets {
        let name = target.name.clone();
        let id = target.id;
        let_login_in(wanted);
        let tally = {
            let mut login = lock_eve(eve);
            let (outcome, tally) = refresh_one(&mut **login, target, now, &mut store);
            places.extend(outcome.places.iter().copied());
            items.extend(outcome.items.iter().copied());
            // Sent before the lock is let go: a login that follows must not be overtaken by
            // what this character's login looked like before it.
            send(Msg::Refreshed(Box::new(outcome)));
            tally
        };
        all.fetched |= tally.fetched;
        if tally.skills_done {
            skills_done.insert(id);
        }
        if let Some(seconds) = tally.limited {
            let wait = wait.get_or_insert(Wait {
                seconds,
                characters: 0,
                name,
            });
            wait.seconds = wait.seconds.max(seconds);
            // Cannot saturate: at most one per target.
            wait.characters = wait.characters.saturating_add(1);
        }
        // Cannot saturate: both counts are at most targets times five kinds, far below usize::MAX.
        all.asked = all.asked.saturating_add(tally.asked);
        // Cannot saturate: not_yet is never more than asked, which is bounded as above.
        all.not_yet = all.not_yet.saturating_add(tally.not_yet);
        all.soonest = match (all.soonest, tally.soonest) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
    }
    let nothing = match all.soonest {
        Some(until) if all.asked > 0 && all.not_yet == all.asked => {
            // A floor at 0 is meant here: EVE may already allow the refresh when `until` is not after `now`, and the notice then says zero time left.
            let wait = until.saturating_sub(now);
            Some(Notice::info(format!(
                "Nothing to refresh yet: EVE allows it again in {}.",
                age_text(wait)
            )))
        }
        Some(_) | None => None,
    };
    // An item inside a container or a ship has that item's id as its place.
    let places: Vec<i64> = places.difference(&items).copied().collect();
    let_login_in(wanted);
    let (structures, names) = {
        let mut login = lock_eve(eve);
        name_structures(&mut **login, &places, names, now)
    };
    let waited = wait.is_some();
    send(Msg::RefreshDone(Box::new(Done {
        nothing,
        wait,
        fetched: all.fetched,
        structures,
        names,
    })));
    Ran {
        waited,
        skills_done,
    }
}

/// Reads the skills of the characters a press asked about while the refresh ran. The refresh went
/// by the tries already recorded, so those are forgotten. Only what is still due is asked, and
/// nothing the refresh has settled itself.
pub(super) fn skills_again(
    logins: Logins<'_>,
    asked: &Mutex<Vec<(u64, String)>>,
    ran: &Ran,
    data_dir: &Path,
    now: i64,
    send: &dyn Fn(Msg),
) {
    let mut asked = std::mem::take(&mut *asked.lock().unwrap_or_else(PoisonError::into_inner));
    asked.retain(|(id, _)| !ran.skills_done.contains(id));
    if asked.is_empty() {
        return;
    }
    asked.sort_by_key(|(_, name)| (name.to_lowercase(), name.clone()));
    let mut store = match Store::open(&data_dir.join(crate::USER_DB), now) {
        Ok(opened) => opened.store,
        Err(error) => {
            send(Msg::Notice(Notice::error(format!(
                "Could not open the user database: {error}"
            ))));
            return;
        }
    };
    let mut saved = false;
    let mut notices = Vec::new();
    let mut wait: Option<Wait> = None;
    for (id, name) in asked {
        if let Err(error) = store.clear_character_skills_attempt(id) {
            notices.push(Notice::error(format!("Could not read {name}: {error}")));
            continue;
        }
        let mut tally = Tally::default();
        let_login_in(logins.wanted);
        {
            let mut login = lock_eve(logins.eve);
            saved |= refresh_skills(
                &mut **login,
                &mut store,
                id,
                &name,
                now,
                false,
                &mut tally,
                &mut notices,
            );
        }
        if let Some(seconds) = tally.limited {
            let wait = wait.get_or_insert(Wait {
                seconds,
                characters: 0,
                name,
            });
            wait.seconds = wait.seconds.max(seconds);
            // Cannot saturate: at most one per character asked.
            wait.characters = wait.characters.saturating_add(1);
        }
    }
    // One message for all: the refresh may have said it already.
    if !ran.waited {
        notices.extend(wait.map(|wait| wait.notice()));
    }
    send(Msg::SkillsRead { saved, notices });
}

/// Waits while a login wants the logins, so that it gets them after the character just read and
/// not after them all: a thread that locks again at once would keep the lock to itself.
fn let_login_in(login_wants: &AtomicBool) {
    while login_wants.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(5));
    }
}

/// The wait in `error`, when EVE asks for one.
fn wait_of(error: &EsiError) -> Option<u64> {
    if let EsiError::ErrorLimited { reset_seconds } = error {
        Some(*reset_seconds)
    } else if let EsiError::RateLimited {
        retry_after_seconds,
    } = error
    {
        Some(*retry_after_seconds)
    } else {
        None
    }
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Assets => "assets",
        Kind::Orders => "orders",
        Kind::Jobs => "jobs",
        Kind::Wallet => "wallet",
        Kind::Contracts => "contracts",
    }
}

/// Records the kind's fetched rows in the change list at the time they were fetched. A kind that
/// was not fetched, and the wallet, record nothing.
fn record_fetched(
    store: &mut Store,
    data: &CharacterData,
    kind: Kind,
) -> Result<usize, StoreError> {
    match kind {
        Kind::Assets => {
            let Some(held) = &data.assets else {
                return Ok(0);
            };
            let rows: Vec<AssetRow> = held
                .data
                .assets
                .assets
                .iter()
                .map(|asset| AssetRow {
                    item_id: asset.item_id,
                    type_id: asset.type_id,
                    quantity: asset.quantity,
                    location_id: asset.location_id,
                    flag: asset.flag.clone(),
                    singleton: asset.singleton,
                })
                .collect();
            store.record_assets(data.character_id, held.fetched_at, &rows)
        }
        Kind::Orders => {
            let Some(held) = &data.orders else {
                return Ok(0);
            };
            let rows: Vec<OrderRow> = held
                .data
                .iter()
                .map(|order| OrderRow {
                    order_id: order.order_id,
                    type_id: order.type_id,
                    location_id: order.location_id,
                    is_buy: order.is_buy,
                    price: order.price,
                    volume_remain: order.volume_remain,
                })
                .collect();
            let recorded = store.record_orders(data.character_id, held.fetched_at, &rows)?;
            let placements: Vec<Placement> = held
                .data
                .iter()
                .filter(|order| !order.is_corporation)
                .map(|order| Placement {
                    order_id: order.order_id,
                    location_id: order.location_id,
                    issued: order.issued,
                })
                .collect();
            store.record_placements(data.character_id, &placements)?;
            Ok(recorded)
        }
        Kind::Jobs => {
            let Some(held) = &data.jobs else {
                return Ok(0);
            };
            let rows: Vec<JobRow> = held
                .data
                .iter()
                .map(|job| JobRow {
                    job_id: job.job_id,
                    type_id: job.product_type_id.unwrap_or(job.blueprint_type_id),
                    runs: job.runs,
                    facility_id: job.facility_id,
                    state: job_status_name(job.status).to_owned(),
                    cost: job.cost,
                })
                .collect();
            store.record_jobs(data.character_id, held.fetched_at, &rows)
        }
        Kind::Wallet => Ok(0),
        Kind::Contracts => {
            let Some(held) = &data.contracts else {
                return Ok(0);
            };
            store.record_contracts(data.character_id, held.fetched_at, &held.data)
        }
    }
}

/// A job status as EVE writes it, lower case.
fn job_status_name(status: JobStatus) -> &'static str {
    match status {
        JobStatus::Active => "active",
        JobStatus::Cancelled => "cancelled",
        JobStatus::Delivered => "delivered",
        JobStatus::Paused => "paused",
        JobStatus::Ready => "ready",
        JobStatus::Reverted => "reverted",
    }
}

/// Forgets a kind the login may no longer read, so an old amount is never shown or recorded as
/// today's. Returns whether there was anything to forget.
fn drop_kind(data: &mut CharacterData, kind: Kind) -> bool {
    match kind {
        Kind::Assets => data.assets.take().is_some(),
        Kind::Orders => data.orders.take().is_some(),
        Kind::Jobs => data.jobs.take().is_some(),
        Kind::Wallet => data.wallet.take().is_some(),
        Kind::Contracts => data.contracts.take().is_some(),
    }
}

fn refresh_one(
    eve: &mut dyn EveAccess,
    target: Target,
    now: i64,
    store: &mut Option<Store>,
) -> (Outcome, Tally) {
    let Target { id, name, mut data } = target;
    let results = eve.refresh_all(&mut data, now);
    let mut notices = Vec::new();
    let mut tally = Tally::default();
    let mut fetched = false;
    let mut dropped = false;
    let mut expired = false;
    for (kind, result) in results {
        match result {
            Err(EsiError::NoPermission { .. }) => dropped |= drop_kind(&mut data, kind),
            result => {
                // Cannot saturate: this adds one per kind, and there are only five kinds per target.
                tally.asked = tally.asked.saturating_add(1);
                match result {
                    Ok(Refreshed::Fetched) => {
                        fetched = true;
                        if let Some(store) = store.as_mut() {
                            if let Err(error) = record_fetched(store, &data, kind) {
                                notices.push(Notice::error(format!(
                                    "Could not record the {} of {name}: {error}",
                                    kind_name(kind)
                                )));
                            }
                            if kind == Kind::Wallet
                                && let Err((wait, text)) = save_wallet_history(eve, store, id, now)
                            {
                                match wait {
                                    Some(_) => tally.limited = tally.limited.max(wait),
                                    None => notices.push(Notice::error(format!(
                                        "Could not save the wallet history of {name}: {text}"
                                    ))),
                                }
                            }
                        }
                    }
                    Ok(Refreshed::NotYet { until }) => {
                        // Cannot saturate: not_yet counts at most the same kinds that asked counts.
                        tally.not_yet = tally.not_yet.saturating_add(1);
                        tally.soonest =
                            Some(tally.soonest.map_or(until, |soonest| soonest.min(until)));
                    }
                    Err(EsiError::LoginExpired) => expired = true,
                    Err(error) => match wait_of(&error) {
                        Some(seconds) => tally.limited = tally.limited.max(Some(seconds)),
                        None => notices.push(Notice::error(format!(
                            "Could not refresh {name} {}: {error}",
                            kind_name(kind)
                        ))),
                    },
                }
            }
        }
    }
    if expired {
        tally.skills_done = true;
        notices.push(Notice::error(format!(
            "Could not refresh {name}: login expired, log in again."
        )));
    }
    let skills_changed = store.as_mut().is_some_and(|store| {
        refresh_skills(
            eve,
            store,
            id,
            &name,
            now,
            expired,
            &mut tally,
            &mut notices,
        )
    });
    let changed = fetched || dropped;
    if changed && let Err(error) = eve.save_character(&data) {
        notices.push(Notice::error(format!(
            "Could not save the data of {name}: {error}"
        )));
    }
    tally.fetched = fetched;
    let places = structure_ids(&data);
    let items = data.assets.as_ref().map_or_else(Vec::new, |held| {
        let assets = held.data.assets.assets.iter();
        assets.map(|asset| asset.item_id).collect()
    });
    let login = if expired {
        Some(Login::Expired)
    } else {
        eve.characters()
            .into_iter()
            .find(|character| character.id == id)
            .map(|character| character.login)
    };
    let outcome = Outcome {
        id,
        data: changed.then_some(data),
        places,
        items,
        notices,
        skills_changed,
        login,
    };
    (outcome, tally)
}

/// Reads a character's skills and standings from EVE and keeps them when the stored copy is due.
/// The attempt is recorded first so a failure or refusal is retried at most once a day, and the
/// last good values stay. EVE's wait is no failure: it joins the tally, and the attempt is
/// forgotten so the next refresh asks again. Returns whether any values were saved.
#[expect(
    clippy::too_many_arguments,
    reason = "one read: its login, store, character, time, login state and the two replies"
)]
fn refresh_skills(
    eve: &mut dyn EveAccess,
    store: &mut Store,
    character_id: u64,
    name: &str,
    now: i64,
    login_expired: bool,
    tally: &mut Tally,
    notices: &mut Vec<Notice>,
) -> bool {
    let due = match store.skills_standings_due(character_id, now) {
        Ok(due) => due,
        Err(error) => {
            notices.push(Notice::error(format!("Could not read {name}: {error}")));
            return false;
        }
    };
    if !due {
        return false;
    }
    if let Err(error) = store.note_character_skills_attempt(character_id, name, now) {
        notices.push(Notice::error(format!("Could not read {name}: {error}")));
        return false;
    }
    tally.skills_done = true;
    if login_expired {
        return false;
    }
    let (skills, standings) = match eve.read_skills_and_standings(character_id, now) {
        Ok(read) => read,
        Err(error) => {
            if let Some(seconds) = wait_of(&error) {
                tally.limited = tally.limited.max(Some(seconds));
                if let Err(error) = store.clear_character_skills_attempt(character_id) {
                    notices.push(Notice::error(format!("Could not read {name}: {error}")));
                }
            } else if is_refusal(&error) {
                notices.push(Notice::info(skills_read_error(name, &error)));
            } else {
                notices.push(Notice::error(skills_read_error(name, &error)));
            }
            return false;
        }
    };
    let standings = match store_standings(standings) {
        Ok(standings) => standings,
        Err(error) => {
            notices.push(Notice::error(format!(
                "Could not save the standings of {name}: {error}"
            )));
            return false;
        }
    };
    let mut saved = false;
    match store.save_character_skills(character_id, name, &skills.levels, now) {
        Ok(()) => saved = true,
        Err(error) => notices.push(Notice::error(format!(
            "Could not save the skills of {name}: {error}"
        ))),
    }
    match store.save_character_standings(character_id, name, &standings, now) {
        Ok(()) => saved = true,
        Err(error) => notices.push(Notice::error(format!(
            "Could not save the standings of {name}: {error}"
        ))),
    }
    saved
}

/// Whether EVE refused the read because the permission is missing or the login is revoked.
fn is_refusal(error: &EsiError) -> bool {
    matches!(
        error,
        EsiError::Server(403)
            | EsiError::Denied(_)
            | EsiError::NoPermission { .. }
            | EsiError::Forbidden { .. }
    )
}

/// One read failure as the notice the player sees. A missing permission says how to allow it.
fn skills_read_error(name: &str, error: &EsiError) -> String {
    if is_refusal(error) {
        format!("Could not read {name}: EVE refused. Log in again and allow skills and standings.")
    } else {
        format!("Could not read {name}: {error}")
    }
}

/// EVE's standings as the store keeps them.
fn store_standings(standings: Vec<NpcStanding>) -> Result<Vec<CharacterStanding>, String> {
    standings
        .into_iter()
        .map(|entry| {
            let from = match entry.from {
                StandingFrom::Agent => StandingKind::Agent,
                StandingFrom::NpcCorp => StandingKind::NpcCorp,
                StandingFrom::Faction => StandingKind::Faction,
            };
            let standing = Standing::from_hundredths(entry.hundredths)
                .map_err(|error| format!("a standing is out of range: {error}"))?;
            Ok(CharacterStanding {
                from,
                from_id: entry.from_id,
                standing,
            })
        })
        .collect()
}

/// Reads a character's wallet journal and market transactions from EVE and keeps them. Only new
/// ids are added, so the kept history grows from the first refresh on.
fn save_wallet_history(
    eve: &mut dyn EveAccess,
    store: &mut Store,
    character_id: u64,
    now: i64,
) -> Result<(), (Option<u64>, String)> {
    let (journal, transactions) = eve
        .read_wallet_history(character_id, now)
        .map_err(|error| (wait_of(&error), error.to_string()))?;
    let journal_rows: Vec<JournalRow> = journal.into_iter().map(journal_row).collect();
    let transaction_rows: Vec<TransactionRow> = transactions.iter().map(transaction_row).collect();
    store
        .save_journal(character_id, now, &journal_rows)
        .map_err(|error| (None, error.to_string()))?;
    store
        .save_transactions(character_id, now, &transaction_rows)
        .map_err(|error| (None, error.to_string()))
}

/// One wallet journal entry from EVE as the store keeps it.
fn journal_row(entry: JournalEntry) -> JournalRow {
    JournalRow {
        id: entry.id,
        at: entry.at,
        ref_type: entry.ref_type,
        ref_id: entry.ref_id,
        first_party_id: entry.first_party_id,
        second_party_id: entry.second_party_id,
        amount: entry.amount,
        balance: entry.balance,
        reason: entry.reason,
        tax: entry.tax,
        tax_receiver_id: entry.tax_receiver_id,
        context_id: entry.context_id,
        context_id_type: entry.context_id_type,
        description: entry.description,
    }
}

/// One market transaction from EVE as the store keeps it.
fn transaction_row(transaction: &WalletTransaction) -> TransactionRow {
    TransactionRow {
        transaction_id: transaction.transaction_id,
        at: transaction.at,
        client_id: transaction.client_id,
        is_buy: transaction.is_buy,
        is_personal: transaction.is_personal,
        journal_ref_id: transaction.journal_ref_id,
        location_id: transaction.location_id,
        quantity: transaction.quantity,
        type_id: transaction.type_id,
        unit_price: transaction.unit_price,
    }
}

/// Names the structures among `places` that are due. The names that did arrive are kept, and a
/// call that failed whole keeps the last names. EVE's wait is not counted as a failed name: the
/// refresh says it itself.
fn name_structures(
    eve: &mut dyn EveAccess,
    places: &[i64],
    mut names: StructureNames,
    now: i64,
) -> (Option<StructureNames>, Option<Naming>) {
    if places.is_empty() {
        return (None, None);
    }
    let naming = |message, reason| Some(Naming { message, reason });
    match eve.name_structures(&mut names, places, now) {
        Ok(report) => {
            let mut failed = report.failed.iter().filter(|(_, e)| wait_of(e).is_none());
            let reason = failed
                .next()
                .map(|(id, error)| format!("structure {id}: {error}"));
            // Cannot saturate: one more than a count of entries in memory.
            let message = reason.as_ref().map(|_| {
                format!(
                    "Could not get {} structure names from EVE. The last names are kept.",
                    failed.count().saturating_add(1)
                )
            });
            (Some(names), naming(message, reason))
        }
        Err(EsiError::NoPermission { .. }) => (Some(names), naming(None, None)),
        Err(error) if wait_of(&error).is_some() => {
            logfile::write("notice", &format!("Structure names stopped: {error}"));
            (Some(names), None)
        }
        // How many places were asked is not known, so none are counted.
        Err(error) => {
            let message = "Could not get structure names from EVE. The last names are kept.";
            (
                None,
                naming(Some(message.to_owned()), Some(error.to_string())),
            )
        }
    }
}

/// The structure ids in a character's assets, orders, jobs and contracts, sorted and without repeats.
fn structure_ids(data: &CharacterData) -> Vec<i64> {
    let mut ids: Vec<i64> = Vec::new();
    if let Some(held) = &data.assets {
        ids.extend(
            held.data
                .assets
                .assets
                .iter()
                .map(|asset| asset.location_id),
        );
    }
    if let Some(held) = &data.orders {
        ids.extend(held.data.iter().map(|order| order.location_id));
    }
    if let Some(held) = &data.jobs {
        ids.extend(held.data.iter().map(|job| job.facility_id));
    }
    if let Some(held) = &data.contracts {
        ids.extend(
            held.data
                .iter()
                .flat_map(|contract| [contract.start_location_id, contract.end_location_id])
                .flatten(),
        );
    }
    ids.retain(|id| *id >= FIRST_STRUCTURE_ID);
    ids.sort_unstable();
    ids.dedup();
    ids
}

#[cfg(test)]
mod tests {
    use super::super::{Step, call_for_login};
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, PoisonError};

    use mop_core::contracts::{
        Availability, Contract, ContractItems, ContractKind, ContractStatus,
    };
    use mop_core::fees::Standing;
    use mop_core::money::Money;
    use mop_core::stock::{Asset, CharacterAssets};
    use mop_esi::character_data::{Fetched, Job, JobStatus, Order, OwnedAssets};
    use mop_esi::characters::Character;
    use mop_esi::places::NamingReport;
    use mop_esi::skills::{CharacterSkills, NpcStanding, StandingFrom};
    use mop_store::changes::{ChangeRow, Event, Kind as ChangeKind};
    use tempfile::TempDir;

    use super::*;
    use crate::session::PendingLogin;
    use crate::status::Level;

    const CHARACTER: u64 = 90_000_001;
    const STATION: i64 = 60_003_760;

    fn held<T>(data: T, fetched_at: i64) -> Fetched<T> {
        Fetched {
            data,
            fetched_at,
            last_modified: None,
            expires: None,
        }
    }

    fn open_temp() -> (TempDir, Store) {
        let dir = TempDir::new().expect("a temp folder");
        let store = Store::open(&dir.path().join("eve.db"), 1_000)
            .expect("the store opens")
            .store;
        (dir, store)
    }

    fn asset(
        item_id: i64,
        type_id: u32,
        quantity: u64,
        location_id: i64,
        flag: Option<&str>,
        singleton: bool,
    ) -> Asset {
        Asset {
            item_id,
            type_id,
            location_id,
            flag: flag.map(str::to_owned),
            quantity,
            singleton,
        }
    }

    fn assets_data() -> CharacterData {
        let owned = OwnedAssets {
            assets: CharacterAssets {
                character_id: i64::try_from(CHARACTER).expect("an id that fits"),
                updated: Some(1_000),
                assets: vec![asset(500, 34, 10, STATION, Some("Hangar"), false)],
            },
            names: BTreeMap::new(),
        };
        CharacterData {
            character_id: CHARACTER,
            assets: Some(held(owned, 1_000)),
            orders: None,
            jobs: None,
            wallet: None,
            contracts: None,
        }
    }

    fn order(order_id: i64, is_buy: bool, price: i64, volume_remain: u64) -> Order {
        Order {
            order_id,
            type_id: 34,
            location_id: STATION,
            region_id: 10_000_002,
            is_buy,
            price: Money::from_ten_thousandths(price),
            volume_remain,
            volume_total: volume_remain,
            issued: 0,
            expires: 0,
            range: "station".to_owned(),
            escrow: None,
            min_volume: None,
            is_corporation: false,
        }
    }

    fn job(
        job_id: i64,
        product: Option<u32>,
        runs: u32,
        status: JobStatus,
        cost: Option<i64>,
    ) -> Job {
        Job {
            job_id,
            activity_id: 1,
            blueprint_type_id: 35,
            product_type_id: product,
            runs,
            status,
            start: 0,
            end: 0,
            completed: None,
            facility_id: STATION,
            station_id: 0,
            output_location_id: 0,
            installer_id: 0,
            cost: cost.map(Money::from_ten_thousandths),
            licensed_runs: None,
        }
    }

    #[test]
    fn an_order_refresh_keeps_each_character_placements_and_leaves_out_corporation_orders() {
        let (_dir, mut store) = open_temp();
        let now = 1_800_000_000;
        let first_station = 60_000_001;
        let second_station = 60_000_002;
        let corp_station = 60_000_003;
        let mut first = order(7001, false, 57_500, 10);
        first.location_id = first_station;
        first.issued = now - 300;
        let mut second = order(7002, true, 50_000, 5);
        second.location_id = second_station;
        second.issued = now - 200;
        let mut corporation = order(7003, false, 57_500, 10);
        corporation.location_id = corp_station;
        corporation.issued = now - 100;
        corporation.is_corporation = true;
        let mut data = assets_data();
        data.orders = Some(held(vec![first, second, corporation], now - 1_000));
        assert_eq!(
            record_fetched(&mut store, &data, Kind::Orders).expect("orders"),
            3
        );
        let fee = |id, at, amount| JournalRow {
            id,
            at,
            ref_type: "brokers_fee".to_owned(),
            ref_id: None,
            first_party_id: None,
            second_party_id: None,
            amount: Some(Money::from_ten_thousandths(amount)),
            balance: None,
            reason: None,
            tax: None,
            tax_receiver_id: None,
            context_id: None,
            context_id_type: None,
            description: String::new(),
        };
        store
            .save_journal(
                CHARACTER,
                now,
                &[
                    fee(1, now - 300, -100_000),
                    fee(2, now - 200, -200_000),
                    fee(3, now - 100, -300_000),
                ],
            )
            .expect("journal");
        let sales = store
            .hub_sales(first_station, second_station, &[CHARACTER], 10_000_002, now)
            .expect("sales");
        assert_eq!(sales.fees, Some(Money::from_ten_thousandths(100_000)));
        assert_eq!(
            sales.unmatched_fees,
            Some(Money::from_ten_thousandths(300_000))
        );
        let swapped = store
            .hub_sales(second_station, first_station, &[CHARACTER], 10_000_002, now)
            .expect("sales");
        assert_eq!(swapped.fees, Some(Money::from_ten_thousandths(200_000)));
        assert_eq!(
            swapped.unmatched_fees,
            Some(Money::from_ten_thousandths(300_000))
        );

        assert_eq!(
            record_fetched(&mut store, &data, Kind::Orders).expect("orders again"),
            0
        );
        assert_eq!(
            store
                .hub_sales(first_station, second_station, &[CHARACTER], 10_000_002, now)
                .expect("sales again"),
            sales
        );
        assert_eq!(
            store
                .hub_sales(second_station, first_station, &[CHARACTER], 10_000_002, now)
                .expect("swapped again"),
            swapped
        );
    }

    #[test]
    fn a_fetched_asset_and_order_are_recorded_at_their_fetch_time() {
        let (_dir, mut store) = open_temp();
        let mut data = assets_data();
        assert_eq!(
            record_fetched(&mut store, &data, Kind::Assets).expect("assets"),
            1
        );
        assert_eq!(
            store.changes(CHARACTER, ChangeKind::Asset).expect("assets"),
            vec![ChangeRow {
                kind: ChangeKind::Asset,
                entity_id: 500,
                at: 1_000,
                event: Event::Appeared,
                type_id: 34,
                quantity: 10,
                place: STATION,
                price: None,
                state: Some("Hangar".to_owned()),
            }]
        );

        data.orders = Some(held(vec![order(7001, true, 57_500, 10)], 1_100));
        assert_eq!(
            record_fetched(&mut store, &data, Kind::Orders).expect("orders"),
            1
        );
        assert_eq!(
            store.changes(CHARACTER, ChangeKind::Order).expect("orders"),
            vec![ChangeRow {
                kind: ChangeKind::Order,
                entity_id: 7001,
                at: 1_100,
                event: Event::Appeared,
                type_id: 34,
                quantity: 10,
                place: STATION,
                price: Some(Money::from_ten_thousandths(57_500)),
                state: Some("buy".to_owned()),
            }]
        );
        assert!(
            store
                .changes(CHARACTER, ChangeKind::Job)
                .expect("jobs")
                .is_empty()
        );
    }

    #[test]
    fn a_job_records_its_product_or_blueprint_lower_case_status_and_cost() {
        let (_dir, mut store) = open_temp();
        let mut data = assets_data();
        data.jobs = Some(held(
            vec![
                job(8001, Some(36), 10, JobStatus::Ready, Some(153_770_000)),
                job(8002, None, 5, JobStatus::Active, None),
            ],
            900,
        ));
        assert_eq!(
            record_fetched(&mut store, &data, Kind::Jobs).expect("jobs"),
            2
        );
        let changes = store.changes(CHARACTER, ChangeKind::Job).expect("jobs");
        assert_eq!(
            changes.first(),
            Some(&ChangeRow {
                kind: ChangeKind::Job,
                entity_id: 8001,
                at: 900,
                event: Event::Appeared,
                type_id: 36,
                quantity: 10,
                place: STATION,
                price: Some(Money::from_ten_thousandths(153_770_000)),
                state: Some("ready".to_owned()),
            })
        );
        assert_eq!(
            changes.last(),
            Some(&ChangeRow {
                kind: ChangeKind::Job,
                entity_id: 8002,
                at: 900,
                event: Event::Appeared,
                type_id: 35,
                quantity: 5,
                place: STATION,
                price: None,
                state: Some("active".to_owned()),
            })
        );
    }

    /// An item inside a container or a ship has that item's id as its place.
    #[test]
    fn a_wait_while_naming_counts_no_failed_names() {
        let mut eve = FakeEve::new(assets_fetched);
        eve.naming = Some(EsiError::ErrorLimited { reset_seconds: 30 });
        let (names, naming) = name_structures(
            &mut eve,
            &[FIRST_STRUCTURE_ID],
            StructureNames::new(),
            1_000,
        );
        assert!(names.is_some());
        assert!(naming.is_none());
    }

    #[test]
    fn a_naming_call_that_failed_whole_counts_no_places() {
        let mut eve = FakeEve::new(assets_fetched);
        eve.naming = Some(EsiError::Network("offline".to_owned()));
        let (_, naming) = name_structures(
            &mut eve,
            &[FIRST_STRUCTURE_ID],
            StructureNames::new(),
            1_000,
        );
        assert_eq!(
            naming.and_then(|naming| naming.message).as_deref(),
            Some("Could not get structure names from EVE. The last names are kept.")
        );
    }

    #[test]
    fn own_containers_and_ships_are_not_asked_as_structures() {
        const CONTAINER: i64 = FIRST_STRUCTURE_ID + 500;
        const SHIP: i64 = FIRST_STRUCTURE_ID + 501;
        const FORT: i64 = FIRST_STRUCTURE_ID + 7;
        let dir = TempDir::new().expect("a temp folder");
        let fake = FakeEve::new(|data| {
            let assets = vec![
                asset(CONTAINER, 34, 1, FORT, Some("Hangar"), true),
                asset(900, 34, 10, CONTAINER, None, false),
                asset(901, 34, 10, SHIP, None, false),
            ];
            let mut held = assets_data().assets;
            if let Some(held) = &mut held {
                held.data.assets.assets = assets;
                // The ship is in the other character's list.
                if data.character_id != CHARACTER {
                    held.data.assets.assets =
                        vec![asset(SHIP, 34, 1, STATION, Some("Hangar"), true)];
                }
            }
            data.assets = held;
            vec![(Kind::Assets, Ok(Refreshed::Fetched))]
        });
        let asked = Arc::clone(&fake.asked);
        let eve: Mutex<Box<dyn EveAccess>> = Mutex::new(Box::new(fake));
        let second = Target {
            id: CHARACTER + 1,
            name: "Alt".to_owned(),
            data: CharacterData::new(CHARACTER + 1),
        };
        run(
            Logins {
                eve: &eve,
                wanted: &AtomicBool::default(),
            },
            vec![target(), second],
            StructureNames::new(),
            BTreeSet::new(),
            dir.path(),
            1_000,
            false,
            &|_| {},
        );
        assert_eq!(
            *asked.lock().unwrap_or_else(PoisonError::into_inner),
            [FORT]
        );
    }

    #[test]
    fn fetched_contracts_are_kept_and_name_their_structures() {
        let (_dir, mut store) = open_temp();
        let mut data = CharacterData::new(CHARACTER);
        assert_eq!(
            record_fetched(&mut store, &data, Kind::Contracts).expect("nothing"),
            0
        );
        let contract = Contract {
            contract_id: 7,
            kind: ContractKind::Courier,
            status: ContractStatus::Outstanding,
            availability: Availability::Public,
            issuer_id: 90_000_001,
            issuer_corporation_id: 98_000_001,
            assignee_id: 0,
            acceptor_id: 0,
            for_corporation: false,
            title: None,
            price: None,
            reward: Some(Money::from_ten_thousandths(50_000)),
            collateral: None,
            buyout: None,
            volume: None,
            days_to_complete: Some(3),
            start_location_id: Some(STATION),
            end_location_id: Some(FIRST_STRUCTURE_ID + 5),
            issued: 800,
            expires: 90_000,
            accepted: None,
            completed: None,
            last_open: None,
            items: ContractItems::NotGiven,
            bids: Vec::new(),
            bids_final: false,
        };
        data.contracts = Some(held(vec![contract.clone()], 1_000));
        assert_eq!(
            record_fetched(&mut store, &data, Kind::Contracts).expect("kept"),
            1
        );
        let kept = store.contracts(CHARACTER).expect("contracts");
        assert_eq!(kept.len(), 1);
        assert_eq!((&kept[0].contract, kept[0].first_seen), (&contract, 1_000));
        assert_eq!(structure_ids(&data), [FIRST_STRUCTURE_ID + 5]);
    }

    #[test]
    fn a_missing_kind_and_the_wallet_record_nothing() {
        let (_dir, mut store) = open_temp();
        let mut data = CharacterData::new(CHARACTER);
        for kind in [Kind::Assets, Kind::Orders, Kind::Jobs, Kind::Wallet] {
            assert_eq!(record_fetched(&mut store, &data, kind).expect("nothing"), 0);
        }
        data.wallet = Some(held(Money::from_ten_thousandths(5), 1_000));
        assert_eq!(
            record_fetched(&mut store, &data, Kind::Wallet).expect("wallet"),
            0
        );
        for kind in [ChangeKind::Asset, ChangeKind::Order, ChangeKind::Job] {
            assert!(store.changes(CHARACTER, kind).expect("changes").is_empty());
        }
    }

    type Results = Vec<(Kind, Result<Refreshed, EsiError>)>;
    type History = Result<(Vec<JournalEntry>, Vec<WalletTransaction>), EsiError>;
    type SkillsRead =
        Box<dyn Fn(u64) -> Result<(CharacterSkills, Vec<NpcStanding>), EsiError> + Send>;

    struct FakeEve {
        asked: Arc<Mutex<Vec<i64>>>,
        /// When set, naming fails whole with this.
        naming: Option<EsiError>,
        script: fn(&mut CharacterData) -> Results,
        history: Option<History>,
        history_calls: Arc<AtomicUsize>,
        skills: Option<SkillsRead>,
        skills_calls: Arc<Mutex<Vec<u64>>>,
    }

    impl FakeEve {
        fn new(script: fn(&mut CharacterData) -> Results) -> Self {
            Self {
                asked: Arc::default(),
                naming: None,
                script,
                history: None,
                history_calls: Arc::new(AtomicUsize::new(0)),
                skills: None,
                skills_calls: Arc::new(Mutex::new(Vec::new())),
            }
        }

        fn with_history(mut self, history: History) -> Self {
            self.history = Some(history);
            self
        }

        fn with_skills(
            mut self,
            read: impl Fn(u64) -> Result<(CharacterSkills, Vec<NpcStanding>), EsiError> + Send + 'static,
        ) -> Self {
            self.skills = Some(Box::new(read));
            self
        }
    }

    impl EveAccess for FakeEve {
        fn characters(&self) -> Vec<Character> {
            Vec::new()
        }

        #[expect(
            clippy::unreachable,
            reason = "the test must stop if a refresh ever logs in"
        )]
        fn begin_login(&mut self) -> Result<PendingLogin, String> {
            unreachable!("a refresh does not log in")
        }

        #[expect(
            clippy::unreachable,
            reason = "the test must stop if a refresh ever logs in"
        )]
        fn finish_login(&mut self, _code: &str) -> Result<Character, EsiError> {
            unreachable!("a refresh does not log in")
        }

        fn refresh_all(&mut self, data: &mut CharacterData, _now: i64) -> Results {
            (self.script)(data)
        }

        fn read_skills_and_standings(
            &mut self,
            character_id: u64,
            _now: i64,
        ) -> Result<(CharacterSkills, Vec<NpcStanding>), EsiError> {
            self.skills_calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(character_id);
            match &self.skills {
                Some(read) => read(character_id),
                None => Ok((
                    CharacterSkills {
                        levels: BTreeMap::new(),
                        total_sp: 0,
                    },
                    Vec::new(),
                )),
            }
        }

        fn read_wallet_history(
            &mut self,
            _character_id: u64,
            _now: i64,
        ) -> Result<(Vec<JournalEntry>, Vec<WalletTransaction>), EsiError> {
            self.history_calls.fetch_add(1, Ordering::SeqCst);
            self.history.take().unwrap_or(Ok((Vec::new(), Vec::new())))
        }

        fn name_structures(
            &mut self,
            _names: &mut StructureNames,
            ids: &[i64],
            _now: i64,
        ) -> Result<NamingReport, EsiError> {
            self.asked
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend(ids);
            if let Some(error) = self.naming.take() {
                return Err(error);
            }
            Ok(NamingReport {
                asked: 0,
                failed: Vec::new(),
            })
        }

        fn save_character(&mut self, _data: &CharacterData) -> Result<(), EsiError> {
            Ok(())
        }

        fn remove(&mut self, _character_id: u64) -> Result<(), EsiError> {
            Ok(())
        }

        fn keychain_warning(&self) -> Option<String> {
            None
        }

        fn jeve_folder(&self) -> Option<std::path::PathBuf> {
            None
        }
    }

    fn assets_fetched(data: &mut CharacterData) -> Results {
        data.assets = assets_data().assets;
        vec![(Kind::Assets, Ok(Refreshed::Fetched))]
    }

    fn wallet_fetched(data: &mut CharacterData) -> Results {
        data.wallet = Some(held(Money::from_ten_thousandths(5_000), 1_000));
        vec![(Kind::Wallet, Ok(Refreshed::Fetched))]
    }

    fn wallet_not_yet(_data: &mut CharacterData) -> Results {
        vec![(Kind::Wallet, Ok(Refreshed::NotYet { until: 2_000 }))]
    }

    fn assets_and_wallet_fetched(data: &mut CharacterData) -> Results {
        data.assets = assets_data().assets;
        data.wallet = Some(held(Money::from_ten_thousandths(5_000), 1_000));
        vec![
            (Kind::Assets, Ok(Refreshed::Fetched)),
            (Kind::Wallet, Ok(Refreshed::Fetched)),
        ]
    }

    fn journal_pair(id: i64) -> (JournalEntry, JournalRow) {
        let entry = JournalEntry {
            id,
            at: 1_793_200_000,
            ref_type: "player_trading".to_owned(),
            ref_id: Some(9_000_000_000),
            first_party_id: Some(1_000_000),
            second_party_id: Some(1_000_001),
            amount: Some(Money::from_ten_thousandths(-12_345_678_900)),
            balance: Some(Money::from_ten_thousandths(123_456_789_000)),
            reason: Some("fees".to_owned()),
            tax: Some(Money::from_ten_thousandths(12_500)),
            tax_receiver_id: Some(1_000_002),
            context_id: Some(STATION),
            context_id_type: Some("station_id".to_owned()),
            description: "sold".to_owned(),
        };
        let row = JournalRow {
            id,
            at: 1_793_200_000,
            ref_type: "player_trading".to_owned(),
            ref_id: Some(9_000_000_000),
            first_party_id: Some(1_000_000),
            second_party_id: Some(1_000_001),
            amount: Some(Money::from_ten_thousandths(-12_345_678_900)),
            balance: Some(Money::from_ten_thousandths(123_456_789_000)),
            reason: Some("fees".to_owned()),
            tax: Some(Money::from_ten_thousandths(12_500)),
            tax_receiver_id: Some(1_000_002),
            context_id: Some(STATION),
            context_id_type: Some("station_id".to_owned()),
            description: "sold".to_owned(),
        };
        (entry, row)
    }

    fn transaction_pair(id: i64) -> (WalletTransaction, TransactionRow) {
        let transaction = WalletTransaction {
            transaction_id: id,
            at: 1_793_100_000,
            client_id: 1_000_001,
            is_buy: true,
            is_personal: false,
            journal_ref_id: 9_000_000_002,
            location_id: STATION,
            quantity: 10,
            type_id: 34,
            unit_price: Money::from_ten_thousandths(57_500),
        };
        let row = TransactionRow {
            transaction_id: id,
            at: 1_793_100_000,
            client_id: 1_000_001,
            is_buy: true,
            is_personal: false,
            journal_ref_id: 9_000_000_002,
            location_id: STATION,
            quantity: 10,
            type_id: 34,
            unit_price: Money::from_ten_thousandths(57_500),
        };
        (transaction, row)
    }

    fn target() -> Target {
        Target {
            id: CHARACTER,
            name: "Main".to_owned(),
            data: CharacterData::new(CHARACTER),
        }
    }

    #[test]
    fn a_fetched_wallet_keeps_its_journal_and_transactions() {
        let (_dir, store) = open_temp();
        let (first, first_row) = journal_pair(9_000_000_001);
        let (second, second_row) = journal_pair(9_000_000_002);
        let (trade, trade_row) = transaction_pair(7_000_000_001);
        let mut eve =
            FakeEve::new(wallet_fetched).with_history(Ok((vec![first, second], vec![trade])));
        let mut slot = Some(store);
        refresh_one(&mut eve, target(), 1_000, &mut slot);
        let mut store = slot.expect("the store stayed open");
        let kept = store
            .journal(CHARACTER)
            .expect("read the journal")
            .expect("a journal was saved");
        assert_eq!(kept.fetched_at, 1_000);
        assert_eq!(kept.rows, vec![first_row, second_row]);
        let trades = store
            .transactions(CHARACTER)
            .expect("read the transactions")
            .expect("transactions were saved");
        assert_eq!(trades.fetched_at, 1_000);
        assert_eq!(trades.rows, vec![trade_row]);
    }

    #[test]
    fn a_second_wallet_refresh_adds_only_new_journal_ids() {
        let (_dir, store) = open_temp();
        let mut slot = Some(store);
        let (first, _) = journal_pair(9_000_000_001);
        let (second, _) = journal_pair(9_000_000_002);
        let mut first_eve =
            FakeEve::new(wallet_fetched).with_history(Ok((vec![first, second], Vec::new())));
        refresh_one(&mut first_eve, target(), 1_000, &mut slot);
        let (first_again, _) = journal_pair(9_000_000_001);
        let (second_again, _) = journal_pair(9_000_000_002);
        let (new, new_row) = journal_pair(9_000_000_003);
        let mut second_eve = FakeEve::new(wallet_fetched)
            .with_history(Ok((vec![first_again, second_again, new], Vec::new())));
        refresh_one(&mut second_eve, target(), 2_000, &mut slot);
        let mut store = slot.expect("the store stayed open");
        let kept = store
            .journal(CHARACTER)
            .expect("read the journal")
            .expect("a journal was saved");
        assert_eq!(kept.fetched_at, 2_000);
        assert_eq!(kept.rows.len(), 3);
        assert_eq!(kept.rows.last(), Some(&new_row));
    }

    #[test]
    fn a_wallet_not_yet_due_asks_for_no_history() {
        let (_dir, store) = open_temp();
        let (entry, _) = journal_pair(9_000_000_001);
        let mut eve = FakeEve::new(wallet_not_yet).with_history(Ok((vec![entry], Vec::new())));
        let calls = Arc::clone(&eve.history_calls);
        let mut slot = Some(store);
        refresh_one(&mut eve, target(), 1_000, &mut slot);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "a wallet not yet due fetched history"
        );
        let mut store = slot.expect("the store stayed open");
        assert!(
            store
                .journal(CHARACTER)
                .expect("read the journal")
                .is_none()
        );
    }

    #[test]
    fn a_wallet_history_that_fails_is_one_notice_and_other_kinds_are_recorded() {
        let (_dir, store) = open_temp();
        let mut eve =
            FakeEve::new(assets_and_wallet_fetched).with_history(Err(EsiError::LoginExpired));
        let mut slot = Some(store);
        let (outcome, _) = refresh_one(&mut eve, target(), 1_000, &mut slot);
        let history_notices = outcome
            .notices
            .iter()
            .filter(|notice| {
                notice
                    .text
                    .starts_with("Could not save the wallet history of ")
            })
            .count();
        assert_eq!(history_notices, 1);
        let mut store = slot.expect("the store stayed open");
        assert_eq!(
            store
                .changes(CHARACTER, ChangeKind::Asset)
                .expect("read the changes")
                .len(),
            1
        );
        assert!(
            store
                .journal(CHARACTER)
                .expect("read the journal")
                .is_none()
        );
    }

    /// EVE's wait is no failed read: one line for every character, and each is read again at the
    /// next refresh.
    #[test]
    fn a_wait_during_the_skills_read_is_said_once_and_uses_up_no_try() {
        let dir = TempDir::new().expect("a temp folder");
        let eve: Mutex<Box<dyn EveAccess>> =
            Mutex::new(Box::new(FakeEve::new(assets_fetched).with_skills(|_| {
                Err(EsiError::ErrorLimited { reset_seconds: 30 })
            })));
        let second = Target {
            id: CHARACTER + 1,
            name: "Alt".to_owned(),
            data: CharacterData::new(CHARACTER + 1),
        };
        let seen = RefCell::new(Vec::new());
        run(
            Logins {
                eve: &eve,
                wanted: &AtomicBool::default(),
            },
            vec![target(), second],
            StructureNames::new(),
            BTreeSet::new(),
            dir.path(),
            1_000,
            false,
            &|msg| seen.borrow_mut().push(msg),
        );
        let mut said = Vec::new();
        for msg in seen.into_inner() {
            if let Msg::Refreshed(outcome) = &msg {
                said.extend(outcome.notices.iter().cloned());
            }
            if let Msg::RefreshDone(done) = &msg {
                said.extend(done.wait.as_ref().map(Wait::notice));
            }
        }
        assert_eq!(
            said,
            [Notice::error(
                "Could not refresh 2 characters: EVE asks to wait 30 s."
            )]
        );
        let mut store = Store::open(&dir.path().join(crate::USER_DB), 1_000)
            .expect("the store opens")
            .store;
        for id in [CHARACTER, CHARACTER + 1] {
            assert!(store.skills_standings_due(id, 1_000).expect("due"), "{id}");
        }
    }

    #[test]
    fn a_login_cancelled_by_the_time_it_gets_the_logins_makes_no_call() {
        let eve: Mutex<Box<dyn EveAccess>> =
            Mutex::new(Box::new(FakeEve::new(assets_and_wallet_fetched)));
        let mut called = false;
        let done = call_for_login(
            &eve,
            &AtomicBool::new(false),
            &AtomicBool::new(true),
            Step::Finish,
            &|_| {},
            |_| called = true,
        );
        assert!(done.is_none() && !called);
    }

    #[test]
    fn run_opens_the_user_database_once_and_records_each_refresh() {
        let dir = TempDir::new().expect("a temp folder");
        let eve: Mutex<Box<dyn EveAccess>> = Mutex::new(Box::new(FakeEve::new(assets_fetched)));
        let seen = RefCell::new(Vec::new());
        run(
            Logins {
                eve: &eve,
                wanted: &AtomicBool::default(),
            },
            vec![target()],
            StructureNames::new(),
            BTreeSet::new(),
            dir.path(),
            1_000,
            false,
            &|msg| seen.borrow_mut().push(msg),
        );
        let mut store = Store::open(&dir.path().join(crate::USER_DB), 1_000)
            .expect("the store opens")
            .store;
        let changes = store
            .changes(CHARACTER, ChangeKind::Asset)
            .expect("changes");
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].event, Event::Appeared);
        assert_eq!(changes[0].at, 1_000);
        assert!(
            seen.borrow()
                .iter()
                .any(|msg| matches!(msg, Msg::Refreshed(_)))
        );
    }

    #[test]
    fn a_refresh_outcome_takes_the_listed_login_or_none_when_unlisted() {
        let (_dir, store) = open_temp();
        let mut slot = Some(store);
        let mut eve = FakeEve::new(assets_fetched);
        let (outcome, _) = refresh_one(&mut eve, target(), 1_000, &mut slot);
        assert_eq!(outcome.login, None);
    }

    #[test]
    fn a_refresh_outcome_is_expired_when_a_kind_answered_login_expired() {
        fn login_expired(_data: &mut CharacterData) -> Results {
            vec![(Kind::Assets, Err(EsiError::LoginExpired))]
        }
        let (_dir, store) = open_temp();
        let mut slot = Some(store);
        let mut eve = FakeEve::new(login_expired);
        let (outcome, _) = refresh_one(&mut eve, target(), 1_000, &mut slot);
        assert_eq!(outcome.login, Some(Login::Expired));
    }

    #[test]
    fn a_database_that_does_not_open_sends_one_notice() {
        let dir = TempDir::new().expect("a temp folder");
        std::fs::create_dir(dir.path().join(crate::USER_DB))
            .expect("a folder in place of the database");
        let eve: Mutex<Box<dyn EveAccess>> = Mutex::new(Box::new(FakeEve::new(assets_fetched)));
        let seen = RefCell::new(Vec::new());
        run(
            Logins {
                eve: &eve,
                wanted: &AtomicBool::default(),
            },
            vec![target()],
            StructureNames::new(),
            BTreeSet::new(),
            dir.path(),
            1_000,
            false,
            &|msg| seen.borrow_mut().push(msg),
        );
        let notices = seen
            .borrow()
            .iter()
            .filter(|msg| matches!(msg, Msg::Notice(_)))
            .count();
        assert_eq!(notices, 1);
    }

    #[test]
    fn a_kind_without_permission_gives_no_notice_and_counts_in_neither_tally() {
        fn refused(_data: &mut CharacterData) -> Results {
            vec![
                (
                    Kind::Assets,
                    Err(EsiError::NoPermission {
                        permission: "Assets",
                    }),
                ),
                (
                    Kind::Orders,
                    Err(EsiError::NoPermission {
                        permission: "Market orders",
                    }),
                ),
            ]
        }
        let (_dir, store) = open_temp();
        let mut slot = Some(store);
        let mut eve = FakeEve::new(refused);
        let (outcome, tally) = refresh_one(&mut eve, target(), 1_000, &mut slot);
        assert!(outcome.notices.is_empty());
        assert_eq!(tally.asked, 0);
        assert_eq!(tally.not_yet, 0);
        assert_eq!(tally.soonest, None);
    }

    #[test]
    fn two_permitted_kinds_not_due_still_say_nothing_to_refresh_yet() {
        fn two_permitted(_data: &mut CharacterData) -> Results {
            vec![
                (
                    Kind::Assets,
                    Err(EsiError::NoPermission {
                        permission: "Assets",
                    }),
                ),
                (Kind::Orders, Ok(Refreshed::NotYet { until: 1_120 })),
                (Kind::Jobs, Ok(Refreshed::NotYet { until: 1_180 })),
                (
                    Kind::Wallet,
                    Err(EsiError::NoPermission {
                        permission: "Wallet",
                    }),
                ),
            ]
        }
        let (_dir, store) = open_temp();
        let mut slot = Some(store);
        let mut eve = FakeEve::new(two_permitted);
        let (outcome, tally) = refresh_one(&mut eve, target(), 1_000, &mut slot);
        assert!(outcome.notices.is_empty());
        assert_eq!(tally.asked, 2);
        assert_eq!(tally.not_yet, 2);
        assert_eq!(tally.soonest, Some(1_120));

        let dir = TempDir::new().expect("a temp folder");
        let eve: Mutex<Box<dyn EveAccess>> = Mutex::new(Box::new(FakeEve::new(two_permitted)));
        let seen = RefCell::new(Vec::new());
        run(
            Logins {
                eve: &eve,
                wanted: &AtomicBool::default(),
            },
            vec![target()],
            StructureNames::new(),
            BTreeSet::new(),
            dir.path(),
            1_000,
            false,
            &|msg| seen.borrow_mut().push(msg),
        );
        let done = seen.borrow().iter().find_map(|msg| {
            if let Msg::RefreshDone(done) = msg {
                Some(done.nothing.clone())
            } else {
                None
            }
        });
        let notice = done.expect("the refresh finishes").expect("a notice");
        assert!(
            notice
                .text
                .starts_with("Nothing to refresh yet: EVE allows it again in ")
        );
    }

    #[test]
    fn no_permitted_kind_at_all_says_nothing_to_refresh() {
        fn all_refused(_data: &mut CharacterData) -> Results {
            vec![
                (
                    Kind::Assets,
                    Err(EsiError::NoPermission {
                        permission: "Assets",
                    }),
                ),
                (
                    Kind::Orders,
                    Err(EsiError::NoPermission {
                        permission: "Market orders",
                    }),
                ),
                (
                    Kind::Jobs,
                    Err(EsiError::NoPermission { permission: "Jobs" }),
                ),
                (
                    Kind::Wallet,
                    Err(EsiError::NoPermission {
                        permission: "Wallet",
                    }),
                ),
            ]
        }
        let dir = TempDir::new().expect("a temp folder");
        let eve: Mutex<Box<dyn EveAccess>> = Mutex::new(Box::new(FakeEve::new(all_refused)));
        let seen = RefCell::new(Vec::new());
        run(
            Logins {
                eve: &eve,
                wanted: &AtomicBool::default(),
            },
            vec![target()],
            StructureNames::new(),
            BTreeSet::new(),
            dir.path(),
            1_000,
            false,
            &|msg| seen.borrow_mut().push(msg),
        );
        let done = seen.borrow().iter().find_map(|msg| {
            if let Msg::RefreshDone(done) = msg {
                Some(done.nothing.clone())
            } else {
                None
            }
        });
        assert!(matches!(done, Some(None)));
    }

    /// A target that holds all four kinds, read at 500.
    fn full_target() -> Target {
        Target {
            id: CHARACTER,
            name: "Main".to_owned(),
            data: CharacterData {
                character_id: CHARACTER,
                assets: Some(held(
                    OwnedAssets {
                        assets: CharacterAssets {
                            character_id: 90_000_001,
                            updated: Some(500),
                            assets: Vec::new(),
                        },
                        names: BTreeMap::new(),
                    },
                    500,
                )),
                orders: Some(held(Vec::new(), 500)),
                jobs: Some(held(Vec::new(), 500)),
                wallet: Some(held(Money::ZERO, 500)),
                contracts: None,
            },
        }
    }

    /// Which of assets, orders, jobs and wallet are held.
    fn kinds_held(data: &CharacterData) -> [bool; 4] {
        [
            data.assets.is_some(),
            data.orders.is_some(),
            data.jobs.is_some(),
            data.wallet.is_some(),
        ]
    }

    #[test]
    fn only_the_kind_without_permission_is_forgotten() {
        fn refuse(kind: Kind) -> Results {
            vec![(
                kind,
                Err(EsiError::NoPermission {
                    permission: "the kind",
                }),
            )]
        }
        type Case = (fn(&mut CharacterData) -> Results, [bool; 4]);
        let cases: [Case; 4] = [
            (|_| refuse(Kind::Assets), [false, true, true, true]),
            (|_| refuse(Kind::Orders), [true, false, true, true]),
            (|_| refuse(Kind::Jobs), [true, true, false, true]),
            (|_| refuse(Kind::Wallet), [true, true, true, false]),
        ];
        let mut contracts = full_target();
        contracts.data.contracts = Some(held(Vec::new(), 900));
        let (outcome, _) = refresh_one(
            &mut FakeEve::new(|_| refuse(Kind::Contracts)),
            contracts,
            1_000,
            &mut None,
        );
        assert_eq!(outcome.data.expect("the changed data").contracts, None);
        for (script, expected) in cases {
            let mut eve = FakeEve::new(script);
            let (outcome, _) = refresh_one(&mut eve, full_target(), 1_000, &mut None);
            let data = outcome.data.expect("the changed data");
            assert_eq!(kinds_held(&data), expected);
        }
    }

    #[test]
    fn a_failed_refresh_never_makes_data_disappear() {
        fn all(error: fn() -> EsiError) -> Results {
            Kind::ALL
                .into_iter()
                .map(|kind| (kind, Err(error())))
                .collect()
        }
        let scripts: [fn(&mut CharacterData) -> Results; 5] = [
            |_| all(|| EsiError::Network("offline".to_owned())),
            |_| {
                all(|| EsiError::Forbidden {
                    route: "/wallet".to_owned(),
                })
            },
            |_| all(|| EsiError::LoginExpired),
            |_| all(|| EsiError::Keychain("locked".to_owned())),
            |_| all(|| EsiError::ErrorLimited { reset_seconds: 30 }),
        ];
        for script in scripts {
            let mut eve = FakeEve::new(script);
            let (outcome, _) = refresh_one(&mut eve, full_target(), 1_000, &mut None);
            assert!(
                outcome.data.is_none(),
                "nothing changed, so the page keeps what it holds"
            );
        }
    }

    const OTHER: u64 = 90_000_002;

    fn other_target() -> Target {
        Target {
            id: OTHER,
            name: "Alt".to_owned(),
            data: CharacterData::new(OTHER),
        }
    }

    fn skills(levels: &[(u32, u8)]) -> CharacterSkills {
        CharacterSkills {
            levels: levels.iter().copied().collect(),
            total_sp: 21_000_000,
        }
    }

    fn npc_standing(from: StandingFrom, from_id: u32, hundredths: i16) -> NpcStanding {
        NpcStanding {
            from_id,
            from,
            hundredths,
        }
    }

    fn seed_values(store: &mut Store, id: u64, name: &str, now: i64) {
        store
            .save_character_skills(id, name, &BTreeMap::from([(16_622, 4)]), now)
            .expect("old skills");
        store
            .save_character_standings(
                id,
                name,
                &[CharacterStanding {
                    from: StandingKind::Faction,
                    from_id: 500_001,
                    standing: Standing::from_hundredths(523).expect("standing"),
                }],
                now,
            )
            .expect("old standings");
    }

    #[test]
    fn a_due_read_saves_each_characters_skills_and_standings_separately() {
        let (_dir, store) = open_temp();
        let mut eve = FakeEve::new(|_| Vec::new()).with_skills(|id| match id {
            CHARACTER => Ok((
                skills(&[(16_622, 5), (3_446, 4)]),
                vec![npc_standing(StandingFrom::Faction, 500_001, 523)],
            )),
            OTHER => Ok((
                skills(&[(16_622, 2)]),
                vec![npc_standing(StandingFrom::NpcCorp, 1_000_035, -126)],
            )),
            other => Err(EsiError::UnknownCharacter(other)),
        });
        let calls = Arc::clone(&eve.skills_calls);
        let mut slot = Some(store);
        let (first, _) = refresh_one(&mut eve, target(), 2_000, &mut slot);
        let (second, _) = refresh_one(&mut eve, other_target(), 2_000, &mut slot);
        assert!(first.notices.is_empty());
        assert!(second.notices.is_empty());
        assert_eq!(*calls.lock().expect("calls"), vec![CHARACTER, OTHER]);

        let mut store = slot.expect("the store stayed open");
        assert_eq!(
            store.character_skills(CHARACTER).expect("character skills"),
            BTreeMap::from([(16_622, 5), (3_446, 4)])
        );
        assert_eq!(
            store
                .character_standings(CHARACTER)
                .expect("character standings"),
            vec![CharacterStanding {
                from: StandingKind::Faction,
                from_id: 500_001,
                standing: Standing::from_hundredths(523).expect("standing"),
            }]
        );
        assert_eq!(
            store.character_skills(OTHER).expect("other skills"),
            BTreeMap::from([(16_622, 2)])
        );
        assert_eq!(
            store.character_standings(OTHER).expect("other standings"),
            vec![CharacterStanding {
                from: StandingKind::NpcCorp,
                from_id: 1_000_035,
                standing: Standing::from_hundredths(-126).expect("standing"),
            }]
        );
        let read = store
            .character_read(CHARACTER)
            .expect("read")
            .expect("record");
        assert_eq!(read.name, "Main");
        assert_eq!(
            (read.skills_at, read.standings_at),
            (Some(2_000), Some(2_000))
        );
        let other = store.character_read(OTHER).expect("read").expect("record");
        assert_eq!(other.name, "Alt");
        assert_eq!(
            (other.skills_at, other.standings_at),
            (Some(2_000), Some(2_000))
        );

        let mut slot = Some(store);
        let (again, _) = refresh_one(&mut eve, target(), 2_000, &mut slot);
        assert!(again.notices.is_empty());
        assert_eq!(
            calls.lock().expect("calls").len(),
            2,
            "the same run must not read the character again"
        );
    }

    #[test]
    fn a_read_within_a_day_is_skipped() {
        let (_dir, mut store) = open_temp();
        seed_values(&mut store, CHARACTER, "Main", 1_000);
        let eve = FakeEve::new(|_| Vec::new());
        let calls = Arc::clone(&eve.skills_calls);
        let mut eve = eve;
        let mut slot = Some(store);
        let (outcome, _) = refresh_one(&mut eve, target(), 1_000 + 86_399, &mut slot);
        assert!(outcome.notices.is_empty());
        assert!(calls.lock().expect("calls").is_empty());
        let mut store = slot.expect("store");
        assert_eq!(
            store.character_skills(CHARACTER).expect("skills"),
            BTreeMap::from([(16_622, 4)])
        );
        let read = store
            .character_read(CHARACTER)
            .expect("read")
            .expect("record");
        assert_eq!(read.skills_at, Some(1_000));
    }

    #[test]
    fn a_refused_read_keeps_the_last_values_and_shows_the_refusal_notice() {
        let errors: [fn() -> EsiError; 4] = [
            || EsiError::Server(403),
            || EsiError::Denied("missing permission".to_owned()),
            || EsiError::NoPermission {
                permission: "Skills",
            },
            || EsiError::Forbidden {
                route: "/characters/90_000_001/skills".to_owned(),
            },
        ];
        for error in errors {
            let (_dir, mut store) = open_temp();
            seed_values(&mut store, CHARACTER, "Main", 1_000);
            let mut eve = FakeEve::new(|_| Vec::new()).with_skills(move |_| Err(error()));
            let mut slot = Some(store);
            let (outcome, _) = refresh_one(&mut eve, target(), 1_000 + 86_400, &mut slot);
            assert!(
                outcome.notices.iter().any(|notice| {
                    notice.text
                        == "Could not read Main: EVE refused. Log in again and allow skills and standings."
                }),
                "{:?}",
                outcome.notices
            );
            let mut store = slot.expect("store");
            assert_eq!(
                store.character_skills(CHARACTER).expect("skills"),
                BTreeMap::from([(16_622, 4)])
            );
            assert_eq!(
                store.character_standings(CHARACTER).expect("standings"),
                vec![CharacterStanding {
                    from: StandingKind::Faction,
                    from_id: 500_001,
                    standing: Standing::from_hundredths(523).expect("standing"),
                }]
            );
            let read = store
                .character_read(CHARACTER)
                .expect("read")
                .expect("record");
            assert_eq!(
                (read.skills_at, read.standings_at),
                (Some(1_000), Some(1_000))
            );
        }
    }

    #[test]
    fn a_refused_read_is_tried_once_a_day_and_keeps_one_quiet_notice() {
        let (_dir, mut store) = open_temp();
        seed_values(&mut store, CHARACTER, "Main", 1_000);
        let mut eve = FakeEve::new(|_| Vec::new()).with_skills(|_| {
            Err(EsiError::NoPermission {
                permission: "Standings",
            })
        });
        let calls = Arc::clone(&eve.skills_calls);
        let mut slot = Some(store);
        let first_at = 1_000 + 86_400;
        let (first, _) = refresh_one(&mut eve, target(), first_at, &mut slot);
        assert_eq!(first.notices.len(), 1);
        assert_eq!(first.notices[0].level, Level::Notice);
        assert_eq!(
            first.notices[0].text,
            "Could not read Main: EVE refused. Log in again and allow skills and standings."
        );
        assert_eq!(*calls.lock().expect("calls"), vec![CHARACTER]);

        let (same_day, _) = refresh_one(&mut eve, target(), first_at + 3_600, &mut slot);
        assert!(same_day.notices.is_empty());
        assert_eq!(calls.lock().expect("calls").len(), 1);

        let mut store = slot.expect("store");
        let read = store
            .character_read(CHARACTER)
            .expect("read")
            .expect("record");
        assert_eq!(read.attempt_at, Some(first_at));
        assert_eq!(read.skills_at, Some(1_000));
        assert_eq!(
            store.character_skills(CHARACTER).expect("skills"),
            BTreeMap::from([(16_622, 4)])
        );
        let mut slot = Some(store);

        let next_at = first_at + 86_400;
        let (next_day, _) = refresh_one(&mut eve, target(), next_at, &mut slot);
        assert_eq!(next_day.notices.len(), 1);
        assert_eq!(calls.lock().expect("calls").len(), 2);
        let mut store = slot.expect("store");
        assert_eq!(
            store
                .character_read(CHARACTER)
                .expect("read")
                .expect("record")
                .attempt_at,
            Some(next_at)
        );
    }

    #[test]
    fn an_expired_login_records_the_attempt_without_a_second_skills_notice() {
        fn login_expired(_data: &mut CharacterData) -> Results {
            vec![(Kind::Assets, Err(EsiError::LoginExpired))]
        }
        let (_dir, mut store) = open_temp();
        seed_values(&mut store, CHARACTER, "Main", 1_000);
        let mut eve = FakeEve::new(login_expired).with_skills(|_| Err(EsiError::LoginExpired));
        let calls = Arc::clone(&eve.skills_calls);
        let mut slot = Some(store);
        let now = 1_000 + 86_400;
        let (outcome, _) = refresh_one(&mut eve, target(), now, &mut slot);
        let texts: Vec<&str> = outcome
            .notices
            .iter()
            .map(|notice| notice.text.as_str())
            .collect();
        assert_eq!(
            texts,
            vec!["Could not refresh Main: login expired, log in again."]
        );
        assert!(
            calls.lock().expect("calls").is_empty(),
            "an expired login must not try the skills read"
        );
        let mut store = slot.expect("store");
        let read = store
            .character_read(CHARACTER)
            .expect("read")
            .expect("record");
        assert_eq!(read.attempt_at, Some(now));
        assert_eq!(read.skills_at, Some(1_000));
    }

    #[test]
    fn a_refused_read_keeps_other_kinds_and_other_characters_reads() {
        let (_dir, mut store) = open_temp();
        seed_values(&mut store, CHARACTER, "Main", 1_000);
        let mut eve = FakeEve::new(assets_fetched).with_skills(|id| {
            if id == CHARACTER {
                Err(EsiError::Server(403))
            } else {
                Ok((
                    skills(&[(16_622, 5)]),
                    vec![npc_standing(StandingFrom::Faction, 500_001, 200)],
                ))
            }
        });
        let mut slot = Some(store);
        let (outcome, _) = refresh_one(&mut eve, target(), 1_000 + 86_400, &mut slot);
        assert!(outcome.data.is_some(), "the assets kind is kept");
        assert!(outcome.notices.iter().any(|notice| {
            notice.text
                == "Could not read Main: EVE refused. Log in again and allow skills and standings."
        }));

        let (other, _) = refresh_one(&mut eve, other_target(), 1_000 + 86_400, &mut slot);
        assert!(
            !other
                .notices
                .iter()
                .any(|notice| notice.text.starts_with("Could not read Alt:")),
            "{:?}",
            other.notices
        );
        let mut store = slot.expect("store");
        assert_eq!(
            store.character_skills(CHARACTER).expect("main skills"),
            BTreeMap::from([(16_622, 4)])
        );
        assert_eq!(
            store.character_skills(OTHER).expect("alt skills"),
            BTreeMap::from([(16_622, 5)])
        );
        assert_eq!(
            store
                .character_read(CHARACTER)
                .expect("read")
                .expect("record")
                .skills_at,
            Some(1_000)
        );
        assert_eq!(
            store
                .character_read(OTHER)
                .expect("read")
                .expect("record")
                .skills_at,
            Some(1_000 + 86_400)
        );
    }
}
