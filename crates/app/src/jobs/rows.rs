//! The data of the Jobs table: every job of the login characters, with what it makes, when it ends
//! and the plans it can be linked to. Nothing here draws or asks the network.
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

use mop_core::industry::TypeId;
use mop_core::money::Money;
use mop_core::plan::PlanProduct;
use mop_core::reserve::{PlanForJobs, RunningJob, suggest};
use mop_core::stock::CharacterId;
use mop_esi::character_data::{Job, JobStatus};
use mop_store::plans::{PlanStage, PlanSummary};
use mop_store::reservations::PlanStock;

use crate::Shared;
use crate::build::stages;
use crate::build::state::{refresh_claims, report, type_name};
use crate::claims::{PRODUCTION, refresh_plan_reads};
use crate::markets::short_station;

/// A plan a job can be linked to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Choice {
    pub plan_id: i64,
    pub name: String,
    pub stage: PlanStage,
}

/// What the Plan cell of a job holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PlanCell {
    /// No plan can use the job.
    None,
    /// The job is linked to no plan; these could take it, in list order.
    Open(Vec<Choice>),
    /// The job is linked to a plan. The choices hold that plan too.
    Linked {
        plan_id: i64,
        name: String,
        choices: Vec<Choice>,
    },
}

/// One industry job, as the table shows it.
#[derive(Debug, Clone)]
pub(crate) struct Entry {
    pub job_id: i64,
    pub type_id: TypeId,
    pub product: String,
    pub blueprint: String,
    pub activity_id: u32,
    pub activity: String,
    pub runs: u32,
    pub character_id: u64,
    pub character: String,
    /// The place in short, and its full name.
    pub location: String,
    pub location_full: String,
    pub status: JobStatus,
    pub start: i64,
    /// When the job ends or ended. A job that was stopped early ended then.
    pub end: i64,
    /// Whether the job has ended and is waiting for the player to take its output.
    pub ready: bool,
    /// Whether the job is over for good: delivered, cancelled or reverted.
    pub finished: bool,
    pub cost: Option<Money>,
    /// When the job was read from EVE.
    pub read_at: i64,
    pub plan: PlanCell,
}

/// A saved plan as the jobs see it.
struct Listed {
    choice: Choice,
    for_jobs: PlanForJobs,
    /// What the plan is for, without its parts.
    products: BTreeSet<TypeId>,
}

/// Every job of every login character, the ones still going first, each group by its end time.
pub(crate) fn entries(cx: &mut Shared, now: i64) -> Vec<Entry> {
    refresh_claims(cx);
    let plans = plan_list(cx);
    let assignments = &cx.claims.assignments;
    let sde = cx.sde.as_ref();
    let mut names: BTreeMap<TypeId, String> = BTreeMap::new();
    let mut places: BTreeMap<i64, String> = BTreeMap::new();
    let mut entries = Vec::new();
    for character in cx.session.characters() {
        let Some(fetched) = cx
            .session
            .character_data(character.id)
            .and_then(|data| data.jobs.as_ref())
        else {
            continue;
        };
        for job in &fetched.data {
            let product_id = job.product_type_id.unwrap_or(job.blueprint_type_id);
            let mut name = |id: TypeId| {
                names
                    .entry(id)
                    .or_insert_with(|| type_name(id, sde, &mut cx.notices))
                    .clone()
            };
            let place = places
                .entry(job.facility_id)
                .or_insert_with(|| cx.session.place_label(job.facility_id, sde));
            entries.push(Entry {
                job_id: job.job_id,
                type_id: product_id,
                product: name(product_id),
                blueprint: name(job.blueprint_type_id),
                activity_id: activity_kind(job.activity_id),
                activity: activity_name(job.activity_id),
                runs: job.runs,
                character_id: character.id,
                character: character.name.clone(),
                location: short_station(place),
                location_full: place.clone(),
                status: job.status,
                start: job.start,
                end: ended_at(job),
                ready: job.status == JobStatus::Ready
                    || (job.status == JobStatus::Active && job.end <= now),
                finished: finished(job.status),
                cost: job.cost,
                read_at: fetched.fetched_at,
                plan: plan_cell(job, character.id, &plans, assignments),
            });
        }
    }
    entries.sort_by_key(|entry| (entry.finished, entry.end));
    entries
}

/// Raises the automatic stage of every plan, so a plan reads Building once a job is linked to it.
pub(crate) fn advance_stages(cx: &mut Shared) {
    refresh_claims(cx);
    let Some(recipes) = cx.sde.as_ref().and_then(|sde| sde.recipe_book().ok()) else {
        return;
    };
    let read = cx.store.plans().and_then(|listed| {
        refresh_plan_reads(cx, &listed)?;
        Ok(listed)
    });
    // A failed read is reported where the plans are listed.
    if let Ok(mut listed) = read {
        stages::advance(&mut listed, &recipes, cx);
    }
}

/// Whether a job is over for good.
fn finished(status: JobStatus) -> bool {
    matches!(
        status,
        JobStatus::Delivered | JobStatus::Cancelled | JobStatus::Reverted
    )
}

/// When a job ends or ended. EVE keeps the planned end of a job that was stopped before it.
fn ended_at(job: &Job) -> i64 {
    match job.status {
        JobStatus::Cancelled | JobStatus::Reverted => {
            job.completed.map_or(job.end, |at| at.min(job.end))
        }
        JobStatus::Active | JobStatus::Paused | JobStatus::Ready | JobStatus::Delivered => job.end,
    }
}

/// The Plan cell of one job.
fn plan_cell(
    job: &Job,
    character: u64,
    plans: &[Listed],
    assignments: &BTreeMap<i64, i64>,
) -> PlanCell {
    let linked = assignments.get(&job.job_id).copied();
    let usable = usable_plans(job, character, plans);
    let choices: Vec<Choice> = plans
        .iter()
        .map(|plan| &plan.choice)
        .filter(|choice| usable.contains(&choice.plan_id) || linked == Some(choice.plan_id))
        .cloned()
        .collect();
    match linked {
        Some(plan_id) => PlanCell::Linked {
            plan_id,
            name: choices
                .iter()
                .find(|choice| choice.plan_id == plan_id)
                .map_or_else(|| format!("Plan {plan_id}"), |choice| choice.name.clone()),
            choices,
        },
        None if choices.is_empty() => PlanCell::None,
        None => PlanCell::Open(choices),
    }
}

/// The plans that can use a job: those that build what it makes, for a character they accept. What a
/// delivered job made is in the hangar, where a part is counted already, and what a paused job makes is
/// no part until it runs again, so only a plan for that very item can use those.
fn usable_plans(job: &Job, character: u64, plans: &[Listed]) -> BTreeSet<i64> {
    let (Some(product), Ok(character_id)) = (job.product_type_id, CharacterId::try_from(character))
    else {
        return BTreeSet::new();
    };
    if !PRODUCTION.contains(&job.activity_id)
        || matches!(job.status, JobStatus::Cancelled | JobStatus::Reverted)
    {
        return BTreeSet::new();
    }
    let asked = RunningJob {
        job_id: job.job_id,
        character_id,
        product,
        units: 0,
        place: job.output_location_id,
    };
    let product_only = matches!(job.status, JobStatus::Delivered | JobStatus::Paused);
    let for_jobs: Vec<PlanForJobs> = plans
        .iter()
        .filter(|plan| !product_only || plan.products.contains(&product))
        .map(|plan| plan.for_jobs.clone())
        .collect();
    // A linked job can move to another plan, so its own link does not count here.
    suggest(&asked, &for_jobs, &BTreeMap::new())
        .into_iter()
        .collect()
}

/// A plan as the job suggestions read it: its id, its first product and the rest of them built
/// alongside it, and the characters it accepts.
fn for_jobs(
    plan_id: i64,
    products: &[PlanProduct],
    build: &BTreeSet<TypeId>,
    stock: &PlanStock,
) -> PlanForJobs {
    let characters = match stock {
        PlanStock::Characters(scope) => Some(scope.characters.clone()),
        PlanStock::Pasted => None,
    };
    let product = products.first().map_or(0, |first| first.type_id);
    let mut build = build.clone();
    for later in products.iter().skip(1) {
        build.insert(later.type_id);
    }
    PlanForJobs {
        plan_id,
        product,
        build,
        characters,
    }
}

/// Every saved plan as the jobs see it, in list order. None when the plans could not be read; the
/// failure is reported then.
fn plan_list(cx: &mut Shared) -> Vec<Listed> {
    match read_plans(cx) {
        Ok(plans) => plans,
        Err(error) => {
            report(cx, format!("Could not read the plans: {error}"));
            Vec::new()
        }
    }
}

/// The saved plans in list order, their contents read once per change.
fn read_plans(cx: &mut Shared) -> mop_store::Result<Vec<Listed>> {
    let listed: Vec<PlanSummary> = cx.store.plans()?;
    refresh_plan_reads(cx, &listed)?;
    let reads = cx.claims.plan_reads();
    let mut plans = Vec::with_capacity(listed.len());
    for summary in listed {
        let Some(read) = reads.iter().find(|read| read.record.id == summary.id) else {
            continue;
        };
        plans.push(Listed {
            for_jobs: for_jobs(summary.id, &read.products, &read.record.build, &read.stock),
            products: read
                .products
                .iter()
                .map(|product| product.type_id)
                .collect(),
            choice: Choice {
                plan_id: summary.id,
                stage: summary.effective_stage(),
                name: summary.name,
            },
        });
    }
    Ok(plans)
}

/// One id per activity the player tells apart: EVE has two for reactions.
fn activity_kind(id: u32) -> u32 {
    if id == 9 { 11 } else { id }
}

/// The name of an activity by its id, such as `Manufacturing` for 1.
pub(crate) fn activity_name(id: u32) -> String {
    match id {
        1 => "Manufacturing".to_owned(),
        3 => "TE research".to_owned(),
        4 => "ME research".to_owned(),
        5 => "Copying".to_owned(),
        7 => "Reverse engineering".to_owned(),
        8 => "Invention".to_owned(),
        9 | 11 => "Reactions".to_owned(),
        other => format!("Activity {other}"),
    }
}

/// The word for a job's status, such as `Delivered`.
pub(crate) fn status_word(status: JobStatus) -> &'static str {
    match status {
        JobStatus::Active => "Active",
        JobStatus::Cancelled => "Cancelled",
        JobStatus::Delivered => "Delivered",
        JobStatus::Paused => "Paused",
        JobStatus::Ready => "Ready",
        JobStatus::Reverted => "Reverted",
    }
}

/// A length of time in its two largest units: `2d 11h`, `9h 05m`, `12m`, or `<1m`.
pub(crate) fn duration(seconds: i64) -> String {
    let minutes = seconds.max(0).div_euclid(60);
    let (days, hours) = (
        minutes.div_euclid(1_440),
        minutes.rem_euclid(1_440).div_euclid(60),
    );
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {:02}m", minutes.rem_euclid(60))
    } else if minutes > 0 {
        format!("{minutes}m")
    } else {
        "<1m".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mop_core::stock::{Places, StockScope};

    const MAIN: u64 = 2112000001;
    const ALT: u64 = 2112000002;
    const MAIN_ID: i64 = 2112000001;
    const ALT_ID: i64 = 2112000002;

    fn job(job_id: i64, product: TypeId, status: JobStatus) -> Job {
        Job {
            job_id,
            activity_id: 1,
            blueprint_type_id: 2455,
            product_type_id: Some(product),
            runs: 1,
            status,
            start: 100,
            end: 1_000,
            completed: None,
            facility_id: 60003760,
            station_id: 60003760,
            output_location_id: 60003760,
            installer_id: MAIN_ID,
            cost: None,
            licensed_runs: None,
        }
    }

    fn running(job_id: i64, product: TypeId) -> Job {
        job(job_id, product, JobStatus::Active)
    }

    /// A plan of Hobgoblin II (2456) that builds its Hobgoblin I (2454).
    fn plan(plan_id: i64, name: &str, characters: Option<Vec<i64>>) -> Listed {
        Listed {
            choice: choice(plan_id, name),
            for_jobs: PlanForJobs {
                plan_id,
                product: 2456,
                build: BTreeSet::from([2454]),
                characters: characters.map(|ids| ids.into_iter().collect()),
            },
            products: BTreeSet::from([2456]),
        }
    }

    fn choice(plan_id: i64, name: &str) -> Choice {
        Choice {
            plan_id,
            name: name.to_owned(),
            stage: PlanStage::Planned,
        }
    }

    fn plans() -> Vec<Listed> {
        vec![
            plan(11, "Hobgoblin A", Some(vec![MAIN_ID, ALT_ID])),
            plan(12, "Hobgoblin B", Some(vec![MAIN_ID])),
            plan(13, "Hobgoblin C", None),
        ]
    }

    /// One product of a plan, as the store reads it.
    fn product(type_id: TypeId, quantity: u64) -> PlanProduct {
        PlanProduct { type_id, quantity }
    }

    #[test]
    fn an_unlinked_job_gets_the_plans_that_can_take_it() {
        let plans = plans();
        let links = BTreeMap::from([(501, 12)]);
        assert_eq!(
            plan_cell(&running(503, 2454), MAIN, &plans, &links),
            PlanCell::Open(vec![
                choice(11, "Hobgoblin A"),
                choice(12, "Hobgoblin B"),
                choice(13, "Hobgoblin C"),
            ])
        );
        assert_eq!(
            plan_cell(&running(601, 2454), ALT, &plans, &links),
            PlanCell::Open(vec![choice(11, "Hobgoblin A"), choice(13, "Hobgoblin C")])
        );
        assert_eq!(
            plan_cell(&running(701, 587), MAIN, &plans, &links),
            PlanCell::None
        );
    }

    #[test]
    fn a_linked_job_names_its_plan_and_can_move_to_another() {
        let plans = plans();
        assert_eq!(
            plan_cell(
                &running(501, 2454),
                ALT,
                &plans,
                &BTreeMap::from([(501, 12)])
            ),
            PlanCell::Linked {
                plan_id: 12,
                name: "Hobgoblin B".to_owned(),
                // B does not take the other character's jobs, but it is where the job is.
                choices: vec![
                    choice(11, "Hobgoblin A"),
                    choice(12, "Hobgoblin B"),
                    choice(13, "Hobgoblin C"),
                ],
            }
        );
        assert_eq!(
            plan_cell(
                &running(701, 587),
                MAIN,
                &plans,
                &BTreeMap::from([(701, 999)])
            ),
            PlanCell::Linked {
                plan_id: 999,
                name: "Plan 999".to_owned(),
                choices: Vec::new(),
            }
        );
    }

    #[test]
    fn a_job_that_makes_nothing_gets_none() {
        let plans = plans();
        let none = BTreeMap::new();
        // An invention of the very item, and a job that was cancelled.
        let mut invention = running(502, 2456);
        invention.activity_id = 8;
        assert_eq!(plan_cell(&invention, MAIN, &plans, &none), PlanCell::None);
        let mut copying = running(502, 2456);
        copying.product_type_id = None;
        assert_eq!(plan_cell(&copying, MAIN, &plans, &none), PlanCell::None);
        for status in [JobStatus::Cancelled, JobStatus::Reverted] {
            assert_eq!(
                plan_cell(&job(502, 2456, status), MAIN, &plans, &none),
                PlanCell::None
            );
        }
        // A paused job counts for a plan of its item, but not as a part.
        assert_eq!(
            plan_cell(&job(502, 2454, JobStatus::Paused), MAIN, &plans, &none),
            PlanCell::None
        );
        assert!(matches!(
            plan_cell(&job(502, 2456, JobStatus::Paused), MAIN, &plans, &none),
            PlanCell::Open(_)
        ));
    }

    #[test]
    fn a_delivered_job_fits_a_plan_for_its_item_but_not_one_that_uses_it_as_a_part() {
        let plans = plans();
        let none = BTreeMap::new();
        assert_eq!(
            plan_cell(&job(505, 2454, JobStatus::Delivered), MAIN, &plans, &none),
            PlanCell::None
        );
        assert_eq!(
            plan_cell(&job(505, 2456, JobStatus::Delivered), ALT, &plans, &none),
            PlanCell::Open(vec![choice(11, "Hobgoblin A"), choice(13, "Hobgoblin C")])
        );
    }

    #[test]
    fn a_job_stopped_early_ended_when_it_was_stopped() {
        let mut stopped = job(1, 587, JobStatus::Cancelled);
        assert_eq!(ended_at(&stopped), 1_000);
        stopped.completed = Some(400);
        assert_eq!(ended_at(&stopped), 400);
        // Delivered a day after it ended: it ended when its time was up.
        let mut delivered = job(2, 587, JobStatus::Delivered);
        delivered.completed = Some(87_400);
        assert_eq!(ended_at(&delivered), 1_000);
    }

    #[test]
    fn a_duration_shows_its_two_largest_units() {
        for (seconds, text) in [
            (-5, "<1m"),
            (59, "<1m"),
            (60, "1m"),
            (3_599, "59m"),
            (4_320, "1h 12m"),
            (32_700, "9h 05m"),
            (86_399, "23h 59m"),
            (86_400, "1d 0h"),
            (212_400, "2d 11h"),
        ] {
            assert_eq!(duration(seconds), text, "{seconds} seconds");
        }
    }

    #[test]
    fn both_reaction_activities_are_one_kind() {
        assert_eq!(activity_kind(9), activity_kind(11));
        assert_eq!(activity_name(9), "Reactions");
        assert_eq!(activity_kind(8), 8);
        assert_eq!(activity_name(2), "Activity 2");
    }

    #[test]
    fn for_jobs_takes_the_characters_of_a_scope_and_none_for_pasted_stock() {
        let build = BTreeSet::from([2454]);
        let characters = StockScope {
            characters: BTreeSet::from([MAIN_ID, ALT_ID]),
            places: Places::All,
        };
        let scoped = for_jobs(
            11,
            &[product(2456, 10)],
            &build,
            &PlanStock::Characters(characters),
        );
        assert_eq!(scoped.characters, Some(BTreeSet::from([MAIN_ID, ALT_ID])));
        assert_eq!(scoped.product, 2456);
        assert_eq!(scoped.build, build);

        let pasted = for_jobs(11, &[product(2456, 10)], &build, &PlanStock::Pasted);
        assert_eq!(pasted.characters, None);
    }

    #[test]
    fn a_multi_product_plan_keeps_its_first_product_and_builds_the_later_ones() {
        let products = [product(2456, 10), product(587, 2)];
        let plan = for_jobs(11, &products, &BTreeSet::new(), &PlanStock::Pasted);
        assert_eq!(plan.product, 2456);
        assert_eq!(plan.build, BTreeSet::from([587]));
        assert_eq!(
            for_jobs(11, &[], &BTreeSet::new(), &PlanStock::Pasted).product,
            0
        );

        let listed = [Listed {
            choice: choice(11, "Hobgoblin A"),
            for_jobs: plan,
            products: BTreeSet::from([2456, 587]),
        }];
        let none = BTreeMap::new();
        // A later product is as good as the first; a part the plan buys is not taken.
        let taken = PlanCell::Open(vec![choice(11, "Hobgoblin A")]);
        assert_eq!(plan_cell(&running(701, 587), MAIN, &listed, &none), taken);
        assert_eq!(
            plan_cell(&running(501, 2454), MAIN, &listed, &none),
            PlanCell::None
        );
    }
}
