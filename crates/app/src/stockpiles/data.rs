//! Everything the Stockpiles page shows, worked out once and kept, so drawing reads no database.
//!
//! The page data is rebuilt only when its key changes: a store write, a stock or character change,
//! a new price file, a new game data build or another selected stockpile.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use mop_core::buylist::{BuyInput, BuyList, LinePrice, buy_list};
use mop_core::freight::{Packing, quote};
use mop_core::industry::{Activity, Modifier, RecipeBook, TypeId};
use mop_core::materials::{BuildRow, Material, materials};
use mop_core::money::Money;
use mop_core::plan::PlanProduct;
use mop_core::reserve::{self, ClaimedLine, ShortMode};
use mop_core::stock::{CharacterId, LocationId, ResolvedAsset, resolve};
use mop_core::stockpile::{
    Have, Held, HubNeeds, Place, Source, Stock, Stockpile, StockpileError, percent_full,
};
use mop_core::volume::Volume;
use mop_market::book::PriceRule;
use mop_sde::Sde;
use mop_store::{FacilityRow, PlanRecord, RouteRow, ServiceRow};

use super::hub_needs::{self, HubNeed};
use crate::Shared;
use crate::build::prices::Held as PricesHeld;
use crate::build::state::{plan_input, push_error, refresh_claims};
use crate::claims;
use crate::markets::freight::{Freight, route_freight};
use crate::session::Session;

/// One group of stockpiles in the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Group {
    pub(crate) name: Option<String>,
    pub(crate) stockpiles: Vec<ListRow>,
}

/// One stockpile in the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ListRow {
    pub(crate) id: i64,
    pub(crate) name: String,
    pub(crate) multiplier: u32,
    /// The lowest percent full over the stockpile's items with a known target above 0.
    pub(crate) full: Option<u8>,
    pub(crate) low: bool,
}

/// How the footer works out freight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FreightCost {
    NotCounted,
    Known(Money),
    /// The freight of the lines with a price and a volume, while others have none.
    Partial(Money),
    Unknown(String),
}

/// What buying what is short costs and how it travels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Footer {
    pub(crate) buy: BuyList,
    pub(crate) freight: FreightCost,
    /// Rows whose material list could not be worked out.
    pub(crate) unknown_materials: usize,
}

/// What one stockpile's Contents panel shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Contents {
    pub(crate) id: i64,
    pub(crate) name: String,
    pub(crate) about: String,
    pub(crate) mode: ShortMode,
    pub(crate) no_filters: bool,
    pub(crate) warn_under: u8,
    pub(crate) follows: bool,
    pub(crate) computed: BTreeSet<Source>,
    pub(crate) target_value: Money,
    pub(crate) unpriced_targets: usize,
    pub(crate) full: Option<u8>,
    pub(crate) price_rule: PriceRule,
    pub(crate) published_at: Option<i64>,
    pub(crate) materials_at: Place,
    pub(crate) rows: Vec<Row>,
    pub(crate) footer: Footer,
}

/// One item in the Contents table.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts of one row, each shown on its own"
)]
pub(crate) struct Row {
    pub(crate) type_id: TypeId,
    pub(crate) name: String,
    pub(crate) build: bool,
    pub(crate) follows: Vec<String>,
    pub(crate) typed: bool,
    /// The known part of the target, `None` when nothing of it is known.
    pub(crate) target: Option<u64>,
    /// Whether a followed hub's sales were not read, so the target may be higher.
    pub(crate) unread: bool,
    pub(crate) have: u64,
    pub(crate) by_source: Have,
    pub(crate) reserved: u64,
    pub(crate) reserved_by: Vec<(String, u64)>,
    pub(crate) full: Option<u8>,
    pub(crate) low: bool,
    pub(crate) short: u64,
    pub(crate) volume: Option<Volume>,
    pub(crate) price: Option<Money>,
    pub(crate) cost: Option<Money>,
    pub(crate) needs: Vec<HubNeed>,
    pub(crate) materials: Vec<MaterialRow>,
}

/// One material of a row ticked build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MaterialRow {
    pub(crate) type_id: TypeId,
    pub(crate) name: String,
    pub(crate) target: u64,
    pub(crate) have: u64,
    pub(crate) full: Option<u8>,
    pub(crate) low: bool,
    pub(crate) short: u64,
    pub(crate) volume: Option<Volume>,
    pub(crate) price: Option<Money>,
    pub(crate) cost: Option<Money>,
}

/// The inputs the page data is rebuilt from.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Key {
    store_revision: u64,
    store_data_version: u64,
    stock_revision: u64,
    characters: Vec<(u64, u64)>,
    published_at: Option<i64>,
    sde_build: Option<u64>,
    selected: Option<i64>,
    /// A hub's own 7-day sales roll on with the clock, so the page loads again every hour.
    hour: i64,
}

/// Everything the Stockpiles page shows, worked out once and kept.
#[derive(Debug, Default)]
pub(crate) struct PageData {
    pub(crate) groups: Vec<Group>,
    pub(crate) contents: Option<Contents>,
    pub(crate) needs: Needs,
    pub(crate) loads: u64,
    /// The hub and item pairs looked up for the editor since the last load.
    looked_up: BTreeSet<(i64, TypeId)>,
    key: Option<Key>,
}

/// The hub shortfalls the editor reads, by hub id and item.
type Needs = BTreeMap<(i64, TypeId), u64>;

/// What one load reads: the groups, the selected contents and the hub needs.
type Loaded = (Vec<Group>, Option<Contents>, Needs);

impl PageData {
    /// Rebuilds the page data only when its key changed. Claims and the plan reads are refreshed
    /// first, so every number sees the live reservations.
    pub(crate) fn ensure(&mut self, cx: &mut Shared) {
        let key = current_key(cx);
        if self.key.as_ref() == Some(&key) {
            return;
        }
        // A reload count cannot reach the top of u64 in the life of a window, so this cannot saturate.
        self.loads = self.loads.saturating_add(1);
        refresh_claims(cx);
        match cx.store.plans() {
            Ok(plans) => {
                if let Err(error) = claims::refresh_plan_reads(cx, &plans) {
                    push_error(
                        &mut cx.notices,
                        format!("Could not read the plans: {error}"),
                    );
                }
            }
            Err(error) => push_error(
                &mut cx.notices,
                format!("Could not read the plans: {error}"),
            ),
        }
        let (groups, contents, needs) = load(cx);
        self.groups = groups;
        self.contents = contents;
        self.needs = needs;
        self.looked_up.clear();
        self.key = Some(key);
    }

    /// Looks up, once per load, the shortfall of each pair the editor shows and no saved stockpile
    /// follows yet.
    pub(crate) fn look_up(&mut self, cx: &mut Shared, pairs: BTreeSet<(i64, TypeId)>) {
        let missing: BTreeSet<(i64, TypeId)> = pairs
            .into_iter()
            .filter(|pair| !self.needs.contains_key(pair) && !self.looked_up.contains(pair))
            .collect();
        if missing.is_empty() {
            return;
        }
        let now = (cx.clock)();
        let found = hub_needs::load(cx, &missing, now);
        self.needs.extend(hub_needs::core_needs(&found));
        self.looked_up.extend(missing);
    }
}

fn current_key(cx: &Shared) -> Key {
    let mut revisions: BTreeMap<u64, u64> = BTreeMap::new();
    for character in cx.session.characters() {
        revisions.insert(character.id, cx.session.revision(character.id));
    }
    for owned in cx.session.stock().iter() {
        if let Ok(id) = u64::try_from(owned.character_id) {
            revisions
                .entry(id)
                .or_insert_with(|| cx.session.revision(id));
        }
    }
    Key {
        store_revision: cx.store.revision(),
        store_data_version: cx.store.data_version(),
        stock_revision: cx.session.stock_revision(),
        characters: revisions.into_iter().collect(),
        published_at: cx.market.published_at(),
        sde_build: cx
            .sde
            .as_ref()
            .and_then(|sde| sde.build().ok())
            .map(|build| build.number),
        selected: cx.selection.stockpile,
        hour: (cx.clock)().div_euclid(3_600),
    }
}

/// Everything the page reads from the store besides the snapshot.
struct Extras {
    hub_names: BTreeMap<i64, String>,
    stockpile_plans: BTreeMap<i64, i64>,
    linked_products: BTreeMap<i64, BTreeSet<TypeId>>,
    newest_linked: Option<PlanRecord>,
    facilities: Vec<FacilityRow>,
    freight_service: Result<Option<(RouteRow, ServiceRow)>, String>,
}

fn read_extras(cx: &mut Shared, snapshot: &Snapshot) -> Extras {
    let hubs = match cx.store.hubs() {
        Ok(hubs) => hubs,
        Err(error) => {
            push_error(&mut cx.notices, format!("Could not read the hubs: {error}"));
            Vec::new()
        }
    };
    let hub_names: BTreeMap<i64, String> =
        hubs.iter().map(|hub| (hub.id, hub.name.clone())).collect();
    let stockpile_plans = match cx.store.stockpile_plans() {
        Ok(links) => links,
        Err(error) => {
            push_error(
                &mut cx.notices,
                format!("Could not read the stockpile plans: {error}"),
            );
            BTreeMap::new()
        }
    };
    let mut linked_products = BTreeMap::new();
    let mut newest_linked = None;
    let mut facilities = Vec::new();
    let mut freight_service = Ok(None);
    if let Some(id) = cx.selection.stockpile {
        let plan_ids: Vec<i64> = stockpile_plans
            .iter()
            .filter(|(_, stockpile)| **stockpile == id)
            .map(|(plan, _)| *plan)
            .collect();
        for plan_id in &plan_ids {
            match cx.store.plan_products(*plan_id) {
                Ok(products) => {
                    linked_products.insert(
                        *plan_id,
                        products
                            .into_iter()
                            .map(|product| product.type_id)
                            .collect(),
                    );
                }
                Err(error) => push_error(
                    &mut cx.notices,
                    format!("Could not read the products of plan {plan_id}: {error}"),
                ),
            }
        }
        if let Some(plan_id) = plan_ids.iter().max().copied() {
            match cx.store.plan(plan_id) {
                Ok(record) => newest_linked = record,
                Err(error) => push_error(
                    &mut cx.notices,
                    format!("Could not read plan {plan_id}: {error}"),
                ),
            }
            if newest_linked.is_some() {
                match cx.store.facilities() {
                    Ok(list) => facilities = list,
                    Err(error) => push_error(
                        &mut cx.notices,
                        format!("Could not read the facilities: {error}"),
                    ),
                }
            }
        }
        if let Some(stockpile) = snapshot.all.get(&id)
            && let Some(service_id) = stockpile.freight
        {
            freight_service = find_service(&mut cx.store, service_id);
            if let Err(error) = &freight_service {
                push_error(&mut cx.notices, error.clone());
            }
        }
    }
    Extras {
        hub_names,
        stockpile_plans,
        linked_products,
        newest_linked,
        facilities,
        freight_service,
    }
}

fn find_service(
    store: &mut mop_store::Store,
    service_id: i64,
) -> Result<Option<(RouteRow, ServiceRow)>, String> {
    let routes = store
        .routes()
        .map_err(|error| format!("Could not read the freight routes: {error}"))?;
    for route in routes {
        let services = store
            .services(route.id)
            .map_err(|error| format!("Could not read the freight services: {error}"))?;
        if let Some(service) = services
            .into_iter()
            .find(|service| service.id == service_id)
        {
            return Ok(Some((route, service)));
        }
    }
    Ok(None)
}

fn load(cx: &mut Shared) -> Loaded {
    let snapshot = snapshot(cx);
    let held = cx.market.held();
    let published_at = cx.market.published_at();
    let extras = read_extras(cx, &snapshot);
    let mut wanted = BTreeSet::new();
    for stockpile in &snapshot.ordered {
        for target in &stockpile.targets {
            if let Some(hub) = target.follows {
                wanted.insert((hub, target.type_id));
            }
        }
    }
    let hub_needs = hub_needs::load(cx, &wanted, snapshot.now);
    let needs = hub_needs::core_needs(&hub_needs);
    let recipes = match cx.sde.as_ref() {
        Some(sde) => match sde.recipe_book() {
            Ok(recipes) => Some(recipes),
            Err(error) => {
                push_error(
                    &mut cx.notices,
                    format!("Could not read the recipes: {error}"),
                );
                None
            }
        },
        None => None,
    };
    let mut errors = Vec::new();
    let (groups, contents) = {
        let ctx = Context {
            snapshot: &snapshot,
            sde: cx.sde.as_ref(),
            session: &cx.session,
            held: held.as_ref(),
            recipes: recipes.as_ref(),
            extras: &extras,
            hub_needs: &hub_needs,
            needs: &needs,
            published_at,
            running: &cx.claims.running,
            assignments: &cx.claims.assignments,
        };
        let mut full_by_id = BTreeMap::new();
        for stockpile in &ctx.snapshot.ordered {
            let mode = ctx.snapshot.mode(stockpile.id);
            let full = match lines_for(&ctx, stockpile.id, mode) {
                Ok(lines) => full_of_lines(&lines, mode),
                Err(error) => {
                    errors.push(format!(
                        "Could not read the stockpile {}: {error}",
                        stockpile.name
                    ));
                    None
                }
            };
            full_by_id.insert(stockpile.id, full);
        }
        let groups = build_groups(&ctx, &full_by_id);
        let contents = cx.selection.stockpile.and_then(|id| {
            let full = full_by_id.get(&id).copied().flatten();
            build_contents(&ctx, id, full, &mut errors)
        });
        (groups, contents)
    };
    for text in errors {
        push_error(&mut cx.notices, text);
    }
    (groups, contents, hub_needs::core_needs(&hub_needs))
}

struct Context<'a> {
    snapshot: &'a Snapshot,
    sde: Option<&'a Sde>,
    session: &'a Session,
    held: &'a PricesHeld,
    recipes: Option<&'a RecipeBook>,
    extras: &'a Extras,
    hub_needs: &'a BTreeMap<(i64, TypeId), HubNeed>,
    needs: &'a HubNeeds,
    published_at: Option<i64>,
    running: &'a [reserve::RunningJob],
    assignments: &'a BTreeMap<i64, i64>,
}

fn lines_for(
    ctx: &Context<'_>,
    id: i64,
    mode: ShortMode,
) -> Result<Vec<ClaimedLine>, StockpileError> {
    let stock = ctx.snapshot.stock();
    let locate = |place: LocationId| -> Option<(u32, u32)> {
        ctx.sde
            .and_then(|sde| super::locate(sde, ctx.session, place))
    };
    reserve::claimed_lines(
        id,
        &ctx.snapshot.all,
        &stock,
        &locate,
        &ctx.snapshot.claims,
        mode,
        ctx.needs,
    )
}

fn counted_have(line: &ClaimedLine, mode: ShortMode) -> u64 {
    match mode {
        ShortMode::AfterPlans => line.free,
        ShortMode::RightNow => line.line.total,
    }
}

fn full_of_lines(lines: &[ClaimedLine], mode: ShortMode) -> Option<u8> {
    let mut lowest: Option<u8> = None;
    for line in lines {
        if line.line.unknown || line.line.target == 0 {
            continue;
        }
        let Some(full) = percent_full(counted_have(line, mode), line.line.target) else {
            continue;
        };
        lowest = Some(match lowest {
            Some(current) => current.min(full),
            None => full,
        });
    }
    lowest
}

fn build_groups(ctx: &Context<'_>, full_by_id: &BTreeMap<i64, Option<u8>>) -> Vec<Group> {
    let mut named: BTreeMap<String, (String, Vec<&Stockpile>)> = BTreeMap::new();
    let mut no_group: Vec<&Stockpile> = Vec::new();
    for stockpile in &ctx.snapshot.ordered {
        match &stockpile.group {
            Some(name) => {
                let key = name.to_lowercase();
                let entry = named
                    .entry(key)
                    .or_insert_with(|| (name.clone(), Vec::new()));
                entry.1.push(stockpile);
            }
            None => no_group.push(stockpile),
        }
    }
    let mut groups = Vec::new();
    for (_, (name, mut list)) in named {
        sort_stockpiles(&mut list);
        groups.push(Group {
            name: Some(name),
            stockpiles: list
                .into_iter()
                .map(|stockpile| list_row(stockpile, full_by_id))
                .collect(),
        });
    }
    if !no_group.is_empty() {
        sort_stockpiles(&mut no_group);
        groups.push(Group {
            name: None,
            stockpiles: no_group
                .into_iter()
                .map(|stockpile| list_row(stockpile, full_by_id))
                .collect(),
        });
    }
    groups
}

fn sort_stockpiles(list: &mut [&Stockpile]) {
    list.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn list_row(stockpile: &Stockpile, full_by_id: &BTreeMap<i64, Option<u8>>) -> ListRow {
    let full = full_by_id.get(&stockpile.id).copied().flatten();
    ListRow {
        id: stockpile.id,
        name: stockpile.name.clone(),
        multiplier: stockpile.multiplier,
        full,
        low: full.is_some_and(|full| full < stockpile.warn_under),
    }
}

struct ItemCache {
    items: BTreeMap<TypeId, (String, Option<Volume>)>,
}

impl ItemCache {
    fn new() -> Self {
        Self {
            items: BTreeMap::new(),
        }
    }

    fn info(
        &mut self,
        ctx: &Context<'_>,
        type_id: TypeId,
        errors: &mut Vec<String>,
    ) -> (String, Option<Volume>) {
        if let Some(found) = self.items.get(&type_id) {
            return found.clone();
        }
        let found = match ctx.sde {
            Some(sde) => match sde.item(type_id) {
                Ok(Some(item)) => {
                    let volume = item.haul_volume();
                    (item.name, volume)
                }
                Ok(None) => (format!("type {type_id}"), None),
                Err(error) => {
                    errors.push(format!("Could not read type {type_id}: {error}"));
                    (format!("type {type_id}"), None)
                }
            },
            None => (format!("type {type_id}"), None),
        };
        self.items.insert(type_id, found.clone());
        found
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one pass builds every row, its materials, the footer and the summary"
)]
fn build_contents(
    ctx: &Context<'_>,
    id: i64,
    full: Option<u8>,
    errors: &mut Vec<String>,
) -> Option<Contents> {
    let stockpile = ctx.snapshot.all.get(&id)?;
    let mode = ctx.snapshot.mode(id);
    let lines = match lines_for(ctx, id, mode) {
        Ok(lines) => lines,
        Err(error) => {
            errors.push(format!(
                "Could not read stockpile {}: {error}",
                stockpile.name
            ));
            Vec::new()
        }
    };
    let mut cache = ItemCache::new();
    let typed = typed_types(ctx, id);
    let mut rows = Vec::new();
    for line in &lines {
        let type_id = line.line.type_id;
        let (name, unit_volume) = cache.info(ctx, type_id, errors);
        let follows: Vec<String> = line
            .line
            .follows
            .iter()
            .map(|hub_id| {
                ctx.extras
                    .hub_names
                    .get(hub_id)
                    .cloned()
                    .unwrap_or_else(|| format!("hub {hub_id}"))
            })
            .collect();
        let build = line.line.build
            && ctx
                .recipes
                .is_some_and(|recipes| recipes.get(type_id).is_some());
        let unread = line.line.unknown;
        let target = if unread && line.line.target == 0 {
            None
        } else {
            Some(line.line.target)
        };
        let have = counted_have(line, mode);
        let row_full = target
            .filter(|_| !unread)
            .and_then(|target| percent_full(have, target));
        let low = row_full.is_some_and(|full| full < stockpile.warn_under);
        let price =
            super::live_price(type_id, ctx.snapshot.price_rule, ctx.held).map(|live| live.per_unit);
        let volume = if build {
            None
        } else {
            unit_volume.and_then(|unit| unit.checked_mul_qty(line.short))
        };
        let reserved_by: Vec<(String, u64)> = line
            .by
            .iter()
            .map(|(plan_id, units)| {
                (
                    ctx.snapshot
                        .plan_names
                        .get(plan_id)
                        .cloned()
                        .unwrap_or_else(|| format!("plan {plan_id}")),
                    *units,
                )
            })
            .collect();
        let needs: Vec<HubNeed> = line
            .line
            .follows
            .iter()
            .filter_map(|hub_id| ctx.hub_needs.get(&(*hub_id, type_id)).cloned())
            .collect();
        let cost = if build {
            None
        } else {
            super::short_value(type_id, line.short, ctx.snapshot.price_rule, ctx.held)
        };
        rows.push(Row {
            type_id,
            name,
            build,
            follows,
            typed: typed.contains(&type_id),
            target,
            unread,
            have,
            by_source: line.line.have,
            reserved: line.claimed,
            reserved_by,
            full: row_full,
            low,
            short: line.short,
            volume,
            price,
            cost,
            needs,
            materials: Vec::new(),
        });
    }
    sort_rows(&mut rows);
    let stock = material_stock(ctx, stockpile, &rows, errors);
    let build_rows: Vec<BuildRow> = rows
        .iter()
        .filter(|row| row.build)
        .map(|row| BuildRow {
            type_id: row.type_id,
            units: row.short,
        })
        .collect();
    let mut attached = false;
    if !build_rows.is_empty()
        && let Some(stock) = stock
        && let Some(recipes) = ctx.recipes
    {
        match materials_input(ctx, recipes, &build_rows) {
            Ok((build_set, modifiers)) => {
                match materials(&build_rows, &build_set, &modifiers, stock, recipes) {
                    Ok(lists) => {
                        attach_materials(
                            ctx,
                            stockpile.warn_under,
                            &mut rows,
                            lists,
                            &mut cache,
                            errors,
                        );
                        attached = true;
                    }
                    Err(error) => {
                        errors.push(format!("Could not work out the materials: {error}"));
                    }
                }
            }
            Err(error) => errors.push(error),
        }
    }
    let unknown_materials = if attached {
        0
    } else {
        rows.iter().filter(|row| row.build && row.short > 0).count()
    };
    let (target_value, unpriced_targets) = target_values(&rows);
    let buy = build_buy_list(ctx, &rows, &mut cache, errors);
    let incomplete = unknown_materials > 0 || !buy.incomplete.is_empty();
    let freight = freight_cost(ctx, stockpile, &buy, incomplete);
    let about = about_text(ctx, stockpile);
    let follows = rows.iter().any(|row| !row.follows.is_empty() || row.build);
    let mut sources = BTreeSet::new();
    for filter in &stockpile.filters {
        sources.extend(filter.sources.iter().copied());
    }
    Some(Contents {
        id: stockpile.id,
        name: stockpile.name.clone(),
        about,
        mode,
        no_filters: stockpile.filters.is_empty(),
        warn_under: stockpile.warn_under,
        follows,
        computed: sources,
        target_value,
        unpriced_targets,
        full,
        price_rule: ctx.snapshot.price_rule,
        published_at: ctx.published_at,
        materials_at: stockpile.materials_at,
        rows,
        footer: Footer {
            buy,
            freight,
            unknown_materials,
        },
    })
}

fn typed_types(ctx: &Context<'_>, id: i64) -> BTreeSet<TypeId> {
    let mut out = BTreeSet::new();
    let mut seen = BTreeSet::new();
    collect_typed(&ctx.snapshot.all, id, &mut seen, &mut out);
    out
}

fn collect_typed(
    all: &BTreeMap<i64, Stockpile>,
    id: i64,
    seen: &mut BTreeSet<i64>,
    out: &mut BTreeSet<TypeId>,
) {
    if !seen.insert(id) {
        return;
    }
    let Some(stockpile) = all.get(&id) else {
        return;
    };
    for target in &stockpile.targets {
        if target.follows.is_none() {
            out.insert(target.type_id);
        }
    }
    for include in &stockpile.includes {
        collect_typed(all, include.stockpile_id, seen, out);
    }
}

fn material_stock(
    ctx: &Context<'_>,
    stockpile: &Stockpile,
    rows: &[Row],
    errors: &mut Vec<String>,
) -> Option<BTreeMap<TypeId, u64>> {
    let mut stock: BTreeMap<TypeId, u64> = BTreeMap::new();
    let restricted: Vec<ResolvedAsset> = ctx
        .snapshot
        .assets
        .iter()
        .filter(|asset| {
            asset.counts_as_stock
                && place_matches(stockpile.materials_at, asset.place, ctx.sde, ctx.session)
        })
        .cloned()
        .collect();
    for asset in &restricted {
        let mut units = asset.asset.quantity;
        if let Some(served) = ctx.snapshot.claims.by_asset.get(&asset.asset.item_id) {
            for (plan_id, claimed) in served {
                let from_this =
                    ctx.extras.stockpile_plans.get(plan_id).copied() == Some(stockpile.id);
                if !from_this {
                    units = match units.checked_sub(*claimed) {
                        Some(left) => left,
                        None => {
                            errors.push("Could not read the material stock.".to_owned());
                            return None;
                        }
                    };
                }
            }
        }
        if units > 0 && !add_stock(&mut stock, asset.asset.type_id, units, errors) {
            return None;
        }
    }
    // Kit kept for a row is only what the stockpile counts at the materials' place.
    let locate = |place: LocationId| {
        ctx.sde
            .and_then(|sde| super::locate(sde, ctx.session, place))
    };
    let kit = free_kit(ctx, stockpile, restricted, errors)?;
    let at_materials = Stock {
        assets: &kit,
        sell_orders: &[],
        buy_orders: &[],
        jobs: &[],
    };
    let Ok(held) = mop_core::stockpile::have(
        stockpile.id,
        &ctx.snapshot.all,
        &at_materials,
        &locate,
        ctx.needs,
    ) else {
        errors.push("Could not read the material stock.".to_owned());
        return None;
    };
    let holds: BTreeMap<TypeId, u64> = held
        .into_iter()
        .map(|line| (line.type_id, line.have.assets))
        .collect();
    for row in rows {
        let hold = holds.get(&row.type_id).copied().unwrap_or(0);
        let take = match row.target {
            // An unread hub may still want more, so everything held stays with the row.
            Some(target) if !row.unread => hold.min(target),
            _ => hold,
        };
        if take == 0 {
            continue;
        }
        let left = stock.get(&row.type_id).copied().unwrap_or(0);
        let taken = take.min(left);
        if taken == 0 {
            continue;
        }
        let Some(remaining) = left.checked_sub(taken) else {
            errors.push("Could not read the material stock.".to_owned());
            return None;
        };
        if remaining == 0 {
            stock.remove(&row.type_id);
        } else {
            stock.insert(row.type_id, remaining);
        }
    }
    // Linked jobs count when their product is not one of the plan's own products.
    for (plan_id, linked_stockpile) in &ctx.extras.stockpile_plans {
        if *linked_stockpile != stockpile.id {
            continue;
        }
        let Ok(assigned) = reserve::assigned_to(*plan_id, ctx.running, ctx.assignments) else {
            errors.push("Could not read the linked jobs.".to_owned());
            return None;
        };
        let products = ctx.extras.linked_products.get(plan_id);
        for (product, units) in assigned {
            let is_product = products.is_some_and(|set| set.contains(&product));
            if !is_product && !add_stock(&mut stock, product, units, errors) {
                return None;
            }
        }
    }
    Some(stock)
}

/// The assets that count as kit: without the units plans reserved when the stockpile leaves
/// reserved units out.
fn free_kit(
    ctx: &Context<'_>,
    stockpile: &Stockpile,
    mut assets: Vec<ResolvedAsset>,
    errors: &mut Vec<String>,
) -> Option<Vec<ResolvedAsset>> {
    if ctx.snapshot.mode(stockpile.id) == ShortMode::RightNow {
        return Some(assets);
    }
    for asset in &mut assets {
        let Some(served) = ctx.snapshot.claims.by_asset.get(&asset.asset.item_id) else {
            continue;
        };
        for (_, claimed) in served {
            let Some(left) = asset.asset.quantity.checked_sub(*claimed) else {
                errors.push("Could not read the material stock.".to_owned());
                return None;
            };
            asset.asset.quantity = left;
        }
    }
    Some(assets)
}

fn add_stock(
    stock: &mut BTreeMap<TypeId, u64>,
    type_id: TypeId,
    units: u64,
    errors: &mut Vec<String>,
) -> bool {
    let total = stock.entry(type_id).or_insert(0);
    match total.checked_add(units) {
        Some(sum) => {
            *total = sum;
            true
        }
        None => {
            errors.push("Could not read the material stock.".to_owned());
            false
        }
    }
}

fn place_matches(place: Place, at: LocationId, sde: Option<&Sde>, session: &Session) -> bool {
    let known = || sde.and_then(|sde| super::locate(sde, session, at));
    match place {
        Place::Everywhere => true,
        Place::Location(id) => id == at,
        Place::System(id) => known().is_some_and(|(system, _)| system == id),
        Place::Region(id) => known().is_some_and(|(_, region)| region == id),
    }
}

/// The asset places a plan made from this stockpile counts: everywhere for Everywhere, the
/// place itself for a station or structure, and the stock's asset places for a system or region.
pub(crate) fn stock_places(
    sde: &Sde,
    session: &Session,
    materials_at: Place,
) -> mop_core::stock::Places {
    match materials_at {
        Place::Everywhere => mop_core::stock::Places::All,
        Place::Location(id) => mop_core::stock::Places::Only(BTreeSet::from([id])),
        Place::System(_) | Place::Region(_) => {
            let assets = resolve(&session.stock_characters()).assets;
            let places: BTreeSet<LocationId> = assets
                .into_iter()
                .filter(|asset| {
                    asset.counts_as_stock
                        && place_matches(materials_at, asset.place, Some(sde), session)
                })
                .map(|asset| asset.place)
                .collect();
            mop_core::stock::Places::Only(places)
        }
    }
}

fn materials_input(
    ctx: &Context<'_>,
    recipes: &RecipeBook,
    build_rows: &[BuildRow],
) -> Result<(BTreeSet<TypeId>, BTreeMap<TypeId, Modifier>), String> {
    let Some(sde) = ctx.sde else {
        return Err(
            "Could not work out the materials: the game data is not loaded yet.".to_owned(),
        );
    };
    let products: Vec<PlanProduct> = build_rows
        .iter()
        .map(|row| PlanProduct {
            type_id: row.type_id,
            quantity: row.units.max(1),
        })
        .collect();
    let input = if let Some(record) = &ctx.extras.newest_linked {
        plan_input(
            record,
            sde,
            recipes,
            &ctx.extras.facilities,
            &products,
            BTreeMap::new(),
            &BTreeMap::new(),
        )?
    } else {
        let product_ids: Vec<TypeId> = build_rows.iter().map(|row| row.type_id).collect();
        let parts = starting_parts(&product_ids, recipes, sde);
        let record = PlanRecord {
            id: 0,
            name: String::new(),
            product: product_ids.first().copied().unwrap_or(0),
            quantity: 1,
            build: parts,
            me: BTreeMap::new(),
            manufacturing: None,
            reactions: None,
            price_rule: PriceRule::default(),
            route: None,
            service: None,
            packing: Packing::default(),
            pasted_stock: String::new(),
            created_at: 0,
            updated_at: 0,
        };
        plan_input(
            &record,
            sde,
            recipes,
            &ctx.extras.facilities,
            &products,
            BTreeMap::new(),
            &BTreeMap::new(),
        )?
    };
    Ok((input.build, input.modifiers))
}

/// Every material, at any depth reached through the products, that is made by manufacturing and
/// whose group is one of the construction component groups. Reactions and other parts are bought.
pub(crate) fn starting_parts(
    products: &[TypeId],
    recipes: &RecipeBook,
    sde: &Sde,
) -> BTreeSet<TypeId> {
    const GROUPS: [&str; 4] = [
        "Construction Components",
        "Capital Construction Components",
        "Advanced Capital Construction Components",
        "Hybrid Tech Components",
    ];
    let mut group_ids = BTreeSet::new();
    for name in GROUPS {
        if let Ok(Some(id)) = sde.find_group(name) {
            group_ids.insert(id);
        }
    }
    let mut parts = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut stack: Vec<TypeId> = products.to_vec();
    while let Some(current) = stack.pop() {
        if !seen.insert(current) {
            continue;
        }
        let Some(recipe) = recipes.get(current) else {
            continue;
        };
        for (material, _) in &recipe.materials {
            let made = recipes
                .get(*material)
                .is_some_and(|recipe| recipe.activity == Activity::Manufacturing);
            if !made {
                continue;
            }
            let Some(item) = sde.item(*material).ok().flatten() else {
                continue;
            };
            if group_ids.contains(&item.group_id) && parts.insert(*material) {
                stack.push(*material);
            }
        }
    }
    parts
}

fn attach_materials(
    ctx: &Context<'_>,
    warn_under: u8,
    rows: &mut [Row],
    lists: Vec<Vec<Material>>,
    cache: &mut ItemCache,
    errors: &mut Vec<String>,
) {
    let mut lists = lists.into_iter();
    for row in rows.iter_mut().filter(|row| row.build) {
        let Some(list) = lists.next() else {
            break;
        };
        let mut added: Vec<MaterialRow> = list
            .into_iter()
            .map(|material| {
                let (name, unit_volume) = cache.info(ctx, material.type_id, errors);
                let full = percent_full(material.have, material.needed);
                let low = full.is_some_and(|full| full < warn_under);
                let volume = unit_volume.and_then(|unit| unit.checked_mul_qty(material.short));
                let price = super::live_price(material.type_id, ctx.snapshot.price_rule, ctx.held)
                    .map(|live| live.per_unit);
                let cost = super::short_value(
                    material.type_id,
                    material.short,
                    ctx.snapshot.price_rule,
                    ctx.held,
                );
                MaterialRow {
                    type_id: material.type_id,
                    name,
                    target: material.needed,
                    have: material.have,
                    full,
                    low,
                    short: material.short,
                    volume,
                    price,
                    cost,
                }
            })
            .collect();
        sort_materials(&mut added);
        row.volume = sum_material_volumes(&added);
        row.cost = sum_material_costs(&added);
        row.materials = added;
    }
}

fn sum_material_volumes(materials: &[MaterialRow]) -> Option<Volume> {
    let mut total = Volume::default();
    for material in materials.iter().filter(|material| material.short > 0) {
        total = total.checked_add(material.volume?)?;
    }
    Some(total)
}

fn sum_material_costs(materials: &[MaterialRow]) -> Option<Money> {
    let mut total = Money::ZERO;
    for material in materials.iter().filter(|material| material.short > 0) {
        total = total.checked_add(material.cost?)?;
    }
    Some(total)
}

fn build_buy_list(
    ctx: &Context<'_>,
    rows: &[Row],
    cache: &mut ItemCache,
    errors: &mut Vec<String>,
) -> BuyList {
    struct Accum {
        order: usize,
        units: u64,
    }
    let mut accum: BTreeMap<TypeId, Accum> = BTreeMap::new();
    let mut next_order = 0_usize;
    let mut add = |type_id: TypeId, units: u64| match accum.get_mut(&type_id) {
        Some(existing) => match existing.units.checked_add(units) {
            Some(sum) => existing.units = sum,
            None => errors.push("Could not add up the buy list.".to_owned()),
        },
        None => {
            accum.insert(
                type_id,
                Accum {
                    order: next_order,
                    units,
                },
            );
            next_order = next_order.saturating_add(1);
        }
    };
    for row in rows {
        if row.build {
            for material in row.materials.iter().filter(|material| material.short > 0) {
                add(material.type_id, material.short);
            }
        } else if row.short > 0 {
            add(row.type_id, row.short);
        }
    }
    let mut entries: Vec<(usize, TypeId, u64)> = accum
        .into_iter()
        .map(|(type_id, entry)| (entry.order, type_id, entry.units))
        .collect();
    entries.sort_by_key(|(order, _, _)| *order);
    let mut inputs = Vec::with_capacity(entries.len());
    for (_, type_id, units) in entries {
        let (name, unit_volume) = cache.info(ctx, type_id, errors);
        let price = match super::live_price(type_id, ctx.snapshot.price_rule, ctx.held) {
            Some(live) => match crate::build::prices::line_price(Some(&live), None, units) {
                Ok(price) => price,
                Err(_) => LinePrice::Missing,
            },
            None => LinePrice::Missing,
        };
        inputs.push(BuyInput {
            type_id,
            name,
            needed: units,
            from_stock: 0,
            to_buy: units,
            unit_volume,
            price,
        });
    }
    match buy_list(inputs) {
        Ok(buy) => buy,
        Err(error) => {
            errors.push(format!("Could not add up the buy list: {error:?}"));
            BuyList {
                rows: Vec::new(),
                volume: Volume::default(),
                value: Money::ZERO,
                incomplete: Vec::new(),
                oldest_priced_at: None,
            }
        }
    }
}

fn freight_cost(
    ctx: &Context<'_>,
    stockpile: &Stockpile,
    buy: &BuyList,
    incomplete: bool,
) -> FreightCost {
    if stockpile.freight.is_none() {
        return FreightCost::NotCounted;
    }
    match &ctx.extras.freight_service {
        Err(reason) => FreightCost::Unknown(reason.clone()),
        Ok(None) => FreightCost::NotCounted,
        Ok(Some((route, service))) => match route_freight(ctx.sde, route, service) {
            Freight::Card { card, jumps, .. } => {
                let cargo = buy.cargo();
                if incomplete && cargo.is_empty() {
                    return FreightCost::Unknown("No item with a price".to_owned());
                }
                match quote(&card, jumps, &cargo, Packing::TopUp) {
                    Ok(quote) if incomplete => FreightCost::Partial(quote.total),
                    Ok(quote) => FreightCost::Known(quote.total),
                    Err(error) => FreightCost::Unknown(format!("Freight: {error}")),
                }
            }
            Freight::Unknown(reason) => FreightCost::Unknown(reason),
            Freight::NotCounted => FreightCost::NotCounted,
            Freight::Myself => FreightCost::Known(Money::ZERO),
        },
    }
}

fn about_text(ctx: &Context<'_>, stockpile: &Stockpile) -> String {
    let mut parts: Vec<String> = Vec::new();
    if stockpile.multiplier > 1 {
        parts.push(format!("×{}", stockpile.multiplier));
    }
    if stockpile.filters.len() == 1
        && let Some(filter) = stockpile.filters.first()
        && let Some(place) = place_text(ctx, filter.place)
    {
        parts.push(format!("in {place}"));
    }
    let mut sources = BTreeSet::new();
    for filter in &stockpile.filters {
        sources.extend(filter.sources.iter().copied());
    }
    let just_assets = sources.len() == 1 && sources.contains(&Source::Assets);
    if !sources.is_empty() && !just_assets {
        let names: Vec<&str> = sources.iter().map(source_label).collect();
        parts.push(format!("counts {}", names.join(", ")));
    }
    parts.join(" ")
}

fn place_text(ctx: &Context<'_>, place: Place) -> Option<String> {
    match place {
        Place::Everywhere => None,
        Place::Location(id) => Some(ctx.session.place_label(id, ctx.sde)),
        Place::System(id) => Some(
            ctx.sde
                .and_then(|sde| sde.system(id).ok().flatten())
                .map_or_else(|| format!("System {id}"), |system| system.name),
        ),
        Place::Region(id) => Some(
            ctx.sde
                .and_then(|sde| sde.region_name(id).ok().flatten())
                .unwrap_or_else(|| format!("Region {id}")),
        ),
    }
}

fn source_label(source: &Source) -> &'static str {
    match source {
        Source::Assets => "assets",
        Source::SellOrders => "sell orders",
        Source::BuyOrders => "buy orders",
        Source::Jobs => "jobs",
    }
}

fn target_value_of(target: Option<u64>, price: Option<Money>) -> Option<Money> {
    let target = target?;
    let price = price?;
    price.checked_mul_qty(target)
}

fn target_values(rows: &[Row]) -> (Money, usize) {
    let mut total = Money::ZERO;
    let mut unpriced = 0_usize;
    for row in rows {
        let Some(target) = row.target else {
            continue;
        };
        if target == 0 {
            continue;
        }
        match target_value_of(Some(target), row.price) {
            Some(value) => match total.checked_add(value) {
                Some(sum) => total = sum,
                None => unpriced = unpriced.saturating_add(1),
            },
            None => unpriced = unpriced.saturating_add(1),
        }
    }
    (total, unpriced)
}

fn full_rank(full: Option<u8>) -> (bool, u8) {
    (full.is_none(), full.unwrap_or(0))
}

fn compare_target_value(left: Option<Money>, right: Option<Money>) -> Ordering {
    match (left, right) {
        (Some(left), Some(right)) => right.cmp(&left),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn sort_rows(rows: &mut [Row]) {
    rows.sort_by(|left, right| {
        full_rank(left.full)
            .cmp(&full_rank(right.full))
            .then_with(|| {
                compare_target_value(
                    target_value_of(left.target, left.price),
                    target_value_of(right.target, right.price),
                )
            })
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
            .then_with(|| left.name.cmp(&right.name))
            .then_with(|| left.type_id.cmp(&right.type_id))
    });
}

fn sort_materials(materials: &mut [MaterialRow]) {
    materials.sort_by(|left, right| {
        full_rank(left.full)
            .cmp(&full_rank(right.full))
            .then_with(|| {
                compare_target_value(
                    target_value_of(Some(left.target), left.price),
                    target_value_of(Some(right.target), right.price),
                )
            })
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
            .then_with(|| left.name.cmp(&right.name))
            .then_with(|| left.type_id.cmp(&right.type_id))
    });
}

/// Everything the panels read, taken from the session and the store once a frame. The claims are
/// brought up to date first, so every reader of `claims` sees the live reservations.
pub(crate) struct Snapshot {
    pub(crate) all: BTreeMap<i64, Stockpile>,
    pub(crate) ordered: Vec<Stockpile>,
    pub(crate) plan_names: BTreeMap<i64, String>,
    pub(crate) assets: Vec<ResolvedAsset>,
    pub(crate) sell_orders: Vec<Held>,
    pub(crate) buy_orders: Vec<Held>,
    pub(crate) jobs: Vec<Held>,
    pub(crate) claims: reserve::Claims,
    pub(crate) modes: BTreeMap<i64, ShortMode>,
    pub(crate) price_rule: PriceRule,
    pub(crate) now: i64,
}

impl Snapshot {
    pub(crate) fn stock(&self) -> Stock<'_> {
        Stock {
            assets: &self.assets,
            sell_orders: &self.sell_orders,
            buy_orders: &self.buy_orders,
            jobs: &self.jobs,
        }
    }

    pub(crate) fn mode(&self, id: i64) -> ShortMode {
        self.modes.get(&id).copied().unwrap_or_default()
    }
}

/// The plan names by id and the running jobs that count as stock, reading each plan's products.
/// A failed read is reported and leaves that part empty.
fn plans_and_jobs(cx: &mut Shared) -> (BTreeMap<i64, String>, Vec<Held>) {
    let plans = match cx.store.plans() {
        Ok(plans) => plans,
        Err(error) => {
            push_error(
                &mut cx.notices,
                format!("Could not read the plans: {error}"),
            );
            Vec::new()
        }
    };
    let names = plans
        .iter()
        .map(|plan| (plan.id, plan.name.clone()))
        .collect();
    let mut products: BTreeMap<i64, BTreeSet<TypeId>> = BTreeMap::new();
    for plan in &plans {
        match cx.store.plan_products(plan.id) {
            Ok(list) => {
                products.insert(
                    plan.id,
                    list.into_iter().map(|product| product.type_id).collect(),
                );
            }
            Err(error) => push_error(
                &mut cx.notices,
                format!("Could not read the products of plan {}: {error}", plan.name),
            ),
        }
    }
    let jobs = match cx.store.job_assignments() {
        Ok(assignments) => reserve::counted_jobs(&cx.claims.running, &assignments, &products),
        Err(error) => {
            push_error(
                &mut cx.notices,
                format!("Could not read the job assignments: {error}"),
            );
            Vec::new()
        }
    };
    (names, jobs)
}

/// Reads the session's stock, the store's stockpiles and the live claims. A store that cannot be
/// read leaves that part empty and reports it once.
pub(crate) fn snapshot(cx: &mut Shared) -> Snapshot {
    refresh_claims(cx);
    let now = (cx.clock)();
    let assets = resolve(&cx.session.stock_characters()).assets;
    let mut sell_orders = Vec::new();
    let mut buy_orders = Vec::new();
    for character in cx.session.characters() {
        let Some(data) = cx.session.character_data(character.id) else {
            continue;
        };
        let Some(orders) = data.orders.as_ref() else {
            continue;
        };
        let Ok(character_id) = CharacterId::try_from(character.id) else {
            continue;
        };
        for order in &orders.data {
            let held = Held {
                character_id,
                type_id: order.type_id,
                place: order.location_id,
                units: order.volume_remain,
            };
            if order.is_buy {
                buy_orders.push(held);
            } else {
                sell_orders.push(held);
            }
        }
    }
    let (plan_names, jobs) = plans_and_jobs(cx);
    let ordered = match cx.store.stockpiles() {
        Ok(list) => list,
        Err(error) => {
            push_error(
                &mut cx.notices,
                format!("Could not read the stockpiles: {error}"),
            );
            Vec::new()
        }
    };
    let mut modes = BTreeMap::new();
    for stockpile in &ordered {
        match cx.store.short_mode(stockpile.id) {
            Ok(mode) => {
                modes.insert(stockpile.id, mode);
            }
            Err(error) => push_error(
                &mut cx.notices,
                format!("Could not read the short mode: {error}"),
            ),
        }
    }
    let price_rule = match cx.store.settings() {
        Ok(settings) => settings.default_price_rule,
        Err(error) => {
            push_error(
                &mut cx.notices,
                format!("Could not read the settings: {error}"),
            );
            PriceRule::SellFivePercent
        }
    };
    let all = ordered
        .iter()
        .map(|stockpile| (stockpile.id, stockpile.clone()))
        .collect();
    Snapshot {
        all,
        ordered,
        plan_names,
        assets,
        sell_orders,
        buy_orders,
        jobs,
        claims: cx.claims.claims.clone(),
        modes,
        price_rule,
        now,
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::Path;
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::Duration;

    use flate2::Compression;
    use flate2::write::GzEncoder;
    use mop_core::freight::RateCard;
    use mop_core::stock::Asset;
    use mop_core::stock::CharacterAssets;
    use mop_core::stock::{Places, StockScope};
    use mop_core::stockpile::{
        Characters, DEFAULT_WARN_UNDER, Filter, Place, Source, Stockpile, Target,
    };
    use mop_esi::character_data::{CharacterData, Fetched, OwnedAssets};
    use mop_esi::characters::{Character, Login};
    use mop_esi::industry::IndustryData;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError, RouteKind, Sde, import};
    use mop_store::reservations::PlanStock;
    use mop_store::{Density, PlanRecord, Store};
    use tempfile::TempDir;

    use super::*;
    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
    use crate::selection::Selection;
    use crate::session::{NoEve, Session};
    use crate::theme::Style;
    use crate::worker::Worker;

    const NOW: i64 = 1_000_000;
    const MAIN: u64 = 2_112_000_001;
    const JITA_4_4: i64 = 60_003_760;
    const TRITANIUM: TypeId = 34;
    const PYERITE: TypeId = 35;
    const MEXALLON: TypeId = 36;
    const ISOGEN: TypeId = 37;
    const NOCXIUM: TypeId = 38;
    const HOBGOBLIN_I: TypeId = 2454;
    const HOBGOBLIN_II: TypeId = 2456;
    const OTHER: i64 = 60_000_001;
    const RIFTER: TypeId = 587;
    const PARTICLE_ACCELERATOR: TypeId = 11_688;

    struct NoFetch;

    impl Fetch for NoFetch {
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

    struct Forge;

    impl BytesHttp for Forge {
        fn get_bytes(
            &self,
            _url: &str,
            _if_none_match: Option<&str>,
        ) -> Result<BytesResponse, MarketError> {
            let text = "what,weightedaverage,maxval,minval,stddev,median,volume,numorders,fivepercent,orderSet\n\
                 10000002|34|false,5.20,6.00,4.80,0.0,5.10,50000,10,5.00,175414\n";
            let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
            encoder
                .write_all(text.as_bytes())
                .map_err(|error| MarketError::Network(error.to_string()))?;
            let body = encoder
                .finish()
                .map_err(|error| MarketError::Network(error.to_string()))?;
            Ok(BytesResponse {
                status: 200,
                etag: Some("\"stockpiles-data\"".to_owned()),
                last_modified: Some("Mon, 12 Jan 1970 13:46:40 GMT".to_owned()),
                retry_after: None,
                body,
            })
        }
    }

    fn fixture_sde(dir: &TempDir) -> Sde {
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../sde/tests/fixtures/sde-3607705");
        let db = dir.path().join("sde.sqlite");
        import(&source, &db).expect("the fixture imports");
        Sde::open(&db).expect("the fixture opens")
    }

    fn shared(dir: &TempDir, http: Box<dyn BytesHttp + Send>) -> Shared {
        let store = Store::open(&dir.path().join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        Shared {
            sde: Some(fixture_sde(dir)),
            store,
            worker: Worker::spawn(egui::Context::default(), Box::new(NoFetch)),
            market: Arc::new(Prices::new(http)),
            plex_http: Arc::new(mop_esi::http::UreqHttp::new()),
            copy_notices: Arc::new(Mutex::new(Vec::new())),
            style: Style::eve_dense(),
            density: Density::Normal,
            rail_icons_only: false,
            refresh_while_open: false,
            data_dir: dir.path().to_path_buf(),
            config_dir: dir.path().to_path_buf(),
            notices: Vec::new(),
            clock: Box::new(|| NOW),
            session: Session::new(Box::new(NoEve)),
            selection: Selection::default(),
            industry: IndustryData::default(),
            claims: ClaimsState::default(),
        }
    }

    fn give_assets(cx: &mut Shared, assets: Vec<Asset>) {
        let character = Character {
            id: MAIN,
            name: "Main".to_owned(),
            scopes: BTreeSet::new(),
            added_at: NOW,
            login: Login::Ok,
        };
        let data = CharacterData {
            character_id: MAIN,
            assets: Some(Fetched {
                data: OwnedAssets {
                    assets: CharacterAssets {
                        character_id: i64::try_from(MAIN).expect("an id that fits"),
                        updated: Some(NOW),
                        assets,
                    },
                    names: BTreeMap::new(),
                },
                fetched_at: NOW,
                last_modified: None,
                expires: None,
            }),
            orders: None,
            jobs: None,
            wallet: None,
            contracts: None,
        };
        cx.session.put_character(character);
        cx.session.replace(data);
    }

    fn asset(item_id: i64, type_id: TypeId, quantity: u64) -> Asset {
        asset_at(item_id, type_id, JITA_4_4, quantity)
    }

    fn asset_at(item_id: i64, type_id: TypeId, location_id: i64, quantity: u64) -> Asset {
        Asset {
            item_id,
            type_id,
            location_id,
            flag: Some("Hangar".to_owned()),
            quantity,
            singleton: false,
        }
    }

    fn assets_filter() -> Filter {
        Filter {
            characters: Characters::All,
            place: Place::Everywhere,
            sources: BTreeSet::from([Source::Assets]),
        }
    }

    fn target(type_id: TypeId, units: u64, build: bool, follows: Option<i64>) -> Target {
        Target {
            type_id,
            units,
            ignore_multiplier: false,
            follows,
            build,
        }
    }

    fn stockpile_basics(name: &str, targets: Vec<Target>, filters: Vec<Filter>) -> Stockpile {
        Stockpile {
            id: 0,
            name: name.to_owned(),
            group: None,
            multiplier: 1,
            targets,
            includes: Vec::new(),
            filters,
            warn_under: DEFAULT_WARN_UNDER,
            freight: None,
            materials_at: Place::Everywhere,
        }
    }

    fn save_stockpile(cx: &mut Shared, mut stockpile: Stockpile) -> i64 {
        let id = cx
            .store
            .create_stockpile(&stockpile.name, stockpile.group.as_deref())
            .expect("the stockpile is made");
        stockpile.id = id;
        cx.store
            .save_stockpile(&stockpile)
            .expect("the stockpile is saved");
        cx.selection.stockpile = Some(id);
        id
    }

    fn save_plan(cx: &mut Shared, name: &str, product: TypeId, quantity: u64) -> i64 {
        let record = PlanRecord {
            id: 0,
            name: name.to_owned(),
            product,
            quantity,
            build: BTreeSet::new(),
            me: BTreeMap::new(),
            manufacturing: None,
            reactions: None,
            price_rule: PriceRule::default(),
            route: None,
            service: None,
            packing: Packing::default(),
            pasted_stock: String::new(),
            created_at: NOW,
            updated_at: NOW,
        };
        let id = cx
            .store
            .create_plan(&record, NOW)
            .expect("the plan is saved");
        let scope = StockScope {
            characters: [i64::try_from(MAIN).expect("an id that fits")]
                .into_iter()
                .collect(),
            places: Places::All,
        };
        cx.store
            .set_plan_stock(id, &PlanStock::Characters(scope))
            .expect("the plan's stock is saved");
        cx.store.set_reserve(id, true).expect("the plan reserves");
        id
    }

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("a price")
    }

    #[test]
    fn have_plus_short_equals_the_target_with_a_plans_reservation() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir, Box::new(NoHttp));
        give_assets(&mut cx, vec![asset(1, TRITANIUM, 4)]);
        let stockpile_id = save_stockpile(
            &mut cx,
            stockpile_basics(
                "Kit",
                vec![target(TRITANIUM, 10, false, None)],
                vec![assets_filter()],
            ),
        );
        save_plan(&mut cx, "Widget", RIFTER, 1);
        assert!(stockpile_id > 0);

        let mut data = PageData::default();
        data.ensure(&mut cx);
        let contents = data.contents.as_ref().expect("the contents are loaded");
        let row = &contents.rows[0];
        assert_eq!(row.target, Some(10));
        assert_eq!(row.have, 0, "the plan took the four units");
        assert_eq!(row.short, 10);
        assert_eq!(row.reserved, 4);
        assert_eq!(row.have + row.short, 10);

        cx.store
            .set_short_mode(stockpile_id, ShortMode::RightNow)
            .expect("the mode is saved");
        data.ensure(&mut cx);
        let contents = data.contents.as_ref().expect("the contents are loaded");
        let row = &contents.rows[0];
        assert_eq!(row.have, 4);
        assert_eq!(row.short, 6);
        assert_eq!(row.have + row.short, 10);
    }

    #[test]
    fn the_footer_sums_a_material_shared_by_two_ticked_rows_once_per_missing_unit() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir, Box::new(NoHttp));
        save_stockpile(
            &mut cx,
            stockpile_basics(
                "Kit",
                vec![
                    target(RIFTER, 1, true, None),
                    target(HOBGOBLIN_I, 1, true, None),
                ],
                vec![assets_filter()],
            ),
        );

        let mut data = PageData::default();
        data.ensure(&mut cx);
        let contents = data.contents.as_ref().expect("the contents are loaded");
        assert_eq!(contents.rows.len(), 2);
        assert!(contents.rows.iter().all(|row| row.build));
        let tritanium_rows: Vec<_> = contents
            .footer
            .buy
            .rows
            .iter()
            .filter(|row| row.type_id == TRITANIUM)
            .collect();
        assert_eq!(tritanium_rows.len(), 1, "Tritanium is one line");
        assert_eq!(tritanium_rows[0].to_buy, 32_509);
        let buy_units = |type_id: TypeId| {
            contents
                .footer
                .buy
                .rows
                .iter()
                .find(|row| row.type_id == type_id)
                .map(|row| row.to_buy)
        };
        assert_eq!(buy_units(PYERITE), Some(6_007));
        assert_eq!(buy_units(MEXALLON), Some(2_500));
        assert_eq!(buy_units(ISOGEN), Some(504));
        assert_eq!(buy_units(NOCXIUM), Some(2));
        assert_eq!(contents.footer.freight, FreightCost::NotCounted);
    }

    #[test]
    fn a_linked_plans_reservation_keeps_materials_held_and_another_plans_takes_them_off() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir, Box::new(NoHttp));
        give_assets(&mut cx, vec![asset(1, TRITANIUM, 600)]);
        let stockpile_id = save_stockpile(
            &mut cx,
            stockpile_basics(
                "Kit",
                vec![target(RIFTER, 1, true, None)],
                vec![assets_filter()],
            ),
        );
        let linked = save_plan(&mut cx, "Linked", HOBGOBLIN_I, 1);
        cx.store
            .set_stockpile_plan(linked, stockpile_id)
            .expect("the plan is linked");

        let mut data = PageData::default();
        data.ensure(&mut cx);
        let contents = data.contents.as_ref().expect("the contents are loaded");
        let tritanium = contents.rows[0]
            .materials
            .iter()
            .find(|material| material.type_id == TRITANIUM)
            .expect("Tritanium is a material of the Rifter");
        assert_eq!(tritanium.target, 32_000);
        assert_eq!(tritanium.have, 600, "the linked plan's claim is ignored");
        assert_eq!(tritanium.short, 31_400);

        // A plan not made from the stockpile takes its share off the held stock.
        let other = save_plan(&mut cx, "Other", HOBGOBLIN_I, 1);
        cx.claims.mark_stale();
        data.ensure(&mut cx);
        let contents = data.contents.as_ref().expect("the contents are loaded");
        let tritanium = contents.rows[0]
            .materials
            .iter()
            .find(|material| material.type_id == TRITANIUM)
            .expect("Tritanium is a material of the Rifter");
        assert_eq!(tritanium.have, 509);
        assert_eq!(tritanium.short, 31_491);
        let claims = cx.store.reserving_plans().expect("the plans are listed");
        assert_eq!(claims, vec![linked, other]);
    }

    #[test]
    fn kit_a_linked_plan_reserved_is_bought_once() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir, Box::new(NoHttp));
        give_assets(&mut cx, vec![asset(1, TRITANIUM, 600)]);
        let stockpile_id = save_stockpile(
            &mut cx,
            stockpile_basics(
                "Kit",
                vec![
                    target(RIFTER, 1, true, None),
                    target(TRITANIUM, 600, false, None),
                ],
                vec![assets_filter()],
            ),
        );
        let to_buy = |data: &PageData| {
            data.contents
                .as_ref()
                .expect("the contents are loaded")
                .footer
                .buy
                .rows
                .iter()
                .find(|row| row.type_id == TRITANIUM)
                .map(|row| row.to_buy)
        };
        let mut data = PageData::default();
        data.ensure(&mut cx);
        // 600 kept and 32,000 for the Rifter, with 600 held.
        assert_eq!(to_buy(&data), Some(32_000));

        let linked = save_plan(&mut cx, "Linked", HOBGOBLIN_I, 1);
        cx.store
            .set_stockpile_plan(linked, stockpile_id)
            .expect("the plan is linked");
        cx.claims.mark_stale();
        data.ensure(&mut cx);
        let contents = data.contents.as_ref().expect("the contents are loaded");
        let kept = contents
            .rows
            .iter()
            .find(|row| row.type_id == TRITANIUM)
            .expect("the Tritanium row");
        assert_eq!(kept.reserved, 509);
        assert_eq!(kept.short, 509);
        assert_eq!(to_buy(&data), Some(32_000), "the reserved 509 count once");
    }

    #[test]
    fn a_followed_target_whose_hub_rate_is_unknown_has_no_target_and_nothing_to_buy() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir, Box::new(NoHttp));
        let hub_id = cx.store.add_hub("Hub").expect("the hub is made");
        let mut hub = cx.store.hub(hub_id).expect("the hub reads");
        hub.to_station = JITA_4_4;
        cx.store.save_hub(&hub).expect("the hub is saved");
        save_stockpile(
            &mut cx,
            stockpile_basics(
                "Followed",
                vec![target(TRITANIUM, 0, false, Some(hub_id))],
                vec![assets_filter()],
            ),
        );

        let mut data = PageData::default();
        data.ensure(&mut cx);
        let contents = data.contents.as_ref().expect("the contents are loaded");
        assert_eq!(contents.rows.len(), 1);
        let row = &contents.rows[0];
        assert_eq!(row.target, None);
        assert_eq!(row.short, 0);
        assert_eq!(row.follows, vec!["Hub".to_owned()]);
        assert_eq!(row.needs.len(), 1);
        assert_eq!(row.needs[0].sold_a_week, None);
        assert!(contents.footer.buy.rows.is_empty());
        assert!(contents.footer.buy.incomplete.is_empty());
    }

    #[test]
    fn freight_equals_a_hand_worked_quote() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir, Box::new(Forge));
        {
            let market = Arc::clone(&cx.market);
            market.refresh(&cx.worker, NOW, true);
        }
        for _ in 0..500 {
            if cx.market.held().published_at.is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            cx.market.held().published_at.is_some(),
            "the price file arrived"
        );

        let route = cx
            .store
            .add_route(30_000_119, 30_000_130)
            .expect("the route is made");
        let card = RateCard {
            per_jump: Some(isk("1,000,000.00")),
            ..RateCard::default()
        };
        let service = cx
            .store
            .add_service(route, "Haul", &card, RouteKind::Shortest, Some(5))
            .expect("the service is made");
        let mut stockpile = stockpile_basics(
            "Kit",
            vec![target(TRITANIUM, 10, false, None)],
            vec![assets_filter()],
        );
        stockpile.freight = Some(service);
        save_stockpile(&mut cx, stockpile);

        let mut data = PageData::default();
        data.ensure(&mut cx);
        let contents = data.contents.as_ref().expect("the contents are loaded");
        let row = &contents.rows[0];
        assert_eq!(row.short, 10);
        assert_eq!(row.price, Some(isk("5.00")));
        assert_eq!(row.cost, Some(isk("50.00")));
        assert_eq!(contents.footer.buy.rows.len(), 1);
        assert_eq!(contents.footer.buy.rows[0].to_buy, 10);
        assert_eq!(
            contents.footer.freight,
            FreightCost::Known(isk("5,000,000.00"))
        );

        // A second item without a price: the freight covers only the first one.
        let id = contents.id;
        let mut both = cx
            .store
            .stockpile(id)
            .expect("the stockpile reads")
            .expect("the stockpile is there");
        both.targets.push(target(PYERITE, 10, false, None));
        cx.store.save_stockpile(&both).expect("the item is added");
        data.ensure(&mut cx);
        let contents = data.contents.as_ref().expect("the contents are loaded");
        assert_eq!(
            contents.footer.freight,
            FreightCost::Partial(isk("5,000,000.00"))
        );

        // Only items without a price: no freight is quoted, not 0.
        both.targets.retain(|target| target.type_id == PYERITE);
        cx.store.save_stockpile(&both).expect("the item is removed");
        data.ensure(&mut cx);
        let contents = data.contents.as_ref().expect("the contents are loaded");
        assert_eq!(
            contents.footer.freight,
            FreightCost::Unknown("No item with a price".to_owned())
        );
    }

    #[test]
    fn a_region_route_quotes_a_flat_service_and_asks_jumps_for_a_jump_card() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir, Box::new(Forge));
        {
            let market = Arc::clone(&cx.market);
            market.refresh(&cx.worker, NOW, true);
        }
        for _ in 0..500 {
            if cx.market.held().published_at.is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            cx.market.held().published_at.is_some(),
            "the price file arrived"
        );

        let forge = mop_store::RouteEnd::Region(10_000_002);
        let route = cx
            .store
            .add_route_between(forge, forge)
            .expect("the route is made");
        let flat = RateCard {
            per_contract: Some(isk("5,000,000.00")),
            ..RateCard::default()
        };
        let flat_service = cx
            .store
            .add_service(route, "Forge Local", &flat, RouteKind::Shortest, None)
            .expect("the flat service is made");
        let jump = RateCard {
            per_jump: Some(isk("1,000,000.00")),
            ..RateCard::default()
        };
        let jump_service = cx
            .store
            .add_service(route, "Warp courier", &jump, RouteKind::Shortest, None)
            .expect("the jump service is made");
        let counted_service = cx
            .store
            .add_service(
                route,
                "Counted courier",
                &jump,
                RouteKind::Shortest,
                Some(5),
            )
            .expect("the counted service is made");
        let mut stockpile = stockpile_basics(
            "Kit",
            vec![target(TRITANIUM, 10, false, None)],
            vec![assets_filter()],
        );
        stockpile.freight = Some(flat_service);
        let id = save_stockpile(&mut cx, stockpile);

        let mut data = PageData::default();
        data.ensure(&mut cx);
        let contents = data.contents.as_ref().expect("the contents are loaded");
        assert_eq!(
            contents.footer.freight,
            FreightCost::Known(isk("5,000,000.00"))
        );

        let mut saved = cx
            .store
            .stockpile(id)
            .expect("the stockpile reads")
            .expect("the stockpile is there");
        saved.freight = Some(jump_service);
        cx.store.save_stockpile(&saved).expect("the jump service");
        data.ensure(&mut cx);
        let contents = data.contents.as_ref().expect("the contents are loaded");
        assert_eq!(
            contents.footer.freight,
            FreightCost::Unknown(crate::markets::freight::SET_JUMPS.to_owned())
        );

        saved.freight = Some(counted_service);
        cx.store
            .save_stockpile(&saved)
            .expect("the counted service");
        data.ensure(&mut cx);
        let contents = data.contents.as_ref().expect("the contents are loaded");
        assert_eq!(
            contents.footer.freight,
            FreightCost::Known(isk("5,000,000.00"))
        );
    }

    #[test]
    fn a_typed_part_beside_an_unread_hub_is_shown_and_keeps_all_it_holds() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir, Box::new(NoHttp));
        let hub_id = cx.store.add_hub("Hub").expect("the hub is made");
        let mut hub = cx.store.hub(hub_id).expect("the hub reads");
        hub.to_station = JITA_4_4;
        cx.store.save_hub(&hub).expect("the hub is saved");
        let typed = save_stockpile(
            &mut cx,
            stockpile_basics("Typed", vec![target(TRITANIUM, 60, false, None)], vec![]),
        );
        let mut both = stockpile_basics(
            "Both",
            vec![target(TRITANIUM, 1, false, Some(hub_id))],
            vec![assets_filter()],
        );
        both.targets.push(target(RIFTER, 1, true, None));
        give_assets(&mut cx, vec![asset(1, TRITANIUM, 500)]);
        both.includes = vec![mop_core::stockpile::Include {
            stockpile_id: typed,
            count: 1,
        }];
        save_stockpile(&mut cx, both);

        let mut data = PageData::default();
        data.ensure(&mut cx);
        let contents = data.contents.as_ref().expect("the contents are loaded");
        let row = contents
            .rows
            .iter()
            .find(|row| row.type_id == TRITANIUM)
            .expect("the Tritanium row");
        assert!(row.unread);
        assert_eq!(row.target, Some(60));
        assert_eq!(row.have, 500);
        assert_eq!(row.short, 0);
        assert_eq!(row.full, None, "the whole target is not known");
        // The hub may want all 500, so the Rifter's 32,000 are bought.
        let tritanium = contents
            .footer
            .buy
            .rows
            .iter()
            .find(|row| row.type_id == TRITANIUM)
            .expect("Tritanium is bought");
        assert_eq!(tritanium.to_buy, 32_000);
    }

    #[test]
    fn ten_more_frames_load_the_page_data_only_once() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir, Box::new(NoHttp));
        save_stockpile(
            &mut cx,
            stockpile_basics(
                "Kit",
                vec![target(TRITANIUM, 10, false, None)],
                vec![assets_filter()],
            ),
        );
        let mut data = PageData::default();
        data.ensure(&mut cx);
        assert_eq!(data.loads, 1);
        for _ in 0..10 {
            data.ensure(&mut cx);
        }
        assert_eq!(data.loads, 1);
        cx.store
            .set_short_mode(
                cx.selection.stockpile.expect("selected"),
                ShortMode::RightNow,
            )
            .expect("the mode is saved");
        data.ensure(&mut cx);
        assert_eq!(data.loads, 2);
    }

    #[test]
    fn kit_is_held_only_where_the_filters_and_materials_at_both_count() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir, Box::new(NoHttp));
        give_assets(
            &mut cx,
            vec![
                asset_at(1, TRITANIUM, OTHER, 100),
                asset_at(2, TRITANIUM, JITA_4_4, 158),
            ],
        );
        let mut stockpile = stockpile_basics(
            "Kit",
            vec![
                target(RIFTER, 1, true, None),
                target(TRITANIUM, 100, false, None),
            ],
            vec![Filter {
                characters: Characters::All,
                place: Place::Location(OTHER),
                sources: BTreeSet::from([Source::Assets]),
            }],
        );
        stockpile.materials_at = Place::Location(JITA_4_4);
        save_stockpile(&mut cx, stockpile);

        let mut data = PageData::default();
        data.ensure(&mut cx);
        let contents = data.contents.as_ref().expect("the contents are loaded");
        let rifter = contents
            .rows
            .iter()
            .find(|row| row.type_id == RIFTER)
            .expect("the Rifter row");
        let tritanium = rifter
            .materials
            .iter()
            .find(|material| material.type_id == TRITANIUM)
            .expect("Tritanium is a material of the Rifter");
        assert_eq!(
            tritanium.have, 158,
            "all of Jita's stock is there for building"
        );
        assert_eq!(tritanium.short, 31_842);
    }

    #[test]
    fn a_ticked_row_holds_its_finished_kit_like_any_other_row() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir, Box::new(NoHttp));
        give_assets(&mut cx, vec![asset(1, HOBGOBLIN_I, 5)]);
        save_stockpile(
            &mut cx,
            stockpile_basics(
                "Kit",
                vec![
                    target(HOBGOBLIN_I, 10, true, None),
                    target(HOBGOBLIN_II, 1, true, None),
                ],
                vec![assets_filter()],
            ),
        );

        let mut data = PageData::default();
        data.ensure(&mut cx);
        let contents = data.contents.as_ref().expect("the contents are loaded");
        let hobgoblin_two = contents
            .rows
            .iter()
            .find(|row| row.type_id == HOBGOBLIN_II)
            .expect("the Hobgoblin II row");
        let part = hobgoblin_two
            .materials
            .iter()
            .find(|material| material.type_id == HOBGOBLIN_I)
            .expect("Hobgoblin I is a material of Hobgoblin II");
        assert_eq!(part.have, 0, "the five held are kit for the ticked row");
        assert_eq!(part.short, 1);
    }

    #[test]
    fn materials_that_cannot_be_worked_out_leave_the_footer_incomplete() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir, Box::new(NoHttp));
        let stockpile_id = save_stockpile(
            &mut cx,
            stockpile_basics(
                "Kit",
                vec![target(RIFTER, 1, true, None)],
                vec![assets_filter()],
            ),
        );
        let bad = cx
            .store
            .add_facility(
                "Not a structure",
                &mop_sde::Facility {
                    structure: Some(TRITANIUM),
                    security: mop_sde::Security::High,
                    rigs: Vec::new(),
                },
            )
            .expect("the facility is made");
        let record = PlanRecord {
            id: 0,
            name: "Linked".to_owned(),
            product: RIFTER,
            quantity: 1,
            build: BTreeSet::new(),
            me: BTreeMap::new(),
            manufacturing: Some(bad),
            reactions: None,
            price_rule: PriceRule::default(),
            route: None,
            service: None,
            packing: Packing::default(),
            pasted_stock: String::new(),
            created_at: NOW,
            updated_at: NOW,
        };
        let plan = cx
            .store
            .create_plan(&record, NOW)
            .expect("the plan is made");
        cx.store
            .set_stockpile_plan(plan, stockpile_id)
            .expect("the plan is linked");

        let mut data = PageData::default();
        data.ensure(&mut cx);
        let contents = data.contents.as_ref().expect("the contents are loaded");
        let rifter = &contents.rows[0];
        assert!(rifter.build);
        assert_eq!(rifter.volume, None);
        assert_eq!(rifter.cost, None);
        assert_eq!(contents.footer.unknown_materials, 1);
        assert!(contents.footer.buy.rows.is_empty());
    }

    #[test]
    fn a_region_reads_by_its_name() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir, Box::new(NoHttp));
        save_stockpile(
            &mut cx,
            stockpile_basics(
                "Kit",
                vec![target(TRITANIUM, 10, false, None)],
                vec![Filter {
                    characters: Characters::All,
                    place: Place::Region(10_000_002),
                    sources: BTreeSet::from([Source::Assets]),
                }],
            ),
        );

        let mut data = PageData::default();
        data.ensure(&mut cx);
        let contents = data.contents.as_ref().expect("the contents are loaded");
        assert_eq!(contents.about, "in The Forge");
    }

    #[test]
    fn starting_parts_picks_construction_components_and_buys_the_rest() {
        let dir = TempDir::new().expect("a temp folder");
        let sde = fixture_sde(&dir);
        let recipes = sde.recipe_book().expect("the recipes read");
        let parts = starting_parts(&[HOBGOBLIN_II], &recipes, &sde);
        assert_eq!(parts, BTreeSet::from([PARTICLE_ACCELERATOR]));
        assert!(starting_parts(&[RIFTER], &recipes, &sde).is_empty());
    }
}
