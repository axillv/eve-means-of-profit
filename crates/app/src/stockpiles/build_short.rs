//! The `Build what is short` button: the stockpile's short rows as one plan, or the rows that
//! cannot be built left out.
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
use mop_core::industry::{RecipeBook, TypeId};
use mop_core::plan::PlanProduct;
use mop_core::stock::{CharacterId, Places, StockScope, resolve};
use mop_core::stockpile::{Filter, Source, matches_any};
use mop_esi::character_data::{CharacterData, Job};
use mop_sde::Sde;
use mop_store::PlanRecord;
use mop_store::Store;
use mop_store::reservations::PlanStock;

use crate::Shared;
use crate::build::actions;
use crate::build::state::report;
use crate::claims;

use super::data::{Contents, Row, starting_parts, stock_places};

/// What the short rows split into: the products of the plan, in the table's order, and the names
/// of the rows left out because they are not ticked or have no recipe.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Split {
    pub(crate) products: Vec<PlanProduct>,
    pub(crate) left_out: Vec<String>,
}

/// Splits the short rows into one product per row, with its short count. When any row is ticked
/// Build only the ticked rows go in; otherwise every short row the game data has a recipe for.
/// Rows left out are named in table order.
pub(crate) fn split(rows: &[Row], recipes: &RecipeBook) -> Split {
    let mut split = Split::default();
    let ticked = rows.iter().any(|row| row.build);
    for row in rows.iter().filter(|row| row.short > 0) {
        let include = if ticked {
            row.build
        } else {
            recipes.get(row.type_id).is_some()
        };
        if include {
            split.products.push(PlanProduct {
                type_id: row.type_id,
                quantity: row.short,
            });
        } else {
            split.left_out.push(row.name.clone());
        }
    }
    split
}

/// Everything one click writes with: the stockpile's name and id, its rows in the table's order,
/// the game data's recipes, the store, every stock character, the plan's stock places and the
/// clock.
pub(crate) struct Input<'a> {
    pub(crate) id: i64,
    pub(crate) name: &'a str,
    pub(crate) rows: &'a [Row],
    pub(crate) recipes: &'a RecipeBook,
    pub(crate) sde: &'a Sde,
    pub(crate) store: &'a mut Store,
    pub(crate) characters: &'a BTreeSet<CharacterId>,
    pub(crate) places: &'a Places,
    /// The plan this stockpile's button wrote earlier this run, if any.
    pub(crate) remembered: Option<i64>,
    pub(crate) now: i64,
}

/// Writes one plan from the rows that go in. Returns its id, or the text to report: nothing is
/// written when no row can be built or a write is refused.
pub(crate) fn write(mut input: Input<'_>) -> Result<i64, String> {
    let split = split(input.rows, input.recipes);
    let Some(first) = split.products.first().copied() else {
        return Err(format!(
            "Nothing in {} is short that the app can build",
            input.name
        ));
    };
    // After a restart the plan saved against the stockpile is the one to go on with.
    let known = match input.remembered {
        Some(id) => Some(id),
        None => input
            .store
            .stockpile_plans()
            .map_err(|error| format!("Could not read the stockpile's plans: {error}"))?
            .into_iter()
            .filter(|(_, stockpile)| *stockpile == input.id)
            .map(|(plan, _)| plan)
            .max(),
    };
    let id = match known {
        Some(id) => match input.store.plan(id) {
            Ok(Some(_)) => id,
            Ok(None) => new_plan(&mut input, first, &split.products)?,
            Err(error) => return Err(format!("Could not make the plan: {error}")),
        },
        None => new_plan(&mut input, first, &split.products)?,
    };
    input
        .store
        .set_plan_products(id, &split.products, input.now)
        .map_err(|error| format!("Could not save the plan: {error}"))?;
    input
        .store
        .set_stockpile_plan(id, input.id)
        .map_err(|error| format!("Could not record the stockpile's plan: {error}"))?;
    Ok(id)
}

/// Does what a click on `Build what is short` does: writes the plan, remembers it under the
/// stockpile, marks the claims stale and asks the Build page to show it.
pub(crate) fn clicked(
    remembered: &mut BTreeMap<i64, i64>,
    open_plan: &mut Option<i64>,
    contents: &Contents,
    recipes: Option<&RecipeBook>,
    cx: &mut Shared,
) {
    let (Some(recipes), Some(sde)) = (recipes, cx.sde.as_ref()) else {
        return;
    };
    let characters = cx
        .session
        .stock_characters()
        .iter()
        .map(|owned| owned.character_id)
        .collect();
    let places = stock_places(sde, &cx.session, contents.materials_at);
    let now = (cx.clock)();
    let before: BTreeSet<i64> = match cx.store.plans() {
        Ok(plans) => plans.into_iter().map(|plan| plan.id).collect(),
        Err(error) => return report(cx, format!("Could not make the plan: {error}")),
    };
    let products: BTreeSet<TypeId> = split(&contents.rows, recipes)
        .products
        .iter()
        .map(|product| product.type_id)
        .collect();
    let counted = cx.store.stockpile(contents.id).and_then(|stockpile| {
        let filters = stockpile.map_or_else(Vec::new, |stockpile| stockpile.filters);
        let running = running_counted(&filters, &products, cx)?;
        Ok((filters, running))
    });
    let (filters, running) = match counted {
        Ok(counted) => counted,
        Err(error) => return report(cx, format!("Could not make the plan: {error}")),
    };
    let Some(sde) = cx.sde.as_ref() else {
        return;
    };
    let made = write(Input {
        id: contents.id,
        name: &contents.name,
        rows: &contents.rows,
        recipes,
        sde,
        store: &mut cx.store,
        characters: &characters,
        places: &places,
        remembered: remembered.get(&contents.id).copied(),
        now,
    });
    match made {
        Ok(plan) => {
            if let Err(error) = remember_counted(plan, &filters, &products, &running, recipes, cx) {
                report(cx, format!("Could not save the plan: {error}"));
            }
            cx.claims.mark_stale();
            if !before.contains(&plan) {
                actions::start_cheaper(plan, cx);
            }
            remembered.insert(contents.id, plan);
            *open_plan = Some(plan);
        }
        Err(text) => report(cx, text),
    }
}

/// The running jobs of `products` the stockpile counted, by the same rules: its filters, and not a job
/// that makes a part for a plan. It is asked before the plan is written, since that can turn a part
/// into a product.
fn running_counted(
    filters: &[Filter],
    products: &BTreeSet<TypeId>,
    cx: &mut Shared,
) -> mop_store::Result<BTreeSet<i64>> {
    let assignments = cx.store.job_assignments()?;
    let sde = cx.sde.as_ref();
    let locate = |place| sde.and_then(|sde| super::locate(sde, &cx.session, place));
    let mut running = BTreeSet::new();
    for job in &cx.claims.running {
        let for_a_part = match assignments.get(&job.job_id) {
            Some(&linked) => !cx
                .store
                .plan_products(linked)?
                .iter()
                .any(|product| product.type_id == job.product),
            None => false,
        };
        if products.contains(&job.product)
            && !for_a_part
            && matches_any(filters, job.character_id, job.place, &locate, Source::Jobs)
        {
            running.insert(job.job_id);
        }
    }
    Ok(running)
}

/// Remembers which jobs the plan's quantities already take into account, so linking one of them to
/// the plan does not take it off a second time.
fn remember_counted(
    plan: i64,
    filters: &[Filter],
    products: &BTreeSet<TypeId>,
    running: &BTreeSet<i64>,
    recipes: &RecipeBook,
    cx: &mut Shared,
) -> mop_store::Result<()> {
    let assets = resolve(&cx.session.stock_characters()).assets;
    let sde = cx.sde.as_ref();
    let locate = |place| sde.and_then(|sde| super::locate(sde, &cx.session, place));
    let counts_hangar = |data: &CharacterData, job: &Job| {
        CharacterId::try_from(data.character_id).is_ok_and(|character| {
            let place = claims::job_place(job, &assets);
            matches_any(filters, character, place, &locate, Source::Assets)
        })
    };
    let characters: Vec<&CharacterData> = cx
        .session
        .characters()
        .iter()
        .filter_map(|character| cx.session.character_data(character.id))
        .collect();
    let jobs = claims::jobs_already_counted(
        &characters,
        products,
        running,
        &assets,
        recipes,
        &counts_hangar,
    );
    claims::save_counted_jobs(&mut cx.store, plan, &jobs)
}

/// Creates a plan named `<stockpile name> (short)` or the first free number after it, with `first`
/// as its product, the starting parts as its ticked build parts, its stock scope and Reserve on.
/// Returns its id.
fn new_plan(
    input: &mut Input<'_>,
    first: PlanProduct,
    products: &[PlanProduct],
) -> Result<i64, String> {
    let taken: Vec<String> = input
        .store
        .plans()
        .map_err(|error| format!("Could not make the plan: {error}"))?
        .into_iter()
        .map(|plan| plan.name)
        .collect();
    let price_rule = input
        .store
        .settings()
        .map_err(|error| format!("Could not make the plan: {error}"))?
        .default_price_rule;
    let product_ids: Vec<TypeId> = products.iter().map(|product| product.type_id).collect();
    let build = starting_parts(&product_ids, input.recipes, input.sde);
    let record = PlanRecord {
        id: 0,
        name: free_name(&taken, input.name),
        product: first.type_id,
        quantity: first.quantity,
        build,
        me: BTreeMap::new(),
        manufacturing: None,
        reactions: None,
        price_rule,
        route: None,
        service: None,
        packing: Packing::default(),
        pasted_stock: String::new(),
        created_at: 0,
        updated_at: 0,
    };
    let id = input
        .store
        .create_plan(&record, input.now)
        .map_err(|error| format!("Could not make the plan: {error}"))?;
    // Without a character there is no stock to take or to reserve: the plan starts with none.
    if input.characters.is_empty() {
        return Ok(id);
    }
    let scope = StockScope {
        characters: input.characters.clone(),
        places: input.places.clone(),
    };
    input
        .store
        .set_plan_stock(id, &PlanStock::Characters(scope))
        .map_err(|error| format!("Could not save the plan: {error}"))?;
    input
        .store
        .set_reserve(id, true)
        .map_err(|error| format!("Could not save the plan: {error}"))?;
    Ok(id)
}

/// `<stockpile name> (short)`, then `<stockpile name> (short) 2`, `… 3`…: the first name no saved
/// plan has.
fn free_name(taken: &[String], stockpile: &str) -> String {
    let base = format!("{stockpile} (short)");
    if !taken.iter().any(|name| name == &base) {
        return base;
    }
    let mut number = 2_u32;
    loop {
        let candidate = format!("{base} {number}");
        if !taken.iter().any(|name| name == &candidate) {
            return candidate;
        }
        // Names are strings in memory, so the list cannot hold 4 billion candidates.
        number = number.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use mop_core::industry::{Activity, Recipe};
    use mop_core::money::Money;
    use mop_core::reserve::ShortMode;
    use mop_core::stock::Asset;
    use mop_core::stock::CharacterAssets;
    use mop_core::stockpile::{Have, Place};
    use mop_core::volume::Volume;
    use mop_esi::character_data::{CharacterData, Fetched, OwnedAssets};
    use mop_esi::characters::{Character, Login};
    use mop_esi::industry::IndustryData;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError, Sde, import};
    use mop_store::Density;
    use tempfile::TempDir;

    use super::*;
    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
    use crate::selection::Selection;
    use crate::session::{NoEve, Session};
    use crate::stockpiles::data::{Footer, FreightCost};
    use crate::theme::Style;
    use crate::worker::Worker;

    /// Hobgoblin II, Rifter and Tritanium: the types of the acceptance rows. The fixture has a
    /// recipe for the first two and none for the mineral.
    const HOBGOBLIN_II: TypeId = 2_456;
    const PARTICLE_ACCELERATOR: TypeId = 11_688;
    const RIFTER: TypeId = 587;
    const TRITANIUM: TypeId = 34;
    const NOW: i64 = 1_000_000;
    const MAIN: CharacterId = 2_112_000_001;
    const JITA_4_4: i64 = 60_003_760;

    /// The build 3607705 fixture imported into `dir`.
    fn fixture_sde(dir: &TempDir) -> Sde {
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../sde/tests/fixtures/sde-3607705");
        let db = dir.path().join("sde.sqlite");
        import(&source, &db).expect("the fixture imports");
        Sde::open(&db).expect("the fixture opens")
    }

    /// A user store at `dir`.
    fn store(dir: &TempDir) -> Store {
        Store::open(&dir.path().join("user.sqlite"), NOW)
            .expect("the store opens")
            .store
    }

    /// The fixture's recipes, so a short row of Rifter or Hobgoblin II can be built and Tritanium
    /// cannot.
    fn recipes(sde: &Sde) -> RecipeBook {
        sde.recipe_book().expect("the recipes read")
    }

    /// One stockpile row that is short `units`, with `build` set as asked.
    fn row(type_id: TypeId, name: &str, build: bool, short: u64) -> Row {
        Row {
            type_id,
            name: name.to_owned(),
            build,
            follows: Vec::new(),
            typed: true,
            target: Some(short),
            unread: false,
            have: 0,
            by_source: Have::default(),
            reserved: 0,
            reserved_by: Vec::new(),
            full: Some(0),
            low: true,
            short,
            volume: None,
            price: None,
            cost: None,
            needs: Vec::new(),
            materials: Vec::new(),
        }
    }

    /// A saved stockpile named Kit, so plans can link to it.
    fn kit(store: &mut Store) -> i64 {
        store
            .create_stockpile("Kit", None)
            .expect("the stockpile is made")
    }

    /// One click's input over `rows`, remembered plan `remembered`.
    #[expect(
        clippy::too_many_arguments,
        reason = "one click's parts, spelled out in the tests"
    )]
    fn input<'a>(
        store: &'a mut Store,
        id: i64,
        rows: &'a [Row],
        recipes: &'a RecipeBook,
        sde: &'a Sde,
        characters: &'a BTreeSet<CharacterId>,
        places: &'a Places,
        remembered: Option<i64>,
    ) -> Input<'a> {
        Input {
            id,
            name: "Kit",
            rows,
            recipes,
            sde,
            store,
            characters,
            places,
            remembered,
            now: NOW,
        }
    }

    /// A saved plan named `name` with one Rifter, so its name is taken.
    fn saved(store: &mut Store, name: &str) -> i64 {
        let record = PlanRecord {
            id: 0,
            name: name.to_owned(),
            product: RIFTER,
            quantity: 1,
            build: BTreeSet::new(),
            me: BTreeMap::new(),
            manufacturing: None,
            reactions: None,
            price_rule: Default::default(),
            route: None,
            service: None,
            packing: Packing::default(),
            pasted_stock: String::new(),
            created_at: NOW,
            updated_at: NOW,
        };
        store.create_plan(&record, NOW).expect("the plan is saved")
    }

    fn products(store: &mut Store, id: i64) -> Vec<PlanProduct> {
        store.plan_products(id).expect("the products read")
    }

    #[test]
    fn the_split_keeps_the_table_order_and_names_the_rows_without_a_recipe() {
        let mut recipes = RecipeBook::new();
        for type_id in [HOBGOBLIN_II, RIFTER] {
            recipes.insert(
                type_id,
                Recipe {
                    activity: Activity::Manufacturing,
                    output_per_run: 1,
                    max_runs_per_job: 1,
                    materials: Vec::new(),
                    made_by_invention: false,
                },
            );
        }
        let rows = [
            row(RIFTER, "Rifter", false, 1),
            row(TRITANIUM, "Tritanium", false, 2),
            row(HOBGOBLIN_II, "Hobgoblin II", false, 3),
            row(RIFTER, "Rifter", false, 0),
        ];
        let rows_split = split(&rows, &recipes);
        assert_eq!(
            rows_split.products,
            vec![
                PlanProduct {
                    type_id: RIFTER,
                    quantity: 1
                },
                PlanProduct {
                    type_id: HOBGOBLIN_II,
                    quantity: 3
                },
            ]
        );
        assert_eq!(rows_split.left_out, vec!["Tritanium".to_owned()]);

        // A ticked row sends only the ticked short rows into the plan.
        let ticked = [
            row(HOBGOBLIN_II, "Hobgoblin II", true, 3),
            row(RIFTER, "Rifter", false, 1),
        ];
        let rows_split = split(&ticked, &recipes);
        assert_eq!(
            rows_split.products,
            vec![PlanProduct {
                type_id: HOBGOBLIN_II,
                quantity: 3
            }]
        );
        assert_eq!(rows_split.left_out, vec!["Rifter".to_owned()]);
    }

    #[test]
    fn one_click_makes_one_plan_from_the_rows_it_can_build() {
        let dir = TempDir::new().expect("a temp folder");
        let mut store = store(&dir);
        let sde = fixture_sde(&dir);
        let recipes = recipes(&sde);
        let kit_id = kit(&mut store);
        let rows = [
            row(HOBGOBLIN_II, "Hobgoblin II", false, 3),
            row(RIFTER, "Rifter", false, 1),
            row(TRITANIUM, "Tritanium", false, 60_000),
        ];
        let characters = BTreeSet::from([MAIN]);
        let places = Places::Only(BTreeSet::from([JITA_4_4]));

        let id = write(input(
            &mut store,
            kit_id,
            &rows,
            &recipes,
            &sde,
            &characters,
            &places,
            None,
        ))
        .expect("the plan is written");

        let record = store
            .plan(id)
            .expect("the plan reads")
            .expect("the plan exists");
        assert_eq!(record.name, "Kit (short)");
        assert_eq!(record.product, HOBGOBLIN_II);
        assert_eq!(record.quantity, 3);
        assert_eq!(record.build, BTreeSet::from([PARTICLE_ACCELERATOR]));
        assert_eq!(
            products(&mut store, id),
            vec![
                PlanProduct {
                    type_id: HOBGOBLIN_II,
                    quantity: 3
                },
                PlanProduct {
                    type_id: RIFTER,
                    quantity: 1
                },
            ]
        );
        assert_eq!(
            store.plan_stock(id).expect("the stock reads"),
            PlanStock::Characters(StockScope {
                characters: BTreeSet::from([MAIN]),
                places: places.clone(),
            })
        );
        assert_eq!(store.reserving_plans().expect("the plans read"), vec![id]);
        assert_eq!(store.plans().expect("the plans list").len(), 1);
        assert_eq!(
            store.stockpile_plans().expect("the links read"),
            BTreeMap::from([(id, kit_id)])
        );

        // Pressing again with only Rifter short updates that same plan.
        let rows = [row(RIFTER, "Rifter", false, 1)];
        let again = write(input(
            &mut store,
            kit_id,
            &rows,
            &recipes,
            &sde,
            &characters,
            &places,
            Some(id),
        ))
        .expect("the plan is updated");
        assert_eq!(again, id);
        assert_eq!(
            products(&mut store, id),
            vec![PlanProduct {
                type_id: RIFTER,
                quantity: 1
            }]
        );
        assert_eq!(store.plans().expect("the plans list").len(), 1);
    }

    #[test]
    fn a_taken_name_gets_the_next_number_and_a_deleted_plan_is_replaced() {
        let dir = TempDir::new().expect("a temp folder");
        let mut store = store(&dir);
        let sde = fixture_sde(&dir);
        let recipes = recipes(&sde);
        let kit_id = kit(&mut store);
        let rows = [row(RIFTER, "Rifter", false, 1)];
        let characters = BTreeSet::from([MAIN]);
        let places = Places::All;
        saved(&mut store, "Kit (short)");

        let id = write(input(
            &mut store,
            kit_id,
            &rows,
            &recipes,
            &sde,
            &characters,
            &places,
            None,
        ))
        .expect("the plan is written");
        assert_eq!(
            store
                .plan(id)
                .expect("the plan reads")
                .expect("the plan exists")
                .name,
            "Kit (short) 2"
        );
        assert_eq!(store.plans().expect("the plans list").len(), 2);

        // A remembered plan the player deleted is replaced by a fresh one and a fresh number.
        let deleted = saved(&mut store, "Gone");
        store.delete_plan(deleted).expect("the plan is deleted");
        let fresh = write(input(
            &mut store,
            kit_id,
            &rows,
            &recipes,
            &sde,
            &characters,
            &places,
            Some(deleted),
        ))
        .expect("a fresh plan is written");
        assert_eq!(store.plans().expect("the plans list").len(), 3);
        assert_eq!(
            store
                .plan(fresh)
                .expect("the plan reads")
                .expect("the plan exists")
                .name,
            "Kit (short) 3"
        );
    }

    #[test]
    fn nothing_buildable_writes_nothing_and_says_so() {
        let dir = TempDir::new().expect("a temp folder");
        let mut store = store(&dir);
        let sde = fixture_sde(&dir);
        let recipes = recipes(&sde);
        let kit_id = kit(&mut store);
        let rows = [row(TRITANIUM, "Tritanium", false, 60_000)];
        let characters = BTreeSet::from([MAIN]);
        let places = Places::All;

        let error = write(input(
            &mut store,
            kit_id,
            &rows,
            &recipes,
            &sde,
            &characters,
            &places,
            None,
        ))
        .expect_err("nothing can be built");
        assert_eq!(error, "Nothing in Kit is short that the app can build");
        assert!(store.plans().expect("the plans list").is_empty());
    }

    /// The network, never reached: these tests install the game data themselves.
    struct NoFetch;

    impl Fetch for NoFetch {
        fn get_text(&self, _url: &str) -> Result<String, FetchError> {
            Err(FetchError::Http { status: 503 })
        }

        fn download(
            &self,
            _url: &str,
            _dest: &mut dyn Write,
            _progress: &mut dyn FnMut(u64, Option<u64>) -> ControlFlow<()>,
        ) -> Result<u64, FetchError> {
            Err(FetchError::Http { status: 503 })
        }
    }

    /// A market that never answers: no price is read in these tests.
    struct NoHttp;

    impl BytesHttp for NoHttp {
        fn get_bytes(
            &self,
            _url: &str,
            _if_none_match: Option<&str>,
        ) -> Result<BytesResponse, MarketError> {
            Err(MarketError::Network("not in these tests".to_owned()))
        }
    }

    /// Main, with one hangar entry of `units` of `type_id` at Jita: the stock a click counts.
    fn give_stock(cx: &mut Shared, type_id: TypeId, units: u64) {
        let character = Character {
            id: u64::try_from(MAIN).expect("an id that fits"),
            name: "Main".to_owned(),
            scopes: BTreeSet::new(),
            added_at: NOW,
            login: Login::Ok,
        };
        let assets = CharacterAssets {
            character_id: MAIN,
            updated: Some(NOW),
            assets: vec![Asset {
                item_id: 1,
                type_id,
                location_id: JITA_4_4,
                flag: Some("Hangar".to_owned()),
                quantity: units,
                singleton: false,
            }],
        };
        let data = CharacterData {
            character_id: u64::try_from(MAIN).expect("an id that fits"),
            assets: Some(Fetched {
                data: OwnedAssets {
                    assets,
                    names: BTreeMap::new(),
                },
                fetched_at: NOW,
                last_modified: None,
                expires: None,
            }),
            orders: None,
            jobs: None,
            wallet: None,
            contracts: None,
        };
        cx.session.put_character(character);
        cx.session.replace(data);
    }

    /// The fixture game data and an empty user store, with everything the Build page reads around
    /// them. The clock is fixed at [`NOW`].
    fn shared(dir: &TempDir) -> Shared {
        let store = store(dir);
        Shared {
            sde: Some(fixture_sde(dir)),
            store,
            worker: Worker::spawn(egui::Context::default(), Box::new(NoFetch)),
            market: Arc::new(Prices::new(Box::new(NoHttp))),
            plex_http: Arc::new(mop_esi::http::UreqHttp::new()),
            copy_notices: Arc::new(Mutex::new(Vec::new())),
            style: Style::eve_dense(),
            density: Density::Normal,
            rail_icons_only: false,
            refresh_while_open: false,
            data_dir: dir.path().to_path_buf(),
            config_dir: dir.path().to_path_buf(),
            notices: Vec::new(),
            clock: Box::new(|| NOW),
            session: Session::new(Box::new(NoEve)),
            selection: Selection::default(),
            industry: IndustryData::default(),
            claims: ClaimsState::default(),
        }
    }

    /// A Contents carrying `rows` for stockpile `id`, named Kit.
    fn contents(id: i64, rows: Vec<Row>, materials_at: Place) -> Contents {
        Contents {
            id,
            name: "Kit".to_owned(),
            about: String::new(),
            mode: ShortMode::default(),
            no_filters: false,
            warn_under: mop_core::stockpile::DEFAULT_WARN_UNDER,
            follows: false,
            computed: BTreeSet::new(),
            target_value: Money::ZERO,
            unpriced_targets: 0,
            full: Some(0),
            price_rule: Default::default(),
            published_at: None,
            materials_at,
            rows,
            footer: Footer {
                buy: mop_core::buylist::BuyList {
                    rows: Vec::new(),
                    volume: Volume::default(),
                    value: Money::ZERO,
                    incomplete: Vec::new(),
                    oldest_priced_at: None,
                },
                freight: FreightCost::NotCounted,
                unknown_materials: 0,
            },
        }
    }

    #[test]
    fn a_click_remembers_the_plan_and_asks_the_build_page_to_show_it() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        give_stock(&mut cx, RIFTER, 1);
        let kit_id = cx
            .store
            .create_stockpile("Kit", None)
            .expect("the stockpile is made");
        let recipes = cx
            .sde
            .as_ref()
            .expect("the game data")
            .recipe_book()
            .expect("the recipes read");
        let contents = contents(
            kit_id,
            vec![
                row(HOBGOBLIN_II, "Hobgoblin II", true, 3),
                row(RIFTER, "Rifter", false, 1),
                row(TRITANIUM, "Tritanium", false, 60_000),
            ],
            Place::Location(JITA_4_4),
        );
        let mut remembered = BTreeMap::new();
        let mut open_plan = None;

        clicked(
            &mut remembered,
            &mut open_plan,
            &contents,
            Some(&recipes),
            &mut cx,
        );

        let plan = open_plan.expect("the plan is shown on Build");
        assert_eq!(remembered.get(&kit_id), Some(&plan));
        assert_eq!(
            products(&mut cx.store, plan),
            vec![PlanProduct {
                type_id: HOBGOBLIN_II,
                quantity: 3
            }]
        );
        assert_eq!(
            cx.store.stockpile_plans().expect("the links read"),
            BTreeMap::from([(plan, kit_id)])
        );
        assert_eq!(
            cx.store.plan_stock(plan).expect("the stock reads"),
            PlanStock::Characters(StockScope {
                characters: BTreeSet::from([MAIN]),
                places: Places::Only(BTreeSet::from([JITA_4_4])),
            })
        );
        assert!(cx.claims.needs_refresh(&[]), "the claims are marked stale");

        // Pressing again goes through the remembered plan and keeps it the only one.
        let mut contents = contents;
        contents.rows = vec![row(RIFTER, "Rifter", false, 1)];
        clicked(
            &mut remembered,
            &mut open_plan,
            &contents,
            Some(&recipes),
            &mut cx,
        );
        assert_eq!(open_plan, Some(plan));
        assert_eq!(
            products(&mut cx.store, plan),
            vec![PlanProduct {
                type_id: RIFTER,
                quantity: 1
            }]
        );
        assert_eq!(cx.store.plans().expect("the plans list").len(), 1);
    }

    #[test]
    fn a_repeated_click_keeps_the_plans_chosen_stock_and_reserve() {
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        give_stock(&mut cx, RIFTER, 1);
        let kit_id = cx
            .store
            .create_stockpile("Kit", None)
            .expect("the stockpile is made");
        let recipes = cx
            .sde
            .as_ref()
            .expect("the game data")
            .recipe_book()
            .expect("the recipes read");
        let contents = contents(
            kit_id,
            vec![row(RIFTER, "Rifter", false, 1)],
            Place::Everywhere,
        );
        let mut remembered = BTreeMap::new();
        let mut open_plan = None;
        clicked(
            &mut remembered,
            &mut open_plan,
            &contents,
            Some(&recipes),
            &mut cx,
        );
        let plan = open_plan.expect("the plan is shown on Build");

        // The player edits the plan on Build: only another character's stock, Reserve off.
        let alt = StockScope {
            characters: BTreeSet::from([MAIN + 1]),
            places: Places::All,
        };
        cx.store
            .set_plan_stock(plan, &PlanStock::Characters(alt.clone()))
            .expect("the stock is edited");
        cx.store
            .set_reserve(plan, false)
            .expect("the reserve is turned off");

        // Pressing again after a restart, with nothing remembered, only replaces the product list.
        remembered.clear();
        clicked(
            &mut remembered,
            &mut open_plan,
            &contents,
            Some(&recipes),
            &mut cx,
        );
        assert_eq!(open_plan, Some(plan));
        assert_eq!(cx.store.plans().expect("the plans read").len(), 1);
        assert_eq!(
            cx.store.plan_stock(plan).expect("the stock reads"),
            PlanStock::Characters(alt)
        );
        assert!(
            cx.store
                .reserving_plans()
                .expect("the plans read")
                .is_empty()
        );
    }

    #[test]
    fn a_player_without_characters_gets_a_plan_with_no_stock() {
        let dir = TempDir::new().expect("a temp folder");
        let sde = fixture_sde(&dir);
        let recipes = recipes(&sde);
        let mut store = store(&dir);
        let kit = kit(&mut store);
        let rows = [row(RIFTER, "Rifter", true, 2)];
        let characters = BTreeSet::new();
        let places = Places::All;
        let id = write(input(
            &mut store,
            kit,
            &rows,
            &recipes,
            &sde,
            &characters,
            &places,
            None,
        ))
        .expect("the plan is made");
        assert_eq!(
            products(&mut store, id),
            [PlanProduct {
                type_id: RIFTER,
                quantity: 2
            }]
        );
        assert_eq!(store.plan_stock(id).expect("the stock"), PlanStock::Pasted);
        assert!(store.reserving_plans().expect("the plans").is_empty());
        assert_eq!(
            store.stockpile_plans().expect("the links"),
            BTreeMap::from([(id, kit)])
        );
    }

    #[test]
    fn only_the_jobs_the_stockpile_counts_are_remembered() {
        use mop_core::reserve::RunningJob;
        use mop_core::stockpile::{Characters, Filter, Source, Stockpile};
        let dir = TempDir::new().expect("a temp folder");
        let mut cx = shared(&dir);
        let kit = kit(&mut cx.store);
        cx.store
            .save_stockpile(&Stockpile {
                id: kit,
                name: "Kit".to_owned(),
                group: None,
                multiplier: 1,
                targets: Vec::new(),
                includes: Vec::new(),
                filters: vec![Filter {
                    characters: Characters::All,
                    place: Place::Location(JITA_4_4),
                    sources: [Source::Jobs].into(),
                }],
                warn_under: mop_core::stockpile::DEFAULT_WARN_UNDER,
                freight: None,
                materials_at: Place::Everywhere,
            })
            .expect("the stockpile is saved");
        let plan = saved(&mut cx.store, "Kit (short)");
        let job = |job_id, units, place| RunningJob {
            job_id,
            character_id: MAIN,
            product: RIFTER,
            units,
            place,
        };
        // 5 for Jita, which the stockpile counts, and 3 for Amarr, which it does not. The third
        // delivers to Jita too, but makes a part for a plan of Hobgoblins.
        cx.claims.running = vec![
            job(501, 5, JITA_4_4),
            job(502, 3, 60_008_494),
            job(503, 1, JITA_4_4),
        ];
        let other = saved(&mut cx.store, "Drones");
        let drones = [PlanProduct {
            type_id: HOBGOBLIN_II,
            quantity: 1,
        }];
        cx.store
            .set_plan_products(other, &drones, NOW)
            .expect("the products are saved");
        cx.store
            .assign_job(503, other, NOW)
            .expect("the job is linked");

        let products = BTreeSet::from([RIFTER]);
        let stockpile = cx.store.stockpile(kit).expect("read").expect("the kit");
        let running = running_counted(&stockpile.filters, &products, &mut cx).expect("counted");
        assert_eq!(running, BTreeSet::from([501]));
        remember_counted(
            plan,
            &stockpile.filters,
            &products,
            &running,
            &RecipeBook::new(),
            &mut cx,
        )
        .expect("the jobs are saved");
        assert_eq!(
            claims::counted_jobs(&cx.store, plan).expect("the jobs read"),
            BTreeSet::from([501])
        );
    }
}
