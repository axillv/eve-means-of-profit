//! The invention numbers of one T2 part: the chance of an attempt, the copy it makes, the attempts
//! the plan buys, the fee of an attempt, and what a copy costs and carries. Nothing here draws.

use std::collections::BTreeMap;

use mop_core::industry::TypeId;
use mop_core::invention::{
    AttemptRule, Chance, Decryptor, InventedCopy, Skills, chance, invented_copy,
};
use mop_core::invention_cost::{InventionNeed, attempt_cost, invention_need};
use mop_core::job_cost::{CostSetup, invention_job_cost};
use mop_core::money::{Money, Rate};
use mop_sde::invention::{InventionActivity, InventionProduct, split_skills};
use mop_store::{DefaultInventor, PlanInventor};

/// What one attempt's invention numbers work out to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Numbers {
    pub(crate) chance: Chance,
    pub(crate) copy: InventedCopy,
    pub(crate) need: InventionNeed,
    pub(crate) attempt_cost: Money,
}

/// The character and skills read from the store once each time the Build page loads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct InventorData {
    pub(crate) default: DefaultInventor,
    /// The characters logged in now, in login order.
    pub(crate) logged_in: Vec<(u64, String)>,
    /// The last known names of stored characters, including ones no longer logged in.
    pub(crate) stored_names: BTreeMap<u64, String>,
    /// Each character's stored own skills, by character id.
    pub(crate) character_skills: BTreeMap<u64, BTreeMap<TypeId, u8>>,
    /// The old typed settings, the fallback when a character has no stored skills.
    pub(crate) typed: BTreeMap<TypeId, u8>,
}

/// Where a T2 item's inventor came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InventorSource {
    /// The plan item's own inventor row.
    ItemChoice,
    /// No row: the app's default inventor.
    DefaultInventor,
    /// The Best skilled choice: the character with the highest invention chance.
    BestSkilled,
    /// The typed fallback skills, used when no character's own skills apply.
    Typed,
}

impl InventorSource {
    /// The words the receipts show for the source.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::ItemChoice => "Item choice",
            Self::DefaultInventor => "Default inventor",
            Self::BestSkilled => "Best skilled",
            Self::Typed => "Typed",
        }
    }
}

/// One T2 item's resolved inventor and the skill levels its chance uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedInventor {
    pub(crate) source: InventorSource,
    /// The character whose own skills are used; `None` for the Typed fallback.
    pub(crate) character: Option<(u64, String)>,
    pub(crate) skills: Option<Skills>,
    /// The three skills in science1, science2, encryption order with their levels.
    pub(crate) levels: Vec<(String, u8)>,
}

impl ResolvedInventor {
    /// The name the picker field and chip show: the character's name, or `Typed`.
    pub(crate) fn label(&self) -> String {
        match &self.character {
            Some((_, name)) => name.clone(),
            None => "Typed".to_owned(),
        }
    }
}

impl InventorData {
    /// Whether a character is logged in now.
    pub(crate) fn is_logged_in(&self, character_id: u64) -> bool {
        self.logged_in.iter().any(|(id, _)| *id == character_id)
    }

    /// A character's last known name, or `Character <id>` when none is stored.
    pub(crate) fn name(&self, character_id: u64) -> String {
        if let Some((_, name)) = self.logged_in.iter().find(|(id, _)| *id == character_id) {
            return name.clone();
        }
        self.stored_names
            .get(&character_id)
            .cloned()
            .unwrap_or_else(|| format!("Character {character_id}"))
    }

    /// The name a picker shows for a character, saying when it is not logged in.
    pub(crate) fn picker_name(&self, character_id: u64) -> String {
        let name = self.name(character_id);
        if self.is_logged_in(character_id) {
            name
        } else {
            format!("{name} (not logged in)")
        }
    }
}

/// The three skill names of an activity in science1, science2, encryption order, when it can be
/// split.
fn split_names(activity: &InventionActivity) -> Option<(String, String, String)> {
    let (one, two, encryption) = split_skills(activity)?;
    let name = |type_id: TypeId| {
        activity
            .skills
            .iter()
            .find(|skill| skill.type_id == type_id)
            .map_or_else(|| format!("Skill {type_id}"), |skill| skill.name.clone())
    };
    Some((name(one), name(two), name(encryption)))
}

/// The three skill levels in the receipt's order, or none when the activity's skills cannot be
/// split.
fn skill_levels(activity: &InventionActivity, skills: Option<Skills>) -> Vec<(String, u8)> {
    let (Some(skills), Some((one, two, encryption))) = (skills, split_names(activity)) else {
        return Vec::new();
    };
    vec![
        (one, skills.science1),
        (two, skills.science2),
        (encryption, skills.encryption),
    ]
}

/// A Typed fallback resolution: the old saved skills count and no character is named.
fn typed_inventor(activity: &InventionActivity, data: &InventorData) -> ResolvedInventor {
    let skills = skills_for(activity, &data.typed);
    ResolvedInventor {
        source: InventorSource::Typed,
        character: None,
        skills,
        levels: skill_levels(activity, skills),
    }
}

/// A named character's resolution: its own stored skills when it has any, else the Typed fallback.
fn character_inventor(
    activity: &InventionActivity,
    data: &InventorData,
    character_id: u64,
    source: InventorSource,
) -> ResolvedInventor {
    let own = data
        .character_skills
        .get(&character_id)
        .filter(|saved| !saved.is_empty());
    let Some(own) = own else {
        return typed_inventor(activity, data);
    };
    let skills = skills_for(activity, own);
    ResolvedInventor {
        source,
        character: Some((character_id, data.name(character_id))),
        skills,
        levels: skill_levels(activity, skills),
    }
}

/// The Best skilled rule: the logged-in character with the highest chance for the item, ties by
/// name then id. With no logged-in character, the Typed fallback. A character with no own skills
/// counts with the Typed fallback levels, and resolves to Typed when picked.
fn best_skilled_inventor(
    activity: &InventionActivity,
    product: &InventionProduct,
    data: &InventorData,
) -> ResolvedInventor {
    let mut best: Option<(u32, String, u64, ResolvedInventor)> = None;
    for (id, name) in &data.logged_in {
        let own = data
            .character_skills
            .get(id)
            .filter(|saved| !saved.is_empty());
        let (skills, resolved) = match own {
            Some(own) => {
                let skills = skills_for(activity, own);
                let resolved = ResolvedInventor {
                    source: InventorSource::BestSkilled,
                    character: Some((*id, name.clone())),
                    skills,
                    levels: skill_levels(activity, skills),
                };
                (skills, resolved)
            }
            None => {
                let skills = skills_for(activity, &data.typed);
                (skills, typed_inventor(activity, data))
            }
        };
        let chance_ppm = skills.map_or(0, |skills| {
            chance(product.probability, skills, None).map_or(0, |chance| chance.ppm())
        });
        let key_name = name.to_lowercase();
        let better = match &best {
            None => true,
            Some((best_ppm, best_name, best_id, _)) => {
                chance_ppm > *best_ppm
                    || (chance_ppm == *best_ppm
                        && (key_name.as_str(), *id) < (best_name.as_str(), *best_id))
            }
        };
        if better {
            best = Some((chance_ppm, key_name, *id, resolved));
        }
    }
    best.map_or_else(
        || typed_inventor(activity, data),
        |(_, _, _, resolved)| resolved,
    )
}

/// Resolves one T2 item's inventor and skill levels from the plan's row, the app default and the
/// characters' saved skills.
pub(crate) fn resolve_inventor(
    activity: &InventionActivity,
    product: &InventionProduct,
    choice: Option<PlanInventor>,
    data: &InventorData,
) -> ResolvedInventor {
    let (source, named) = match choice {
        Some(PlanInventor::Character(id)) => (InventorSource::ItemChoice, Some(id)),
        Some(PlanInventor::BestSkilled) => (InventorSource::BestSkilled, None),
        None => match data.default {
            DefaultInventor::Character(id) => (InventorSource::DefaultInventor, Some(id)),
            DefaultInventor::BestSkilled => (InventorSource::BestSkilled, None),
        },
    };
    match named {
        Some(id) => character_inventor(activity, data, id, source),
        None => best_skilled_inventor(activity, product, data),
    }
}

/// What the invention numbers of one part are worked out from.
///
/// `datacores` are `(quantity, unit price)` pairs per attempt; `decryptor_price` is the price of the
/// decryptor when one is used; `fee` is the invention job's fee for one attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InventionInput<'a> {
    pub(crate) product: &'a InventionProduct,
    pub(crate) t2_runs: u64,
    pub(crate) skills: Skills,
    pub(crate) decryptor: Option<&'a Decryptor>,
    pub(crate) rule: AttemptRule,
    pub(crate) datacores: &'a [(u64, Money)],
    pub(crate) decryptor_price: Option<Money>,
    pub(crate) fee: Money,
}

/// The invention of one T2 part, for the Steps table and the buy list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InventionLine {
    pub(crate) type_id: TypeId,
    pub(crate) need: InventionNeed,
    pub(crate) attempt_cost: Money,
    /// The datacores an attempt uses: type id and quantity per attempt.
    pub(crate) materials: Vec<(TypeId, u64)>,
    /// The decryptor an attempt uses, if any.
    pub(crate) decryptor: Option<TypeId>,
}

/// The levels of an activity's two science skills and its encryption skill, from the saved levels.
///
/// A skill with no saved level counts as 0. `None` when the activity's skills cannot be split into
/// two sciences and an encryption skill.
pub(crate) fn skills_for(
    activity: &InventionActivity,
    saved: &BTreeMap<TypeId, u8>,
) -> Option<Skills> {
    let (science1, science2, encryption) = split_skills(activity)?;
    let level = |type_id| saved.get(&type_id).copied().unwrap_or(0);
    Some(Skills {
        science1: level(science1),
        science2: level(science2),
        encryption: level(encryption),
    })
}

/// The fee of one invention attempt: the fee of a one-run invention job at the invention index.
///
/// The job runs in the manufacturing facility, so only its cost index is replaced.
pub(crate) fn fee_per_attempt(
    t2_item_value: Money,
    manufacturing: &CostSetup,
    invention_index: Rate,
) -> Result<Money, String> {
    let setup = CostSetup {
        cost_index: invention_index,
        ..manufacturing.clone()
    };
    invention_job_cost(t2_item_value, 1, &setup)
        .map(|cost| cost.total)
        .map_err(|error| error.to_string())
}

/// The invention numbers of one attempt at the input's product, and what its T2 runs need.
pub(crate) fn invention_numbers(input: &InventionInput<'_>) -> Result<Numbers, String> {
    let chance = chance(input.product.probability, input.skills, input.decryptor)
        .map_err(|error| error.to_string())?;
    let copy = invented_copy(input.product.quantity, input.decryptor)
        .map_err(|error| error.to_string())?;
    let one_attempt = attempt_cost(input.datacores, input.decryptor_price, input.fee)
        .map_err(|error| error.to_string())?;
    let need = invention_need(input.t2_runs, copy, chance, input.rule, one_attempt)
        .map_err(|error| error.to_string())?;
    Ok(Numbers {
        chance,
        copy,
        need,
        attempt_cost: one_attempt,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mop_core::job_cost::SCC_SURCHARGE;
    use mop_sde::invention::SkillRequirement;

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

    /// The invention product line of Hobgoblin II.
    fn hobgoblin() -> InventionProduct {
        InventionProduct {
            type_id: 2456,
            probability: Rate::from_ppm(340_000),
            quantity: 10,
        }
    }

    /// Hobgoblin II's invention activity, with the two sciences before the encryption skill.
    fn activity() -> InventionActivity {
        InventionActivity {
            blueprint: 0,
            products: vec![hobgoblin()],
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

    fn datacores() -> [(u64, Money); 2] {
        [(1, isk("50,000.00")), (1, isk("43,750.00"))]
    }

    fn manufacturing() -> CostSetup {
        CostSetup {
            cost_index: Rate::from_ppm(167_200),
            structure_multiplier: None,
            facility_tax: Rate::from_ppm(2_500),
            scc: SCC_SURCHARGE,
        }
    }

    /// The acceptance's inputs with the fee at 89.00; a test overrides what it changes.
    fn base<'a>(
        product: &'a InventionProduct,
        decryptor: Option<&'a Decryptor>,
        datacores: &'a [(u64, Money)],
    ) -> InventionInput<'a> {
        InventionInput {
            product,
            t2_runs: 8,
            skills: SKILLS_444,
            decryptor,
            rule: AttemptRule::Expected,
            datacores,
            decryptor_price: None,
            fee: isk("89.00"),
        }
    }

    #[test]
    fn the_skills_come_from_the_saved_levels() {
        let saved = BTreeMap::from([(11453, 4), (11446, 3), (23121, 2)]);
        assert_eq!(
            skills_for(&activity(), &saved),
            Some(Skills {
                science1: 4,
                science2: 3,
                encryption: 2,
            })
        );
        assert_eq!(
            skills_for(&activity(), &BTreeMap::new()),
            Some(Skills {
                science1: 0,
                science2: 0,
                encryption: 0,
            })
        );
    }

    #[test]
    fn unsplittable_skills_have_no_levels() {
        let mut unsplittable = activity();
        unsplittable.skills.pop();
        assert_eq!(skills_for(&unsplittable, &BTreeMap::new()), None);
    }

    #[test]
    fn the_fee_is_the_one_run_job_at_the_invention_index() {
        assert_eq!(
            fee_per_attempt(isk("101,786.00"), &manufacturing(), Rate::from_ppm(1_400)),
            Ok(isk("89.00"))
        );
        assert_eq!(
            fee_per_attempt(
                Money::from_ten_thousandths(-1),
                &manufacturing(),
                Rate::from_ppm(1_400)
            ),
            Err("the item value is negative".to_owned())
        );
    }

    #[test]
    fn a_part_copy_line_matches_the_expected_numbers() {
        let product = hobgoblin();
        let cores = datacores();
        let numbers = invention_numbers(&base(&product, None, &cores)).expect("the numbers fit");
        assert_eq!(numbers.chance.ppm(), 464_667);
        assert_eq!(numbers.chance.percent_string(), "46.47");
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
    }

    #[test]
    fn the_attainment_decryptor_line_matches_its_numbers() {
        let product = hobgoblin();
        let cores = datacores();
        let numbers = invention_numbers(&InventionInput {
            decryptor_price: Some(isk("1,200,000.00")),
            ..base(&product, Some(&ATTAINMENT), &cores)
        })
        .expect("the numbers fit");
        assert_eq!(numbers.chance.percent_string(), "83.64");
        assert_eq!(
            numbers.copy,
            InventedCopy {
                runs: 14,
                me: 1,
                te: 8,
            }
        );
        assert_eq!(numbers.copy.me, 1);
        assert_eq!(numbers.need.copies, 1);
        assert_eq!(numbers.need.attempts, 2);
        assert_eq!(numbers.attempt_cost.format_isk(), "1,293,839.00");
        assert_eq!(numbers.need.cost_per_copy.format_isk(), "1,546,914.16");
        assert_eq!(numbers.need.carried.format_isk(), "883,950.95");
        assert_eq!(numbers.need.spare_runs, 6);
    }

    #[test]
    fn no_saved_skills_count_as_zero() {
        let fee = isk("89.00");
        let product = hobgoblin();
        let cores = datacores();
        let skills = skills_for(&activity(), &BTreeMap::new()).expect("three skills");
        let numbers = invention_numbers(&InventionInput {
            skills,
            fee,
            ..base(&product, None, &cores)
        })
        .expect("the numbers fit");
        assert_eq!(numbers.chance.percent_string(), "34.00");
        assert_eq!(numbers.need.attempts, 3);
        assert_eq!(numbers.need.cost_per_copy.format_isk(), "275,997.06");
        assert_eq!(numbers.need.carried.format_isk(), "220,797.65");
    }

    #[test]
    fn confidence_counts_over_the_whole_batch() {
        let product = hobgoblin();
        let cores = datacores();
        let numbers = invention_numbers(&InventionInput {
            t2_runs: 100,
            rule: AttemptRule::Confidence(Rate::from_ppm(900_000)),
            ..base(&product, None, &cores)
        })
        .expect("the numbers fit");
        assert_eq!(numbers.need.copies, 10);
        assert_eq!(numbers.need.attempts, 28);
        assert_eq!(numbers.need.carried.format_isk(), "2,019,490.67");
    }

    #[test]
    fn a_free_fee_leaves_only_the_materials() {
        let product = hobgoblin();
        let cores = datacores();
        let numbers = invention_numbers(&InventionInput {
            fee: Money::ZERO,
            ..base(&product, None, &cores)
        })
        .expect("the numbers fit");
        assert_eq!(numbers.attempt_cost.format_isk(), "93,750.00");
        assert_eq!(numbers.need.cost_per_copy.format_isk(), "201,757.53");
    }

    #[test]
    fn nine_runs_leave_one_run_on_the_copy() {
        let product = hobgoblin();
        let cores = datacores();
        let numbers = invention_numbers(&InventionInput {
            t2_runs: 9,
            ..base(&product, None, &cores)
        })
        .expect("the numbers fit");
        assert_eq!(numbers.need.spare_runs, 1);
    }

    #[test]
    fn errors_are_display_texts() {
        let zero_chance = InventionProduct {
            probability: Rate::from_ppm(0),
            ..hobgoblin()
        };
        let cores = datacores();
        assert_eq!(
            invention_numbers(&InventionInput {
                fee: Money::ZERO,
                ..base(&zero_chance, None, &cores)
            }),
            Err("the invention chance is zero".to_owned())
        );
        let negative = [(1, isk("-1.00"))];
        assert_eq!(
            invention_numbers(&InventionInput {
                fee: Money::ZERO,
                ..base(&hobgoblin(), None, &negative)
            }),
            Err("a price or fee is negative".to_owned())
        );
    }
    fn inventor_data(
        default: DefaultInventor,
        logged_in: &[(u64, &str)],
        stored: &[(u64, &str)],
        own: &[(u64, [(TypeId, u8); 3])],
        typed: [(TypeId, u8); 3],
    ) -> InventorData {
        InventorData {
            default,
            logged_in: logged_in
                .iter()
                .map(|(id, name)| (*id, (*name).to_owned()))
                .collect(),
            stored_names: stored
                .iter()
                .map(|(id, name)| (*id, (*name).to_owned()))
                .collect(),
            character_skills: own
                .iter()
                .map(|(id, skills)| (*id, skills.iter().copied().collect()))
                .collect(),
            typed: typed.into_iter().collect(),
        }
    }

    #[test]
    fn best_skilled_picks_the_highest_chance_then_name_then_id() {
        let activity = activity();
        let product = hobgoblin();
        // The lower id has lower skills, so the highest chance wins regardless of name order.
        let data = inventor_data(
            DefaultInventor::BestSkilled,
            &[(1, "Kessa Dorn"), (2, "Tamo Rhul")],
            &[],
            &[
                (1, [(11453, 0), (11446, 0), (23121, 0)]),
                (2, [(11453, 4), (11446, 4), (23121, 4)]),
            ],
            [(11453, 0), (11446, 0), (23121, 0)],
        );
        let best = resolve_inventor(&activity, &product, None, &data);
        assert_eq!(best.source, InventorSource::BestSkilled);
        assert_eq!(best.label(), "Tamo Rhul");

        // Equal chances tie by name before id: Kessa wins although Tamo has the lower id.
        let tied = inventor_data(
            DefaultInventor::BestSkilled,
            &[(1, "Tamo Rhul"), (2, "Kessa Dorn")],
            &[],
            &[
                (1, [(11453, 4), (11446, 4), (23121, 4)]),
                (2, [(11453, 4), (11446, 4), (23121, 4)]),
            ],
            [(11453, 0), (11446, 0), (23121, 0)],
        );
        let best = resolve_inventor(&activity, &product, None, &tied);
        assert_eq!(best.character, Some((2, "Kessa Dorn".to_owned())));
        assert_eq!(best.skills, Some(SKILLS_444));

        // Equal names tie by id.
        let same = inventor_data(
            DefaultInventor::BestSkilled,
            &[(9, "Same"), (3, "Same")],
            &[],
            &[
                (9, [(11453, 4), (11446, 4), (23121, 4)]),
                (3, [(11453, 4), (11446, 4), (23121, 4)]),
            ],
            [(11453, 0), (11446, 0), (23121, 0)],
        );
        let best = resolve_inventor(&activity, &product, None, &same);
        assert_eq!(best.character, Some((3, "Same".to_owned())));
    }

    #[test]
    fn no_logged_in_character_uses_the_typed_skills() {
        let activity = activity();
        let product = hobgoblin();
        let data = inventor_data(
            DefaultInventor::BestSkilled,
            &[],
            &[],
            &[],
            [(11453, 4), (11446, 4), (23121, 4)],
        );
        let inventor = resolve_inventor(&activity, &product, None, &data);
        assert_eq!(inventor.source, InventorSource::Typed);
        assert_eq!(inventor.label(), "Typed");
        assert_eq!(inventor.skills, Some(SKILLS_444));
    }

    #[test]
    fn item_choice_default_named_and_missing_character_resolve_as_specified() {
        let activity = activity();
        let product = hobgoblin();
        let data = inventor_data(
            DefaultInventor::Character(2),
            &[(1, "Kessa Dorn"), (2, "Tamo Rhul")],
            &[(2, "Tamo Rhul"), (7, "Old Pilot")],
            &[
                (1, [(11453, 4), (11446, 4), (23121, 4)]),
                (2, [(11453, 0), (11446, 0), (23121, 0)]),
                (7, [(11453, 4), (11446, 4), (23121, 4)]),
            ],
            [(11453, 0), (11446, 0), (23121, 0)],
        );
        // No row follows the app default, a named character.
        let default = resolve_inventor(&activity, &product, None, &data);
        assert_eq!(default.source, InventorSource::DefaultInventor);
        assert_eq!(default.label(), "Tamo Rhul");
        assert_eq!(default.source.label(), "Default inventor");
        assert_eq!(
            default.levels,
            vec![
                ("Gallente Starship Engineering".to_owned(), 0),
                ("Mechanical Engineering".to_owned(), 0),
                ("Gallente Encryption Methods".to_owned(), 0),
            ]
        );

        // An item row naming another character overrides the default.
        let named = resolve_inventor(&activity, &product, Some(PlanInventor::Character(1)), &data);
        assert_eq!(named.source, InventorSource::ItemChoice);
        assert_eq!(named.label(), "Kessa Dorn");
        assert_eq!(named.source.label(), "Item choice");

        // A removed named character uses its stored skills and last known name.
        let removed =
            resolve_inventor(&activity, &product, Some(PlanInventor::Character(7)), &data);
        assert_eq!(removed.source, InventorSource::ItemChoice);
        assert_eq!(removed.character, Some((7, "Old Pilot".to_owned())));
        assert_eq!(removed.skills, Some(SKILLS_444));

        // A character with no stored skills falls back to Typed, as source and inventor.
        let missing = resolve_inventor(
            &activity,
            &product,
            Some(PlanInventor::Character(99)),
            &data,
        );
        assert_eq!(missing.source, InventorSource::Typed);
        assert_eq!(missing.label(), "Typed");
        assert_eq!(
            missing.skills,
            Some(Skills {
                science1: 0,
                science2: 0,
                encryption: 0
            })
        );

        // The Best skilled item row ignores the named default and picks the best character.
        let best = resolve_inventor(&activity, &product, Some(PlanInventor::BestSkilled), &data);
        assert_eq!(best.source, InventorSource::BestSkilled);
        assert_eq!(best.label(), "Kessa Dorn");
    }

    #[test]
    fn a_best_skilled_character_without_own_skills_resolves_to_typed() {
        let activity = activity();
        let product = hobgoblin();
        let data = inventor_data(
            DefaultInventor::BestSkilled,
            &[(1, "Kessa Dorn")],
            &[],
            &[],
            [(11453, 4), (11446, 4), (23121, 4)],
        );
        let inventor = resolve_inventor(&activity, &product, None, &data);
        assert_eq!(inventor.source, InventorSource::Typed);
        assert_eq!(inventor.label(), "Typed");
        assert_eq!(inventor.skills, Some(SKILLS_444));
    }
}
