//! What the Build page's controls ask for. Every change is saved at once; the page then works itself
//! out again from what is saved, so a change the store refuses never shows.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use std::collections::{BTreeMap, BTreeSet};

use mop_core::freight::Packing;
use mop_core::industry::TypeId;
use mop_core::money::Money;
use mop_core::plan::PlanProduct;
use mop_core::stock::{Places, StockScope};
use mop_market::book::PriceRule;
use mop_store::plans::PlanStage;
use mop_store::reservations::PlanStock;
use mop_store::{InventionChoice, PlanInventor, PlanRecord, StoreError};

use super::data::{Game, first_record, plan_types, settle, settle_entered};
use super::sources::Sources;
use super::state::{self, load, report};
use super::stock::sentence;
use crate::Shared;
use crate::setup::SetupPanel;
use crate::stockpiles::data::starting_parts;

/// One thing a control asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action {
    /// Shows a saved plan.
    Select(i64),
    /// Opens the first step of a new plan, or closes it again.
    NewPlan(bool),
    /// Makes a plan for so many units of a product and shows it.
    Create(PlanProduct),
    Rename(i64, String),
    Duplicate(i64),
    Delete(i64),
    /// The plans in their new list order.
    Order(Vec<i64>),
    /// Sets a plan's stage, or lets it follow the game again.
    Stage(i64, Option<PlanStage>),
    /// A change to the plan on screen.
    Plan(Change),
    /// Brings back the sides the last Reset replaced.
    UndoReset,
    /// Reads the invention skills of a character.
    #[expect(
        dead_code,
        reason = "the Build page chooses inventors; reading skills lives in Settings"
    )]
    ReadSkills(u64),
    OpenSettings(SetupPanel),
    /// Shows an item in the item panel.
    Item(TypeId),
    /// Copies the multibuy text of so many lines.
    Copy(String, usize),
    /// Refreshes the prices and the characters.
    Update,
}

/// One change to the plan on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Change {
    PriceRule(PriceRule),
    Manufacturing(Option<i64>),
    Reactions(Option<i64>),
    Route(Option<i64>),
    /// The freight service, `None` for the cheapest.
    Service(Option<i64>),
    TopUp(bool),
    Stock(PlanStock),
    Reserve(bool),
    Pasted(String),
    /// Builds a part, or buys it.
    Make(TypeId, bool),
    Me(TypeId, u8),
    Invention(TypeId, InventionChoice),
    /// Sets a T2 part's inventor, or clears its row to follow the app default.
    Inventor(TypeId, Option<PlanInventor>),
    /// Takes the cheaper side on every row.
    Reset,
    /// Types a price for an item of the buy list, or goes back to the market's.
    Price(TypeId, Option<Money>),
    AddProduct(TypeId),
    Quantity(TypeId, u64),
    RemoveProduct(TypeId),
}

/// Applies one change to the plan with `id` and saves it.
pub(crate) fn change(id: i64, change: Change, game: &Game, cx: &mut Shared) {
    let now = (cx.clock)();
    let saved = match change {
        Change::Stock(stock) => match cx.store.set_plan_stock(id, &stock) {
            Err(StoreError::InvalidPlanStock(reason)) => return report(cx, sentence(&reason)),
            saved => saved,
        },
        Change::Reserve(on) => cx.store.set_reserve(id, on),
        Change::Invention(part, choice) => cx.store.set_plan_invention(id, part, choice),
        Change::Inventor(part, inventor) => cx.store.set_plan_inventor(id, part, inventor),
        Change::Price(type_id, Some(price)) => cx.store.set_manual_price(id, type_id, price, now),
        Change::Price(type_id, None) => cx.store.clear_manual_price(id, type_id),
        Change::AddProduct(type_id) => products(id, cx, |list| {
            // A plan saved before it had a product holds an empty row: the first product fills it.
            if let [empty] = list.as_mut_slice()
                && empty.type_id == 0
            {
                empty.type_id = type_id;
                return;
            }
            if !list.iter().any(|product| product.type_id == type_id) {
                list.push(PlanProduct {
                    type_id,
                    quantity: 1,
                });
            }
        }),
        Change::Quantity(type_id, quantity) => products(id, cx, |list| {
            for product in list.iter_mut().filter(|product| product.type_id == type_id) {
                product.quantity = quantity;
            }
        })
        // The typed quantity is no longer the stockpile's shortfall, so its counted jobs come off.
        .and_then(|()| drop_counted_jobs_of_product(id, type_id, cx)),
        // The last product stays: a plan without one has nothing to work out.
        Change::RemoveProduct(type_id) => products(id, cx, |list| {
            if list.len() > 1 {
                list.retain(|product| product.type_id != type_id);
            }
        }),
        Change::Reset => take_cheaper(id, game, cx)
            .and_then(|()| state::save_switched(&mut cx.store, id, &BTreeSet::new())),
        Change::PriceRule(rule) => record(id, cx, |record| record.price_rule = rule),
        Change::Manufacturing(facility) => {
            let fresh = untouched(id, game, cx);
            record(id, cx, |record| record.manufacturing = facility)
                .and_then(|()| settle_fresh(fresh, id, game, cx))
        }
        Change::Reactions(facility) => record(id, cx, |record| record.reactions = facility),
        Change::Route(route) => record(id, cx, |record| {
            // A service belongs to one route, so another route starts with its cheapest.
            if record.route != route {
                record.service = None;
            }
            record.route = route;
        }),
        Change::Service(service) => record(id, cx, |record| record.service = service),
        Change::TopUp(on) => record(id, cx, |record| {
            record.packing = if on {
                Packing::TopUp
            } else {
                Packing::FillOnly
            };
        }),
        Change::Pasted(text) => record(id, cx, |record| record.pasted_stock = text),
        Change::Make(type_id, build) => {
            // Only building a part brings others into the plan.
            let before = build.then(|| parts_of(id, game, cx)).flatten();
            record(id, cx, |record| {
                if build {
                    record.build.insert(type_id);
                } else {
                    record.build.remove(&type_id);
                }
            })
            .and_then(|()| {
                let mut switched = state::switched(&cx.store, id)?;
                switched.insert(type_id);
                state::save_switched(&mut cx.store, id, &switched)
            })
            .and_then(|()| match before {
                Some(before) => take_cheaper_entered(id, &before, game, cx),
                None => Ok(()),
            })
        }
        Change::Me(type_id, me) => record(id, cx, |record| {
            record.me.insert(type_id, me);
        }),
    };
    // Any change to a plan can change what it holds for the plans after it.
    cx.claims.mark_stale();
    if let Err(error) = saved {
        report(cx, format!("Could not save the plan: {error}"));
    }
}

/// Drops the counted jobs of `plan` that make `type_id`, keeping the jobs of its other products
/// and any counted id not found in the characters' job data.
fn drop_counted_jobs_of_product(
    plan: i64,
    type_id: TypeId,
    cx: &mut Shared,
) -> mop_store::Result<()> {
    let counted = crate::claims::counted_jobs(&cx.store, plan)?;
    if counted.is_empty() {
        return Ok(());
    }
    let mut products_by_job = BTreeMap::new();
    for character in cx.session.characters() {
        let Some(jobs) = cx
            .session
            .character_data(character.id)
            .and_then(|data| data.jobs.as_ref())
        else {
            continue;
        };
        for job in &jobs.data {
            if let Some(product) = job.product_type_id {
                products_by_job.insert(job.job_id, product);
            }
        }
    }
    let kept = counted
        .into_iter()
        .filter(|job_id| products_by_job.get(job_id) != Some(&type_id))
        .collect();
    crate::claims::save_counted_jobs(&mut cx.store, plan, &kept)
}

/// The side of every part of a plan, to bring back after a Reset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sides {
    pub(crate) plan: i64,
    build: BTreeSet<TypeId>,
    switched: BTreeSet<TypeId>,
}

/// The sides of a plan as they are saved. `None` when they cannot be read, which is reported.
pub(crate) fn sides(plan: i64, cx: &mut Shared) -> Option<Sides> {
    let read = cx.store.plan(plan).and_then(|record| {
        let switched = state::switched(&cx.store, plan)?;
        Ok(record.map(|record| Sides {
            plan,
            build: record.build,
            switched,
        }))
    });
    match read {
        Ok(sides) => sides,
        Err(error) => {
            report(cx, format!("Could not read the plan: {error}"));
            None
        }
    }
}

/// Saves the sides a Reset replaced again.
pub(crate) fn restore(sides: &Sides, cx: &mut Shared) {
    let saved = record(sides.plan, cx, |record| {
        record.build.clone_from(&sides.build);
    })
    .and_then(|()| state::save_switched(&mut cx.store, sides.plan, &sides.switched));
    cx.claims.mark_stale();
    if let Err(error) = saved {
        report(cx, format!("Could not save the plan: {error}"));
    }
}

/// Whether a plan still builds the parts it started with, none of them switched by the player. Its
/// sides could not be compared without a facility, so picking one settles them.
fn untouched(id: i64, game: &Game, cx: &mut Shared) -> bool {
    let Some(loaded) = load(id, &game.recipes, cx) else {
        return false;
    };
    let Some(sde) = cx.sde.as_ref() else {
        return false;
    };
    let products: Vec<TypeId> = loaded.products.iter().map(|row| row.type_id).collect();
    loaded.by_you.is_empty() && loaded.record.build == starting_parts(&products, &game.recipes, sde)
}

fn settle_fresh(fresh: bool, id: i64, game: &Game, cx: &mut Shared) -> mop_store::Result<()> {
    if fresh {
        take_cheaper(id, game, cx)
    } else {
        Ok(())
    }
}

/// Changes the saved record of a plan.
fn record(id: i64, cx: &mut Shared, change: impl FnOnce(&mut PlanRecord)) -> mop_store::Result<()> {
    let now = (cx.clock)();
    let Some(mut record) = cx.store.plan(id)? else {
        return Ok(());
    };
    change(&mut record);
    cx.store.save_plan(&record, now)
}

/// Changes the saved products of a plan. The record's own product follows the first one.
fn products(
    id: i64,
    cx: &mut Shared,
    change: impl FnOnce(&mut Vec<PlanProduct>),
) -> mop_store::Result<()> {
    let now = (cx.clock)();
    let mut list = cx.store.plan_products(id)?;
    change(&mut list);
    cx.store.set_plan_products(id, &list, now)
}

/// Makes a plan for `product`, named after it, with the cheaper side taken on every part. Returns its
/// id, or `None` when it could not be saved, which is reported.
pub(crate) fn create(product: PlanProduct, game: &Game, cx: &mut Shared) -> Option<i64> {
    match try_create(product, game, cx) {
        Ok(id) => Some(id),
        Err(error) => {
            report(cx, format!("Could not make the plan: {error}"));
            None
        }
    }
}

fn try_create(product: PlanProduct, game: &Game, cx: &mut Shared) -> mop_store::Result<i64> {
    let now = (cx.clock)();
    let price_rule = cx.store.settings()?.default_price_rule;
    let taken: BTreeSet<String> = cx
        .store
        .plans()?
        .into_iter()
        .map(|plan| plan.name)
        .collect();
    let item = state::type_name(product.type_id, cx.sde.as_ref(), &mut cx.notices);
    let name = free_name(
        &format!("{item} × {}", super::data::count_text(product.quantity)),
        &taken,
    );
    let build = cx.sde.as_ref().map_or_else(BTreeSet::new, |sde| {
        starting_parts(&[product.type_id], &game.recipes, sde)
    });
    let first = first_record(name, product, price_rule, build);
    let id = cx.store.create_plan(&first, now)?;
    let characters: BTreeSet<_> = cx
        .session
        .stock()
        .iter()
        .map(|owned| owned.character_id)
        .collect();
    if !characters.is_empty() {
        let scope = StockScope {
            characters,
            places: Places::All,
        };
        cx.store.set_plan_stock(id, &PlanStock::Characters(scope))?;
    }
    take_cheaper(id, game, cx)?;
    cx.claims.mark_stale();
    Ok(id)
}

/// Takes the cheaper side of every part of a plan. Without prices the plan stays as it is.
fn take_cheaper(id: i64, game: &Game, cx: &mut Shared) -> mop_store::Result<()> {
    let sources = Sources::read(cx, game);
    let Some(loaded) = load(id, &game.recipes, cx) else {
        return Ok(());
    };
    let build = settle(&loaded, &sources, cx);
    if build == loaded.record.build {
        return Ok(());
    }
    record(id, cx, |record| record.build = build)
}

/// Every type a plan builds or buys as it is saved; `None` when it cannot be worked out.
fn parts_of(id: i64, game: &Game, cx: &mut Shared) -> Option<BTreeSet<TypeId>> {
    let sources = Sources::read(cx, game);
    let loaded = load(id, &game.recipes, cx)?;
    let plan = state::plan_loaded(&loaded, &sources, cx).ok()?;
    Some(plan_types(&plan))
}

/// Takes the cheaper side of every part that came into a plan since it held the parts `before`.
fn take_cheaper_entered(
    id: i64,
    before: &BTreeSet<TypeId>,
    game: &Game,
    cx: &mut Shared,
) -> mop_store::Result<()> {
    let sources = Sources::read(cx, game);
    let Some(loaded) = load(id, &game.recipes, cx) else {
        return Ok(());
    };
    let build = settle_entered(&loaded, before, &sources, cx);
    if build == loaded.record.build {
        return Ok(());
    }
    record(id, cx, |record| record.build = build)
}

/// Starts a plan another page made with the cheaper side of every part, as [`create`] does.
pub(crate) fn start_cheaper(id: i64, cx: &mut Shared) {
    let mut game = Game::default();
    game.refresh(cx);
    state::refresh_claims(cx);
    let saved = take_cheaper(id, &game, cx);
    cx.claims.mark_stale();
    if let Err(error) = saved {
        report(cx, format!("Could not save the plan: {error}"));
    }
}

/// `wanted`, then `wanted 2`, `wanted 3`: the first name no saved plan has.
fn free_name(wanted: &str, taken: &BTreeSet<String>) -> String {
    let mut name = wanted.to_owned();
    let mut number = 2_u32;
    while taken.contains(&name) {
        name = format!("{wanted} {number}");
        // A saved plan takes far more than one byte, so the set cannot hold 4 billion names.
        number = number.saturating_add(1);
    }
    name
}

/// Copies a plan and returns the copy's id.
pub(crate) fn duplicate(id: i64, cx: &mut Shared) -> Option<i64> {
    let now = (cx.clock)();
    match cx.store.duplicate_plan(id, now) {
        Ok(copy) => {
            // The copy has the same sides, so it says of the same ones that the player chose them.
            // The same goes for the jobs its quantities already take into account.
            let kept = state::switched(&cx.store, id)
                .and_then(|parts| state::save_switched(&mut cx.store, copy, &parts))
                .and_then(|()| crate::claims::counted_jobs(&cx.store, id))
                .and_then(|jobs| crate::claims::save_counted_jobs(&mut cx.store, copy, &jobs));
            if let Err(error) = kept {
                report(cx, format!("Could not save the plan: {error}"));
            }
            Some(copy)
        }
        Err(error) => {
            report(cx, format!("Could not copy the plan: {error}"));
            None
        }
    }
}

pub(crate) fn rename(id: i64, name: &str, cx: &mut Shared) {
    if let Err(error) = cx.store.rename_plan(id, name) {
        report(cx, format!("Could not rename the plan: {error}"));
    }
}

pub(crate) fn delete(id: i64, cx: &mut Shared) {
    // The plan goes last: ids are used again, so a new plan must not find what an old one left.
    let deleted = crate::claims::forget_counted_jobs(&mut cx.store, id)
        .and_then(|()| state::save_switched(&mut cx.store, id, &BTreeSet::new()))
        .and_then(|()| cx.store.delete_plan(id));
    // A deleted plan holds nothing any more, so the plans after it can take its stock.
    cx.claims.mark_stale();
    if let Err(error) = deleted {
        report(cx, format!("Could not delete the plan: {error}"));
    }
}

pub(crate) fn order(ids: &[i64], cx: &mut Shared) {
    match cx.store.set_plan_order(ids) {
        Ok(()) => cx.claims.mark_stale(),
        Err(error) => report(cx, format!("Could not save the plan order: {error}")),
    }
}

pub(crate) fn stage(id: i64, stage: Option<PlanStage>, cx: &mut Shared) {
    if let Err(error) = cx.store.set_plan_stage_override(id, stage) {
        report(cx, format!("Could not set the plan stage: {error}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_name_that_is_taken_gets_a_number() {
        let taken = BTreeSet::from(["Rifter × 10".to_owned(), "Rifter × 10 2".to_owned()]);
        assert_eq!(free_name("Rifter × 10", &taken), "Rifter × 10 3");
        assert_eq!(free_name("Muninn × 9", &taken), "Muninn × 9");
    }
}
