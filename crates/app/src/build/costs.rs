//! The job cost of each built step and the build-or-buy decision of each part, for the Parts table.
//! Each activity's set-up comes from the facility the plan picks; a set-up that cannot be made
//! gives the message the table shows instead of a figure.

use std::collections::{BTreeMap, BTreeSet};

use mop_core::industry::{Activity, Modifier, Recipe, RecipeBook, TypeId};
use mop_core::invention::{AttemptRule, Decryptor, Skills};
use mop_core::job_cost::{CostSetup, SCC_SURCHARGE, StepCost, job_cost, step_cost};
use mop_core::make_or_buy::{Decision, MakeOrBuyInput, make_or_buy};
use mop_core::money::Money;
use mop_core::plan::{Plan, PlanProduct};
use mop_core::volume::Volume;
use mop_market::book::PriceRule;
use mop_sde::invention::{InventionActivity, InventionProduct};
use mop_sde::{Facility, Sde, Security};
use mop_store::{FacilityRow, InventionChoice, PlanRecord};

use super::buy_list;
use super::data::is_product;
use super::invention::{
    InventionInput, InventionLine, Numbers, ResolvedInventor, fee_per_attempt, invention_numbers,
    resolve_inventor,
};
use super::prices;
use super::sources::Sources;
use super::state::{Loaded, NO_REACTIONS, me_with, type_name};
use crate::Shared;

/// Why a cost is missing until EVE's industry data is in.
pub(crate) const NOT_LOADED: &str = "EVE's cost data is not loaded yet";

/// Shown while the industry data is still loading.
pub(crate) const PENDING: &str = "…";

/// The text for a part whose invention skills cannot be split into two sciences and an
/// encryption skill.
const SKILLS_UNUSABLE: &str = "Invention: this item needs skills the app cannot use yet.";

/// What the Parts table shows of one T2 part's invention: its numbers, or why it has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InventionShown {
    /// The plan does not invent the part.
    Not,
    /// The numbers cannot be worked out; the text says why.
    Unavailable(String),
    /// The numbers the part is invented at.
    Counted {
        line: InventionLine,
        numbers: Numbers,
        fee: Money,
        /// Why the fee is not in the numbers, when it could not be worked out.
        fee_note: Option<String>,
    },
}

/// One T2 part of the plan: how many runs it makes and who invents it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InventionItem {
    pub(crate) type_id: TypeId,
    pub(crate) runs: u64,
    pub(crate) inventor: ResolvedInventor,
}

/// The invention of every T2 part the plan builds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Inventions {
    /// The shown numbers of each part, or why it has none.
    pub(crate) parts: BTreeMap<TypeId, InventionShown>,
    /// Every built T2 part in type id order, with its inventor.
    pub(crate) items: Vec<InventionItem>,
    /// How many attempts the plan buys.
    pub(crate) rule: AttemptRule,
    /// What each part without a price for its attempts still needs bought.
    pub(crate) unpriced: Vec<InventionLine>,
    /// Why a part's datacores are not on the buy list at all, one line each.
    pub(crate) left_out: Vec<String>,
}

impl Default for Inventions {
    fn default() -> Self {
        Self {
            parts: BTreeMap::new(),
            items: Vec::new(),
            rule: AttemptRule::Expected,
            unpriced: Vec::new(),
            left_out: Vec::new(),
        }
    }
}

/// What one part's invention numbers are worked out from.
pub(crate) struct CountInput<'a> {
    /// The T2 part the plan builds. The line names it; the product names the blueprint invented.
    pub(crate) type_id: TypeId,
    pub(crate) activity: &'a InventionActivity,
    pub(crate) product: &'a InventionProduct,
    pub(crate) t2_runs: u64,
    pub(crate) choice: InventionChoice,
    pub(crate) skills: Option<Skills>,
    pub(crate) rule: AttemptRule,
    /// The datacores an attempt uses: quantity per attempt and unit price, in file order.
    pub(crate) datacores: &'a [(u64, Money)],
    pub(crate) decryptor: Option<&'a Decryptor>,
    pub(crate) decryptor_price: Option<Money>,
    /// The fee of one attempt, or why it could not be worked out.
    pub(crate) fee: Result<Money, String>,
}

/// The invention numbers of one part, or why it has none.
pub(crate) fn count_part(input: &CountInput<'_>) -> InventionShown {
    if !input.choice.invent {
        return InventionShown::Not;
    }
    let Some(skills) = input.skills else {
        return InventionShown::Unavailable(SKILLS_UNUSABLE.to_owned());
    };
    if let Some(id) = input.choice.decryptor
        && input.decryptor.is_none()
    {
        return InventionShown::Unavailable(format!("Invention: type {id} is not a decryptor."));
    }
    // A fee that cannot be worked out leaves the materials' cost alone and says so on the line.
    let (fee, fee_note) = match &input.fee {
        Ok(fee) => (*fee, None),
        Err(text) => (Money::ZERO, Some(format!("fee not counted: {text}"))),
    };
    match invention_numbers(&InventionInput {
        product: input.product,
        t2_runs: input.t2_runs,
        skills,
        decryptor: input.decryptor,
        rule: input.rule,
        datacores: input.datacores,
        decryptor_price: input.decryptor_price,
        fee,
    }) {
        Ok(numbers) => InventionShown::Counted {
            line: InventionLine {
                type_id: input.type_id,
                need: numbers.need,
                attempt_cost: numbers.attempt_cost,
                materials: input.activity.materials.clone(),
                decryptor: input.decryptor.map(|decryptor| decryptor.type_id),
            },
            numbers,
            fee,
            fee_note,
        },
        Err(error) => InventionShown::Unavailable(format!("Invention: {error}")),
    }
}

/// What every part of a plan is worked out from.
struct PartSetup<'a> {
    record: &'a PlanRecord,
    sources: &'a Sources,
    manufacturing: &'a Result<CostSetup, String>,
    prices: &'a BTreeMap<TypeId, Money>,
    rule: AttemptRule,
}

/// One T2 part the plan builds, with what its invention is worked out from.
struct Part {
    type_id: TypeId,
    runs: u64,
    activity: InventionActivity,
    product: InventionProduct,
    choice: InventionChoice,
    decryptor: Option<Decryptor>,
    inventor: ResolvedInventor,
}

/// What the cost code worked out for one plan.
#[derive(Debug, Default)]
pub(crate) struct Costs {
    /// The job cost of each built step, or the message that says why it has none.
    pub(crate) jobs: BTreeMap<TypeId, Result<StepCost, String>>,
    /// The decision of each product and part that has a recipe.
    pub(crate) decisions: BTreeMap<TypeId, Decision>,
    /// The invention cost of each product the plan builds and invents, which its build total holds.
    pub(crate) extra: BTreeMap<TypeId, Money>,
    /// The set-up message of each part whose activity cannot be costed.
    pub(crate) messages: BTreeMap<TypeId, String>,
    /// The invention numbers of each built T2 part.
    pub(crate) inventions: Inventions,
    /// Industry data is still loading: the figures show as pending and the total stays plain.
    pub(crate) pending: bool,
    /// A cost or comparison that could not be worked out; the figures are then empty.
    pub(crate) error: Option<String>,
}

impl Costs {
    /// The sum of the built steps' totals, and whether any of them is incomplete.
    pub(crate) fn total(&self) -> (Option<Money>, bool) {
        let mut sum = Some(Money::from_ten_thousandths(0));
        let mut incomplete = !self.messages.is_empty();
        for outcome in self.jobs.values() {
            match outcome {
                Ok(step) => {
                    incomplete |= !step.missing_prices.is_empty();
                    sum = sum.and_then(|sum| sum.checked_add(step.cost.total));
                }
                Err(_) => incomplete = true,
            }
        }
        (sum, incomplete)
    }
}

/// The facility an activity is costed at, from the plan: the saved one, or the NPC station for
/// manufacturing when none is picked. `None` when a reaction has no reactions facility.
fn facility_of(
    record: &PlanRecord,
    facilities: &[FacilityRow],
    activity: Activity,
) -> Option<Facility> {
    match activity {
        Activity::Manufacturing => match record.manufacturing {
            None => Some(NPC_STATION),
            Some(id) => facilities
                .iter()
                .find(|row| row.id == id)
                .map(|row| row.facility.clone()),
        },
        Activity::Reaction => {
            let id = record.reactions?;
            facilities
                .iter()
                .find(|row| row.id == id)
                .map(|row| row.facility.clone())
        }
    }
}

/// The NPC station in high sec, used when no Manufacturing facility is picked.
const NPC_STATION: Facility = Facility {
    structure: None,
    security: Security::High,
    rigs: Vec::new(),
};

/// The job cost set-up of one activity, or the message that says why it cannot be made.
fn setup(
    activity: Activity,
    record: &PlanRecord,
    sources: &Sources,
    cx: &Shared,
) -> Result<CostSetup, String> {
    let saved = match activity {
        Activity::Manufacturing => record.manufacturing,
        Activity::Reaction => record.reactions,
    };
    let Some(id) = saved else {
        return Err(match activity {
            Activity::Manufacturing => "pick a facility under Build at".to_owned(),
            Activity::Reaction => NO_REACTIONS.to_owned(),
        });
    };
    let gone = || "the facility is no longer saved".to_owned();
    let row = sources
        .facilities
        .iter()
        .find(|row| row.id == id)
        .ok_or_else(gone)?;
    let facility = row.facility.clone();
    let costs = sources.facility_costs.get(&id).ok_or_else(gone)?.clone()?;
    let system = costs
        .system
        .ok_or_else(|| format!("no system on {}", row.name))?;
    let tax = costs.tax.ok_or_else(|| format!("no tax on {}", row.name))?;
    if cx.industry.systems.is_none() {
        return Err(PENDING.to_owned());
    }
    let sde = cx
        .sde
        .as_ref()
        .ok_or_else(|| "the game data is not loaded yet".to_owned())?;
    let index = cx.industry.cost_index(system, activity).ok_or_else(|| {
        let name = sde
            .system(system)
            .ok()
            .flatten()
            .map_or_else(|| system.to_string(), |found| found.name);
        format!("no cost index for {name}")
    })?;
    let structure_multiplier = match facility.structure {
        Some(structure) => sde
            .structure_job_cost(structure)
            .map_err(|error| error.to_string())?,
        None => None,
    };
    Ok(CostSetup {
        cost_index: index,
        structure_multiplier,
        facility_tax: tax,
        scc: SCC_SURCHARGE,
    })
}

/// Every type reachable from any of the products through the recipes, the products included.
fn reachable(products: &[PlanProduct], recipes: &RecipeBook) -> BTreeSet<TypeId> {
    let mut seen = BTreeSet::new();
    let mut stack: Vec<TypeId> = products.iter().map(|product| product.type_id).collect();
    while let Some(type_id) = stack.pop() {
        if !seen.insert(type_id) {
            continue;
        }
        if let Some(recipe) = recipes.get(type_id) {
            stack.extend(recipe.materials.iter().map(|(material, _)| *material));
        }
    }
    seen
}

/// The modifier of every type with a recipe that the plan can build: the types reachable from the
/// products, the record's Build ticks and every product. A type whose modifier cannot be read gets
/// none; the decision then leaves it out.
fn modifiers(
    record: &PlanRecord,
    types: &BTreeSet<TypeId>,
    products: &[PlanProduct],
    recipes: &RecipeBook,
    sde: &Sde,
    facilities: &[FacilityRow],
    copy_mes: &BTreeMap<TypeId, u8>,
) -> BTreeMap<TypeId, Modifier> {
    let covered: BTreeSet<TypeId> = types
        .iter()
        .copied()
        .chain(record.build.iter().copied())
        .chain(products.iter().map(|product| product.type_id))
        .collect();
    let mut modifiers = BTreeMap::new();
    for type_id in covered {
        let Some(recipe) = recipes.get(type_id) else {
            continue;
        };
        let (facility, me) = match recipe.activity {
            Activity::Manufacturing => (
                facility_of(record, facilities, Activity::Manufacturing),
                me_with(record, type_id, recipe.made_by_invention, copy_mes),
            ),
            Activity::Reaction => (facility_of(record, facilities, Activity::Reaction), 0),
        };
        let Some(facility) = facility else {
            continue;
        };
        if let Ok(modifier) = sde.modifier(&facility, recipe.activity, type_id, me) {
            modifiers.insert(type_id, modifier);
        }
    }
    modifiers
}

/// The invention numbers of every T2 part the plan builds, worked out from the saved facilities,
/// the manufacturing set-up and the prices held. Empty while the industry data loads.
fn invention_lines(
    loaded: &Loaded,
    sources: &Sources,
    plan: &Plan,
    manufacturing: &Result<CostSetup, String>,
    cx: &mut Shared,
) -> Result<Inventions, String> {
    let record = &loaded.record;
    let rule = sources.rule;
    let sde = cx.sde.as_ref().ok_or("the game data is not loaded yet")?;
    let parts = part_sources(plan, loaded, sources, sde);
    let mut inventions = Inventions {
        rule,
        ..Inventions::default()
    };
    let mut types = BTreeSet::new();
    for part in &parts {
        types.extend(part.activity.materials.iter().map(|(type_id, _)| *type_id));
        if let Some(decryptor) = &part.decryptor {
            types.insert(decryptor.type_id);
        }
    }
    let prices = prices::decision_prices(
        &sources.held,
        record.price_rule,
        types,
        |_| 1,
        |type_id| loaded.typed.get(&type_id).copied(),
    );
    let setup = PartSetup {
        record,
        sources,
        manufacturing,
        prices: &prices,
        rule,
    };
    for part in &parts {
        let shown = shown_part(part, &setup, cx);
        if let InventionShown::Unavailable(reason) = &shown {
            // How many attempts a part needs does not hang on prices, so the list still names them.
            match unpriced_line(part, &setup) {
                Some(line) => inventions.unpriced.push(line),
                None => {
                    let name = type_name(part.type_id, cx.sde.as_ref(), &mut cx.notices);
                    inventions.left_out.push(format!("{name}: {reason}"));
                }
            }
        }
        inventions.items.push(InventionItem {
            type_id: part.type_id,
            runs: part.runs,
            inventor: part.inventor.clone(),
        });
        inventions.parts.insert(part.type_id, shown);
    }
    Ok(inventions)
}

/// The lines the Buy list shows: the counted invention of each part, with the parts the plan
/// does not invent or cannot count left out.
pub(crate) fn counted_lines(inventions: &Inventions) -> Vec<InventionLine> {
    inventions
        .parts
        .values()
        .filter_map(|shown| match shown {
            InventionShown::Counted { line, .. } => Some(line.clone()),
            InventionShown::Not | InventionShown::Unavailable(_) => None,
        })
        .chain(inventions.unpriced.iter().cloned())
        .collect()
}

/// The plan's T2 steps: made by invention and with at least one run, one entry per type. A type
/// the game data has no invention for is left out here.
fn t2_steps(plan: &Plan, recipes: &RecipeBook) -> Vec<(TypeId, u64)> {
    plan.steps
        .iter()
        .filter(|step| step.runs >= 1)
        .filter(|step| {
            recipes
                .get(step.type_id)
                .is_some_and(|recipe| recipe.made_by_invention)
        })
        .map(|step| (step.type_id, step.runs))
        .collect::<BTreeMap<_, _>>()
        .into_iter()
        .collect()
}

/// The plan's T2 parts, with their invention activities, products, choices and decryptors.
fn part_sources(plan: &Plan, loaded: &Loaded, sources: &Sources, sde: &Sde) -> Vec<Part> {
    let mut parts = BTreeMap::new();
    for (type_id, runs) in t2_steps(plan, &sources.recipes) {
        let Ok(Some((activity, product))) = sde.invention_for(type_id) else {
            continue;
        };
        let choice = loaded.invention.get(&type_id).copied().unwrap_or_default();
        let decryptor = match choice.decryptor {
            Some(id) if choice.invent => sde.decryptor(id).unwrap_or_default(),
            _ => None,
        };
        let inventor = resolve_inventor(
            &activity,
            &product,
            loaded.plan_inventors.get(&type_id).copied(),
            &sources.inventors,
        );
        parts.insert(
            type_id,
            Part {
                type_id,
                runs,
                activity,
                product,
                choice,
                decryptor,
                inventor,
            },
        );
    }
    parts.into_values().collect()
}

/// One part's shown invention, or why it has none.
fn shown_part(part: &Part, setup: &PartSetup<'_>, cx: &mut Shared) -> InventionShown {
    if !part.choice.invent {
        return InventionShown::Not;
    }
    let skills = part.inventor.skills;
    if skills.is_none() {
        return InventionShown::Unavailable(SKILLS_UNUSABLE.to_owned());
    }
    if let Some(id) = part.choice.decryptor
        && part.decryptor.is_none()
    {
        return InventionShown::Unavailable(format!("Invention: type {id} is not a decryptor."));
    }
    let datacores = match priced_datacores(&part.activity.materials, setup.prices) {
        Ok(datacores) => datacores,
        Err(type_id) => {
            let name = type_name(type_id, cx.sde.as_ref(), &mut cx.notices);
            return InventionShown::Unavailable(no_price(&name));
        }
    };
    let decryptor_price = match &part.decryptor {
        Some(decryptor) => match setup.prices.get(&decryptor.type_id) {
            Some(price) => Some(*price),
            None => {
                let name = type_name(decryptor.type_id, cx.sde.as_ref(), &mut cx.notices);
                return InventionShown::Unavailable(no_price(&name));
            }
        },
        None => None,
    };
    let fee = match setup.sources.recipes.get(part.type_id) {
        Some(recipe) => attempt_fee(setup, recipe, cx),
        None => Err("the part has no recipe".to_owned()),
    };
    count_part(&CountInput {
        type_id: part.type_id,
        activity: &part.activity,
        product: &part.product,
        t2_runs: part.runs,
        choice: part.choice,
        skills,
        rule: setup.rule,
        datacores: &datacores,
        decryptor: part.decryptor.as_ref(),
        decryptor_price,
        fee,
    })
}

/// What a part's attempts need bought, worked out with every price at zero: only the amounts are
/// read from it.
fn unpriced_line(part: &Part, setup: &PartSetup<'_>) -> Option<InventionLine> {
    let datacores: Vec<(u64, Money)> = part
        .activity
        .materials
        .iter()
        .map(|&(_, quantity)| (quantity, Money::ZERO))
        .collect();
    let shown = count_part(&CountInput {
        type_id: part.type_id,
        activity: &part.activity,
        product: &part.product,
        t2_runs: part.runs,
        choice: part.choice,
        skills: part.inventor.skills,
        rule: setup.rule,
        datacores: &datacores,
        decryptor: part.decryptor.as_ref(),
        decryptor_price: part.decryptor.as_ref().map(|_| Money::ZERO),
        fee: Ok(Money::ZERO),
    });
    match shown {
        InventionShown::Counted { line, .. } => Some(line),
        InventionShown::Not | InventionShown::Unavailable(_) => None,
    }
}

/// The unit prices of an activity's datacores, in file order, with the first type without one.
fn priced_datacores(
    materials: &[(TypeId, u64)],
    prices: &BTreeMap<TypeId, Money>,
) -> Result<Vec<(u64, Money)>, TypeId> {
    let mut datacores = Vec::new();
    for &(type_id, quantity) in materials {
        let Some(price) = prices.get(&type_id) else {
            return Err(type_id);
        };
        datacores.push((quantity, *price));
    }
    Ok(datacores)
}

/// The text for a price the plan has not got.
fn no_price(name: &str) -> String {
    format!("Invention: no price for {name}.")
}

/// The fee of one invention attempt of a part: a one-run T2 job's item value at the manufacturing
/// set-up, charged at the invention cost index of the facility's system.
fn attempt_fee(setup: &PartSetup<'_>, recipe: &Recipe, cx: &Shared) -> Result<Money, String> {
    let manufacturing = setup.manufacturing.as_ref().map_err(|text| text.clone())?;
    let item_value = job_cost(&recipe.materials, 1, &setup.sources.adjusted, manufacturing)
        .map_err(|error| error.to_string())?
        .cost
        .item_value;
    let system = manufacturing_system(setup.record, setup.sources)?;
    let index = cx.industry.invention_index(system).ok_or_else(|| {
        format!(
            "no invention cost index for {}",
            system_name(cx.sde.as_ref(), system)
        )
    })?;
    fee_per_attempt(item_value, manufacturing, index)
}

/// The system of the plan's saved manufacturing facility, or why it has none.
fn manufacturing_system(record: &PlanRecord, sources: &Sources) -> Result<u32, String> {
    let Some(id) = record.manufacturing else {
        return Err("pick a facility under Build at".to_owned());
    };
    let gone = || "the facility is no longer saved".to_owned();
    let row = sources
        .facilities
        .iter()
        .find(|row| row.id == id)
        .ok_or_else(gone)?;
    let costs = sources.facility_costs.get(&id).ok_or_else(gone)?.clone()?;
    costs
        .system
        .ok_or_else(|| format!("no system on {}", row.name))
}

/// The name of a system in the game data, or its id when the data has no such system.
fn system_name(sde: Option<&Sde>, system: u32) -> String {
    sde.and_then(|sde| sde.system(system).ok().flatten())
        .map_or_else(|| system.to_string(), |found| found.name)
}

/// Which parts are costed at their saved side inside the build cost of what needs them. A part that
/// is not held is costed on its cheaper side.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Holding<'a> {
    /// Every part of the plan, and every part the player switched.
    Plan,
    /// The plan's parts that are among these, and every part the player switched.
    Parts(&'a BTreeSet<TypeId>),
    /// No part.
    Nothing,
}

/// The side each held part is at: `true` is build.
fn held_sides(loaded: &Loaded, plan: &Plan, holding: Holding<'_>) -> BTreeMap<TypeId, bool> {
    // A product is always built, also where it is a material of another.
    let products = loaded
        .products
        .iter()
        .map(|product| (product.type_id, true));
    let only = match holding {
        Holding::Plan => None,
        Holding::Parts(parts) => Some(parts),
        Holding::Nothing => return products.collect(),
    };
    let mut held: BTreeMap<TypeId, bool> = plan
        .steps
        .iter()
        .map(|step| (step.type_id, true))
        .chain(plan.buy.iter().map(|line| (line.type_id, false)))
        .filter(|(type_id, _)| only.is_none_or(|parts| parts.contains(type_id)))
        .collect();
    for &type_id in &loaded.by_you {
        held.entry(type_id)
            .or_insert_with(|| loaded.record.build.contains(&type_id));
    }
    held.extend(products);
    held
}

/// The units of each type a plan can take instead of buying or building them: what it takes from
/// the stock, and what the stock has left. A product is never taken from the stock, only from what
/// its jobs made.
fn stock_units(plan: &Plan, products: &[PlanProduct]) -> Result<BTreeMap<TypeId, u64>, String> {
    let mut units: BTreeMap<TypeId, u64> = plan
        .steps
        .iter()
        .map(|step| (step.type_id, step.from_stock))
        .chain(plan.buy.iter().map(|line| (line.type_id, line.from_stock)))
        .collect();
    for &(type_id, unused) in &plan.unused_stock {
        if is_product(products, type_id) {
            continue;
        }
        let held = units.entry(type_id).or_insert(0);
        *held = held
            .checked_add(unused)
            .ok_or("the stock does not fit the supported range")?;
    }
    Ok(units)
}

/// The market price per unit of each type at the plan's price rule, without typed prices or
/// freight: what a unit of it is worth. A type without one gets no entry.
pub(crate) fn market_prices(
    sources: &Sources,
    rule: PriceRule,
    types: impl IntoIterator<Item = TypeId>,
) -> BTreeMap<TypeId, Money> {
    types
        .into_iter()
        .filter_map(|type_id| {
            let live = prices::live(&sources.held, type_id, rule)?;
            Some((type_id, live.per_unit))
        })
        .collect()
}

/// The cost of the invention attempts of each product the plan builds and invents.
fn invention_costs(
    inventions: &Inventions,
    products: &[PlanProduct],
) -> Result<BTreeMap<TypeId, Money>, String> {
    let mut costs = BTreeMap::new();
    for (&type_id, shown) in &inventions.parts {
        let InventionShown::Counted { numbers, .. } = shown else {
            continue;
        };
        if !is_product(products, type_id) {
            continue;
        }
        let cost = numbers
            .attempt_cost
            .checked_mul_qty(numbers.need.attempts)
            .ok_or("the invention cost does not fit the supported range")?;
        costs.insert(type_id, cost);
    }
    Ok(costs)
}

/// Works out the costs and decisions of a plan. Nothing is requested here: the industry data and
/// the prices are read from what is held.
pub(crate) fn compute(
    loaded: &Loaded,
    sources: &Sources,
    plan: &Plan,
    holding: Holding<'_>,
    cx: &mut Shared,
) -> Costs {
    let mut costs = Costs {
        pending: cx.industry.systems.is_none() || cx.industry.prices.is_none(),
        ..Costs::default()
    };
    match compute_inner(loaded, sources, plan, holding, cx, &mut costs) {
        Ok(()) => costs,
        Err(error) => Costs {
            error: Some(error),
            pending: costs.pending,
            ..Costs::default()
        },
    }
}

fn compute_inner(
    loaded: &Loaded,
    sources: &Sources,
    plan: &Plan,
    holding: Holding<'_>,
    cx: &mut Shared,
    costs: &mut Costs,
) -> Result<(), String> {
    let record = &loaded.record;
    let manufacturing = setup(Activity::Manufacturing, record, sources, cx);
    let reaction = setup(Activity::Reaction, record, sources, cx);
    if costs.pending {
        for step in &plan.steps {
            costs.jobs.insert(step.type_id, Err(PENDING.to_owned()));
        }
        // What the inventions need bought is known without EVE's cost data; only their fees are not.
        let waiting = Err(NOT_LOADED.to_owned());
        costs.inventions = invention_lines(loaded, sources, plan, &waiting, cx)?;
        return Ok(());
    }
    let recipes = &sources.recipes;
    let setup_of = |activity: Activity| match activity {
        Activity::Manufacturing => &manufacturing,
        Activity::Reaction => &reaction,
    };
    for step in &plan.steps {
        let Some(recipe) = recipes.get(step.type_id) else {
            continue;
        };
        let outcome = match setup_of(step.activity) {
            Ok(setup) => Ok(
                step_cost(&recipe.materials, &step.jobs, &sources.adjusted, setup)
                    .map_err(|error| error.to_string())?,
            ),
            // A step with nothing left to build costs nothing wherever it is built.
            Err(_) if step.runs == 0 => continue,
            Err(message) => Err(message.clone()),
        };
        if let Err(message) = &outcome {
            costs.messages.insert(step.type_id, message.clone());
        }
        costs.jobs.insert(step.type_id, outcome);
    }
    costs.inventions = invention_lines(loaded, sources, plan, &manufacturing, cx)?;
    // A buy list that cannot be worked out has no chosen freight: the decision would then leave
    // freight out silently, so it is the costs' error line instead.
    let invention = counted_lines(&costs.inventions);
    let card = buy_list::chosen_card(loaded, sources, plan, &invention, cx)?;
    let types = reachable(&loaded.products, recipes);
    let sde = cx.sde.as_ref().ok_or("the game data is not loaded yet")?;
    let modifiers = modifiers(
        record,
        &types,
        &loaded.products,
        recipes,
        sde,
        &sources.facilities,
        &loaded.copy_mes,
    );
    let volumes: BTreeMap<TypeId, Volume> = types
        .iter()
        .filter_map(|&type_id| {
            let volume = sde.item(type_id).ok().flatten()?.haul_volume()?;
            Some((type_id, volume))
        })
        .collect();
    let unit_price = prices::decision_prices(
        &sources.held,
        record.price_rule,
        types.iter().copied(),
        |type_id| planned_quantity(plan, type_id),
        |type_id| loaded.typed.get(&type_id).copied(),
    );
    let held = held_sides(loaded, plan, holding);
    let spare_price = market_prices(sources, record.price_rule, types.iter().copied());
    costs.extra = invention_costs(&costs.inventions, &loaded.products)?;
    let stock = stock_units(plan, &loaded.products)?;
    let input = MakeOrBuyInput {
        plan,
        recipes,
        modifiers: &modifiers,
        unit_price: &unit_price,
        unit_volume: &volumes,
        freight: card.as_ref(),
        adjusted: &sources.adjusted,
        manufacturing: manufacturing.clone().ok(),
        reaction: reaction.clone().ok(),
        held: &held,
        spare_price: &spare_price,
        extra: &costs.extra,
        stock: &stock,
    };
    let decisions = make_or_buy(&input).map_err(|error| error.to_string())?;
    for (type_id, decision) in decisions {
        if let Some(recipe) = recipes.get(type_id)
            && let Err(message) = setup_of(recipe.activity)
        {
            costs.messages.insert(type_id, message.clone());
        }
        costs.decisions.insert(type_id, decision);
    }
    Ok(())
}

/// How many units of a type the plan needs, or 1 for a type only below a bought part.
fn planned_quantity(plan: &Plan, type_id: TypeId) -> u64 {
    plan.steps
        .iter()
        .find(|step| step.type_id == type_id)
        .map(|step| step.needed)
        .or_else(|| {
            plan.buy
                .iter()
                .find(|line| line.type_id == type_id)
                .map(|line| line.needed)
        })
        .unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use mop_core::freight::Packing;
    use mop_core::industry::{JobSplit, Recipe};
    use mop_core::invention::InventedCopy;
    use mop_core::money::Rate;
    use mop_core::plan::{BuyLine, Step};
    use mop_sde::invention::SkillRequirement;
    use mop_sde::{Sde, import};
    use mop_store::PlanStock;
    use std::path::Path;
    use tempfile::TempDir;

    use super::*;

    const HOBGOBLIN_II: TypeId = 2456;
    const HOBGOBLIN_I: TypeId = 2454;
    /// The blueprint the invention makes for Hobgoblin II, as the game data's product line gives it.
    const HOBGOBLIN_II_BLUEPRINT: TypeId = 2457;

    const ATTAINMENT: Decryptor = Decryptor {
        type_id: 34202,
        chance_hundredths: 180,
        me: -1,
        te: 4,
        runs: 4,
    };

    const SKILLS_444: Skills = Skills {
        science1: 4,
        science2: 4,
        encryption: 4,
    };

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("valid ISK amount")
    }

    /// The invention product line of Hobgoblin II: the blueprint it makes, not the part.
    fn product() -> InventionProduct {
        InventionProduct {
            type_id: HOBGOBLIN_II_BLUEPRINT,
            probability: Rate::from_ppm(340_000),
            quantity: 10,
        }
    }

    /// Hobgoblin II's invention activity, with the two sciences before the encryption skill.
    fn activity() -> InventionActivity {
        InventionActivity {
            blueprint: 0,
            products: vec![product()],
            materials: vec![(20418, 1), (20419, 1)],
            skills: vec![
                SkillRequirement {
                    type_id: 11453,
                    name: "Gallente Starship Engineering".to_owned(),
                    level: 1,
                },
                SkillRequirement {
                    type_id: 11446,
                    name: "Mechanical Engineering".to_owned(),
                    level: 1,
                },
                SkillRequirement {
                    type_id: 23121,
                    name: "Gallente Encryption Methods".to_owned(),
                    level: 1,
                },
            ],
        }
    }

    fn datacores() -> Vec<(u64, Money)> {
        vec![(1, isk("50,000.00")), (1, isk("43,750.00"))]
    }

    /// The acceptance's inputs with the default choice and a fee of 89.00; a test overrides what
    /// it changes.
    fn input<'a>(
        activity: &'a InventionActivity,
        product: &'a InventionProduct,
        datacores: &'a [(u64, Money)],
    ) -> CountInput<'a> {
        CountInput {
            type_id: HOBGOBLIN_II,
            activity,
            product,
            t2_runs: 8,
            choice: InventionChoice::default(),
            skills: Some(SKILLS_444),
            rule: AttemptRule::Expected,
            datacores,
            decryptor: None,
            decryptor_price: None,
            fee: Ok(isk("89.00")),
        }
    }

    /// The parts of a counted line, or a panic naming what was shown instead.
    fn counted(shown: &InventionShown) -> (&InventionLine, &Numbers, Money, Option<&str>) {
        match shown {
            InventionShown::Counted {
                line,
                numbers,
                fee,
                fee_note,
            } => (line, numbers, *fee, fee_note.as_deref()),
            other @ InventionShown::Not | other @ InventionShown::Unavailable(_) => {
                panic!("expected counted numbers, got {other:?}")
            }
        }
    }

    #[test]
    fn counted_lines_keeps_only_the_counted_parts() {
        let activity = activity();
        let product = product();
        let datacores = datacores();
        let inventions = Inventions {
            parts: BTreeMap::from([
                (1, InventionShown::Not),
                (2, InventionShown::Unavailable("why".to_owned())),
                (
                    HOBGOBLIN_II,
                    count_part(&input(&activity, &product, &datacores)),
                ),
            ]),
            ..Inventions::default()
        };
        let lines = counted_lines(&inventions);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].type_id, HOBGOBLIN_II);
        assert_eq!(lines[0].materials, vec![(20418, 1), (20419, 1)]);
    }

    /// A plan of two products, where the Hobgoblin I is also a material of the Hobgoblin II.
    fn two_drones() -> Loaded {
        Loaded {
            id: 1,
            record: PlanRecord {
                id: 1,
                name: "Drones".to_owned(),
                product: HOBGOBLIN_II,
                quantity: 10,
                build: BTreeSet::new(),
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
            },
            products: vec![
                PlanProduct {
                    type_id: HOBGOBLIN_II,
                    quantity: 10,
                },
                PlanProduct {
                    type_id: HOBGOBLIN_I,
                    quantity: 5,
                },
            ],
            stock: PlanStock::Pasted,
            invention: BTreeMap::new(),
            plan_inventors: BTreeMap::new(),
            copy_mes: BTreeMap::new(),
            typed: BTreeMap::new(),
            made: BTreeMap::new(),
            by_you: BTreeSet::new(),
        }
    }

    fn bought_line(type_id: TypeId, from_stock: u64) -> BuyLine {
        BuyLine {
            type_id,
            depth: 1,
            needed: from_stock,
            from_stock,
            to_buy: 0,
        }
    }

    #[test]
    fn a_product_is_held_as_built_whatever_else_is_held() {
        let plan = Plan {
            steps: Vec::new(),
            buy: Vec::new(),
            unused_stock: Vec::new(),
        };
        let held = held_sides(&two_drones(), &plan, Holding::Nothing);
        assert_eq!(
            held,
            BTreeMap::from([(HOBGOBLIN_I, true), (HOBGOBLIN_II, true)])
        );
    }

    #[test]
    fn stock_units_are_what_is_taken_and_left_without_products() {
        let plan = Plan {
            steps: Vec::new(),
            buy: vec![bought_line(34, 40), bought_line(35, 0)],
            unused_stock: vec![(34, 2), (36, 7), (HOBGOBLIN_I, 3)],
        };
        let units = stock_units(&plan, &two_drones().products);
        assert_eq!(units, Ok(BTreeMap::from([(34, 42), (35, 0), (36, 7)])));
    }

    fn recipe(made_by_invention: bool) -> Recipe {
        Recipe {
            activity: Activity::Manufacturing,
            output_per_run: 1,
            max_runs_per_job: 10,
            materials: Vec::new(),
            made_by_invention,
        }
    }

    fn step(type_id: TypeId, runs: u64) -> Step {
        Step {
            type_id,
            activity: Activity::Manufacturing,
            depth: 0,
            needed: runs,
            from_stock: 0,
            to_build: runs,
            runs,
            jobs: JobSplit {
                full_jobs: 0,
                runs_per_full_job: 1,
                last_job_runs: runs,
            },
            spare: 0,
        }
    }

    #[test]
    fn the_default_choice_gives_the_expected_numbers() {
        let activity = activity();
        let product = product();
        let datacores = datacores();
        let shown = count_part(&input(&activity, &product, &datacores));
        let (line, numbers, fee, fee_note) = counted(&shown);
        assert_eq!(numbers.chance.percent_string(), "46.47");
        assert_eq!(numbers.chance.ppm(), 464_667);
        assert_eq!(
            numbers.copy,
            InventedCopy {
                runs: 10,
                me: 2,
                te: 4,
            }
        );
        assert_eq!(numbers.need.copies, 1);
        assert_eq!(numbers.need.attempts, 3);
        assert_eq!(numbers.attempt_cost.format_isk(), "93,839.00");
        assert_eq!(numbers.need.cost_per_copy.format_isk(), "201,949.07");
        assert_eq!(numbers.need.carried.format_isk(), "161,559.25");
        assert_eq!(numbers.need.spare_runs, 2);
        assert_eq!(line.type_id, HOBGOBLIN_II);
        assert_eq!(line.materials, vec![(20418, 1), (20419, 1)]);
        assert_eq!(line.decryptor, None);
        assert_eq!(line.need, numbers.need);
        assert_eq!(line.attempt_cost, numbers.attempt_cost);
        assert_eq!(fee, isk("89.00"));
        assert_eq!(fee_note, None);
    }

    #[test]
    fn the_attainment_decryptor_changes_the_numbers() {
        let activity = activity();
        let product = product();
        let datacores = datacores();
        let shown = count_part(&CountInput {
            choice: InventionChoice {
                invent: true,
                decryptor: Some(34202),
            },
            decryptor: Some(&ATTAINMENT),
            decryptor_price: Some(isk("1,200,000.00")),
            ..input(&activity, &product, &datacores)
        });
        let (line, numbers, _, fee_note) = counted(&shown);
        assert_eq!(numbers.chance.percent_string(), "83.64");
        assert_eq!(
            numbers.copy,
            InventedCopy {
                runs: 14,
                me: 1,
                te: 8,
            }
        );
        assert_eq!(numbers.need.copies, 1);
        assert_eq!(numbers.need.attempts, 2);
        assert_eq!(numbers.attempt_cost.format_isk(), "1,293,839.00");
        assert_eq!(numbers.need.cost_per_copy.format_isk(), "1,546,914.16");
        assert_eq!(numbers.need.carried.format_isk(), "883,950.95");
        assert_eq!(numbers.need.spare_runs, 6);
        assert_eq!(line.decryptor, Some(34202));
        assert_eq!(fee_note, None);
    }

    #[test]
    fn an_unticked_part_is_not_invented() {
        let activity = activity();
        let product = product();
        let datacores = datacores();
        let shown = count_part(&CountInput {
            choice: InventionChoice {
                invent: false,
                decryptor: None,
            },
            ..input(&activity, &product, &datacores)
        });
        assert_eq!(shown, InventionShown::Not);
    }

    #[test]
    fn skills_that_do_not_split_say_so() {
        let activity = activity();
        let product = product();
        let datacores = datacores();
        let shown = count_part(&CountInput {
            skills: None,
            ..input(&activity, &product, &datacores)
        });
        assert_eq!(
            shown,
            InventionShown::Unavailable(
                "Invention: this item needs skills the app cannot use yet.".to_owned()
            )
        );
    }

    #[test]
    fn a_decryptor_that_is_not_one_says_so() {
        let activity = activity();
        let product = product();
        let datacores = datacores();
        let shown = count_part(&CountInput {
            choice: InventionChoice {
                invent: true,
                decryptor: Some(999_999),
            },
            ..input(&activity, &product, &datacores)
        });
        assert_eq!(
            shown,
            InventionShown::Unavailable("Invention: type 999999 is not a decryptor.".to_owned())
        );
    }

    #[test]
    fn a_fee_that_cannot_be_worked_out_is_noted() {
        let activity = activity();
        let product = product();
        let datacores = datacores();
        let shown = count_part(&CountInput {
            fee: Err("no system on NPC Jita".to_owned()),
            ..input(&activity, &product, &datacores)
        });
        let (_, numbers, fee, fee_note) = counted(&shown);
        assert_eq!(fee, Money::ZERO);
        assert_eq!(fee_note, Some("fee not counted: no system on NPC Jita"));
        assert_eq!(numbers.attempt_cost.format_isk(), "93,750.00");
        assert_eq!(numbers.need.cost_per_copy.format_isk(), "201,757.53");
    }

    #[test]
    fn an_error_from_the_numbers_is_unavailable() {
        let activity = activity();
        let impossible = InventionProduct {
            probability: Rate::from_ppm(0),
            ..product()
        };
        let datacores = datacores();
        let shown = count_part(&input(&activity, &impossible, &datacores));
        assert_eq!(
            shown,
            InventionShown::Unavailable("Invention: the invention chance is zero".to_owned())
        );
    }

    #[test]
    fn the_first_datacore_without_a_price_is_the_missing_one() {
        let materials = [(20418, 1), (20419, 1)];
        let one = BTreeMap::from([(20418, isk("50,000.00"))]);
        assert_eq!(priced_datacores(&materials, &one), Err(20419));
        let both = BTreeMap::from([(20418, isk("50,000.00")), (20419, isk("43,750.00"))]);
        assert_eq!(
            priced_datacores(&materials, &both),
            Ok(vec![(1, isk("50,000.00")), (1, isk("43,750.00"))])
        );
        assert_eq!(
            no_price("Datacore - Graviton Physics"),
            "Invention: no price for Datacore - Graviton Physics."
        );
    }

    #[test]
    fn a_named_character_with_own_skills_wins_over_the_typed_fallback() {
        use crate::build::invention::InventorData;
        use mop_store::DefaultInventor;
        let activity = activity();
        let product = product();
        let data = InventorData {
            default: DefaultInventor::Character(7),
            logged_in: Vec::new(),
            stored_names: BTreeMap::from([(7, "Tamo Rhul".to_owned())]),
            character_skills: BTreeMap::from([(
                7,
                BTreeMap::from([(11453, 4), (11446, 4), (23121, 4)]),
            )]),
            typed: BTreeMap::from([(11453, 0), (11446, 0), (23121, 0)]),
        };
        let inventor = resolve_inventor(&activity, &product, None, &data);
        assert_eq!(inventor.source.label(), "Default inventor");
        assert_eq!(inventor.label(), "Tamo Rhul");
        assert_eq!(
            inventor.levels,
            vec![
                ("Gallente Starship Engineering".to_owned(), 4),
                ("Mechanical Engineering".to_owned(), 4),
                ("Gallente Encryption Methods".to_owned(), 4),
            ]
        );
        let mut unsplittable = activity;
        unsplittable.skills.pop();
        let typed = resolve_inventor(&unsplittable, &product, None, &data);
        assert_eq!(
            typed.source,
            super::super::invention::InventorSource::DefaultInventor
        );
        assert!(typed.skills.is_none());
        assert!(typed.levels.is_empty());
    }

    #[test]
    fn only_t2_steps_with_runs_are_parts() {
        let mut recipes = RecipeBook::new();
        recipes.insert(HOBGOBLIN_II, recipe(true));
        recipes.insert(HOBGOBLIN_I, recipe(false));
        let plan = Plan {
            steps: vec![
                step(HOBGOBLIN_II, 8),
                step(HOBGOBLIN_I, 5),
                step(HOBGOBLIN_II, 0),
            ],
            buy: Vec::new(),
            unused_stock: Vec::new(),
        };
        assert_eq!(t2_steps(&plan, &recipes), vec![(HOBGOBLIN_II, 8)]);
    }

    #[test]
    fn a_plan_with_no_invented_step_has_no_parts() {
        let mut recipes = RecipeBook::new();
        recipes.insert(HOBGOBLIN_I, recipe(false));
        let plan = Plan {
            steps: vec![step(HOBGOBLIN_I, 5)],
            buy: Vec::new(),
            unused_stock: Vec::new(),
        };
        assert_eq!(t2_steps(&plan, &recipes), Vec::new());
    }

    #[test]
    fn inventions_default_to_no_parts_and_the_expected_rule() {
        let inventions = Inventions::default();
        assert!(inventions.parts.is_empty());
        assert!(inventions.items.is_empty());
        assert_eq!(inventions.rule, AttemptRule::Expected);
    }

    const RIFTER: TypeId = 587;
    const ROBOTICS: TypeId = 11_481;

    fn plan_product(type_id: TypeId, quantity: u64) -> PlanProduct {
        PlanProduct { type_id, quantity }
    }

    fn chain_recipe(
        activity: Activity,
        output: u64,
        max: u64,
        materials: &[(TypeId, u64)],
    ) -> Recipe {
        Recipe {
            activity,
            output_per_run: output,
            max_runs_per_job: max,
            materials: materials.to_vec(),
            made_by_invention: false,
        }
    }

    /// The recipes of the acceptance's products and their materials, from SDE build 3607705.
    fn game_book() -> RecipeBook {
        let mut book = RecipeBook::new();
        book.insert(
            ROBOTICS,
            chain_recipe(
                Activity::Manufacturing,
                100,
                200,
                &[(34, 556), (35, 444), (36, 222), (37, 82), (38, 36)],
            ),
        );
        book.insert(
            RIFTER,
            chain_recipe(
                Activity::Manufacturing,
                1,
                30,
                &[(34, 32_000), (35, 6_000), (36, 2_500), (37, 500)],
            ),
        );
        book
    }

    /// The build 3607705 fixture imported into `dir`.
    fn fixture_sde(dir: &TempDir) -> Sde {
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../sde/tests/fixtures/sde-3607705");
        let db = dir.path().join("sde.sqlite");
        import(&source, &db).expect("the fixture imports");
        Sde::open(&db).expect("the fixture opens")
    }

    fn record(build: BTreeSet<TypeId>) -> PlanRecord {
        PlanRecord {
            id: 1,
            name: "Test plan".to_owned(),
            product: ROBOTICS,
            quantity: 1,
            build,
            me: BTreeMap::new(),
            manufacturing: None,
            reactions: None,
            price_rule: Default::default(),
            route: None,
            service: None,
            packing: Default::default(),
            pasted_stock: String::new(),
            created_at: 0,
            updated_at: 0,
        }
    }

    #[test]
    fn reachable_covers_every_product_and_its_materials() {
        let products = [plan_product(ROBOTICS, 150), plan_product(RIFTER, 2)];
        assert_eq!(
            reachable(&products, &game_book()),
            BTreeSet::from([34, 35, 36, 37, 38, RIFTER, ROBOTICS])
        );
    }

    #[test]
    fn modifiers_cover_every_product_and_the_record_build_ticks() {
        let dir = TempDir::new().expect("a temp folder");
        let sde = fixture_sde(&dir);
        let recipes = sde.recipe_book().expect("the fixture recipe book");
        let products = [plan_product(ROBOTICS, 150), plan_product(RIFTER, 2)];
        let types = reachable(&products, &recipes);
        let found = modifiers(
            &record(BTreeSet::new()),
            &types,
            &products,
            &recipes,
            &sde,
            &[],
            &BTreeMap::new(),
        );
        assert!(found.contains_key(&ROBOTICS));
        assert!(found.contains_key(&RIFTER));

        // A type in the record's Build ticks gets a modifier even when no product reaches it.
        let types = reachable(&[plan_product(ROBOTICS, 150)], &recipes);
        let found = modifiers(
            &record(BTreeSet::from([HOBGOBLIN_II])),
            &types,
            &[plan_product(ROBOTICS, 150)],
            &recipes,
            &sde,
            &[],
            &BTreeMap::new(),
        );
        assert!(found.contains_key(&HOBGOBLIN_II));
    }
}
