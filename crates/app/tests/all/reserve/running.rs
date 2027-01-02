use super::*;

use std::collections::BTreeSet;
use std::thread;
use std::time::Duration;

use mop_core::stockpile::{
    Characters, DEFAULT_WARN_UNDER, Filter, Place as StockPlace, Source, Stockpile, Target,
};

fn open_plan(harness: &mut Harness<'_, App>, name: &str) {
    build_ui::open_plan(harness, name);
}

#[test]
fn an_assigned_job_adds_to_pasted_stock() {
    let env = stock_environment();
    let c = make_plan(&env, "Hobgoblin C", 2, &[HOBGOBLIN_I], "Hobgoblin I\t1");
    assign(&env, 503, c);

    let mut harness = start(&env, login());
    open_plan(&mut harness, "Hobgoblin C");
    assert_part(&mut harness, "Hobgoblin I", "Build", "2", Some("2"), "0");
    drop(harness);

    store(&env)
        .unassign_job(503)
        .expect("the job is unassigned");
    let mut harness = start(&env, login());
    open_plan(&mut harness, "Hobgoblin C");
    assert_part(&mut harness, "Hobgoblin I", "Build", "2", Some("1"), "1");
}

#[test]
fn the_need_hover_shows_the_assigned_running_jobs() {
    let env = stock_environment();
    reserving_pair(&env);

    let mut harness = start(&env, login());
    open_plan(&mut harness, "Hobgoblin B");
    assert_part(&mut harness, "Hobgoblin I", "Build", "2", Some("1"), "1");
    let lines = need_hover(&mut harness, "Hobgoblin I");
    assert_eq!(
        receipt_value(&lines, "Running jobs").as_deref(),
        Some("1"),
        "the Need hover: {lines:?}"
    );

    open_plan(&mut harness, "Hobgoblin A");
    for row in ["Hobgoblin II", "Hobgoblin I"] {
        let lines = need_hover(&mut harness, row);
        assert_eq!(
            receipt_value(&lines, "Running jobs"),
            None,
            "{row} shows Running jobs: {lines:?}"
        );
    }
    build_ui::fold_name(&mut harness, "Hobgoblin I");
    let lines = need_hover(&mut harness, "Tritanium");
    assert_eq!(
        receipt_value(&lines, "Running jobs"),
        None,
        "Tritanium shows Running jobs: {lines:?}"
    );
}

#[test]
fn running_is_used_before_the_hangar_units() {
    let env = stock_environment();
    let (a, b) = reserving_pair(&env);
    set_order(&env, &[b, a]);

    let mut harness = start(&env, login());
    open_plan(&mut harness, "Hobgoblin B");
    assert_part(&mut harness, "Hobgoblin I", "Build", "2", Some("2"), "0");
    let lines = need_hover(&mut harness, "Hobgoblin I");
    assert_eq!(
        receipt_value(&lines, "Running jobs").as_deref(),
        Some("1"),
        "the Need hover: {lines:?}"
    );
}

#[test]
fn running_follows_the_job_assigned_to_a_pasted_plan() {
    let env = stock_environment();
    reserving_pair(&env);
    let c = make_plan(&env, "Hobgoblin C", 2, &[HOBGOBLIN_I], "Hobgoblin I\t1");
    assign(&env, 503, c);

    let mut harness = start(&env, login());
    open_plan(&mut harness, "Hobgoblin C");
    assert_part(&mut harness, "Hobgoblin I", "Build", "2", Some("2"), "0");
    let lines = need_hover(&mut harness, "Hobgoblin I");
    assert_eq!(
        receipt_value(&lines, "Running jobs").as_deref(),
        Some("2"),
        "the Need hover: {lines:?}"
    );
    let lines = need_hover(&mut harness, "Hobgoblin II");
    assert_eq!(receipt_value(&lines, "Running jobs"), None);
    if build_ui::has_row(&harness, Card::Parts, "Tritanium") {
        let lines = need_hover(&mut harness, "Tritanium");
        assert_eq!(receipt_value(&lines, "Running jobs"), None);
    } else {
        assert_buy(&harness, "Tritanium", "0", MISSING, MISSING);
    }
}

/// The prices of a Hobgoblin I and the four minerals it is built from.
struct ForgePrices;

impl BytesHttp for ForgePrices {
    fn get_bytes(
        &self,
        _url: &str,
        _if_none_match: Option<&str>,
    ) -> Result<BytesResponse, MarketError> {
        fn row(type_id: u32, price: &str) -> String {
            format!(
                "10000002|{type_id}|false,{price},{price},{price},0.0,{price},1000000,30,{price},175414\n"
            )
        }
        let header = "what,weightedaverage,maxval,minval,stddev,median,volume,numorders,fivepercent,orderSet\n";
        let mut text = header.to_owned();
        for (type_id, price) in [
            (HOBGOBLIN_I, "27500.00"),
            (TRITANIUM, "4.00"),
            (35, "10.00"),
            (37, "50.00"),
            (38, "800.00"),
        ] {
            text.push_str(&row(type_id, price));
        }
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(text.as_bytes())
            .map_err(|error| MarketError::Network(error.to_string()))?;
        let body = encoder
            .finish()
            .map_err(|error| MarketError::Network(error.to_string()))?;
        Ok(BytesResponse {
            status: 200,
            etag: Some("\"1\"".to_owned()),
            last_modified: Some("Mon, 12 Jan 1970 13:46:40 GMT".to_owned()),
            retry_after: None,
            body,
        })
    }
}

/// Asks the fake Forge for its file and waits until the page holds it.
fn fetch_prices(harness: &mut Harness<'_, App>) {
    let market = {
        let shared = harness.state_mut().shared_mut();
        let market = Arc::clone(&shared.market);
        market.refresh(&shared.worker, NOW, true);
        market
    };
    for _ in 0..500 {
        harness.run();
        if market.published_at().is_some() {
            harness.run_steps(4);
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("the prices did not arrive");
}

/// Saves Main with one active Hobgoblin I manufacturing job of `runs` runs.
fn save_main_job(env: &Env, runs: u32, status: JobStatus) {
    let mut job = job(503, runs, JITA_4_4);
    job.status = status;
    let data = CharacterData {
        character_id: u64::try_from(MAIN).expect("an id that fits"),
        assets: Some(fetched(OwnedAssets {
            assets: CharacterAssets {
                character_id: MAIN,
                updated: Some(990_000),
                assets: Vec::new(),
            },
            names: BTreeMap::new(),
        })),
        orders: None,
        jobs: Some(fetched(vec![job])),
        wallet: None,
        contracts: None,
    };
    save_character(env, &data);
}

/// A saved plan of `quantity` of `product`, with no stock of its own.
fn plan_of(env: &Env, name: &str, product: u32, quantity: u64) -> i64 {
    let record = PlanRecord {
        id: 0,
        name: name.to_owned(),
        product,
        quantity,
        build: BTreeSet::new(),
        me: BTreeMap::new(),
        manufacturing: None,
        reactions: None,
        price_rule: PriceRule::WalkSell,
        route: None,
        service: None,
        packing: Packing::default(),
        pasted_stock: String::new(),
        created_at: NOW,
        updated_at: NOW,
    };
    store(env)
        .create_plan(&record, NOW)
        .expect("the plan is saved")
}

/// The value shown beside `label` on the setup card.
fn setup_value(harness: &Harness<'_, App>, label: &str) -> String {
    build_ui::beside(harness, label)
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("no value beside {label:?}"))
}

/// Asserts the plan of 9 shows 4 left to build after a 5-run job, with the buy list of 4 and the
/// same Cost and Profit.
fn assert_four_left(env: &Env) {
    let mut harness = start_with_market(env, login(), Box::new(ForgePrices));
    fetch_prices(&mut harness);
    open_plan(&mut harness, "Drones");
    assert_part(&mut harness, "Hobgoblin I", "Build", "9", Some("5"), "4");
    let lines = need_hover(&mut harness, "Hobgoblin I");
    assert_eq!(
        receipt_value(&lines, "Running jobs").as_deref(),
        Some("5"),
        "the Need hover: {lines:?}"
    );
    assert_eq!(
        parts_row(&harness, "Hobgoblin I"),
        ["Hobgoblin I", "Build", "Product", "9"]
    );
    for (name, need, cost) in [
        ("Tritanium", "2,036", "8,144"),
        ("Pyerite", "28", "280"),
        ("Isogen", "16", "800"),
        ("Nocxium", "8", "6,400"),
    ] {
        let expected = vec![
            name.to_owned(),
            need.to_owned(),
            MISSING.to_owned(),
            need.to_owned(),
            cost.to_owned(),
        ];
        assert_eq!(buy_row(&harness, name), expected, "{name}");
    }
    assert_eq!(setup_value(&harness, "Cost"), "35,154");
    assert_eq!(setup_value(&harness, "Forge sell value"), "247,500");
    assert_eq!(setup_value(&harness, "Profit (excl. fees)"), "212,346");
}

#[test]
fn a_running_product_job_leaves_four_to_build_and_keeps_cost_and_profit() {
    let env = make_env();
    save_main_job(&env, 5, JobStatus::Active);
    let plan = plan_of(&env, "Drones", HOBGOBLIN_I, 9);
    assign(&env, 503, plan);

    assert_four_left(&env);

    // The same job delivered still leaves 4.
    save_main_job(&env, 5, JobStatus::Delivered);
    assert_four_left(&env);
}

#[test]
fn a_stockpile_counting_a_job_makes_a_plan_of_four_and_linking_it_leaves_four() {
    let env = make_env();
    save_main_job(&env, 5, JobStatus::Active);
    let stockpile = store(&env)
        .create_stockpile("Kit", None)
        .expect("the stockpile is made");
    store(&env)
        .save_stockpile(&Stockpile {
            id: stockpile,
            name: "Kit".to_owned(),
            group: None,
            multiplier: 1,
            targets: vec![Target {
                type_id: HOBGOBLIN_I,
                units: 9,
                ignore_multiplier: false,
                follows: None,
                build: false,
            }],
            includes: Vec::new(),
            filters: vec![Filter {
                characters: Characters::All,
                place: StockPlace::Everywhere,
                sources: BTreeSet::from([Source::Jobs]),
            }],
            warn_under: DEFAULT_WARN_UNDER,
            freight: None,
            materials_at: StockPlace::Everywhere,
        })
        .expect("the stockpile is saved");

    let mut harness = start(&env, login());
    until(&mut harness, "the short count", |h| {
        shown(h, "1 item short") && shown(h, "Build what is short")
    });
    build_ui::click(&mut harness, "Build what is short");
    for _ in 0..100 {
        harness.run();
        if store(&env).plans().expect("the plans").len() == 1 {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let plans = store(&env).plans().expect("the plans");
    assert_eq!(plans.len(), 1);
    let plan = plans.first().expect("one plan").id;
    assert_eq!(
        store(&env).plan_products(plan).expect("the products"),
        [mop_core::plan::PlanProduct {
            type_id: HOBGOBLIN_I,
            quantity: 4,
        }]
    );
    assert_eq!(
        eve_means_of_profit::claims::counted_jobs(&store(&env), plan).expect("the counted jobs"),
        BTreeSet::from([503]),
        "the plan remembers the job the stockpile counted"
    );
    drop(harness);

    assign(&env, 503, plan);
    let mut harness = start(&env, login());
    open_plan(&mut harness, "Kit (short)");
    assert_part(&mut harness, "Hobgoblin I", "Build", "4", None, "4");
    assert_eq!(
        store(&env).reserving_plans().expect("reserving"),
        vec![plan]
    );
}
