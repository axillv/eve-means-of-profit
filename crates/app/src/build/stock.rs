//! Where a plan takes its stock from: what the Stock chip lists, and what other plans hold of it.

use std::collections::{BTreeMap, BTreeSet};

use mop_core::industry::TypeId;
use mop_core::paste::Pasted;
use mop_core::reserve::Claims;
use mop_core::stock::{
    CharacterId, ItemId, LocationId, Places, ResolvedAsset, StockScope, resolve,
};
use mop_store::reservations::PlanStock;

use super::data::{CharacterTicks, PlaceTicks, count_text};
use super::state::{Loaded, push_error, read_paste, type_name};
use crate::Shared;
use crate::session::Source;

/// The most lines a list shows before it says how many more there are.
const SHOWN: usize = 6;

/// What the Stock chip shows for the plan on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StockChoice {
    pub(crate) saved: PlanStock,
    /// Whether any character's stock is held, so From characters can be picked.
    pub(crate) has_characters: bool,
    pub(crate) characters: CharacterTicks,
    /// The places the ticked characters hold stock in, and the ticked ones they no longer do.
    pub(crate) places: PlaceTicks,
    pub(crate) reserves: bool,
    /// What the plans served before this one hold of its stock, one line each.
    pub(crate) claimed: Vec<String>,
    pub(crate) pasted: String,
    /// The pasted lines that could not be read.
    pub(crate) problems: Vec<String>,
    /// The pasted units the plan does not use.
    pub(crate) unused: Vec<String>,
}

impl StockChoice {
    /// The chip's value: up to two places by name, else how many.
    pub(crate) fn summary(&self) -> String {
        let scope = match &self.saved {
            PlanStock::Pasted if self.pasted.trim().is_empty() => return "None".to_owned(),
            PlanStock::Pasted => return "Pasted".to_owned(),
            PlanStock::Characters(scope) => scope,
        };
        if scope.characters.is_empty()
            || matches!(&scope.places, Places::Only(places) if places.is_empty())
        {
            return "None".to_owned();
        }
        if matches!(scope.places, Places::All) {
            return "All places".to_owned();
        }
        let ticked: Vec<&str> = self
            .places
            .iter()
            .filter(|(_, _, ticked)| *ticked)
            .map(|(_, name, _)| short_place(name))
            .collect();
        match ticked.as_slice() {
            [] => "None".to_owned(),
            [one] => (*one).to_owned(),
            [one, two] => format!("{one}, {two}"),
            many => format!("{} places", many.len()),
        }
    }

    /// Keeps the pasted units the plan did not use, for the Stock popover.
    pub(crate) fn set_unused(&mut self, unused: &[(TypeId, u64)], cx: &mut Shared) {
        if matches!(self.saved, PlanStock::Characters(_)) {
            return;
        }
        let lines = unused
            .iter()
            .map(|(type_id, units)| {
                let name = type_name(*type_id, cx.sde.as_ref(), &mut cx.notices);
                format!("{name} {}", count_text(*units))
            })
            .collect();
        self.unused = cut(lines);
    }
}

/// The system at the start of a station's or a structure's name, such as `Jita` for `Jita IV - Moon
/// 4 - Caldari Navy Assembly Plant`. A name without one is kept whole.
fn short_place(name: &str) -> &str {
    let Some((system, _)) = name.split_once(" - ") else {
        return name;
    };
    match system.rsplit_once(' ') {
        Some((system, planet)) if planet.chars().all(|c| "IVXL".contains(c)) => system,
        _ => system,
    }
}

/// The first lines of a list, and how many more there are.
fn cut(mut lines: Vec<String>) -> Vec<String> {
    let more = lines.len().saturating_sub(SHOWN);
    if more > 0 {
        lines.truncate(SHOWN);
        lines.push(format!("{more} more"));
    }
    lines
}

pub(crate) fn choice(loaded: &Loaded, cx: &mut Shared) -> StockChoice {
    let assets = resolve(&cx.session.stock_characters()).assets;
    let held: Vec<CharacterId> = cx
        .session
        .stock()
        .iter()
        .map(|owned| owned.character_id)
        .collect();
    let (characters, places) = match &loaded.stock {
        PlanStock::Characters(scope) => (
            character_ticks(cx, scope, &held),
            place_ticks(cx, scope, &assets),
        ),
        PlanStock::Pasted => (Vec::new(), Vec::new()),
    };
    let reserves = match cx.store.reserving_plans() {
        Ok(ids) => ids.contains(&loaded.id),
        Err(error) => {
            push_error(
                &mut cx.notices,
                format!("Could not read the reserving plans: {error}"),
            );
            false
        }
    };
    let (Pasted { problems, .. }, _) = read_paste(&loaded.record.pasted_stock, cx.sde.as_ref());
    StockChoice {
        saved: loaded.stock.clone(),
        has_characters: !held.is_empty(),
        characters,
        places,
        reserves,
        claimed: claimed_lines(loaded, &assets, cx),
        pasted: loaded.record.pasted_stock.clone(),
        problems: cut(problems
            .iter()
            .map(|problem| format!("Line {}: {} ({})", problem.line, problem.text, problem.kind))
            .collect()),
        unused: Vec::new(),
    }
}

/// Each character with stock, then each ticked character with none.
fn character_ticks(cx: &Shared, scope: &StockScope, held: &[CharacterId]) -> CharacterTicks {
    let mut rows: CharacterTicks = held
        .iter()
        .map(|id| (*id, character_name(cx, *id), scope.characters.contains(id)))
        .collect();
    for id in &scope.characters {
        if !held.contains(id) {
            rows.push((*id, format!("{} (no data)", character_name(cx, *id)), true));
        }
    }
    rows
}

/// The places where the ticked characters hold stock that counts, by name ignoring case.
fn place_ticks(cx: &Shared, scope: &StockScope, assets: &[ResolvedAsset]) -> PlaceTicks {
    let mut places: BTreeSet<LocationId> = assets
        .iter()
        .filter(|row| row.counts_as_stock && scope.characters.contains(&row.character_id))
        .map(|row| row.place)
        .collect();
    let ticked: BTreeSet<LocationId> = match &scope.places {
        Places::Only(ticked) => ticked.clone(),
        Places::All => BTreeSet::new(),
    };
    places.extend(&ticked);
    let mut rows: PlaceTicks = places
        .into_iter()
        .map(|id| {
            let label = cx.session.place_label(id, cx.sde.as_ref());
            (id, label, ticked.contains(&id))
        })
        .collect();
    rows.sort_by_cached_key(|(id, label, _)| (label.to_lowercase(), *id));
    rows
}

/// A character's name: the login's name, or jEve's name with ` (jEve)`, or its id.
fn character_name(cx: &Shared, id: CharacterId) -> String {
    if let Ok(login_id) = u64::try_from(id)
        && matches!(cx.session.source(login_id), Some(Source::Login))
        && let Some(saved) = cx
            .session
            .characters()
            .iter()
            .find(|saved| saved.id == login_id)
    {
        return saved.name.clone();
    }
    let jeve = cx
        .session
        .jeve()
        .and_then(|jeve| jeve.characters.iter().find(|held| held.character_id == id));
    match jeve {
        Some(held) => format!("{} (jEve)", held.name),
        None => id.to_string(),
    }
}

/// What the plans served before this one hold of its stock, one line each: `Hobgoblin I 4 (Kit)`.
fn claimed_lines(loaded: &Loaded, assets: &[ResolvedAsset], cx: &mut Shared) -> Vec<String> {
    const RANGE: &str = "The stock other plans hold does not fit the supported range.";
    let PlanStock::Characters(scope) = &loaded.stock else {
        return Vec::new();
    };
    let Some(listed) = claimed_by_others(scope, assets, &cx.claims.claims, loaded.id) else {
        push_error(&mut cx.notices, RANGE.to_owned());
        return Vec::new();
    };
    if listed.is_empty() {
        return Vec::new();
    }
    let names: BTreeMap<i64, String> = cx
        .claims
        .plan_reads()
        .iter()
        .map(|read| (read.record.id, read.record.name.clone()))
        .collect();
    let mut entries: Vec<(String, u64, String)> = listed
        .into_iter()
        .map(|(type_id, plan, units)| {
            let item = type_name(type_id, cx.sde.as_ref(), &mut cx.notices);
            let name = names
                .get(&plan)
                .cloned()
                .unwrap_or_else(|| format!("plan {plan}"));
            (item, units, name)
        })
        .collect();
    entries.sort_by_cached_key(|(item, _, _)| item.to_lowercase());
    cut(entries
        .iter()
        .map(|(item, units, plan)| format!("{item} {} ({plan})", count_text(*units)))
        .collect())
}

/// What the other plans claim from the stock this scope counts, per type and plan: the units of
/// every claimed entry that counts and sits in the scope. A plan served after `plan_id` is left
/// out; without `plan_id` in the serving order, every other plan counts. Sorted by item, then by
/// the plan's place in the serving order. `None` when a total does not fit `u64`.
fn claimed_by_others(
    scope: &StockScope,
    assets: &[ResolvedAsset],
    claims: &Claims,
    plan_id: i64,
) -> Option<Vec<(TypeId, i64, u64)>> {
    let cut = claims.order.iter().position(|&served| served == plan_id);
    let served_before = |plan: i64| match cut {
        None => true,
        Some(cut) => claims
            .order
            .iter()
            .position(|&served| served == plan)
            .is_some_and(|place| place < cut),
    };

    let mut scoped: BTreeMap<ItemId, TypeId> = BTreeMap::new();
    for row in assets {
        if row.counts_as_stock && in_scope(scope, row) {
            scoped.insert(row.asset.item_id, row.asset.type_id);
        }
    }
    let mut totals: BTreeMap<(TypeId, i64), u64> = BTreeMap::new();
    let mut first_item: BTreeMap<(TypeId, i64), ItemId> = BTreeMap::new();
    for (item_id, type_id) in scoped {
        let Some(claimed) = claims.by_asset.get(&item_id) else {
            continue;
        };
        for &(plan, units) in claimed {
            if plan == plan_id || !served_before(plan) {
                continue;
            }
            let key = (type_id, plan);
            let total = totals.entry(key).or_insert(0);
            *total = total.checked_add(units)?;
            first_item.entry(key).or_insert(item_id);
        }
    }
    let mut listed: Vec<((TypeId, i64), u64)> = totals.into_iter().collect();
    listed.sort_by_cached_key(|((type_id, plan), _)| {
        let item = first_item
            .get(&(*type_id, *plan))
            .copied()
            .unwrap_or(ItemId::MAX);
        let place = claims.order.iter().position(|served| served == plan);
        (item, place)
    });
    Some(
        listed
            .into_iter()
            .map(|((type_id, plan), units)| (type_id, plan, units))
            .collect(),
    )
}

/// Whether an asset sits in the characters and places the scope counts.
fn in_scope(scope: &StockScope, row: &ResolvedAsset) -> bool {
    let place_ok = match &scope.places {
        Places::All => true,
        Places::Only(places) => places.contains(&row.place),
    };
    scope.characters.contains(&row.character_id) && place_ok
}

/// A store reason as shown: capitalised, with a full stop.
pub(crate) fn sentence(reason: &str) -> String {
    let mut chars = reason.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut text = format!("{}{}", first.to_uppercase(), chars.as_str());
    if !text.ends_with(['.', '!', '?']) {
        text.push('.');
    }
    text
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use mop_core::industry::TypeId;
    use mop_core::reserve::Claims;
    use mop_core::stock::{
        Asset, CharacterId, ItemId, LocationId, Places, ResolvedAsset, StockScope,
    };

    use super::{claimed_by_others, cut, sentence, short_place};

    const MAIN: CharacterId = 2_112_000_001;
    const ALT: CharacterId = 2_112_000_002;
    const P1: LocationId = 60_003_760;
    const P2: LocationId = 1_035_466_617_946;
    const HOBGOBLIN_I: TypeId = 2_454;
    const TRITANIUM: TypeId = 34;

    fn asset(
        item_id: ItemId,
        type_id: TypeId,
        character_id: CharacterId,
        place: LocationId,
        quantity: u64,
    ) -> ResolvedAsset {
        ResolvedAsset {
            character_id,
            asset: Asset {
                item_id,
                type_id,
                location_id: place,
                flag: Some("Hangar".to_owned()),
                quantity,
                singleton: false,
            },
            place,
            counts_as_stock: true,
        }
    }

    /// Main's Hobgoblin I × 4 and Tritanium × 1,500 at P1, Tritanium × 2,000 at P2; Alt's
    /// Hobgoblin I × 3 at P1.
    fn assets() -> Vec<ResolvedAsset> {
        vec![
            asset(1, HOBGOBLIN_I, MAIN, P1, 4),
            asset(2, HOBGOBLIN_I, ALT, P1, 3),
            asset(3, TRITANIUM, MAIN, P1, 1_500),
            asset(4, TRITANIUM, MAIN, P2, 2_000),
        ]
    }

    fn scope(characters: &[CharacterId], places: Places) -> StockScope {
        StockScope {
            characters: characters.iter().copied().collect(),
            places,
        }
    }

    fn claims(order: &[i64], by_asset: &[(ItemId, &[(i64, u64)])]) -> Claims {
        Claims {
            order: order.to_vec(),
            by_asset: by_asset
                .iter()
                .map(|(item_id, served)| (*item_id, served.to_vec()))
                .collect(),
            by_plan: BTreeMap::new(),
        }
    }

    #[test]
    fn claims_from_later_plans_are_not_counted() {
        let claims = claims(
            &[11, 12],
            &[
                (1, &[(11, 4)]),
                (2, &[(11, 3)]),
                (3, &[(11, 1_500)]),
                (4, &[(12, 509)]),
            ],
        );

        assert_eq!(
            claimed_by_others(&scope(&[MAIN], Places::All), &assets(), &claims, 12).unwrap(),
            vec![(HOBGOBLIN_I, 11, 4), (TRITANIUM, 11, 1_500)]
        );
        assert_eq!(
            claimed_by_others(
                &scope(&[MAIN, ALT], Places::Only([P1].into())),
                &assets(),
                &claims,
                11,
            )
            .unwrap(),
            Vec::new()
        );
        // A plan outside the order sees every claim, not only those of the plans before it.
        assert_eq!(
            claimed_by_others(
                &scope(&[MAIN, ALT], Places::Only([P1].into())),
                &assets(),
                &claims,
                99,
            )
            .unwrap(),
            vec![(HOBGOBLIN_I, 11, 7), (TRITANIUM, 11, 1_500)]
        );
    }

    #[test]
    fn entries_of_one_item_add_up_and_the_plan_order_breaks_ties() {
        let claims = claims(
            &[12, 11],
            &[
                (1, &[(12, 1), (11, 3)]),
                (2, &[(11, 3)]),
                (3, &[(11, 1_500)]),
            ],
        );

        assert_eq!(
            claimed_by_others(
                &scope(&[MAIN, ALT], Places::Only([P1].into())),
                &assets(),
                &claims,
                11,
            )
            .unwrap(),
            vec![(HOBGOBLIN_I, 12, 1)]
        );
        assert_eq!(
            claimed_by_others(&scope(&[MAIN], Places::All), &assets(), &claims, 12).unwrap(),
            Vec::new()
        );
    }

    #[test]
    fn claims_outside_the_scope_or_that_do_not_count_are_left_out() {
        let mut fitted = asset(5, HOBGOBLIN_I, MAIN, P1, 9);
        fitted.counts_as_stock = false;
        let assets = vec![
            asset(2, HOBGOBLIN_I, ALT, P1, 3),
            asset(3, TRITANIUM, MAIN, P1, 1_500),
            asset(4, TRITANIUM, MAIN, P2, 2_000),
            fitted,
        ];
        let claims = claims(
            &[11, 12],
            &[
                (2, &[(11, 3)]),
                (3, &[(11, 100)]),
                (4, &[(11, 200)]),
                (5, &[(11, 300)]),
            ],
        );

        // Alt's Hobgoblin, the P2 Tritanium and the fitted Hobgoblin are all out of this scope.
        assert_eq!(
            claimed_by_others(
                &scope(&[MAIN], Places::Only([P1].into())),
                &assets,
                &claims,
                12,
            )
            .unwrap(),
            vec![(TRITANIUM, 11, 100)]
        );
    }

    #[test]
    fn entries_of_one_item_follow_the_serving_order() {
        let claims = claims(&[12, 11, 13], &[(3, &[(11, 5), (12, 7)])]);
        let assets = vec![asset(3, TRITANIUM, MAIN, P1, 1_500)];

        // Map order is by plan id, so only the serving order puts 12 before 11 here.
        assert_eq!(
            claimed_by_others(&scope(&[MAIN], Places::All), &assets, &claims, 13).unwrap(),
            vec![(TRITANIUM, 12, 7), (TRITANIUM, 11, 5)]
        );
    }

    #[test]
    fn a_scope_with_no_character_or_no_place_claims_nothing() {
        let claims = claims(
            &[11, 12],
            &[
                (1, &[(11, 4)]),
                (2, &[(11, 3)]),
                (3, &[(11, 1_500)]),
                (4, &[(12, 509)]),
            ],
        );
        assert_eq!(
            claimed_by_others(&scope(&[], Places::All), &assets(), &claims, 12),
            Some(Vec::new())
        );
        assert_eq!(
            claimed_by_others(
                &scope(&[MAIN, ALT], Places::Only(BTreeSet::new())),
                &assets(),
                &claims,
                12
            ),
            Some(Vec::new())
        );
        // A plan with stock still sees the same claims of the plans before it.
        assert_eq!(
            claimed_by_others(
                &scope(&[MAIN, ALT], Places::Only([P1].into())),
                &assets(),
                &claims,
                12
            )
            .unwrap(),
            vec![(HOBGOBLIN_I, 11, 7), (TRITANIUM, 11, 1_500)]
        );
    }

    #[test]
    fn claim_totals_that_do_not_fit_are_an_error() {
        // Both Tritanium assets are in the scope, and plan 11 comes before plan 12.
        let claims = claims(&[11, 12], &[(3, &[(11, u64::MAX)]), (4, &[(11, 1)])]);

        assert_eq!(
            claimed_by_others(&scope(&[MAIN], Places::All), &assets(), &claims, 12),
            None
        );
    }

    #[test]
    fn a_reason_gets_a_capital_and_one_full_stop() {
        assert_eq!(
            sentence("pick at least one character"),
            "Pick at least one character."
        );
        assert_eq!(
            sentence("pick at least one character."),
            "Pick at least one character."
        );
        assert_eq!(sentence(""), "");
    }

    #[test]
    fn a_long_list_shows_six_lines_and_counts_the_rest() {
        let lines = |n: usize| (1..=n).map(|i| i.to_string()).collect::<Vec<_>>();
        assert_eq!(cut(lines(6)), ["1", "2", "3", "4", "5", "6"]);
        assert_eq!(cut(lines(8)), ["1", "2", "3", "4", "5", "6", "2 more"]);
    }

    #[test]
    fn a_place_is_named_by_its_system() {
        assert_eq!(
            short_place("Jita IV - Moon 4 - Caldari Navy Assembly Plant"),
            "Jita"
        );
        assert_eq!(short_place("Bosena - Home Tatara"), "Bosena");
        assert_eq!(short_place("New Caldari VII - Moon 1"), "New Caldari");
        assert_eq!(short_place("Home Fort"), "Home Fort");
    }
}
