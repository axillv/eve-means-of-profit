//! Net worth over time: what each character held at each refresh, valued at one price basis.
//! Pure logic, no UI and no storage: the caller supplies the records, the prices and the parts shown.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::industry::TypeId;
use crate::money::Money;

/// A character whose last data is older than this many seconds is drawn as stale (one day).
pub const STALE_AFTER: i64 = 86_400;

const SECONDS_PER_DAY: i64 = 86_400;

/// Who a record belongs to: a character id, or the name of a jEve owner that is not a number.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum CharacterKey {
    Id(u64),
    Name(String),
}

/// One part of net worth, in the order the chart lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Part {
    Wallet,
    Assets,
    SellOrders,
    BuyEscrow,
    IndustryJobs,
    ContractCollateral,
    Contracts,
    Implants,
}

impl Part {
    pub const ALL: [Part; 8] = [
        Part::Wallet,
        Part::Assets,
        Part::SellOrders,
        Part::BuyEscrow,
        Part::IndustryJobs,
        Part::ContractCollateral,
        Part::Contracts,
        Part::Implants,
    ];
}

/// The price of an item that counts. The user picks one and the whole history is re-priced with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PriceBasis {
    #[default]
    Midpoint,
    HighestBuy,
    LowestSell,
    Average,
}

/// The prices the app saved for one type on one day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemPrices {
    pub lowest_sell: Option<Money>,
    pub highest_buy: Option<Money>,
    pub average: Option<Money>,
}

impl ItemPrices {
    /// The price at `basis`; `None` when the app does not know it.
    pub fn price(&self, basis: PriceBasis) -> Option<Money> {
        match basis {
            PriceBasis::Midpoint => {
                // Summed in i128 so two large prices cannot overflow; the half of two i64 values fits i64.
                let sum = i128::from(self.lowest_sell?.ten_thousandths())
                    .checked_add(i128::from(self.highest_buy?.ten_thousandths()))?;
                let half = sum.checked_div(2)?;
                // Round half away from zero: any remainder moves the half one step further from zero.
                let rounded = if sum % 2 == 0 {
                    half
                } else {
                    half.checked_add(sum.signum())?
                };
                i64::try_from(rounded).ok().map(Money::from_ten_thousandths)
            }
            PriceBasis::HighestBuy => self.highest_buy,
            PriceBasis::LowestSell => self.lowest_sell,
            PriceBasis::Average => self.average,
        }
    }
}

/// What a character's open contracts held at one refresh.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ContractHoldings {
    /// Asking prices of the goods on contract, and the ISK offered on contracts.
    pub isk: Money,
    /// Units on contracts that ask for no ISK, by type; priced on demand like assets.
    pub items: BTreeMap<TypeId, u64>,
    /// Collateral of the couriers sent and carried.
    pub collateral: Money,
}

/// What the app saw of one character at one refresh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holdings {
    pub wallet: Option<Money>,
    /// Counted units by type. The caller decides what counts as assets. `None` when never fetched.
    pub assets: Option<BTreeMap<TypeId, u64>>,
    /// Sum of price times remaining quantity of the open sell orders.
    pub sell_orders: Option<Money>,
    /// Sum of the escrow of the open buy orders.
    pub buy_escrow: Option<Money>,
    /// Units the character's active, paused or ready manufacturing and reaction jobs will deliver.
    /// `None` when never fetched.
    pub jobs_output: Option<BTreeMap<TypeId, u64>>,
    /// `None` when never fetched.
    pub contracts: Option<ContractHoldings>,
}

/// One record of a character at one time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Snapshot {
    /// Seen by the app; priced on demand.
    Seen(Holdings),
    /// Fixed values from jEve's own pricing; never re-priced.
    Imported(BTreeMap<Part, Money>),
    /// The character was removed from the app at that time.
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub character: CharacterKey,
    /// Unix seconds.
    pub at: i64,
    pub snapshot: Snapshot,
}

/// The points of the chart, and how many imported records were dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Points {
    pub points: Vec<Point>,
    /// Imported records at or after the character's first record of the app's own; that data wins.
    pub ignored_imported: usize,
}

/// Every character's latest data at one time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Point {
    pub at: i64,
    pub members: BTreeMap<CharacterKey, Member>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    /// When the data used for this point was recorded.
    pub record_at: i64,
    pub snapshot: Snapshot,
}

impl Point {
    /// The characters whose data is older than `STALE_AFTER`, with its age in seconds.
    pub fn stale(&self) -> Vec<(CharacterKey, i64)> {
        self.members
            .iter()
            .filter_map(|(key, member)| {
                let age = self.at.checked_sub(member.record_at)?;
                (age > STALE_AFTER).then(|| (key.clone(), age))
            })
            .collect()
    }
}

/// Gives a record that names its character the id that name belongs to. jEve's history names
/// characters, the app's own records use ids. A name that is not in `known` stays its own row.
pub fn join_names(records: &mut [Record], known: &BTreeMap<String, u64>) {
    for record in records {
        record.character = joined(&record.character, known);
    }
}

/// `key` as [`join_names`] reads it.
pub fn joined(key: &CharacterKey, known: &BTreeMap<String, u64>) -> CharacterKey {
    match key {
        CharacterKey::Name(name) => known
            .get(name)
            .map_or_else(|| key.clone(), |&id| CharacterKey::Id(id)),
        CharacterKey::Id(_) => key.clone(),
    }
}

/// Builds the chart points from records in any order.
pub fn points(records: &[Record]) -> Points {
    let mut first_seen: BTreeMap<&CharacterKey, i64> = BTreeMap::new();
    for record in records {
        // A removal is the app's own record too: a short date range can hold it without any of
        // the records seen before it.
        if matches!(record.snapshot, Snapshot::Seen(_) | Snapshot::Removed) {
            first_seen
                .entry(&record.character)
                .and_modify(|at| *at = (*at).min(record.at))
                .or_insert(record.at);
        }
    }

    let mut ignored_imported = 0_usize;
    let mut kept: Vec<&Record> = Vec::new();
    for record in records {
        let superseded = matches!(record.snapshot, Snapshot::Imported(_))
            && first_seen
                .get(&record.character)
                .is_some_and(|&first| record.at >= first);
        if superseded {
            // Counts records in memory, far from the top of its type.
            ignored_imported = ignored_imported.saturating_add(1);
        } else {
            kept.push(record);
        }
    }

    // Stable sort: of two records at the same time, the later one in the input is applied last and wins.
    kept.sort_by_key(|record| record.at);
    let times: BTreeSet<i64> = kept.iter().map(|record| record.at).collect();

    let mut latest: BTreeMap<&CharacterKey, &Record> = BTreeMap::new();
    let mut next = 0_usize;
    let mut out = Vec::with_capacity(times.len());
    for at in times {
        while let Some(&record) = kept.get(next).filter(|record| record.at <= at) {
            latest.insert(&record.character, record);
            // At most the number of records in memory.
            next = next.saturating_add(1);
        }
        let members = latest
            .iter()
            .filter(|&(_, &record)| !matches!(record.snapshot, Snapshot::Removed))
            .map(|(&key, &record)| {
                let member = Member {
                    record_at: record.at,
                    snapshot: record.snapshot.clone(),
                };
                (key.clone(), member)
            })
            .collect();
        out.push(Point { at, members });
    }

    Points {
        points: out,
        ignored_imported,
    }
}

/// What one character is worth: every part's amount, the units of each type that had no price, and
/// the parts whose amount is not known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberParts {
    pub parts: BTreeMap<Part, Money>,
    pub unpriced: BTreeMap<Part, BTreeMap<TypeId, u64>>,
    pub unknown: BTreeSet<Part>,
}

/// The value of one point: every part for every character, and the sum over the shown parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PointValue {
    pub at: i64,
    /// All eight parts, shown or not; 0 where nothing.
    pub by_part: BTreeMap<Part, Money>,
    /// Sum over the shown parts of each character.
    pub by_character: BTreeMap<CharacterKey, Money>,
    /// Sum over the shown parts of all characters.
    pub total: Money,
    /// Shown parts whose amount is not known, by part: the characters it is missing for. Left out of the value.
    pub unknown: BTreeMap<Part, BTreeSet<CharacterKey>>,
    /// Units of the shown parts that had no price at the basis, summed over characters. Left out of the value.
    pub unpriced: BTreeMap<TypeId, u64>,
    pub stale: Vec<(CharacterKey, i64)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetWorthError {
    Overflow,
}

impl fmt::Display for NetWorthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NetWorthError::Overflow => write!(f, "net worth is too large to add up"),
        }
    }
}

impl std::error::Error for NetWorthError {}

/// Values one point at `basis`. `prices` gives the prices saved for a type on or before a UTC day;
/// the day is the point's own.
pub fn value(
    point: &Point,
    basis: PriceBasis,
    prices: &dyn Fn(TypeId, i64) -> Option<ItemPrices>,
    shown: &BTreeSet<Part>,
) -> Result<PointValue, NetWorthError> {
    value_with(
        point,
        &|type_id, at| prices(type_id, at).and_then(|item| item.price(basis)),
        shown,
    )
}

/// Values one point with the price of each type given directly. `price` gets the type and the
/// point's UTC day; `None` means no price, and the units go into `unpriced`.
pub fn value_with(
    point: &Point,
    price: &dyn Fn(TypeId, i64) -> Option<Money>,
    shown: &BTreeSet<Part>,
) -> Result<PointValue, NetWorthError> {
    let day = point.at.div_euclid(SECONDS_PER_DAY);
    let mut by_part: BTreeMap<Part, Money> =
        Part::ALL.iter().map(|&part| (part, Money::ZERO)).collect();
    let mut by_character = BTreeMap::new();
    let mut total = Money::ZERO;
    let mut unknown: BTreeMap<Part, BTreeSet<CharacterKey>> = BTreeMap::new();
    let mut unpriced: BTreeMap<TypeId, u64> = BTreeMap::new();

    for (key, member) in &point.members {
        let valued = value_member(&member.snapshot, price, day)?;
        let mut character = Money::ZERO;
        for (&part, &amount) in &valued.parts {
            let sum = by_part.entry(part).or_insert(Money::ZERO);
            *sum = sum.checked_add(amount).ok_or(NetWorthError::Overflow)?;
            if shown.contains(&part) {
                character = character
                    .checked_add(amount)
                    .ok_or(NetWorthError::Overflow)?;
                total = total.checked_add(amount).ok_or(NetWorthError::Overflow)?;
            }
        }
        for &part in &valued.unknown {
            if shown.contains(&part) {
                unknown.entry(part).or_default().insert(key.clone());
            }
        }
        for (part, units) in &valued.unpriced {
            if shown.contains(part) {
                for (&type_id, &count) in units {
                    let sum = unpriced.entry(type_id).or_insert(0);
                    *sum = sum.checked_add(count).ok_or(NetWorthError::Overflow)?;
                }
            }
        }
        by_character.insert(key.clone(), character);
    }

    Ok(PointValue {
        at: point.at,
        by_part,
        by_character,
        total,
        unknown,
        unpriced,
        stale: point.stale(),
    })
}

/// Values one character's snapshot at `price` for `day`: all eight parts, the units of each type
/// with no price, and the parts whose amount is not known. `None` from `price` means no price.
pub fn value_member(
    snapshot: &Snapshot,
    price: &dyn Fn(TypeId, i64) -> Option<Money>,
    day: i64,
) -> Result<MemberParts, NetWorthError> {
    let mut parts: BTreeMap<Part, Money> =
        Part::ALL.iter().map(|&part| (part, Money::ZERO)).collect();
    let mut unpriced = BTreeMap::new();
    let mut unknown = BTreeSet::new();
    match snapshot {
        Snapshot::Seen(holdings) => {
            let wallet = holdings.wallet.unwrap_or_else(|| {
                unknown.insert(Part::Wallet);
                Money::ZERO
            });
            let sell_orders = holdings.sell_orders.unwrap_or_else(|| {
                unknown.insert(Part::SellOrders);
                Money::ZERO
            });
            let buy_escrow = holdings.buy_escrow.unwrap_or_else(|| {
                unknown.insert(Part::BuyEscrow);
                Money::ZERO
            });
            parts.insert(Part::Wallet, wallet);
            parts.insert(Part::SellOrders, sell_orders);
            parts.insert(Part::BuyEscrow, buy_escrow);
            let (assets, assets_unpriced) = match &holdings.assets {
                Some(units) => priced_units(units, price, day)?,
                None => {
                    unknown.insert(Part::Assets);
                    (Money::ZERO, BTreeMap::new())
                }
            };
            let (jobs, jobs_unpriced) = match &holdings.jobs_output {
                Some(units) => priced_units(units, price, day)?,
                None => {
                    unknown.insert(Part::IndustryJobs);
                    (Money::ZERO, BTreeMap::new())
                }
            };
            match &holdings.contracts {
                Some(contracts) => {
                    let (goods, goods_unpriced) = priced_units(&contracts.items, price, day)?;
                    let sum = contracts
                        .isk
                        .checked_add(goods)
                        .ok_or(NetWorthError::Overflow)?;
                    parts.insert(Part::Contracts, sum);
                    parts.insert(Part::ContractCollateral, contracts.collateral);
                    unpriced.insert(Part::Contracts, goods_unpriced);
                }
                None => {
                    unknown.insert(Part::Contracts);
                    unknown.insert(Part::ContractCollateral);
                }
            }
            parts.insert(Part::Assets, assets);
            parts.insert(Part::IndustryJobs, jobs);
            unpriced.insert(Part::Assets, assets_unpriced);
            unpriced.insert(Part::IndustryJobs, jobs_unpriced);
        }
        Snapshot::Imported(amounts) => {
            for (&part, &amount) in amounts {
                parts.insert(part, amount);
            }
        }
        // Removed characters are left out of points, so there is nothing to value.
        Snapshot::Removed => {}
    }
    Ok(MemberParts {
        parts,
        unpriced,
        unknown,
    })
}

/// The value of counted units at `basis`, and the units of each type that had no price.
fn priced_units(
    units: &BTreeMap<TypeId, u64>,
    price: &dyn Fn(TypeId, i64) -> Option<Money>,
    day: i64,
) -> Result<(Money, BTreeMap<TypeId, u64>), NetWorthError> {
    let mut total = Money::ZERO;
    let mut unpriced = BTreeMap::new();
    for (&type_id, &count) in units {
        match price(type_id, day) {
            Some(price) => {
                let value = price
                    .checked_mul_qty(count)
                    .ok_or(NetWorthError::Overflow)?;
                total = total.checked_add(value).ok_or(NetWorthError::Overflow)?;
            }
            None if count > 0 => {
                unpriced.insert(type_id, count);
            }
            None => {}
        }
    }
    Ok((total, unpriced))
}

/// One point per UTC day: the last point of each day, in day order. Members are not changed.
pub fn daily(points: &[Point]) -> Vec<Point> {
    let mut last: BTreeMap<i64, &Point> = BTreeMap::new();
    for point in points {
        let day = point.at.div_euclid(SECONDS_PER_DAY);
        last.entry(day)
            .and_modify(|kept| {
                if point.at >= kept.at {
                    *kept = point;
                }
            })
            .or_insert(point);
    }
    last.into_values().cloned().collect()
}

/// The characters carried for at least `min_age` seconds at the point's time, in key order.
/// A record that is after the point, or whose age overflows, is not carried.
pub fn long_carried(point: &Point, min_age: i64) -> Vec<CharacterKey> {
    point
        .members
        .iter()
        .filter(|(_, member)| {
            point
                .at
                .checked_sub(member.record_at)
                .is_some_and(|age| age >= min_age)
        })
        .map(|(key, _)| key.clone())
        .collect()
}

/// A copy of the point without the given characters; `at` is kept.
pub fn leave_out(point: &Point, keys: &BTreeSet<CharacterKey>) -> Point {
    Point {
        at: point.at,
        members: point
            .members
            .iter()
            .filter(|(key, _)| !keys.contains(key))
            .map(|(key, member)| (key.clone(), member.clone()))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).unwrap()
    }

    fn a() -> CharacterKey {
        CharacterKey::Id(2112625428)
    }

    fn b() -> CharacterKey {
        CharacterKey::Id(95465499)
    }

    fn all_parts() -> BTreeSet<Part> {
        Part::ALL.iter().copied().collect()
    }

    fn seen(wallet: &str, assets: &[(TypeId, u64)]) -> Snapshot {
        Snapshot::Seen(Holdings {
            wallet: Some(isk(wallet)),
            assets: Some(assets.iter().copied().collect()),
            sell_orders: None,
            buy_escrow: None,
            jobs_output: Some(BTreeMap::new()),
            contracts: Some(ContractHoldings::default()),
        })
    }

    fn rec(character: CharacterKey, at: i64, snapshot: Snapshot) -> Record {
        Record {
            character,
            at,
            snapshot,
        }
    }

    /// Tritanium (34) and Morphite (11399) on day 0 only.
    fn market(type_id: TypeId, day: i64) -> Option<ItemPrices> {
        match (type_id, day) {
            (34, 0) => Some(ItemPrices {
                lowest_sell: Some(isk("4.00")),
                highest_buy: Some(isk("3.00")),
                average: Some(isk("3.50")),
            }),
            (11399, 0) => Some(ItemPrices {
                lowest_sell: Some(isk("17,860.00")),
                highest_buy: Some(isk("17,300.00")),
                average: Some(isk("17,322.24")),
            }),
            _ => None,
        }
    }

    fn point_at(records: &[Record], at: i64) -> Point {
        points(records)
            .points
            .into_iter()
            .find(|point| point.at == at)
            .unwrap()
    }

    fn worth(records: &[Record], at: i64, basis: PriceBasis) -> PointValue {
        let point = point_at(records, at);
        value(&point, basis, &market, &all_parts()).unwrap()
    }

    /// Carry-over: A at 1,000 and 3,000, B at 2,000.
    fn carry_over() -> Vec<Record> {
        vec![
            rec(a(), 1_000, seen("100.00", &[(34, 1_000)])),
            rec(b(), 2_000, seen("50.00", &[])),
            rec(a(), 3_000, seen("120.00", &[(34, 1_000)])),
        ]
    }

    #[test]
    fn price_at_each_basis() {
        let prices = ItemPrices {
            lowest_sell: Some(isk("17,860.00")),
            highest_buy: Some(isk("17,300.00")),
            average: Some(isk("17,322.24")),
        };
        assert_eq!(prices.price(PriceBasis::Midpoint), Some(isk("17,580.00")));
        assert_eq!(prices.price(PriceBasis::HighestBuy), Some(isk("17,300.00")));
        assert_eq!(prices.price(PriceBasis::LowestSell), Some(isk("17,860.00")));
        assert_eq!(prices.price(PriceBasis::Average), Some(isk("17,322.24")));

        let thousand = |money: Option<Money>| money.unwrap().checked_mul_qty(1_000);
        assert_eq!(
            thousand(prices.price(PriceBasis::Midpoint)),
            Some(isk("17,580,000.00"))
        );
        assert_eq!(
            thousand(prices.price(PriceBasis::HighestBuy)),
            Some(isk("17,300,000.00"))
        );
        assert_eq!(
            thousand(prices.price(PriceBasis::LowestSell)),
            Some(isk("17,860,000.00"))
        );
        assert_eq!(
            thousand(prices.price(PriceBasis::Average)),
            Some(isk("17,322,240.00"))
        );
    }

    #[test]
    fn midpoint_rounds_half_away_from_zero() {
        let prices = ItemPrices {
            lowest_sell: Some(isk("3.99")),
            highest_buy: Some(isk("3.9801")),
            average: None,
        };
        assert_eq!(prices.price(PriceBasis::Midpoint), Some(isk("3.9851")));
    }

    #[test]
    fn midpoint_of_huge_prices_does_not_overflow() {
        let max = Money::from_ten_thousandths(i64::MAX);
        let prices = ItemPrices {
            lowest_sell: Some(max),
            highest_buy: Some(max),
            average: None,
        };
        assert_eq!(prices.price(PriceBasis::Midpoint), Some(max));
    }

    #[test]
    fn midpoint_needs_both_sides() {
        let prices = ItemPrices {
            lowest_sell: Some(isk("3.99")),
            highest_buy: None,
            average: None,
        };
        assert_eq!(prices.price(PriceBasis::Midpoint), None);
        assert_eq!(prices.price(PriceBasis::LowestSell), Some(isk("3.99")));
    }

    #[test]
    fn characters_not_refreshed_keep_their_last_data() {
        let records = carry_over();
        let result = points(&records);
        let times: Vec<i64> = result.points.iter().map(|point| point.at).collect();
        assert_eq!(times, vec![1_000, 2_000, 3_000]);

        assert_eq!(
            worth(&records, 1_000, PriceBasis::Midpoint).total,
            isk("3,600.00")
        );
        assert_eq!(
            worth(&records, 2_000, PriceBasis::Midpoint).total,
            isk("3,650.00")
        );
        let at_3000 = worth(&records, 3_000, PriceBasis::Midpoint);
        assert_eq!(at_3000.total, isk("3,670.00"));
        assert_eq!(at_3000.by_character[&a()], isk("3,620.00"));
        assert_eq!(at_3000.by_character[&b()], isk("50.00"));
        assert_eq!(
            worth(&records, 3_000, PriceBasis::HighestBuy).total,
            isk("3,170.00")
        );
        assert!(at_3000.stale.is_empty());

        let point = point_at(&records, 3_000);
        assert_eq!(point.members[&a()].record_at, 3_000);
        assert_eq!(point.members[&b()].record_at, 2_000);
    }

    #[test]
    fn stale_after_one_day_and_not_at_exactly_one_day() {
        let mut records = carry_over();
        records.retain(|record| record.at != 3_000);
        records.push(rec(a(), 88_401, seen("1.00", &[])));
        let point = point_at(&records, 88_401);
        assert_eq!(point.stale(), vec![(b(), 86_401)]);

        let mut records = carry_over();
        records.retain(|record| record.at != 3_000);
        records.push(rec(a(), 88_400, seen("1.00", &[])));
        assert!(point_at(&records, 88_400).stale().is_empty());
    }

    #[test]
    fn prices_are_asked_for_the_point_day() {
        let records = vec![rec(a(), 200_000, seen("0.00", &[(34, 1_000)]))];
        let only_day_two = |type_id: TypeId, day: i64| -> Option<ItemPrices> {
            assert_eq!((type_id, day), (34, 2));
            None
        };
        let point = point_at(&records, 200_000);
        let value = value(&point, PriceBasis::Midpoint, &only_day_two, &all_parts()).unwrap();
        assert_eq!(value.by_part[&Part::Assets], Money::ZERO);
        assert_eq!(value.unpriced, BTreeMap::from([(34, 1_000)]));
    }

    #[test]
    fn hidden_parts_leave_the_total_but_keep_their_value() {
        let records = carry_over();
        let point = point_at(&records, 3_000);
        let shown: BTreeSet<Part> = Part::ALL
            .iter()
            .copied()
            .filter(|&part| part != Part::Wallet)
            .collect();
        let value = value(&point, PriceBasis::Midpoint, &market, &shown).unwrap();
        assert_eq!(value.total, isk("3,500.00"));
        assert_eq!(value.by_part[&Part::Wallet], isk("170.00"));
        assert_eq!(value.by_character[&a()], isk("3,500.00"));
        assert_eq!(value.by_character[&b()], Money::ZERO);
    }

    #[test]
    fn contracts_count_their_isk_their_goods_and_their_collateral() {
        let Snapshot::Seen(holdings) = seen("100.00", &[]) else {
            panic!("a seen record");
        };
        let with = |contracts: Option<ContractHoldings>| {
            let snapshot = Snapshot::Seen(Holdings {
                contracts,
                ..holdings.clone()
            });
            let records = vec![rec(a(), 200_000, snapshot)];
            let shown = Part::ALL.into_iter().collect();
            let price = |type_id: TypeId, _: i64| (type_id == 34).then(|| isk("3.50"));
            value_with(&point_at(&records, 200_000), &price, &shown).unwrap()
        };
        let known = with(Some(ContractHoldings {
            isk: isk("240,000,000.55"),
            items: BTreeMap::from([(34, 1_000), (17_715, 2)]),
            collateral: isk("210,000,000.00"),
        }));
        assert_eq!(known.by_part[&Part::Contracts], isk("240,003,500.55"));
        assert_eq!(
            known.by_part[&Part::ContractCollateral],
            isk("210,000,000.00")
        );
        assert_eq!(known.total, isk("450,003,600.55"));
        assert_eq!(known.unpriced, BTreeMap::from([(17_715, 2)]));
        assert!(!known.unknown.contains_key(&Part::Contracts));

        let never_read = with(None);
        assert_eq!(never_read.total, isk("100.00"));
        for part in [Part::Contracts, Part::ContractCollateral] {
            assert_eq!(never_read.unknown[&part], BTreeSet::from([a()]));
        }
    }

    #[test]
    fn hidden_parts_are_not_counted_as_unpriced() {
        let records = vec![rec(a(), 200_000, seen("0.00", &[(34, 1_000)]))];
        let point = point_at(&records, 200_000);
        let shown: BTreeSet<Part> = Part::ALL
            .iter()
            .copied()
            .filter(|&part| part != Part::Assets)
            .collect();
        let value = value(&point, PriceBasis::Midpoint, &|_, _| None, &shown).unwrap();
        assert!(value.unpriced.is_empty());
    }

    #[test]
    fn removed_characters_leave_the_points_until_seen_again() {
        let records = vec![
            rec(a(), 1_000, seen("100.00", &[(34, 1_000)])),
            rec(b(), 2_000, seen("50.00", &[])),
            rec(a(), 3_000, seen("120.00", &[(34, 1_000)])),
            rec(b(), 2_500, Snapshot::Removed),
            rec(b(), 4_000, seen("70.00", &[])),
        ];
        let at_2500 = worth(&records, 2_500, PriceBasis::Midpoint);
        assert_eq!(at_2500.total, isk("3,600.00"));
        assert_eq!(at_2500.by_character.len(), 1);
        assert_eq!(
            worth(&records, 3_000, PriceBasis::Midpoint).total,
            isk("3,620.00")
        );
        assert_eq!(
            worth(&records, 4_000, PriceBasis::Midpoint).total,
            isk("3,690.00")
        );
    }

    #[test]
    fn imported_history_is_fixed_until_the_app_sees_the_character() {
        let imported = Snapshot::Imported(BTreeMap::from([
            (Part::Wallet, isk("90.00")),
            (Part::Assets, isk("3,000.00")),
            (Part::IndustryJobs, isk("10.00")),
            (Part::ContractCollateral, isk("433.00")),
            (Part::Implants, isk("7.00")),
        ]));
        let mut records = carry_over();
        records.push(rec(a(), 500, imported.clone()));
        for basis in [
            PriceBasis::Midpoint,
            PriceBasis::HighestBuy,
            PriceBasis::LowestSell,
            PriceBasis::Average,
        ] {
            let imported_value = worth(&records, 500, basis);
            assert_eq!(imported_value.total, isk("3,540.00"));
            assert!(imported_value.unknown.is_empty());
        }
        let point = point_at(&records, 500);
        let shown: BTreeSet<Part> = Part::ALL
            .iter()
            .copied()
            .filter(|&part| part != Part::ContractCollateral)
            .collect();
        assert_eq!(
            value(&point, PriceBasis::Midpoint, &market, &shown)
                .unwrap()
                .total,
            isk("3,107.00")
        );

        records.push(rec(a(), 1_500, imported.clone()));
        let result = points(&records);
        assert_eq!(result.ignored_imported, 1);
        assert!(result.points.iter().all(|point| point.at != 1_500));

        records.push(rec(CharacterKey::Name("TEST-NAME".into()), 1_500, imported));
        let result = points(&records);
        assert_eq!(result.ignored_imported, 1);
        let at_1500 = result
            .points
            .iter()
            .find(|point| point.at == 1_500)
            .unwrap();
        assert!(
            at_1500
                .members
                .contains_key(&CharacterKey::Name("TEST-NAME".into()))
        );
        assert!(
            result
                .points
                .iter()
                .filter(|point| point.at >= 1_500)
                .all(|point| {
                    point
                        .members
                        .contains_key(&CharacterKey::Name("TEST-NAME".into()))
                })
        );
    }

    #[test]
    fn sell_orders_escrow_and_jobs_are_valued() {
        let records = vec![rec(
            b(),
            5_000,
            Snapshot::Seen(Holdings {
                wallet: None,
                assets: Some(BTreeMap::new()),
                sell_orders: Some(isk("200.00")),
                buy_escrow: Some(isk("30.00")),
                jobs_output: Some(BTreeMap::from([(11399, 2)])),
                contracts: Some(ContractHoldings::default()),
            }),
        )];
        let value = worth(&records, 5_000, PriceBasis::Midpoint);
        assert_eq!(value.by_part[&Part::SellOrders], isk("200.00"));
        assert_eq!(value.by_part[&Part::BuyEscrow], isk("30.00"));
        assert_eq!(value.by_part[&Part::IndustryJobs], isk("35,160.00"));
    }

    #[test]
    fn last_record_at_the_same_time_wins() {
        let records = vec![
            rec(a(), 1_000, seen("100.00", &[])),
            rec(a(), 1_000, seen("110.00", &[])),
        ];
        assert_eq!(
            worth(&records, 1_000, PriceBasis::Midpoint).total,
            isk("110.00")
        );
    }

    #[test]
    fn totals_that_do_not_fit_are_an_error() {
        let max = Money::from_ten_thousandths(i64::MAX);
        let records = vec![
            rec(
                a(),
                1_000,
                Snapshot::Seen(Holdings {
                    wallet: Some(max),
                    assets: Some(BTreeMap::new()),
                    sell_orders: None,
                    buy_escrow: None,
                    jobs_output: Some(BTreeMap::new()),
                    contracts: Some(ContractHoldings::default()),
                }),
            ),
            rec(
                b(),
                1_000,
                Snapshot::Seen(Holdings {
                    wallet: Some(max),
                    assets: Some(BTreeMap::new()),
                    sell_orders: None,
                    buy_escrow: None,
                    jobs_output: Some(BTreeMap::new()),
                    contracts: Some(ContractHoldings::default()),
                }),
            ),
        ];
        let point = point_at(&records, 1_000);
        assert_eq!(
            value(&point, PriceBasis::Midpoint, &market, &all_parts()),
            Err(NetWorthError::Overflow)
        );
    }

    #[test]
    fn zero_units_without_a_price_are_not_counted_as_unpriced() {
        let records = vec![rec(a(), 200_000, seen("0.00", &[(34, 0)]))];
        let point = point_at(&records, 200_000);
        let value = value(&point, PriceBasis::Midpoint, &|_, _| None, &all_parts()).unwrap();
        assert!(value.unpriced.is_empty());
    }

    #[test]
    fn overflow_message_says_what_failed() {
        assert_eq!(
            NetWorthError::Overflow.to_string(),
            "net worth is too large to add up"
        );
    }

    #[test]
    fn negative_wallet_is_summed_as_given() {
        let records = vec![
            rec(a(), 1_000, seen("-5.00", &[])),
            rec(b(), 1_000, seen("100.00", &[])),
        ];
        assert_eq!(
            worth(&records, 1_000, PriceBasis::Midpoint).total,
            isk("95.00")
        );
    }

    fn pau_point(at: i64, main_record: i64) -> Point {
        let main = CharacterKey::Name("Main".to_string());
        Point {
            at,
            members: BTreeMap::from([(
                main,
                Member {
                    record_at: main_record,
                    snapshot: seen("1,000,000.00", &[(12_612, 160)]),
                },
            )]),
        }
    }

    fn pau_price(type_id: TypeId, _at: i64) -> Option<ItemPrices> {
        (type_id == 12_612).then(|| ItemPrices {
            lowest_sell: Some(isk("61,200.00")),
            highest_buy: Some(isk("61,200.00")),
            average: Some(isk("61,200.00")),
        })
    }

    #[test]
    fn daily_keeps_the_last_point_of_each_utc_day() {
        let points: Vec<Point> = [1_000_000_000, 1_000_050_000, 1_000_079_999, 1_000_080_000]
            .into_iter()
            .map(|at| pau_point(at, at))
            .collect();
        let kept: Vec<i64> = daily(&points).iter().map(|point| point.at).collect();
        assert_eq!(kept, vec![1_000_079_999, 1_000_080_000]);
        assert!(daily(&[]).is_empty());
    }

    #[test]
    fn daily_keeps_members_as_they_are() {
        let point = pau_point(1_000_000_000, 1_000_000_000 - 900_000);
        let kept = daily(std::slice::from_ref(&point));
        assert_eq!(kept, vec![point]);
    }

    #[test]
    fn value_with_prices_each_unit_given() {
        let point = pau_point(1_000_000_000, 1_000_000_000);
        let value = value_with(&point, &|_, _| Some(isk("61,200.00")), &all_parts()).unwrap();
        assert_eq!(value.total, isk("10,792,000.00"));
        assert_eq!(value.by_part[&Part::Assets], isk("9,792,000.00"));
        assert!(value.unpriced.is_empty());
    }

    #[test]
    fn value_member_prices_assets_and_jobs_and_lists_unpriced_units() {
        let snapshot = Snapshot::Seen(Holdings {
            wallet: Some(isk("100.00")),
            assets: Some(BTreeMap::from([(34, 1_000), (11399, 2)])),
            sell_orders: Some(Money::ZERO),
            buy_escrow: Some(Money::ZERO),
            jobs_output: Some(BTreeMap::from([(34, 10), (11399, 3)])),
            contracts: Some(ContractHoldings::default()),
        });
        let price = |type_id: TypeId, day: i64| {
            assert_eq!(day, 7);
            (type_id == 34).then(|| isk("4.00"))
        };
        let valued = value_member(&snapshot, &price, 7).unwrap();
        assert_eq!(valued.parts[&Part::Wallet], isk("100.00"));
        assert_eq!(valued.parts[&Part::Assets], isk("4,000.00"));
        assert_eq!(valued.parts[&Part::IndustryJobs], isk("40.00"));
        assert_eq!(valued.parts[&Part::SellOrders], Money::ZERO);
        assert_eq!(valued.parts[&Part::BuyEscrow], Money::ZERO);
        assert_eq!(
            valued.unpriced,
            BTreeMap::from([
                (Part::Assets, BTreeMap::from([(11399, 2)])),
                (Part::IndustryJobs, BTreeMap::from([(11399, 3)])),
                (Part::Contracts, BTreeMap::new()),
            ])
        );
        assert!(valued.unknown.is_empty());
    }

    #[test]
    fn value_with_no_price_leaves_units_unpriced() {
        let point = pau_point(1_000_000_000, 1_000_000_000);
        let value = value_with(&point, &|_, _| None, &all_parts()).unwrap();
        assert_eq!(value.total, isk("1,000,000.00"));
        assert_eq!(value.unpriced, BTreeMap::from([(12_612, 160)]));
    }

    #[test]
    fn value_matches_value_with_at_each_basis() {
        let point = pau_point(1_000_000_000, 1_000_000_000);
        for basis in [
            PriceBasis::Midpoint,
            PriceBasis::HighestBuy,
            PriceBasis::LowestSell,
            PriceBasis::Average,
        ] {
            let by_basis = value(&point, basis, &pau_price, &all_parts()).unwrap();
            let direct = value_with(&point, &|_, _| Some(isk("61,200.00")), &all_parts()).unwrap();
            assert_eq!(by_basis, direct, "basis {basis:?}");
        }
    }

    #[test]
    fn long_carried_finds_members_a_week_old_or_more() {
        let at = 1_000_000_000;
        let point = Point {
            at,
            members: BTreeMap::from([
                (
                    CharacterKey::Name("Main".into()),
                    Member {
                        record_at: at,
                        snapshot: seen("1.00", &[]),
                    },
                ),
                (
                    CharacterKey::Name("Alt".into()),
                    Member {
                        record_at: at - 604_800,
                        snapshot: seen("1.00", &[]),
                    },
                ),
                (
                    CharacterKey::Name("Old".into()),
                    Member {
                        record_at: at - 604_799,
                        snapshot: seen("1.00", &[]),
                    },
                ),
            ]),
        };
        let carried = long_carried(&point, 604_800);
        assert_eq!(carried, vec![CharacterKey::Name("Alt".into())]);
        let left = leave_out(&point, &BTreeSet::from([CharacterKey::Name("Alt".into())]));
        assert_eq!(left.at, at);
        assert_eq!(
            left.members.keys().cloned().collect::<Vec<_>>(),
            vec![
                CharacterKey::Name("Main".into()),
                CharacterKey::Name("Old".into())
            ]
        );
    }

    #[test]
    fn an_unknown_wallet_is_reported_and_left_out_of_the_total() {
        let known = Snapshot::Seen(Holdings {
            wallet: Some(isk("100.00")),
            assets: Some(BTreeMap::new()),
            sell_orders: Some(Money::ZERO),
            buy_escrow: Some(Money::ZERO),
            jobs_output: Some(BTreeMap::new()),
            contracts: Some(ContractHoldings::default()),
        });
        let unknown_wallet = Snapshot::Seen(Holdings {
            wallet: None,
            assets: Some(BTreeMap::new()),
            sell_orders: Some(Money::ZERO),
            buy_escrow: Some(Money::ZERO),
            jobs_output: Some(BTreeMap::new()),
            contracts: Some(ContractHoldings::default()),
        });
        let records = vec![rec(a(), 1_000, known), rec(b(), 1_000, unknown_wallet)];
        let point = point_at(&records, 1_000);
        let all = value(&point, PriceBasis::Midpoint, &market, &all_parts()).unwrap();
        assert_eq!(all.total, isk("100.00"));
        assert_eq!(
            all.unknown,
            BTreeMap::from([(Part::Wallet, BTreeSet::from([b()]))])
        );

        let shown: BTreeSet<Part> = Part::ALL
            .iter()
            .copied()
            .filter(|&part| part != Part::Wallet)
            .collect();
        let without_wallet = value(&point, PriceBasis::Midpoint, &market, &shown).unwrap();
        assert!(without_wallet.unknown.is_empty());
    }

    #[test]
    fn never_fetched_assets_and_jobs_are_unknown_but_fetched_empty_is_zero() {
        let never_fetched = Snapshot::Seen(Holdings {
            wallet: Some(isk("100.00")),
            assets: None,
            sell_orders: Some(Money::ZERO),
            buy_escrow: Some(Money::ZERO),
            jobs_output: None,
            contracts: Some(ContractHoldings::default()),
        });
        let records = vec![rec(a(), 1_000, never_fetched)];
        let point = point_at(&records, 1_000);
        let all = value(&point, PriceBasis::Midpoint, &market, &all_parts()).unwrap();
        assert_eq!(all.total, isk("100.00"));
        assert_eq!(all.by_character[&a()], isk("100.00"));
        assert_eq!(
            all.unknown,
            BTreeMap::from([
                (Part::Assets, BTreeSet::from([a()])),
                (Part::IndustryJobs, BTreeSet::from([a()])),
            ])
        );

        let shown: BTreeSet<Part> = Part::ALL
            .iter()
            .copied()
            .filter(|&part| part != Part::Assets && part != Part::IndustryJobs)
            .collect();
        let without_shown = value(&point, PriceBasis::Midpoint, &market, &shown).unwrap();
        assert!(without_shown.unknown.is_empty());

        let fetched_empty = Snapshot::Seen(Holdings {
            wallet: Some(isk("100.00")),
            assets: Some(BTreeMap::new()),
            sell_orders: Some(Money::ZERO),
            buy_escrow: Some(Money::ZERO),
            jobs_output: Some(BTreeMap::new()),
            contracts: Some(ContractHoldings::default()),
        });
        let records = vec![rec(a(), 1_000, fetched_empty)];
        let point = point_at(&records, 1_000);
        let known_empty = value(&point, PriceBasis::Midpoint, &market, &all_parts()).unwrap();
        assert_eq!(known_empty.total, isk("100.00"));
        assert!(known_empty.unknown.is_empty());
    }
}
