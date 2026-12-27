//! A character's contracts from ESI: the list, then the items of each new one and the bids of its
//! auctions. Items never change once a contract is made, so each contract's are asked for once.

use std::collections::{BTreeMap, BTreeSet};

use mop_core::contracts::{
    Availability, Bid, Contract, ContractItem, ContractItems, ContractKind, ContractStatus,
};
use mop_core::money::Money;
use mop_core::volume::Volume;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::character_data::{
    Fetched, array, fetched, flag, optional, optional_signed, optional_text, optional_time,
    optional_unsigned, shown, signed, text, time, unsigned,
};
use crate::error::EsiError;
use crate::layer::{Answer, Layer, bad_data};
use crate::token::AccessToken;

/// The most pages the list may claim.
const MAX_PAGES: u32 = 100;
/// The most item and bid requests of one refresh. EVE allows 300 answers in 15 minutes for each
/// character; what is left over is asked for by the next refresh.
const MAX_DETAILS: usize = 200;
/// The most unusable answers of one refresh. Fewer are passed over, so one contract EVE cannot
/// open does not hold up the others; more mean EVE itself is in trouble.
const MAX_FAILURES: usize = 10;

/// Reads the character's contracts. Items and bids already in `held` are kept, not asked for
/// again. When EVE stops answering part way, the contracts still come back, and the next refresh
/// asks for the rest.
pub fn read_contracts(
    layer: &mut Layer<'_>,
    token: &AccessToken,
    character: u64,
    held: &[Contract],
    now: i64,
) -> Result<Fetched<Vec<Contract>>, EsiError> {
    let route = format!("/characters/{character}/contracts");
    let group = format!("{character}/contracts");
    let (page_one, mut contracts) = read_list(layer, token, &route, &group, now)?;
    let known: BTreeMap<i64, &Contract> = held
        .iter()
        .map(|contract| (contract.contract_id, contract))
        .collect();
    let listed_at = page_one.headers.last_modified.unwrap_or(now);
    for contract in &mut contracts {
        if contract.status.is_live() {
            contract.last_open = Some(listed_at);
        }
        if let Some(known) = known.get(&contract.contract_id) {
            contract.items = known.items.clone();
            contract.bids = known.bids.clone();
            contract.bids_final = known.bids_final;
            contract.last_open = contract.last_open.or(known.last_open);
        }
        if !has_goods(contract.kind) {
            contract.items = ContractItems::NotGiven;
        }
    }
    read_details(layer, token, &route, &group, now, &mut contracts);
    Ok(fetched(contracts, &page_one, now))
}

/// Every page of the list. Pages from two different moments could miss a contract, so they are
/// read again once.
fn read_list(
    layer: &mut Layer<'_>,
    token: &AccessToken,
    route: &str,
    group: &str,
    now: i64,
) -> Result<(Answer, Vec<Contract>), EsiError> {
    let mut run = 1;
    loop {
        let answers = layer.all_pages(now, route, Some(token), group, MAX_PAGES)?;
        let modified = answers
            .first()
            .and_then(|answer| answer.headers.last_modified);
        if answers
            .iter()
            .any(|answer| answer.headers.last_modified != modified)
        {
            if run == 2 {
                return Err(EsiError::Inconsistent {
                    route: route.to_owned(),
                });
            }
            layer.forget(route);
            // At most two runs.
            run = 2;
            continue;
        }
        let mut contracts = Vec::new();
        let mut seen = BTreeSet::new();
        for answer in &answers {
            for row in array(&answer.body, route)? {
                let contract = contract(row, route)?;
                if seen.insert(contract.contract_id) {
                    contracts.push(contract);
                }
            }
        }
        let page_one = answers
            .into_iter()
            .next()
            .ok_or_else(|| bad_data(route, "body", "no pages"))?;
        return Ok((page_one, contracts));
    }
}

fn has_goods(kind: ContractKind) -> bool {
    matches!(kind, ContractKind::ItemExchange | ContractKind::Auction)
}

/// Asks for the missing items and the bids that can still change, open contracts first and then
/// the newest, until EVE says to wait or the refresh has asked enough.
fn read_details(
    layer: &mut Layer<'_>,
    token: &AccessToken,
    route: &str,
    group: &str,
    now: i64,
    contracts: &mut [Contract],
) {
    let mut order: Vec<&mut Contract> = contracts.iter_mut().collect();
    order.sort_by_key(|contract| {
        (
            contract.status != ContractStatus::Outstanding,
            std::cmp::Reverse(contract.issued),
        )
    });
    let mut asked = 0;
    let mut failures = 0;
    for contract in order {
        let ended = contract.status != ContractStatus::Outstanding;
        if contract.items == ContractItems::Unread {
            if asked == MAX_DETAILS {
                return;
            }
            // Never past MAX_DETAILS, checked just above.
            asked = asked.saturating_add(1);
            let path = format!("{route}/{}/items", contract.contract_id);
            match detail(layer, token, &path, group, now, item) {
                Detail::Rows(rows) => contract.items = ContractItems::Read(rows),
                // An open contract is asked for again: a refusal can pass, and lost items cannot
                // be read later.
                Detail::Refused if ended => contract.items = ContractItems::NotGiven,
                Detail::Refused => {}
                // Never past MAX_FAILURES, checked in the arm itself.
                Detail::Skip if failures < MAX_FAILURES => {
                    failures = failures.saturating_add(1);
                }
                Detail::Skip | Detail::Stop => return,
            }
        }
        if contract.kind == ContractKind::Auction && !contract.bids_final {
            if asked == MAX_DETAILS {
                return;
            }
            // Never past MAX_DETAILS, checked just above.
            asked = asked.saturating_add(1);
            let path = format!("{route}/{}/bids", contract.contract_id);
            match detail(layer, token, &path, group, now, bid) {
                Detail::Rows(rows) => {
                    contract.bids = rows;
                    contract.bids_final = ended;
                }
                Detail::Refused => contract.bids_final = ended,
                // Never past MAX_FAILURES, checked in the arm itself.
                Detail::Skip if failures < MAX_FAILURES => {
                    failures = failures.saturating_add(1);
                }
                Detail::Skip | Detail::Stop => return,
            }
        }
    }
}

/// How one contract's items or bids came back.
enum Detail<T> {
    Rows(Vec<T>),
    /// EVE will not give them.
    Refused,
    /// An answer that cannot be used; the next refresh asks again.
    Skip,
    /// EVE or the connection is not answering: asking for more would not help.
    Stop,
}

fn detail<T>(
    layer: &mut Layer<'_>,
    token: &AccessToken,
    path: &str,
    group: &str,
    now: i64,
    parse: fn(&Value, &str) -> Result<T, EsiError>,
) -> Detail<T> {
    // The rows are kept with the contract, so the answer need not go to the shared cache.
    let answer = layer.get_once(now, path, Some(token), group);
    let rows = answer.and_then(|answer| {
        array(&answer.body, path)?
            .iter()
            .map(|row| parse(row, path))
            .collect()
    });
    match rows {
        Ok(rows) => Detail::Rows(rows),
        Err(EsiError::NotFound { .. } | EsiError::Forbidden { .. }) => Detail::Refused,
        Err(EsiError::BadData { .. } | EsiError::Server(_) | EsiError::Unexpected { .. }) => {
            Detail::Skip
        }
        Err(_) => Detail::Stop,
    }
}

fn contract(row: &Value, route: &str) -> Result<Contract, EsiError> {
    Ok(Contract {
        contract_id: signed(row, "contract_id", route)?,
        kind: named(row, "type", route, ContractKind::from_name)?,
        status: named(row, "status", route, ContractStatus::from_name)?,
        availability: named(row, "availability", route, Availability::from_name)?,
        issuer_id: signed(row, "issuer_id", route)?,
        issuer_corporation_id: signed(row, "issuer_corporation_id", route)?,
        assignee_id: signed(row, "assignee_id", route)?,
        acceptor_id: signed(row, "acceptor_id", route)?,
        for_corporation: flag(row, "for_corporation", route)?,
        title: optional_text(row, "title", route)?.filter(|title| !title.is_empty()),
        price: amount(row, "price", route)?,
        reward: amount(row, "reward", route)?,
        collateral: amount(row, "collateral", route)?,
        buyout: amount(row, "buyout", route)?,
        volume: volume(row, route)?,
        days_to_complete: optional_unsigned(row, "days_to_complete", route)?,
        start_location_id: optional_signed(row, "start_location_id", route)?,
        end_location_id: optional_signed(row, "end_location_id", route)?,
        issued: time(row, "date_issued", route)?,
        expires: time(row, "date_expired", route)?,
        accepted: optional_time(row, "date_accepted", route)?,
        completed: optional_time(row, "date_completed", route)?,
        last_open: None,
        items: ContractItems::Unread,
        bids: Vec::new(),
        bids_final: false,
    })
}

fn item(row: &Value, route: &str) -> Result<ContractItem, EsiError> {
    Ok(ContractItem {
        record_id: signed(row, "record_id", route)?,
        type_id: unsigned(row, "type_id", route)?,
        quantity: unsigned(row, "quantity", route)?,
        raw_quantity: optional_signed(row, "raw_quantity", route)?,
        singleton: flag(row, "is_singleton", route)?,
        included: flag(row, "is_included", route)?,
    })
}

fn bid(row: &Value, route: &str) -> Result<Bid, EsiError> {
    Ok(Bid {
        bid_id: signed(row, "bid_id", route)?,
        bidder_id: signed(row, "bidder_id", route)?,
        amount: amount(row, "amount", route)?.ok_or_else(|| bad_data(route, "amount", "null"))?,
        at: time(row, "date_bid", route)?,
    })
}

/// A field that holds one of EVE's names.
fn named<T>(
    row: &Value,
    key: &'static str,
    route: &str,
    from_name: fn(&str) -> Option<T>,
) -> Result<T, EsiError> {
    let name = text(row, key, route)?;
    from_name(name).ok_or_else(|| bad_data(route, key, name))
}

/// An amount of ISK that is not negative, read from the number's own text.
fn amount(row: &Value, key: &'static str, route: &str) -> Result<Option<Money>, EsiError> {
    optional(row, key)
        .map(|value| {
            number_text(value)
                .and_then(|text| Money::parse_decimal_rounded(&text).ok())
                .filter(|amount| *amount >= Money::ZERO)
                .ok_or_else(|| bad_data(route, key, &shown(value)))
        })
        .transpose()
}

fn volume(row: &Value, route: &str) -> Result<Option<Volume>, EsiError> {
    optional(row, "volume")
        .map(|value| {
            number_text(value)
                .and_then(|text| Volume::parse_decimal_rounded(&text).ok())
                .ok_or_else(|| bad_data(route, "volume", &shown(value)))
        })
        .transpose()
}

fn number_text(value: &Value) -> Option<String> {
    value.as_number().map(ToString::to_string)
}

/// A contract as the character's saved data holds it: names as EVE writes them, amounts as whole
/// ten-thousandths.
#[derive(Serialize, Deserialize)]
pub(crate) struct SavedContract {
    contract_id: i64,
    kind: String,
    status: String,
    availability: String,
    issuer_id: i64,
    issuer_corporation_id: i64,
    assignee_id: i64,
    acceptor_id: i64,
    for_corporation: bool,
    title: Option<String>,
    price: Option<i64>,
    reward: Option<i64>,
    collateral: Option<i64>,
    buyout: Option<i64>,
    volume: Option<i64>,
    days_to_complete: Option<u32>,
    start_location_id: Option<i64>,
    end_location_id: Option<i64>,
    issued: i64,
    expires: i64,
    accepted: Option<i64>,
    completed: Option<i64>,
    last_open: Option<i64>,
    items: SavedItems,
    bids: Vec<SavedBid>,
    bids_final: bool,
}

#[derive(Serialize, Deserialize)]
enum SavedItems {
    Unread,
    NotGiven,
    Read(Vec<SavedItem>),
}

#[derive(Serialize, Deserialize)]
struct SavedItem {
    record_id: i64,
    type_id: u32,
    quantity: u64,
    raw_quantity: Option<i64>,
    singleton: bool,
    included: bool,
}

#[derive(Serialize, Deserialize)]
struct SavedBid {
    bid_id: i64,
    bidder_id: i64,
    amount: i64,
    at: i64,
}

impl From<&Contract> for SavedContract {
    fn from(contract: &Contract) -> Self {
        Self {
            contract_id: contract.contract_id,
            kind: contract.kind.name().to_owned(),
            status: contract.status.name().to_owned(),
            availability: contract.availability.name().to_owned(),
            issuer_id: contract.issuer_id,
            issuer_corporation_id: contract.issuer_corporation_id,
            assignee_id: contract.assignee_id,
            acceptor_id: contract.acceptor_id,
            for_corporation: contract.for_corporation,
            title: contract.title.clone(),
            price: contract.price.map(Money::ten_thousandths),
            reward: contract.reward.map(Money::ten_thousandths),
            collateral: contract.collateral.map(Money::ten_thousandths),
            buyout: contract.buyout.map(Money::ten_thousandths),
            volume: contract.volume.map(Volume::ten_thousandths),
            days_to_complete: contract.days_to_complete,
            start_location_id: contract.start_location_id,
            end_location_id: contract.end_location_id,
            issued: contract.issued,
            expires: contract.expires,
            accepted: contract.accepted,
            completed: contract.completed,
            last_open: contract.last_open,
            items: match &contract.items {
                ContractItems::Unread => SavedItems::Unread,
                ContractItems::NotGiven => SavedItems::NotGiven,
                ContractItems::Read(items) => SavedItems::Read(
                    items
                        .iter()
                        .map(|item| SavedItem {
                            record_id: item.record_id,
                            type_id: item.type_id,
                            quantity: item.quantity,
                            raw_quantity: item.raw_quantity,
                            singleton: item.singleton,
                            included: item.included,
                        })
                        .collect(),
                ),
            },
            bids: contract
                .bids
                .iter()
                .map(|bid| SavedBid {
                    bid_id: bid.bid_id,
                    bidder_id: bid.bidder_id,
                    amount: bid.amount.ten_thousandths(),
                    at: bid.at,
                })
                .collect(),
            bids_final: contract.bids_final,
        }
    }
}

impl SavedContract {
    /// The contract, or `None` when a name is not one EVE uses.
    pub(crate) fn into_contract(self) -> Option<Contract> {
        Some(Contract {
            contract_id: self.contract_id,
            kind: ContractKind::from_name(&self.kind)?,
            status: ContractStatus::from_name(&self.status)?,
            availability: Availability::from_name(&self.availability)?,
            issuer_id: self.issuer_id,
            issuer_corporation_id: self.issuer_corporation_id,
            assignee_id: self.assignee_id,
            acceptor_id: self.acceptor_id,
            for_corporation: self.for_corporation,
            title: self.title,
            price: self.price.map(Money::from_ten_thousandths),
            reward: self.reward.map(Money::from_ten_thousandths),
            collateral: self.collateral.map(Money::from_ten_thousandths),
            buyout: self.buyout.map(Money::from_ten_thousandths),
            volume: self.volume.map(Volume::from_ten_thousandths),
            days_to_complete: self.days_to_complete,
            start_location_id: self.start_location_id,
            end_location_id: self.end_location_id,
            issued: self.issued,
            expires: self.expires,
            accepted: self.accepted,
            completed: self.completed,
            last_open: self.last_open,
            items: match self.items {
                SavedItems::Unread => ContractItems::Unread,
                SavedItems::NotGiven => ContractItems::NotGiven,
                SavedItems::Read(items) => ContractItems::Read(
                    items
                        .into_iter()
                        .map(|item| ContractItem {
                            record_id: item.record_id,
                            type_id: item.type_id,
                            quantity: item.quantity,
                            raw_quantity: item.raw_quantity,
                            singleton: item.singleton,
                            included: item.included,
                        })
                        .collect(),
                ),
            },
            bids: self
                .bids
                .into_iter()
                .map(|bid| Bid {
                    bid_id: bid.bid_id,
                    bidder_id: bid.bidder_id,
                    amount: Money::from_ten_thousandths(bid.amount),
                    at: bid.at,
                })
                .collect(),
            bids_final: self.bids_final,
        })
    }
}
