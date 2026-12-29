//! Each character's contracts, kept for good: EVE lists them for about 30 days only. The latest
//! state of each contract stays with its items and bids, and every change is appended to a list.

use std::collections::{BTreeMap, BTreeSet};

use mop_core::contracts::{
    Availability, Bid, Contract, ContractItem, ContractItems, ContractKind, ContractStatus,
};
use mop_core::money::Money;
use mop_core::volume::Volume;
use rusqlite::{Row, Transaction, params};

use crate::changes::Event;
use crate::error::{Result, StoreError};
use crate::migrate::Store;
use crate::{bad_code, from_stored, to_stored_u64};

const CONTRACTS: &str = "contracts";
const ITEMS: &str = "contract_items";
const CHANGES: &str = "contract_changes";

const UNREAD: i64 = 0;
const NOT_GIVEN: i64 = 1;
const READ: i64 = 2;

/// One contract as the app keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptContract {
    pub contract: Contract,
    /// Unix seconds of the first refresh that listed it.
    pub first_seen: i64,
    /// Unix seconds of the first refresh that no longer listed it; `None` while EVE lists it.
    pub gone_at: Option<i64>,
}

/// One appended change of a contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractChange {
    pub contract_id: i64,
    /// Unix seconds of the refresh that saw the change.
    pub at: i64,
    pub event: Event,
    pub status: ContractStatus,
    pub acceptor_id: i64,
    /// What the goods were offered for at that time, an auction's highest bid included.
    pub asking: Option<Money>,
}

impl Store {
    /// Records the contracts EVE lists for a character now, appending what appeared, changed or is
    /// gone. Nothing is ever deleted: a contract EVE stopped listing keeps its last state, its
    /// items and its bids. Every row is checked before the one transaction. Returns the number of
    /// changes appended.
    pub fn record_contracts(
        &mut self,
        character_id: u64,
        at: i64,
        contracts: &[Contract],
    ) -> Result<usize> {
        let character = to_stored_u64(character_id)?;
        check(at, contracts)?;
        let tx = self.conn.transaction()?;
        let previous: BTreeMap<i64, KeptContract> = kept(&tx, character)?
            .into_iter()
            .map(|kept| (kept.contract.contract_id, kept))
            .collect();
        let mut changes: usize = 0;
        for contract in contracts {
            let before = previous.get(&contract.contract_id);
            let mut merged = contract.clone();
            if let Some(before) = before {
                keep_details(&mut merged, &before.contract);
            }
            let event = match before {
                None => Some(Event::Appeared),
                Some(before) if before.gone_at.is_some() => Some(Event::Appeared),
                Some(before) if moved(&before.contract, &merged) => Some(Event::Changed),
                Some(_) => None,
            };
            if event.is_some() || before.is_some_and(|before| before.contract != merged) {
                write(&tx, character, at, &merged)?;
            }
            if let Some(event) = event {
                append(&tx, character, at, event, &merged)?;
                // One per contract given or kept, far below usize::MAX.
                changes = changes.saturating_add(1);
            }
        }
        let listed: BTreeSet<i64> = contracts.iter().map(|found| found.contract_id).collect();
        for (id, before) in &previous {
            if before.gone_at.is_none() && !listed.contains(id) {
                tx.execute(
                    "UPDATE contracts SET gone_at = ?3 WHERE character_id = ?1 AND contract_id = ?2",
                    params![character, id, at],
                )?;
                append(&tx, character, at, Event::Gone, &before.contract)?;
                // One per contract given or kept, far below usize::MAX.
                changes = changes.saturating_add(1);
            }
        }
        tx.commit()?;
        Ok(changes)
    }

    /// Every contract kept for a character, by contract id.
    pub fn contracts(&mut self, character_id: u64) -> Result<Vec<KeptContract>> {
        let character = to_stored_u64(character_id)?;
        let tx = self.read_tx()?;
        let contracts = kept(&tx, character)?;
        tx.commit()?;
        Ok(contracts)
    }

    /// The changes appended for a character's contracts, oldest first.
    pub fn contract_changes(&mut self, character_id: u64) -> Result<Vec<ContractChange>> {
        let character = to_stored_u64(character_id)?;
        let tx = self.read_tx()?;
        let mut changes = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT contract_id, at, event, status, acceptor_id, asking \
                 FROM contract_changes WHERE character_id = ?1 ORDER BY seq",
            )?;
            let mut rows = stmt.query(params![character])?;
            while let Some(row) = rows.next()? {
                let contract_id: i64 = row.get(0)?;
                let event: i64 = row.get(2)?;
                changes.push(ContractChange {
                    contract_id,
                    at: row.get(1)?,
                    event: Event::from_code(event)
                        .ok_or_else(|| bad_code(CHANGES, contract_id, "event", event))?,
                    status: named(row, 3, contract_id, ContractStatus::from_name)?,
                    acceptor_id: row.get(4)?,
                    asking: money(row, 5)?,
                });
            }
        }
        tx.commit()?;
        Ok(changes)
    }
}

/// Whether a change is worth a line in the list: the state, who accepted it, or the asking price.
fn moved(before: &Contract, now: &Contract) -> bool {
    before.status != now.status
        || before.acceptor_id != now.acceptor_id
        || before.asking() != now.asking()
}

/// Keeps the items and bids already stored when the new read came without them.
fn keep_details(now: &mut Contract, before: &Contract) {
    if !matches!(now.items, ContractItems::Read(_))
        && matches!(before.items, ContractItems::Read(_))
    {
        now.items = before.items.clone();
    }
    for bid in &before.bids {
        if !now.bids.iter().any(|known| known.bid_id == bid.bid_id) {
            now.bids.push(bid.clone());
        }
    }
    now.bids.sort_by_key(|bid| bid.bid_id);
    now.bids_final |= before.bids_final;
    now.last_open = now.last_open.max(before.last_open);
}

fn check(at: i64, contracts: &[Contract]) -> Result<()> {
    if at < 0 {
        return Err(StoreError::BadData(format!(
            "fetch time {at} is before zero"
        )));
    }
    let mut seen = BTreeSet::new();
    for contract in contracts {
        let id = contract.contract_id;
        let bad = |reason: &str| Err(StoreError::BadData(format!("contract {id}: {reason}")));
        if id < 1 {
            return bad("the id is below 1");
        }
        if !seen.insert(id) {
            return bad("it is listed twice");
        }
        let amounts = [
            contract.price,
            contract.reward,
            contract.collateral,
            contract.buyout,
        ];
        let bids = contract.bids.iter().map(|bid| Some(bid.amount));
        if amounts
            .into_iter()
            .chain(bids)
            .flatten()
            .any(|amount| amount < Money::ZERO)
        {
            return bad("an amount is below zero");
        }
        let mut records = BTreeSet::new();
        if !contract
            .items
            .list()
            .iter()
            .all(|item| records.insert(item.record_id))
        {
            return bad("an item is listed twice");
        }
        let mut bids = BTreeSet::new();
        if !contract.bids.iter().all(|bid| bids.insert(bid.bid_id)) {
            return bad("a bid is listed twice");
        }
    }
    Ok(())
}

/// Writes the contract's latest state, and adds the items and bids not stored before.
fn write(tx: &Transaction<'_>, character: i64, at: i64, contract: &Contract) -> Result<()> {
    let items_state = match contract.items {
        ContractItems::Unread => UNREAD,
        ContractItems::NotGiven => NOT_GIVEN,
        ContractItems::Read(_) => READ,
    };
    tx.prepare_cached(
        "INSERT INTO contracts (character_id, contract_id, kind, status, availability, issuer_id, \
         issuer_corporation_id, assignee_id, acceptor_id, for_corporation, title, price, reward, \
         collateral, buyout, volume, days_to_complete, start_location_id, end_location_id, issued, \
         expires, accepted, completed, items_state, bids_final, first_seen, gone_at, last_open) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, \
         ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, NULL, ?27) \
         ON CONFLICT (character_id, contract_id) DO UPDATE SET kind = excluded.kind, \
         status = excluded.status, availability = excluded.availability, \
         issuer_id = excluded.issuer_id, \
         issuer_corporation_id = excluded.issuer_corporation_id, \
         assignee_id = excluded.assignee_id, acceptor_id = excluded.acceptor_id, \
         for_corporation = excluded.for_corporation, title = excluded.title, \
         price = excluded.price, reward = excluded.reward, collateral = excluded.collateral, \
         buyout = excluded.buyout, volume = excluded.volume, \
         days_to_complete = excluded.days_to_complete, \
         start_location_id = excluded.start_location_id, \
         end_location_id = excluded.end_location_id, issued = excluded.issued, \
         expires = excluded.expires, accepted = excluded.accepted, \
         completed = excluded.completed, items_state = excluded.items_state, \
         bids_final = excluded.bids_final, gone_at = NULL, last_open = excluded.last_open",
    )?
    .execute(params![
        character,
        contract.contract_id,
        contract.kind.name(),
        contract.status.name(),
        contract.availability.name(),
        contract.issuer_id,
        contract.issuer_corporation_id,
        contract.assignee_id,
        contract.acceptor_id,
        contract.for_corporation,
        contract.title,
        contract.price.map(Money::ten_thousandths),
        contract.reward.map(Money::ten_thousandths),
        contract.collateral.map(Money::ten_thousandths),
        contract.buyout.map(Money::ten_thousandths),
        contract.volume.map(Volume::ten_thousandths),
        contract.days_to_complete,
        contract.start_location_id,
        contract.end_location_id,
        contract.issued,
        contract.expires,
        contract.accepted,
        contract.completed,
        items_state,
        contract.bids_final,
        at,
        contract.last_open,
    ])?;
    let mut items = tx.prepare_cached(
        "INSERT OR IGNORE INTO contract_items (character_id, contract_id, record_id, type_id, \
         quantity, raw_quantity, singleton, included) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;
    for item in contract.items.list() {
        items.execute(params![
            character,
            contract.contract_id,
            item.record_id,
            i64::from(item.type_id),
            to_stored_u64(item.quantity)?,
            item.raw_quantity,
            item.singleton,
            item.included,
        ])?;
    }
    let mut bids = tx.prepare_cached(
        "INSERT OR IGNORE INTO contract_bids (character_id, contract_id, bid_id, bidder_id, \
         amount, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for bid in &contract.bids {
        bids.execute(params![
            character,
            contract.contract_id,
            bid.bid_id,
            bid.bidder_id,
            bid.amount.ten_thousandths(),
            bid.at,
        ])?;
    }
    Ok(())
}

fn append(
    tx: &Transaction<'_>,
    character: i64,
    at: i64,
    event: Event,
    contract: &Contract,
) -> Result<()> {
    tx.prepare_cached(
        "INSERT INTO contract_changes (character_id, contract_id, at, event, status, acceptor_id, \
         asking) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?
    .execute(params![
        character,
        contract.contract_id,
        at,
        event.code(),
        contract.status.name(),
        contract.acceptor_id,
        contract.asking().map(Money::ten_thousandths),
    ])?;
    Ok(())
}

/// Every stored contract of a character with its items and bids, by contract id.
fn kept(tx: &Transaction<'_>, character: i64) -> Result<Vec<KeptContract>> {
    let mut items = stored_items(tx, character)?;
    let mut bids = stored_bids(tx, character)?;
    let mut stmt = tx.prepare(
        "SELECT contract_id, kind, status, availability, issuer_id, issuer_corporation_id, \
         assignee_id, acceptor_id, for_corporation, title, price, reward, collateral, buyout, \
         volume, days_to_complete, start_location_id, end_location_id, issued, expires, accepted, \
         completed, items_state, bids_final, first_seen, gone_at, last_open \
         FROM contracts WHERE character_id = ?1 ORDER BY contract_id",
    )?;
    let mut rows = stmt.query(params![character])?;
    let mut contracts = Vec::new();
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let state: i64 = row.get(22)?;
        let days: Option<i64> = row.get(15)?;
        let contract = Contract {
            contract_id: id,
            kind: named(row, 1, id, ContractKind::from_name)?,
            status: named(row, 2, id, ContractStatus::from_name)?,
            availability: named(row, 3, id, Availability::from_name)?,
            issuer_id: row.get(4)?,
            issuer_corporation_id: row.get(5)?,
            assignee_id: row.get(6)?,
            acceptor_id: row.get(7)?,
            for_corporation: row.get(8)?,
            title: row.get(9)?,
            price: money(row, 10)?,
            reward: money(row, 11)?,
            collateral: money(row, 12)?,
            buyout: money(row, 13)?,
            volume: row
                .get::<_, Option<i64>>(14)?
                .map(Volume::from_ten_thousandths),
            days_to_complete: days
                .map(|days| from_stored(days, CONTRACTS, id, "days_to_complete"))
                .transpose()?,
            start_location_id: row.get(16)?,
            end_location_id: row.get(17)?,
            issued: row.get(18)?,
            expires: row.get(19)?,
            accepted: row.get(20)?,
            completed: row.get(21)?,
            last_open: row.get(26)?,
            items: match state {
                UNREAD => ContractItems::Unread,
                NOT_GIVEN => ContractItems::NotGiven,
                READ => ContractItems::Read(items.remove(&id).unwrap_or_default()),
                other => return Err(bad_code(CONTRACTS, id, "items_state", other)),
            },
            bids: bids.remove(&id).unwrap_or_default(),
            bids_final: row.get(23)?,
        };
        contracts.push(KeptContract {
            contract,
            first_seen: row.get(24)?,
            gone_at: row.get(25)?,
        });
    }
    Ok(contracts)
}

fn stored_items(tx: &Transaction<'_>, character: i64) -> Result<BTreeMap<i64, Vec<ContractItem>>> {
    let mut stmt = tx.prepare(
        "SELECT contract_id, record_id, type_id, quantity, raw_quantity, singleton, included \
         FROM contract_items WHERE character_id = ?1 ORDER BY contract_id, record_id",
    )?;
    let mut rows = stmt.query(params![character])?;
    let mut items: BTreeMap<i64, Vec<ContractItem>> = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let record_id: i64 = row.get(1)?;
        items.entry(row.get(0)?).or_default().push(ContractItem {
            record_id,
            type_id: from_stored(row.get(2)?, ITEMS, record_id, "type_id")?,
            quantity: from_stored(row.get(3)?, ITEMS, record_id, "quantity")?,
            raw_quantity: row.get(4)?,
            singleton: row.get(5)?,
            included: row.get(6)?,
        });
    }
    Ok(items)
}

fn stored_bids(tx: &Transaction<'_>, character: i64) -> Result<BTreeMap<i64, Vec<Bid>>> {
    let mut stmt = tx.prepare(
        "SELECT contract_id, bid_id, bidder_id, amount, at FROM contract_bids \
         WHERE character_id = ?1 ORDER BY contract_id, bid_id",
    )?;
    let mut rows = stmt.query(params![character])?;
    let mut bids: BTreeMap<i64, Vec<Bid>> = BTreeMap::new();
    while let Some(row) = rows.next()? {
        bids.entry(row.get(0)?).or_default().push(Bid {
            bid_id: row.get(1)?,
            bidder_id: row.get(2)?,
            amount: Money::from_ten_thousandths(row.get(3)?),
            at: row.get(4)?,
        });
    }
    Ok(bids)
}

fn money(row: &Row<'_>, column: usize) -> Result<Option<Money>> {
    Ok(row
        .get::<_, Option<i64>>(column)?
        .map(Money::from_ten_thousandths))
}

/// A stored EVE name, or `BadData` when EVE has no such name.
fn named<T>(
    row: &Row<'_>,
    column: usize,
    contract: i64,
    from_name: fn(&str) -> Option<T>,
) -> Result<T> {
    let name: String = row.get(column)?;
    from_name(&name)
        .ok_or_else(|| StoreError::BadData(format!("contract {contract}: unknown name {name}")))
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    const ME: u64 = 90_000_001;
    const BUYER: i64 = 90_000_002;

    fn open_temp() -> (TempDir, Store) {
        let dir = TempDir::new().expect("a temp folder");
        let store = Store::open(&dir.path().join("eve.db"), 1_000)
            .expect("the store opens")
            .store;
        (dir, store)
    }

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("test amount")
    }

    fn sale(contract_id: i64) -> Contract {
        Contract {
            contract_id,
            kind: ContractKind::ItemExchange,
            status: ContractStatus::Outstanding,
            availability: Availability::Personal,
            issuer_id: 90_000_001,
            issuer_corporation_id: 98_000_001,
            assignee_id: BUYER,
            acceptor_id: 0,
            for_corporation: false,
            title: Some("Gila".to_owned()),
            price: Some(isk("240,000,000.00")),
            reward: Some(isk("0.00")),
            collateral: None,
            buyout: None,
            volume: Some(Volume::from_ten_thousandths(1_010_000_000)),
            days_to_complete: Some(0),
            start_location_id: Some(60_003_760),
            end_location_id: Some(60_003_760),
            issued: 500,
            expires: 90_000,
            accepted: None,
            completed: None,
            last_open: Some(900),
            items: ContractItems::Read(vec![ContractItem {
                record_id: 5_001,
                type_id: 17_715,
                quantity: 1,
                raw_quantity: Some(-1),
                singleton: true,
                included: true,
            }]),
            bids: Vec::new(),
            bids_final: false,
        }
    }

    fn sold(contract_id: i64) -> Contract {
        Contract {
            status: ContractStatus::Finished,
            acceptor_id: BUYER,
            accepted: Some(1_050),
            completed: Some(1_050),
            ..sale(contract_id)
        }
    }

    fn change(
        contract_id: i64,
        at: i64,
        event: Event,
        status: ContractStatus,
        acceptor_id: i64,
    ) -> ContractChange {
        ContractChange {
            contract_id,
            at,
            event,
            status,
            acceptor_id,
            asking: Some(isk("240,000,000.00")),
        }
    }

    fn bid(bid_id: i64, amount: &str) -> Bid {
        Bid {
            bid_id,
            bidder_id: BUYER,
            amount: isk(amount),
            at: 600,
        }
    }

    #[test]
    fn a_contract_sold_between_two_reads_is_changed_once_and_keeps_its_items() {
        let (_dir, mut store) = open_temp();
        assert_eq!(
            store.record_contracts(ME, 1_000, &[sale(1)]).expect("open"),
            1
        );
        assert_eq!(
            store.record_contracts(ME, 1_000, &[sale(1)]).expect("same"),
            0
        );
        let unread = Contract {
            items: ContractItems::Unread,
            ..sold(1)
        };
        assert_eq!(
            store.record_contracts(ME, 1_100, &[unread]).expect("sold"),
            1
        );
        assert_eq!(
            store.contracts(ME).expect("contracts"),
            vec![KeptContract {
                contract: sold(1),
                first_seen: 1_000,
                gone_at: None,
            }]
        );
        assert_eq!(
            store.contract_changes(ME).expect("changes"),
            vec![
                change(1, 1_000, Event::Appeared, ContractStatus::Outstanding, 0),
                change(1, 1_100, Event::Changed, ContractStatus::Finished, BUYER),
            ]
        );
    }

    #[test]
    fn a_contract_eve_stopped_listing_is_kept_with_its_items() {
        let (_dir, mut store) = open_temp();
        store
            .record_contracts(ME, 1_000, &[sold(1), sale(2)])
            .expect("both");
        assert_eq!(
            store.record_contracts(ME, 2_000, &[sale(2)]).expect("one"),
            1
        );
        assert_eq!(
            store.record_contracts(ME, 3_000, &[sale(2)]).expect("one"),
            0
        );
        assert_eq!(
            store.contracts(ME).expect("contracts"),
            vec![
                KeptContract {
                    contract: sold(1),
                    first_seen: 1_000,
                    gone_at: Some(2_000),
                },
                KeptContract {
                    contract: sale(2),
                    first_seen: 1_000,
                    gone_at: None,
                },
            ]
        );
        assert_eq!(
            store.contract_changes(ME).expect("changes").last(),
            Some(&change(
                1,
                2_000,
                Event::Gone,
                ContractStatus::Finished,
                BUYER
            ))
        );
    }

    #[test]
    fn a_contract_listed_again_is_back_without_a_new_first_time() {
        let (_dir, mut store) = open_temp();
        store
            .record_contracts(ME, 1_000, &[sale(1)])
            .expect("first");
        store.record_contracts(ME, 2_000, &[]).expect("gone");
        store.record_contracts(ME, 3_000, &[sale(1)]).expect("back");
        let kept = store.contracts(ME).expect("contracts");
        assert_eq!((kept[0].first_seen, kept[0].gone_at), (1_000, None));
        let events: Vec<Event> = store
            .contract_changes(ME)
            .expect("changes")
            .into_iter()
            .map(|change| change.event)
            .collect();
        assert_eq!(events, [Event::Appeared, Event::Gone, Event::Appeared]);
    }

    #[test]
    fn a_new_highest_bid_is_a_change_and_old_bids_stay() {
        let (_dir, mut store) = open_temp();
        let auction = |bids: Vec<Bid>| Contract {
            kind: ContractKind::Auction,
            bids,
            ..sale(7)
        };
        let first = auction(vec![bid(1, "241,000,000.00")]);
        store.record_contracts(ME, 1_000, &[first]).expect("first");
        let second = auction(vec![bid(2, "255,000,000.00")]);
        assert_eq!(
            store
                .record_contracts(ME, 1_300, &[second])
                .expect("second"),
            1
        );
        assert_eq!(
            store.contracts(ME).expect("contracts")[0].contract.bids,
            vec![bid(1, "241,000,000.00"), bid(2, "255,000,000.00")]
        );
        let asked: Vec<Option<Money>> = store
            .contract_changes(ME)
            .expect("changes")
            .into_iter()
            .map(|change| change.asking)
            .collect();
        assert_eq!(
            asked,
            [Some(isk("241,000,000.00")), Some(isk("255,000,000.00"))]
        );
    }

    #[test]
    fn items_read_later_are_added_without_a_change_line() {
        let (_dir, mut store) = open_temp();
        let unread = Contract {
            items: ContractItems::Unread,
            ..sale(1)
        };
        store
            .record_contracts(ME, 1_000, &[unread])
            .expect("unread");
        assert_eq!(
            store.record_contracts(ME, 1_300, &[sale(1)]).expect("read"),
            0
        );
        assert_eq!(store.contracts(ME).expect("contracts")[0].contract, sale(1));
    }

    #[test]
    fn two_characters_on_one_contract_each_keep_it() {
        let (_dir, mut store) = open_temp();
        store
            .record_contracts(ME, 1_000, &[sale(1)])
            .expect("issuer");
        store
            .record_contracts(90_000_002, 1_100, &[sold(1)])
            .expect("buyer");
        assert_eq!(store.contracts(ME).expect("issuer")[0].contract, sale(1));
        assert_eq!(
            store.contracts(90_000_002).expect("buyer")[0].contract,
            sold(1)
        );
    }

    #[test]
    fn a_change_of_only_the_status_or_only_the_acceptor_is_a_change() {
        let (_dir, mut store) = open_temp();
        assert_eq!(
            store.record_contracts(ME, 1_000, &[sale(1)]).expect("open"),
            1
        );
        let finished = Contract {
            status: ContractStatus::Finished,
            ..sale(1)
        };
        let accepted = Contract {
            status: ContractStatus::Finished,
            acceptor_id: BUYER,
            ..sale(1)
        };
        assert_eq!(
            store
                .record_contracts(ME, 1_100, &[finished])
                .expect("status"),
            1
        );
        assert_eq!(
            store
                .record_contracts(ME, 1_200, &[accepted])
                .expect("acceptor"),
            1
        );
        assert_eq!(
            store.contract_changes(ME).expect("changes"),
            vec![
                change(1, 1_000, Event::Appeared, ContractStatus::Outstanding, 0),
                change(1, 1_100, Event::Changed, ContractStatus::Finished, 0),
                change(1, 1_200, Event::Changed, ContractStatus::Finished, BUYER),
            ]
        );
    }

    #[test]
    fn a_later_read_with_new_items_keeps_them_beside_the_old_ones() {
        let (_dir, mut store) = open_temp();
        let first = sale(1);
        store
            .record_contracts(ME, 1_000, std::slice::from_ref(&first))
            .expect("first");
        let extra = ContractItem {
            record_id: 5_002,
            type_id: 35,
            quantity: 2,
            raw_quantity: Some(-1),
            singleton: false,
            included: true,
        };
        let updated = Contract {
            items: ContractItems::Read(vec![extra.clone()]),
            ..first.clone()
        };
        assert_eq!(
            store
                .record_contracts(ME, 1_100, &[updated])
                .expect("update"),
            0
        );
        let kept = store.contracts(ME).expect("contracts");
        assert_eq!(
            kept[0].contract.items,
            ContractItems::Read(vec![first.items.list()[0].clone(), extra])
        );
    }

    #[test]
    fn an_old_bid_survives_a_read_that_lists_only_a_new_lower_one() {
        let (_dir, mut store) = open_temp();
        let auction = |bids: Vec<Bid>| Contract {
            kind: ContractKind::Auction,
            bids,
            ..sale(7)
        };
        store
            .record_contracts(ME, 1_000, &[auction(vec![bid(1, "241,000,000.00")])])
            .expect("first");
        assert_eq!(
            store
                .record_contracts(ME, 1_100, &[auction(vec![bid(2, "200,000,000.00")])])
                .expect("second"),
            0
        );
        let changes = store.contract_changes(ME).expect("changes");
        assert_eq!(changes.len(), 1);
        assert_eq!(
            store.contracts(ME).expect("contracts")[0].contract.bids,
            vec![bid(1, "241,000,000.00"), bid(2, "200,000,000.00")]
        );
    }

    #[test]
    fn bids_final_stays_true_when_a_later_read_does_not_set_it() {
        let (_dir, mut store) = open_temp();
        let first = Contract {
            kind: ContractKind::Auction,
            bids_final: true,
            ..sale(7)
        };
        store.record_contracts(ME, 1_000, &[first]).expect("first");
        let later = Contract {
            kind: ContractKind::Auction,
            bids_final: false,
            ..sale(7)
        };
        assert_eq!(
            store.record_contracts(ME, 1_100, &[later]).expect("later"),
            0
        );
        assert!(
            store.contracts(ME).expect("contracts")[0]
                .contract
                .bids_final
        );
    }

    #[test]
    fn a_fetch_time_before_zero_is_refused_and_zero_is_allowed() {
        let (_dir, mut store) = open_temp();
        assert!(matches!(
            store.record_contracts(ME, -1, &[sale(1)]),
            Err(StoreError::BadData(_))
        ));
        assert!(store.contracts(ME).expect("contracts").is_empty());
        assert_eq!(
            store
                .record_contracts(ME, 0, &[sale(1)])
                .expect("zero time"),
            1
        );
    }

    #[test]
    fn a_bad_row_writes_nothing() {
        let negative = Contract {
            price: Some(Money::from_ten_thousandths(-1)),
            ..sale(2)
        };
        for rows in [
            vec![sale(1), negative],
            vec![sale(1), sale(1)],
            vec![sale(1), sale(0)],
        ] {
            let (_dir, mut store) = open_temp();
            assert!(matches!(
                store.record_contracts(ME, 1_000, &rows),
                Err(StoreError::BadData(_))
            ));
            assert_eq!(store.contracts(ME).expect("contracts"), Vec::new());
        }
    }
}
