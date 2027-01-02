//! The live reservations and the running manufacturing and reaction jobs, shared by every page.

use std::collections::{BTreeMap, BTreeSet};

use mop_core::industry::{Recipe, RecipeBook, TypeId};
use mop_core::plan::PlanProduct;
use mop_core::reserve::{Claims, ReserveError, RunningJob};
use mop_core::stock::{CharacterId, LocationId, ResolvedAsset};
use mop_esi::character_data::{CharacterData, Job, JobStatus};
use mop_store::{PlanRecord, PlanStock, PlanSummary, Store};

use crate::Shared;
use crate::build::state::push_error;
use crate::status::Notice;

/// The activity ids of manufacturing (1) and the two reaction activities (9 and 11).
pub(crate) const PRODUCTION: [u32; 3] = [1, 9, 11];

/// The reservations and running jobs the pages read. Refreshed when its key changes or it is marked stale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimsState {
    pub claims: Claims,
    pub running: Vec<RunningJob>,
    /// Job id to plan id.
    pub assignments: BTreeMap<i64, i64>,
    /// The units of each plan's own products that its linked jobs make or have made, by plan id.
    made: BTreeMap<i64, BTreeMap<TypeId, u64>>,
    stale: bool,
    key: Vec<[u64; 4]>,
    plan_reads: Vec<PlanRead>,
    plans_stale: bool,
    plans_key: Vec<[i64; 2]>,
}

/// Everything `advance_stages` needs about one plan, read once per change keys it sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanRead {
    pub record: PlanRecord,
    pub products: Vec<PlanProduct>,
    pub stock: PlanStock,
}

impl Default for ClaimsState {
    fn default() -> Self {
        Self {
            claims: Claims::default(),
            running: Vec::new(),
            assignments: BTreeMap::new(),
            made: BTreeMap::new(),
            stale: true,
            key: Vec::new(),
            plan_reads: Vec::new(),
            plans_stale: true,
            plans_key: Vec::new(),
        }
    }
}

impl ClaimsState {
    /// Forces the next refresh, whatever the key.
    pub fn mark_stale(&mut self) {
        self.stale = true;
        self.plans_stale = true;
    }

    /// Whether the state must be recomputed for this key.
    pub fn needs_refresh(&self, key: &[[u64; 4]]) -> bool {
        self.stale || self.key != key
    }

    /// Whether the plan reads must be recomputed for this key.
    pub fn needs_plan_reads(&self, key: &[[i64; 2]]) -> bool {
        self.plans_stale || self.plans_key != key
    }

    /// Stores the plan reads and the key they were made for.
    pub fn set_plan_reads(&mut self, key: Vec<[i64; 2]>, reads: Vec<PlanRead>) {
        self.plans_key = key;
        self.plan_reads = reads;
        self.plans_stale = false;
    }

    /// The cached plan reads, in the order of the summaries they were read for.
    pub fn plan_reads(&self) -> &[PlanRead] {
        &self.plan_reads
    }

    /// The units of a plan's own products that its linked jobs make or have made.
    pub fn made(&self, plan: i64) -> BTreeMap<TypeId, u64> {
        self.made.get(&plan).cloned().unwrap_or_default()
    }

    /// Stores what the linked jobs make, by plan id.
    pub fn set_made(&mut self, made: BTreeMap<i64, BTreeMap<TypeId, u64>>) {
        self.made = made;
    }

    /// Stores a computed result. An error keeps the last good claims and reports the error once.
    pub fn set(
        &mut self,
        key: Vec<[u64; 4]>,
        running: Vec<RunningJob>,
        assignments: BTreeMap<i64, i64>,
        outcome: Result<Claims, ReserveError>,
        notices: &mut Vec<Notice>,
    ) {
        self.key = key;
        self.running = running;
        self.assignments = assignments;
        self.stale = false;
        match outcome {
            Ok(claims) => self.claims = claims,
            Err(error) => push_error(
                notices,
                format!("Could not work out plan reservations: {error}"),
            ),
        }
    }
}

/// Reads every listed plan's record, products and stock scope, unless the cache already holds
/// them for this key. A failed read leaves the cache untouched for the next frame to retry.
pub fn refresh_plan_reads(cx: &mut Shared, listed: &[PlanSummary]) -> mop_store::Result<()> {
    let key: Vec<[i64; 2]> = listed
        .iter()
        .map(|plan| [plan.id, plan.updated_at])
        .collect();
    if !cx.claims.needs_plan_reads(&key) {
        return Ok(());
    }
    let mut reads = Vec::with_capacity(listed.len());
    for plan in listed {
        let Some(record) = cx.store.plan(plan.id)? else {
            continue;
        };
        let products = cx.store.plan_products(plan.id)?;
        let stock = cx.store.plan_stock(plan.id)?;
        reads.push(PlanRead {
            record,
            products,
            stock,
        });
    }
    cx.claims.set_plan_reads(key, reads);
    Ok(())
}

/// The running manufacturing and reaction jobs of the given characters, in the order given.
/// Jobs that cannot be counted are left out; those that overflow get a message.
pub fn running_jobs(
    characters: &[&CharacterData],
    assets: &[ResolvedAsset],
    recipes: &RecipeBook,
) -> (Vec<RunningJob>, Vec<String>) {
    let mut running = Vec::new();
    let mut messages = Vec::new();
    for data in characters {
        let Some(jobs) = &data.jobs else { continue };
        let jobs_read_at = jobs.last_modified.unwrap_or(jobs.fetched_at);
        let assets_read_at = data
            .assets
            .as_ref()
            .map(|assets| assets.last_modified.unwrap_or(assets.fetched_at));
        for job in &jobs.data {
            if !PRODUCTION.contains(&job.activity_id) || !is_running(job.status) {
                continue;
            }
            let Some(product) = job.product_type_id else {
                continue;
            };
            let Some(recipe) = recipes.get(product) else {
                continue;
            };
            // Job data older than the hangar can still say Active for a job that ended before the
            // hangar copy was made, where its units are already counted. Skip it only when that
            // hangar copy holds its units at the delivery place; a Ready job not yet delivered
            // still counts.
            let stale = assets_read_at.is_some_and(|read_at| {
                jobs_read_at < read_at && job.completed.unwrap_or(job.end) <= read_at
            });
            if stale {
                let place = job_place(job, assets);
                let held = units_at(data.character_id, place, product, assets);
                if u64::from(job.runs)
                    .checked_mul(recipe.output_per_run)
                    .is_some_and(|units| held >= units)
                {
                    continue;
                }
            }
            match counted_job(data.character_id, job, product, recipe, assets) {
                Some(counted) => running.push(counted),
                None => messages.push(format!("Job {} is too large to count.", job.job_id)),
            }
        }
    }
    (running, messages)
}

/// A job linked to a plan, running or delivered, with the units it makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkedJob {
    pub job_id: i64,
    pub plan_id: i64,
    pub product: TypeId,
    pub units: u64,
}

/// The manufacturing and reaction jobs linked to a plan that make or have made something. EVE lists a
/// delivered job for 90 days, so it stays off the plan while the plan is worked on.
pub fn linked_jobs(
    characters: &[&CharacterData],
    assignments: &BTreeMap<i64, i64>,
    recipes: &RecipeBook,
) -> Vec<LinkedJob> {
    let mut linked = Vec::new();
    for job in characters
        .iter()
        .filter_map(|data| data.jobs.as_ref())
        .flat_map(|jobs| &jobs.data)
    {
        let counts = PRODUCTION.contains(&job.activity_id)
            && !matches!(job.status, JobStatus::Cancelled | JobStatus::Reverted);
        let Some(&plan_id) = assignments.get(&job.job_id).filter(|_| counts) else {
            continue;
        };
        let Some(product) = job.product_type_id else {
            continue;
        };
        let units = recipes
            .get(product)
            .and_then(|recipe| u64::from(job.runs).checked_mul(recipe.output_per_run));
        if let Some(units) = units {
            linked.push(LinkedJob {
                job_id: job.job_id,
                plan_id,
                product,
                units,
            });
        }
    }
    linked
}

/// The units of each plan's own products that its linked jobs make or have made. A job the plan's
/// stockpile had already counted when it set the quantities is left out: those quantities are what
/// was short after that job, so taking it off again would count it twice.
pub fn made_by_plan(
    store: &mut Store,
    linked: &[LinkedJob],
) -> Result<BTreeMap<i64, BTreeMap<TypeId, u64>>, String> {
    let mut made: BTreeMap<i64, BTreeMap<TypeId, u64>> = BTreeMap::new();
    let plans: BTreeSet<i64> = linked.iter().map(|job| job.plan_id).collect();
    for plan in plans {
        let products = store
            .plan_products(plan)
            .map_err(|error| error.to_string())?;
        let counted = counted_jobs(store, plan).map_err(|error| error.to_string())?;
        for job in linked.iter().filter(|job| {
            job.plan_id == plan
                && !counted.contains(&job.job_id)
                && products
                    .iter()
                    .any(|product| product.type_id == job.product)
        }) {
            let units = made
                .entry(plan)
                .or_default()
                .entry(job.product)
                .or_insert(0);
            *units = units
                .checked_add(job.units)
                .ok_or("the linked jobs do not fit the supported range")?;
        }
    }
    Ok(made)
}

/// The name the jobs a plan's stockpile had counted are saved under.
fn counted_key(plan: i64) -> String {
    format!("plan.{plan}.counted_jobs")
}

/// The jobs a plan's stockpile had already counted when it set the plan's quantities.
pub fn counted_jobs(store: &Store, plan: i64) -> mop_store::Result<BTreeSet<i64>> {
    let saved = store.setting(&counted_key(plan))?.unwrap_or_default();
    Ok(saved.split(',').filter_map(|id| id.parse().ok()).collect())
}

/// Saves the jobs a stockpile counted when it set a plan's quantities, in place of the last ones.
pub fn save_counted_jobs(
    store: &mut Store,
    plan: i64,
    jobs: &BTreeSet<i64>,
) -> mop_store::Result<()> {
    if jobs.is_empty() {
        return forget_counted_jobs(store, plan);
    }
    let text = jobs
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",");
    store.set_setting(&counted_key(plan), &text)
}

/// Drops the saved jobs of a plan, as when it is deleted.
pub fn forget_counted_jobs(store: &mut Store, plan: i64) -> mop_store::Result<()> {
    store.clear_setting(&counted_key(plan))
}

/// The jobs a stockpile's shortfall already takes into account for a plan's `products`: the `running`
/// ones it counted, and the delivered ones, since the shortfall was worked out with what is left of
/// their units. Two kinds of delivered job stay out: one delivered after the hangar was last read, and
/// one whose units still lie where it delivered them, in a hangar the stockpile does not count. A job
/// counts whether it is linked to a plan or not, since the player can link it later. `counts_hangar`
/// says whether the stockpile counts the hangar a job delivered to; `assets` are what the characters hold.
pub fn jobs_already_counted(
    characters: &[&CharacterData],
    products: &BTreeSet<TypeId>,
    running: &BTreeSet<i64>,
    assets: &[ResolvedAsset],
    recipes: &RecipeBook,
    counts_hangar: &dyn Fn(&CharacterData, &Job) -> bool,
) -> BTreeSet<i64> {
    let mut counted = running.clone();
    for data in characters {
        let (Some(jobs), Some(held)) = (&data.jobs, &data.assets) else {
            continue;
        };
        // EVE hands out a copy of the hangar that can be older than the moment it was fetched.
        let read_at = held.last_modified.unwrap_or(held.fetched_at);
        let delivered_at = |job: &Job| job.completed.unwrap_or(job.end);
        let mut elsewhere: Vec<(&Job, TypeId)> = Vec::new();
        for job in &jobs.data {
            let Some(product) = job.product_type_id.filter(|id| products.contains(id)) else {
                continue;
            };
            if job.status != JobStatus::Delivered
                || !PRODUCTION.contains(&job.activity_id)
                || read_at < delivered_at(job)
            {
                continue;
            }
            if counts_hangar(data, job) {
                counted.insert(job.job_id);
            } else {
                elsewhere.push((job, product));
            }
        }
        // Units of the last job delivered are the likeliest to lie there still.
        elsewhere.sort_by_key(|(job, _)| std::cmp::Reverse((delivered_at(job), job.job_id)));
        let mut lying: BTreeMap<(LocationId, TypeId), u64> = BTreeMap::new();
        for (job, product) in elsewhere {
            let place = job_place(job, assets);
            let left = lying
                .entry((place, product))
                .or_insert_with(|| units_at(data.character_id, place, product, assets));
            let units = recipes
                .get(product)
                .and_then(|recipe| u64::from(job.runs).checked_mul(recipe.output_per_run));
            match units.and_then(|units| left.checked_sub(units)) {
                Some(rest) => *left = rest,
                None => {
                    *left = 0;
                    counted.insert(job.job_id);
                }
            }
        }
    }
    counted
}

/// The units of an item a character holds at a place, by what a stockpile counts: an assembled ship or a
/// fitted module is in use and no unit a job left there.
fn units_at(character: u64, place: LocationId, item: TypeId, assets: &[ResolvedAsset]) -> u64 {
    assets
        .iter()
        .filter(|asset| {
            u64::try_from(asset.character_id) == Ok(character)
                && asset.place == place
                && asset.asset.type_id == item
                && asset.counts_as_stock
        })
        // A total past u64 is more than any job made, so the cap changes no answer.
        .fold(0, |total, asset| total.saturating_add(asset.asset.quantity))
}

/// The place a job delivers to: the station or structure around the hangar or container it names.
pub fn job_place(job: &Job, assets: &[ResolvedAsset]) -> LocationId {
    assets
        .iter()
        .find(|asset| asset.asset.item_id == job.output_location_id)
        .map_or(job.output_location_id, |asset| asset.place)
}

fn is_running(status: JobStatus) -> bool {
    matches!(status, JobStatus::Active | JobStatus::Ready)
}

/// One job as a running job, or `None` when its units or its character id do not fit.
fn counted_job(
    character: u64,
    job: &Job,
    product: u32,
    recipe: &Recipe,
    assets: &[ResolvedAsset],
) -> Option<RunningJob> {
    let units = u64::from(job.runs).checked_mul(recipe.output_per_run)?;
    let character_id = CharacterId::try_from(character).ok()?;
    let place = job_place(job, assets);
    Some(RunningJob {
        job_id: job.job_id,
        character_id,
        product,
        units,
        place,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mop_core::industry::Activity;
    use mop_core::stock::Asset;
    use mop_esi::character_data::Fetched;

    const MAIN: u64 = 2112000001;
    const ALT: u64 = 2112000002;
    const MAIN_ID: i64 = 2112000001;
    const ALT_ID: i64 = 2112000002;
    const P1: i64 = 60003760;
    const P2: i64 = 1035466617946;

    fn job(
        id: i64,
        activity: u32,
        product: Option<u32>,
        runs: u32,
        status: JobStatus,
        at: i64,
    ) -> Job {
        Job {
            job_id: id,
            activity_id: activity,
            blueprint_type_id: 1,
            product_type_id: product,
            runs,
            status,
            start: 0,
            end: 0,
            completed: None,
            facility_id: 0,
            station_id: 0,
            output_location_id: at,
            installer_id: 0,
            cost: None,
            licensed_runs: None,
        }
    }

    fn character(id: u64, jobs: Vec<Job>) -> CharacterData {
        CharacterData {
            character_id: id,
            assets: None,
            orders: None,
            jobs: Some(Fetched {
                data: jobs,
                fetched_at: 0,
                last_modified: None,
                expires: None,
            }),
            wallet: None,
            contracts: None,
        }
    }

    fn recipe(activity: Activity, output_per_run: u64) -> Recipe {
        Recipe {
            activity,
            output_per_run,
            max_runs_per_job: 1,
            materials: Vec::new(),
            made_by_invention: false,
        }
    }

    fn recipes(hobgoblin_output: u64) -> RecipeBook {
        let mut book = RecipeBook::new();
        book.insert(2454, recipe(Activity::Manufacturing, hobgoblin_output));
        book.insert(16670, recipe(Activity::Reaction, 10_000));
        book
    }

    fn assets() -> Vec<ResolvedAsset> {
        vec![ResolvedAsset {
            character_id: MAIN_ID,
            asset: Asset {
                item_id: 3,
                type_id: 34,
                location_id: P1,
                flag: Some("Hangar".to_string()),
                quantity: 10,
                singleton: false,
            },
            place: P1,
            counts_as_stock: true,
        }]
    }

    fn main_jobs() -> Vec<Job> {
        vec![
            job(501, 1, Some(2454), 1, JobStatus::Active, P2),
            job(503, 1, Some(2454), 5, JobStatus::Ready, 3),
            job(502, 4, None, 1, JobStatus::Active, P1),
            job(505, 1, Some(2454), 1, JobStatus::Delivered, P1),
            job(506, 11, Some(16670), 2, JobStatus::Active, P1),
            job(507, 1, Some(2454), 1, JobStatus::Paused, P1),
            job(508, 1, Some(587), 1, JobStatus::Active, P1),
        ]
    }

    fn alt_jobs() -> Vec<Job> {
        vec![job(601, 1, Some(2454), 3, JobStatus::Active, P1)]
    }

    fn run(job_id: i64, character_id: i64, product: u32, units: u64, place: i64) -> RunningJob {
        RunningJob {
            job_id,
            character_id,
            product,
            units,
            place,
        }
    }

    #[test]
    fn counts_running_production_jobs_in_order() {
        let main = character(MAIN, main_jobs());
        let alt = character(ALT, alt_jobs());
        let (running, messages) = running_jobs(&[&main, &alt], &assets(), &recipes(1));
        assert_eq!(
            running,
            vec![
                run(501, MAIN_ID, 2454, 1, P2),
                run(503, MAIN_ID, 2454, 5, P1),
                run(506, MAIN_ID, 16670, 20_000, P1),
                run(601, ALT_ID, 2454, 3, P1),
            ]
        );
        assert!(messages.is_empty());
    }

    #[test]
    fn a_stale_running_job_after_the_hangar_was_read_is_not_counted_twice() {
        let mut jobs = vec![job(501, 1, Some(2454), 5, JobStatus::Active, P1)];
        jobs[0].end = 200;
        let mut main = character(MAIN, jobs);
        main.jobs.as_mut().expect("jobs").fetched_at = 100;
        main.assets = Some(Fetched {
            data: mop_esi::character_data::OwnedAssets {
                assets: mop_core::stock::CharacterAssets {
                    character_id: MAIN_ID,
                    updated: Some(300),
                    assets: Vec::new(),
                },
                names: BTreeMap::new(),
            },
            fetched_at: 300,
            last_modified: Some(300),
            expires: None,
        });
        let delivered = [ResolvedAsset {
            character_id: MAIN_ID,
            asset: Asset {
                item_id: 3,
                type_id: 2454,
                location_id: P1,
                flag: Some("Hangar".to_string()),
                quantity: 5,
                singleton: false,
            },
            place: P1,
            counts_as_stock: true,
        }];
        let (running, _) = running_jobs(&[&main], &delivered, &recipes(1));
        assert!(
            running.is_empty(),
            "the job ended before the hangar copy, which holds its units"
        );
        let (running, _) = running_jobs(&[&main], &[], &recipes(1));
        assert_eq!(
            running,
            vec![run(501, MAIN_ID, 2454, 5, P1)],
            "a hangar copy without those units still counts a Ready job"
        );
        main.jobs.as_mut().expect("jobs").fetched_at = 400;
        let (running, _) = running_jobs(&[&main], &delivered, &recipes(1));
        assert_eq!(
            running,
            vec![run(501, MAIN_ID, 2454, 5, P1)],
            "job data newer than the hangar still counts a running job"
        );
    }

    #[test]
    fn overflowing_jobs_are_left_out_with_a_message() {
        let mut jobs = main_jobs();
        jobs.push(job(509, 1, Some(2454), 2, JobStatus::Active, P1));
        let main = character(MAIN, jobs);
        let alt = character(ALT, alt_jobs());
        let (running, messages) = running_jobs(&[&main, &alt], &assets(), &recipes(u64::MAX));
        assert_eq!(
            running,
            vec![
                run(501, MAIN_ID, 2454, u64::MAX, P2),
                run(506, MAIN_ID, 16670, 20_000, P1),
            ]
        );
        assert_eq!(
            messages,
            vec![
                "Job 503 is too large to count.".to_string(),
                "Job 509 is too large to count.".to_string(),
                "Job 601 is too large to count.".to_string(),
            ]
        );
    }

    #[test]
    fn character_id_that_does_not_fit_is_left_out() {
        let main = character(
            u64::MAX,
            vec![job(701, 1, Some(2454), 1, JobStatus::Active, P1)],
        );
        let (running, messages) = running_jobs(&[&main], &assets(), &recipes(1));
        assert!(running.is_empty());
        assert_eq!(messages, vec!["Job 701 is too large to count.".to_string()]);
    }

    #[test]
    fn missing_jobs_are_skipped() {
        let mut main = character(MAIN, Vec::new());
        main.jobs = None;
        let (running, messages) = running_jobs(&[&main], &assets(), &recipes(1));
        assert!(running.is_empty());
        assert!(messages.is_empty());
    }

    #[test]
    fn new_state_needs_refresh() {
        let state = ClaimsState::default();
        assert!(state.needs_refresh(&[[1, 0, 2, 0]]));
    }

    #[test]
    fn set_stores_key_and_clears_stale() {
        let mut state = ClaimsState::default();
        let mut notices = Vec::new();
        state.set(
            vec![[1, 0, 2, 0]],
            Vec::new(),
            BTreeMap::new(),
            Ok(Claims::default()),
            &mut notices,
        );
        assert!(!state.needs_refresh(&[[1, 0, 2, 0]]));
        assert!(state.needs_refresh(&[[1, 1, 2, 0]]));
        state.mark_stale();
        assert!(state.needs_refresh(&[[1, 0, 2, 0]]));
    }

    #[test]
    fn plan_reads_follow_their_key_and_mark_stale() {
        let mut state = ClaimsState::default();
        assert!(state.needs_plan_reads(&[[1, 10]]));
        state.set_plan_reads(vec![[1, 10]], Vec::new());
        assert!(!state.needs_plan_reads(&[[1, 10]]));
        assert!(state.needs_plan_reads(&[[1, 11]]));
        state.mark_stale();
        assert!(state.needs_plan_reads(&[[1, 10]]));
    }

    #[test]
    fn error_keeps_claims_and_reports_once() {
        let mut state = ClaimsState::default();
        let mut notices = Vec::new();
        let good = Claims {
            order: vec![11, 12],
            ..Claims::default()
        };
        state.set(
            vec![[1, 0, 2, 0]],
            Vec::new(),
            BTreeMap::new(),
            Ok(good),
            &mut notices,
        );
        state.set(
            vec![[1, 0, 2, 0]],
            Vec::new(),
            BTreeMap::new(),
            Err(ReserveError::OutOfRange),
            &mut notices,
        );
        state.set(
            vec![[1, 0, 2, 0]],
            Vec::new(),
            BTreeMap::new(),
            Err(ReserveError::OutOfRange),
            &mut notices,
        );
        assert_eq!(state.claims.order, vec![11, 12]);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].level, crate::status::Level::Error);
        assert_eq!(
            notices[0].text,
            "Could not work out plan reservations: number out of range"
        );
    }

    fn plan_of(store: &mut Store, product: TypeId, quantity: u64) -> i64 {
        let first = PlanProduct {
            type_id: product,
            quantity,
        };
        let record = crate::build::data::first_record(
            format!("Plan of {product}"),
            first,
            Default::default(),
            BTreeSet::new(),
        );
        store.create_plan(&record, 1).expect("the plan is saved")
    }

    fn open_store(dir: &tempfile::TempDir) -> Store {
        Store::open(&dir.path().join("user.sqlite"), 1)
            .expect("the store opens")
            .store
    }

    #[test]
    fn a_linked_product_job_counts_running_and_delivered() {
        let dir = tempfile::TempDir::new().expect("a temp folder");
        let mut store = open_store(&dir);
        let plan = plan_of(&mut store, 2454, 9);
        let main = character(MAIN, main_jobs());
        let links: BTreeMap<i64, i64> = [501, 503, 505, 506, 508]
            .into_iter()
            .map(|job| (job, plan))
            .collect();
        let linked = linked_jobs(&[&main], &links, &recipes(1));
        // 501 runs 1, 503 is ready with 5 and 505 is delivered with 1. The reaction makes a part,
        // not the product, and 508 makes something the plan does not hold.
        let made = made_by_plan(&mut store, &linked).expect("the jobs add up");
        assert_eq!(made, BTreeMap::from([(plan, BTreeMap::from([(2454, 7)]))]));
    }

    #[test]
    fn a_job_the_stockpile_counted_is_not_taken_off_again() {
        // The stockpile wants 9 and counts job 503 (5 units), so it is 4 short and its plan is for 4.
        let dir = tempfile::TempDir::new().expect("a temp folder");
        let mut store = open_store(&dir);
        let plan = plan_of(&mut store, 2454, 4);
        let main = character(MAIN, main_jobs());
        let counted = jobs_already_counted(
            &[&main],
            &BTreeSet::from([2454]),
            &BTreeSet::from([503]),
            &[],
            &recipes(1),
            &|_, _| true,
        );
        assert_eq!(counted, BTreeSet::from([503]));
        save_counted_jobs(&mut store, plan, &counted).expect("the jobs are saved");

        // Linking 503 afterwards leaves all 4 to build, and a job started later comes off.
        let mut jobs = main_jobs();
        jobs.push(job(510, 1, Some(2454), 3, JobStatus::Active, P1));
        let main = character(MAIN, jobs);
        let links = BTreeMap::from([(503, plan), (510, plan)]);
        let linked = linked_jobs(&[&main], &links, &recipes(1));
        let made = made_by_plan(&mut store, &linked).expect("the jobs add up");
        assert_eq!(made, BTreeMap::from([(plan, BTreeMap::from([(2454, 3)]))]));
    }

    #[test]
    fn a_delivered_job_counts_once_the_hangar_was_read_after_it() {
        let drones = BTreeSet::from([2454]);
        let none = BTreeSet::new();
        // Job 505 is delivered, linked to no plan; 503 still runs and the stockpile left it out.
        let mut jobs = main_jobs();
        for job in &mut jobs {
            job.end = 500;
            job.completed = Some(1_000);
        }
        let mut main = character(MAIN, jobs);
        let counted = |main: &CharacterData| {
            jobs_already_counted(&[main], &drones, &none, &[], &recipes(1), &|_, _| true)
        };
        let hangar = |at| {
            Some(Fetched {
                data: mop_esi::character_data::OwnedAssets {
                    assets: mop_core::stock::CharacterAssets {
                        character_id: MAIN_ID,
                        updated: None,
                        assets: Vec::new(),
                    },
                    names: BTreeMap::new(),
                },
                fetched_at: at,
                last_modified: None,
                expires: None,
            })
        };
        main.assets = hangar(999);
        assert_eq!(counted(&main), BTreeSet::new());
        main.assets = hangar(1_000);
        assert_eq!(counted(&main), BTreeSet::from([505]));
        // The copy EVE gave was made before the delivery, though it was fetched after it.
        if let Some(assets) = main.assets.as_mut() {
            assets.last_modified = Some(999);
        }
        assert_eq!(counted(&main), BTreeSet::new());
        main.assets = None;
        assert_eq!(counted(&main), BTreeSet::new());
        main.assets = hangar(1_000);
        // It made a drone, so a plan for something else is not concerned.
        let ships = BTreeSet::from([587]);
        let other = jobs_already_counted(&[&main], &ships, &none, &[], &recipes(1), &|_, _| true);
        assert_eq!(other, BTreeSet::new());
    }

    #[test]
    fn units_moved_out_of_an_uncounted_hangar_are_counted_and_units_left_there_are_not() {
        let drones = BTreeSet::from([2454]);
        let none = BTreeSet::new();
        // Two jobs delivered at P1, which the stockpile does not count: 3 units, then 5.
        let mut first = job(601, 1, Some(2454), 3, JobStatus::Delivered, P1);
        first.completed = Some(100);
        let mut last = job(602, 1, Some(2454), 5, JobStatus::Delivered, P1);
        last.completed = Some(200);
        let mut main = character(MAIN, vec![first, last]);
        main.assets = Some(Fetched {
            data: mop_esi::character_data::OwnedAssets {
                assets: mop_core::stock::CharacterAssets {
                    character_id: MAIN_ID,
                    updated: None,
                    assets: Vec::new(),
                },
                names: BTreeMap::new(),
            },
            fetched_at: 1_000,
            last_modified: None,
            expires: None,
        });
        for (left_at_p1, expected) in [
            (0, vec![601, 602]),
            (4, vec![601, 602]),
            (5, vec![601]),
            (7, vec![601]),
            (8, vec![]),
        ] {
            let mut held = assets();
            for asset in &mut held {
                asset.asset.type_id = 2454;
                asset.asset.quantity = left_at_p1;
            }
            let counted =
                jobs_already_counted(&[&main], &drones, &none, &held, &recipes(1), &|_, _| false);
            assert_eq!(
                counted,
                expected.into_iter().collect::<BTreeSet<i64>>(),
                "{left_at_p1} units left where they were delivered"
            );
        }
        // Eight assembled ones there are in use, so the jobs' own units have gone.
        let mut fitted = assets();
        for asset in &mut fitted {
            asset.asset.type_id = 2454;
            asset.asset.quantity = 8;
            asset.counts_as_stock = false;
        }
        let counted =
            jobs_already_counted(&[&main], &drones, &none, &fitted, &recipes(1), &|_, _| {
                false
            });
        assert_eq!(counted, BTreeSet::from([601, 602]));
    }

    #[test]
    fn the_counted_jobs_are_replaced_and_forgotten() {
        let dir = tempfile::TempDir::new().expect("a temp folder");
        let mut store = open_store(&dir);
        save_counted_jobs(&mut store, 3, &BTreeSet::from([501, 503])).expect("saved");
        assert_eq!(
            counted_jobs(&store, 3).expect("read"),
            BTreeSet::from([501, 503])
        );
        save_counted_jobs(&mut store, 3, &BTreeSet::from([510])).expect("saved");
        assert_eq!(
            counted_jobs(&store, 3).expect("read"),
            BTreeSet::from([510])
        );
        forget_counted_jobs(&mut store, 3).expect("forgotten");
        assert_eq!(counted_jobs(&store, 3).expect("read"), BTreeSet::new());
    }

    #[test]
    fn linked_jobs_that_do_not_fit_are_an_error() {
        let dir = tempfile::TempDir::new().expect("a temp folder");
        let mut store = open_store(&dir);
        let plan = plan_of(&mut store, 2454, 9);
        let main = character(MAIN, main_jobs());
        let links = BTreeMap::from([(501, plan), (505, plan)]);
        let linked = linked_jobs(&[&main], &links, &recipes(u64::MAX));
        assert_eq!(
            made_by_plan(&mut store, &linked),
            Err("the linked jobs do not fit the supported range".to_owned())
        );
    }
}
