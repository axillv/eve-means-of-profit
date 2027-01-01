//! Reading the net worth history: a range of stored records, one valued point for each day, each
//! at the prices, rules and PLEX count of its own moment.

use std::collections::{BTreeMap, BTreeSet};

use mop_core::industry::TypeId;
use mop_core::net_worth::{
    CharacterKey, NetWorthError, Part, Point, Snapshot, daily, join_names, leave_out, long_carried,
    points,
};
use mop_market::book::PriceRule;
use mop_market::fuzzwork::{FORGE, Side, SummaryRow};
use mop_market::plex::PLEX;
use mop_sde::query::Sde;
use mop_store::Store;
use mop_store::price_history::{MarketKind, PointPrices};
use mop_store::settings::{RuleTarget, RuleValue};

use super::pricer::{History, Pricer, TypeGroups};
use super::{ValuedPoint, value_point};

/// A point the player took off the chart, valued as the chart would show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiddenPoint {
    /// Unix seconds of the point.
    pub at: i64,
    /// Its values, or why they could not be worked out.
    pub valued: Result<ValuedPoint, NetWorthError>,
}

/// A character whose data is at least this old at a point is left out of it when asked.
const LEFT_OUT_AGE: i64 = 604_800;

/// The points of a date range, valued, and the point before the last at the last point's prices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    /// One valued point per day, oldest first.
    pub points: Vec<ValuedPoint>,
    /// The point before the last, valued at the last point's prices; `None` with fewer than two.
    pub previous_at_latest_prices: Option<ValuedPoint>,
    /// Why the prices could not be read; the points are then valued without any.
    pub error: Option<String>,
}

/// Reads the records from `from` to `to`, keeps the last point of each day, drops points before
/// `from`, and values each at its own moment's prices, rules and PLEX count. A hidden point is no
/// point here, so its day shows the last point left on it, if any.
///
/// A record that names a character in `known` counts as that character's.
///
/// A character in `left_out` is removed from a point only when its data there is at least
/// 604,800 seconds old, so a fresher day still counts it. A price read that fails leaves `error`
/// set and values every point with no copy, history, rules, groups or PLEX units.
#[expect(
    clippy::too_many_arguments,
    reason = "the range, what is shown and whose records these are"
)]
pub fn load(
    store: &mut Store,
    sde: Option<&Sde>,
    from: i64,
    to: i64,
    shown: &BTreeSet<Part>,
    show_plex: bool,
    left_out: &BTreeSet<CharacterKey>,
    known: &BTreeMap<String, u64>,
) -> Result<Loaded, String> {
    let mut records = store
        .records(from, to)
        .map_err(|error| format!("Could not read net worth: {error}"))?;
    join_names(&mut records, known);
    let hidden: BTreeSet<i64> = hidden_moments(store)?.into_iter().collect();
    let mut built = points(&records).points;
    // The removal of a character still counts at a hidden moment, but makes no point there.
    built.retain(|point| !hidden.contains(&point.at));
    let mut days = daily(&built);
    days.retain(|point| point.at >= from);
    for point in &mut days {
        let carried: BTreeSet<CharacterKey> = long_carried(point, LEFT_OUT_AGE)
            .into_iter()
            .filter(|key| left_out.contains(key))
            .collect();
        if !carried.is_empty() {
            *point = leave_out(point, &carried);
        }
    }
    if days.is_empty() {
        return Ok(Loaded {
            points: Vec::new(),
            previous_at_latest_prices: None,
            error: None,
        });
    }

    let (inputs, error) = match PriceInputs::read(store, sde, &days, to) {
        Ok(inputs) => (inputs, None),
        Err(message) => (
            PriceInputs::empty(),
            Some(format!("Could not read the prices: {message}")),
        ),
    };

    let empty_rules = BTreeMap::new();
    let empty_plex = BTreeMap::new();
    let mut valued = Vec::with_capacity(days.len());
    for point in &days {
        let rules = inputs.rules.get(&point.at).unwrap_or(&empty_rules);
        let pricer = Pricer::new(
            point.at,
            inputs.copies.get(&point.at),
            &inputs.history,
            rules,
            inputs.app_wide,
            &inputs.groups,
        );
        valued.push(
            value_point(
                point,
                &pricer,
                inputs.plex.get(&point.at).unwrap_or(&empty_plex),
                shown,
                show_plex,
            )
            .map_err(|error| format!("Could not value net worth: {error}"))?,
        );
    }

    let previous_at_latest_prices = match days.as_slice() {
        [.., previous, last] => {
            let rules = inputs.rules.get(&last.at).unwrap_or(&empty_rules);
            let pricer = Pricer::new(
                last.at,
                inputs.copies.get(&last.at),
                &inputs.history,
                rules,
                inputs.app_wide,
                &inputs.groups,
            );
            Some(
                value_point(
                    previous,
                    &pricer,
                    inputs.plex.get(&previous.at).unwrap_or(&empty_plex),
                    shown,
                    show_plex,
                )
                .map_err(|error| format!("Could not value net worth: {error}"))?,
            )
        }
        _ => None,
    };

    Ok(Loaded {
        points: valued,
        previous_at_latest_prices,
        error,
    })
}

/// The moments of the hidden points, newest first.
fn hidden_moments(store: &Store) -> Result<Vec<i64>, String> {
    store
        .hidden_points()
        .map_err(|error| format!("Could not read the removed points: {error}"))
}

/// Reads every hidden point, newest first, each valued as the chart would show it if it alone were
/// put back: at its own moment's prices, rules and PLEX count, with every part and the vault.
pub fn load_hidden(
    store: &mut Store,
    sde: Option<&Sde>,
    known: &BTreeMap<String, u64>,
) -> Result<Vec<HiddenPoint>, String> {
    let shown: BTreeSet<Part> = Part::ALL.into_iter().collect();
    let mut out = Vec::new();
    for at in hidden_moments(store)? {
        let mut records = store
            .hidden_point_records(at)
            .map_err(|error| format!("Could not read a removed point: {error}"))?;
        join_names(&mut records, known);
        let Some(point) = points(&records)
            .points
            .into_iter()
            .find(|point| point.at == at)
        else {
            continue;
        };
        let inputs = PriceInputs::read(store, sde, std::slice::from_ref(&point), at)
            .map_err(|error| format!("Could not read a removed point's prices: {error}"))?;
        let empty_rules = BTreeMap::new();
        let empty_plex = BTreeMap::new();
        let pricer = Pricer::new(
            at,
            inputs.copies.get(&at),
            &inputs.history,
            inputs.rules.get(&at).unwrap_or(&empty_rules),
            inputs.app_wide,
            &inputs.groups,
        );
        let plex = inputs.plex.get(&at).unwrap_or(&empty_plex);
        // A sum too large to show must not keep the player from putting the point back.
        let valued = value_point(&point, &pricer, plex, &shown, true);
        out.push(HiddenPoint { at, valued });
    }
    Ok(out)
}

/// Everything the pricer needs, read once for the whole range.
struct PriceInputs {
    /// The price copies kept with the points, by the point's time.
    copies: BTreeMap<i64, PointPrices>,
    /// The price rules in force at each point, by the point's time.
    rules: BTreeMap<i64, BTreeMap<RuleTarget, RuleValue>>,
    /// The PLEX counts by account of each point, by the point's time.
    plex: BTreeMap<i64, BTreeMap<i64, u64>>,
    /// The app-wide price for a type with no rule of its own.
    app_wide: PriceRule,
    /// The group and category of each type the game data holds.
    groups: TypeGroups,
    /// The Forge's daily readings, when a point needs them.
    history: History,
}

impl PriceInputs {
    /// Reads every price input, stopping at the first failure. A point with no copy or only PLEX
    /// rows makes the Forge's history needed; without a Forge market it is empty.
    fn read(
        store: &mut Store,
        sde: Option<&Sde>,
        points: &[Point],
        to: i64,
    ) -> Result<Self, String> {
        let Some(first) = points.first() else {
            return Ok(Self::empty());
        };
        let copies: BTreeMap<i64, PointPrices> = store
            .point_prices(first.at, to)
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|copy| (copy.at, copy))
            .collect();
        let mut rules = BTreeMap::new();
        let mut plex = BTreeMap::new();
        for point in points {
            rules.insert(
                point.at,
                store
                    .price_rules_at(point.at)
                    .map_err(|error| error.to_string())?,
            );
            let counts = store.plex_at(point.at).map_err(|error| error.to_string())?;
            plex.insert(point.at, counts);
        }
        let app_wide = store.value_price().map_err(|error| error.to_string())?;
        let types = priced_types(points);
        let groups = type_groups(sde, &types)?;
        let needs_history = points
            .iter()
            .any(|point| !has_market_copy(copies.get(&point.at)));
        let history = if needs_history {
            forge_history(store, &types)?
        } else {
            History::new()
        };
        Ok(Self {
            copies,
            rules,
            plex,
            app_wide,
            groups,
            history,
        })
    }

    /// No prices at all, for when reading them failed.
    fn empty() -> Self {
        Self {
            copies: BTreeMap::new(),
            rules: BTreeMap::new(),
            plex: BTreeMap::new(),
            app_wide: PriceRule::SellFivePercent,
            groups: TypeGroups::new(),
            history: History::new(),
        }
    }
}

/// Whether a copy prices types other than PLEX, as the pricer decides it.
fn has_market_copy(copy: Option<&PointPrices>) -> bool {
    copy.is_some_and(|copy| copy.rows.keys().any(|(type_id, _)| *type_id != PLEX))
}

/// The types of the assets and job outputs of every point, plus PLEX.
fn priced_types(points: &[Point]) -> BTreeSet<TypeId> {
    let mut types = BTreeSet::from([PLEX]);
    for point in points {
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
    }
    types
}

/// The group and category of each type the game data holds; an unknown type is absent.
fn type_groups(sde: Option<&Sde>, types: &BTreeSet<TypeId>) -> Result<TypeGroups, String> {
    let mut groups = TypeGroups::new();
    let Some(sde) = sde else {
        return Ok(groups);
    };
    for type_id in types {
        if let Some(item) = sde.item(*type_id).map_err(|error| error.to_string())? {
            groups.insert(*type_id, (item.group_id, item.category_id));
        }
    }
    Ok(groups)
}

/// The Forge's readings of `types`, both sides, from the Region market at the Forge's place.
/// The market's enabled flag is not read: a disabled market keeps its history.
fn forge_history(store: &Store, types: &BTreeSet<TypeId>) -> Result<History, String> {
    let markets = store.history_markets().map_err(|error| error.to_string())?;
    let Some(market) = markets
        .iter()
        .find(|market| market.kind == MarketKind::Region && market.place == u64::from(FORGE))
    else {
        return Ok(History::new());
    };
    let mut history = History::new();
    for type_id in types {
        for side in [Side::Sell, Side::Buy] {
            let readings: Vec<(i64, SummaryRow)> = store
                .series(market.id, *type_id, side)
                .map_err(|error| error.to_string())?;
            history.insert((*type_id, side), readings);
        }
    }
    Ok(history)
}

#[cfg(test)]
mod tests {
    use mop_core::money::Money;
    use mop_core::net_worth::{CharacterKey, ContractHoldings, Holdings, Member, Record};

    use super::*;

    #[test]
    fn goods_on_contract_are_priced_too() {
        let goods = Holdings {
            wallet: None,
            assets: None,
            sell_orders: None,
            buy_escrow: None,
            jobs_output: None,
            contracts: Some(ContractHoldings {
                items: BTreeMap::from([(17_715, 1)]),
                ..ContractHoldings::default()
            }),
        };
        let point = Point {
            at: 1,
            members: BTreeMap::from([(
                CharacterKey::Id(1),
                Member {
                    record_at: 1,
                    snapshot: Snapshot::Seen(goods),
                },
            )]),
        };
        assert_eq!(priced_types(&[point]), BTreeSet::from([PLEX, 17_715]));
    }
    const DAY: i64 = 86_400;
    /// 2026-11-23 14:05 UTC and 19:40 UTC.
    const EARLY: i64 = 1_795_442_700;
    const LATE: i64 = 1_795_462_800;

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("a test amount")
    }

    fn open_store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().expect("a temp folder");
        let store = Store::open(&dir.path().join("user.sqlite"), 1_000)
            .expect("the store opens")
            .store;
        (dir, store)
    }

    fn add(store: &mut Store, id: u64, at: i64, wallet: &str, tritanium: u64) {
        store
            .add_record(&Record {
                character: CharacterKey::Id(id),
                at,
                snapshot: Snapshot::Seen(Holdings {
                    wallet: Some(isk(wallet)),
                    assets: Some(BTreeMap::from([(34, tritanium)])),
                    sell_orders: Some(Money::ZERO),
                    buy_escrow: Some(Money::ZERO),
                    jobs_output: Some(BTreeMap::new()),
                    contracts: Some(ContractHoldings::default()),
                }),
            })
            .expect("the record is written");
        let price = isk("4.00");
        let row = SummaryRow {
            min: price,
            max: price,
            weighted_average: price,
            median: price,
            five_percent: price,
            volume: 1,
            orders: 1,
        };
        store
            .save_point_prices(&PointPrices {
                at,
                published_at: Some(at),
                rows: BTreeMap::from([((34, Side::Sell), row)]),
            })
            .expect("the prices are written");
    }

    fn load_all(store: &mut Store) -> Loaded {
        let shown = Part::ALL.into_iter().collect();
        load(
            store,
            None,
            0,
            LATE + DAY,
            &shown,
            true,
            &BTreeSet::new(),
            &BTreeMap::new(),
        )
        .expect("the points load")
    }

    fn totals(loaded: &Loaded) -> Vec<(i64, Money)> {
        loaded
            .points
            .iter()
            .map(|point| (point.value.at, point.total))
            .collect()
    }

    /// Two characters the day before; on the 23rd a right update and then one ten times too high,
    /// which only the first character is in; on the 24th an update of the second alone.
    fn spike(store: &mut Store) {
        add(store, 1, EARLY - DAY, "100,000,000.00", 1_000_000_000);
        add(store, 2, EARLY - DAY, "7,000,000.25", 0);
        add(store, 1, EARLY, "200,000,000.00", 1_200_000_000);
        add(store, 1, LATE, "200,000,000.00", 12_000_000_000);
        add(store, 2, EARLY + DAY, "8,000,000.50", 0);
    }

    #[test]
    fn a_hidden_point_gives_its_day_to_the_update_before_it_and_comes_back_unchanged() {
        let (_dir, mut store) = open_store();
        spike(&mut store);
        let before = load_all(&mut store);
        assert_eq!(
            totals(&before),
            vec![
                (EARLY - DAY, isk("4,107,000,000.25")),
                (LATE, isk("48,207,000,000.25")),
                (EARLY + DAY, isk("48,208,000,000.50")),
            ]
        );

        assert!(store.hide_point(LATE, LATE + DAY).expect("hide"));

        // The day after carried the wrong amount too, and now carries the right one.
        assert_eq!(
            totals(&load_all(&mut store)),
            vec![
                (EARLY - DAY, isk("4,107,000,000.25")),
                (EARLY, isk("5,007,000,000.25")),
                (EARLY + DAY, isk("5,008,000,000.50")),
            ]
        );
        assert!(store.show_point(LATE).expect("show"));
        assert_eq!(load_all(&mut store), before);
    }

    /// jEve's history names a character; the app's own records use its id.
    #[test]
    fn imported_history_by_name_is_not_counted_beside_the_apps_own_records() {
        let (_dir, mut store) = open_store();
        store
            .import_records(&[Record {
                character: CharacterKey::Name("Main".to_owned()),
                at: EARLY - DAY,
                snapshot: Snapshot::Imported(BTreeMap::from([(
                    Part::Wallet,
                    isk("900,000,000.00"),
                )])),
            }])
            .expect("the import is written");
        add(&mut store, 1, EARLY, "200,000,000.00", 0);

        let known = BTreeMap::from([("Main".to_owned(), 1)]);
        let shown = Part::ALL.into_iter().collect();
        let none = BTreeSet::new();
        let loaded = load(&mut store, None, 0, LATE + DAY, &shown, true, &none, &known)
            .expect("the points load");
        let last = loaded.points.last().expect("a point");
        assert_eq!(
            last.members.keys().collect::<Vec<_>>(),
            [&CharacterKey::Id(1)]
        );
        assert_eq!(
            totals(&loaded),
            vec![
                (EARLY - DAY, isk("900,000,000.00")),
                (EARLY, isk("200,000,000.00")),
            ]
        );
    }

    fn import(store: &mut Store, name: &str, at: i64, wallet: &str) {
        store
            .import_records(&[Record {
                character: CharacterKey::Name(name.to_owned()),
                at,
                snapshot: Snapshot::Imported(BTreeMap::from([(Part::Wallet, isk(wallet))])),
            }])
            .expect("the import is written");
    }

    fn load_known(store: &mut Store, from: i64) -> Loaded {
        let known = BTreeMap::from([("Main".to_owned(), 1)]);
        let shown = Part::ALL.into_iter().collect();
        let to = LATE + 2 * DAY;
        load(
            store,
            None,
            from,
            to,
            &shown,
            true,
            &BTreeSet::new(),
            &known,
        )
        .expect("the points load")
    }

    #[test]
    fn a_removed_character_takes_its_history_by_name_with_it() {
        let (_dir, mut store) = open_store();
        import(&mut store, "Main", EARLY - DAY, "900,000,000.00");
        // jEve kept writing after the app's first record, and after the removal.
        import(&mut store, "Main", LATE + 60, "950,000,000.00");
        add(&mut store, 1, EARLY, "200,000,000.00", 0);
        store
            .add_record(&Record {
                character: CharacterKey::Id(1),
                at: LATE,
                snapshot: Snapshot::Removed,
            })
            .expect("the removal is written");
        add(&mut store, 2, EARLY + DAY, "8,000,000.50", 0);

        assert_eq!(
            totals(&load_known(&mut store, 0)),
            vec![
                (EARLY - DAY, isk("900,000,000.00")),
                (LATE, Money::ZERO),
                (EARLY + DAY, isk("8,000,000.50")),
            ]
        );
        // A range that starts after the removal holds none of the app's earlier records.
        assert_eq!(
            totals(&load_known(&mut store, LATE + 1)),
            vec![(EARLY + DAY, isk("8,000,000.50"))]
        );
    }

    #[test]
    fn a_name_that_is_no_known_character_stays_its_own_row() {
        let (_dir, mut store) = open_store();
        import(&mut store, "Old Alt", EARLY - DAY, "5,000,000.00");
        import(&mut store, "Some Corporation", EARLY - DAY, "7,000,000.00");
        add(&mut store, 1, EARLY, "200,000,000.00", 0);

        let loaded = load_known(&mut store, 0);
        let last = loaded.points.last().expect("a point");
        assert_eq!(
            last.members.keys().collect::<Vec<_>>(),
            [
                &CharacterKey::Id(1),
                &CharacterKey::Name("Old Alt".to_owned()),
                &CharacterKey::Name("Some Corporation".to_owned()),
            ]
        );
        assert_eq!(last.total, isk("212,000,000.00"));
    }

    #[test]
    fn a_day_whose_every_update_is_hidden_has_no_point() {
        let (_dir, mut store) = open_store();
        spike(&mut store);
        store.hide_point(LATE, LATE).expect("hide");
        store.hide_point(EARLY, LATE).expect("hide");

        assert_eq!(
            totals(&load_all(&mut store)),
            vec![
                (EARLY - DAY, isk("4,107,000,000.25")),
                (EARLY + DAY, isk("4,108,000,000.50")),
            ]
        );
    }

    #[test]
    fn the_hidden_points_are_listed_with_the_values_the_chart_showed() {
        let (_dir, mut store) = open_store();
        spike(&mut store);
        let before = load_all(&mut store);
        assert_eq!(
            load_hidden(&mut store, None, &BTreeMap::new()).expect("none"),
            Vec::new()
        );
        store.hide_point(EARLY - DAY, LATE).expect("hide");
        assert_eq!(
            load_hidden(&mut store, None, &BTreeMap::new()).expect("one"),
            vec![HiddenPoint {
                at: EARLY - DAY,
                valued: Ok(before.points.first().expect("the first day").clone()),
            }]
        );
        store.show_point(EARLY - DAY).expect("show");
        store.hide_point(LATE, LATE).expect("hide");
        assert_eq!(
            load_hidden(&mut store, None, &BTreeMap::new()).expect("one"),
            vec![HiddenPoint {
                at: LATE,
                valued: Ok(before.points.get(1).expect("the second day").clone()),
            }]
        );
    }

    #[test]
    fn a_hidden_point_too_large_to_add_up_is_listed_without_values() {
        let (_dir, mut store) = open_store();
        add(&mut store, 1, EARLY, "100.00", 0);
        add(&mut store, 1, LATE, "100.00", 900_000_000_000_000);
        let shown = Part::ALL.into_iter().collect();
        assert!(
            load(
                &mut store,
                None,
                0,
                LATE,
                &shown,
                true,
                &BTreeSet::new(),
                &BTreeMap::new()
            )
            .is_err(),
            "the chart cannot add the point up"
        );

        store.hide_point(LATE, LATE).expect("hide");

        assert_eq!(totals(&load_all(&mut store)), vec![(EARLY, isk("100.00"))]);
        assert_eq!(
            load_hidden(&mut store, None, &BTreeMap::new()).expect("one"),
            vec![HiddenPoint {
                at: LATE,
                valued: Err(NetWorthError::Overflow),
            }]
        );
    }

    #[test]
    fn hiding_the_moment_a_character_left_the_app_makes_no_point_and_keeps_it_out() {
        let (_dir, mut store) = open_store();
        add(&mut store, 1, EARLY - DAY, "100.00", 0);
        add(&mut store, 2, EARLY - DAY, "7.00", 0);
        store
            .add_record(&Record {
                character: CharacterKey::Id(2),
                at: EARLY,
                snapshot: Snapshot::Removed,
            })
            .expect("the removal is written");
        add(&mut store, 1, EARLY + DAY, "101.00", 0);
        store.hide_point(EARLY, LATE).expect("hide");

        assert_eq!(
            totals(&load_all(&mut store)),
            vec![(EARLY - DAY, isk("107.00")), (EARLY + DAY, isk("101.00")),]
        );
    }
}
