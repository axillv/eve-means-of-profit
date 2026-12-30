//! A character's contracts, and what the open ones add to net worth.
//!
//! EVE gives assets, wallet and contracts at different ages. A contract's goods and ISK count only
//! once the older of the two lists no longer holds them, so nothing is counted twice.
#![deny(
    clippy::arithmetic_side_effects,
    clippy::float_arithmetic,
    clippy::as_conversions,
    clippy::integer_division
)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::industry::TypeId;
use crate::money::Money;
use crate::volume::Volume;

/// What a contract is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ContractKind {
    ItemExchange,
    Auction,
    Courier,
    Loan,
    Unknown,
}

impl ContractKind {
    pub const ALL: [Self; 5] = [
        Self::ItemExchange,
        Self::Auction,
        Self::Courier,
        Self::Loan,
        Self::Unknown,
    ];

    /// The name EVE uses for it.
    pub fn name(self) -> &'static str {
        match self {
            Self::ItemExchange => "item_exchange",
            Self::Auction => "auction",
            Self::Courier => "courier",
            Self::Loan => "loan",
            Self::Unknown => "unknown",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    /// Whether goods change hands for ISK or other goods.
    fn trades_goods(self) -> bool {
        matches!(self, Self::ItemExchange | Self::Auction)
    }
}

/// Where a contract stands. An expired contract is still `Outstanding`: EVE has no state for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ContractStatus {
    Outstanding,
    InProgress,
    FinishedIssuer,
    FinishedContractor,
    Finished,
    Cancelled,
    Rejected,
    Failed,
    Deleted,
    Reversed,
}

impl ContractStatus {
    pub const ALL: [Self; 10] = [
        Self::Outstanding,
        Self::InProgress,
        Self::FinishedIssuer,
        Self::FinishedContractor,
        Self::Finished,
        Self::Cancelled,
        Self::Rejected,
        Self::Failed,
        Self::Deleted,
        Self::Reversed,
    ];

    /// The name EVE uses for it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Outstanding => "outstanding",
            Self::InProgress => "in_progress",
            Self::FinishedIssuer => "finished_issuer",
            Self::FinishedContractor => "finished_contractor",
            Self::Finished => "finished",
            Self::Cancelled => "cancelled",
            Self::Rejected => "rejected",
            Self::Failed => "failed",
            Self::Deleted => "deleted",
            Self::Reversed => "reversed",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|status| status.name() == name)
    }

    /// Whether it is still waiting to be accepted or delivered.
    pub fn is_live(self) -> bool {
        matches!(self, Self::Outstanding | Self::InProgress)
    }

    /// Whether both sides got what the contract promised.
    pub fn is_finished(self) -> bool {
        matches!(
            self,
            Self::FinishedIssuer | Self::FinishedContractor | Self::Finished
        )
    }
}

/// Who may accept a contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Availability {
    Public,
    Personal,
    Corporation,
    Alliance,
}

impl Availability {
    pub const ALL: [Self; 4] = [
        Self::Public,
        Self::Personal,
        Self::Corporation,
        Self::Alliance,
    ];

    /// The name EVE uses for it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Personal => "personal",
            Self::Corporation => "corporation",
            Self::Alliance => "alliance",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|who| who.name() == name)
    }
}

/// One stack of a contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractItem {
    pub record_id: i64,
    pub type_id: TypeId,
    pub quantity: u64,
    /// EVE's own number: -1 for an unstackable item or a blueprint original, -2 for a blueprint copy.
    pub raw_quantity: Option<i64>,
    pub singleton: bool,
    /// True when the issuer hands it over, false when the issuer asks for it.
    pub included: bool,
}

/// What is known about a contract's items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContractItems {
    /// Not read yet; the next refresh asks for them.
    Unread,
    /// EVE does not give them: courier packages, and contracts it refuses to open.
    NotGiven,
    Read(Vec<ContractItem>),
}

impl ContractItems {
    /// The items, or none when they are not known.
    pub fn list(&self) -> &[ContractItem] {
        match self {
            Self::Read(items) => items,
            Self::Unread | Self::NotGiven => &[],
        }
    }
}

/// One bid on an auction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bid {
    pub bid_id: i64,
    pub bidder_id: i64,
    pub amount: Money,
    pub at: i64,
}

/// One contract as EVE lists it for a character. Times are Unix seconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contract {
    pub contract_id: i64,
    pub kind: ContractKind,
    pub status: ContractStatus,
    pub availability: Availability,
    pub issuer_id: i64,
    pub issuer_corporation_id: i64,
    /// The character, corporation or alliance it is offered to; 0 when public.
    pub assignee_id: i64,
    /// Who accepted it; 0 while nobody has.
    pub acceptor_id: i64,
    /// Issued on behalf of the issuer's corporation.
    pub for_corporation: bool,
    pub title: Option<String>,
    /// What the acceptor pays the issuer; an auction's starting bid.
    pub price: Option<Money>,
    /// What the issuer pays the acceptor. EVE takes it from the issuer's wallet at issue.
    pub reward: Option<Money>,
    /// What a hauler locks until the goods are delivered.
    pub collateral: Option<Money>,
    /// The price that ends an auction at once.
    pub buyout: Option<Money>,
    pub volume: Option<Volume>,
    pub days_to_complete: Option<u32>,
    pub start_location_id: Option<i64>,
    pub end_location_id: Option<i64>,
    pub issued: i64,
    pub expires: i64,
    pub accepted: Option<i64>,
    pub completed: Option<i64>,
    /// When EVE last listed it as open or under way; `None` when the app only saw it ended.
    pub last_open: Option<i64>,
    pub items: ContractItems,
    pub bids: Vec<Bid>,
    /// The bids were read after the auction ended, so they need no other read.
    pub bids_final: bool,
}

impl Contract {
    fn highest_bid(&self) -> Option<&Bid> {
        self.bids.iter().max_by_key(|bid| bid.amount)
    }

    /// What the goods are offered for: the highest bid of an auction, or its starting bid while
    /// there is none; the price of any other contract. `None` when it is 0 or not given.
    pub fn asking(&self) -> Option<Money> {
        let highest = self.highest_bid().map(|bid| bid.amount);
        let asked = match self.kind {
            ContractKind::Auction => highest.or(self.price),
            ContractKind::ItemExchange
            | ContractKind::Courier
            | ContractKind::Loan
            | ContractKind::Unknown => self.price,
        };
        asked.filter(|amount| *amount > Money::ZERO)
    }
}

/// When EVE made the asset list and the wallet balance the contracts are counted beside; `None`
/// when that kind was never read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadTimes {
    pub assets: Option<i64>,
    pub wallet: Option<i64>,
}

/// What a character's contracts add to net worth, and how they correct an older asset list.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Counted {
    /// Asking prices of the goods on open contracts, and the ISK offered on them.
    pub isk: Money,
    /// Goods on open contracts that ask for no ISK: these count at their own price.
    pub items: BTreeMap<TypeId, u64>,
    /// Collateral of the couriers sent, which stands in for their goods, and of those carried.
    pub collateral: Money,
    /// Goods received that the asset list does not show yet.
    pub received: BTreeMap<TypeId, u64>,
    /// Goods handed over that the asset list still shows.
    pub given: BTreeMap<TypeId, u64>,
    /// ISK that has moved since the wallet was read: above zero when it is still to show there,
    /// below zero when the wallet still holds what was paid.
    pub wallet: Money,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContractsTooLarge;

impl fmt::Display for ContractsTooLarge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the contracts are too large to add up")
    }
}

impl std::error::Error for ContractsTooLarge {}

/// Counts the contracts of `character`. Contracts it made for its corporation, and offers it has
/// not accepted, add nothing.
pub fn count(
    contracts: &[Contract],
    character: i64,
    times: ReadTimes,
) -> Result<Counted, ContractsTooLarge> {
    let mut counted = Counted::default();
    for contract in contracts {
        let issuer = contract.issuer_id == character && !contract.for_corporation;
        let acceptor = contract.acceptor_id == character;
        if issuer {
            count_issuer(&mut counted, contract, times)?;
        }
        if acceptor {
            count_acceptor(&mut counted, contract, times)?;
        }
    }
    Ok(counted)
}

/// Whether a list read at `read` already shows what happened at `at`. One that was never read holds
/// nothing, so there is nothing to correct in it.
fn shows(read: Option<i64>, at: i64) -> bool {
    read.is_none_or(|read| read >= at)
}

/// Whether a list read at `read` shows the end of the contract. Without an end time from EVE, a
/// list from when the contract was still listed as open does not.
fn shows_end(read: Option<i64>, contract: &Contract) -> bool {
    match (contract.completed, contract.last_open) {
        (Some(completed), _) => shows(read, completed),
        (None, Some(open)) => read.is_none_or(|read| read > open),
        (None, None) => true,
    }
}

fn count_issuer(
    counted: &mut Counted,
    contract: &Contract,
    times: ReadTimes,
) -> Result<(), ContractsTooLarge> {
    let goods_gone = shows(times.assets, contract.issued);
    let reward_gone = shows(times.wallet, contract.issued);
    let assets_end = shows_end(times.assets, contract);
    let wallet_end = shows_end(times.wallet, contract);
    let courier = contract.kind == ContractKind::Courier;
    match contract.status {
        ContractStatus::Outstanding => {
            if goods_gone {
                count_offered(counted, contract)?;
            }
            if reward_gone {
                add(&mut counted.isk, contract.reward)?;
            }
        }
        ContractStatus::InProgress => {
            if courier && goods_gone {
                add(&mut counted.collateral, contract.collateral)?;
            }
            if !reward_gone {
                take(&mut counted.wallet, contract.reward)?;
            }
        }
        ContractStatus::Finished
        | ContractStatus::FinishedIssuer
        | ContractStatus::FinishedContractor => {
            if courier && goods_gone && !assets_end {
                add(&mut counted.collateral, contract.collateral)?;
            }
            if contract.kind.trades_goods() {
                settle(counted, contract, false, !assets_end, !goods_gone)?;
                if !wallet_end {
                    add(&mut counted.wallet, contract.asking())?;
                }
            }
            if !reward_gone {
                take(&mut counted.wallet, contract.reward)?;
            }
        }
        // The hauler's collateral takes the place of the goods, and the reward comes back.
        ContractStatus::Failed => {
            if !wallet_end {
                add(&mut counted.wallet, contract.collateral)?;
                if reward_gone {
                    add(&mut counted.wallet, contract.reward)?;
                }
            }
        }
        // The goods and the reward come back.
        ContractStatus::Cancelled
        | ContractStatus::Rejected
        | ContractStatus::Deleted
        | ContractStatus::Reversed => {
            if goods_gone && !assets_end {
                if courier {
                    add(&mut counted.collateral, contract.collateral)?;
                }
                if contract.kind.trades_goods() {
                    for item in contract.items.list().iter().filter(|item| item.included) {
                        add_units(&mut counted.received, item)?;
                    }
                }
            }
            if reward_gone && !wallet_end {
                add(&mut counted.wallet, contract.reward)?;
            }
        }
    }
    Ok(())
}

fn count_acceptor(
    counted: &mut Counted,
    contract: &Contract,
    times: ReadTimes,
) -> Result<(), ContractsTooLarge> {
    let courier = contract.kind == ContractKind::Courier;
    let locked = shows(times.wallet, contract.accepted.unwrap_or(contract.issued));
    let wallet_end = shows_end(times.wallet, contract);
    match contract.status {
        ContractStatus::InProgress => {
            if courier && locked {
                add(&mut counted.collateral, contract.collateral)?;
            }
        }
        ContractStatus::Finished
        | ContractStatus::FinishedIssuer
        | ContractStatus::FinishedContractor => {
            if courier && locked && !wallet_end {
                add(&mut counted.wallet, contract.collateral)?;
            }
            if contract.kind.trades_goods() {
                let behind = !shows_end(times.assets, contract);
                settle(counted, contract, true, behind, behind)?;
                // EVE takes a bid from the wallet when it is made, not when the auction ends.
                let paid = match contract.highest_bid() {
                    Some(bid) if contract.kind == ContractKind::Auction => {
                        shows(times.wallet, bid.at)
                    }
                    Some(_) | None => wallet_end,
                };
                if !paid {
                    take(&mut counted.wallet, contract.asking())?;
                }
            }
            if !wallet_end {
                add(&mut counted.wallet, contract.reward)?;
            }
        }
        // A failed courier costs the hauler the collateral.
        ContractStatus::Failed => {
            if courier && !locked {
                take(&mut counted.wallet, contract.collateral)?;
            }
        }
        ContractStatus::Outstanding
        | ContractStatus::Cancelled
        | ContractStatus::Rejected
        | ContractStatus::Deleted
        | ContractStatus::Reversed => {}
    }
    Ok(())
}

/// One character's contract list and when EVE made it.
#[derive(Debug, Clone, Copy)]
pub struct ContractList<'a> {
    pub at: i64,
    pub contracts: &'a [Contract],
}

/// The newest copy of each contract over every own character. Two of them can share a contract, and
/// their lists are read at different times.
pub fn newest<'a>(
    lists: impl IntoIterator<Item = ContractList<'a>>,
) -> BTreeMap<i64, (i64, &'a Contract)> {
    let mut newest: BTreeMap<i64, (i64, &Contract)> = BTreeMap::new();
    for list in lists {
        for contract in list.contracts {
            let held = newest
                .entry(contract.contract_id)
                .or_insert((list.at, contract));
            if list.at > held.0 {
                *held = (list.at, contract);
            }
        }
    }
    newest
}

/// The contracts of `character` as the newest copies show them. A contract its own list is too old
/// to hold, but another own character's list has, is added when it is a side of it.
pub fn up_to_date(
    list: ContractList<'_>,
    character: i64,
    newest: &BTreeMap<i64, (i64, &Contract)>,
) -> Vec<Contract> {
    let mut own = list.contracts.to_vec();
    for contract in &mut own {
        catch_up(contract, list.at, newest);
    }
    let held: BTreeSet<i64> = own.iter().map(|contract| contract.contract_id).collect();
    own.extend(
        newest
            .values()
            .filter(|(at, contract)| {
                *at > list.at
                    && !held.contains(&contract.contract_id)
                    && (contract.issuer_id == character || contract.acceptor_id == character)
            })
            .map(|(_, contract)| (*contract).clone()),
    );
    own
}

/// Brings a contract listed at `at` up to a newer copy of it: its state, who accepted it and when.
/// Returns whether that changed anything.
pub fn catch_up(
    contract: &mut Contract,
    at: i64,
    newest: &BTreeMap<i64, (i64, &Contract)>,
) -> bool {
    let Some((newer_at, newer)) = newest.get(&contract.contract_id) else {
        return false;
    };
    if *newer_at <= at || newer.status == contract.status {
        return false;
    }
    contract.status = newer.status;
    contract.acceptor_id = newer.acceptor_id;
    contract.accepted = newer.accepted;
    contract.completed = newer.completed;
    contract.last_open = contract.last_open.max(newer.last_open);
    if newer.bids.len() > contract.bids.len() {
        contract.bids.clone_from(&newer.bids);
    }
    true
}

/// The goods the issuer has put up on an open contract.
fn count_offered(counted: &mut Counted, contract: &Contract) -> Result<(), ContractsTooLarge> {
    if contract.kind == ContractKind::Courier {
        return add(&mut counted.collateral, contract.collateral);
    }
    if !contract.kind.trades_goods() {
        return Ok(());
    }
    if let Some(asking) = contract.asking() {
        return add(&mut counted.isk, Some(asking));
    }
    for item in contract.items.list().iter().filter(|item| item.included) {
        add_units(&mut counted.items, item)?;
    }
    Ok(())
}

/// Corrects an asset list that is older than a finished trade. `takes` is the value of `included`
/// for the goods this side received; `add_received` and `drop_given` say whether the list is still
/// missing them, or still shows the ones it gave.
fn settle(
    counted: &mut Counted,
    contract: &Contract,
    takes: bool,
    add_received: bool,
    drop_given: bool,
) -> Result<(), ContractsTooLarge> {
    for item in contract.items.list() {
        if item.included == takes {
            if add_received {
                add_units(&mut counted.received, item)?;
            }
        } else if drop_given {
            add_units(&mut counted.given, item)?;
        }
    }
    Ok(())
}

fn add(sum: &mut Money, amount: Option<Money>) -> Result<(), ContractsTooLarge> {
    if let Some(amount) = amount {
        *sum = sum.checked_add(amount).ok_or(ContractsTooLarge)?;
    }
    Ok(())
}

fn take(sum: &mut Money, amount: Option<Money>) -> Result<(), ContractsTooLarge> {
    if let Some(amount) = amount {
        *sum = sum.checked_sub(amount).ok_or(ContractsTooLarge)?;
    }
    Ok(())
}

fn add_units(
    units: &mut BTreeMap<TypeId, u64>,
    item: &ContractItem,
) -> Result<(), ContractsTooLarge> {
    let sum = units.entry(item.type_id).or_insert(0);
    *sum = sum.checked_add(item.quantity).ok_or(ContractsTooLarge)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: i64 = 90_000_001;
    const OTHER: i64 = 90_000_002;
    const GILA: TypeId = 17_715;
    const TRITANIUM: TypeId = 34;
    const ISSUED: i64 = 1_000;
    const ACCEPTED: i64 = 2_000;
    const COMPLETED: i64 = 3_000;
    const FRESH: ReadTimes = ReadTimes {
        assets: Some(10_000),
        wallet: Some(10_000),
    };

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("test amount")
    }

    fn item(type_id: TypeId, quantity: u64, included: bool) -> ContractItem {
        ContractItem {
            record_id: i64::from(type_id),
            type_id,
            quantity,
            raw_quantity: None,
            singleton: false,
            included,
        }
    }

    fn contract(kind: ContractKind, status: ContractStatus) -> Contract {
        Contract {
            contract_id: 1,
            kind,
            status,
            availability: Availability::Public,
            issuer_id: ME,
            issuer_corporation_id: 98_000_001,
            assignee_id: 0,
            acceptor_id: 0,
            for_corporation: false,
            title: None,
            price: None,
            reward: None,
            collateral: None,
            buyout: None,
            volume: None,
            days_to_complete: None,
            start_location_id: None,
            end_location_id: None,
            issued: ISSUED,
            expires: 100_000,
            accepted: None,
            completed: None,
            last_open: None,
            items: ContractItems::Unread,
            bids: Vec::new(),
            bids_final: false,
        }
    }

    /// A Gila put up for 240M.
    fn sale(status: ContractStatus) -> Contract {
        Contract {
            price: Some(isk("240,000,000.00")),
            items: ContractItems::Read(vec![item(GILA, 1, true)]),
            ..contract(ContractKind::ItemExchange, status)
        }
    }

    fn sold() -> Contract {
        Contract {
            acceptor_id: OTHER,
            accepted: Some(COMPLETED),
            completed: Some(COMPLETED),
            ..sale(ContractStatus::Finished)
        }
    }

    fn courier(status: ContractStatus) -> Contract {
        Contract {
            reward: Some(isk("5,000,000.00")),
            collateral: Some(isk("210,000,000.00")),
            items: ContractItems::NotGiven,
            ..contract(ContractKind::Courier, status)
        }
    }

    fn counted(contract: Contract, times: ReadTimes) -> Counted {
        count(&[contract], ME, times).expect("counts")
    }

    fn at(assets: i64, wallet: i64) -> ReadTimes {
        ReadTimes {
            assets: Some(assets),
            wallet: Some(wallet),
        }
    }

    #[test]
    fn an_open_sale_counts_its_asking_price() {
        let sums = counted(sale(ContractStatus::Outstanding), FRESH);
        assert_eq!(
            sums,
            Counted {
                isk: isk("240,000,000.00"),
                ..Counted::default()
            }
        );
    }

    #[test]
    fn a_sale_newer_than_the_asset_list_is_left_to_the_assets() {
        assert_eq!(
            counted(
                sale(ContractStatus::Outstanding),
                at(ISSUED - 1, ISSUED + 1)
            ),
            Counted::default()
        );
        assert_eq!(
            counted(sale(ContractStatus::Outstanding), at(ISSUED, ISSUED)).isk,
            isk("240,000,000.00")
        );
    }

    #[test]
    fn assets_never_read_cannot_be_counted_twice() {
        let times = ReadTimes {
            assets: None,
            wallet: None,
        };
        assert_eq!(
            counted(sale(ContractStatus::Outstanding), times).isk,
            isk("240,000,000.00")
        );
    }

    #[test]
    fn goods_given_away_for_nothing_count_as_goods() {
        for price in [None, Some(Money::ZERO)] {
            let gift = Contract {
                price,
                items: ContractItems::Read(vec![item(GILA, 1, true), item(TRITANIUM, 9, false)]),
                ..sale(ContractStatus::Outstanding)
            };
            assert_eq!(
                counted(gift, FRESH),
                Counted {
                    items: BTreeMap::from([(GILA, 1)]),
                    ..Counted::default()
                }
            );
        }
    }

    #[test]
    fn an_auction_counts_its_highest_bid_or_the_starting_bid() {
        let mut auction = Contract {
            price: Some(isk("150,000,000.00")),
            buyout: Some(isk("260,000,000.00")),
            ..contract(ContractKind::Auction, ContractStatus::Outstanding)
        };
        assert_eq!(counted(auction.clone(), FRESH).isk, isk("150,000,000.00"));
        auction.bids = ["155,000,000.00", "171,000,000.00", "160,000,000.00"]
            .into_iter()
            .zip(1..)
            .map(|(amount, bid_id)| Bid {
                bid_id,
                bidder_id: OTHER,
                amount: isk(amount),
                at: ISSUED,
            })
            .collect();
        assert_eq!(counted(auction, FRESH).isk, isk("171,000,000.00"));
    }

    #[test]
    fn isk_offered_for_goods_counts_once_it_has_left_the_wallet() {
        let wanted = Contract {
            reward: Some(isk("3,800,000.00")),
            items: ContractItems::Read(vec![item(TRITANIUM, 1_000_000, false)]),
            ..contract(ContractKind::ItemExchange, ContractStatus::Outstanding)
        };
        assert_eq!(
            counted(wanted.clone(), FRESH),
            Counted {
                isk: isk("3,800,000.00"),
                ..Counted::default()
            }
        );
        assert_eq!(
            counted(wanted, at(10_000, ISSUED - 1)),
            Counted::default(),
            "the wallet still holds it"
        );
    }

    #[test]
    fn a_courier_sent_counts_its_collateral_and_the_reward_until_a_hauler_accepts() {
        let open = counted(courier(ContractStatus::Outstanding), FRESH);
        assert_eq!(open.collateral, isk("210,000,000.00"));
        assert_eq!(open.isk, isk("5,000,000.00"));
        let under_way = Contract {
            acceptor_id: OTHER,
            accepted: Some(ACCEPTED),
            ..courier(ContractStatus::InProgress)
        };
        let sums = counted(under_way.clone(), FRESH);
        assert_eq!(sums.collateral, isk("210,000,000.00"));
        assert_eq!(sums.isk, Money::ZERO);
        assert_eq!(
            counted(under_way, at(ISSUED - 1, 10_000)),
            Counted::default(),
            "the goods are still in the asset list"
        );
    }

    #[test]
    fn a_courier_delivered_after_the_asset_list_still_counts_its_collateral() {
        let delivered = Contract {
            acceptor_id: OTHER,
            accepted: Some(ACCEPTED),
            completed: Some(COMPLETED),
            ..courier(ContractStatus::Finished)
        };
        assert_eq!(
            counted(delivered.clone(), at(COMPLETED - 1, 10_000)).collateral,
            isk("210,000,000.00")
        );
        assert_eq!(counted(delivered, FRESH), Counted::default());
    }

    #[test]
    fn a_courier_carried_counts_the_locked_collateral_and_no_reward() {
        let carried = Contract {
            issuer_id: OTHER,
            acceptor_id: ME,
            accepted: Some(ACCEPTED),
            ..courier(ContractStatus::InProgress)
        };
        assert_eq!(
            counted(carried.clone(), FRESH),
            Counted {
                collateral: isk("210,000,000.00"),
                ..Counted::default()
            }
        );
        assert_eq!(
            counted(carried, at(10_000, ACCEPTED - 1)),
            Counted::default(),
            "the wallet still holds the collateral"
        );
    }

    #[test]
    fn a_sale_that_ended_is_taken_out_of_an_older_asset_list() {
        assert_eq!(counted(sold(), FRESH), Counted::default());
        assert_eq!(
            counted(sold(), at(ISSUED - 1, 10_000)).given,
            BTreeMap::from([(GILA, 1)])
        );
        assert_eq!(
            counted(sold(), at(ISSUED, 10_000)),
            Counted::default(),
            "the list was made after the ship went on contract"
        );
    }

    #[test]
    fn goods_bought_count_until_the_asset_list_shows_them() {
        let bought = Contract {
            issuer_id: OTHER,
            acceptor_id: ME,
            items: ContractItems::Read(vec![item(GILA, 1, true), item(TRITANIUM, 9, false)]),
            ..sold()
        };
        let sums = counted(bought.clone(), at(COMPLETED - 1, 10_000));
        assert_eq!(sums.received, BTreeMap::from([(GILA, 1)]));
        assert_eq!(sums.given, BTreeMap::from([(TRITANIUM, 9)]));
        assert_eq!(counted(bought, FRESH), Counted::default());
    }

    #[test]
    fn goods_a_buying_contract_brought_in_count_until_the_asset_list_shows_them() {
        let filled = Contract {
            price: None,
            items: ContractItems::Read(vec![item(TRITANIUM, 1_000_000, false)]),
            ..sold()
        };
        assert_eq!(
            counted(filled, at(COMPLETED - 1, 10_000)).received,
            BTreeMap::from([(TRITANIUM, 1_000_000)])
        );
    }

    #[test]
    fn offers_corporation_contracts_and_ended_contracts_add_nothing() {
        let offered = Contract {
            issuer_id: OTHER,
            assignee_id: ME,
            reward: Some(isk("5.00")),
            ..sale(ContractStatus::Outstanding)
        };
        assert_eq!(counted(offered, FRESH), Counted::default());
        let corporation = Contract {
            for_corporation: true,
            ..sale(ContractStatus::Outstanding)
        };
        assert_eq!(counted(corporation, FRESH), Counted::default());
        for status in [
            ContractStatus::Cancelled,
            ContractStatus::Rejected,
            ContractStatus::Failed,
            ContractStatus::Deleted,
            ContractStatus::Reversed,
        ] {
            assert_eq!(
                counted(courier(status), FRESH),
                Counted::default(),
                "{status:?}"
            );
        }
    }

    #[test]
    fn goods_on_a_cancelled_contract_come_back_at_once() {
        for status in [
            ContractStatus::Cancelled,
            ContractStatus::Rejected,
            ContractStatus::Deleted,
        ] {
            let ended = Contract {
                last_open: Some(COMPLETED),
                reward: Some(isk("5.00")),
                ..sale(status)
            };
            let sums = counted(ended.clone(), at(COMPLETED, COMPLETED));
            assert_eq!(sums.received, BTreeMap::from([(GILA, 1)]), "{status:?}");
            assert_eq!(sums.wallet, isk("5.00"), "{status:?}");
            assert_eq!(sums.isk, Money::ZERO, "{status:?}");
            assert_eq!(
                counted(ended.clone(), at(COMPLETED + 1, COMPLETED + 1)),
                Counted::default(),
                "{status:?}: newer lists show it"
            );
            assert_eq!(
                counted(ended, at(ISSUED - 1, ISSUED - 1)),
                Counted::default(),
                "{status:?}: the lists never missed it"
            );
        }
        let courier = Contract {
            last_open: Some(COMPLETED),
            ..courier(ContractStatus::Cancelled)
        };
        let sums = counted(courier, at(COMPLETED, COMPLETED));
        assert_eq!(sums.collateral, isk("210,000,000.00"));
        assert_eq!(sums.wallet, isk("5,000,000.00"));
    }

    #[test]
    fn cancelling_and_listing_again_keeps_the_goods_counted_once() {
        let cancelled = Contract {
            last_open: Some(COMPLETED),
            ..sale(ContractStatus::Cancelled)
        };
        let again = Contract {
            contract_id: 2,
            issued: COMPLETED + 100,
            ..sale(ContractStatus::Outstanding)
        };
        let sums = count(&[cancelled, again], ME, at(COMPLETED, 10_000)).expect("counts");
        assert_eq!(sums.received, BTreeMap::from([(GILA, 1)]));
        assert_eq!(sums.isk, Money::ZERO);
    }

    #[test]
    fn a_wallet_older_than_a_trade_is_corrected_on_both_sides() {
        let old = at(10_000, COMPLETED - 1);
        assert_eq!(counted(sold(), old).wallet, isk("240,000,000.00"));
        let bought = Contract {
            issuer_id: OTHER,
            acceptor_id: ME,
            ..sold()
        };
        assert_eq!(counted(bought, old).wallet, isk("-240,000,000.00"));
        assert_eq!(counted(sold(), FRESH).wallet, Money::ZERO);
    }

    #[test]
    fn a_winning_bid_left_the_wallet_when_it_was_made() {
        let won = Contract {
            kind: ContractKind::Auction,
            issuer_id: OTHER,
            acceptor_id: ME,
            bids: vec![Bid {
                bid_id: 1,
                bidder_id: ME,
                amount: isk("171,000,000.00"),
                at: ACCEPTED,
            }],
            ..sold()
        };
        assert_eq!(
            counted(won.clone(), at(10_000, ACCEPTED)).wallet,
            Money::ZERO
        );
        assert_eq!(
            counted(won, at(10_000, ACCEPTED - 1)).wallet,
            isk("-171,000,000.00")
        );
    }

    #[test]
    fn a_wallet_older_than_a_delivery_gets_the_collateral_and_reward() {
        let ended = |status| Contract {
            issuer_id: OTHER,
            acceptor_id: ME,
            accepted: Some(ACCEPTED),
            completed: Some(COMPLETED),
            ..courier(status)
        };
        let delivered = ended(ContractStatus::Finished);
        assert_eq!(
            counted(delivered.clone(), at(10_000, COMPLETED - 1)).wallet,
            isk("215,000,000.00")
        );
        assert_eq!(
            counted(delivered, at(10_000, ACCEPTED - 1)).wallet,
            isk("5,000,000.00"),
            "the wallet still holds the collateral"
        );
        assert_eq!(
            counted(ended(ContractStatus::Failed), at(10_000, ACCEPTED - 1)).wallet,
            isk("-210,000,000.00")
        );
        let lost = Contract {
            issuer_id: ME,
            acceptor_id: OTHER,
            ..ended(ContractStatus::Failed)
        };
        assert_eq!(
            counted(lost, at(10_000, COMPLETED - 1)).wallet,
            isk("215,000,000.00")
        );
    }

    #[test]
    fn a_senders_older_copy_follows_the_newer_one() {
        let mut sent = Contract {
            last_open: Some(ACCEPTED),
            ..sale(ContractStatus::Outstanding)
        };
        let accepted = sold();
        let lists = || {
            [ContractList {
                at: 5_000,
                contracts: std::slice::from_ref(&accepted),
            }]
        };
        assert!(!catch_up(&mut sent, 5_000, &newest(lists())), "not older");
        assert!(catch_up(&mut sent, 4_000, &newest(lists())));
        assert_eq!(
            (sent.status, sent.acceptor_id, sent.completed),
            (ContractStatus::Finished, OTHER, Some(COMPLETED))
        );
        assert_eq!(counted(sent, FRESH), Counted::default());
    }

    #[test]
    fn a_side_whose_list_is_older_than_the_contract_still_gets_its_part() {
        // Sold to an own character for 240M at COMPLETED; the buyer's lists are all older.
        let trade = sold();
        let newest = newest([ContractList {
            at: 5_000,
            contracts: std::slice::from_ref(&trade),
        }]);
        let old = |at| ContractList { at, contracts: &[] };
        let buyer = up_to_date(old(ISSUED - 1), OTHER, &newest);
        let sums = count(&buyer, OTHER, at(ISSUED - 1, ISSUED - 1)).expect("counts");
        assert_eq!(sums.received, BTreeMap::from([(GILA, 1)]));
        assert_eq!(sums.wallet, isk("-240,000,000.00"));
        let seller = up_to_date(old(ISSUED - 1), ME, &newest);
        let sums = count(&seller, ME, at(ISSUED - 1, ISSUED - 1)).expect("counts");
        assert_eq!(sums.given, BTreeMap::from([(GILA, 1)]));
        assert_eq!(sums.wallet, isk("240,000,000.00"));
        assert_eq!(up_to_date(old(ISSUED - 1), 7, &newest), [], "not a side");
        assert_eq!(up_to_date(old(5_000), OTHER, &newest), [], "not older");
    }

    #[test]
    fn an_expired_sale_still_counts() {
        let expired = Contract {
            expires: ISSUED + 1,
            ..sale(ContractStatus::Outstanding)
        };
        assert_eq!(counted(expired, FRESH).isk, isk("240,000,000.00"));
    }

    #[test]
    fn a_contract_between_two_own_characters_counts_for_its_issuer_only() {
        let offer = Contract {
            assignee_id: OTHER,
            ..sale(ContractStatus::Outstanding)
        };
        let mine = count(std::slice::from_ref(&offer), ME, FRESH).expect("issuer");
        let theirs = count(&[offer], OTHER, FRESH).expect("assignee");
        assert_eq!(mine.isk, isk("240,000,000.00"));
        assert_eq!(theirs, Counted::default());
    }

    #[test]
    fn a_sum_that_does_not_fit_is_an_error() {
        let huge = Contract {
            price: Some(Money::from_ten_thousandths(i64::MAX)),
            ..sale(ContractStatus::Outstanding)
        };
        assert_eq!(
            count(&[huge, sale(ContractStatus::Outstanding)], ME, FRESH),
            Err(ContractsTooLarge)
        );
    }

    #[test]
    fn goods_kinds_and_status_groups_report_their_bits() {
        for kind in [ContractKind::ItemExchange, ContractKind::Auction] {
            assert!(kind.trades_goods(), "{kind:?}");
        }
        for kind in [
            ContractKind::Courier,
            ContractKind::Loan,
            ContractKind::Unknown,
        ] {
            assert!(!kind.trades_goods(), "{kind:?}");
        }
        let live = [ContractStatus::Outstanding, ContractStatus::InProgress];
        let finished = [
            ContractStatus::FinishedIssuer,
            ContractStatus::FinishedContractor,
            ContractStatus::Finished,
        ];
        for status in ContractStatus::ALL {
            assert_eq!(status.is_live(), live.contains(&status), "{status:?}");
            assert_eq!(
                status.is_finished(),
                finished.contains(&status),
                "{status:?}"
            );
        }
    }

    #[test]
    fn contracts_too_large_says_what_went_wrong() {
        assert_eq!(
            ContractsTooLarge.to_string(),
            "the contracts are too large to add up"
        );
    }

    #[test]
    fn a_finished_trade_with_a_bid_that_is_not_an_auction_waits_for_the_wallet() {
        let filled = Contract {
            kind: ContractKind::ItemExchange,
            bids: vec![Bid {
                bid_id: 1,
                bidder_id: ME,
                amount: isk("240,000,000.00"),
                at: ACCEPTED,
            }],
            ..Contract {
                issuer_id: OTHER,
                acceptor_id: ME,
                accepted: Some(COMPLETED),
                completed: Some(COMPLETED),
                ..sold()
            }
        };
        assert_eq!(
            counted(filled, at(10_000, ACCEPTED)).wallet,
            isk("-240,000,000.00")
        );
    }

    #[test]
    fn a_failed_contract_only_charges_a_courier_collateral_the_wallet_still_holds() {
        let failed_courier = Contract {
            issuer_id: OTHER,
            acceptor_id: ME,
            accepted: Some(ACCEPTED),
            completed: Some(COMPLETED),
            ..courier(ContractStatus::Failed)
        };
        assert_eq!(counted(failed_courier, FRESH), Counted::default());

        let goods = Contract {
            issuer_id: OTHER,
            acceptor_id: ME,
            collateral: Some(isk("210,000,000.00")),
            accepted: Some(ACCEPTED),
            ..sale(ContractStatus::Failed)
        };
        assert_eq!(counted(goods, at(10_000, ISSUED - 1)), Counted::default());
    }

    #[test]
    fn newest_keeps_the_later_copy_and_the_first_on_a_tie() {
        let older = Contract {
            contract_id: 7,
            ..sale(ContractStatus::Outstanding)
        };
        let newer = Contract {
            contract_id: 7,
            ..sold()
        };
        let forward = newest([
            ContractList {
                at: 100,
                contracts: std::slice::from_ref(&older),
            },
            ContractList {
                at: 200,
                contracts: std::slice::from_ref(&newer),
            },
        ]);
        assert_eq!(forward[&7].0, 200);
        assert_eq!(forward[&7].1.status, ContractStatus::Finished);
        let backward = newest([
            ContractList {
                at: 200,
                contracts: std::slice::from_ref(&newer),
            },
            ContractList {
                at: 100,
                contracts: std::slice::from_ref(&older),
            },
        ]);
        assert_eq!(backward[&7].0, 200);
        assert_eq!(backward[&7].1.status, ContractStatus::Finished);
        let tie = newest([
            ContractList {
                at: 100,
                contracts: std::slice::from_ref(&older),
            },
            ContractList {
                at: 100,
                contracts: std::slice::from_ref(&newer),
            },
        ]);
        assert_eq!(tie[&7].0, 100);
        assert_eq!(tie[&7].1.status, ContractStatus::Outstanding);
    }

    #[test]
    fn catch_up_copies_bids_only_when_the_newer_copy_has_more() {
        fn copy_of(contract: &Contract) -> BTreeMap<i64, (i64, &Contract)> {
            newest([ContractList {
                at: 200,
                contracts: std::slice::from_ref(contract),
            }])
        }

        let bid = |bid_id: i64, amount: &str| Bid {
            bid_id,
            bidder_id: OTHER,
            amount: isk(amount),
            at: ISSUED,
        };
        let older = |bids: Vec<Bid>| Contract {
            contract_id: 9,
            bids,
            ..sale(ContractStatus::Outstanding)
        };
        let newer = |bids: Vec<Bid>| Contract {
            contract_id: 9,
            status: ContractStatus::Finished,
            bids,
            ..sale(ContractStatus::Outstanding)
        };

        let one = newer(vec![bid(1, "150.00")]);
        let mut old = older(Vec::new());
        assert!(catch_up(&mut old, 100, &copy_of(&one)));
        assert_eq!(old.bids, vec![bid(1, "150.00")]);

        let none = newer(Vec::new());
        let mut old = older(vec![bid(1, "150.00")]);
        assert!(catch_up(&mut old, 100, &copy_of(&none)));
        assert_eq!(old.bids, vec![bid(1, "150.00")]);

        let other = newer(vec![bid(2, "160.00")]);
        let mut old = older(vec![bid(1, "150.00")]);
        assert!(catch_up(&mut old, 100, &copy_of(&other)));
        assert_eq!(old.bids, vec![bid(1, "150.00")]);
    }

    #[test]
    fn every_name_reads_back() {
        for kind in ContractKind::ALL {
            assert_eq!(ContractKind::from_name(kind.name()), Some(kind));
        }
        for status in ContractStatus::ALL {
            assert_eq!(ContractStatus::from_name(status.name()), Some(status));
        }
        for who in Availability::ALL {
            assert_eq!(Availability::from_name(who.name()), Some(who));
        }
        assert_eq!(ContractStatus::from_name("expired"), None);
    }
}
