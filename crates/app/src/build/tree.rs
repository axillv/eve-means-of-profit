//! The plan as a tree: every step and every bought type once, under the consumer nearest the
//! products. A built type's children are its materials in recipe order.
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

use mop_core::industry::{Activity, Recipe, RecipeBook, TypeId};
use mop_core::make_or_buy::{Choice, Decision, Reason};
use mop_core::money::Money;
use mop_core::plan::{BuyLine, Plan, PlanProduct, Step};

use super::data::Why;

/// One type of the chain, with its step or its bought line.
pub(crate) struct Line<'a> {
    pub(crate) type_id: TypeId,
    pub(crate) depth: u32,
    pub(crate) step: Option<&'a Step>,
    pub(crate) buy: Option<&'a BuyLine>,
    pub(crate) recipe: Option<&'a Recipe>,
}

/// The chain as a tree, in the order the rows show: each product at depth 0 in the page's order,
/// then its children in recipe order. A type is drawn once: a product is never drawn as a child,
/// and any other type already drawn is skipped.
pub(crate) fn tree<'a>(
    plan: &'a Plan,
    recipes: &'a RecipeBook,
    products: &[PlanProduct],
) -> Vec<Line<'a>> {
    let steps: BTreeMap<TypeId, &Step> =
        plan.steps.iter().map(|step| (step.type_id, step)).collect();
    let buys: BTreeMap<TypeId, &BuyLine> =
        plan.buy.iter().map(|line| (line.type_id, line)).collect();
    let owners = owners(&plan.steps, recipes);
    let children = children(&plan.steps, recipes, &owners);
    let product_ids: BTreeSet<TypeId> = products.iter().map(|product| product.type_id).collect();
    let mut lines = Vec::new();
    let mut drawn = BTreeSet::new();
    let context = Tree {
        steps,
        buys,
        children,
        recipes,
    };
    for product in products {
        walk(
            product.type_id,
            0,
            &context,
            &product_ids,
            &mut drawn,
            &mut lines,
        );
    }
    lines
}

struct Tree<'a> {
    steps: BTreeMap<TypeId, &'a Step>,
    buys: BTreeMap<TypeId, &'a BuyLine>,
    children: BTreeMap<TypeId, Vec<TypeId>>,
    recipes: &'a RecipeBook,
}

/// The consumer each material is shown under: the built type with the lowest (depth, type id).
/// A built type that makes nothing consumes none of its materials, so its rows are not its own:
/// a material another step makes is shown under that step.
fn owners(steps: &[Step], recipes: &RecipeBook) -> BTreeMap<TypeId, TypeId> {
    let mut best: BTreeMap<TypeId, (u32, TypeId)> = BTreeMap::new();
    for step in steps {
        if step.to_build == 0 {
            continue;
        }
        let Some(recipe) = recipes.get(step.type_id) else {
            continue;
        };
        let key = (step.depth, step.type_id);
        for (material, _) in &recipe.materials {
            best.entry(*material)
                .and_modify(|kept| {
                    if key < *kept {
                        *kept = key;
                    }
                })
                .or_insert(key);
        }
    }
    best.into_iter()
        .map(|(material, (_, consumer))| (material, consumer))
        .collect()
}

/// The materials each built type shows, in recipe order. A built type that makes nothing shows
/// none of its materials.
fn children(
    steps: &[Step],
    recipes: &RecipeBook,
    owners: &BTreeMap<TypeId, TypeId>,
) -> BTreeMap<TypeId, Vec<TypeId>> {
    let mut children: BTreeMap<TypeId, Vec<TypeId>> = BTreeMap::new();
    for step in steps {
        if step.to_build == 0 {
            continue;
        }
        let Some(recipe) = recipes.get(step.type_id) else {
            continue;
        };
        let shown = children.entry(step.type_id).or_default();
        for (material, _) in &recipe.materials {
            if owners.get(material) == Some(&step.type_id) && !shown.contains(material) {
                shown.push(*material);
            }
        }
    }
    children
}

fn walk<'a>(
    type_id: TypeId,
    depth: u32,
    tree: &Tree<'a>,
    products: &BTreeSet<TypeId>,
    drawn: &mut BTreeSet<TypeId>,
    out: &mut Vec<Line<'a>>,
) {
    if !drawn.insert(type_id) {
        return;
    }
    let recipes = tree.recipes;
    out.push(Line {
        type_id,
        depth,
        step: tree.steps.get(&type_id).copied(),
        buy: tree.buys.get(&type_id).copied(),
        recipe: recipes.get(type_id),
    });
    for child in tree.children.get(&type_id).into_iter().flatten() {
        if products.contains(child) {
            continue;
        }
        // Each level is a distinct product, far fewer than u32::MAX.
        walk(*child, depth.saturating_add(1), tree, products, drawn, out);
    }
}

/// The build set with the app's choice taken on every one of `rows`, or `None` when every row
/// with a `Build`/`Buy` decision already sits on that side. Rows without a decision, and `Unknown`
/// decisions, leave the set alone. A product has a decision but is always built, so `rows` must
/// leave the products out.
pub(crate) fn app_choices(
    build: &BTreeSet<TypeId>,
    decisions: &BTreeMap<TypeId, Decision>,
    rows: &BTreeSet<TypeId>,
) -> Option<BTreeSet<TypeId>> {
    let mut choices = build.clone();
    let mut differs = false;
    for type_id in rows {
        let Some(decision) = decisions.get(type_id) else {
            continue;
        };
        // Without a facility nothing was compared, so the choice stays as it is.
        if matches!(decision.reason, Reason::NoFacility(_)) {
            continue;
        }
        match decision.choice {
            Choice::Build if !build.contains(type_id) => {
                choices.insert(*type_id);
                differs = true;
            }
            Choice::Buy if build.contains(type_id) => {
                choices.remove(type_id);
                differs = true;
            }
            Choice::Build | Choice::Buy | Choice::Unknown => {}
        }
    }
    differs.then_some(choices)
}

/// Why a decision went the way it did, in one or two words.
pub(crate) fn reason(decision: &Decision) -> Why {
    let word = match (&decision.choice, &decision.reason) {
        (Choice::Unknown, _) => "No price",
        (_, Reason::Cheaper) => {
            let (paid, other) = match decision.choice {
                Choice::Build => (decision.build_total, decision.buy_total),
                Choice::Buy | Choice::Unknown => (decision.buy_total, decision.build_total),
            };
            return match paid
                .zip(other)
                .and_then(|(paid, other)| cheaper(paid, other))
            {
                Some(percent) => Why::Cheaper(percent),
                None => Why::Word("Cheaper".to_owned()),
            };
        }
        (_, Reason::Tie) => "Same price",
        (_, Reason::NoMarketPrice) => "Not on market",
        (_, Reason::NoFacility(Activity::Manufacturing)) => "No job cost",
        (_, Reason::NoFacility(Activity::Reaction)) => "No reactions",
        (_, Reason::MaterialsUnpriced(_)) => "Unpriced parts",
        (_, Reason::Loop) => "Needs itself",
    };
    Why::Word(word.to_owned())
}

/// How much more the other side than the decision's costs, when nobody chose it.
pub(crate) fn against(decision: &Decision) -> Why {
    let (paid, other) = match decision.choice {
        Choice::Build => (decision.buy_total, decision.build_total),
        Choice::Buy | Choice::Unknown => (decision.build_total, decision.buy_total),
    };
    match paid.zip(other) {
        // There is no percentage over a cost of zero or below, which spare units can give.
        Some((paid, other)) => {
            dearer(paid, other).map_or_else(|| Why::Word("Dearer".to_owned()), Why::Dearer)
        }
        // One of the two has no price, so there is nothing to compare.
        None => Why::Word("No price".to_owned()),
    }
}

/// How many whole percent `paid` is over `other`, rounded down.
fn dearer(paid: Money, other: Money) -> Option<u64> {
    let (paid, other) = (
        i128::from(paid.ten_thousandths()),
        i128::from(other.ten_thousandths()),
    );
    if other <= 0 || paid < other {
        return None;
    }
    let extra = paid.checked_sub(other)?.checked_mul(100)?;
    u64::try_from(extra.checked_div(other)?).ok()
}

/// How many whole percent `paid` is under `other`, rounded down.
fn cheaper(paid: Money, other: Money) -> Option<u64> {
    let (paid, other) = (
        i128::from(paid.ten_thousandths()),
        i128::from(other.ten_thousandths()),
    );
    if other <= 0 || paid > other {
        return None;
    }
    let saved = other.checked_sub(paid)?.checked_mul(100)?;
    u64::try_from(saved.checked_div(other)?).ok()
}

#[cfg(test)]
mod tests {
    use mop_core::industry::JobSplit;

    use super::*;

    const HOBGOBLIN_I: TypeId = 2454;
    const TRITANIUM: TypeId = 34;
    const HOBGOBLIN_II: TypeId = 2456;
    const RIFTER: TypeId = 587;
    const ROBOTICS: TypeId = 11_481;

    fn recipe(activity: Activity, output: u64, max: u64, materials: &[(TypeId, u64)]) -> Recipe {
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
            HOBGOBLIN_II,
            recipe(Activity::Manufacturing, 1, 10, &[(ROBOTICS, 1)]),
        );
        book.insert(
            ROBOTICS,
            recipe(
                Activity::Manufacturing,
                100,
                200,
                &[(34, 556), (35, 444), (36, 222), (37, 82), (38, 36)],
            ),
        );
        book.insert(
            RIFTER,
            recipe(
                Activity::Manufacturing,
                1,
                30,
                &[(34, 32_000), (35, 6_000), (36, 2_500), (37, 500)],
            ),
        );
        book
    }

    fn step(
        type_id: TypeId,
        depth: u32,
        needed: u64,
        from_stock: u64,
        to_build: u64,
        runs: u64,
        spare: u64,
    ) -> Step {
        Step {
            type_id,
            activity: Activity::Manufacturing,
            depth,
            needed,
            from_stock,
            to_build,
            runs,
            jobs: JobSplit {
                full_jobs: 0,
                runs_per_full_job: runs,
                last_job_runs: runs,
            },
            spare,
        }
    }

    fn buy(type_id: TypeId, depth: u32, needed: u64, from_stock: u64, to_buy: u64) -> BuyLine {
        BuyLine {
            type_id,
            depth,
            needed,
            from_stock,
            to_buy,
        }
    }

    /// The acceptance's plan, holding R.A.M.- Robotics and a Rifter with 1,000 Tritanium in stock.
    fn products_plan() -> Plan {
        Plan {
            steps: vec![
                step(RIFTER, 0, 2, 0, 2, 2, 0),
                step(ROBOTICS, 0, 150, 0, 150, 2, 50),
            ],
            buy: vec![
                buy(34, 1, 58_601, 1_000, 57_601),
                buy(35, 1, 11_600, 0, 11_600),
                buy(36, 1, 4_900, 0, 4_900),
                buy(37, 1, 1_048, 0, 1_048),
                buy(38, 1, 65, 0, 65),
            ],
            unused_stock: Vec::new(),
        }
    }

    fn products() -> [PlanProduct; 2] {
        [
            PlanProduct {
                type_id: ROBOTICS,
                quantity: 150,
            },
            PlanProduct {
                type_id: RIFTER,
                quantity: 2,
            },
        ]
    }

    #[test]
    fn products_are_roots_and_shared_materials_show_once() {
        let plan = products_plan();
        let book = game_book();
        let lines = tree(&plan, &book, &products());
        let types: Vec<TypeId> = lines.iter().map(|line| line.type_id).collect();
        // The shared materials sit under the lowest (depth, type id) consumer, the Rifter.
        assert_eq!(types, [ROBOTICS, 38, RIFTER, 34, 35, 36, 37]);

        assert_eq!(lines[0].depth, 0);
        assert!(lines[0].step.is_some());
        assert_eq!(lines[1].depth, 1);
        assert_eq!(lines[2].depth, 0);
        assert!(lines[2].step.is_some());
        assert!(lines[3..].iter().all(|line| line.depth == 1));

        assert_eq!(types.iter().filter(|&&type_id| type_id == 34).count(), 1);
        let tritanium = lines
            .iter()
            .find(|line| line.type_id == 34)
            .expect("the Tritanium line");
        let buy = tritanium.buy.expect("a bought line");
        assert_eq!(
            (buy.needed, buy.from_stock, buy.to_buy),
            (58_601, 1_000, 57_601)
        );
        for type_id in [35, 36, 37, 38] {
            assert_eq!(
                lines.iter().filter(|line| line.type_id == type_id).count(),
                1
            );
        }
    }

    #[test]
    fn a_product_is_never_drawn_as_a_child() {
        let plan = Plan {
            steps: vec![
                step(HOBGOBLIN_II, 0, 10, 0, 10, 10, 0),
                step(ROBOTICS, 0, 150, 0, 150, 2, 50),
            ],
            buy: Vec::new(),
            unused_stock: Vec::new(),
        };
        let products = [
            PlanProduct {
                type_id: HOBGOBLIN_II,
                quantity: 10,
            },
            PlanProduct {
                type_id: ROBOTICS,
                quantity: 150,
            },
        ];
        let book = game_book();
        let lines = tree(&plan, &book, &products);
        let types: Vec<TypeId> = lines.iter().map(|line| line.type_id).collect();
        assert_eq!(types, [HOBGOBLIN_II, ROBOTICS, 34, 35, 36, 37, 38]);
        assert_eq!(lines[1].depth, 0);
        assert_eq!(
            types.iter().filter(|&&type_id| type_id == ROBOTICS).count(),
            1
        );
    }

    #[test]
    fn a_one_product_plan_keeps_its_rows() {
        let mut plan = products_plan();
        plan.steps.remove(0);
        let book = game_book();
        let lines = tree(
            &plan,
            &book,
            &[PlanProduct {
                type_id: ROBOTICS,
                quantity: 150,
            }],
        );
        let types: Vec<TypeId> = lines.iter().map(|line| line.type_id).collect();
        assert_eq!(types, [ROBOTICS, 34, 35, 36, 37, 38]);
        assert_eq!(lines[0].depth, 0);
        assert!(lines[1..].iter().all(|line| line.depth == 1));
    }

    #[test]
    fn app_choices_applies_every_drawn_decision_to_the_build_set() {
        let build: BTreeSet<TypeId> = [RIFTER, TRITANIUM].into_iter().collect();
        let unknown = Decision {
            choice: Choice::Unknown,
            quantity: 1,
            buy_total: None,
            build_total: None,
            job_total: None,
            spare: 0,
            spare_value: None,
            reason: Reason::NoMarketPrice,
            job_cost_incomplete: Vec::new(),
        };
        let decisions = BTreeMap::from([
            (HOBGOBLIN_I, build_decision()),
            (RIFTER, buy_decision()),
            (ROBOTICS, unknown),
        ]);
        let rows: BTreeSet<TypeId> = [HOBGOBLIN_I, RIFTER, ROBOTICS, 36].into_iter().collect();
        assert_eq!(
            app_choices(&build, &decisions, &rows),
            Some([HOBGOBLIN_I, TRITANIUM].into_iter().collect())
        );

        // Every drawn row sits on its decision's side.
        let build: BTreeSet<TypeId> = [HOBGOBLIN_I, TRITANIUM].into_iter().collect();
        let decisions = BTreeMap::from([(HOBGOBLIN_I, build_decision()), (RIFTER, buy_decision())]);
        let rows: BTreeSet<TypeId> = [HOBGOBLIN_I, RIFTER].into_iter().collect();
        assert_eq!(app_choices(&build, &decisions, &rows), None);

        // No drawn row has a decision.
        assert_eq!(app_choices(&build, &BTreeMap::new(), &rows), None);
    }

    /// 42,707 to build against 275,000 to buy.
    fn build_decision() -> Decision {
        Decision {
            choice: Choice::Build,
            quantity: 1,
            buy_total: Some(Money::from_ten_thousandths(2_750_000_000)),
            build_total: Some(Money::from_ten_thousandths(427_070_000)),
            job_total: None,
            spare: 0,
            spare_value: None,
            reason: Reason::Cheaper,
            job_cost_incomplete: Vec::new(),
        }
    }

    /// 1,000 to buy against 2,000 to build.
    fn buy_decision() -> Decision {
        Decision {
            choice: Choice::Buy,
            quantity: 1,
            buy_total: Some(Money::from_ten_thousandths(10_000_000)),
            build_total: Some(Money::from_ten_thousandths(20_000_000)),
            job_total: None,
            spare: 0,
            spare_value: None,
            reason: Reason::Cheaper,
            job_cost_incomplete: Vec::new(),
        }
    }

    #[test]
    fn a_cheaper_side_says_by_how_many_whole_percent() {
        assert_eq!(reason(&build_decision()), Why::Cheaper(84));
        assert_eq!(reason(&buy_decision()), Why::Cheaper(50));
        let isk = Money::from_ten_thousandths;
        assert_eq!(cheaper(isk(9_999), isk(10_000)), Some(0));
        assert_eq!(cheaper(isk(0), isk(10_000)), Some(100));
        assert_eq!(cheaper(isk(10_001), isk(10_000)), None);
        assert_eq!(cheaper(isk(0), isk(0)), None);
        assert_eq!(cheaper(isk(1), isk(i64::MAX)), Some(99));
    }

    #[test]
    fn every_other_reason_is_one_or_two_words() {
        let because = |choice, reason: Reason| {
            super::reason(&Decision {
                choice,
                reason,
                ..buy_decision()
            })
        };
        let word = |text: &str| Why::Word(text.to_owned());
        assert_eq!(because(Choice::Buy, Reason::Tie), word("Same price"));
        assert_eq!(
            because(Choice::Build, Reason::NoMarketPrice),
            word("Not on market")
        );
        assert_eq!(
            because(Choice::Buy, Reason::NoFacility(Activity::Reaction)),
            word("No reactions")
        );
        assert_eq!(
            because(Choice::Buy, Reason::MaterialsUnpriced(vec![34])),
            word("Unpriced parts")
        );
        assert_eq!(because(Choice::Buy, Reason::Loop), word("Needs itself"));
        assert_eq!(
            because(Choice::Unknown, Reason::NoMarketPrice),
            word("No price")
        );
    }

    #[test]
    fn a_part_without_a_facility_keeps_its_side() {
        let decision = Decision {
            reason: Reason::NoFacility(Activity::Manufacturing),
            ..buy_decision()
        };
        let decisions = BTreeMap::from([(RIFTER, decision)]);
        let rows = BTreeSet::from([RIFTER]);
        assert_eq!(app_choices(&rows, &decisions, &rows), None);
    }

    #[test]
    fn the_dearer_side_says_by_how_many_whole_percent() {
        // 275,000 paid against 42,707, and 2,000 against 1,000.
        assert_eq!(against(&build_decision()), Why::Dearer(543));
        assert_eq!(against(&buy_decision()), Why::Dearer(100));
        let isk = Money::from_ten_thousandths;
        assert_eq!(dearer(isk(10_001), isk(10_000)), Some(0));
        assert_eq!(dearer(isk(9_999), isk(10_000)), None);
        assert_eq!(dearer(isk(5), isk(0)), None);
        let unpriced = Decision {
            buy_total: None,
            reason: Reason::NoMarketPrice,
            ..build_decision()
        };
        assert_eq!(against(&unpriced), Why::Word("No price".to_owned()));
        // Spare units can take a build cost below zero.
        let below_zero = Decision {
            build_total: Some(Money::from_ten_thousandths(-10_000)),
            ..build_decision()
        };
        assert_eq!(against(&below_zero), Why::Word("Dearer".to_owned()));
    }
}
