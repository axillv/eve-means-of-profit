//! What the Contracts page shows, worked out from the kept contracts: one line per contract as its
//! character sees it, the counts of the filter and the sums. No drawing and no reading.

use std::collections::BTreeMap;

use mop_core::contracts::{self, Contract, ContractItems, ContractKind, ContractStatus};
use mop_core::industry::TypeId;
use mop_core::money::Money;
use mop_core::volume::Volume;
use mop_store::contracts::KeptContract;

use super::data::CharacterContracts;
use crate::kit::character_filter::Pick;
use crate::markets::short_station;
use crate::wallet::model::Period;

const DAY: i64 = 86_400;

/// An amount did not fit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutOfRange;

/// The lines the filter keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Segment {
    #[default]
    All,
    Open,
    Offered,
    UnderWay,
    Ended,
}

impl Segment {
    pub const ALL: [Self; 5] = [
        Self::All,
        Self::Open,
        Self::Offered,
        Self::UnderWay,
        Self::Ended,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Open => "Open",
            Self::Offered => "Offered",
            Self::UnderWay => "Under way",
            Self::Ended => "Ended",
        }
    }
}

/// Where a contract stands for its character, in the order the page lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    Open,
    /// Someone made it out to the character, who has not accepted it.
    Offered,
    /// A courier past its delivery time.
    Overdue,
    UnderWay,
    /// Not accepted in time: its goods wait to be taken back.
    Expired,
    Finished,
    Failed,
    Rejected,
    Cancelled,
    Deleted,
    Reversed,
    /// The app can no longer see how it stands: EVE stopped listing it, or the login may not read
    /// contracts any more.
    Unlisted,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Offered => "Offered",
            Self::Overdue => "Overdue",
            Self::UnderWay => "Under way",
            Self::Expired => "Expired",
            Self::Finished => "Finished",
            Self::Failed => "Failed",
            Self::Rejected => "Rejected",
            Self::Cancelled => "Cancelled",
            Self::Deleted => "Deleted",
            Self::Reversed => "Reversed",
            Self::Unlisted => "Unlisted",
        }
    }

    pub fn segment(self) -> Segment {
        match self {
            Self::Open => Segment::Open,
            Self::Offered => Segment::Offered,
            Self::Overdue | Self::UnderWay => Segment::UnderWay,
            Self::Expired
            | Self::Finished
            | Self::Failed
            | Self::Rejected
            | Self::Cancelled
            | Self::Deleted
            | Self::Reversed
            | Self::Unlisted => Segment::Ended,
        }
    }

    /// Whether the ISK of the contract moved, or still can.
    fn has_isk(self) -> bool {
        matches!(
            self,
            Self::Open
                | Self::Offered
                | Self::Overdue
                | Self::UnderWay
                | Self::Expired
                | Self::Finished
        )
    }
}

/// What the contract is to its character.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Sell,
    Buy,
    Auction,
    Courier,
    Hauling,
    Other,
}

impl Role {
    pub fn label(self) -> &'static str {
        match self {
            Self::Sell => "Sell",
            Self::Buy => "Buy",
            Self::Auction => "Auction",
            Self::Courier => "Courier",
            Self::Hauling => "Hauling",
            Self::Other => "Other",
        }
    }
}

/// One type of item in a contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub type_id: TypeId,
    pub name: String,
    pub units: u64,
    /// What the units are worth at the app-wide price; `None` without a price.
    pub worth: Option<Money>,
    /// The issuer asks for it, rather than handing it over.
    pub asked: bool,
}

/// What follows a contract's name in grey.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note {
    None,
    Units(u64),
    /// How many more types it holds.
    More(usize),
    Volume(Volume),
}

/// One contract as its character sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// The same for as long as the contract is kept.
    pub key: u64,
    pub name: String,
    pub note: Note,
    pub icon: Option<TypeId>,
    pub title: Option<String>,
    pub role: Role,
    pub state: State,
    /// What the character gets (above zero) or pays (below zero); `None` when no ISK moves.
    pub isk: Option<Money>,
    pub collateral: Option<Money>,
    pub buyout: Option<Money>,
    /// The other side; `None` while its name is not known.
    pub with: Option<String>,
    pub place: String,
    pub place_full: String,
    /// Seconds until it expires, or until a courier is due.
    pub left: Option<i64>,
    pub issued: i64,
    pub expires: i64,
    pub ended: Option<i64>,
    pub character: String,
    pub for_corporation: bool,
    pub items: Vec<Item>,
    /// What it adds to net worth now, both parts together.
    pub counted: Money,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Model {
    pub lines: Vec<Line>,
    /// The lines of each segment, in the order of [`Segment::ALL`].
    pub counts: [usize; 5],
    /// Net worth's Contracts and Contract collateral of the ticked characters.
    /// `None` when none of them has a contract list.
    pub on_contract: Option<Money>,
    pub collateral: Option<Money>,
    pub sold: Money,
    pub bought: Money,
    /// Rewards paid for couriers sent, and earned for couriers carried.
    pub couriers: Money,
    pub hauling: Money,
}

pub struct Input<'a> {
    pub characters: &'a [CharacterContracts],
    pub pick: &'a Pick,
    pub period: Period,
    pub segment: Segment,
    pub now: i64,
    pub items: &'a BTreeMap<TypeId, String>,
    pub places: &'a BTreeMap<i64, String>,
    pub hubs: &'a BTreeMap<i64, String>,
    pub parties: &'a BTreeMap<i64, String>,
    /// The price of one unit; `None` when the app has none.
    pub price: &'a dyn Fn(TypeId) -> Option<Money>,
    /// Whether net worth values the type at its own price; it leaves blueprints out.
    pub valued: &'a dyn Fn(TypeId) -> bool,
}

/// Works out the page. Contracts that ended before the period are left out; the rest always show.
pub fn build(input: &Input<'_>) -> Result<Model, OutOfRange> {
    let mut model = Model::default();
    let start = input
        .period
        .seconds()
        .and_then(|span| input.now.checked_sub(span));
    for character in input
        .characters
        .iter()
        .filter(|character| input.pick.holds(character.listed.id))
    {
        if character.listed.listed_at.is_some() {
            model.on_contract.get_or_insert(Money::ZERO);
            model.collateral.get_or_insert(Money::ZERO);
        }
        let id = i64::try_from(character.listed.id).map_err(|_error| OutOfRange)?;
        for kept in &character.contracts {
            let line = line(input, character, id, kept, &mut model)?;
            let too_old = line
                .ended
                .zip(start)
                .is_some_and(|(ended, start)| ended <= start);
            if too_old {
                continue;
            }
            let segment = line.state.segment();
            for (count, of) in model.counts.iter_mut().zip(Segment::ALL) {
                if of == Segment::All || of == segment {
                    // One per kept contract, far below usize::MAX.
                    *count = count.saturating_add(1);
                }
            }
            if line.state == State::Finished
                && let Some(isk) = line.isk
            {
                let sum = match line.role {
                    Role::Courier => &mut model.couriers,
                    Role::Hauling => &mut model.hauling,
                    Role::Sell | Role::Buy | Role::Auction | Role::Other if isk > Money::ZERO => {
                        &mut model.sold
                    }
                    Role::Sell | Role::Buy | Role::Auction | Role::Other => &mut model.bought,
                };
                *sum = plus(*sum, size(isk)?)?;
            }
            if input.segment == Segment::All || input.segment == segment {
                model.lines.push(line);
            }
        }
    }
    // Open contracts first, the soonest to end at the top; ended ones with the latest first.
    model.lines.sort_by_key(|line| {
        let group = match line.state.segment() {
            Segment::Ended if line.state == State::Expired => 3,
            Segment::Ended => 4,
            Segment::UnderWay => 2,
            Segment::Offered => 1,
            Segment::Open | Segment::All => 0,
        };
        let time = match line.ended {
            Some(ended) => ended.checked_neg().unwrap_or(i64::MAX),
            None => line.left.unwrap_or(i64::MAX),
        };
        (group, time, line.key)
    });
    Ok(model)
}

fn line(
    input: &Input<'_>,
    character: &CharacterContracts,
    id: i64,
    kept: &KeptContract,
    model: &mut Model,
) -> Result<Line, OutOfRange> {
    let contract = &kept.contract;
    let issuer = contract.issuer_id == id;
    let role = role(contract, issuer);
    let due = due(contract);
    let listed = kept.gone_at.is_none() && character.listed.listed_at.is_some();
    let state = state(contract, listed, issuer, due, input.now);
    let counted = counted(input, character, id, kept)?;
    if let Some(sum) = &mut model.on_contract {
        *sum = plus(*sum, counted.0)?;
    }
    if let Some(sum) = &mut model.collateral {
        *sum = plus(*sum, counted.1)?;
    }
    let items = items(input, contract)?;
    let (name, note, icon) = heading(contract, &items);
    let isk = if state.has_isk() {
        isk(contract, issuer)?
    } else {
        None
    };
    let left = match state {
        State::Open | State::Offered => contract.expires.checked_sub(input.now),
        State::UnderWay => due.and_then(|due| due.checked_sub(input.now)),
        State::Overdue
        | State::Expired
        | State::Finished
        | State::Failed
        | State::Rejected
        | State::Cancelled
        | State::Deleted
        | State::Reversed
        | State::Unlisted => None,
    };
    let ended = match state {
        State::Open | State::Offered | State::UnderWay | State::Overdue => None,
        // Its goods are still out there, so it stays on the page whatever the period.
        State::Expired if issuer => None,
        State::Expired
        | State::Finished
        | State::Failed
        | State::Rejected
        | State::Cancelled
        | State::Deleted
        | State::Reversed
        | State::Unlisted => Some(
            contract
                .completed
                .unwrap_or_else(|| kept.gone_at.unwrap_or(contract.expires.min(input.now))),
        ),
    };
    let (place, place_full) = place(input, contract);
    Ok(Line {
        key: key(contract.contract_id, character.listed.id),
        name,
        note,
        icon,
        title: contract.title.clone(),
        role,
        state,
        isk,
        collateral: contract.collateral.filter(|amount| *amount > Money::ZERO),
        buyout: contract.buyout.filter(|amount| *amount > Money::ZERO),
        with: with(input, contract, issuer),
        place,
        place_full,
        left,
        issued: contract.issued,
        expires: contract.expires,
        ended,
        character: character.listed.name.clone(),
        for_corporation: contract.for_corporation && issuer,
        items,
        counted: plus(counted.0, counted.1)?,
    })
}

/// A key for the row: the contract and the character, since two own characters can share one.
fn key(contract: i64, character: u64) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    (contract, character).hash(&mut hasher);
    hasher.finish()
}

fn role(contract: &Contract, issuer: bool) -> Role {
    let offers_reward = contract.reward.is_some_and(|reward| reward > Money::ZERO);
    match contract.kind {
        ContractKind::Courier if issuer => Role::Courier,
        ContractKind::Courier => Role::Hauling,
        ContractKind::Auction => Role::Auction,
        // The issuer of a reward buys the goods; the other side sells them.
        ContractKind::ItemExchange if issuer == offers_reward => Role::Buy,
        ContractKind::ItemExchange => Role::Sell,
        ContractKind::Loan | ContractKind::Unknown => Role::Other,
    }
}

/// When a hauler must have delivered.
fn due(contract: &Contract) -> Option<i64> {
    let days = i64::from(contract.days_to_complete?);
    contract.accepted?.checked_add(days.checked_mul(DAY)?)
}

fn state(contract: &Contract, listed: bool, issuer: bool, due: Option<i64>, now: i64) -> State {
    match contract.status {
        ContractStatus::Outstanding | ContractStatus::InProgress if !listed => State::Unlisted,
        ContractStatus::Outstanding if now >= contract.expires => State::Expired,
        ContractStatus::Outstanding if issuer => State::Open,
        ContractStatus::Outstanding => State::Offered,
        ContractStatus::InProgress if due.is_some_and(|due| now >= due) => State::Overdue,
        ContractStatus::InProgress => State::UnderWay,
        ContractStatus::FinishedIssuer
        | ContractStatus::FinishedContractor
        | ContractStatus::Finished => State::Finished,
        ContractStatus::Cancelled => State::Cancelled,
        ContractStatus::Rejected => State::Rejected,
        ContractStatus::Failed => State::Failed,
        ContractStatus::Deleted => State::Deleted,
        ContractStatus::Reversed => State::Reversed,
    }
}

/// What the character gets less what it pays.
fn isk(contract: &Contract, issuer: bool) -> Result<Option<Money>, OutOfRange> {
    let to_issuer = contract.asking().unwrap_or(Money::ZERO);
    let to_acceptor = contract.reward.unwrap_or(Money::ZERO);
    let (gets, pays) = if issuer {
        (to_issuer, to_acceptor)
    } else {
        (to_acceptor, to_issuer)
    };
    let net = gets.checked_sub(pays).ok_or(OutOfRange)?;
    Ok(Some(net).filter(|net| *net != Money::ZERO))
}

/// What the contract adds to net worth now: Contracts, then Contract collateral. One EVE no
/// longer lists adds nothing, as in the recorded points.
fn counted(
    input: &Input<'_>,
    character: &CharacterContracts,
    id: i64,
    kept: &KeptContract,
) -> Result<(Money, Money), OutOfRange> {
    if kept.gone_at.is_some() || character.listed.listed_at.is_none() {
        return Ok((Money::ZERO, Money::ZERO));
    }
    let counted = contracts::count(
        std::slice::from_ref(&kept.contract),
        id,
        character.listed.times,
    )
    .map_err(|_error| OutOfRange)?;
    let mut sum = counted.isk;
    for (type_id, units) in counted.items {
        if (input.valued)(type_id)
            && let Some(price) = (input.price)(type_id)
        {
            sum = plus(sum, price.checked_mul_qty(units).ok_or(OutOfRange)?)?;
        }
    }
    Ok((sum, counted.collateral))
}

/// The contract's items, one per type and side, the most valuable first.
fn items(input: &Input<'_>, contract: &Contract) -> Result<Vec<Item>, OutOfRange> {
    let mut units: BTreeMap<(bool, TypeId), u64> = BTreeMap::new();
    for item in contract.items.list() {
        let sum = units.entry((!item.included, item.type_id)).or_insert(0);
        *sum = sum.checked_add(item.quantity).ok_or(OutOfRange)?;
    }
    let mut items = Vec::with_capacity(units.len());
    for ((asked, type_id), units) in units {
        let worth = match (input.price)(type_id) {
            Some(price) => Some(price.checked_mul_qty(units).ok_or(OutOfRange)?),
            None => None,
        };
        items.push(Item {
            type_id,
            name: input
                .items
                .get(&type_id)
                .cloned()
                .unwrap_or_else(|| format!("Type {type_id}")),
            units,
            worth,
            asked,
        });
    }
    items.sort_by(|a, b| {
        a.asked
            .cmp(&b.asked)
            .then(b.worth.cmp(&a.worth))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(items)
}

/// The name a contract goes by, what follows it in grey, and its picture.
fn heading(contract: &Contract, items: &[Item]) -> (String, Note, Option<TypeId>) {
    if contract.kind == ContractKind::Courier {
        let note = contract.volume.map_or(Note::None, Note::Volume);
        return ("Courier".to_owned(), note, None);
    }
    let Some(first) = items.first() else {
        let name = match (&contract.title, &contract.items) {
            (Some(title), _) => title.clone(),
            (None, ContractItems::Unread) => "Items not read yet".to_owned(),
            (None, ContractItems::NotGiven | ContractItems::Read(_)) => "No items".to_owned(),
        };
        return (name, Note::None, None);
    };
    let note = match items.len() {
        1 if first.units > 1 => Note::Units(first.units),
        1 => Note::None,
        // At least two here, so one can be taken off.
        many => Note::More(many.saturating_sub(1)),
    };
    (first.name.clone(), note, Some(first.type_id))
}

fn with(input: &Input<'_>, contract: &Contract, issuer: bool) -> Option<String> {
    let id = if !issuer && contract.for_corporation {
        contract.issuer_corporation_id
    } else if !issuer {
        contract.issuer_id
    } else if contract.acceptor_id > 0 {
        contract.acceptor_id
    } else {
        contract.assignee_id
    };
    if id == 0 {
        return Some("Public".to_owned());
    }
    input.parties.get(&id).cloned()
}

fn place(input: &Input<'_>, contract: &Contract) -> (String, String) {
    let full = |id: i64| {
        input
            .places
            .get(&id)
            .cloned()
            .unwrap_or_else(|| id.to_string())
    };
    let short = |id: i64| {
        input
            .hubs
            .get(&id)
            .cloned()
            .unwrap_or_else(|| short_station(&full(id)))
    };
    let from = contract.start_location_id;
    let to = contract
        .end_location_id
        .filter(|to| contract.kind == ContractKind::Courier && Some(*to) != from);
    match (from, to) {
        (Some(from), Some(to)) => (
            format!("{} to {}", short(from), short(to)),
            format!("{} to {}", full(from), full(to)),
        ),
        (Some(at), None) | (None, Some(at)) => (short(at), full(at)),
        (None, None) => (String::new(), String::new()),
    }
}

fn plus(sum: Money, amount: Money) -> Result<Money, OutOfRange> {
    sum.checked_add(amount).ok_or(OutOfRange)
}

/// The amount without its sign.
fn size(amount: Money) -> Result<Money, OutOfRange> {
    amount
        .ten_thousandths()
        .checked_abs()
        .map(Money::from_ten_thousandths)
        .ok_or(OutOfRange)
}

/// `12d 4h`, `22h`, `45m`; the largest two units from a day up.
pub fn left_text(seconds: i64) -> String {
    let seconds = seconds.max(0);
    let (days, hours, minutes) = (seconds / DAY, seconds % DAY / 3_600, seconds % 3_600 / 60);
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h")
    } else {
        format!("{minutes}m")
    }
}

#[cfg(test)]
mod tests {
    use mop_core::contracts::{Availability, Bid, ContractItem, ReadTimes};

    use super::super::data::Listed;
    use super::*;

    const KESSA: u64 = 90_000_001;
    const TAMO: u64 = 90_000_002;
    const VARR: i64 = 90_000_003;
    const NOW: i64 = 1_800_000_000;
    const JITA: i64 = 60_003_760;
    const AMAMAKE: i64 = 60_004_816;
    const GILA: TypeId = 17_715;
    const DRAKE: TypeId = 24_698;
    const LAUNCHER: TypeId = 2_410;
    const TRITANIUM: TypeId = 34;
    const BLUEPRINT: TypeId = 681;

    fn isk_of(text: &str) -> Money {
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

    fn contract(id: i64, kind: ContractKind, status: ContractStatus) -> Contract {
        Contract {
            contract_id: id,
            kind,
            status,
            availability: Availability::Public,
            issuer_id: 90_000_001,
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
            start_location_id: Some(JITA),
            end_location_id: Some(JITA),
            issued: NOW - DAY,
            expires: NOW + 12 * DAY + 4 * 3_600,
            accepted: None,
            completed: None,
            last_open: None,
            items: ContractItems::NotGiven,
            bids: Vec::new(),
            bids_final: false,
        }
    }

    fn sale(id: i64, status: ContractStatus) -> Contract {
        Contract {
            price: Some(isk_of("240,000,000.00")),
            items: ContractItems::Read(vec![item(GILA, 1, true)]),
            ..contract(id, ContractKind::ItemExchange, status)
        }
    }

    fn courier(id: i64, status: ContractStatus) -> Contract {
        Contract {
            reward: Some(isk_of("5,000,000.00")),
            collateral: Some(isk_of("210,000,000.00")),
            volume: Some(Volume::from_ten_thousandths(101_000_000)),
            end_location_id: Some(AMAMAKE),
            days_to_complete: Some(3),
            ..contract(id, ContractKind::Courier, status)
        }
    }

    fn kept(contract: Contract) -> KeptContract {
        KeptContract {
            contract,
            first_seen: NOW - DAY,
            gone_at: None,
        }
    }

    fn of(id: u64, name: &str, contracts: Vec<KeptContract>) -> CharacterContracts {
        CharacterContracts {
            listed: Listed {
                id,
                name: name.to_owned(),
                times: ReadTimes {
                    assets: Some(NOW),
                    wallet: Some(NOW),
                },
                listed_at: Some(NOW),
            },
            contracts,
        }
    }

    fn built(characters: &[CharacterContracts], pick: &Pick, period: Period) -> Model {
        let items = BTreeMap::from([
            (GILA, "Gila".to_owned()),
            (DRAKE, "Drake".to_owned()),
            (LAUNCHER, "Heavy Missile Launcher II".to_owned()),
            (TRITANIUM, "Tritanium".to_owned()),
            (BLUEPRINT, "Rifter Blueprint".to_owned()),
        ]);
        let places = BTreeMap::from([
            (
                JITA,
                "Jita IV - Moon 4 - Caldari Navy Assembly Plant".to_owned(),
            ),
            (
                AMAMAKE,
                "Amamake VI - Moon 2 - Expert Distribution".to_owned(),
            ),
        ]);
        let hubs = BTreeMap::from([(AMAMAKE, "Amamake".to_owned())]);
        let parties = BTreeMap::from([
            (VARR, "Varr Oksaen".to_owned()),
            (90_000_001, "Kessa Dorn".to_owned()),
            (90_000_002, "Tamo Rhul".to_owned()),
        ]);
        let price = |type_id: TypeId| match type_id {
            GILA => Some(isk_of("203,300,000.00")),
            DRAKE => Some(isk_of("47,820,000.00")),
            LAUNCHER => Some(isk_of("963,200.00")),
            TRITANIUM => Some(isk_of("3.62")),
            BLUEPRINT => Some(isk_of("1,000,000.00")),
            _ => None,
        };
        build(&Input {
            characters,
            pick,
            period,
            segment: Segment::All,
            now: NOW,
            items: &items,
            places: &places,
            hubs: &hubs,
            parties: &parties,
            price: &price,
            valued: &|type_id| type_id != BLUEPRINT,
        })
        .expect("builds")
    }

    fn one(contract: Contract) -> Line {
        let characters = [of(KESSA, "Kessa Dorn", vec![kept(contract)])];
        built(&characters, &Pick::All, Period::All)
            .lines
            .into_iter()
            .next()
            .expect("one line")
    }

    #[test]
    fn an_open_sale_shows_its_price_place_and_time_left() {
        let line = one(sale(1, ContractStatus::Outstanding));
        assert_eq!((line.role, line.state), (Role::Sell, State::Open));
        assert_eq!(line.isk, Some(isk_of("240,000,000.00")));
        assert_eq!((line.name.as_str(), line.note), ("Gila", Note::None));
        assert_eq!(line.with.as_deref(), Some("Public"));
        assert_eq!(line.place, "Jita 4-4");
        assert_eq!(line.left.map(left_text).as_deref(), Some("12d 4h"));
        assert_eq!(line.counted, isk_of("240,000,000.00"));
    }

    #[test]
    fn a_buying_contract_pays_and_its_other_side_sells() {
        let wanted = Contract {
            price: None,
            reward: Some(isk_of("3,800,000.00")),
            items: ContractItems::Read(vec![item(TRITANIUM, 1_000_000, false)]),
            ..sale(1, ContractStatus::Outstanding)
        };
        let mine = one(wanted.clone());
        assert_eq!((mine.role, mine.note), (Role::Buy, Note::Units(1_000_000)));
        assert_eq!(mine.isk, Some(isk_of("-3,800,000.00")));
        let theirs = one(Contract {
            issuer_id: VARR,
            assignee_id: 90_000_001,
            ..wanted
        });
        assert_eq!((theirs.role, theirs.state), (Role::Sell, State::Offered));
        assert_eq!(theirs.isk, Some(isk_of("3,800,000.00")));
        assert_eq!(theirs.with.as_deref(), Some("Varr Oksaen"));
        assert_eq!(theirs.counted, Money::ZERO);
    }

    #[test]
    fn a_courier_is_hauling_for_the_one_who_carries_it() {
        let under_way = Contract {
            acceptor_id: VARR,
            accepted: Some(NOW - DAY),
            ..courier(1, ContractStatus::InProgress)
        };
        let sent = one(under_way.clone());
        assert_eq!((sent.role, sent.state), (Role::Courier, State::UnderWay));
        assert_eq!(sent.isk, Some(isk_of("-5,000,000.00")));
        assert_eq!(sent.place, "Jita 4-4 to Amamake");
        assert_eq!(sent.left, Some(2 * DAY));
        assert_eq!(sent.counted, isk_of("210,000,000.00"));
        let carried = one(Contract {
            issuer_id: VARR,
            acceptor_id: 90_000_001,
            accepted: Some(NOW - 4 * DAY),
            ..under_way
        });
        assert_eq!(
            (carried.role, carried.state),
            (Role::Hauling, State::Overdue)
        );
        assert_eq!(carried.isk, Some(isk_of("5,000,000.00")));
        assert_eq!(carried.left, None);
    }

    #[test]
    fn a_fitted_ship_lists_its_items_with_the_most_valuable_first() {
        let auction = Contract {
            price: Some(isk_of("50,000,000.00")),
            bids: vec![Bid {
                bid_id: 1,
                bidder_id: VARR,
                amount: isk_of("58,000,000.00"),
                at: NOW,
            }],
            items: ContractItems::Read(vec![
                ContractItem {
                    record_id: 1,
                    ..item(LAUNCHER, 4, true)
                },
                ContractItem {
                    record_id: 2,
                    ..item(LAUNCHER, 2, true)
                },
                item(DRAKE, 1, true),
            ]),
            ..contract(1, ContractKind::Auction, ContractStatus::Outstanding)
        };
        let line = one(auction);
        assert_eq!((line.name.as_str(), line.note), ("Drake", Note::More(1)));
        assert_eq!(line.isk, Some(isk_of("58,000,000.00")));
        let found: Vec<(&str, u64, Option<Money>)> = line
            .items
            .iter()
            .map(|item| (item.name.as_str(), item.units, item.worth))
            .collect();
        assert_eq!(
            found,
            [
                ("Drake", 1, Some(isk_of("47,820,000.00"))),
                ("Heavy Missile Launcher II", 6, Some(isk_of("5,779,200.00"))),
            ]
        );
    }

    #[test]
    fn a_gift_counts_its_goods_but_not_its_blueprints() {
        let gift = Contract {
            price: Some(Money::ZERO),
            assignee_id: 90_000_002,
            items: ContractItems::Read(vec![item(DRAKE, 1, true), item(BLUEPRINT, 1, true)]),
            ..sale(1, ContractStatus::Outstanding)
        };
        let line = one(gift);
        assert_eq!(line.isk, None);
        assert_eq!(line.with.as_deref(), Some("Tamo Rhul"));
        assert_eq!(line.counted, isk_of("47,820,000.00"));
    }

    #[test]
    fn a_failed_or_cancelled_contract_moves_no_isk() {
        for status in [ContractStatus::Failed, ContractStatus::Cancelled] {
            let line = one(courier(1, status));
            assert_eq!((line.isk, line.counted), (None, Money::ZERO));
        }
    }

    #[test]
    fn a_contract_eve_dropped_while_open_is_unlisted_and_counts_nothing() {
        let gone = KeptContract {
            gone_at: Some(NOW - DAY),
            ..kept(sale(1, ContractStatus::Outstanding))
        };
        let model = built(
            &[of(KESSA, "Kessa Dorn", vec![gone])],
            &Pick::All,
            Period::Month,
        );
        assert_eq!(model.lines[0].state, State::Unlisted);
        assert_eq!(model.on_contract, Some(Money::ZERO));
    }

    #[test]
    fn a_character_that_may_not_read_contracts_has_no_sums() {
        let mut kessa = of(
            KESSA,
            "Kessa Dorn",
            vec![kept(sale(1, ContractStatus::Outstanding))],
        );
        kessa.listed.listed_at = None;
        let model = built(&[kessa], &Pick::All, Period::Month);
        assert_eq!((model.on_contract, model.collateral), (None, None));
        assert_eq!(model.lines[0].state, State::Unlisted);
        assert_eq!(model.lines[0].counted, Money::ZERO);
    }

    #[test]
    fn the_period_drops_old_ended_contracts_and_keeps_expired_and_open_ones() {
        let done = |id, days: i64| Contract {
            acceptor_id: VARR,
            completed: Some(NOW - days * DAY),
            ..sale(id, ContractStatus::Finished)
        };
        let expired = Contract {
            issued: NOW - 50 * DAY,
            expires: NOW - 40 * DAY,
            ..sale(3, ContractStatus::Outstanding)
        };
        let characters = [of(
            KESSA,
            "Kessa Dorn",
            vec![
                kept(done(1, 5)),
                kept(done(2, 31)),
                kept(expired),
                kept(sale(4, ContractStatus::Outstanding)),
            ],
        )];
        let month = built(&characters, &Pick::All, Period::Month);
        let states: Vec<State> = month.lines.iter().map(|line| line.state).collect();
        assert_eq!(states, [State::Open, State::Expired, State::Finished]);
        assert_eq!(month.counts, [3, 1, 0, 0, 2]);
        assert_eq!(month.sold, isk_of("240,000,000.00"));
        assert_eq!(month.on_contract, Some(isk_of("480,000,000.00")));
        let all = built(&characters, &Pick::All, Period::All);
        assert_eq!(all.sold, isk_of("480,000,000.00"));
    }

    #[test]
    fn the_sums_follow_the_ticked_characters() {
        let bought = Contract {
            issuer_id: VARR,
            acceptor_id: 90_000_002,
            completed: Some(NOW - DAY),
            ..sale(1, ContractStatus::Finished)
        };
        let paid = Contract {
            acceptor_id: VARR,
            completed: Some(NOW - DAY),
            ..courier(2, ContractStatus::Finished)
        };
        let hauled = Contract {
            issuer_id: VARR,
            acceptor_id: 90_000_002,
            completed: Some(NOW - DAY),
            ..courier(4, ContractStatus::Finished)
        };
        let characters = [
            of(
                KESSA,
                "Kessa Dorn",
                vec![kept(paid), kept(courier(3, ContractStatus::Outstanding))],
            ),
            of(TAMO, "Tamo Rhul", vec![kept(bought), kept(hauled)]),
        ];
        let both = built(&characters, &Pick::All, Period::Month);
        assert_eq!(both.bought, isk_of("240,000,000.00"));
        assert_eq!(both.couriers, isk_of("5,000,000.00"));
        assert_eq!(both.hauling, isk_of("5,000,000.00"));
        assert_eq!(both.sold, Money::ZERO);
        assert_eq!(both.on_contract, Some(isk_of("5,000,000.00")));
        assert_eq!(both.collateral, Some(isk_of("210,000,000.00")));
        let tamo = built(
            &characters,
            &Pick::Only([TAMO].into_iter().collect()),
            Period::Month,
        );
        assert_eq!((tamo.lines.len(), tamo.couriers), (2, Money::ZERO));
        assert_eq!(tamo.collateral, Some(Money::ZERO));
    }

    #[test]
    fn times_left_read_in_days_hours_or_minutes() {
        assert_eq!(left_text(2 * DAY + 7 * 3_600 + 59), "2d 7h");
        assert_eq!(left_text(22 * 3_600 + 60), "22h");
        assert_eq!(left_text(45 * 60 + 59), "45m");
        assert_eq!(left_text(-5), "0m");
    }
}
