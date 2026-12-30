//! Build or buy, per part of a plan: which way is cheaper, and why.
//!
//! A part is priced two ways: delivered from the market, or built in a facility from its own
//! materials, each of which is priced the same way. Jobs take whole runs, so what they make over
//! the amount asked for is credited against the build cost at its market price. Money is exact:
//! every product is checked and rounded once to 0.0001 ISK, and nothing here uses floats. The
//! result only suggests; the plan itself is not changed.

#![deny(
    clippy::arithmetic_side_effects,
    clippy::float_arithmetic,
    clippy::as_conversions,
    clippy::integer_division
)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::freight::RateCard;
use crate::industry::{
    Activity, IndustryError, JobSplit, Modifier, Recipe, RecipeBook, TypeId, split_jobs,
    split_quantity,
};
use crate::job_cost::{CostSetup, JobCostError, step_cost};
use crate::money::Money;
use crate::plan::Plan;
use crate::volume::Volume;

/// What the comparison reads. Unit prices are at the plan's price rule.
#[derive(Debug, Clone)]
pub struct MakeOrBuyInput<'a> {
    pub plan: &'a Plan,
    pub recipes: &'a RecipeBook,
    /// The material modifier of every type the facility could build.
    pub modifiers: &'a BTreeMap<TypeId, Modifier>,
    /// Buy price per unit.
    pub unit_price: &'a BTreeMap<TypeId, Money>,
    pub unit_volume: &'a BTreeMap<TypeId, Volume>,
    /// The route's picked hauling service; `None` charges no freight.
    pub freight: Option<&'a RateCard>,
    pub adjusted: &'a BTreeMap<TypeId, Money>,
    pub manufacturing: Option<CostSetup>,
    pub reaction: Option<CostSetup>,
    /// The side a material is costed at inside the build cost of what needs it: `true` is build.
    /// A material that is not here is costed on its cheaper side.
    pub held: &'a BTreeMap<TypeId, bool>,
    /// Market price per unit, without hauling, of what a job makes over the amount asked for.
    pub spare_price: &'a BTreeMap<TypeId, Money>,
    /// A further build cost of a part at its plan quantity, scaled when the part is costed at
    /// another quantity. A part the plan has no quantity for gets none.
    pub extra: &'a BTreeMap<TypeId, Money>,
    /// The units of each type the plan can take instead of buying or building them. A material
    /// taken from them costs its unit price, without hauling.
    pub stock: &'a BTreeMap<TypeId, u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Build,
    Buy,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    Cheaper,
    Tie,
    NoMarketPrice,
    NoFacility(Activity),
    /// Materials, ascending, with neither a price nor a way to build.
    MaterialsUnpriced(Vec<TypeId>),
    /// The part needs itself below a bought part, so it cannot be built.
    Loop,
}

/// The verdict for one part or product, at the quantity the plan needs (or the first quantity met below a bought part).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub choice: Choice,
    pub quantity: u64,
    pub buy_total: Option<Money>,
    /// Materials, job cost and any further cost, less the value of the spare units. It can be
    /// below zero.
    pub build_total: Option<Money>,
    /// The job cost inside `build_total`; `None` when there is no build total.
    pub job_total: Option<Money>,
    /// The units that building makes over `quantity`, because jobs take whole runs.
    pub spare: u64,
    /// What the spare units are worth on the market; `None` without spare units or a price.
    pub spare_value: Option<Money>,
    pub reason: Reason,
    /// Materials whose adjusted price is missing from this part's jobs; their share is left out of the build total.
    pub job_cost_incomplete: Vec<TypeId>,
}

impl Decision {
    /// The line the panel shows: the chosen side first, money with two decimals.
    pub fn reason_text(&self) -> String {
        self.reason_text_named(|id| id.to_string())
    }

    /// The same line, with the types it names written by `name`.
    pub fn reason_text_named(&self, name: impl Fn(TypeId) -> String) -> String {
        let buy = self.buy_total.map_or_else(String::new, Money::format_isk);
        let build = self.build_total.map_or_else(String::new, Money::format_isk);
        match (self.choice, &self.reason) {
            (Choice::Unknown, _) => "no price either way".to_string(),
            (Choice::Build, Reason::Cheaper) => format!("build: {build} vs buy {buy}"),
            (Choice::Buy, Reason::Cheaper) => format!("buy: {buy} vs build {build}"),
            (_, Reason::Tie) => format!("buy: {buy} (same as build)"),
            (_, Reason::NoMarketPrice) => format!("build: {build} (no market price)"),
            (_, Reason::NoFacility(activity)) => {
                format!("buy: {buy} (no facility for {})", activity_name(*activity))
            }
            (_, Reason::MaterialsUnpriced(ids)) => {
                format!(
                    "buy: {buy} (no price for materials: {})",
                    join_names(ids, &name)
                )
            }
            (_, Reason::Loop) => format!("buy: {buy} (needs itself)"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MakeOrBuyError {
    Overflow,
    Industry(IndustryError),
    JobCost(JobCostError),
}

impl fmt::Display for MakeOrBuyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Overflow => write!(
                f,
                "the build or buy comparison does not fit the supported range"
            ),
            Self::Industry(e) => write!(f, "{e}"),
            Self::JobCost(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for MakeOrBuyError {}

/// The decision for every product and part of the plan that has a recipe, and for every such part
/// below a bought part. A product with nothing left to build gets none.
pub fn make_or_buy(input: &MakeOrBuyInput) -> Result<BTreeMap<TypeId, Decision>, MakeOrBuyError> {
    let mut plan_qty = BTreeMap::new();
    let mut candidates = Vec::new();
    let lines = input
        .plan
        .steps
        .iter()
        .map(|step| (step.type_id, step.to_build))
        .chain(
            input
                .plan
                .buy
                .iter()
                .map(|line| (line.type_id, line.to_buy)),
        );
    for (type_id, quantity) in lines {
        if quantity == 0 {
            continue;
        }
        plan_qty.insert(type_id, quantity);
        if let Some(recipe) = recipe_of(input.recipes, type_id) {
            candidates.push((type_id, quantity, recipe));
        }
    }
    let mut shown: BTreeSet<TypeId> = candidates.iter().map(|(type_id, _, _)| *type_id).collect();

    let mut solver = Solver::new(input, plan_qty);
    for (type_id, quantity, recipe) in candidates {
        solver.choice_of(type_id, quantity, recipe, &mut Vec::new())?;
    }

    // Every part below a bought part is shown too, at the amount that bought part needs, even when
    // the plan itself needs none of it from the market.
    let mut below = BTreeSet::new();
    let mut frontier: Vec<TypeId> = input
        .plan
        .buy
        .iter()
        .filter(|line| line.to_buy > 0)
        .map(|line| line.type_id)
        .collect();
    while let Some(parent) = frontier.pop() {
        for &(_, child) in solver.edges.iter().filter(|(from, _)| *from == parent) {
            if below.insert(child) {
                frontier.push(child);
            }
        }
    }
    shown.extend(below);
    // Only a product sits at depth 0.
    for step in &input.plan.steps {
        if step.depth == 0 && step.to_build == 0 {
            shown.remove(&step.type_id);
        }
    }

    Ok(solver
        .decided
        .into_iter()
        .filter(|(type_id, _)| shown.contains(type_id))
        .map(|(type_id, eval)| (type_id, eval.decision))
        .collect())
}

/// A decision, with what a parent needs to know when it is short of this part.
#[derive(Debug, Clone)]
struct Eval {
    decision: Decision,
    /// The types blocking this part when it has no price either way.
    unpriced: Vec<TypeId>,
}

/// A type of the chain under a part, on the side it is costed at.
struct Node<'a> {
    type_id: TypeId,
    /// How it is built; `None` when it is bought.
    built: Option<(&'a Recipe, Modifier)>,
    /// What blocks it when it is bought and has no price.
    blocked: Vec<TypeId>,
}

/// The sum of costs; no amount once any of them is unknown, with the types that block it.
struct Sum {
    total: Option<Money>,
    unpriced: BTreeSet<TypeId>,
}

impl Sum {
    fn add(&mut self, cost: Option<Money>, blocked: &[TypeId]) -> Result<(), MakeOrBuyError> {
        let Some(cost) = cost else {
            self.total = None;
            self.unpriced.extend(blocked);
            return Ok(());
        };
        if let Some(total) = self.total {
            self.total = Some(total.checked_add(cost).ok_or(MakeOrBuyError::Overflow)?);
        }
        Ok(())
    }
}

/// The build side of one part: its total, or why it cannot be built, and its jobs' missing prices.
struct Build {
    total: Result<Money, Reason>,
    job: Option<Money>,
    incomplete: Vec<TypeId>,
}

struct Solver<'i, 'a> {
    input: &'i MakeOrBuyInput<'a>,
    /// The quantity each plan line needs. A part's decision is taken at it.
    plan_qty: BTreeMap<TypeId, u64>,
    decided: BTreeMap<TypeId, Eval>,
    /// Which part each decided part's build needs: (parent, material).
    edges: BTreeSet<(TypeId, TypeId)>,
    /// How many units of each type the plan takes in all.
    demand: BTreeMap<TypeId, u64>,
    /// The jobs of each part the plan builds.
    jobs: BTreeMap<TypeId, JobSplit>,
}

impl<'i, 'a> Solver<'i, 'a> {
    fn new(input: &'i MakeOrBuyInput<'a>, plan_qty: BTreeMap<TypeId, u64>) -> Self {
        let steps = &input.plan.steps;
        let demand = steps
            .iter()
            .map(|step| (step.type_id, step.needed))
            .chain(
                input
                    .plan
                    .buy
                    .iter()
                    .map(|line| (line.type_id, line.needed)),
            )
            .collect();
        let jobs = steps
            .iter()
            .filter(|step| step.to_build > 0)
            .map(|step| (step.type_id, step.jobs))
            .collect();
        Self {
            input,
            plan_qty,
            decided: BTreeMap::new(),
            edges: BTreeSet::new(),
            demand,
            jobs,
        }
    }

    /// The decision for a part, taken once: at its plan quantity, else at the first quantity met.
    fn choice_of(
        &mut self,
        type_id: TypeId,
        quantity: u64,
        recipe: &Recipe,
        path: &mut Vec<TypeId>,
    ) -> Result<Eval, MakeOrBuyError> {
        if let Some(eval) = self.decided.get(&type_id) {
            return Ok(eval.clone());
        }
        let decided_at = self.plan_qty.get(&type_id).copied().unwrap_or(quantity);
        let eval = self.evaluate(type_id, decided_at, recipe, path)?;
        self.decided.insert(type_id, eval.clone());
        Ok(eval)
    }

    fn evaluate(
        &mut self,
        type_id: TypeId,
        quantity: u64,
        recipe: &Recipe,
        path: &mut Vec<TypeId>,
    ) -> Result<Eval, MakeOrBuyError> {
        path.push(type_id);
        let buy_total = self.buy_at(type_id, quantity);
        let build = self.build_at(type_id, quantity, recipe, path);
        path.pop();
        let buy_total = buy_total?;
        let mut build = build?;
        let spare = spare_of(recipe, quantity)?;
        let spare_value = self.spare_value_of(type_id, spare)?;
        if let Ok(total) = build.total {
            let total = total
                .checked_add(self.extra_at(type_id, quantity)?)
                .and_then(|sum| sum.checked_sub(spare_value.unwrap_or(Money::ZERO)))
                .ok_or(MakeOrBuyError::Overflow)?;
            build.total = Ok(total);
        }
        let (choice, reason) = decide(buy_total, &build.total);
        let unpriced = match &reason {
            Reason::MaterialsUnpriced(ids) => ids.clone(),
            Reason::Cheaper
            | Reason::Tie
            | Reason::NoMarketPrice
            | Reason::NoFacility(_)
            | Reason::Loop => {
                vec![type_id]
            }
        };
        Ok(Eval {
            decision: Decision {
                choice,
                quantity,
                buy_total,
                build_total: build.total.as_ref().ok().copied(),
                job_total: build.total.as_ref().ok().and(build.job),
                spare,
                spare_value,
                reason,
                job_cost_incomplete: build.incomplete,
            },
            unpriced,
        })
    }

    fn build_at(
        &mut self,
        type_id: TypeId,
        quantity: u64,
        recipe: &Recipe,
        path: &mut Vec<TypeId>,
    ) -> Result<Build, MakeOrBuyError> {
        let input = self.input;
        let Some(&modifier) = input.modifiers.get(&type_id) else {
            return Ok(Build {
                total: Err(Reason::NoFacility(recipe.activity)),
                job: None,
                incomplete: Vec::new(),
            });
        };
        let runs = quantity.div_ceil(recipe.output_per_run);
        let jobs = split_jobs(runs, recipe.max_runs_per_job).map_err(MakeOrBuyError::Industry)?;
        let mut looped = false;
        for &(material, _) in &recipe.materials {
            looped |= path.contains(&material);
            self.edges.insert((type_id, material));
        }
        let mut chain = Vec::new();
        self.walk(
            recipe,
            modifier,
            jobs,
            path,
            &mut BTreeSet::new(),
            &mut chain,
        )?;
        // Every type now comes before the types it is built from.
        chain.reverse();

        let setup = match recipe.activity {
            Activity::Manufacturing => input.manufacturing.as_ref(),
            Activity::Reaction => input.reaction.as_ref(),
        };
        let Some(setup) = setup else {
            return Ok(Build {
                total: Err(Reason::NoFacility(recipe.activity)),
                job: None,
                incomplete: Vec::new(),
            });
        };
        let step = step_cost(&recipe.materials, &jobs, input.adjusted, setup)
            .map_err(MakeOrBuyError::JobCost)?;
        let total = if looped {
            Err(Reason::Loop)
        } else {
            let materials = self.materials_added(type_id, (recipe, modifier), jobs, &chain)?;
            match materials.total {
                Some(cost) => Ok(cost
                    .checked_add(step.cost.total)
                    .ok_or(MakeOrBuyError::Overflow)?),
                None => Err(Reason::MaterialsUnpriced(
                    materials.unpriced.into_iter().collect(),
                )),
            }
        };
        Ok(Build {
            total,
            job: Some(step.cost.total),
            incomplete: step.missing_prices,
        })
    }

    /// The further build cost of a part at `quantity` units, from the one at its plan quantity.
    fn extra_at(&self, type_id: TypeId, quantity: u64) -> Result<Money, MakeOrBuyError> {
        let (Some(&extra), Some(&planned)) =
            (self.input.extra.get(&type_id), self.plan_qty.get(&type_id))
        else {
            return Ok(Money::ZERO);
        };
        extra
            .checked_mul_ratio(quantity, planned)
            .ok_or(MakeOrBuyError::Overflow)
    }

    /// Adds the types under a part's `recipe` to `chain`, each once and after everything it is
    /// built from, and takes the decision of each that can be built.
    fn walk(
        &mut self,
        recipe: &Recipe,
        modifier: Modifier,
        jobs: JobSplit,
        path: &mut Vec<TypeId>,
        seen: &mut BTreeSet<TypeId>,
        chain: &mut Vec<Node<'a>>,
    ) -> Result<(), MakeOrBuyError> {
        let input = self.input;
        for &(material, base) in &recipe.materials {
            if path.contains(&material) || seen.contains(&material) {
                continue;
            }
            seen.insert(material);
            let mut node = Node {
                type_id: material,
                built: None,
                blocked: vec![material],
            };
            if let Some(below) = recipe_of(input.recipes, material) {
                let units =
                    split_quantity(base, jobs, modifier).map_err(MakeOrBuyError::Industry)?;
                let eval = self.choice_of(material, units, below, path)?;
                let held = input.held.get(&material).copied();
                let build = match held {
                    // A part held as built that cannot be costed is bought.
                    Some(build) => build && eval.decision.build_total.is_some(),
                    None => eval.decision.choice == Choice::Build,
                };
                // A part that needs one above it can only be bought.
                let looped = below.materials.iter().any(|(next, _)| path.contains(next));
                if held != Some(false) {
                    node.blocked = eval.unpriced;
                }
                if let Some(&own) = input.modifiers.get(&material)
                    && build
                    && !looped
                {
                    node.built = Some((below, own));
                    let runs = units.div_ceil(below.output_per_run);
                    let next = split_jobs(runs, below.max_runs_per_job)
                        .map_err(MakeOrBuyError::Industry)?;
                    path.push(material);
                    let walked = self.walk(below, own, next, path, seen, chain);
                    path.pop();
                    walked?;
                }
            }
            chain.push(node);
        }
        Ok(())
    }

    /// What a part's materials add to the plan's cost when it is built in `jobs`. The rest of the
    /// plan, and several parts below this one, may need the same types. So each type of the chain
    /// is costed once, as the difference between the plan's demand for it without the part and
    /// with it.
    fn materials_added(
        &self,
        type_id: TypeId,
        (recipe, modifier): (&Recipe, Modifier),
        jobs: JobSplit,
        chain: &[Node<'a>],
    ) -> Result<Sum, MakeOrBuyError> {
        let planned: BTreeMap<TypeId, u64> = chain
            .iter()
            .map(|node| {
                let units = self.demand.get(&node.type_id).copied().unwrap_or(0);
                (node.type_id, units)
            })
            .collect();
        let mut without = planned.clone();
        let mut with = planned;
        let own = self.jobs.get(&type_id).copied();
        swap_jobs(&mut without, recipe, modifier, own, None)?;
        swap_jobs(&mut with, recipe, modifier, own, Some(jobs))?;

        let mut sum = Sum {
            total: Some(Money::ZERO),
            unpriced: BTreeSet::new(),
        };
        for node in chain {
            let before = without.get(&node.type_id).copied().unwrap_or(0);
            let after = with.get(&node.type_id).copied().unwrap_or(0);
            // The demand for this type is final here: what needs it came earlier.
            let planned = self.jobs.get(&node.type_id).copied();
            let below = recipe_of(self.input.recipes, node.type_id);
            let own_modifier = self.input.modifiers.get(&node.type_id).copied();
            if let (Some(below), Some(own_modifier)) = (below, own_modifier) {
                for (demand, units) in [(&mut without, before), (&mut with, after)] {
                    let jobs = match node.built {
                        Some(_) => Some(self.jobs_for(node.type_id, below, units)?),
                        None => None,
                    };
                    swap_jobs(demand, below, own_modifier, planned, jobs)?;
                }
            }
            if before != after {
                self.add_change(node, before, after, &mut sum)?;
            }
        }
        Ok(sum)
    }

    /// The jobs that make what the stock does not cover of `units`.
    fn jobs_for(
        &self,
        type_id: TypeId,
        recipe: &Recipe,
        units: u64,
    ) -> Result<JobSplit, MakeOrBuyError> {
        let (_, make) = self.split_stock(type_id, units);
        let runs = make.div_ceil(recipe.output_per_run);
        split_jobs(runs, recipe.max_runs_per_job).map_err(MakeOrBuyError::Industry)
    }

    /// The units of a demand that the stock covers, and the rest.
    fn split_stock(&self, type_id: TypeId, units: u64) -> (u64, u64) {
        let held = self.input.stock.get(&type_id).copied().unwrap_or(0);
        let taken = held.min(units);
        // Cannot saturate: `taken` is at most `units`.
        (taken, units.saturating_sub(taken))
    }

    /// Adds what it costs that the demand for a type goes from `before` to `after` units.
    fn add_change(
        &self,
        node: &Node<'a>,
        before: u64,
        after: u64,
        sum: &mut Sum,
    ) -> Result<(), MakeOrBuyError> {
        let (stock_before, rest_before) = self.split_stock(node.type_id, before);
        let (stock_after, rest_after) = self.split_stock(node.type_id, after);
        // Neither can saturate: more demand takes no less from the stock and leaves no less.
        let stocked = stock_after.saturating_sub(stock_before);
        if stocked > 0 {
            let cost = match self.input.unit_price.get(&node.type_id) {
                Some(unit) => Some(
                    unit.checked_mul_qty(stocked)
                        .ok_or(MakeOrBuyError::Overflow)?,
                ),
                None => None,
            };
            sum.add(cost, &[node.type_id])?;
        }
        if rest_after == rest_before {
            return Ok(());
        }
        let cost = match node.built {
            None => self.buy_at(node.type_id, rest_after.saturating_sub(rest_before))?,
            Some((recipe, _)) => {
                let after = self.making(node.type_id, recipe, rest_after)?;
                let before = self.making(node.type_id, recipe, rest_before)?;
                match (after, before) {
                    (Some(after), Some(before)) => {
                        Some(after.checked_sub(before).ok_or(MakeOrBuyError::Overflow)?)
                    }
                    _ => None,
                }
            }
        };
        sum.add(cost, &node.blocked)
    }

    /// What making `quantity` units of a built type costs beside its materials: the job and any
    /// further cost, less the value of the spare units. `None` without a facility.
    fn making(
        &self,
        type_id: TypeId,
        recipe: &Recipe,
        quantity: u64,
    ) -> Result<Option<Money>, MakeOrBuyError> {
        if quantity == 0 {
            return Ok(Some(Money::ZERO));
        }
        let setup = match recipe.activity {
            Activity::Manufacturing => self.input.manufacturing.as_ref(),
            Activity::Reaction => self.input.reaction.as_ref(),
        };
        let Some(setup) = setup else {
            return Ok(None);
        };
        let runs = quantity.div_ceil(recipe.output_per_run);
        let jobs = split_jobs(runs, recipe.max_runs_per_job).map_err(MakeOrBuyError::Industry)?;
        let step = step_cost(&recipe.materials, &jobs, self.input.adjusted, setup)
            .map_err(MakeOrBuyError::JobCost)?;
        let credit = self.spare_value_of(type_id, spare_of(recipe, quantity)?)?;
        step.cost
            .total
            .checked_add(self.extra_at(type_id, quantity)?)
            .and_then(|sum| sum.checked_sub(credit.unwrap_or(Money::ZERO)))
            .map(Some)
            .ok_or(MakeOrBuyError::Overflow)
    }

    /// What spare units are worth on the market; `None` without any or without a price.
    fn spare_value_of(&self, type_id: TypeId, spare: u64) -> Result<Option<Money>, MakeOrBuyError> {
        match self.input.spare_price.get(&type_id) {
            Some(price) if spare > 0 => price
                .checked_mul_qty(spare)
                .map(Some)
                .ok_or(MakeOrBuyError::Overflow),
            _ => Ok(None),
        }
    }

    /// The buy price of `quantity` units; `None` without a unit price.
    fn buy_at(&self, type_id: TypeId, quantity: u64) -> Result<Option<Money>, MakeOrBuyError> {
        let Some(unit) = self.delivered(type_id)? else {
            return Ok(None);
        };
        unit.checked_mul_qty(quantity)
            .map(Some)
            .ok_or(MakeOrBuyError::Overflow)
    }

    /// The unit price, plus the hauling per m³ and the collateral charge when a freight service is picked.
    fn delivered(&self, type_id: TypeId) -> Result<Option<Money>, MakeOrBuyError> {
        let input = self.input;
        let Some(&unit) = input.unit_price.get(&type_id) else {
            return Ok(None);
        };
        let Some(card) = input.freight else {
            return Ok(Some(unit));
        };
        let hauling = match (card.per_m3, input.unit_volume.get(&type_id)) {
            (Some(per_m3), Some(volume)) => per_m3
                .checked_mul_volume(*volume)
                .ok_or(MakeOrBuyError::Overflow)?,
            _ => Money::ZERO,
        };
        let collateral = match card.collateral {
            Some(rate) => unit
                .checked_mul_rate(rate)
                .ok_or(MakeOrBuyError::Overflow)?,
            None => Money::ZERO,
        };
        let total = unit
            .checked_add(hauling)
            .and_then(|sum| sum.checked_add(collateral))
            .ok_or(MakeOrBuyError::Overflow)?;
        Ok(Some(total))
    }
}

/// Changes the demand for each material of `recipe` that is counted in `demand`: what the plan's
/// jobs of the part take comes off, and what `jobs` take is added.
fn swap_jobs(
    demand: &mut BTreeMap<TypeId, u64>,
    recipe: &Recipe,
    modifier: Modifier,
    planned: Option<JobSplit>,
    jobs: Option<JobSplit>,
) -> Result<(), MakeOrBuyError> {
    let take = |base, jobs: Option<JobSplit>| match jobs {
        Some(jobs) => split_quantity(base, jobs, modifier).map_err(MakeOrBuyError::Industry),
        None => Ok(0),
    };
    for &(material, base) in &recipe.materials {
        let Some(units) = demand.get_mut(&material) else {
            continue;
        };
        // The plan's demand holds what the plan's jobs take, so it cannot go below zero.
        *units = units
            .checked_sub(take(base, planned)?)
            .and_then(|left| left.checked_add(take(base, jobs).ok()?))
            .ok_or(MakeOrBuyError::Overflow)?;
    }
    Ok(())
}

/// The units that whole runs make over `quantity`.
fn spare_of(recipe: &Recipe, quantity: u64) -> Result<u64, MakeOrBuyError> {
    quantity
        .div_ceil(recipe.output_per_run)
        .checked_mul(recipe.output_per_run)
        .and_then(|made| made.checked_sub(quantity))
        .ok_or(MakeOrBuyError::Overflow)
}

/// Build against buy. A tie buys: no job slot is spent.
fn decide(buy: Option<Money>, build: &Result<Money, Reason>) -> (Choice, Reason) {
    match (buy, build) {
        (Some(buy), Ok(build)) => {
            if *build < buy {
                (Choice::Build, Reason::Cheaper)
            } else if buy < *build {
                (Choice::Buy, Reason::Cheaper)
            } else {
                (Choice::Buy, Reason::Tie)
            }
        }
        (None, Ok(_)) => (Choice::Build, Reason::NoMarketPrice),
        (Some(_), Err(reason)) => (Choice::Buy, reason.clone()),
        (None, Err(reason)) => (Choice::Unknown, reason.clone()),
    }
}

/// The recipe of a type that can be built. A recipe that yields nothing is not one.
fn recipe_of(recipes: &RecipeBook, type_id: TypeId) -> Option<&Recipe> {
    recipes
        .get(type_id)
        .filter(|recipe| recipe.output_per_run > 0)
}

fn activity_name(activity: Activity) -> &'static str {
    match activity {
        Activity::Manufacturing => "manufacturing",
        Activity::Reaction => "reactions",
    }
}

fn join_names(ids: &[TypeId], name: &impl Fn(TypeId) -> String) -> String {
    ids.iter()
        .map(|&id| name(id))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::{Choice, MakeOrBuyError, MakeOrBuyInput, Reason, make_or_buy};
    use crate::freight::RateCard;
    use crate::industry::{Activity, IndustryError, Modifier, Recipe, RecipeBook, TypeId};
    use crate::job_cost::{CostSetup, JobCostError, NPC_STATION_TAX, SCC_SURCHARGE};
    use crate::money::{Money, Rate};
    use crate::plan::{Plan, PlanInput, PlanProduct, PlanProducts, plan, plan_products};
    use crate::volume::Volume;

    const PRODUCT: TypeId = 100;
    const A: TypeId = 200;
    const B: TypeId = 300;
    const M: TypeId = 400;
    const N: TypeId = 500;

    /// What the plan has from its stock or can still take from it.
    fn available(plan: &Plan) -> BTreeMap<TypeId, u64> {
        let mut units: BTreeMap<TypeId, u64> = plan
            .steps
            .iter()
            .map(|step| (step.type_id, step.from_stock))
            .chain(plan.buy.iter().map(|line| (line.type_id, line.from_stock)))
            .collect();
        for &(type_id, unused) in &plan.unused_stock {
            if type_id != PRODUCT {
                let held = units.entry(type_id).or_insert(0);
                *held = held.checked_add(unused).expect("the stock fits");
            }
        }
        units
    }

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("a valid amount")
    }

    fn m3(text: &str) -> Volume {
        Volume::parse_decimal(text).expect("a valid volume")
    }

    fn recipe(output: u64, max_runs: u64, materials: &[(TypeId, u64)]) -> Recipe {
        Recipe {
            activity: Activity::Manufacturing,
            output_per_run: output,
            max_runs_per_job: max_runs,
            materials: materials.to_vec(),
            made_by_invention: false,
        }
    }

    /// The made-up chain: P = 10 × A + 5 × B per run; A = 100 × M per run, 10 units per run.
    /// The plan asks for 2 units of P unless `quantity` says otherwise.
    #[derive(Clone)]
    struct World {
        build: BTreeSet<TypeId>,
        stock: BTreeMap<TypeId, u64>,
        recipes: RecipeBook,
        modifiers: BTreeMap<TypeId, Modifier>,
        unit_price: BTreeMap<TypeId, Money>,
        unit_volume: BTreeMap<TypeId, Volume>,
        freight: Option<RateCard>,
        adjusted: BTreeMap<TypeId, Money>,
        manufacturing: Option<CostSetup>,
        quantity: u64,
        held: BTreeMap<TypeId, bool>,
        spare_price: BTreeMap<TypeId, Money>,
        extra: BTreeMap<TypeId, Money>,
    }

    impl World {
        fn standard() -> World {
            let mut recipes = RecipeBook::new();
            recipes.insert(PRODUCT, recipe(1, 100, &[(A, 10), (B, 5)]));
            recipes.insert(A, recipe(10, 100, &[(M, 100)]));
            World {
                build: BTreeSet::new(),
                stock: BTreeMap::new(),
                recipes,
                modifiers: BTreeMap::from([
                    (PRODUCT, Modifier::one()),
                    (A, Modifier::one()),
                    (M, Modifier::one()),
                ]),
                unit_price: BTreeMap::from([(A, isk("1000")), (B, isk("50")), (M, isk("9"))]),
                unit_volume: BTreeMap::from([(A, m3("1")), (B, m3("0.1")), (M, m3("0.01"))]),
                freight: Some(RateCard {
                    per_m3: Some(isk("100")),
                    per_jump: Some(isk("1000")),
                    per_contract: None,
                    collateral: Some(Rate::from_ppm(10_000)),
                    minimum: Some(isk("5000000")),
                    max_m3: None,
                    max_collateral: None,
                }),
                adjusted: BTreeMap::from([(M, isk("8"))]),
                manufacturing: Some(CostSetup {
                    cost_index: Rate::from_ppm(50_000),
                    structure_multiplier: None,
                    facility_tax: NPC_STATION_TAX,
                    scc: SCC_SURCHARGE,
                }),
                quantity: 2,
                held: BTreeMap::new(),
                spare_price: BTreeMap::new(),
                extra: BTreeMap::new(),
            }
        }

        fn chain(&self) -> Plan {
            plan(
                &PlanInput {
                    product: PRODUCT,
                    quantity: self.quantity,
                    build: self.build.clone(),
                    modifiers: self.modifiers.clone(),
                    stock: self.stock.clone(),
                },
                &self.recipes,
            )
            .unwrap_or_else(|error| panic!("the plan is valid: {error}"))
        }

        fn decide(&self) -> Result<BTreeMap<TypeId, super::Decision>, MakeOrBuyError> {
            let chain = self.chain();
            let stock = available(&chain);
            make_or_buy(&MakeOrBuyInput {
                plan: &chain,
                recipes: &self.recipes,
                modifiers: &self.modifiers,
                unit_price: &self.unit_price,
                unit_volume: &self.unit_volume,
                freight: self.freight.as_ref(),
                adjusted: &self.adjusted,
                manufacturing: self.manufacturing.clone(),
                reaction: None,
                held: &self.held,
                spare_price: &self.spare_price,
                extra: &self.extra,
                stock: &stock,
            })
        }

        fn decided(&self) -> BTreeMap<TypeId, super::Decision> {
            self.decide().expect("the comparison fits")
        }
    }

    #[test]
    fn a_bought_part_is_built_when_building_is_cheaper() {
        let result = World::standard().decided();
        assert_eq!(result.keys().copied().collect::<Vec<_>>(), vec![PRODUCT, A]);
        assert_eq!(result[&A].choice, Choice::Build);
        assert_eq!(result[&A].quantity, 20);
        assert_eq!(result[&A].buy_total, Some(isk("22200")));
        assert_eq!(result[&A].build_total, Some(isk("2166")));
        assert_eq!(result[&A].job_total, Some(isk("148")));
        assert_eq!(result[&A].reason, Reason::Cheaper);
        assert!(result[&A].job_cost_incomplete.is_empty());
        assert_eq!(result[&A].reason_text(), "build: 2,166.00 vs buy 22,200.00");
    }

    #[test]
    fn a_tie_buys_and_a_hundredth_of_a_cent_decides() {
        let mut world = World::standard();
        world.freight = None;
        world.unit_price.insert(A, isk("97.40"));
        let tie = world.decided();
        assert_eq!(tie[&A].choice, Choice::Buy);
        assert_eq!(tie[&A].reason, Reason::Tie);
        assert_eq!(tie[&A].buy_total, Some(isk("1948")));
        assert_eq!(tie[&A].build_total, Some(isk("1948")));
        assert_eq!(tie[&A].reason_text(), "buy: 1,948.00 (same as build)");

        world.unit_price.insert(A, isk("97.4001"));
        let dearer = world.decided();
        assert_eq!(dearer[&A].buy_total, Some(isk("1948.002")));
        assert_eq!(dearer[&A].choice, Choice::Build);
        assert_eq!(dearer[&A].reason, Reason::Cheaper);

        world.unit_price.insert(A, isk("97.3999"));
        let cheaper = world.decided();
        assert_eq!(cheaper[&A].buy_total, Some(isk("1947.998")));
        assert_eq!(cheaper[&A].choice, Choice::Buy);
        assert_eq!(cheaper[&A].reason, Reason::Cheaper);
    }

    #[test]
    fn no_price_for_the_part_means_build() {
        let mut world = World::standard();
        world.unit_price.remove(&A);
        let result = world.decided();
        assert_eq!(result[&A].choice, Choice::Build);
        assert_eq!(result[&A].reason, Reason::NoMarketPrice);
        assert_eq!(result[&A].buy_total, None);
        assert_eq!(
            result[&A].reason_text(),
            "build: 2,166.00 (no market price)"
        );
    }

    #[test]
    fn no_price_for_a_material_means_buy() {
        let mut world = World::standard();
        world.unit_price.remove(&M);
        let result = world.decided();
        assert_eq!(result[&A].choice, Choice::Buy);
        assert_eq!(result[&A].reason, Reason::MaterialsUnpriced(vec![M]));
        assert_eq!(result[&A].build_total, None);
        assert_eq!(
            result[&A].reason_text(),
            "buy: 22,200.00 (no price for materials: 400)"
        );
    }

    #[test]
    fn unpriced_materials_can_be_named() {
        let mut world = World::standard();
        world.unit_price.remove(&M);
        let result = world.decided();
        assert_eq!(
            result[&A].reason_text_named(|id| format!("Item {id}")),
            "buy: 22,200.00 (no price for materials: Item 400)"
        );
    }

    #[test]
    fn no_price_either_way_is_unknown() {
        let mut world = World::standard();
        world.unit_price.remove(&A);
        world.unit_price.remove(&M);
        let result = world.decided();
        assert_eq!(result[&A].choice, Choice::Unknown);
        assert_eq!(result[&A].reason_text(), "no price either way");
    }

    #[test]
    fn no_facility_means_buy() {
        let mut world = World::standard();
        world.manufacturing = None;
        let result = world.decided();
        assert_eq!(result[&A].choice, Choice::Buy);
        assert_eq!(
            result[&A].reason,
            Reason::NoFacility(Activity::Manufacturing)
        );
        assert_eq!(result[&A].build_total, None);
        assert_eq!(
            result[&A].reason_text(),
            "buy: 22,200.00 (no facility for manufacturing)"
        );
    }

    #[test]
    fn no_modifier_means_no_facility() {
        let mut world = World::standard();
        world.modifiers.remove(&A);
        let result = world.decided();
        assert_eq!(result[&A].choice, Choice::Buy);
        assert_eq!(
            result[&A].reason,
            Reason::NoFacility(Activity::Manufacturing)
        );
    }

    #[test]
    fn a_built_part_is_decided_at_its_plan_quantity() {
        let mut world = World::standard();
        world.build.insert(A);
        let result = world.decided();
        assert_eq!(result[&A].quantity, 20);
        assert_eq!(result[&A], World::standard().decided()[&A]);
    }

    #[test]
    fn stock_reduces_the_bought_quantity() {
        let mut world = World::standard();
        world.stock.insert(A, 4);
        let result = world.decided();
        assert_eq!(result[&A].quantity, 16);
        assert_eq!(result[&A].buy_total, Some(isk("17760")));
        assert_eq!(result[&A].build_total, Some(isk("2166")));
        assert_eq!(result[&A].choice, Choice::Build);
    }

    #[test]
    fn a_part_below_a_bought_part_is_decided_at_the_amount_that_part_needs() {
        let mut world = World::standard();
        world.recipes.insert(M, recipe(1, 1000, &[(N, 2)]));
        world.modifiers.insert(N, Modifier::one());
        world.unit_price.insert(N, isk("1"));
        world.unit_volume.insert(N, m3("0.01"));
        world.adjusted.insert(N, isk("1"));
        let result = world.decided();
        assert_eq!(result[&M].choice, Choice::Build);
        assert_eq!(result[&M].quantity, 200);
        assert_eq!(result[&M].buy_total, Some(isk("2018")));
        assert_eq!(result[&M].build_total, Some(isk("841")));
        assert_eq!(result[&M].reason, Reason::Cheaper);
        assert_eq!(result[&A].build_total, Some(isk("989")));
    }

    #[test]
    fn a_missing_adjusted_price_leaves_the_job_share_out() {
        let mut world = World::standard();
        world.adjusted.remove(&M);
        let result = world.decided();
        assert_eq!(result[&A].choice, Choice::Build);
        assert_eq!(result[&A].build_total, Some(isk("2018")));
        assert_eq!(result[&A].job_cost_incomplete, vec![M]);
    }

    #[test]
    fn a_material_without_volume_has_no_hauling_charge() {
        let mut world = World::standard();
        world.unit_volume.remove(&M);
        let result = world.decided();
        assert_eq!(result[&A].build_total, Some(isk("1966")));
    }

    #[test]
    fn a_part_that_needs_itself_below_a_bought_part_cannot_be_built() {
        let mut world = World::standard();
        world.recipes.insert(M, recipe(1, 1000, &[(A, 1)]));
        let result = world.decided();
        assert_eq!(result[&M].choice, Choice::Buy);
        assert_eq!(result[&M].reason, Reason::Loop);
        assert_eq!(result[&M].buy_total, Some(isk("2018")));
        assert_eq!(result[&M].build_total, None);
        assert_eq!(result[&M].reason_text(), "buy: 2,018.00 (needs itself)");
    }

    #[test]
    fn an_overflowing_price_is_an_error() {
        let mut world = World::standard();
        world
            .unit_price
            .insert(A, Money::from_ten_thousandths(i64::MAX));
        assert_eq!(world.decide(), Err(MakeOrBuyError::Overflow));
    }

    #[test]
    fn a_shared_part_is_priced_at_each_parents_amount_but_decided_at_its_plan_amount() {
        // M is bought on its own line (2 units for P), and A's build needs 200 of it.
        let mut world = World::standard();
        world
            .recipes
            .insert(PRODUCT, recipe(1, 100, &[(A, 10), (B, 5), (M, 1)]));
        world.recipes.insert(M, recipe(1, 1000, &[(N, 2)]));
        world.modifiers.insert(N, Modifier::one());
        world.unit_price.insert(N, isk("1"));
        world.unit_volume.insert(N, m3("0.01"));
        world.adjusted.insert(N, isk("1"));
        let result = world.decided();
        assert_eq!(result[&M].quantity, 2);
        assert_eq!(result[&M].choice, Choice::Build);
        assert_eq!(result[&M].buy_total, Some(isk("20.18")));
        // The job's fees round to whole ISK, so this job costs nothing beyond its materials.
        assert_eq!(result[&M].build_total, Some(isk("8.04")));
        assert_eq!(result[&A].build_total, Some(isk("989")));
    }

    #[test]
    fn a_recipe_that_yields_nothing_is_not_decided() {
        let mut world = World::standard();
        world.recipes.insert(A, recipe(0, 100, &[(M, 100)]));
        assert_eq!(
            world.decided().keys().copied().collect::<Vec<_>>(),
            vec![PRODUCT]
        );
    }

    #[test]
    fn errors_read_as_sentences() {
        assert_eq!(
            MakeOrBuyError::Overflow.to_string(),
            "the build or buy comparison does not fit the supported range"
        );
        assert_eq!(
            MakeOrBuyError::Industry(IndustryError::MeOutOfRange(11)).to_string(),
            "material efficiency 11 is outside 0 to 10"
        );
        assert_eq!(
            MakeOrBuyError::JobCost(JobCostError::BadMultiplier(101)).to_string(),
            "structure cost multiplier 101 hundredths is above 100"
        );
    }

    #[test]
    fn stock_covering_part_of_a_need_is_valued_at_the_price_without_hauling() {
        let mut world = World::standard();
        world.stock.insert(M, 50);
        let result = world.decided();
        // 50 × 9 from stock, 150 × 10.09 bought and delivered, and the job's 148.
        assert_eq!(result[&A].build_total, Some(isk("2111.50")));
    }

    #[test]
    fn a_material_shared_with_the_rest_of_the_plan_costs_only_what_the_parent_adds() {
        // C is made 10,000 at a time from 90,000 M at 10, and sells at 100 spare.
        const C: TypeId = 600;
        let mut world = World::standard();
        world.freight = None;
        world.adjusted.clear();
        world
            .recipes
            .insert(PRODUCT, recipe(1, 100, &[(A, 1), (C, 100)]));
        world.recipes.insert(A, recipe(1, 100, &[(C, 100)]));
        world.recipes.insert(C, recipe(10_000, 100, &[(M, 90_000)]));
        world.modifiers.insert(C, Modifier::one());
        world.unit_price = BTreeMap::from([(A, isk("1000")), (C, isk("100")), (M, isk("10"))]);
        world.spare_price = BTreeMap::from([(C, isk("100"))]);
        world.build.insert(C);
        world.held.insert(C, true);
        let result = world.decided();
        // The 200 the product takes already pay the run; A's 200 more only leave 200 fewer spare.
        assert_eq!(result[&A].build_total, Some(isk("20000")));
        assert_eq!(result[&C].quantity, 200);
        assert_eq!(result[&C].build_total, Some(isk("-80000")));
    }

    #[test]
    fn a_material_two_parts_of_one_product_share_is_counted_once() {
        // A and B each take 100 C per unit. C is made 10,000 at a time from 90,000 M at 10.
        const C: TypeId = 600;
        let mut world = World::standard();
        world.freight = None;
        world.adjusted.clear();
        world
            .recipes
            .insert(PRODUCT, recipe(1, 100, &[(A, 1), (B, 1)]));
        world.recipes.insert(A, recipe(1, 100, &[(C, 100)]));
        world.recipes.insert(B, recipe(1, 100, &[(C, 100)]));
        world.recipes.insert(C, recipe(10_000, 100, &[(M, 90_000)]));
        world.modifiers.insert(B, Modifier::one());
        world.modifiers.insert(C, Modifier::one());
        world.unit_price = BTreeMap::from([
            (A, isk("1000")),
            (B, isk("1000")),
            (C, isk("100")),
            (M, isk("10")),
        ]);
        world.spare_price = BTreeMap::from([(C, isk("100"))]);
        for part in [A, B, C] {
            world.build.insert(part);
            world.held.insert(part, true);
        }
        let result = world.decided();
        // One run of C for both: 900,000 of M, less 9,600 spare at 100.
        assert_eq!(result[&PRODUCT].build_total, Some(isk("-60000")));
        // Without A the run is still made for B, and 200 more C are spare.
        assert_eq!(result[&A].build_total, Some(isk("20000")));

        // The same while A, B and C are bought: each takes its cheaper side, and the run is one.
        world.build.clear();
        world.held.clear();
        let result = world.decided();
        assert_eq!(result[&PRODUCT].build_total, Some(isk("-60000")));
    }

    #[test]
    fn stock_two_levels_of_a_product_share_is_used_once() {
        let mut world = World::standard();
        world.adjusted.clear();
        world
            .recipes
            .insert(PRODUCT, recipe(1, 100, &[(A, 1), (M, 100)]));
        world.build.insert(A);
        world.held.insert(A, true);
        world.stock.insert(M, 100);
        // The product takes 200 M and A's run 100: 100 from stock at 9, 200 delivered at 10.09.
        assert_eq!(world.decided()[&PRODUCT].build_total, Some(isk("2918")));
    }

    #[test]
    fn a_bought_parts_hauling_and_collateral_are_charged_per_unit() {
        let world = World::standard();
        let chain = world.chain();
        let stock = available(&chain);
        let input = MakeOrBuyInput {
            plan: &chain,
            recipes: &world.recipes,
            modifiers: &world.modifiers,
            unit_price: &world.unit_price,
            unit_volume: &world.unit_volume,
            freight: world.freight.as_ref(),
            adjusted: &world.adjusted,
            manufacturing: world.manufacturing.clone(),
            reaction: None,
            held: &world.held,
            spare_price: &world.spare_price,
            extra: &world.extra,
            stock: &stock,
        };
        let solver = super::Solver::new(&input, BTreeMap::new());
        // B: 50 + 100 × 0.1 m³ + 1% of 50, per unit, for 10 units.
        assert_eq!(solver.buy_at(B, 10), Ok(Some(isk("605"))));
    }

    #[test]
    fn a_part_the_plan_has_in_stock_is_still_shown_below_a_bought_part() {
        // P needs 1 M itself, and 500 M are in stock, so the plan buys none of M. A's build needs 200.
        let mut world = World::standard();
        world
            .recipes
            .insert(PRODUCT, recipe(1, 100, &[(A, 10), (B, 5), (M, 1)]));
        world.recipes.insert(M, recipe(1, 1000, &[(N, 2)]));
        world.modifiers.insert(N, Modifier::one());
        world.unit_price.insert(N, isk("1"));
        world.unit_volume.insert(N, m3("0.01"));
        world.adjusted.insert(N, isk("1"));
        world.stock.insert(M, 500);
        let result = world.decided();
        assert_eq!(result[&M].quantity, 200);
        assert_eq!(result[&M].build_total, Some(isk("841")));
        // The 200 M come from the stock, at 9 each without hauling, and A's job costs 148.
        assert_eq!(result[&A].build_total, Some(isk("1948")));
    }

    #[test]
    fn a_part_in_stock_under_a_built_part_is_not_shown() {
        // A is built and needs M; the stock covers M, so M and what M needs stay out of the result.
        let mut world = World::standard();
        world.recipes.insert(M, recipe(1, 1000, &[(N, 2)]));
        world.recipes.insert(N, recipe(1, 1000, &[(B, 1)]));
        world.modifiers.insert(N, Modifier::one());
        world.unit_price.insert(N, isk("1"));
        world.build.insert(A);
        world.stock.insert(M, 500);
        let result = world.decided();
        assert_eq!(result.keys().copied().collect::<Vec<_>>(), vec![PRODUCT, A]);
    }

    #[test]
    fn an_unpriced_material_two_levels_down_is_named() {
        // M needs N; neither M nor N has a price, so A's build is blocked by N.
        let mut world = World::standard();
        world.recipes.insert(M, recipe(1, 1000, &[(N, 2)]));
        world.modifiers.insert(N, Modifier::one());
        world.unit_price.remove(&M);
        let result = world.decided();
        assert_eq!(result[&A].choice, Choice::Buy);
        assert_eq!(result[&A].reason, Reason::MaterialsUnpriced(vec![N]));
        assert_eq!(
            result[&A].reason_text(),
            "buy: 22,200.00 (no price for materials: 500)"
        );
    }

    #[test]
    fn a_product_is_compared_with_buying_it() {
        let mut world = World::standard();
        // 20 × A built for 2,166 and 10 × B bought for 605; the product's own job costs nothing,
        // as neither material has an adjusted price.
        world.unit_price.insert(PRODUCT, isk("5000"));
        let cheaper = world.decided();
        assert_eq!(cheaper[&PRODUCT].quantity, 2);
        assert_eq!(cheaper[&PRODUCT].build_total, Some(isk("2771")));
        assert_eq!(cheaper[&PRODUCT].buy_total, Some(isk("10100")));
        assert_eq!(cheaper[&PRODUCT].choice, Choice::Build);
        assert_eq!(cheaper[&PRODUCT].reason, Reason::Cheaper);

        world.unit_price.insert(PRODUCT, isk("1000"));
        let dearer = world.decided();
        assert_eq!(dearer[&PRODUCT].buy_total, Some(isk("2020")));
        assert_eq!(dearer[&PRODUCT].choice, Choice::Buy);
        assert_eq!(dearer[&PRODUCT].reason, Reason::Cheaper);
    }

    #[test]
    fn a_product_with_nothing_left_to_build_gets_no_decision() {
        let world = World::standard();
        let chain = plan_products(
            &PlanProducts {
                products: vec![PlanProduct {
                    type_id: PRODUCT,
                    quantity: 2,
                }],
                build: BTreeSet::new(),
                modifiers: world.modifiers.clone(),
                stock: BTreeMap::new(),
                made: BTreeMap::from([(PRODUCT, 2)]),
            },
            &world.recipes,
        )
        .expect("the plan is valid");
        let result = make_or_buy(&MakeOrBuyInput {
            plan: &chain,
            recipes: &world.recipes,
            modifiers: &world.modifiers,
            unit_price: &world.unit_price,
            unit_volume: &world.unit_volume,
            freight: None,
            adjusted: &world.adjusted,
            manufacturing: world.manufacturing.clone(),
            reaction: None,
            held: &world.held,
            spare_price: &world.spare_price,
            extra: &world.extra,
            stock: &available(&chain),
        })
        .expect("the comparison fits");
        assert!(!result.contains_key(&PRODUCT));
    }

    #[test]
    fn a_held_side_fixes_what_a_material_costs_its_parent() {
        let mut world = World::standard();
        world.held.insert(A, false);
        let bought = world.decided();
        // 20 × A at 22,200 and 10 × B at 605; A itself still says building is cheaper.
        assert_eq!(bought[&PRODUCT].build_total, Some(isk("22805")));
        assert_eq!(bought[&A].choice, Choice::Build);

        world.held.insert(A, true);
        assert_eq!(world.decided()[&PRODUCT].build_total, Some(isk("2771")));

        // Held as built, but it cannot be costed: its buy price.
        world.unit_price.remove(&M);
        assert_eq!(world.decided()[&PRODUCT].build_total, Some(isk("22805")));

        // Held as bought without a price: the parent has none, though A could be built.
        let mut world = World::standard();
        world.unit_price.remove(&A);
        world.held.insert(A, false);
        let unpriced = world.decided();
        assert_eq!(unpriced[&PRODUCT].build_total, None);
        assert_eq!(
            unpriced[&PRODUCT].reason,
            Reason::MaterialsUnpriced(vec![A])
        );
    }

    #[test]
    fn a_material_held_as_built_is_built_though_buying_is_cheaper() {
        let mut world = World::standard();
        world.freight = None;
        world.unit_price.insert(A, isk("50"));
        let free = world.decided();
        assert_eq!(free[&A].choice, Choice::Buy);
        assert_eq!(free[&PRODUCT].build_total, Some(isk("1500")));

        world.held.insert(A, true);
        let held = world.decided();
        assert_eq!(held[&A].choice, Choice::Buy);
        assert_eq!(held[&PRODUCT].build_total, Some(isk("2448")));
    }

    /// 150 units of a recipe that makes 100 a run, from 100 × M a run.
    fn batches() -> World {
        let mut world = World::standard();
        world.freight = None;
        world.quantity = 150;
        world.recipes.insert(PRODUCT, recipe(100, 100, &[(M, 100)]));
        world
    }

    #[test]
    fn spare_units_from_whole_runs_are_credited() {
        let mut world = batches();
        world.spare_price.insert(PRODUCT, isk("83400.00"));
        let result = world.decided();
        // Two runs: 200 × M at 9 and a 148 job, less 50 × 83,400 = 4,170,000.
        assert_eq!(result[&PRODUCT].spare, 50);
        assert_eq!(result[&PRODUCT].spare_value, Some(isk("4170000.00")));
        assert_eq!(result[&PRODUCT].build_total, Some(isk("-4168052")));

        world.spare_price.clear();
        let unpriced = world.decided();
        assert_eq!(unpriced[&PRODUCT].spare, 50);
        assert_eq!(unpriced[&PRODUCT].spare_value, None);
        assert_eq!(unpriced[&PRODUCT].build_total, Some(isk("1948")));

        world.spare_price.insert(PRODUCT, isk("83400.00"));
        world.quantity = 200;
        let whole = world.decided();
        assert_eq!(whole[&PRODUCT].spare, 0);
        assert_eq!(whole[&PRODUCT].spare_value, None);
        assert_eq!(whole[&PRODUCT].build_total, Some(isk("1948")));
    }

    #[test]
    fn an_extra_cost_is_added_to_the_build_total() {
        let mut world = World::standard();
        world.extra.insert(PRODUCT, isk("100"));
        assert_eq!(world.decided()[&PRODUCT].build_total, Some(isk("2871")));
    }

    #[test]
    fn a_shared_material_takes_its_extra_and_spare_at_each_amount() {
        // M is bought on its own line (2 units for P), and A's build needs 200 of it.
        let mut world = World::standard();
        world
            .recipes
            .insert(PRODUCT, recipe(1, 100, &[(A, 10), (B, 5), (M, 1)]));
        world.recipes.insert(M, recipe(1, 1000, &[(N, 2)]));
        world.modifiers.insert(N, Modifier::one());
        world.unit_price.insert(N, isk("1"));
        world.unit_volume.insert(N, m3("0.01"));
        world.adjusted.insert(N, isk("1"));
        world.extra.insert(M, isk("10"));
        let result = world.decided();
        // 8.04 and 10 at the plan's 2 units; 841 and 10 × 200 / 2 = 1,000 at A's 200.
        assert_eq!(result[&M].build_total, Some(isk("18.04")));
        assert_eq!(result[&A].build_total, Some(isk("1989")));

        // M now comes 300 a run: 298 spare beside its own 2 units, 100 beside A's 200.
        world.extra.clear();
        world.recipes.insert(M, recipe(300, 1000, &[(N, 600)]));
        world.spare_price.insert(M, isk("1"));
        world.build.insert(M);
        world.held.insert(M, true);
        let result = world.decided();
        assert_eq!(result[&M].spare, 298);
        assert_eq!(result[&M].spare_value, Some(isk("298")));
        // 600 × N delivered at 2.01 is 1,206 and the job 56: less 298 at 2 units.
        assert_eq!(result[&M].build_total, Some(isk("964")));
        // The run is paid for P's 2 units already: A's 200 more only leave 200 fewer spare, and
        // A's own job is 148.
        assert_eq!(result[&A].build_total, Some(isk("348")));
    }

    #[test]
    fn a_credit_or_an_extra_cost_that_does_not_fit_is_an_error() {
        let most = Money::from_ten_thousandths(i64::MAX);
        let mut world = batches();
        world.spare_price.insert(PRODUCT, most);
        assert_eq!(world.decide(), Err(MakeOrBuyError::Overflow));

        let mut world = World::standard();
        world.extra.insert(PRODUCT, most);
        assert_eq!(world.decide(), Err(MakeOrBuyError::Overflow));
    }
}
