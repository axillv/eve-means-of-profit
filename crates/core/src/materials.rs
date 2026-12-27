//! Materials needed to build several rows of products, served one row at a time from shared stock.
//!
//! Integers only, checked arithmetic everywhere. Pure: no I/O, no globals.

#![deny(
    clippy::arithmetic_side_effects,
    clippy::float_arithmetic,
    clippy::as_conversions,
    clippy::integer_division
)]

use std::collections::{BTreeMap, BTreeSet};

use crate::industry::{Modifier, RecipeBook, TypeId};
use crate::plan::{PlanError, PlanProduct, PlanProducts, plan_products};

/// What one row is short: `units` of `type_id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuildRow {
    pub type_id: TypeId,
    pub units: u64,
}

/// One material a row needs: how much it needs, what is left in stock for it and what it is short.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Material {
    pub type_id: TypeId,
    pub needed: u64,
    pub have: u64,
    pub short: u64,
}

/// Works out one plan per row in the given order. Stock used by a row is taken off before the
/// next row, so the first row is served first. Parts in `build` are built and left out; what they
/// are made of stays in. A row of zero units lists the materials of one unit with nothing needed
/// or short and takes no stock.
pub fn materials(
    rows: &[BuildRow],
    build: &BTreeSet<TypeId>,
    modifiers: &BTreeMap<TypeId, Modifier>,
    mut stock: BTreeMap<TypeId, u64>,
    recipes: &RecipeBook,
) -> Result<Vec<Vec<Material>>, PlanError> {
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let zero = row.units == 0;
        // A plan needs at least one unit, so zero units are worked out as one and then cleared.
        let quantity = if zero { 1 } else { row.units };
        let input = PlanProducts {
            products: vec![PlanProduct {
                type_id: row.type_id,
                quantity,
            }],
            build: build.clone(),
            modifiers: modifiers.clone(),
            stock: stock.clone(),
            made: BTreeMap::new(),
        };
        let plan = plan_products(&input, recipes)?;
        let list = plan
            .buy
            .iter()
            .map(|line| Material {
                type_id: line.type_id,
                needed: if zero { 0 } else { line.needed },
                have: stock.get(&line.type_id).copied().unwrap_or(0),
                short: if zero { 0 } else { line.to_buy },
            })
            .collect();
        out.push(list);
        if zero {
            continue;
        }
        let mut used: BTreeMap<TypeId, u64> = BTreeMap::new();
        for step in &plan.steps {
            add_used(&mut used, step.type_id, step.from_stock)?;
        }
        for line in &plan.buy {
            add_used(&mut used, line.type_id, line.from_stock)?;
        }
        for (type_id, units) in used {
            if units == 0 {
                continue;
            }
            let left = stock.get_mut(&type_id).ok_or(PlanError::Overflow)?;
            *left = left.checked_sub(units).ok_or(PlanError::Overflow)?;
        }
    }
    Ok(out)
}

fn add_used(
    used: &mut BTreeMap<TypeId, u64>,
    type_id: TypeId,
    units: u64,
) -> Result<(), PlanError> {
    if units == 0 {
        return Ok(());
    }
    let total = used.entry(type_id).or_insert(0);
    *total = total.checked_add(units).ok_or(PlanError::Overflow)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::industry::{Activity, Recipe};

    fn recipe(activity: Activity, output: u64, materials: &[(TypeId, u64)]) -> Recipe {
        Recipe {
            activity,
            output_per_run: output,
            max_runs_per_job: 1_000,
            materials: materials.to_vec(),
            made_by_invention: false,
        }
    }

    fn book() -> RecipeBook {
        let mut book = RecipeBook::new();
        // Frame 1 = 2 Part 2 + 5 Mineral 3 per run; Part 2 = 4 Mineral 4 per run.
        book.insert(1, recipe(Activity::Manufacturing, 1, &[(2, 2), (3, 5)]));
        book.insert(2, recipe(Activity::Manufacturing, 1, &[(4, 4)]));
        book
    }

    fn modifiers() -> BTreeMap<TypeId, Modifier> {
        BTreeMap::from([
            (1, Modifier::one()),
            (2, Modifier::one()),
            (3, Modifier::one()),
        ])
    }

    fn row(type_id: TypeId, units: u64) -> BuildRow {
        BuildRow { type_id, units }
    }

    #[test]
    fn two_rows_share_a_material_and_stock_covers_the_first_and_part_of_the_second() {
        let mut book = RecipeBook::new();
        // Widget 10 = 5 Mineral 11 per run.
        book.insert(10, recipe(Activity::Manufacturing, 1, &[(11, 5)]));
        let modifiers = BTreeMap::from([(10, Modifier::one())]);
        let rows = [row(10, 2), row(10, 2)];
        let stock = BTreeMap::from([(11, 12)]);
        let got = materials(&rows, &BTreeSet::new(), &modifiers, stock, &book).expect("materials");
        assert_eq!(
            got[0],
            vec![Material {
                type_id: 11,
                needed: 10,
                have: 12,
                short: 0,
            }]
        );
        assert_eq!(
            got[1],
            vec![Material {
                type_id: 11,
                needed: 10,
                have: 2,
                short: 8,
            }]
        );
    }

    #[test]
    fn two_rows_share_a_material_and_only_part_of_the_first_is_covered() {
        let mut book = RecipeBook::new();
        book.insert(10, recipe(Activity::Manufacturing, 1, &[(11, 5)]));
        let modifiers = BTreeMap::from([(10, Modifier::one())]);
        let rows = [row(10, 2), row(10, 2)];
        let stock = BTreeMap::from([(11, 7)]);
        let got = materials(&rows, &BTreeSet::new(), &modifiers, stock, &book).expect("materials");
        assert_eq!(
            got[0],
            vec![Material {
                type_id: 11,
                needed: 10,
                have: 7,
                short: 3,
            }]
        );
        assert_eq!(
            got[1],
            vec![Material {
                type_id: 11,
                needed: 10,
                have: 0,
                short: 10,
            }]
        );
    }

    #[test]
    fn a_plan_takes_stock_off_before_the_next_row_even_across_materials() {
        let rows = [row(1, 1), row(1, 1)];
        let build = BTreeSet::from([2]);
        let stock = BTreeMap::from([(3, 7), (4, 10)]);
        let got = materials(&rows, &build, &modifiers(), stock, &book()).expect("materials");
        assert_eq!(
            got[0],
            vec![
                Material {
                    type_id: 3,
                    needed: 5,
                    have: 7,
                    short: 0,
                },
                Material {
                    type_id: 4,
                    needed: 8,
                    have: 10,
                    short: 0,
                },
            ]
        );
        assert_eq!(
            got[1],
            vec![
                Material {
                    type_id: 3,
                    needed: 5,
                    have: 2,
                    short: 3,
                },
                Material {
                    type_id: 4,
                    needed: 8,
                    have: 2,
                    short: 6,
                },
            ]
        );
    }

    #[test]
    fn a_built_part_is_left_out_and_its_materials_are_listed() {
        let rows = [row(1, 1)];
        let build = BTreeSet::from([2]);
        let got =
            materials(&rows, &build, &modifiers(), BTreeMap::new(), &book()).expect("materials");
        let ids: Vec<TypeId> = got[0].iter().map(|material| material.type_id).collect();
        assert_eq!(ids, vec![3, 4]);
        assert!(!ids.contains(&2));
    }

    #[test]
    fn an_me_modifier_changes_the_materials_needed() {
        let mut book = RecipeBook::new();
        // Hull 20 = 5 Part 21 per run; Part 21 = 10 Mineral 22 per run.
        book.insert(20, recipe(Activity::Manufacturing, 1, &[(21, 5)]));
        book.insert(21, recipe(Activity::Manufacturing, 1, &[(22, 10)]));
        let build = BTreeSet::from([21]);
        let plain = BTreeMap::from([
            (20, Modifier::one()),
            (21, Modifier::one()),
            (22, Modifier::one()),
        ]);
        let rows = [row(20, 1)];
        let without = materials(&rows, &build, &plain, BTreeMap::new(), &book).expect("materials");
        assert_eq!(without[0][0].needed, 50);

        let improved = BTreeMap::from([
            (20, Modifier::one()),
            (21, Modifier::one().with_me(10).expect("a valid ME")),
            (22, Modifier::one()),
        ]);
        let with = materials(&rows, &build, &improved, BTreeMap::new(), &book).expect("materials");
        assert_eq!(
            with[0],
            vec![Material {
                type_id: 22,
                needed: 45,
                have: 0,
                short: 45,
            }]
        );
    }

    #[test]
    fn zero_units_list_the_materials_of_one_unit_and_use_no_stock() {
        let rows = [row(1, 1), row(1, 0), row(1, 1)];
        let build = BTreeSet::from([2]);
        let stock = BTreeMap::from([(3, 5), (4, 10)]);
        let got = materials(&rows, &build, &modifiers(), stock, &book()).expect("materials");
        assert_eq!(
            got[1],
            vec![
                Material {
                    type_id: 3,
                    needed: 0,
                    have: 0,
                    short: 0,
                },
                Material {
                    type_id: 4,
                    needed: 0,
                    have: 2,
                    short: 0,
                },
            ]
        );
        // The zero row took nothing, so the row after it still sees the stock the first left.
        assert_eq!(
            got[2],
            vec![
                Material {
                    type_id: 3,
                    needed: 5,
                    have: 0,
                    short: 5,
                },
                Material {
                    type_id: 4,
                    needed: 8,
                    have: 2,
                    short: 6,
                },
            ]
        );
    }

    #[test]
    fn an_overflowing_row_is_an_error() {
        let rows = [row(1, u64::MAX)];
        let build = BTreeSet::new();
        let got = materials(&rows, &build, &modifiers(), BTreeMap::new(), &book());
        assert_eq!(got, Err(PlanError::Overflow));
    }
}
