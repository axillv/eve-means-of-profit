//! Everything the Build page shows, worked out when something it reads changes and kept between
//! frames. The page draws from [`PageData`] alone: nothing here runs while the page is only redrawn.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mop_core::buylist::LinePrice;
use mop_core::format::group_thousands;
use mop_core::industry::{JobSplit, RecipeBook, TypeId};
use mop_core::job_cost::JobCost;
use mop_core::make_or_buy::{Choice, Decision, Reason};
use mop_core::money::Money;
use mop_core::plan::{Plan, PlanProduct};
use mop_core::plan_cost::{CostParts, OutOfRange, PlanTotals, Valued, plan_totals, value_of};
use mop_core::reserve;
use mop_core::stock::{CharacterId, LocationId};
use mop_core::volume::Volume;
use mop_market::book::PriceRule;
use mop_sde::Sde;
use mop_sde::map::StarMap;
use mop_store::plans::PlanStage;
use mop_store::reservations::PlanStock;
use mop_store::{DefaultInventor, InventionChoice, PlanInventor, PlanRecord, PlanSummary};

use super::buy_list::{self, Bought};
use super::costs::{self, Costs, Holding, InventionShown};
use super::invention::InventorSource;
use super::prices::{self, Manual};
use super::sources::Sources;
use super::state::{self, Loaded, me_with, push_error, refresh_claims, type_name};
use super::tree::{self, Line, Uses};
use super::{stages, stock};
use crate::Shared;
use crate::claims::refresh_plan_reads;

/// An amount, and the names of what is not in it. With no amount nothing could be worked out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Figure {
    pub(crate) value: Option<Money>,
    /// What the amount leaves out, one line each. Empty when the amount is complete.
    pub(crate) missing: Vec<String>,
}

impl Figure {
    /// The figure, or no amount when something is missing and nothing was `counted`: a zero would
    /// read as free.
    fn or_none(mut self, counted: bool) -> Self {
        if !self.missing.is_empty() && !counted {
            self.value = None;
        }
        self
    }
}

/// The whole plan's money: what is left to do and what is already done count alike.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Economics {
    pub(crate) cost: Figure,
    pub(crate) sell: Figure,
    pub(crate) profit: Figure,
    /// The parts of the cost, for its hover.
    pub(crate) parts: CostParts,
}

impl Economics {
    /// No amounts, and the reason on each.
    fn unknown(reason: &str) -> Self {
        let figure = Figure {
            value: None,
            missing: vec![reason.to_owned()],
        };
        Self {
            cost: figure.clone(),
            sell: figure.clone(),
            profit: figure,
            parts: CostParts::default(),
        }
    }
}

/// One plan of the Plans list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlanRow {
    pub(crate) id: i64,
    pub(crate) name: String,
    pub(crate) stage: PlanStage,
    /// The stage the player picked, `None` while it follows the game.
    pub(crate) stage_override: Option<PlanStage>,
    pub(crate) reserves: bool,
}

/// One product of the plan on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Product {
    pub(crate) type_id: TypeId,
    pub(crate) name: String,
    pub(crate) quantity: u64,
    /// The units the linked jobs make or have made.
    pub(crate) made: u64,
}

/// Why a part is built or bought, in the words of the Reason column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Why {
    Product,
    /// The other way costs this many whole percent more; 0 means under one.
    Cheaper(u64),
    /// The player's choice, against what is cheaper.
    ByYou,
    /// Nobody's choice, but this many whole percent over the other way; 0 means under one.
    Dearer(u64),
    /// Any other single reason.
    Word(String),
}

/// The two ways to get a part.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Ways {
    pub(crate) materials: Option<Money>,
    pub(crate) job: Option<Money>,
    /// The invention cost inside `build`, per unit; only a product's build cost holds one.
    pub(crate) invention: Option<Money>,
    pub(crate) build: Option<Money>,
    pub(crate) buy: Option<Money>,
    /// The cost of building the decision's quantity, less the value of the spare units.
    pub(crate) build_total: Option<Money>,
    /// The cost of buying the decision's quantity.
    pub(crate) buy_total: Option<Money>,
    /// The units that building the decision's quantity makes over it.
    pub(crate) spare: u64,
    /// What those spare units are worth on the market.
    pub(crate) spare_value: Option<Money>,
    /// What keeps the part from being costed, for the hover.
    pub(crate) note: Option<String>,
}

/// The invention of one built part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PartInvention {
    pub(crate) choice: InventionChoice,
    pub(crate) decryptor: Option<String>,
    pub(crate) shown: InventionShown,
}

/// One row of the Parts table.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts of one row, each shown on its own"
)]
pub(crate) struct PartRow {
    /// Names the row's place in the tree.
    pub(crate) key: u64,
    /// The units this place takes of `need`.
    pub(crate) share: u64,
    /// Who takes the type, most first, when more than one part or product does.
    pub(crate) split: Arc<[(String, u64)]>,
    pub(crate) type_id: TypeId,
    pub(crate) name: String,
    pub(crate) depth: u32,
    pub(crate) product: bool,
    pub(crate) built: bool,
    /// Whether the player can switch between building and buying it.
    pub(crate) can_switch: bool,
    /// Whether it is a reaction that waits for a reactions facility.
    pub(crate) needs_reactions: bool,
    pub(crate) by_you: bool,
    /// Whether the other way is cheaper.
    pub(crate) against: bool,
    pub(crate) why: Why,
    pub(crate) ways: Ways,
    pub(crate) need: u64,
    pub(crate) own: u64,
    /// The units of `own` that come from linked jobs.
    pub(crate) running: u64,
    /// The units left to build, or to buy.
    pub(crate) left: u64,
    pub(crate) runs: u64,
    pub(crate) jobs: Option<JobSplit>,
    pub(crate) spare: u64,
    /// What the plan's spare units are worth on the market; `None` without spare units or a price.
    pub(crate) spare_value: Option<Money>,
    /// What the jobs left to run cost, by its parts.
    pub(crate) job_cost: Option<JobCost>,
    /// The ME it is built at; `None` for a bought part and a reaction.
    pub(crate) me: Option<u8>,
    pub(crate) invention: Option<PartInvention>,
}

/// One row of the Buy list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BuyRow {
    pub(crate) type_id: TypeId,
    pub(crate) name: String,
    pub(crate) need: u64,
    pub(crate) own: u64,
    pub(crate) buy: u64,
    pub(crate) price: LinePrice,
    /// The cost of the units to buy, `None` when it is not known.
    pub(crate) cost: Option<Money>,
    pub(crate) volume: Option<Volume>,
    pub(crate) live: Option<Money>,
    /// When the live price was published.
    pub(crate) live_at: Option<i64>,
    pub(crate) typed: Option<Manual>,
    /// Why there is no price.
    pub(crate) missing: Option<&'static str>,
}

/// What the plan's buy list adds up to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BuyTotals {
    pub(crate) volume: Volume,
    pub(crate) cost: Money,
    pub(crate) freight: Money,
    pub(crate) collateral: Money,
    /// The names of the lines with no price or volume, and what else is not counted.
    pub(crate) missing: Vec<String>,
    /// How many lines are left to buy.
    pub(crate) lines: usize,
    pub(crate) multibuy: String,
}

/// One facility the plan can use: its id, its name and what it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FacilityOption {
    pub(crate) id: i64,
    pub(crate) name: String,
    pub(crate) detail: String,
}

/// One freight service on the plan's route, with its charge or why it cannot carry the cargo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ServiceOption {
    pub(crate) id: i64,
    pub(crate) name: String,
    pub(crate) charge: Result<Money, String>,
    /// One line per contract: its volume, collateral and charge.
    pub(crate) contracts: Vec<String>,
}

/// What the Freight chip shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FreightChoice {
    pub(crate) routes: Vec<(i64, String)>,
    pub(crate) route: Option<i64>,
    pub(crate) services: Vec<ServiceOption>,
    /// The picked service, `None` for the cheapest.
    pub(crate) service: Option<i64>,
    /// The service that is charged, by its place in `services`.
    pub(crate) charged: Option<usize>,
    pub(crate) top_up: bool,
}

/// One T2 item of the plan's Skills popover: who invents it and the chance that uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct T2ItemChoice {
    pub(crate) type_id: TypeId,
    pub(crate) name: String,
    /// The runs the plan builds of it, shown as ×count.
    pub(crate) quantity: u64,
    /// The inventor's name, or `Typed` when the Typed fallback skills are used.
    pub(crate) inventor: String,
    /// The character whose own skills apply, when one does.
    pub(crate) character_id: Option<u64>,
    /// Where the inventor came from.
    pub(crate) source: InventorSource,
    /// The plan item's own inventor row, `None` when it follows the app default.
    pub(crate) picked: Option<PlanInventor>,
    /// The chance per attempt with a percent sign, or `None` when it cannot be worked out.
    pub(crate) chance: Option<String>,
    /// The three invention skills in science1, science2, encryption order and their levels.
    pub(crate) levels: Vec<(String, u8)>,
}

/// What the Skills chip shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SkillsChoice {
    /// Every T2 part the plan builds, in type id order.
    pub(crate) items: Vec<T2ItemChoice>,
    /// The app's default inventor, for the picker's Default inventor detail.
    pub(crate) default_inventor: DefaultInventor,
    /// The default inventor as the picker shows it.
    pub(crate) default_detail: String,
    /// The named characters the picker offers, already marked `(not logged in)` when needed.
    pub(crate) characters: Vec<(u64, String)>,
}

/// The plan on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Shown {
    pub(crate) id: i64,
    pub(crate) name: String,
    pub(crate) stage: PlanStage,
    pub(crate) stage_override: Option<PlanStage>,
    pub(crate) price_rule: PriceRule,
    pub(crate) products: Vec<Product>,
    /// Why there are no parts and no buy list, in words for the player.
    pub(crate) error: Option<String>,
    pub(crate) economics: Economics,
    pub(crate) parts: Vec<PartRow>,
    /// The job cost of what is left to build.
    pub(crate) job_cost: Figure,
    /// The fees of the invention jobs, `None` when the plan invents nothing.
    pub(crate) invention_fees: Option<Figure>,
    /// Whether any row's choice differs from what is cheaper.
    pub(crate) can_reset: bool,
    pub(crate) buy: Vec<BuyRow>,
    pub(crate) buy_totals: BuyTotals,
    pub(crate) manufacturing: Option<i64>,
    pub(crate) reactions: Option<i64>,
    pub(crate) freight: FreightChoice,
    pub(crate) stock: stock::StockChoice,
    pub(crate) skills: SkillsChoice,
    /// The ME of every built part that has one, products first.
    pub(crate) blueprints: Vec<(TypeId, String, u8)>,
}

/// What the page data is worked out from. Any change works it out again.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Key {
    store_revision: u64,
    store_data_version: u64,
    stock_revision: u64,
    characters: Vec<(u64, u64)>,
    published_at: Option<i64>,
    industry: (Option<i64>, Option<i64>),
    sde_build: Option<u64>,
    selected: Option<i64>,
    /// Orders end with the clock, so the page loads again every hour.
    hour: i64,
}

impl Key {
    /// The key of a load that began at `entry`. Stages the load itself moved are already in the rows
    /// and ask for no second load. The market file and the store's other writers belong to other
    /// threads, so what they changed during the load may have been missed and is loaded next.
    fn loaded_from(self, entry: &Key) -> Key {
        Key {
            published_at: entry.published_at,
            store_data_version: entry.store_data_version,
            ..self
        }
    }
}

/// What is read from the game data once per build of it.
#[derive(Default)]
pub(crate) struct Game {
    build: Option<u64>,
    pub(crate) recipes: Arc<RecipeBook>,
    pub(crate) star: Option<Arc<StarMap>>,
    /// Every decryptor and its name, by name.
    pub(crate) decryptors: Vec<(TypeId, String)>,
}

impl Game {
    /// Reads the game data again when its build changed.
    pub(crate) fn refresh(&mut self, cx: &mut Shared) {
        let Some(sde) = cx.sde.as_ref() else {
            *self = Self::default();
            return;
        };
        let build = sde.build().ok().map(|build| build.number);
        if build.is_some() && self.build == build {
            return;
        }
        self.build = build;
        match sde.recipe_book() {
            Ok(book) => self.recipes = Arc::new(book),
            Err(error) => push_error(
                &mut cx.notices,
                format!("Could not read the recipes: {error}"),
            ),
        }
        self.star = match sde.star_map() {
            Ok(star) => Some(Arc::new(star)),
            Err(error) => {
                push_error(&mut cx.notices, format!("Could not read the map: {error}"));
                None
            }
        };
        self.decryptors = match sde.decryptors() {
            Ok(list) => list
                .into_iter()
                .map(|decryptor| {
                    let id = decryptor.type_id;
                    (id, type_name(id, Some(sde), &mut cx.notices))
                })
                .collect(),
            Err(error) => {
                push_error(
                    &mut cx.notices,
                    format!("Could not read the decryptors: {error}"),
                );
                Vec::new()
            }
        };
        self.decryptors.sort_by(|a, b| a.1.cmp(&b.1));
    }
}

/// Everything the page shows.
#[derive(Default)]
pub(crate) struct PageData {
    pub(crate) plans: Vec<PlanRow>,
    pub(crate) shown: Option<Shown>,
    /// Why the plans could not be read.
    pub(crate) failed: bool,
    pub(crate) manufacturing_options: Vec<FacilityOption>,
    pub(crate) reaction_options: Vec<FacilityOption>,
    pub(crate) game: Game,
    /// The profit of each plan, worked out when the Plans list opens.
    profits: BTreeMap<i64, Figure>,
    /// How many times the page was worked out.
    pub(crate) loads: u64,
    key: Option<Key>,
}

impl PageData {
    /// Works the page out again when anything it reads changed. `selected` is the plan on screen;
    /// it is cleared when that plan is no longer saved.
    pub(crate) fn ensure(&mut self, selected: &mut Option<i64>, cx: &mut Shared) {
        let entry = current_key(cx, *selected);
        if self.key.as_ref() == Some(&entry) {
            return;
        }
        // A count of loads cannot reach the top of u64 in the life of a window.
        self.loads = self.loads.saturating_add(1);
        self.profits.clear();
        self.game.refresh(cx);
        refresh_claims(cx);
        let summaries = self.read_plans(cx);
        if selected.is_some_and(|id| !summaries.iter().any(|plan| plan.id == id)) {
            *selected = None;
        }
        let sources = Sources::read(cx, &self.game);
        self.manufacturing_options =
            sources.options(cx, mop_core::industry::Activity::Manufacturing);
        self.reaction_options = sources.options(cx, mop_core::industry::Activity::Reaction);
        self.shown = selected.and_then(|id| {
            let summary = summaries.iter().find(|plan| plan.id == id)?;
            let loaded = state::load(id, &self.game.recipes, cx)?;
            Some(show_plan(summary, &loaded, &sources, &self.game, cx))
        });
        self.key = Some(current_key(cx, *selected).loaded_from(&entry));
    }

    /// The plans in list order, with their stages brought up to date.
    fn read_plans(&mut self, cx: &mut Shared) -> Vec<PlanSummary> {
        let read = cx.store.plans().and_then(|plans| {
            refresh_plan_reads(cx, &plans)?;
            Ok(plans)
        });
        let mut plans = match read {
            Ok(plans) => plans,
            Err(error) => {
                push_error(
                    &mut cx.notices,
                    format!("Could not read the plans: {error}"),
                );
                self.failed = true;
                self.plans.clear();
                return Vec::new();
            }
        };
        self.failed = false;
        let reserving = match cx.store.reserving_plans() {
            Ok(ids) => ids,
            Err(error) => {
                push_error(
                    &mut cx.notices,
                    format!("Could not read the reserving plans: {error}"),
                );
                Vec::new()
            }
        };
        stages::advance(&mut plans, &self.game.recipes, cx);
        self.plans = plans
            .iter()
            .map(|plan| PlanRow {
                id: plan.id,
                name: plan.name.clone(),
                stage: plan.effective_stage(),
                stage_override: plan.stage_override,
                reserves: reserving.contains(&plan.id),
            })
            .collect();
        plans
    }

    /// The profit of one plan, worked out once per load.
    pub(crate) fn profit(&mut self, id: i64, cx: &mut Shared) -> Figure {
        if let Some(shown) = self.shown.as_ref().filter(|shown| shown.id == id) {
            return shown.economics.profit.clone();
        }
        if let Some(kept) = self.profits.get(&id) {
            return kept.clone();
        }
        let sources = Sources::read(cx, &self.game);
        let figure = state::load(id, &self.game.recipes, cx)
            .map(|loaded| economics(&loaded, &sources, cx).profit)
            .unwrap_or_default();
        self.profits.insert(id, figure.clone());
        figure
    }
}

fn current_key(cx: &Shared, selected: Option<i64>) -> Key {
    let mut characters: BTreeMap<u64, u64> = BTreeMap::new();
    for character in cx.session.characters() {
        characters.insert(character.id, cx.session.revision(character.id));
    }
    for owned in cx.session.stock().iter() {
        if let Ok(id) = u64::try_from(owned.character_id) {
            characters
                .entry(id)
                .or_insert_with(|| cx.session.revision(id));
        }
    }
    Key {
        store_revision: cx.store.revision(),
        store_data_version: cx.store.data_version(),
        stock_revision: cx.session.stock_revision(),
        characters: characters.into_iter().collect(),
        published_at: cx.market.published_at(),
        industry: (
            cx.industry.systems.as_ref().map(|data| data.fetched_at),
            cx.industry.prices.as_ref().map(|data| data.fetched_at),
        ),
        sde_build: cx
            .sde
            .as_ref()
            .and_then(|sde| sde.build().ok())
            .map(|build| build.number),
        selected,
        hour: (cx.clock)().div_euclid(3_600),
    }
}

/// One plan worked out: its steps, its costs and its buy list.
pub(crate) struct Worked {
    pub(crate) plan: Plan,
    /// The units of each material every built part takes.
    pub(crate) uses: Uses,
    pub(crate) costs: Costs,
    pub(crate) bought: Bought,
}

/// Works out the plan of `loaded`. The error is the one line that says why there is none.
pub(crate) fn work(
    loaded: &Loaded,
    sources: &Sources,
    holding: Holding<'_>,
    cx: &mut Shared,
) -> Result<Worked, String> {
    let (plan, uses) = state::plan_and_uses(loaded, sources, cx)?;
    let now = (cx.clock)();
    let costs = costs::compute(loaded, sources, &plan, holding, cx);
    let lines = costs::counted_lines(&costs.inventions);
    let bought = buy_list::work(
        loaded,
        sources,
        &plan,
        &lines,
        &costs.inventions.left_out,
        cx,
        now,
    )?;
    Ok(Worked {
        plan,
        uses,
        costs,
        bought,
    })
}

fn show_plan(
    summary: &PlanSummary,
    loaded: &Loaded,
    sources: &Sources,
    game: &Game,
    cx: &mut Shared,
) -> Shown {
    let record = &loaded.record;
    let products = loaded
        .products
        .iter()
        .map(|product| Product {
            type_id: product.type_id,
            name: type_name(product.type_id, cx.sde.as_ref(), &mut cx.notices),
            quantity: product.quantity,
            made: loaded
                .made
                .get(&product.type_id)
                .copied()
                .unwrap_or(0)
                .min(product.quantity),
        })
        .collect();
    let mut shown = Shown {
        id: summary.id,
        name: record.name.clone(),
        stage: summary.effective_stage(),
        stage_override: summary.stage_override,
        price_rule: record.price_rule,
        products,
        error: None,
        economics: Economics::default(),
        parts: Vec::new(),
        job_cost: Figure::default(),
        invention_fees: None,
        can_reset: false,
        buy: Vec::new(),
        buy_totals: BuyTotals::default(),
        manufacturing: record.manufacturing,
        reactions: record.reactions,
        freight: sources.freight_choice(record, None, cx),
        stock: stock::choice(loaded, cx),
        skills: skills_choice(None, &loaded.plan_inventors, sources, cx),
        blueprints: Vec::new(),
    };
    let worked = match work(loaded, sources, Holding::Plan, cx) {
        Ok(worked) => worked,
        Err(error) => {
            shown.economics = Economics::unknown(&error);
            shown.error = Some(error);
            return shown;
        }
    };
    shown.economics = if loaded.made.is_empty() {
        add_up(loaded, sources, &worked, &worked, cx)
    } else {
        economics(loaded, sources, cx)
    };
    shown.parts = part_rows(loaded, sources, game, &worked, cx);
    shown.can_reset = shown.parts.iter().any(|row| row.against);
    shown.blueprints = blueprints(&shown.parts);
    shown.job_cost = job_figure(&worked, cx).or_none(worked.costs.jobs.values().any(Result::is_ok));
    let any_fee = worked
        .costs
        .inventions
        .parts
        .values()
        .any(|shown| matches!(shown, InventionShown::Counted { fee_note: None, .. }));
    shown.invention_fees = fees_figure(&worked.costs, cx).map(|fees| fees.or_none(any_fee));
    shown.freight = sources.freight_choice(record, Some(&worked.bought), cx);
    shown.stock.set_unused(&worked.plan.unused_stock, cx);
    shown.skills = skills_choice(Some(&worked.costs), &loaded.plan_inventors, sources, cx);
    let (rows, totals) = buy_rows(worked.bought);
    shown.buy = rows;
    shown.buy_totals = totals;
    shown
}

/// The whole plan's money. What the linked jobs already took is valued at today's prices like stock,
/// and only what is still to buy is charged freight, so a job that takes owned materials does not move
/// the profit. A part it takes that the plan builds is costed as built again: what it was is gone.
pub(crate) fn economics(loaded: &Loaded, sources: &Sources, cx: &mut Shared) -> Economics {
    let whole = Loaded {
        made: BTreeMap::new(),
        ..loaded.clone()
    };
    let worked = match work(&whole, sources, Holding::Plan, cx) {
        Ok(worked) => worked,
        Err(reason) => return Economics::unknown(&reason),
    };
    if loaded.made.is_empty() {
        return add_up(&whole, sources, &worked, &worked, cx);
    }
    match work(loaded, sources, Holding::Plan, cx) {
        Ok(left) => add_up(&whole, sources, &worked, &left, cx),
        Err(reason) => Economics::unknown(&reason),
    }
}

/// What the plan's products sell for on the market. A typed price is what the player pays, not what a
/// product sells for, so it is not read here.
fn sold_value(loaded: &Loaded, sources: &Sources) -> Result<Valued, OutOfRange> {
    let rule = loaded.record.price_rule;
    let sell_prices = costs::market_prices(
        sources,
        rule,
        loaded.products.iter().map(|product| product.type_id),
    );
    let units = loaded
        .products
        .iter()
        .map(|product| (product.type_id, product.quantity));
    value_of(units, &sell_prices)
}

/// What the jobs of `plan` make over what it needs, at market prices. A spare unit without a price
/// is worth nothing.
fn leftover_value(plan: &Plan, sources: &Sources, rule: PriceRule) -> Result<Valued, OutOfRange> {
    let spare_prices =
        costs::market_prices(sources, rule, plan.steps.iter().map(|step| step.type_id));
    let spare = plan.steps.iter().map(|step| (step.type_id, step.spare));
    value_of(spare, &spare_prices)
}

/// Adds up `worked`, the whole plan, of which `left` is still to do.
fn add_up(
    loaded: &Loaded,
    sources: &Sources,
    worked: &Worked,
    left: &Worked,
    cx: &mut Shared,
) -> Economics {
    const RANGE: &str = "the amounts do not fit the supported range";
    let to_buy: BTreeMap<TypeId, u64> = left
        .bought
        .list
        .rows
        .iter()
        .map(|row| (row.type_id, row.to_buy))
        .collect();
    let rule = loaded.record.price_rule;
    let price_of = |type_id: TypeId| {
        loaded
            .typed
            .get(&type_id)
            .map(|typed| typed.per_unit)
            .or_else(|| prices::live(&sources.held, type_id, rule).map(|live| live.per_unit))
    };
    let sold = sold_value(loaded, sources);
    let used: Vec<(TypeId, u64)> = worked
        .plan
        .steps
        .iter()
        .map(|step| (step.type_id, step.from_stock))
        .chain(
            worked
                .bought
                .list
                .rows
                .iter()
                // Whatever is not to buy any more came from stock, or went into a job that did.
                .map(|row| {
                    let still = to_buy.get(&row.type_id).copied().unwrap_or(0);
                    // A floor at 0 is meant here: a line can need less in all than is left to buy
                    // once stock went to another line, and then none of it came from stock.
                    (row.type_id, row.needed.saturating_sub(still))
                }),
        )
        .collect();
    let used_prices: BTreeMap<TypeId, Money> = used
        .iter()
        .filter_map(|(type_id, _)| Some((*type_id, price_of(*type_id)?)))
        .collect();
    let held = value_of(used, &used_prices);
    let leftover = leftover_value(&worked.plan, sources, rule);
    let jobs = job_figure(worked, cx);
    let fees = fees_figure(&worked.costs, cx).unwrap_or(Figure {
        value: Some(Money::ZERO),
        missing: Vec::new(),
    });
    let (Ok(sold), Ok(held), Ok(leftover)) = (sold, held, leftover) else {
        return Economics::unknown(RANGE);
    };
    let mut name = |type_id: TypeId| type_name(type_id, cx.sde.as_ref(), &mut cx.notices);
    let mut missing: Vec<String> = left.bought.missing.clone();
    for type_id in &held.unpriced {
        let line = format!("{}: no price", name(*type_id));
        if !missing.contains(&line) {
            missing.push(line);
        }
    }
    for line in jobs.missing.iter().chain(&fees.missing) {
        if !missing.contains(line) {
            missing.push(line.clone());
        }
    }
    let sell_missing: Vec<String> = sold
        .unpriced
        .iter()
        .map(|type_id| format!("{}: no price", name(*type_id)))
        .collect();
    let (Some(job_total), Some(fee_total)) = (jobs.value, fees.value) else {
        return Economics::unknown(jobs.missing.first().map_or(RANGE, String::as_str));
    };
    let parts = CostParts {
        to_buy: left.bought.list.value,
        freight: left.bought.delivered.freight,
        jobs: job_total,
        invention: fee_total,
        from_stock: held.value,
        leftover: leftover.value,
    };
    let Ok(PlanTotals { cost, sell, profit }) = plan_totals(&parts, sold.value) else {
        return Economics::unknown(RANGE);
    };
    // Without any price for the products there is nothing to compare the cost with.
    let sellable = sold.unpriced.len() < loaded.products.len();
    let mut all_missing = missing.clone();
    all_missing.extend(sell_missing.iter().cloned());
    Economics {
        cost: Figure {
            value: Some(cost),
            missing,
        },
        sell: Figure {
            value: sellable.then_some(sell),
            missing: sell_missing,
        },
        profit: Figure {
            value: sellable.then_some(profit),
            missing: all_missing,
        },
        parts,
    }
}

/// The job cost of what is left to build, and the steps it leaves out.
fn job_figure(worked: &Worked, cx: &mut Shared) -> Figure {
    let costs = &worked.costs;
    if let Some(error) = &costs.error {
        return Figure {
            value: None,
            missing: vec![error.clone()],
        };
    }
    if costs.pending {
        return Figure {
            value: Some(Money::ZERO),
            missing: vec![format!("Job cost: {}", costs::NOT_LOADED)],
        };
    }
    let mut missing = Vec::new();
    let (value, incomplete) = costs.total();
    if incomplete {
        for step in &worked.plan.steps {
            let line = match costs.jobs.get(&step.type_id) {
                Some(Err(message)) => format!("Job cost: {message}"),
                Some(Ok(cost)) if !cost.missing_prices.is_empty() => {
                    let name = type_name(step.type_id, cx.sde.as_ref(), &mut cx.notices);
                    format!("{name}: job cost incomplete")
                }
                _ => continue,
            };
            if !missing.contains(&line) {
                missing.push(line);
            }
        }
    }
    Figure { value, missing }
}

/// The fees of every invention job the plan needs, `None` when it invents nothing.
fn fees_figure(costs: &Costs, cx: &mut Shared) -> Option<Figure> {
    let mut any = false;
    let mut value = Some(Money::ZERO);
    let mut missing = Vec::new();
    for (type_id, shown) in &costs.inventions.parts {
        match shown {
            InventionShown::Not => {}
            InventionShown::Unavailable(reason) => {
                any = true;
                let name = type_name(*type_id, cx.sde.as_ref(), &mut cx.notices);
                missing.push(format!("{name}: {reason}"));
            }
            InventionShown::Counted {
                numbers,
                fee,
                fee_note,
                ..
            } => {
                any = true;
                if let Some(note) = fee_note {
                    let name = type_name(*type_id, cx.sde.as_ref(), &mut cx.notices);
                    missing.push(format!("{name}: invention {note}"));
                }
                value = value
                    .and_then(|sum| sum.checked_add(fee.checked_mul_qty(numbers.need.attempts)?));
            }
        }
    }
    any.then_some(Figure { value, missing })
}

fn part_rows(
    loaded: &Loaded,
    sources: &Sources,
    game: &Game,
    worked: &Worked,
    cx: &mut Shared,
) -> Vec<PartRow> {
    let linked = linked_units(loaded, cx);
    let spare_prices = costs::market_prices(
        sources,
        loaded.record.price_rule,
        worked.plan.steps.iter().map(|step| step.type_id),
    );
    // Everything but the place is the type's own, so it is worked out once per type.
    let mut types: BTreeMap<TypeId, PartRow> = BTreeMap::new();
    let mut rows = Vec::new();
    for line in tree::tree(
        &worked.plan,
        &worked.uses,
        &sources.recipes,
        &loaded.products,
    ) {
        let row = types.entry(line.type_id).or_insert_with(|| PartRow {
            spare_value: line
                .step
                .filter(|step| step.spare > 0)
                .and_then(|step| spare_prices.get(&step.type_id)?.checked_mul_qty(step.spare)),
            split: split(line.type_id, loaded, worked, cx),
            ..part_row(&line, &linked, loaded, game, worked, cx)
        });
        rows.push(PartRow {
            key: line.key,
            share: line.share,
            depth: line.depth,
            ..row.clone()
        });
    }
    rows
}

/// Who takes `type_id` and how many of the plan's need: each built part that uses it, and the plan
/// itself when it is a product. Most first; empty when only one takes it.
fn split(
    type_id: TypeId,
    loaded: &Loaded,
    worked: &Worked,
    cx: &mut Shared,
) -> Arc<[(String, u64)]> {
    // The parts of a need add up to it, so the sums stay in range.
    let mut takers: BTreeMap<TypeId, u64> = BTreeMap::new();
    for (consumer, materials) in &worked.uses {
        for &(material, units) in materials {
            if material == type_id && units > 0 {
                let sum = takers.entry(*consumer).or_insert(0);
                *sum = sum.saturating_add(units);
            }
        }
    }
    let asked = loaded
        .products
        .iter()
        .filter(|product| product.type_id == type_id)
        .fold(0_u64, |sum, product| sum.saturating_add(product.quantity));
    if takers.len() + usize::from(asked > 0) < 2 {
        return Arc::from([]);
    }
    let mut split: Vec<(String, u64)> = takers
        .into_iter()
        .map(|(consumer, units)| {
            let name = type_name(consumer, cx.sde.as_ref(), &mut cx.notices);
            (name, units)
        })
        .collect();
    if asked > 0 {
        split.push(("Plan product".to_owned(), asked));
    }
    split.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Arc::from(split)
}

/// The units of the plan's linked jobs, by item: its parts' and its products'.
fn linked_units(loaded: &Loaded, cx: &mut Shared) -> BTreeMap<TypeId, u64> {
    let assigned = reserve::assigned_to(loaded.id, &cx.claims.running, &cx.claims.assignments);
    let mut linked = match assigned {
        Ok(assigned) => assigned,
        Err(error) => {
            push_error(
                &mut cx.notices,
                format!("Could not work out plan reservations: {error}"),
            );
            BTreeMap::new()
        }
    };
    // A product takes only what counts for it; a job its stockpile counted already is not in it.
    for product in &loaded.products {
        linked.remove(&product.type_id);
    }
    linked.extend(
        loaded
            .made
            .iter()
            .map(|(type_id, units)| (*type_id, *units)),
    );
    linked
}

fn part_row(
    line: &Line<'_>,
    linked: &BTreeMap<TypeId, u64>,
    loaded: &Loaded,
    game: &Game,
    worked: &Worked,
    cx: &mut Shared,
) -> PartRow {
    let type_id = line.type_id;
    let record = &loaded.record;
    let product = is_product(&loaded.products, type_id);
    let reaction = line
        .recipe
        .is_some_and(|recipe| recipe.activity == mop_core::industry::Activity::Reaction);
    let needs_reactions = reaction && record.reactions.is_none();
    let (need, own, left, runs, jobs, spare) = match (line.step, line.buy) {
        (Some(step), _) => (
            step.needed,
            step.from_stock,
            step.to_build,
            step.runs,
            Some(step.jobs),
            step.spare,
        ),
        (None, Some(buy)) => (buy.needed, buy.from_stock, buy.to_buy, 0, None, 0),
        (None, None) => (0, 0, 0, 0, None, 0),
    };
    let switched = loaded.by_you.contains(&type_id);
    let (why, against) = why(line, product, switched, worked, cx.sde.as_ref());
    let invention = worked.costs.inventions.parts.get(&type_id).map(|shown| {
        let choice = loaded.invention.get(&type_id).copied().unwrap_or_default();
        PartInvention {
            choice,
            decryptor: choice.decryptor.and_then(|id| {
                game.decryptors
                    .iter()
                    .find(|(listed, _)| *listed == id)
                    .map(|(_, name)| name.clone())
            }),
            shown: shown.clone(),
        }
    });
    PartRow {
        key: line.key,
        share: line.share,
        split: Arc::from([]),
        type_id,
        name: type_name(type_id, cx.sde.as_ref(), &mut cx.notices),
        depth: line.depth,
        product,
        built: line.step.is_some(),
        can_switch: !product && line.recipe.is_some() && (line.step.is_some() || !needs_reactions),
        needs_reactions,
        by_you: matches!(why, Why::ByYou),
        against,
        why,
        ways: ways(line, worked),
        need,
        own,
        running: linked.get(&type_id).copied().unwrap_or(0).min(own),
        left,
        runs,
        jobs,
        spare,
        spare_value: None,
        job_cost: worked
            .costs
            .jobs
            .get(&type_id)
            .and_then(|outcome| outcome.as_ref().ok())
            .map(|step| step.cost.clone())
            .filter(|cost| cost.total != Money::ZERO),
        me: match (line.recipe, line.step) {
            (Some(recipe), Some(_)) if !reaction => Some(me_with(
                record,
                type_id,
                recipe.made_by_invention,
                &loaded.copy_mes,
            )),
            _ => None,
        },
        invention,
    }
}

/// Whether a type is one of the plan's products.
pub(crate) fn is_product(products: &[PlanProduct], type_id: TypeId) -> bool {
    products.iter().any(|product| product.type_id == type_id)
}

/// The Reason of a row, and whether the other way is cheaper. `switched` is whether the player picked
/// the row's side.
fn why(
    line: &Line<'_>,
    product: bool,
    switched: bool,
    worked: &Worked,
    sde: Option<&Sde>,
) -> (Why, bool) {
    if product {
        // A product is always built, so it is never held against the player's choice.
        let why = worked
            .costs
            .decisions
            .get(&line.type_id)
            .map_or(Why::Product, |decision| {
                let both = decision.build_total.is_some() && decision.buy_total.is_some();
                if both && invention_uncounted(line.type_id, worked) {
                    Why::Word("No invention".to_owned())
                } else {
                    compared(decision)
                }
            });
        return (why, false);
    }
    if line.recipe.is_none() {
        return (Why::Word(kind_word(line.type_id, sde)), false);
    }
    let Some(decision) = worked.costs.decisions.get(&line.type_id) else {
        let word = if worked.costs.pending {
            costs::PENDING
        } else if worked.costs.error.is_some() {
            "No price"
        } else {
            "In stock"
        };
        return (Why::Word(word.to_owned()), false);
    };
    // Without a facility nothing was compared, so neither side is the player's against the other.
    if matches!(decision.reason, Reason::NoFacility(_)) {
        return (tree::reason(decision), false);
    }
    let built = line.step.is_some();
    let agrees = match decision.choice {
        Choice::Build => built,
        Choice::Buy => !built,
        Choice::Unknown => return (Why::Word("No price".to_owned()), false),
    };
    if !agrees {
        let why = if switched {
            Why::ByYou
        } else {
            tree::against(decision)
        };
        return (why, true);
    }
    (tree::reason(decision), false)
}

/// Whether a type is invented and some of what that costs could not be counted.
fn invention_uncounted(type_id: TypeId, worked: &Worked) -> bool {
    matches!(
        worked.costs.inventions.parts.get(&type_id),
        Some(
            InventionShown::Unavailable(_)
                | InventionShown::Counted {
                    fee_note: Some(_),
                    ..
                }
        )
    )
}

/// How building a product compares with buying it.
fn compared(decision: &Decision) -> Why {
    match (decision.choice, &decision.reason) {
        (Choice::Buy, Reason::Cheaper) => tree::against(decision),
        _ => tree::reason(decision),
    }
}

/// What an item without a recipe is, in one or two words.
fn kind_word(type_id: TypeId, sde: Option<&Sde>) -> String {
    let word = || {
        let sde = sde?;
        let item = sde.item(type_id).ok().flatten()?;
        let category = sde.category_name(item.category_id).ok().flatten()?;
        if category.starts_with("Planetary") {
            return Some("Planetary".to_owned());
        }
        sde.group_name(item.group_id).ok().flatten()
    };
    word().unwrap_or_else(|| "No recipe".to_owned())
}

/// What a part costs built and bought, per unit and in all, from the decision's totals.
fn ways(line: &Line<'_>, worked: &Worked) -> Ways {
    let note = worked.costs.messages.get(&line.type_id).cloned();
    let Some(decision) = worked.costs.decisions.get(&line.type_id) else {
        return Ways {
            note,
            ..Ways::default()
        };
    };
    let per_unit = |total: Money| total.checked_div_qty(decision.quantity);
    let extra = worked
        .costs
        .extra
        .get(&line.type_id)
        .copied()
        .unwrap_or(Money::ZERO);
    let spare_value = decision.spare_value.unwrap_or(Money::ZERO);
    let materials_total = decision
        .job_total
        .zip(decision.build_total)
        .and_then(|(job, build)| {
            build
                .checked_sub(job)?
                .checked_sub(extra)?
                .checked_add(spare_value)
        });
    // A product's build total without its invention cost is not what building it costs.
    let build_total = decision
        .build_total
        .filter(|_| !(line.depth == 0 && invention_uncounted(line.type_id, worked)));
    Ways {
        materials: materials_total.and_then(per_unit),
        job: decision.job_total.and_then(per_unit),
        invention: build_total
            .and(worked.costs.extra.get(&line.type_id).copied())
            .and_then(per_unit),
        build: build_total.and_then(per_unit),
        buy: decision.buy_total.and_then(per_unit),
        build_total,
        buy_total: decision.buy_total,
        spare: decision.spare,
        spare_value: decision.spare_value,
        note,
    }
}

fn blueprints(parts: &[PartRow]) -> Vec<(TypeId, String, u8)> {
    let row = |part: &PartRow| Some((part.type_id, part.name.clone(), part.me?));
    let mut listed = BTreeSet::new();
    parts
        .iter()
        .filter(|part| part.product)
        .chain(parts.iter().filter(|part| !part.product))
        .filter(|part| listed.insert(part.type_id))
        .filter_map(row)
        .collect()
}

fn buy_rows(bought: Bought) -> (Vec<BuyRow>, BuyTotals) {
    let multibuy = bought.list.multibuy_text();
    let mut rows: Vec<BuyRow> = Vec::with_capacity(bought.list.rows.len());
    for row in bought.list.rows {
        let view = bought.views.get(&row.type_id);
        rows.push(BuyRow {
            type_id: row.type_id,
            name: row.name,
            need: row.needed,
            own: row.from_stock,
            buy: row.to_buy,
            price: row.price,
            cost: row.value.filter(|_| row.to_buy > 0),
            volume: row.volume,
            live: view.and_then(|view| view.live),
            live_at: view.and_then(|view| view.live_at),
            typed: view.and_then(|view| view.typed),
            missing: view.and_then(|view| view.missing),
        });
    }
    let totals = BuyTotals {
        volume: bought.list.volume,
        cost: bought.list.value,
        freight: bought.delivered.freight,
        collateral: bought.delivered.collateral,
        missing: bought.missing,
        lines: rows.iter().filter(|row| row.buy > 0).count(),
        multibuy,
    };
    (rows, totals)
}

fn skills_choice(
    costs: Option<&Costs>,
    plan_inventors: &BTreeMap<TypeId, PlanInventor>,
    sources: &Sources,
    cx: &mut Shared,
) -> SkillsChoice {
    let inventors = &sources.inventors;
    let mut items = Vec::new();
    if let Some(costs) = costs {
        for item in &costs.inventions.items {
            let name = type_name(item.type_id, cx.sde.as_ref(), &mut cx.notices);
            let chance = match costs.inventions.parts.get(&item.type_id) {
                Some(InventionShown::Counted { numbers, .. }) => {
                    Some(format!("{}%", numbers.chance.percent_string()))
                }
                Some(InventionShown::Not | InventionShown::Unavailable(_)) | None => None,
            };
            items.push(T2ItemChoice {
                type_id: item.type_id,
                name,
                quantity: item.runs,
                inventor: item.inventor.label(),
                character_id: item.inventor.character.as_ref().map(|(id, _)| *id),
                source: item.inventor.source,
                picked: plan_inventors.get(&item.type_id).copied(),
                chance,
                levels: item.inventor.levels.clone(),
            });
        }
    }
    let mut characters: Vec<(u64, String)> = Vec::new();
    let mut seen: BTreeSet<u64> = BTreeSet::new();
    for (id, name) in &inventors.logged_in {
        seen.insert(*id);
        characters.push((*id, name.clone()));
    }
    for id in inventors.stored_names.keys() {
        if seen.insert(*id) {
            characters.push((*id, inventors.picker_name(*id)));
        }
    }
    let mut referenced: Vec<u64> = plan_inventors
        .values()
        .filter_map(|choice| match choice {
            PlanInventor::Character(id) => Some(*id),
            PlanInventor::BestSkilled => None,
        })
        .collect();
    if let DefaultInventor::Character(id) = inventors.default {
        referenced.push(id);
    }
    for id in referenced {
        if seen.insert(id) {
            characters.push((id, inventors.picker_name(id)));
        }
    }
    let default_detail = match inventors.default {
        DefaultInventor::BestSkilled => "Best skilled".to_owned(),
        DefaultInventor::Character(id) => inventors.name(id),
    };
    SkillsChoice {
        items,
        default_inventor: inventors.default,
        default_detail,
        characters,
    }
}

/// The types a set of ids names, for a stock scope.
pub(crate) type Ticks<T> = Vec<(T, String, bool)>;

/// The characters and places the Stock chip lists.
pub(crate) type CharacterTicks = Ticks<CharacterId>;
/// The places the Stock chip lists.
pub(crate) type PlaceTicks = Ticks<LocationId>;

/// A count with thousands grouped.
pub(crate) fn count_text(value: u64) -> String {
    i64::try_from(value).map_or_else(|_| value.to_string(), group_thousands)
}

/// The build set with the cheaper side taken on every part, worked out again until nothing moves:
/// building one part brings its own materials into the plan. Products are always built, so they
/// are left as they are.
pub(crate) fn settle(loaded: &Loaded, sources: &Sources, cx: &mut Shared) -> BTreeSet<TypeId> {
    take_cheaper_sides(loaded, sources, Holding::Nothing, cx, |worked| {
        tree::tree(
            &worked.plan,
            &worked.uses,
            &sources.recipes,
            &loaded.products,
        )
        .iter()
        .map(|line| line.type_id)
        .filter(|type_id| !is_product(&loaded.products, *type_id))
        .collect()
    })
}

/// The build set after a part was switched to build, with the cheaper side taken on every part that
/// came into the plan with it. The parts that were in the plan `before` keep their side, and so do
/// the ones the player switched.
pub(crate) fn settle_entered(
    loaded: &Loaded,
    before: &BTreeSet<TypeId>,
    sources: &Sources,
    cx: &mut Shared,
) -> BTreeSet<TypeId> {
    take_cheaper_sides(loaded, sources, Holding::Parts(before), cx, |worked| {
        plan_types(&worked.plan)
            .into_iter()
            .filter(|type_id| {
                !before.contains(type_id)
                    && !loaded.by_you.contains(type_id)
                    && !is_product(&loaded.products, *type_id)
            })
            .collect()
    })
}

/// Every type a plan builds or buys.
pub(crate) fn plan_types(plan: &Plan) -> BTreeSet<TypeId> {
    plan.steps
        .iter()
        .map(|step| step.type_id)
        .chain(plan.buy.iter().map(|line| line.type_id))
        .collect()
}

/// Takes the cheaper side on the types `open` names, until nothing moves.
fn take_cheaper_sides(
    loaded: &Loaded,
    sources: &Sources,
    holding: Holding<'_>,
    cx: &mut Shared,
    open: impl Fn(&Worked) -> BTreeSet<TypeId>,
) -> BTreeSet<TypeId> {
    /// Each pass settles one more level of the chain, and no chain in the game is this deep.
    const PASSES: usize = 12;
    let mut settled = loaded.clone();
    for _ in 0..PASSES {
        let Ok(worked) = work(&settled, sources, holding, cx) else {
            break;
        };
        let rows = open(&worked);
        match tree::app_choices(&settled.record.build, &worked.costs.decisions, &rows) {
            Some(build) => settled.record.build = build,
            None => break,
        }
    }
    settled.record.build
}

/// The record of a plan that starts with `product`.
pub(crate) fn first_record(
    name: String,
    product: PlanProduct,
    price_rule: PriceRule,
    build: BTreeSet<TypeId>,
) -> PlanRecord {
    PlanRecord {
        id: 0,
        name,
        product: product.type_id,
        quantity: product.quantity,
        build,
        me: BTreeMap::new(),
        manufacturing: None,
        reactions: None,
        price_rule,
        route: None,
        service: None,
        packing: mop_core::freight::Packing::default(),
        pasted_stock: String::new(),
        created_at: 0,
        updated_at: 0,
    }
}

/// Whether a plan takes its stock from characters.
pub(crate) fn from_characters(stock: &PlanStock) -> bool {
    matches!(stock, PlanStock::Characters(_))
}

#[cfg(test)]
mod tests {
    use mop_core::stock::{Places, StockScope};
    use mop_market::fuzzwork::{Side, SummaryRow};
    use tempfile::TempDir;

    use super::super::actions::{self, Change};
    use super::super::prices::Held;
    use super::super::state::tests::{give_stock, shared};
    use super::*;

    const HOBGOBLIN_I: TypeId = 2_454;
    const HOBGOBLIN_II: TypeId = 2_456;
    const RIFTER: TypeId = 587;
    const TRITANIUM: TypeId = 34;
    const NOW: i64 = 1_000_000;
    const MAIN: i64 = 2_112_000_001;

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("an amount")
    }

    /// Prices for Hobgoblin I and its four minerals, each with a million units on sale.
    fn hold_prices(cx: &Shared, prices: &[(TypeId, &str)]) {
        let rows = prices
            .iter()
            .map(|(type_id, price)| {
                let price = isk(price);
                let row = SummaryRow {
                    min: price,
                    max: price,
                    weighted_average: price,
                    median: price,
                    five_percent: price,
                    volume: 1_000_000,
                    orders: 30,
                };
                ((*type_id, Side::Sell), row)
            })
            .collect();
        cx.market.hold(Held {
            rows,
            published_at: Some(NOW),
            next_refresh_at: None,
        });
    }

    const PRICES: [(TypeId, &str); 5] = [
        (HOBGOBLIN_I, "27500.00"),
        (TRITANIUM, "4.00"),
        (35, "10.00"),
        (37, "50.00"),
        (38, "800.00"),
    ];

    /// Ten Hobgoblin I at an NPC station, with 1,000 Tritanium of Main's to use.
    fn drones(dir: &TempDir) -> (Shared, PageData, Option<i64>) {
        let mut cx = shared(dir);
        hold_prices(&cx, &PRICES);
        give_stock(&mut cx, TRITANIUM, 1_000);
        let first = first_record(
            "Drones".to_owned(),
            PlanProduct {
                type_id: HOBGOBLIN_I,
                quantity: 10,
            },
            PriceRule::SellFivePercent,
            BTreeSet::new(),
        );
        let id = cx
            .store
            .create_plan(&first, NOW)
            .expect("the plan is saved");
        let scope = StockScope {
            characters: [MAIN].into(),
            places: Places::All,
        };
        cx.store
            .set_plan_stock(id, &PlanStock::Characters(scope))
            .expect("the stock is saved");
        (cx, PageData::default(), Some(id))
    }

    fn buy_of(shown: &Shown, type_id: TypeId) -> &BuyRow {
        shown
            .buy
            .iter()
            .find(|row| row.type_id == type_id)
            .expect("the line")
    }

    #[test]
    fn a_plan_adds_up_to_its_cost_its_value_and_its_profit() {
        let dir = TempDir::new().expect("a temp folder");
        let (mut cx, mut data, mut selected) = drones(&dir);
        data.ensure(&mut selected, &mut cx);
        let shown = data.shown.as_ref().expect("the plan is shown");
        assert_eq!(shown.error, None);
        // Ten runs take 5,090 Tritanium, 70 Pyerite, 40 Isogen and 20 Nocxium.
        let tritanium = buy_of(shown, TRITANIUM);
        assert_eq!(
            (tritanium.need, tritanium.own, tritanium.buy, tritanium.cost),
            (5_090, 1_000, 4_090, Some(isk("16360.00")))
        );
        // 16,360 + 700 + 2,000 + 16,000 to buy, and 1,000 Tritanium at 4.00 from stock.
        let money = &shown.economics;
        assert_eq!(money.parts.to_buy, isk("35060.00"));
        assert_eq!(money.parts.from_stock, isk("4000.00"));
        assert_eq!(money.cost.value, Some(isk("39060.00")));
        assert_eq!(money.sell.value, Some(isk("275000.00")));
        assert_eq!(money.profit.value, Some(isk("235940.00")));
        assert!(money.sell.missing.is_empty());
        assert_eq!(money.cost.missing.len(), 1, "{:?}", money.cost.missing);
        assert!(money.cost.missing[0].starts_with("Job cost"));
        assert_eq!(money.profit.missing, money.cost.missing);
        assert_eq!(shown.buy_totals.cost, isk("35060.00"));
        assert_eq!(shown.buy_totals.lines, 4);
    }

    #[test]
    fn a_product_without_a_price_has_no_profit_and_a_material_without_one_is_named() {
        let dir = TempDir::new().expect("a temp folder");
        let (mut cx, mut data, mut selected) = drones(&dir);
        hold_prices(&cx, &PRICES[1..4]);
        data.ensure(&mut selected, &mut cx);
        let shown = data.shown.as_ref().expect("the plan is shown");
        assert_eq!(shown.economics.sell.value, None);
        assert_eq!(shown.economics.profit.value, None);
        assert_eq!(shown.economics.sell.missing, ["Hobgoblin I: no price"]);
        assert_eq!(shown.buy_totals.cost, isk("19060.00"));
        assert_eq!(shown.buy_totals.missing, ["Nocxium: no price"]);
        assert_eq!(buy_of(shown, 38).cost, None);
        assert_eq!(buy_of(shown, 38).missing, Some("No Forge sell orders"));
    }

    #[test]
    fn units_made_by_jobs_leave_less_to_buy_and_the_same_profit() {
        let dir = TempDir::new().expect("a temp folder");
        let (mut cx, mut data, mut selected) = drones(&dir);
        data.ensure(&mut selected, &mut cx);
        let before = data.shown.clone().expect("the plan is shown").economics;

        let id = selected.expect("a plan is selected");
        cx.claims
            .set_made(BTreeMap::from([(id, BTreeMap::from([(HOBGOBLIN_I, 3)]))]));
        let game = &data.game;
        let sources = Sources::read(&mut cx, game);
        let loaded = state::load(id, &game.recipes, &mut cx).expect("the plan loads");
        assert_eq!(loaded.made, BTreeMap::from([(HOBGOBLIN_I, 3)]));
        let summary = cx.store.plans().expect("the plans").remove(0);
        let shown = show_plan(&summary, &loaded, &sources, game, &mut cx);
        let row = &shown.parts[0];
        assert_eq!((row.need, row.own, row.running, row.left), (10, 3, 3, 7));
        // Seven runs take 3,563 Tritanium; 1,000 are held.
        assert_eq!(buy_of(&shown, TRITANIUM).buy, 2_563);
        let after = &shown.economics;
        assert_eq!(after.cost, before.cost);
        assert_eq!(after.sell, before.sell);
        assert_eq!(after.profit, before.profit);
        // 10,252 + 490 + 1,400 + 11,200 are left to buy; the rest is what the job took.
        assert_eq!(after.parts.to_buy, isk("23342.00"));
        assert_eq!(after.parts.from_stock, isk("15718.00"));
    }

    #[test]
    fn a_still_page_is_worked_out_once_and_a_change_works_it_out_again() {
        let dir = TempDir::new().expect("a temp folder");
        let (mut cx, mut data, mut selected) = drones(&dir);
        for _ in 0..3 {
            data.ensure(&mut selected, &mut cx);
        }
        assert_eq!(data.loads, 1);
        let id = selected.expect("a plan is selected");
        actions::change(id, Change::Quantity(HOBGOBLIN_I, 20), &data.game, &mut cx);
        data.ensure(&mut selected, &mut cx);
        data.ensure(&mut selected, &mut cx);
        assert_eq!(data.loads, 2);
        let shown = data.shown.as_ref().expect("the plan is shown");
        assert_eq!(buy_of(shown, TRITANIUM).need, 10_180);
        assert!(cx.notices.is_empty(), "{:?}", cx.notices);
    }

    #[test]
    fn a_typed_price_is_paid_and_does_not_change_what_a_product_sells_for() {
        let dir = TempDir::new().expect("a temp folder");
        let (mut cx, mut data, mut selected) = drones(&dir);
        data.ensure(&mut selected, &mut cx);
        let id = selected.expect("a plan is selected");
        let typed = Change::Price(TRITANIUM, Some(isk("5.00")));
        actions::change(id, typed, &data.game, &mut cx);
        data.ensure(&mut selected, &mut cx);
        let shown = data.shown.as_ref().expect("the plan is shown");
        let line = buy_of(shown, TRITANIUM);
        assert_eq!(line.cost, Some(isk("20450.00")));
        assert_eq!(line.live, Some(isk("4.00")));
        assert_eq!(line.typed.map(|typed| typed.per_unit), Some(isk("5.00")));
        // 1,000 units from stock count at the price the player pays.
        assert_eq!(shown.economics.parts.from_stock, isk("5000.00"));
        assert_eq!(shown.economics.sell.value, Some(isk("275000.00")));

        actions::change(id, Change::Price(TRITANIUM, None), &data.game, &mut cx);
        data.ensure(&mut selected, &mut cx);
        let shown = data.shown.as_ref().expect("the plan is shown");
        assert_eq!(buy_of(shown, TRITANIUM).cost, Some(isk("16360.00")));
    }

    #[test]
    fn products_are_added_once_and_the_last_one_stays() {
        let dir = TempDir::new().expect("a temp folder");
        let (mut cx, data, selected) = drones(&dir);
        let id = selected.expect("a plan is selected");
        let mut change = |change| actions::change(id, change, &data.game, &mut cx);
        change(Change::AddProduct(RIFTER));
        change(Change::AddProduct(RIFTER));
        change(Change::Quantity(RIFTER, 2));
        let product = |type_id, quantity| PlanProduct { type_id, quantity };
        assert_eq!(
            cx.store.plan_products(id).expect("the products"),
            [product(HOBGOBLIN_I, 10), product(RIFTER, 2)]
        );
        let mut change = |change| actions::change(id, change, &data.game, &mut cx);
        change(Change::RemoveProduct(HOBGOBLIN_I));
        change(Change::RemoveProduct(RIFTER));
        assert_eq!(
            cx.store.plan_products(id).expect("the products"),
            [product(RIFTER, 2)]
        );
        let record = cx.store.plan(id).expect("read").expect("the plan");
        assert_eq!((record.product, record.quantity), (RIFTER, 2));
    }

    #[test]
    fn a_new_plan_takes_its_name_from_its_product_and_counts_every_character() {
        let dir = TempDir::new().expect("a temp folder");
        let (mut cx, mut data, mut selected) = drones(&dir);
        data.ensure(&mut selected, &mut cx);
        let product = PlanProduct {
            type_id: HOBGOBLIN_II,
            quantity: 1_500,
        };
        let id = actions::create(product, &data.game, &mut cx).expect("the plan is made");
        let again = actions::create(product, &data.game, &mut cx).expect("the plan is made");
        let name = |id, cx: &mut Shared| {
            let record = cx.store.plan(id).expect("read").expect("the plan");
            record.name
        };
        assert_eq!(name(id, &mut cx), "Hobgoblin II × 1,500");
        assert_eq!(name(again, &mut cx), "Hobgoblin II × 1,500 2");
        assert_eq!(
            cx.store.plan_stock(id).expect("the stock"),
            PlanStock::Characters(StockScope {
                characters: [MAIN].into(),
                places: Places::All,
            })
        );
    }

    #[test]
    fn a_deleted_plan_leaves_the_screen() {
        let dir = TempDir::new().expect("a temp folder");
        let (mut cx, mut data, mut selected) = drones(&dir);
        data.ensure(&mut selected, &mut cx);
        actions::delete(selected.expect("a plan is selected"), &mut cx);
        data.ensure(&mut selected, &mut cx);
        assert_eq!(selected, None);
        assert!(data.shown.is_none());
        assert!(data.plans.is_empty());
    }

    #[test]
    fn at_an_npc_station_no_part_counts_as_set_by_the_player() {
        use mop_esi::character_data::Fetched;
        let dir = TempDir::new().expect("a temp folder");
        let (mut cx, mut data, mut selected) = drones(&dir);
        let fetched_at = NOW;
        cx.industry.systems = Some(Fetched {
            data: BTreeMap::new(),
            fetched_at,
            last_modified: None,
            expires: None,
        });
        cx.industry.prices = Some(Fetched {
            data: BTreeMap::new(),
            fetched_at,
            last_modified: None,
            expires: None,
        });
        let id = selected.expect("a plan is selected");
        actions::change(id, Change::AddProduct(HOBGOBLIN_II), &data.game, &mut cx);
        actions::change(id, Change::RemoveProduct(HOBGOBLIN_I), &data.game, &mut cx);
        actions::change(id, Change::Make(HOBGOBLIN_I, true), &data.game, &mut cx);
        data.ensure(&mut selected, &mut cx);
        let shown = data.shown.as_ref().expect("the plan is shown");
        let part = shown
            .parts
            .iter()
            .find(|row| row.type_id == HOBGOBLIN_I)
            .expect("the part");
        assert!(part.built && !part.by_you);
        assert_eq!(part.why, Why::Word("No job cost".to_owned()));
        assert!(!shown.can_reset);
        // No job is costed, so the footer shows no amount instead of a free one.
        assert_eq!(shown.job_cost.value, None);
        assert!(!shown.job_cost.missing.is_empty());
    }

    #[test]
    fn the_page_remembers_which_parts_the_player_switched() {
        let dir = TempDir::new().expect("a temp folder");
        let (mut cx, data, selected) = drones(&dir);
        let id = selected.expect("a plan is selected");
        let switched = |cx: &Shared, id| state::switched(&cx.store, id).expect("the parts read");
        assert_eq!(switched(&cx, id), BTreeSet::new());
        actions::change(id, Change::Make(HOBGOBLIN_II, true), &data.game, &mut cx);
        actions::change(id, Change::Make(RIFTER, false), &data.game, &mut cx);
        let both = BTreeSet::from([HOBGOBLIN_II, RIFTER]);
        assert_eq!(switched(&cx, id), both);

        let copy = actions::duplicate(id, &mut cx).expect("the plan is copied");
        assert_eq!(switched(&cx, copy), both);
        actions::change(id, Change::Reset, &data.game, &mut cx);
        assert_eq!(switched(&cx, id), BTreeSet::new());
        actions::delete(copy, &mut cx);
        assert_eq!(switched(&cx, copy), BTreeSet::new());
        assert!(cx.notices.is_empty(), "{:?}", cx.notices);
    }

    #[test]
    fn prices_that_arrive_during_a_load_are_loaded_next() {
        let dir = TempDir::new().expect("a temp folder");
        let (mut cx, _, selected) = drones(&dir);
        cx.market.hold(Held::default());
        let entry = current_key(&cx, selected);
        hold_prices(&cx, &PRICES);
        cx.store
            .set_plan_stage_override(selected.expect("a plan"), Some(PlanStage::Buying))
            .expect("the stage is saved");
        let kept = current_key(&cx, selected).loaded_from(&entry);
        let now = current_key(&cx, selected);
        assert_ne!(kept, now, "the new prices ask for a load");
        // The load's own write alone asks for none.
        assert_eq!(kept.store_revision, now.store_revision);
    }

    /// The industry data as EVE gives it, with no adjusted price, and one facility in Jita.
    fn facility_in_jita(cx: &mut Shared) -> i64 {
        use mop_esi::character_data::Fetched;
        use mop_esi::industry::CostIndices;
        const JITA: u32 = 30_000_142;
        let indices = CostIndices {
            manufacturing: Some(mop_core::money::Rate::from_ppm(50_000)),
            ..CostIndices::default()
        };
        cx.industry.systems = Some(Fetched {
            data: BTreeMap::from([(JITA, indices)]),
            fetched_at: NOW,
            last_modified: None,
            expires: None,
        });
        cx.industry.prices = Some(Fetched {
            data: BTreeMap::new(),
            fetched_at: NOW,
            last_modified: None,
            expires: None,
        });
        let raitaru = mop_sde::Facility {
            structure: Some(35_825),
            security: mop_sde::Security::High,
            rigs: Vec::new(),
        };
        let id = cx.store.add_facility("Raitaru", &raitaru).expect("saved");
        let costs = mop_store::FacilityCosts {
            system: Some(JITA),
            tax: Some(mop_core::money::Rate::from_ppm(10_000)),
        };
        cx.store.set_facility_costs(id, &costs).expect("saved");
        id
    }

    #[test]
    fn the_first_product_fills_a_plan_saved_without_one() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        let empty = PlanProduct {
            type_id: 0,
            quantity: 4,
        };
        let record = first_record(
            "New plan".to_owned(),
            empty,
            PriceRule::SellFivePercent,
            BTreeSet::new(),
        );
        let id = cx.store.create_plan(&record, NOW).expect("saved");
        let (mut data, mut selected) = (PageData::default(), Some(id));
        data.ensure(&mut selected, &mut cx);
        assert!(data.shown.as_ref().is_some_and(|plan| plan.error.is_some()));
        actions::change(id, Change::AddProduct(RIFTER), &data.game, &mut cx);
        let rifters = PlanProduct {
            type_id: RIFTER,
            quantity: 4,
        };
        assert_eq!(cx.store.plan_products(id).expect("read"), [rifters]);
        data.ensure(&mut selected, &mut cx);
        assert_eq!(
            data.shown.as_ref().and_then(|plan| plan.error.clone()),
            None
        );
    }

    #[test]
    fn datacores_without_a_price_stay_on_the_buy_list_and_are_named() {
        let dir = TempDir::new().expect("a temp folder");
        let (mut cx, mut data, mut selected) = drones(&dir);
        let id = selected.expect("a plan is selected");
        actions::change(id, Change::AddProduct(HOBGOBLIN_II), &data.game, &mut cx);
        // Neither EVE's cost data nor a datacore price is there.
        data.ensure(&mut selected, &mut cx);
        let shown = data.shown.as_ref().expect("the plan is shown");
        let datacores: Vec<&BuyRow> = shown
            .buy
            .iter()
            .filter(|row| row.name.starts_with("Datacore"))
            .collect();
        assert_eq!(datacores.len(), 2, "{:?}", shown.buy);
        for row in datacores {
            assert!(row.buy > 0);
            assert_eq!(row.cost, None);
            assert!(
                shown
                    .buy_totals
                    .missing
                    .contains(&format!("{}: no price", row.name)),
                "{:?}",
                shown.buy_totals.missing
            );
            let line = format!("{}\t{}", row.name, row.buy);
            assert!(shown.buy_totals.multibuy.contains(&line));
        }
    }

    #[test]
    fn a_job_that_used_the_hangar_leaves_cost_and_profit_as_they_were() {
        use mop_core::freight::RateCard;
        let dir = TempDir::new().expect("a temp folder");
        let (mut cx, mut data, mut selected) = drones(&dir);
        let id = selected.expect("a plan is selected");
        let route = cx.store.add_route(30_000_142, 30_002_187).expect("saved");
        let card = RateCard {
            minimum: Some(isk("100000.00")),
            ..RateCard::default()
        };
        cx.store
            .add_service(
                route,
                "Courier",
                &card,
                mop_sde::map::RouteKind::Shortest,
                Some(9),
            )
            .expect("saved");
        let owned = "Tritanium\t5090\nPyerite\t70\nIsogen\t40\nNocxium\t20";
        let game = &data.game;
        actions::change(id, Change::Route(Some(route)), game, &mut cx);
        actions::change(id, Change::Stock(PlanStock::Pasted), game, &mut cx);
        actions::change(id, Change::Pasted(owned.to_owned()), game, &mut cx);
        data.ensure(&mut selected, &mut cx);
        let before = data.shown.clone().expect("the plan is shown");
        assert_eq!(before.buy_totals.lines, 0);
        assert_eq!(before.economics.parts.freight, Money::ZERO);
        // 20,360 + 700 + 2,000 + 16,000 of minerals from the hangar.
        assert_eq!(before.economics.cost.value, Some(isk("39060.00")));

        // The job takes the minerals and makes all ten.
        actions::change(id, Change::Pasted(String::new()), &data.game, &mut cx);
        cx.claims
            .set_made(BTreeMap::from([(id, BTreeMap::from([(HOBGOBLIN_I, 10)]))]));
        let sources = Sources::read(&mut cx, &data.game);
        let loaded = state::load(id, &data.game.recipes, &mut cx).expect("the plan loads");
        let after = economics(&loaded, &sources, &mut cx);
        assert_eq!(after, before.economics);
    }

    #[test]
    fn a_copy_keeps_the_jobs_its_quantities_already_count() {
        let dir = TempDir::new().expect("a temp folder");
        let (mut cx, _, selected) = drones(&dir);
        let id = selected.expect("a plan is selected");
        let jobs = BTreeSet::from([503]);
        crate::claims::save_counted_jobs(&mut cx.store, id, &jobs).expect("saved");
        let copy = actions::duplicate(id, &mut cx).expect("the plan is copied");
        let counted =
            |cx: &Shared, id| crate::claims::counted_jobs(&cx.store, id).expect("the jobs read");
        assert_eq!(counted(&cx, copy), jobs);
        actions::delete(copy, &mut cx);
        assert_eq!(counted(&cx, copy), BTreeSet::new());
    }

    #[test]
    fn typing_one_products_quantity_keeps_the_other_products_counted_jobs() {
        let dir = TempDir::new().expect("a temp folder");
        let (mut cx, mut data, mut selected) = drones(&dir);
        let id = selected.expect("a plan is selected");
        actions::change(id, Change::AddProduct(RIFTER), &data.game, &mut cx);
        actions::change(id, Change::Quantity(RIFTER, 9), &data.game, &mut cx);
        let job = |job_id, product: TypeId, runs| mop_esi::character_data::Job {
            job_id,
            activity_id: 1,
            blueprint_type_id: 1,
            product_type_id: Some(product),
            runs,
            status: mop_esi::character_data::JobStatus::Active,
            start: 0,
            end: NOW + 1_000,
            completed: None,
            facility_id: 0,
            station_id: 0,
            output_location_id: 60_003_760,
            installer_id: MAIN,
            cost: None,
            licensed_runs: None,
        };
        let main = u64::try_from(MAIN).expect("an id that fits");
        let mut held = cx
            .session
            .character_data(main)
            .expect("Main's data")
            .clone();
        held.jobs = Some(mop_esi::character_data::Fetched {
            data: vec![job(501, HOBGOBLIN_I, 3), job(502, RIFTER, 5)],
            fetched_at: NOW,
            last_modified: None,
            expires: None,
        });
        cx.session.replace(held);
        cx.store.assign_job(501, id, NOW).expect("job 501 links");
        cx.store.assign_job(502, id, NOW).expect("job 502 links");
        let counted = BTreeSet::from([501, 502, 999]);
        crate::claims::save_counted_jobs(&mut cx.store, id, &counted).expect("jobs saved");

        actions::change(id, Change::Quantity(RIFTER, 12), &data.game, &mut cx);
        data.ensure(&mut selected, &mut cx);

        assert_eq!(
            crate::claims::counted_jobs(&cx.store, id).expect("the jobs read"),
            BTreeSet::from([501, 999]),
            "only the typed product's counted job goes; an id not found stays"
        );
        let shown = data.shown.as_ref().expect("the plan is shown");
        let product = |type_id| {
            shown
                .products
                .iter()
                .find(|product| product.type_id == type_id)
                .expect("the product")
        };
        assert_eq!(
            (product(RIFTER).quantity, product(RIFTER).made),
            (12, 5),
            "the typed product takes its linked job off"
        );
        assert_eq!(
            (product(HOBGOBLIN_I).quantity, product(HOBGOBLIN_I).made),
            (10, 0),
            "the other product's linked job stays counted"
        );
    }

    #[test]
    fn the_first_facility_settles_a_plan_nobody_changed() {
        let dir = TempDir::new().expect("a temp folder");
        let (mut cx, mut data, mut selected) = drones(&dir);
        data.ensure(&mut selected, &mut cx);
        let facility = facility_in_jita(&mut cx);
        let product = PlanProduct {
            type_id: HOBGOBLIN_II,
            quantity: 10,
        };
        let fresh = actions::create(product, &data.game, &mut cx).expect("made");
        let touched = actions::create(product, &data.game, &mut cx).expect("made");
        actions::change(
            touched,
            Change::Make(HOBGOBLIN_I, false),
            &data.game,
            &mut cx,
        );
        let builds = |cx: &mut Shared, id| {
            let plan = cx.store.plan(id).expect("read").expect("the plan");
            plan.build.contains(&HOBGOBLIN_I)
        };
        assert!(!builds(&mut cx, fresh), "a new plan starts by buying it");
        for id in [fresh, touched] {
            let pick = Change::Manufacturing(Some(facility));
            actions::change(id, pick, &data.game, &mut cx);
        }
        // A Hobgoblin I sells for 27,500 and its minerals cost 3,906.
        assert!(builds(&mut cx, fresh));
        assert!(!builds(&mut cx, touched), "the player's own side stays");
    }

    #[test]
    fn undo_brings_back_the_sides_a_reset_replaced() {
        let dir = TempDir::new().expect("a temp folder");
        let (mut cx, data, selected) = drones(&dir);
        let id = selected.expect("a plan is selected");
        actions::change(id, Change::Make(HOBGOBLIN_II, true), &data.game, &mut cx);
        let undo = actions::sides(id, &mut cx).expect("the sides read");
        actions::change(id, Change::Reset, &data.game, &mut cx);
        let switched = |cx: &Shared| state::switched(&cx.store, id).expect("the parts read");
        assert_eq!(switched(&cx), BTreeSet::new());
        actions::restore(&undo, &mut cx);
        assert_eq!(switched(&cx), BTreeSet::from([HOBGOBLIN_II]));
        let plan = cx.store.plan(id).expect("read").expect("the plan");
        assert_eq!(plan.build, BTreeSet::from([HOBGOBLIN_II]));
    }

    const HOBGOBLIN_II_PARTS: [(TypeId, &str); 10] = [
        (HOBGOBLIN_I, "27500.00"),
        (9_834, "10450.00"),
        (9_848, "39990.00"),
        (11_399, "2150.00"),
        (11_481, "478.60"),
        (11_688, "30900.00"),
        (TRITANIUM, "4.00"),
        (35, "10.00"),
        (37, "50.00"),
        (38, "800.00"),
    ];

    /// The adjusted prices EVE's cost data gives, in ISK.
    fn adjusted_prices(cx: &mut Shared) {
        use mop_esi::industry::MarketPrice;
        let prices = [
            (11_399, "17000"),
            (11_688, "30000"),
            (9_834, "10000"),
            (HOBGOBLIN_I, "30000"),
            (9_848, "40000"),
            (11_481, "500"),
            (TRITANIUM, "4"),
            (35, "10"),
            (37, "50"),
            (38, "800"),
        ]
        .into_iter()
        .map(|(type_id, price)| {
            let price = MarketPrice {
                adjusted: Some(isk(price)),
                average: None,
            };
            (type_id, price)
        })
        .collect();
        if let Some(fetched) = cx.industry.prices.as_mut() {
            fetched.data = prices;
        }
    }

    /// A saved plan for `product` at the Raitaru in Jita, with the given market.
    fn plan_in_jita(
        dir: &TempDir,
        product: PlanProduct,
        market: &[(TypeId, &str)],
    ) -> (Shared, PageData, Option<i64>) {
        let mut cx = shared(dir);
        hold_prices(&cx, market);
        let facility = facility_in_jita(&mut cx);
        let mut first = first_record(
            "In Jita".to_owned(),
            product,
            PriceRule::SellFivePercent,
            BTreeSet::new(),
        );
        first.manufacturing = Some(facility);
        let id = cx
            .store
            .create_plan(&first, NOW)
            .expect("the plan is saved");
        (cx, PageData::default(), Some(id))
    }

    fn shown_after(data: &mut PageData, selected: &mut Option<i64>, cx: &mut Shared) -> Shown {
        data.ensure(selected, cx);
        data.shown.clone().expect("the plan is shown")
    }

    fn part_of(shown: &Shown, type_id: TypeId) -> &PartRow {
        shown
            .parts
            .iter()
            .find(|row| row.type_id == type_id)
            .expect("the row")
    }

    /// How much less building the row's part costs than buying it.
    fn saving(row: &PartRow) -> Money {
        let buy = row.ways.buy_total.expect("a buy total");
        let build = row.ways.build_total.expect("a build total");
        buy.checked_sub(build).expect("in range")
    }

    fn saved_build(cx: &mut Shared, id: i64) -> BTreeSet<TypeId> {
        cx.store.plan(id).expect("read").expect("the plan").build
    }

    #[test]
    fn building_a_part_lowers_the_cost_by_the_difference_its_row_shows() {
        let dir = TempDir::new().expect("a temp folder");
        let drones = PlanProduct {
            type_id: HOBGOBLIN_II,
            quantity: 10,
        };
        let (mut cx, mut data, mut selected) = plan_in_jita(&dir, drones, &HOBGOBLIN_II_PARTS);
        adjusted_prices(&mut cx);
        let id = selected.expect("a plan is selected");
        let before = shown_after(&mut data, &mut selected, &mut cx);
        let row = part_of(&before, HOBGOBLIN_I);
        assert!(!row.built);
        assert_eq!(row.ways.build, Some(isk("4270.70")));
        assert_eq!(row.ways.buy, Some(isk("27500.00")));
        assert_eq!(saving(row), isk("232293.00"));
        assert_eq!((row.ways.spare, row.ways.spare_value), (0, None));
        assert_eq!(before.economics.cost.value, Some(isk("1240273.00")));
        assert_eq!(before.job_cost.value, Some(isk("125587")));

        let click = Change::Make(HOBGOBLIN_I, true);
        actions::change(id, click, &data.game, &mut cx);
        let after = shown_after(&mut data, &mut selected, &mut cx);
        assert_eq!(after.economics.cost.value, Some(isk("1007980.00")));
        assert_eq!(after.job_cost.value, Some(isk("129434")));
        assert_eq!(saved_build(&mut cx, id), BTreeSet::from([HOBGOBLIN_I]));

        // A product is always built, so taking the cheaper sides leaves it out of the parts.
        actions::change(id, Change::Reset, &data.game, &mut cx);
        assert!(!saved_build(&mut cx, id).contains(&HOBGOBLIN_II));
        assert!(cx.notices.is_empty(), "{:?}", cx.notices);
    }

    #[test]
    fn a_part_that_comes_in_with_a_click_starts_on_its_cheaper_side() {
        const ACCELERATOR: TypeId = 11_688;
        const CARBONIDE: TypeId = 16_670;
        // A reaction of 10,000 units, of which the ten accelerators need 310. At 100 a unit the
        // rest is worth more than the materials; at 0.50 buying the 310 is cheaper.
        for (carbonide, built) in [("100.00", true), ("0.50", false)] {
            let dir = TempDir::new().expect("a temp folder");
            let drones = PlanProduct {
                type_id: HOBGOBLIN_II,
                quantity: 10,
            };
            let mut market = HOBGOBLIN_II_PARTS.to_vec();
            market.extend([
                (CARBONIDE, carbonide),
                (16_679, "400.00"),
                (16_682, "500.00"),
                (4_247, "1000.00"),
                (16_655, "10.00"),
                (16_659, "10.00"),
            ]);
            let (mut cx, mut data, mut selected) = plan_in_jita(&dir, drones, &market);
            adjusted_prices(&mut cx);
            if let Some(systems) = cx.industry.systems.as_mut() {
                for indices in systems.data.values_mut() {
                    indices.reaction = Some(mop_core::money::Rate::from_ppm(1_400));
                }
            }
            let athanor = mop_sde::Facility {
                structure: Some(35_835),
                security: mop_sde::Security::Low,
                rigs: Vec::new(),
            };
            let reactions = cx.store.add_facility("Athanor", &athanor).expect("saved");
            let costs = mop_store::FacilityCosts {
                system: Some(30_000_142),
                tax: Some(mop_core::money::Rate::from_ppm(10_000)),
            };
            cx.store
                .set_facility_costs(reactions, &costs)
                .expect("saved");
            let id = selected.expect("a plan is selected");
            let mut record = cx.store.plan(id).expect("read").expect("the plan");
            record.reactions = Some(reactions);
            // The side saved for a part that is not in the plan yet does not decide it.
            if !built {
                record.build.insert(CARBONIDE);
            }
            cx.store.save_plan(&record, NOW).expect("saved");

            let before = shown_after(&mut data, &mut selected, &mut cx);
            assert!(before.parts.iter().all(|row| row.type_id != CARBONIDE));
            let difference = saving(part_of(&before, ACCELERATOR));
            let click = Change::Make(ACCELERATOR, true);
            actions::change(id, click, &data.game, &mut cx);
            let after = shown_after(&mut data, &mut selected, &mut cx);

            assert_eq!(part_of(&after, CARBONIDE).built, built, "at {carbonide}");
            assert_eq!(saved_build(&mut cx, id).contains(&CARBONIDE), built);
            assert_eq!(
                state::switched(&cx.store, id).expect("the parts read"),
                BTreeSet::from([ACCELERATOR])
            );
            let fell = before
                .economics
                .cost
                .value
                .expect("a cost")
                .checked_sub(after.economics.cost.value.expect("a cost"));
            assert_eq!(fell, Some(difference), "at {carbonide}");
            assert!(cx.notices.is_empty(), "{:?}", cx.notices);
        }
    }

    #[test]
    fn what_a_product_job_makes_over_the_plan_is_taken_off_the_cost() {
        const RAM: TypeId = 11_481;
        let dir = TempDir::new().expect("a temp folder");
        let ram = PlanProduct {
            type_id: RAM,
            quantity: 150,
        };
        let market = [
            (RAM, "478.60"),
            (TRITANIUM, "4.00"),
            (35, "10.00"),
            (36, "40.00"),
            (37, "50.00"),
            (38, "800.00"),
        ];
        let (mut cx, mut data, mut selected) = plan_in_jita(&dir, ram, &market);
        let shown = shown_after(&mut data, &mut selected, &mut cx);
        // Two runs make 200: 96,554 of minerals, less the 50 spare at 478.60.
        let money = &shown.economics;
        assert_eq!(money.parts.to_buy, isk("96554.00"));
        assert_eq!(money.parts.leftover, isk("23930.00"));
        assert_eq!(money.cost.value, Some(isk("72624.00")));
        assert_eq!(money.sell.value, Some(isk("71790.00")));
        assert_eq!(money.profit.value, Some(isk("-834.00")));

        let row = part_of(&shown, RAM);
        assert_eq!((row.spare, row.spare_value), (50, Some(isk("23930.00"))));
        assert_eq!(row.ways.build_total, Some(isk("72624.00")));
        assert_eq!(row.ways.buy_total, Some(isk("71790.00")));
        assert_eq!(
            (row.ways.spare, row.ways.spare_value),
            (50, Some(isk("23930.00")))
        );
        // The minerals alone, per unit: 96,554 over 150.
        assert_eq!(row.ways.materials, Some(isk("643.6933")));
        // Buying is 1% cheaper, and a product cannot be switched.
        assert_eq!(row.why, Why::Dearer(1));
        assert!(!row.against && !shown.can_reset);
    }
}
