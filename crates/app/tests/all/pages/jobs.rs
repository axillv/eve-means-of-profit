//! The Jobs page's pictures: the jobs that still go, the finished ones with a job's hover, the list
//! of plans a job can be linked to, and the page in a small window.

use super::*;

use mop_store::plans::PlanStage;

use super::wallet::assert_all_shown;

/// 2026-12-25 19:52 UTC, the time of the pictures.
const NOW: i64 = 1_798_228_320;
/// When the jobs were read: four minutes before the clock.
const FETCHED: i64 = NOW - 240;
const MINUTE: i64 = 60;
const HOUR: i64 = 3_600;
const DAY: i64 = 86_400;
/// 2026-12-22 00:00 UTC.
const DAY_22: i64 = NOW - 3 * DAY - 19 * HOUR - 52 * MINUTE;

const AMAMAKE: i64 = 1_035_466_617_001;
const BOSENA: i64 = 1_035_466_617_002;

const DAMAGE_CONTROL: u32 = 70_101;
const HAMMERHEAD: u32 = 70_102;
const HOBGOBLIN: u32 = 70_103;
const BARRAGE: u32 = 70_104;
const FERNITE: u32 = 70_105;
const CRYSTALLINE: u32 = 70_106;
const ROBOTICS: u32 = 70_107;
const HOBGOBLIN_BLUEPRINT: u32 = 70_113;
const HAMMERHEAD_BLUEPRINT: u32 = 70_112;
const WARRIOR_BLUEPRINT: u32 = 70_114;
const CAP_BOOSTER_BLUEPRINT: u32 = 70_115;
const STABBER_BLUEPRINT: u32 = 70_116;
const GYRO_BLUEPRINT: u32 = 70_117;
const OTHER_BLUEPRINT: u32 = 70_118;

/// The fixture has some of these names already, so its own rows are not looked up by name here.
const ITEMS: &[(u32, &str)] = &[
    (DAMAGE_CONTROL, "Damage Control II"),
    (HAMMERHEAD, "Hammerhead II"),
    (HOBGOBLIN, "Hobgoblin II"),
    (BARRAGE, "Barrage M"),
    (FERNITE, "Fernite Carbide"),
    (CRYSTALLINE, "Crystalline Carbonide"),
    (ROBOTICS, "R.A.M.- Robotics"),
    (HOBGOBLIN_BLUEPRINT, "Hobgoblin II Blueprint"),
    (HAMMERHEAD_BLUEPRINT, "Hammerhead II Blueprint"),
    (WARRIOR_BLUEPRINT, "Warrior II Blueprint"),
    (CAP_BOOSTER_BLUEPRINT, "Cap Booster 800 Blueprint"),
    (STABBER_BLUEPRINT, "Stabber Blueprint"),
    (GYRO_BLUEPRINT, "Gyrostabilizer II Blueprint"),
    (OTHER_BLUEPRINT, "Blueprint"),
];

const MANUFACTURING: u32 = 1;
const TE_RESEARCH: u32 = 3;
const COPYING: u32 = 5;
const INVENTION: u32 = 8;
const REACTIONS: u32 = 11;

/// A job of the pictures: its id, activity, what it makes, runs, status, end and how long it takes.
fn job(
    job_id: i64,
    activity_id: u32,
    makes: u32,
    runs: u32,
    status: JobStatus,
    end: i64,
    takes: i64,
) -> Job {
    let place = if activity_id == MANUFACTURING && makes != ROBOTICS {
        AMAMAKE
    } else {
        BOSENA
    };
    Job {
        job_id,
        activity_id,
        blueprint_type_id: if makes == HAMMERHEAD {
            HAMMERHEAD_BLUEPRINT
        } else {
            OTHER_BLUEPRINT
        },
        product_type_id: Some(makes),
        runs,
        status,
        start: end - takes,
        end,
        completed: None,
        facility_id: place,
        station_id: place,
        output_location_id: place,
        installer_id: 0,
        cost: Money::parse_isk("1,846,200.00").ok(),
        licensed_runs: None,
    }
}

fn kessa_jobs() -> Vec<Job> {
    use JobStatus::{Active, Delivered, Paused, Ready};
    let takes = 12 * HOUR + 24 * MINUTE;
    let on = |day: i64, hour: i64, minute: i64| {
        DAY_22 + (day - 22) * DAY + hour * HOUR + minute * MINUTE
    };
    vec![
        job(
            1,
            MANUFACTURING,
            DAMAGE_CONTROL,
            10,
            Ready,
            NOW - 3 * HOUR,
            takes,
        ),
        job(3, REACTIONS, CRYSTALLINE, 40, Ready, NOW - HOUR, takes),
        job(
            4,
            MANUFACTURING,
            HAMMERHEAD,
            20,
            Active,
            NOW + 72 * MINUTE,
            takes,
        ),
        job(
            5,
            MANUFACTURING,
            HOBGOBLIN,
            60,
            Active,
            NOW + 225 * MINUTE,
            takes,
        ),
        job(
            7,
            MANUFACTURING,
            BARRAGE,
            30,
            Active,
            NOW + 545 * MINUTE,
            takes,
        ),
        job(11, COPYING, STABBER_BLUEPRINT, 5, Paused, NOW + DAY, takes),
        job(
            21,
            MANUFACTURING,
            HOBGOBLIN,
            60,
            Delivered,
            on(25, 7, 14),
            takes,
        ),
        job(
            22,
            MANUFACTURING,
            HAMMERHEAD,
            20,
            Delivered,
            on(24, 21, 40),
            takes,
        ),
        job(
            23,
            REACTIONS,
            CRYSTALLINE,
            40,
            Delivered,
            on(24, 18, 2),
            takes,
        ),
        job(
            26,
            MANUFACTURING,
            DAMAGE_CONTROL,
            10,
            Delivered,
            on(23, 16, 8),
            takes,
        ),
        job(
            27,
            MANUFACTURING,
            BARRAGE,
            30,
            Delivered,
            on(22, 22, 47),
            takes,
        ),
    ]
}

fn tamo_jobs() -> Vec<Job> {
    use JobStatus::{Active, Cancelled, Delivered, Ready};
    let on = |day: i64, hour: i64, minute: i64| {
        DAY_22 + (day - 22) * DAY + hour * HOUR + minute * MINUTE
    };
    vec![
        job(
            2,
            INVENTION,
            HOBGOBLIN_BLUEPRINT,
            8,
            Ready,
            NOW - 2 * HOUR,
            DAY,
        ),
        job(
            6,
            INVENTION,
            WARRIOR_BLUEPRINT,
            10,
            Active,
            NOW + 380 * MINUTE,
            DAY,
        ),
        job(8, REACTIONS, FERNITE, 60, Active, NOW + 28 * HOUR, 2 * DAY),
        job(
            9,
            TE_RESEARCH,
            CAP_BOOSTER_BLUEPRINT,
            1,
            Active,
            NOW + 59 * HOUR,
            3 * DAY,
        ),
        job(
            10,
            INVENTION,
            HAMMERHEAD_BLUEPRINT,
            12,
            Active,
            NOW + 66 * HOUR,
            3 * DAY,
        ),
        job(
            24,
            INVENTION,
            WARRIOR_BLUEPRINT,
            10,
            Delivered,
            on(24, 11, 55),
            DAY,
        ),
        job(
            25,
            INVENTION,
            GYRO_BLUEPRINT,
            6,
            Cancelled,
            on(23, 20, 31),
            DAY,
        ),
        job(
            28,
            MANUFACTURING,
            ROBOTICS,
            25,
            Delivered,
            on(22, 9, 20),
            DAY,
        ),
    ]
}

fn save_jobs(env: &Env, character_id: u64, jobs: Vec<Job>) {
    let data = CharacterData {
        character_id,
        assets: None,
        orders: None,
        jobs: Some(Fetched {
            data: jobs,
            fetched_at: FETCHED,
            last_modified: None,
            expires: None,
        }),
        wallet: None,
        contracts: None,
    };
    saved::save_character(&esi_dir(env), &data).expect("the jobs are saved");
}

/// A saved plan of `products` in the stage the pictures show.
fn plan(store: &mut Store, name: &str, products: &[(u32, u64)], stage: PlanStage) -> i64 {
    let products: Vec<mop_core::plan::PlanProduct> = products
        .iter()
        .map(|(type_id, quantity)| mop_core::plan::PlanProduct {
            type_id: *type_id,
            quantity: *quantity,
        })
        .collect();
    let first = products.first().expect("a plan has a product");
    let record = PlanRecord {
        id: 0,
        name: name.to_owned(),
        product: first.type_id,
        quantity: first.quantity,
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
    let id = store.create_plan(&record, NOW).expect("the plan is saved");
    store
        .set_plan_products(id, &products, NOW)
        .expect("the products are saved");
    store
        .set_plan_stage_override(id, Some(stage))
        .expect("the stage is saved");
    id
}

/// The jobs and plans of the pictures.
fn jobs_env() -> Env {
    let env = env();
    seed_game_data(&env, ITEMS, &[]);
    let place = |id: i64, name: &str| {
        format!(
            "\"{id}\":{{\"name\":\"{name}\",\"system_id\":null,\"refused\":false,\"checked_at\":{FETCHED}}}"
        )
    };
    let places = format!(
        "{{\"version\":1,\"structures\":{{{},{}}}}}",
        place(AMAMAKE, "Amamake Keepstar"),
        place(BOSENA, "Bosena Tatara")
    );
    fs::write(esi_dir(&env).join("places.json"), places).expect("places written");
    save_jobs(&env, KESSA, kessa_jobs());
    save_jobs(&env, TAMO, tamo_jobs());
    let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store;
    let short = [(HOBGOBLIN, 224), (ROBOTICS, 25)];
    plan(
        &mut store,
        "Amamake builds, short",
        &short,
        PlanStage::Planned,
    );
    let mut linked = |name: &str, product: (u32, u64), jobs: [i64; 2]| {
        let id = plan(&mut store, name, &[product], PlanStage::Building);
        for job in jobs {
            store.assign_job(job, id, NOW).expect("the job is linked");
        }
    };
    linked("Damage Control II × 10", (DAMAGE_CONTROL, 10), [1, 26]);
    linked("Hammerhead II × 20", (HAMMERHEAD, 20), [4, 22]);
    linked("Barrage M × 150,000", (BARRAGE, 150_000), [7, 27]);
    let mut settings = store.settings().expect("settings");
    settings.last_sde_check = Some(NOW);
    store.save_settings(&settings).expect("settings are saved");
    env
}

fn jobs_start(env: &Env, size: egui::Vec2) -> Harness<'static, App> {
    let config = AppConfig {
        data_dir: env.data.clone(),
        cache_dir: env.cache.clone(),
        fetch: Box::new(NoNetwork),
        clock: Box::new(|| NOW),
        eve: Box::new(PagesEve::new(None)),
        market: Box::new(crate::offline::Offline),
    };
    let mut harness = crate::ui::start_app(size, config);
    crate::ui::no_images(&mut harness);
    harness.state_mut().shared_mut().market = Arc::new(Prices::new(Box::new(EmptyForge)));
    harness.state_mut().show_page(Page::Jobs);
    until(&mut harness, "the jobs", |h| shown(h, "Active 11"));
    // The button says "Updating…" while the app reads the characters again.
    crate::ui::wait_for_app(&mut harness);
    until(&mut harness, "the end of the update", |h| {
        shown(h, "Update")
    });
    harness
}

/// Every row of the approved picture, in its order: the item, the runs, the plan and the last cell.
fn assert_rows(harness: &Harness<'_, App>, rows: &[(&str, &str, &str)]) {
    let mut last = 0.0;
    for (end, item, plan) in rows {
        assert!(
            crate::ui::on_row(harness, end, &[item, plan]),
            "{item} {end}"
        );
        // Several rows can say Ready, so only the words on one row are placed.
        if harness.query_all_by_label(end).count() == 1 {
            let at = crate::ui::top(harness, end);
            assert!(at > last, "{item} is in its place");
            last = at;
        }
    }
}

#[test]
fn jobs_active_picture_shows_what_ends_next() {
    let env = jobs_env();
    let mut harness = jobs_start(&env, vec2(1280.0, 720.0));
    assert_all_shown(
        &harness,
        &[
            "Updated 4 min ago",
            "Update",
            "Character All",
            "Activity All",
            "Active 11",
            "Ready 3",
            "Finished 8",
        ],
    );
    assert_rows(
        &harness,
        &[
            ("Ready", "Damage Control II", "Damage Control II × 10"),
            ("1h 12m", "Hammerhead II", "Hammerhead II × 20"),
            ("3h 45m", "Hobgoblin II", "None"),
            ("6h 20m", "Warrior II Blueprint", "–"),
            ("9h 05m", "Barrage M", "Barrage M × 150,000"),
            ("1d 4h", "Fernite Carbide", "–"),
            ("2d 11h", "Cap Booster 800 Blueprint", "–"),
            ("2d 18h", "Hammerhead II Blueprint", "–"),
            ("Paused", "Stabber Blueprint", "–"),
        ],
    );
    assert!(crate::ui::on_row(
        &harness,
        "Next",
        &["Jobs", "11", "3", "1h 12m"]
    ));
    crate::ui::snapshot(&mut harness, "jobs-active");
}

#[test]
fn jobs_finished_picture_shows_the_hover_of_a_job() {
    let env = jobs_env();
    let mut harness = jobs_start(&env, vec2(1280.0, 720.0));
    crate::ui::click(&mut harness, "Finished 8");
    harness.remove_cursor();
    harness.run_steps(3);
    assert_rows(
        &harness,
        &[
            ("2026-12-25 07:14", "Hobgoblin II", "None"),
            ("2026-12-24 21:40", "Hammerhead II", "Hammerhead II × 20"),
            ("2026-12-24 18:02", "Crystalline Carbonide", "–"),
            ("2026-12-24 11:55", "Warrior II Blueprint", "–"),
            ("2026-12-23 20:31", "Gyrostabilizer II Blueprint", "–"),
            (
                "2026-12-23 16:08",
                "Damage Control II",
                "Damage Control II × 10",
            ),
            ("2026-12-22 22:47", "Barrage M", "Barrage M × 150,000"),
            ("2026-12-22 09:20", "R.A.M.- Robotics", "None"),
        ],
    );
    assert!(crate::ui::on_row(&harness, "Jobs", &["8", "7", "1"]));
    let tip = crate::ui::hover(&mut harness, "Hammerhead II");
    for line in [
        "Hammerhead II Blueprint",
        "2026-12-24 09:16",
        "12h 24m",
        "Job cost",
        "1,846,200.00",
        "ESI, 4 min ago",
    ] {
        assert!(tip.iter().any(|text| text == line), "{line}: {tip:?}");
    }
    crate::ui::picture(&mut harness, "jobs-finished");
}

#[test]
fn jobs_plan_picture_shows_the_plans_a_job_can_be_linked_to() {
    let env = jobs_env();
    let mut harness = jobs_start(&env, vec2(1280.0, 720.0));
    crate::ui::click(&mut harness, "Plan of Hobgoblin II: None");
    assert!(crate::ui::on_row(
        &harness,
        "Amamake builds, short",
        &["Planned"]
    ));
    crate::ui::picture(&mut harness, "jobs-plan");

    // A job that has a plan can also open it.
    harness.key_press(egui::Key::Escape);
    harness.run_steps(3);
    crate::ui::click(&mut harness, "Plan of Hammerhead II: Hammerhead II × 20");
    assert!(shown(&harness, "Open plan"));
    crate::ui::picture(&mut harness, "jobs-linked");
}

#[test]
fn jobs_small_picture_fits_the_least_window() {
    let env = jobs_env();
    let mut harness = jobs_start(&env, vec2(840.0, 509.0));
    let right = harness.get_by_label("Ends in").rect().max.x;
    assert!(right <= 840.0, "every column fits: {right}");
    crate::ui::click(&mut harness, "Finished 8");
    let right = harness.get_by_label("Ended").rect().max.x;
    assert!(right <= 840.0, "every column fits: {right}");
    crate::ui::snapshot(&mut harness, "jobs-small");
}
