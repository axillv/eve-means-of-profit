//! Stockpiles: named lists of targets, which can include other stockpiles, and what the user has
//! against them. Pure: the caller passes in the stock and the prices.
//!
//! A stockpile counts every unit in its scope. Two stockpiles may count the same units; reservations
//! are what stop them being used twice.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::industry::TypeId;
use crate::money::Money;
use crate::stock::{CharacterId, LocationId, ResolvedAsset};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stockpile {
    pub id: i64,
    pub name: String,
    pub group: Option<String>,
    pub multiplier: u32,
    pub targets: Vec<Target>,
    pub includes: Vec<Include>,
    pub filters: Vec<Filter>,
    /// The percent full below which the stockpile warns; 0 to 100.
    pub warn_under: u8,
    /// The freight service that moves what is short.
    pub freight: Option<i64>,
    /// Where the materials for what is short are held.
    pub materials_at: Place,
}

/// The default percent full a stockpile warns below.
pub const DEFAULT_WARN_UNDER: u8 = 50;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Target {
    pub type_id: TypeId,
    pub units: u64,
    /// The units are wanted as they are, not multiplied by the stockpile's multiplier.
    pub ignore_multiplier: bool,
    /// The hub whose need this target follows, or `None` for a typed target.
    pub follows: Option<i64>,
    /// True when the target is built rather than bought.
    pub build: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Include {
    pub stockpile_id: i64,
    pub count: u32,
}

/// Which stock counts: a character, a place and a source. An entry counts when one filter matches it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filter {
    pub characters: Characters,
    pub place: Place,
    pub sources: BTreeSet<Source>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Characters {
    All,
    Only(BTreeSet<CharacterId>),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Place {
    #[default]
    Everywhere,
    Location(LocationId),
    System(u32),
    Region(u32),
}

/// What each hub is short of an item, by hub id and type. A missing key means not known.
pub type HubNeeds = BTreeMap<(i64, TypeId), u64>;

/// What is wanted of one type, and where the want comes from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wanted {
    pub units: u64,
    /// The hubs whose need contributes to the want.
    pub follows: BTreeSet<i64>,
    /// True when a followed target's need is not known.
    pub unknown: bool,
    /// True when any contributing target is built.
    pub build: bool,
}

/// Where stock can be. A filter lists the ones it counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    Assets,
    SellOrders,
    BuyOrders,
    Jobs,
}

/// One unit count the caller found for an order or a job: the units sit at `place`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub character_id: CharacterId,
    pub type_id: TypeId,
    pub place: LocationId,
    pub units: u64,
}

/// The stock the caller found, one list per source.
#[derive(Debug, Clone, Copy)]
pub struct Stock<'a> {
    pub assets: &'a [ResolvedAsset],
    pub sell_orders: &'a [Held],
    pub buy_orders: &'a [Held],
    pub jobs: &'a [Held],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StockpileError {
    /// An include names a stockpile that is not in the set.
    Missing(i64),
    /// The ids from a stockpile around an include loop back to it, e.g. `[3, 1, 3]`.
    Loop(Vec<i64>),
    OutOfRange,
}

impl fmt::Display for StockpileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(id) => write!(f, "stockpile {id} does not exist"),
            Self::Loop(path) => {
                let path: Vec<String> = path.iter().map(i64::to_string).collect();
                write!(f, "stockpiles include themselves: {}", path.join(" → "))
            }
            Self::OutOfRange => {
                write!(f, "the counts add up to more than fit in a count")
            }
        }
    }
}

impl std::error::Error for StockpileError {}

/// The ids from `id` to the first id that repeats, when an include leads back to a stockpile
/// already on the way there. `None` when no loop is reachable from `id`.
pub fn include_loop(id: i64, all: &BTreeMap<i64, Stockpile>) -> Option<Vec<i64>> {
    visit(id, all, &mut Vec::new(), &mut BTreeSet::new())
}

fn visit(
    id: i64,
    all: &BTreeMap<i64, Stockpile>,
    path: &mut Vec<i64>,
    done: &mut BTreeSet<i64>,
) -> Option<Vec<i64>> {
    if let Some(at) = path.iter().position(|&on_path| on_path == id) {
        let mut found: Vec<i64> = path.iter().skip(at).copied().collect();
        found.push(id);
        return Some(found);
    }
    if done.contains(&id) {
        return None;
    }
    // A missing stockpile has no includes to follow; `targets` reports it.
    let stockpile = all.get(&id)?;
    path.push(id);
    for include in &stockpile.includes {
        if let Some(found) = visit(include.stockpile_id, all, path, done) {
            return Some(found);
        }
    }
    path.pop();
    done.insert(id);
    None
}

/// What one expansion reaches for a type before includes are scaled: typed units take the
/// multiplier and include count, followed units never do.
#[derive(Default)]
struct Accum {
    typed: u64,
    followed: u64,
    follows: BTreeSet<i64>,
    unknown: bool,
    build: bool,
}

/// The units wanted per type for stockpile `id`, with its includes expanded.
pub fn targets(
    id: i64,
    all: &BTreeMap<i64, Stockpile>,
    needs: &HubNeeds,
) -> Result<BTreeMap<TypeId, Wanted>, StockpileError> {
    if let Some(path) = include_loop(id, all) {
        return Err(StockpileError::Loop(path));
    }
    let mut seen = BTreeSet::new();
    expand(id, all, needs, &mut seen)?
        .into_iter()
        .map(|(type_id, accum)| {
            let units = accum
                .typed
                .checked_add(accum.followed)
                .ok_or(StockpileError::OutOfRange)?;
            Ok((
                type_id,
                Wanted {
                    units,
                    follows: accum.follows,
                    unknown: accum.unknown,
                    build: accum.build,
                },
            ))
        })
        .collect()
}

/// `targets` once there is known to be no loop. `seen` holds each followed (hub, type) already
/// counted so the same need reached twice counts once.
fn expand(
    id: i64,
    all: &BTreeMap<i64, Stockpile>,
    needs: &HubNeeds,
    seen: &mut BTreeSet<(i64, TypeId)>,
) -> Result<BTreeMap<TypeId, Accum>, StockpileError> {
    let stockpile = all.get(&id).ok_or(StockpileError::Missing(id))?;
    let multiplier = u64::from(stockpile.multiplier);
    let mut wanted: BTreeMap<TypeId, Accum> = BTreeMap::new();
    for target in &stockpile.targets {
        let want = wanted.entry(target.type_id).or_default();
        want.build |= target.build;
        if let Some(hub) = target.follows {
            want.follows.insert(hub);
            if seen.insert((hub, target.type_id)) {
                match needs.get(&(hub, target.type_id)) {
                    Some(&units) => {
                        want.followed = want
                            .followed
                            .checked_add(units)
                            .ok_or(StockpileError::OutOfRange)?;
                    }
                    None => want.unknown = true,
                }
            }
        } else {
            let units = if target.ignore_multiplier {
                target.units
            } else {
                target
                    .units
                    .checked_mul(multiplier)
                    .ok_or(StockpileError::OutOfRange)?
            };
            want.typed = want
                .typed
                .checked_add(units)
                .ok_or(StockpileError::OutOfRange)?;
        }
    }
    for include in &stockpile.includes {
        let factor = multiplier
            .checked_mul(u64::from(include.count))
            .ok_or(StockpileError::OutOfRange)?;
        for (type_id, inner) in expand(include.stockpile_id, all, needs, seen)? {
            let want = wanted.entry(type_id).or_default();
            let scaled = inner
                .typed
                .checked_mul(factor)
                .ok_or(StockpileError::OutOfRange)?;
            want.typed = want
                .typed
                .checked_add(scaled)
                .ok_or(StockpileError::OutOfRange)?;
            want.followed = want
                .followed
                .checked_add(inner.followed)
                .ok_or(StockpileError::OutOfRange)?;
            want.follows.extend(inner.follows);
            want.unknown |= inner.unknown;
            want.build |= inner.build;
        }
    }
    Ok(wanted)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Have {
    pub assets: u64,
    pub sell_orders: u64,
    pub buy_orders: u64,
    pub jobs: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    Part,
    Short,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub type_id: TypeId,
    pub target: u64,
    pub have: Have,
    pub total: u64,
    /// The units still missing; 0 when the total reaches the target.
    pub short: u64,
    pub status: Status,
    /// The hubs whose need contributes to the target.
    pub follows: BTreeSet<i64>,
    /// True when a followed target's need is not known.
    pub unknown: bool,
    /// True when any contributing target is built.
    pub build: bool,
}

/// What the user has against stockpile `id`, one line per wanted type. Only `id`'s own filters
/// apply: the stockpiles it includes are a list of targets here.
pub fn have(
    id: i64,
    all: &BTreeMap<i64, Stockpile>,
    stock: &Stock<'_>,
    locate: &dyn Fn(LocationId) -> Option<(u32, u32)>,
    needs: &HubNeeds,
) -> Result<Vec<Line>, StockpileError> {
    let wanted = targets(id, all, needs)?;
    let filters = &all.get(&id).ok_or(StockpileError::Missing(id))?.filters;
    let mut haves: BTreeMap<TypeId, Have> = wanted.keys().map(|&t| (t, Have::default())).collect();

    for asset in stock.assets.iter().filter(|a| a.counts_as_stock) {
        if matches_any(
            filters,
            asset.character_id,
            asset.place,
            locate,
            Source::Assets,
        ) {
            credit(&mut haves, asset.asset.type_id, asset.asset.quantity, |h| {
                &mut h.assets
            })?;
        }
    }
    for held in stock.sell_orders {
        if matches_any(
            filters,
            held.character_id,
            held.place,
            locate,
            Source::SellOrders,
        ) {
            credit(&mut haves, held.type_id, held.units, |h| &mut h.sell_orders)?;
        }
    }
    for held in stock.buy_orders {
        if matches_any(
            filters,
            held.character_id,
            held.place,
            locate,
            Source::BuyOrders,
        ) {
            credit(&mut haves, held.type_id, held.units, |h| &mut h.buy_orders)?;
        }
    }
    for held in stock.jobs {
        if matches_any(filters, held.character_id, held.place, locate, Source::Jobs) {
            credit(&mut haves, held.type_id, held.units, |h| &mut h.jobs)?;
        }
    }

    wanted
        .into_iter()
        .map(|(type_id, wanted)| {
            let target = wanted.units;
            let have = haves.remove(&type_id).unwrap_or_default();
            let total = [have.assets, have.sell_orders, have.buy_orders, have.jobs]
                .into_iter()
                .try_fold(0_u64, u64::checked_add)
                .ok_or(StockpileError::OutOfRange)?;
            // A floor at 0 is meant here: a stockpile holding more than its target is short 0, never a negative count.
            let short = target.saturating_sub(total);
            let status = if target == 0 || total >= target {
                Status::Ok
            } else if total == 0 {
                Status::Short
            } else {
                Status::Part
            };
            Ok(Line {
                type_id,
                target,
                have,
                total,
                short,
                status,
                follows: wanted.follows,
                unknown: wanted.unknown,
                build: wanted.build,
            })
        })
        .collect()
}

/// How full a line is against its target as a whole percent, capped at 100. `None` when the
/// target is 0.
pub fn percent_full(have: u64, target: u64) -> Option<u8> {
    if target == 0 {
        return None;
    }
    let percent = u128::from(have)
        .checked_mul(100)?
        .checked_div(u128::from(target))?
        .min(100);
    u8::try_from(percent).ok()
}

/// Whether a stockpile with these filters counts a running job of `character` that delivers to
/// `place`.
pub fn counts_job(
    filters: &[Filter],
    character: CharacterId,
    place: LocationId,
    locate: &dyn Fn(LocationId) -> Option<(u32, u32)>,
) -> bool {
    matches_any(filters, character, place, locate, Source::Jobs)
}

/// True when some filter takes this entry: its character, its place and the entry's source.
pub(crate) fn matches_any(
    filters: &[Filter],
    character: CharacterId,
    place: LocationId,
    locate: &dyn Fn(LocationId) -> Option<(u32, u32)>,
    source: Source,
) -> bool {
    filters.iter().any(|filter| {
        let by_character = match &filter.characters {
            Characters::All => true,
            Characters::Only(set) => set.contains(&character),
        };
        by_character
            && place_matches(filter.place, place, locate)
            && filter.sources.contains(&source)
    })
}

fn place_matches(
    wanted: Place,
    place: LocationId,
    locate: &dyn Fn(LocationId) -> Option<(u32, u32)>,
) -> bool {
    match wanted {
        Place::Everywhere => true,
        Place::Location(id) => id == place,
        Place::System(system) => locate(place).is_some_and(|(found, _)| found == system),
        Place::Region(region) => locate(place).is_some_and(|(_, found)| found == region),
    }
}

fn credit(
    haves: &mut BTreeMap<TypeId, Have>,
    type_id: TypeId,
    units: u64,
    slot: fn(&mut Have) -> &mut u64,
) -> Result<(), StockpileError> {
    let Some(have) = haves.get_mut(&type_id) else {
        return Ok(());
    };
    let field = slot(have);
    *field = field.checked_add(units).ok_or(StockpileError::OutOfRange)?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortfall {
    pub value: Money,
    /// The types that are short but have no price; they add nothing to `value`.
    pub unpriced: Vec<TypeId>,
}

/// What the missing units cost at the given prices.
pub fn shortfall(
    lines: &[Line],
    price: &dyn Fn(TypeId) -> Option<Money>,
) -> Result<Shortfall, StockpileError> {
    let mut value: i128 = 0;
    let mut unpriced = Vec::new();
    for line in lines.iter().filter(|line| line.short > 0) {
        match price(line.type_id) {
            Some(each) => {
                let part = i128::from(line.short)
                    .checked_mul(i128::from(each.ten_thousandths()))
                    .ok_or(StockpileError::OutOfRange)?;
                value = value.checked_add(part).ok_or(StockpileError::OutOfRange)?;
            }
            None => unpriced.push(line.type_id),
        }
    }
    let ten_thousandths = i64::try_from(value)
        .ok()
        .ok_or(StockpileError::OutOfRange)?;
    Ok(Shortfall {
        value: Money::from_ten_thousandths(ten_thousandths),
        unpriced,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: CharacterId = 2_112_000_001;
    const ALT: CharacterId = 2_112_000_002;
    const JITA_4_4: LocationId = 60_003_760;
    const JITA_SYSTEM: u32 = 30_000_142;
    const THE_FORGE: u32 = 10_000_002;
    const STRUCTURE: LocationId = 1_035_466_617_946;
    const ELSEWHERE: LocationId = 60_008_494;

    fn locate(place: LocationId) -> Option<(u32, u32)> {
        match place {
            JITA_4_4 | STRUCTURE => Some((JITA_SYSTEM, THE_FORGE)),
            ELSEWHERE => Some((30_002_187, 10_000_043)),
            _ => None,
        }
    }

    fn target(type_id: TypeId, units: u64) -> Target {
        Target {
            type_id,
            units,
            ignore_multiplier: false,
            ..Target::default()
        }
    }

    fn stockpile(
        id: i64,
        multiplier: u32,
        targets: Vec<Target>,
        includes: Vec<Include>,
        filters: Vec<Filter>,
    ) -> Stockpile {
        Stockpile {
            id,
            name: format!("Stockpile {id}"),
            group: None,
            multiplier,
            targets,
            includes,
            filters,
            warn_under: DEFAULT_WARN_UNDER,
            freight: None,
            materials_at: Place::Everywhere,
        }
    }

    fn units_of(
        id: i64,
        all: &BTreeMap<i64, Stockpile>,
        needs: &HubNeeds,
    ) -> Result<BTreeMap<TypeId, u64>, StockpileError> {
        targets(id, all, needs).map(|wanted| {
            wanted
                .into_iter()
                .map(|(type_id, wanted)| (type_id, wanted.units))
                .collect()
        })
    }

    fn include(stockpile_id: i64, count: u32) -> Include {
        Include {
            stockpile_id,
            count,
        }
    }

    fn all(list: Vec<Stockpile>) -> BTreeMap<i64, Stockpile> {
        list.into_iter().map(|s| (s.id, s)).collect()
    }

    /// Kit (1), Hammer (2) and Weekly (3), as the spec's acceptance set has them.
    fn set() -> BTreeMap<i64, Stockpile> {
        all(vec![
            stockpile(
                1,
                1,
                vec![target(100, 10), target(200, 50), target(300, 5)],
                vec![],
                vec![],
            ),
            stockpile(2, 1, vec![target(100, 20), target(300, 30)], vec![], vec![]),
            stockpile(
                3,
                2,
                vec![
                    target(100, 1),
                    Target {
                        type_id: 400,
                        units: 7,
                        ignore_multiplier: true,
                        ..Target::default()
                    },
                ],
                vec![include(1, 3), include(2, 5)],
                vec![],
            ),
        ])
    }

    fn asset(
        character: CharacterId,
        type_id: TypeId,
        place: LocationId,
        quantity: u64,
        counts: bool,
    ) -> ResolvedAsset {
        ResolvedAsset {
            character_id: character,
            asset: crate::stock::Asset {
                item_id: 0,
                type_id,
                location_id: place,
                flag: None,
                quantity,
                singleton: false,
            },
            place,
            counts_as_stock: counts,
        }
    }

    fn held(character: CharacterId, type_id: TypeId, place: LocationId, units: u64) -> Held {
        Held {
            character_id: character,
            type_id,
            place,
            units,
        }
    }

    fn sources(listed: &[Source]) -> BTreeSet<Source> {
        listed.iter().copied().collect()
    }

    fn only(characters: &[CharacterId]) -> Characters {
        Characters::Only(characters.iter().copied().collect())
    }

    #[test]
    fn targets_scale_by_the_multiplier_and_expand_includes() {
        let all = set();
        let needs = HubNeeds::new();

        assert_eq!(
            units_of(1, &all, &needs),
            Ok(BTreeMap::from([(100, 10), (200, 50), (300, 5)]))
        );
        assert_eq!(
            units_of(3, &all, &needs),
            Ok(BTreeMap::from([
                (100, 262),
                (200, 300),
                (300, 330),
                (400, 7)
            ]))
        );
    }

    #[test]
    fn a_loop_through_includes_is_reported_with_its_path() {
        let mut all = set();
        all.get_mut(&1).expect("kit").includes.push(include(3, 1));

        assert_eq!(
            targets(3, &all, &HubNeeds::new()),
            Err(StockpileError::Loop(vec![3, 1, 3]))
        );
    }

    #[test]
    fn an_include_of_an_unknown_stockpile_is_reported() {
        let mut all = set();
        all.get_mut(&3)
            .expect("weekly")
            .includes
            .push(include(9, 1));

        assert_eq!(
            targets(3, &all, &HubNeeds::new()),
            Err(StockpileError::Missing(9))
        );
    }

    #[test]
    fn a_count_that_overflows_is_out_of_range() {
        let all = all(vec![stockpile(
            1,
            4_294_967_295,
            vec![target(100, u64::MAX)],
            vec![],
            vec![],
        )]);

        assert_eq!(
            targets(1, &all, &HubNeeds::new()),
            Err(StockpileError::OutOfRange)
        );
    }

    #[test]
    fn a_multiplier_of_zero_gives_zero_units_except_ignored_targets() {
        let all = all(vec![stockpile(
            1,
            0,
            vec![
                target(100, 10),
                Target {
                    type_id: 400,
                    units: 7,
                    ignore_multiplier: true,
                    ..Target::default()
                },
            ],
            vec![],
            vec![],
        )]);

        assert_eq!(
            units_of(1, &all, &HubNeeds::new()),
            Ok(BTreeMap::from([(100, 0), (400, 7)]))
        );
    }

    #[test]
    fn a_type_listed_twice_is_summed() {
        let all = all(vec![stockpile(
            1,
            1,
            vec![target(100, 10), target(100, 5)],
            vec![],
            vec![],
        )]);

        assert_eq!(
            units_of(1, &all, &HubNeeds::new()),
            Ok(BTreeMap::from([(100, 15)]))
        );
    }

    #[test]
    fn stock_counts_once_per_entry_through_the_filters_that_match_it() {
        let mut all = set();
        all.get_mut(&1).expect("kit").filters = vec![
            Filter {
                characters: Characters::All,
                place: Place::Location(JITA_4_4),
                sources: sources(&[Source::Assets, Source::SellOrders]),
            },
            Filter {
                characters: only(&[MAIN]),
                place: Place::System(JITA_SYSTEM),
                sources: sources(&[Source::Assets, Source::Jobs]),
            },
        ];
        let assets = [
            asset(MAIN, 100, JITA_4_4, 4, true),
            asset(ALT, 100, JITA_4_4, 3, true),
            asset(ALT, 100, STRUCTURE, 5, true),
            asset(MAIN, 100, JITA_4_4, 1, false),
            asset(MAIN, 200, JITA_4_4, 20, true),
        ];
        let stock = Stock {
            assets: &assets,
            sell_orders: &[held(MAIN, 100, JITA_4_4, 6)],
            buy_orders: &[held(MAIN, 100, JITA_4_4, 100)],
            jobs: &[held(MAIN, 100, STRUCTURE, 10)],
        };

        let lines = have(1, &all, &stock, &locate, &HubNeeds::new()).expect("have");

        assert_eq!(
            lines,
            vec![
                Line {
                    type_id: 100,
                    target: 10,
                    have: Have {
                        assets: 7,
                        sell_orders: 6,
                        buy_orders: 0,
                        jobs: 10,
                    },
                    total: 23,
                    short: 0,
                    status: Status::Ok,
                    follows: BTreeSet::new(),
                    unknown: false,
                    build: false,
                },
                Line {
                    type_id: 200,
                    target: 50,
                    have: Have {
                        assets: 20,
                        ..Have::default()
                    },
                    total: 20,
                    short: 30,
                    status: Status::Part,
                    follows: BTreeSet::new(),
                    unknown: false,
                    build: false,
                },
                Line {
                    type_id: 300,
                    target: 5,
                    have: Have::default(),
                    total: 0,
                    short: 5,
                    status: Status::Short,
                    follows: BTreeSet::new(),
                    unknown: false,
                    build: false,
                },
            ]
        );
    }

    #[test]
    fn a_region_filter_takes_the_places_in_it() {
        let mut all = set();
        all.get_mut(&1).expect("kit").filters = vec![Filter {
            characters: Characters::All,
            place: Place::Region(THE_FORGE),
            sources: sources(&[Source::Assets]),
        }];
        let assets = [
            asset(MAIN, 100, JITA_4_4, 4, true),
            asset(ALT, 100, JITA_4_4, 3, true),
            asset(ALT, 100, STRUCTURE, 5, true),
            asset(MAIN, 100, JITA_4_4, 1, false),
        ];
        let stock = Stock {
            assets: &assets,
            sell_orders: &[],
            buy_orders: &[],
            jobs: &[],
        };

        let forge = have(1, &all, &stock, &locate, &HubNeeds::new()).expect("have");
        assert_eq!(forge[0].have.assets, 12);

        all.get_mut(&1).expect("kit").filters[0].place = Place::Region(10_000_043);
        let elsewhere = have(1, &all, &stock, &locate, &HubNeeds::new()).expect("have");
        assert_eq!(elsewhere[0].have.assets, 0);
    }

    #[test]
    fn a_place_the_locator_does_not_know_counts_only_for_everywhere() {
        let mut all = set();
        let unknown = 42;
        let assets = [asset(MAIN, 100, unknown, 9, true)];
        let stock = Stock {
            assets: &assets,
            sell_orders: &[],
            buy_orders: &[],
            jobs: &[],
        };
        let filter = |place| Filter {
            characters: Characters::All,
            place,
            sources: sources(&[Source::Assets]),
        };

        all.get_mut(&1).expect("kit").filters = vec![filter(Place::Region(THE_FORGE))];
        assert_eq!(
            have(1, &all, &stock, &locate, &HubNeeds::new()).expect("have")[0].total,
            0
        );

        all.get_mut(&1).expect("kit").filters = vec![filter(Place::Everywhere)];
        assert_eq!(
            have(1, &all, &stock, &locate, &HubNeeds::new()).expect("have")[0].total,
            9
        );
    }

    #[test]
    fn without_filters_every_line_is_short() {
        let all = set();
        let stock = Stock {
            assets: &[asset(MAIN, 100, JITA_4_4, 4, true)],
            sell_orders: &[held(MAIN, 100, JITA_4_4, 6)],
            buy_orders: &[],
            jobs: &[],
        };

        let lines = have(1, &all, &stock, &locate, &HubNeeds::new()).expect("have");

        assert!(
            lines
                .iter()
                .all(|line| line.total == 0 && line.status == Status::Short)
        );
        assert_eq!(lines.len(), 3);
    }

    #[test]
    fn shortfall_prices_the_missing_units_and_names_the_unpriced_types() {
        let all = set();
        let stock = Stock {
            assets: &[],
            sell_orders: &[],
            buy_orders: &[],
            jobs: &[],
        };
        let lines = have(1, &all, &stock, &locate, &HubNeeds::new()).expect("have");
        let only_200 = |type_id| (type_id == 200).then_some(Money::from_ten_thousandths(5_500_000));
        let priced = |type_id| match type_id {
            100 => Some(Money::from_ten_thousandths(797_500_000)),
            200 => Some(Money::from_ten_thousandths(5_500_000)),
            _ => None,
        };

        assert_eq!(
            shortfall(&lines, &only_200),
            Ok(Shortfall {
                value: Money::from_ten_thousandths(275_000_000),
                unpriced: vec![100, 300],
            })
        );
        assert_eq!(
            shortfall(&lines, &priced),
            Ok(Shortfall {
                value: Money::from_ten_thousandths(8_250_000_000),
                unpriced: vec![300],
            })
        );
    }

    #[test]
    fn a_shortfall_too_large_for_money_is_out_of_range() {
        let line = Line {
            type_id: 100,
            target: 2,
            have: Have::default(),
            total: 0,
            short: 2,
            status: Status::Short,
            follows: BTreeSet::new(),
            unknown: false,
            build: false,
        };

        let result = shortfall(&[line], &|_| Some(Money::from_ten_thousandths(i64::MAX)));

        assert_eq!(result, Err(StockpileError::OutOfRange));
    }

    #[test]
    fn errors_say_what_failed() {
        assert_eq!(
            StockpileError::Missing(9).to_string(),
            "stockpile 9 does not exist"
        );
        assert_eq!(
            StockpileError::Loop(vec![3, 1, 3]).to_string(),
            "stockpiles include themselves: 3 → 1 → 3"
        );
        assert_eq!(
            StockpileError::OutOfRange.to_string(),
            "the counts add up to more than fit in a count"
        );
    }

    #[test]
    fn a_line_with_nothing_short_is_not_listed_as_unpriced() {
        let covered = Line {
            type_id: 100,
            target: 10,
            have: Have {
                assets: 10,
                ..Have::default()
            },
            total: 10,
            short: 0,
            status: Status::Ok,
            follows: BTreeSet::new(),
            unknown: false,
            build: false,
        };
        let missing = Line {
            type_id: 200,
            target: 5,
            have: Have::default(),
            total: 0,
            short: 5,
            status: Status::Short,
            follows: BTreeSet::new(),
            unknown: false,
            build: false,
        };

        let result = shortfall(&[covered, missing], &|_| None).expect("shortfall");

        assert_eq!(result.unpriced, vec![200]);
        assert_eq!(result.value, Money::ZERO);
    }

    fn followed(type_id: TypeId, hub: i64, build: bool) -> Target {
        Target {
            type_id,
            units: 99,
            ignore_multiplier: false,
            follows: Some(hub),
            build,
        }
    }

    #[test]
    fn a_followed_target_takes_its_hub_need_unscaled_and_counts_once() {
        let all = all(vec![
            stockpile(
                2,
                5,
                vec![
                    target(100, 4),
                    followed(200, 7, true),
                    followed(300, 7, false),
                    target(400, 2),
                    followed(400, 7, true),
                ],
                vec![],
                vec![],
            ),
            stockpile(
                3,
                2,
                vec![
                    followed(200, 7, false),
                    Target {
                        build: true,
                        ..target(100, 1)
                    },
                    followed(300, 7, false),
                    target(500, 1),
                    followed(500, 8, true),
                ],
                vec![include(2, 3)],
                vec![],
            ),
        ]);
        let needs = HubNeeds::from([((7, 200), 9), ((7, 400), 3), ((8, 500), 6)]);

        assert_eq!(
            targets(3, &all, &needs),
            Ok(BTreeMap::from([
                (
                    100,
                    Wanted {
                        units: 122,
                        follows: BTreeSet::new(),
                        unknown: false,
                        build: true,
                    },
                ),
                (
                    200,
                    Wanted {
                        units: 9,
                        follows: BTreeSet::from([7]),
                        unknown: false,
                        build: true,
                    },
                ),
                (
                    300,
                    Wanted {
                        units: 0,
                        follows: BTreeSet::from([7]),
                        unknown: true,
                        build: false,
                    },
                ),
                (
                    400,
                    Wanted {
                        units: 63,
                        follows: BTreeSet::from([7]),
                        unknown: false,
                        build: true,
                    },
                ),
                (
                    500,
                    Wanted {
                        units: 8,
                        follows: BTreeSet::from([8]),
                        unknown: false,
                        build: true,
                    },
                ),
            ]))
        );
    }

    #[test]
    fn lines_carry_where_the_target_comes_from_and_a_zero_target_is_ok() {
        let all = all(vec![stockpile(
            1,
            1,
            vec![
                Target {
                    build: true,
                    ..target(100, 5)
                },
                followed(200, 4, true),
                followed(300, 4, false),
            ],
            vec![],
            vec![],
        )]);
        let needs = HubNeeds::from([((4, 200), 3)]);
        let stock = Stock {
            assets: &[],
            sell_orders: &[],
            buy_orders: &[],
            jobs: &[],
        };

        let lines = have(1, &all, &stock, &locate, &needs).expect("have");

        assert_eq!(
            lines,
            vec![
                Line {
                    type_id: 100,
                    target: 5,
                    have: Have::default(),
                    total: 0,
                    short: 5,
                    status: Status::Short,
                    follows: BTreeSet::new(),
                    unknown: false,
                    build: true,
                },
                Line {
                    type_id: 200,
                    target: 3,
                    have: Have::default(),
                    total: 0,
                    short: 3,
                    status: Status::Short,
                    follows: BTreeSet::from([4]),
                    unknown: false,
                    build: true,
                },
                Line {
                    type_id: 300,
                    target: 0,
                    have: Have::default(),
                    total: 0,
                    short: 0,
                    status: Status::Ok,
                    follows: BTreeSet::from([4]),
                    unknown: true,
                    build: false,
                },
            ]
        );
    }

    #[test]
    fn percent_full_floors_and_caps_at_one_hundred() {
        assert_eq!(percent_full(0, 0), None);
        assert_eq!(percent_full(5, 0), None);
        assert_eq!(percent_full(0, 10), Some(0));
        assert_eq!(percent_full(999, 1000), Some(99));
        assert_eq!(percent_full(1, 3), Some(33));
        assert_eq!(percent_full(10, 10), Some(100));
        assert_eq!(percent_full(11, 10), Some(100));
        assert_eq!(percent_full(u64::MAX, 1), Some(100));
        assert_eq!(percent_full(u64::MAX, u64::MAX), Some(100));
        assert_eq!(percent_full(1, u64::MAX), Some(0));
    }
}
