//! The stage of each plan: how far the game shows it has come. A stage once reached is never lowered.

use std::collections::BTreeMap;

use mop_core::industry::{RecipeBook, TypeId};
use mop_core::paste::parse_stock;
use mop_core::plan::PlanProduct;
use mop_core::reserve;
use mop_core::stock::resolve;
use mop_esi::character_data::Order;
use mop_store::plans::PlanStage;
use mop_store::{PlanStock, PlanSummary};

use super::state::report;
use crate::Shared;

/// The signs the stage's automatic advancement reads.
#[expect(
    clippy::struct_excessive_bools,
    reason = "each game signal is a separate yes/no fact the stage formula reads"
)]
#[derive(Debug, Clone, Copy)]
struct StageFacts {
    all_owned: bool,
    material_in: bool,
    assigned: bool,
    selling: bool,
    reached_done: bool,
}

/// The furthest stage the game data shows. A stage once reached is never lowered here.
fn automatic_stage(facts: &StageFacts) -> PlanStage {
    if facts.selling && facts.reached_done {
        PlanStage::Sold
    } else if facts.all_owned {
        PlanStage::Done
    } else if facts.assigned {
        PlanStage::Building
    } else if facts.material_in {
        PlanStage::Buying
    } else {
        PlanStage::Planned
    }
}

/// Whether the counted stock holds every product that has a type id, each at its quantity. A
/// product without a type id asks for nothing, and a plan that holds nothing else to look for
/// owns nothing.
fn all_owned(products: &[PlanProduct], counted: &BTreeMap<TypeId, u64>) -> bool {
    let mut owned = false;
    for product in products.iter().filter(|product| product.type_id > 0) {
        if counted.get(&product.type_id).copied().unwrap_or(0) < product.quantity {
            return false;
        }
        owned = true;
    }
    owned
}

/// Whether `orders` holds a live sell order for any of the plan's products: a player's sell order
/// that still has units left and has not expired.
fn sells_any(products: &[PlanProduct], orders: &[Order], now: i64) -> bool {
    orders.iter().any(|order| {
        !order.is_buy
            && !order.is_corporation
            && order.volume_remain > 0
            && order.expires > now
            && products
                .iter()
                .any(|product| product.type_id == order.type_id)
    })
}

/// Raises the automatic stage of every plan from the server's stock, jobs and orders.
pub(crate) fn advance(plans: &mut [PlanSummary], recipes: &RecipeBook, cx: &mut Shared) {
    let now = (cx.clock)();
    let assets = resolve(&cx.session.stock_characters()).assets;
    let login: Vec<u64> = cx
        .session
        .characters()
        .iter()
        .map(|character| character.id)
        .collect();
    let mut advanced: Vec<(i64, PlanStage)> = Vec::new();
    for summary in plans.iter_mut() {
        let Some(read) = cx
            .claims
            .plan_reads()
            .iter()
            .find(|read| read.record.id == summary.id)
        else {
            continue;
        };
        let record = &read.record;
        let products = &read.products;
        let counted: BTreeMap<TypeId, u64> = match &read.stock {
            PlanStock::Characters(scope) => {
                reserve::available(scope, &assets, &cx.claims.claims, Some(summary.id))
                    .unwrap_or_default()
            }
            PlanStock::Pasted => match cx.sde.as_ref() {
                Some(sde) => {
                    parse_stock(&record.pasted_stock, &|name| {
                        sde.find_exact(name).ok().flatten()
                    })
                    .stock
                }
                None => BTreeMap::new(),
            },
        };
        // Done needs every product owned; any product's recipe or the plan's build inputs count
        // as materials when they have units.
        let all_owned = all_owned(products, &counted);
        let mut inputs = record.build.clone();
        for product in products {
            if let Some(recipe) = recipes.get(product.type_id) {
                inputs.extend(recipe.materials.iter().map(|(type_id, _)| *type_id));
            }
        }
        let material_in = inputs
            .iter()
            .any(|type_id| counted.get(type_id).is_some_and(|units| *units > 0));
        let assigned = cx
            .claims
            .running
            .iter()
            .any(|job| cx.claims.assignments.get(&job.job_id) == Some(&summary.id));
        let selling = login.iter().any(|&id| {
            cx.session
                .character_data(id)
                .and_then(|data| data.orders.as_ref())
                .is_some_and(|orders| sells_any(products, &orders.data, now))
        });
        let auto = automatic_stage(&StageFacts {
            all_owned,
            material_in,
            assigned,
            selling,
            reached_done: summary.stage >= PlanStage::Done,
        });
        if auto > summary.stage {
            advanced.push((summary.id, auto));
        }
    }
    for (id, auto) in advanced {
        match cx.store.advance_plan_stage(id, auto) {
            Ok(()) => {
                if let Some(summary) = plans.iter_mut().find(|summary| summary.id == id) {
                    summary.stage = auto;
                }
            }
            Err(error) => report(cx, format!("Could not save the plan stage: {error}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mop_core::money::Money;

    /// A plan with nothing seen yet, so each test turns on only the signals it needs.
    fn facts(all_owned: bool) -> StageFacts {
        StageFacts {
            all_owned,
            material_in: false,
            assigned: false,
            selling: false,
            reached_done: false,
        }
    }

    /// One product of a plan, as the store reads it.
    fn product(type_id: TypeId, quantity: u64) -> PlanProduct {
        PlanProduct { type_id, quantity }
    }

    /// A player's sell order for `type_id` that expires at `expires`.
    fn order(type_id: TypeId, expires: i64) -> Order {
        Order {
            order_id: 1,
            type_id,
            location_id: 60_003_760,
            region_id: 10_000_002,
            is_buy: false,
            price: Money::ZERO,
            volume_remain: 1,
            volume_total: 1,
            issued: 900_000,
            expires,
            range: "station".to_owned(),
            escrow: None,
            min_volume: None,
            is_corporation: false,
        }
    }

    #[test]
    fn automatic_stage_follows_the_game_data() {
        assert_eq!(automatic_stage(&facts(false)), PlanStage::Planned);
        assert_eq!(
            automatic_stage(&StageFacts {
                material_in: true,
                ..facts(false)
            }),
            PlanStage::Buying
        );
        assert_eq!(
            automatic_stage(&StageFacts {
                material_in: true,
                assigned: true,
                ..facts(false)
            }),
            PlanStage::Building
        );
        assert_eq!(automatic_stage(&facts(true)), PlanStage::Done);
        assert_eq!(
            automatic_stage(&StageFacts {
                material_in: true,
                assigned: true,
                ..facts(true)
            }),
            PlanStage::Done
        );
        assert_eq!(
            automatic_stage(&StageFacts {
                selling: true,
                reached_done: true,
                ..facts(false)
            }),
            PlanStage::Sold
        );
        assert_eq!(
            automatic_stage(&StageFacts {
                selling: true,
                ..facts(true)
            }),
            PlanStage::Done
        );
    }

    #[test]
    fn every_product_must_be_owned_for_done() {
        let products = [product(2456, 10), product(587, 2)];
        let one_short = BTreeMap::from([(2456, 10), (587, 1)]);
        let complete = BTreeMap::from([(2456, 10), (587, 2)]);
        let later_only = BTreeMap::from([(587, 2)]);
        assert!(!all_owned(&products, &one_short));
        assert!(all_owned(&products, &complete));
        assert!(!all_owned(&products, &later_only));
        // A product nothing was found for asks for no units; a plan that holds nothing else to
        // look for owns nothing, as it did before it could hold several products.
        assert!(!all_owned(&[product(0, 10)], &BTreeMap::new()));
        assert!(all_owned(
            &[product(0, 10), product(2456, 1)],
            &BTreeMap::from([(2456, 1)])
        ));
    }

    #[test]
    fn an_order_for_any_product_makes_selling_true() {
        let products = [product(2456, 10), product(587, 2)];
        let now = 1_000_000;
        assert!(sells_any(&products, &[order(587, now + 60)], now));
        assert!(sells_any(&products, &[order(2456, now + 60)], now));
        assert!(!sells_any(&products, &[order(2454, now + 60)], now));
        assert!(!sells_any(&products, &[order(587, now - 60)], now));
        let mut bought = order(587, now + 60);
        bought.is_buy = true;
        assert!(!sells_any(&products, &[bought], now));
    }

    #[test]
    fn every_stage_is_reached_in_order() {
        let stages = [
            PlanStage::Planned,
            PlanStage::Buying,
            PlanStage::Building,
            PlanStage::Done,
            PlanStage::Sold,
        ];
        assert!(stages.windows(2).all(|pair| pair[0] < pair[1]));
    }
}
