//! The plan as a tree: the products, and under each built part all of its own materials in recipe
//! order, each with the units that part takes. A type shared by several parts shows under every one,
//! and the shares add up to the plan's need.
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
use std::hash::{DefaultHasher, Hash, Hasher};

use mop_core::industry::{Activity, Recipe, RecipeBook, TypeId};
use mop_core::make_or_buy::{Choice, Decision, Reason};
use mop_core::money::Money;
use mop_core::plan::{BuyLine, Plan, PlanProduct, Step};

use super::data::Why;

/// The units of each material every built type takes, in recipe order.
pub(crate) type Uses = BTreeMap<TypeId, Vec<(TypeId, u64)>>;

/// One place of the tree: a type, with its step or its bought line.
pub(crate) struct Line<'a> {
    pub(crate) type_id: TypeId,
    /// Names this place: the same while the parts above it stay the same.
    pub(crate) key: u64,
    /// The units this place takes of the type's need.
    pub(crate) share: u64,
    pub(crate) depth: u32,
    pub(crate) step: Option<&'a Step>,
    pub(crate) buy: Option<&'a BuyLine>,
    pub(crate) recipe: Option<&'a Recipe>,
}

/// The chain as a tree, in the order the rows show: each product at depth 0 in the page's order with
/// its whole need, then under each built part its materials with what that part takes. A product is
/// drawn with its own materials only at depth 0.
pub(crate) fn tree<'a>(
    plan: &'a Plan,
    uses: &Uses,
    recipes: &'a RecipeBook,
    products: &[PlanProduct],
) -> Vec<Line<'a>> {
    let steps: BTreeMap<TypeId, &Step> =
        plan.steps.iter().map(|step| (step.type_id, step)).collect();
    let buys: BTreeMap<TypeId, &BuyLine> =
        plan.buy.iter().map(|line| (line.type_id, line)).collect();
    let mut tree = Tree {
        steps,
        buys,
        uses,
        recipes,
        products: products.iter().map(|product| product.type_id).collect(),
        taken: BTreeMap::new(),
        lines: Vec::new(),
    };
    let mut drawn = BTreeSet::new();
    for product in products {
        if drawn.insert(product.type_id) {
            let need = tree.need(product.type_id);
            tree.walk(product.type_id, 0, u64::from(product.type_id), need);
        }
    }
    tree.lines
}

struct Tree<'a, 'u> {
    steps: BTreeMap<TypeId, &'a Step>,
    buys: BTreeMap<TypeId, &'a BuyLine>,
    uses: &'u Uses,
    recipes: &'a RecipeBook,
    products: BTreeSet<TypeId>,
    /// The units of each built type's need that its places drawn so far stand for.
    taken: BTreeMap<TypeId, u64>,
    lines: Vec<Line<'a>>,
}

impl Tree<'_, '_> {
    fn need(&self, type_id: TypeId) -> u64 {
        match (self.steps.get(&type_id), self.buys.get(&type_id)) {
            (Some(step), _) => step.needed,
            (None, Some(line)) => line.needed,
            (None, None) => 0,
        }
    }

    /// Draws one place and, under a built part, what this place of it takes. A plan has no loops, so
    /// this ends.
    fn walk(&mut self, type_id: TypeId, depth: u32, key: u64, share: u64) {
        let step = self.steps.get(&type_id).copied();
        self.lines.push(Line {
            type_id,
            key,
            share,
            depth,
            step,
            buy: self.buys.get(&type_id).copied(),
            recipe: self.recipes.get(type_id),
        });
        if depth > 0 && self.products.contains(&type_id) {
            return;
        }
        let Some(step) = step.filter(|step| step.to_build > 0) else {
            return;
        };
        let uses = self.uses;
        let Some(materials) = uses.get(&type_id) else {
            return;
        };
        let before = self.taken.get(&type_id).copied().unwrap_or(0);
        // The places of a type take its need between them, so this cannot pass the need.
        let after = before.saturating_add(share);
        self.taken.insert(type_id, after);
        for &(material, units) in materials {
            let part = portion(units, after, step.needed).saturating_sub(portion(
                units,
                before,
                step.needed,
            ));
            // Each level is a distinct type, far fewer than u32::MAX.
            self.walk(
                material,
                depth.saturating_add(1),
                child(key, material),
                part,
            );
        }
    }
}

/// `units × taken / need`, rounded down: what the first `taken` units of `need` take of `units`.
/// Differences of it over consecutive places add up to `units` exactly. `taken` is at most `need`,
/// so the result is at most `units` and fits; a need of zero has nothing to share.
fn portion(units: u64, taken: u64, need: u64) -> u64 {
    u128::from(units)
        .checked_mul(u128::from(taken.min(need)))
        .and_then(|product| product.checked_div(u128::from(need)))
        .and_then(|portion| u64::try_from(portion).ok())
        .unwrap_or(0)
}

/// The key of the place of `type_id` under the place `parent`.
fn child(parent: u64, type_id: TypeId) -> u64 {
    let mut hasher = DefaultHasher::new();
    (parent, type_id).hash(&mut hasher);
    hasher.finish()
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
    fn every_part_lists_its_own_materials_with_what_it_takes() {
        let plan = products_plan();
        let book = game_book();
        let uses = Uses::from([
            (
                ROBOTICS,
                vec![(34, 1_001), (35, 800), (36, 400), (37, 148), (38, 65)],
            ),
            (
                RIFTER,
                vec![(34, 57_600), (35, 10_800), (36, 4_500), (37, 900)],
            ),
        ]);
        let lines = tree(&plan, &uses, &book, &products());
        let places: Vec<(TypeId, u32, u64)> = lines
            .iter()
            .map(|line| (line.type_id, line.depth, line.share))
            .collect();
        assert_eq!(
            places,
            [
                (ROBOTICS, 0, 150),
                (34, 1, 1_001),
                (35, 1, 800),
                (36, 1, 400),
                (37, 1, 148),
                (38, 1, 65),
                (RIFTER, 0, 2),
                (34, 1, 57_600),
                (35, 1, 10_800),
                (36, 1, 4_500),
                (37, 1, 900),
            ]
        );
        for (type_id, need) in [(34, 58_601), (35, 11_600), (36, 4_900), (37, 1_048)] {
            let shares: u64 = lines
                .iter()
                .filter(|line| line.type_id == type_id)
                .map(|line| line.share)
                .sum();
            assert_eq!(shares, need, "type {type_id}");
        }
        // The step and the bought line stay the type's own, with the whole plan's numbers.
        assert!(lines[0].step.is_some() && lines[6].step.is_some());
        let tritanium = lines[1].buy.expect("a bought line");
        assert_eq!(
            (tritanium.needed, tritanium.from_stock, tritanium.to_buy),
            (58_601, 1_000, 57_601)
        );
        assert_eq!(lines.iter().filter(|line| line.type_id == 38).count(), 1);
        let keys: BTreeSet<u64> = lines.iter().map(|line| line.key).collect();
        assert_eq!(keys.len(), lines.len(), "every place has its own key");
    }

    /// Two parts take 5 and 4 of a shared built part, whose materials do not divide by 9.
    #[test]
    fn a_shared_built_part_splits_its_materials_to_the_exact_unit() {
        const ENGINE: TypeId = 21_009;
        const CLUSTER: TypeId = 21_013;
        const FIBER: TypeId = 57_453;
        const POLYMER: TypeId = 16_671;
        const SOLVENT: TypeId = 57_459;
        const GOO: TypeId = 16_633;
        let plan = Plan {
            steps: vec![
                step(ENGINE, 0, 5, 0, 5, 5, 0),
                step(CLUSTER, 0, 4, 0, 4, 4, 0),
                step(FIBER, 1, 900, 0, 900, 5, 100),
                step(POLYMER, 2, 1_000, 0, 1_000, 5, 0),
            ],
            buy: vec![buy(SOLVENT, 2, 5, 0, 5), buy(GOO, 3, 7, 0, 7)],
            unused_stock: Vec::new(),
        };
        let uses = Uses::from([
            (ENGINE, vec![(FIBER, 500)]),
            (CLUSTER, vec![(FIBER, 400)]),
            (FIBER, vec![(POLYMER, 1_000), (SOLVENT, 5)]),
            (POLYMER, vec![(GOO, 7)]),
        ]);
        let products = [
            PlanProduct {
                type_id: ENGINE,
                quantity: 5,
            },
            PlanProduct {
                type_id: CLUSTER,
                quantity: 4,
            },
        ];
        let book = game_book();
        let lines = tree(&plan, &uses, &book, &products);
        let shares = |type_id| -> Vec<u64> {
            lines
                .iter()
                .filter(|line| line.type_id == type_id)
                .map(|line| line.share)
                .collect()
        };
        assert_eq!(shares(FIBER), [500, 400]);
        assert_eq!(shares(POLYMER), [555, 445]);
        assert_eq!(shares(SOLVENT), [2, 3]);
        // The polymer's own two places split its 7 units the same way.
        assert_eq!(shares(GOO), [3, 4]);
        assert_eq!(portion(u64::MAX, u64::MAX, u64::MAX), u64::MAX);
        assert_eq!(portion(5, 0, 0), 0);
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
        let uses = Uses::from([
            (HOBGOBLIN_II, vec![(ROBOTICS, 10)]),
            (ROBOTICS, vec![(34, 1_001), (35, 800)]),
        ]);
        let lines = tree(&plan, &uses, &book, &products);
        let places: Vec<(TypeId, u32)> = lines
            .iter()
            .map(|line| (line.type_id, line.depth))
            .collect();
        // Under the Hobgoblin the product Robotics shows without its materials.
        assert_eq!(
            places,
            [
                (HOBGOBLIN_II, 0),
                (ROBOTICS, 1),
                (ROBOTICS, 0),
                (34, 1),
                (35, 1),
            ]
        );
    }

    #[test]
    fn a_one_product_plan_keeps_its_rows() {
        let mut plan = products_plan();
        plan.steps.remove(0);
        let book = game_book();
        let uses = Uses::from([(
            ROBOTICS,
            vec![(34, 1_001), (35, 800), (36, 400), (37, 148), (38, 65)],
        )]);
        let lines = tree(
            &plan,
            &uses,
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
