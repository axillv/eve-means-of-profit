use super::*;

use std::sync::Arc;

use crate::ui::{hover, hover_at, on_row, picture};
use egui::{Event, Modifiers, MouseWheelUnit, TouchPhase, pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use mop_core::net_worth::Part;
use mop_market::plex::PLEX;

/// The clock: 2026-12-25 19:52 UTC.
const NW_NOW: i64 = 1_798_228_320;
/// Today's record, four minutes before the clock.
const NW_TODAY: i64 = NW_NOW - 240;
/// 2026-09-26 19:40 UTC, the first of the ninety-one daily records.
const NW_FIRST: i64 = 1_790_451_600;
const NW_DAY: i64 = 86_400;

const KESSA: u64 = 2_112_000_011;
const TAMO: u64 = 2_112_000_012;
const ORIN: u64 = 2_112_000_013;

const TRITANIUM: u32 = 34;
const PYERITE: u32 = 35;
const PAU: u32 = 11_688;

/// The Tritanium units each character holds every day.
const KESSA_TRIT: u64 = 120_000_000;
const TAMO_TRIT: u64 = 46_000_000;
const ORIN_TRIT: u64 = 20_000_040;
/// The Pyerite units each character starts and ends the series with.
const KESSA_PYER: (u64, u64) = (240_000_000, 391_500_000);
const TAMO_PYER: (u64, u64) = (85_000_000, 130_612_500);
const ORIN_PYER: (u64, u64) = (40_000_000, 59_557_173);

const PLEX_UNITS: u64 = 110;
const JOB_UNITS: u64 = 1_000;
const LAST_DAY: usize = 90;
const STRETCHED_DAY: usize = 58;

fn isk(text: &str) -> Money {
    Money::parse_isk(text).expect("a test amount")
}

fn amount(from: Money, to: Money, step: i64, steps: i64) -> Money {
    let from = i128::from(from.ten_thousandths());
    let to = i128::from(to.ten_thousandths());
    let value = from + (to - from) * i128::from(step) / i128::from(steps);
    Money::from_ten_thousandths(i64::try_from(value).expect("a test amount"))
}

/// The record time of day `day` of the series.
fn day_at(day: usize) -> i64 {
    if day == LAST_DAY {
        NW_TODAY
    } else {
        NW_FIRST + i64::try_from(day).expect("a day") * NW_DAY
    }
}

fn trit_price(day: usize) -> Money {
    if day == LAST_DAY {
        isk("3.90")
    } else {
        isk("4.00")
    }
}

fn trit_units(pilot: &str) -> u64 {
    match pilot {
        "Kessa" => KESSA_TRIT,
        "Tamo" => TAMO_TRIT,
        _ => ORIN_TRIT,
    }
}

fn pyer_units(pilot: &str, day: usize) -> u64 {
    let (from, to) = match pilot {
        "Kessa" => KESSA_PYER,
        "Tamo" => TAMO_PYER,
        _ => ORIN_PYER,
    };
    let step = i64::try_from(day.min(88)).expect("a day");
    let from = i128::from(from);
    let to = i128::from(to);
    let value = from + (to - from) * i128::from(step) / 88;
    u64::try_from(value).expect("a unit count")
}

/// The day's target total, before Kessa's wallet is set to make it exact.
fn target_total(day: usize) -> Money {
    if day == 0 {
        return isk("6,710,000,000.00");
    }
    if day == 1 {
        return isk("6,722,000,000.00");
    }
    if day == LAST_DAY - 1 {
        return isk("9,087,041,614.19");
    }
    if day == LAST_DAY {
        return isk("8,935,641,614.19");
    }
    let steps = i64::try_from(day - 1).expect("a day");
    let base = amount(isk("6,710,000,000.00"), isk("9,087,041,614.19"), steps, 88);
    let wave = [0_i64, 6, -3, 9, 2, -7, 4, 11, -2, 5, -9, 3, -5, 8, -1, 7];
    let index = (day - 2) % wave.len();
    let offset = wave[index];
    base.checked_add(Money::from_ten_thousandths(offset * 1_000_000 * 10_000))
        .expect("a test total")
}

fn assets_value(pilot: &str, day: usize) -> Money {
    let trit = trit_price(day)
        .checked_mul_qty(trit_units(pilot))
        .expect("a test asset")
        .ten_thousandths();
    let pyer = isk("8.00")
        .checked_mul_qty(pyer_units(pilot, day))
        .expect("a test asset")
        .ten_thousandths();
    Money::from_ten_thousandths(trit.checked_add(pyer).expect("a test asset"))
}

fn sell_kessa(day: usize) -> Money {
    let day = i64::try_from(day).expect("a day");
    amount(isk("610,000,000.00"), isk("922,408,300.00"), day, 90)
}

fn sell_tamo(day: usize) -> Money {
    let day = i64::try_from(day).expect("a day");
    amount(isk("40,000,000.00"), isk("56,200,000.00"), day, 90)
}

fn escrow_kessa(day: usize) -> Money {
    let day = i64::try_from(day).expect("a day");
    amount(isk("10,000,000.00"), isk("16,553,998.18"), day, 90)
}

fn wallet_tamo(day: usize) -> Money {
    let day = i64::try_from(day).expect("a day");
    amount(isk("300,000,000.00"), isk("428,200,000.00"), day, 90)
}

fn wallet_orin(day: usize) -> Money {
    let day = i64::try_from(day.min(88)).expect("a day");
    amount(isk("45,000,000.00"), isk("64,120,880.14"), day, 88)
}

fn jobs_value() -> Money {
    isk("61,284.00")
        .checked_mul_qty(JOB_UNITS)
        .expect("a test job value")
}

fn plex_value() -> Money {
    isk("5,412,000.00")
        .checked_mul_qty(PLEX_UNITS)
        .expect("a test vault value")
}

fn wallet_kessa(day: usize) -> Money {
    let mut spent = Money::ZERO;
    for pilot in ["Kessa", "Tamo", "Orin"] {
        spent = spent
            .checked_add(assets_value(pilot, day))
            .expect("a test sum");
    }
    for part in [
        wallet_tamo(day),
        wallet_orin(day),
        sell_kessa(day),
        sell_tamo(day),
        escrow_kessa(day),
        jobs_value(),
        plex_value(),
    ] {
        spent = spent.checked_add(part).expect("a test sum");
    }
    target_total(day).checked_sub(spent).expect("a test wallet")
}

fn units(pilot: &str, day: usize) -> BTreeMap<u32, u64> {
    BTreeMap::from([
        (TRITANIUM, trit_units(pilot)),
        (PYERITE, pyer_units(pilot, day)),
    ])
}

fn empty_units() -> BTreeMap<u32, u64> {
    BTreeMap::new()
}

fn seen(
    wallet: Money,
    assets: BTreeMap<u32, u64>,
    sell_orders: Money,
    buy_escrow: Money,
    jobs_output: BTreeMap<u32, u64>,
) -> Snapshot {
    Snapshot::Seen(Holdings {
        wallet: Some(wallet),
        assets: Some(assets),
        sell_orders: Some(sell_orders),
        buy_escrow: Some(buy_escrow),
        jobs_output: Some(jobs_output),
        contracts: Some(ContractHoldings::default()),
    })
}

fn row(price: Money) -> SummaryRow {
    SummaryRow {
        min: price,
        max: price,
        weighted_average: price,
        median: price,
        five_percent: price,
        volume: 1_000,
        orders: 7,
    }
}

fn point_copy(day: usize) -> PointPrices {
    let at = day_at(day);
    PointPrices {
        at,
        published_at: Some(at - 60),
        rows: BTreeMap::from([
            ((TRITANIUM, Side::Sell), row(trit_price(day))),
            ((PYERITE, Side::Sell), row(isk("8.00"))),
            ((PAU, Side::Sell), row(isk("61,284.00"))),
            ((PLEX, Side::Sell), row(isk("5,412,000.00"))),
        ]),
    }
}

/// A jEve profile holding Orin Vask, whose name the page takes from it.
fn seed_jeve(env: &Env) -> PathBuf {
    let folder = env.data.join("jeve");
    fs::create_dir_all(&folder).expect("the jEve folder");
    let db = Connection::open(folder.join("#Default.db")).expect("the jEve profile");
    let sql = format!(
        "CREATE TABLE owners (accountid TEXT, ownerid INTEGER, name TEXT, corp TEXT, show NUMERIC, \
         invalid NUMERIC, assetslastupdate INTEGER, assetsnextupdate INTEGER, scopes TEXT, \
         UNIQUE(accountid));
         CREATE TABLE assets (accountid TEXT, count INTEGER, flagid INTEGER, flagstring TEXT, \
         itemid INTEGER, typeid INTEGER, locationid INTEGER, singleton NUMERIC, rawquantity INTEGER, \
         UNIQUE(accountid, itemid));
         CREATE TABLE blueprints (accountid TEXT, itemid INTEGER, locationid INTEGER, typeid INTEGER, \
         flagid INTEGER, flagstring TEXT, quantity INTEGER, timeefficiency INTEGER, \
         materialefficiency INTEGER, runs NUMERIC, UNIQUE(accountid, itemid));
         INSERT INTO owners (accountid, ownerid, name, show, invalid, assetslastupdate, scopes) \
         VALUES ('j4', {ORIN}, 'Orin Vask', 1, 0, 700000000, 'esi-assets.read_assets.v1');"
    );
    db.execute_batch(&sql).expect("the jEve profile builds");
    drop(db);
    folder
}

fn seed_daily(store: &mut Store, skip: impl Fn(usize) -> bool) {
    for day in 0..=LAST_DAY {
        if skip(day) {
            continue;
        }
        let at = day_at(day);
        store
            .add_record(&Record {
                character: CharacterKey::Id(KESSA),
                at,
                snapshot: seen(
                    wallet_kessa(day),
                    units("Kessa", day),
                    sell_kessa(day),
                    escrow_kessa(day),
                    BTreeMap::from([(PAU, JOB_UNITS)]),
                ),
            })
            .expect("Kessa's record is written");
        store
            .add_record(&Record {
                character: CharacterKey::Id(TAMO),
                at,
                snapshot: seen(
                    wallet_tamo(day),
                    units("Tamo", day),
                    sell_tamo(day),
                    Money::ZERO,
                    empty_units(),
                ),
            })
            .expect("Tamo's record is written");
        if day <= 88 {
            store
                .add_record(&Record {
                    character: CharacterKey::Id(ORIN),
                    at,
                    snapshot: seen(
                        wallet_orin(day),
                        units("Orin", day),
                        Money::ZERO,
                        Money::ZERO,
                        empty_units(),
                    ),
                })
                .expect("Orin's record is written");
        }
        store
            .save_point_prices(&point_copy(day))
            .expect("the day's prices are saved");
    }
}

fn imported_record(day: usize) -> Record {
    let day_count = u64::try_from(day).expect("a day");
    let step = |base: &str, each: &str| -> Money {
        let added = isk(each).checked_mul_qty(day_count).expect("a test amount");
        isk(base).checked_add(added).expect("a test amount")
    };
    Record {
        character: CharacterKey::Id(KESSA),
        at: day_at(day),
        snapshot: Snapshot::Imported(BTreeMap::from([
            (Part::Contracts, step("120,000,000.00", "50,000.00")),
            (Part::ContractCollateral, step("44,000,000.00", "30,000.00")),
            (Part::Implants, step("70,000,000.00", "120,000.00")),
        ])),
    }
}

fn save_settings(store: &mut Store) {
    store
        .set_setting("net_worth.range", "90d")
        .expect("the range is saved");
    let mut settings = store.settings().expect("settings");
    settings.last_sde_check = Some(NW_NOW);
    store.save_settings(&settings).expect("settings are saved");
}

fn seed_store(env: &Env) {
    seed_store_skipping(env, |_day| false);
}

fn seed_store_skipping(env: &Env, skip: impl Fn(usize) -> bool) {
    let mut store = Store::open(&env.data.join("user.sqlite"), NW_NOW)
        .expect("the store opens")
        .store;
    let kessa_account = store.add_account("Kessa's account").expect("an account");
    store
        .set_account(KESSA, Some(kessa_account))
        .expect("Kessa's account is set");
    let tamo_account = store.add_account("Tamo's account").expect("an account");
    store
        .set_account(TAMO, Some(tamo_account))
        .expect("Tamo's account is set");
    store
        .set_plex(kessa_account, PLEX_UNITS, NW_FIRST)
        .expect("the PLEX count is written");
    seed_daily(&mut store, skip);
    save_settings(&mut store);
}

/// A history imported from jEve alone, with contracts, collateral and implants, and contracts
/// below zero on the named days.
fn seed_imported_store(env: &Env, minus_days: &[usize]) {
    let mut store = Store::open(&env.data.join("user.sqlite"), NW_NOW)
        .expect("the store opens")
        .store;
    let mut records: Vec<Record> = (0..=LAST_DAY).map(imported_record).collect();
    for &day in minus_days {
        if let Snapshot::Imported(parts) = &mut records[day].snapshot {
            parts.insert(Part::Contracts, isk("-150,000,000.00"));
        }
    }
    let report = store
        .import_records(&records)
        .expect("the imported history is written");
    assert_eq!(report.added, records.len());
    save_settings(&mut store);
}

/// A real account's imported jEve history for Kessa: about 7.85B ISK in parts, with contracts
/// below zero on 23 November and 26 October.
fn minus_record(day: usize) -> Record {
    let contracts = match day {
        STRETCHED_DAY => isk("-150,000,000.00"),
        30 => isk("-42,300,000.00"),
        _ => isk("18,500,000.00"),
    };
    Record {
        character: CharacterKey::Id(KESSA),
        at: day_at(day),
        snapshot: Snapshot::Imported(BTreeMap::from([
            (Part::Assets, isk("4,974,846,234.70")),
            (Part::Wallet, isk("1,927,413,678.38")),
            (Part::SellOrders, isk("875,577,528.47")),
            (Part::BuyEscrow, isk("14,467,552.85")),
            (Part::IndustryJobs, isk("59,783,071.55")),
            (Part::Contracts, contracts),
        ])),
    }
}

fn seed_minus_store(env: &Env) {
    let mut store = Store::open(&env.data.join("user.sqlite"), NW_NOW)
        .expect("the store opens")
        .store;
    let records: Vec<Record> = (0..=LAST_DAY).map(minus_record).collect();
    let report = store
        .import_records(&records)
        .expect("the imported history is written");
    assert_eq!(report.added, records.len());
    save_settings(&mut store);
}

fn pictures_env(imported: bool) -> (Env, PathBuf) {
    let env = env();
    let jeve = seed_jeve(&env);
    if imported {
        seed_imported_store(&env, &[]);
    } else {
        seed_store(&env);
    }
    (env, jeve)
}

fn login_characters() -> Vec<Character> {
    vec![character(KESSA, "Kessa Dorn"), character(TAMO, "Tamo Rhul")]
}

fn pictures_start(
    env: &Env,
    jeve: Option<PathBuf>,
    characters: Vec<Character>,
    size: egui::Vec2,
) -> Harness<'static, App> {
    let config = AppConfig {
        data_dir: env.data.clone(),
        cache_dir: env.cache.clone(),
        fetch: Box::new(NoNetwork),
        clock: Box::new(|| NW_NOW),
        eve: Box::new(FakeEve::new(characters, jeve)),
        market: Box::new(crate::offline::Offline),
    };
    let mut harness = Harness::builder()
        .with_size(size)
        .with_max_steps(crate::SETTLE_STEPS)
        .build_eframe(move |cc| {
            let mut app = crate::ui::start_on_today(&cc.egui_ctx, config);
            crate::ui::wait_for_worker(app.shared_mut());
            app
        });
    crate::ui::no_images(&mut harness);
    harness.state_mut().shared_mut().market = Arc::new(Prices::new(Box::new(EmptyForge)));
    harness
}

fn open_page(harness: &mut Harness<'static, App>, ready: &str) {
    loaded(harness);
    let entry = harness
        .get_all_by_label("Net worth")
        .next()
        .expect("a rail entry");
    assert_eq!(entry.accesskit_node().role(), Role::Button);
    entry.click();
    harness.run();
    until(harness, "the net worth page", |h| {
        shown(h, ready) || shown(h, "No characters yet.")
    });
    harness.run_steps(2);
}

fn assert_row(harness: &Harness<'_, App>, anchor: &str, cells: &[&str]) {
    assert!(
        on_row(harness, anchor, cells),
        "the {anchor} row shows {cells:?}"
    );
}

fn drawn_texts(harness: &Harness<'_, App>) -> Vec<String> {
    fn collect(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect(shape, out);
                }
            }
            egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
            egui::Shape::Noop
            | egui::Shape::Circle(_)
            | egui::Shape::Ellipse(_)
            | egui::Shape::LineSegment { .. }
            | egui::Shape::Path(_)
            | egui::Shape::Rect(_)
            | egui::Shape::Mesh(_)
            | egui::Shape::QuadraticBezier(_)
            | egui::Shape::CubicBezier(_)
            | egui::Shape::Callback(_) => {}
        }
    }
    let mut out = Vec::new();
    for clipped in &harness.output().shapes {
        collect(&clipped.shape, &mut out);
    }
    out
}

fn has_line(labels: &[String], text: &str) -> bool {
    labels
        .iter()
        .any(|entry| entry == text || entry.lines().any(|line| line == text))
}

/// `value / top` from 0 to 1 in whole steps, with no float cast.
fn fraction(value: i64, top: i64) -> f32 {
    if top <= 0 {
        return 0.0;
    }
    let steps = i128::from(value.max(0)) * 10_000 / i128::from(top);
    let steps = u16::try_from(steps.min(10_000)).unwrap_or(10_000);
    f32::from(steps) / 10_000.0
}

fn assert_main_numbers(harness: &Harness<'_, App>) {
    for text in [
        "Net worth",
        "Updated 4 min ago",
        "8.94B",
        "ISK",
        "1 day",
        "−151.4M (−1.7%)",
        "Price moves",
        "−18.6M",
        "Other",
        "−132.8M",
        "90 days",
        "+2.23B (+33.2%)",
        "Range 90 days",
        "Prices Forge sell 5%",
        "Show All parts",
        "Characters All",
        "Import jEve history",
        "Characters",
        "Character",
        "Assets",
        "Wallet",
        "Sell orders",
        "Other parts",
        "Total",
        "Parts",
        "Part",
        "Value",
        "Share",
        "Prices",
    ] {
        assert!(shown(harness, text), "{text:?} is shown");
    }
    assert_row(
        harness,
        "Kessa Dorn",
        &["3.6B", "1.41B", "922.4M", "77.8M", "6.01B"],
    );
    assert_row(
        harness,
        "Tamo Rhul",
        &["1.22B", "428.2M", "56.2M", "–", "1.71B"],
    );
    assert_row(
        harness,
        "Orin Vask",
        &["554.5M", "64.1M", "–", "–", "618.6M"],
    );
    assert_row(harness, "PLEX vault", &["–", "–", "–", "595.3M", "595.3M"]);
    assert_row(
        harness,
        "Total",
        &["5.38B", "1.91B", "978.6M", "673.2M", "8.94B"],
    );
    assert_row(
        harness,
        "Assets",
        &["5,378,757,540.00", "60.2%", "Forge sell 5%"],
    );
    assert_row(harness, "Wallet", &["1,905,117,776.01", "21.3%", "–"]);
    assert_row(
        harness,
        "Sell orders",
        &["978,608,300.00", "11.0%", "Own price"],
    );
    assert_row(
        harness,
        "PLEX vault",
        &["595,320,000.00", "6.7%", "PLEX market"],
    );
    assert_row(harness, "Jobs", &["61,284,000.00", "0.7%", "Forge sell 5%"]);
    assert_row(harness, "Buy escrow", &["16,553,998.18", "0.2%", "Escrow"]);
}

#[test]
fn networth_main_picture_shows_the_ninety_day_history() {
    let (env, jeve) = pictures_env(false);
    let mut harness = pictures_start(&env, Some(jeve), login_characters(), vec2(1280.0, 720.0));
    open_page(&mut harness, "Net worth chart");

    assert_main_numbers(&harness);
    let stale = hover(&mut harness, "Stale");
    assert!(
        stale.iter().any(|text| text == "Updated 2 days ago"),
        "{stale:?}"
    );
    crate::ui::snapshot(&mut harness, "networth-main");
    assert_eq!(
        hover(&mut harness, "8.94B"),
        vec!["8,935,641,614.19 ISK".to_owned()]
    );
}

#[test]
fn networth_hover_picture_names_the_parts_of_23_november() {
    let (env, jeve) = pictures_env(false);
    let mut harness = pictures_start(&env, Some(jeve), login_characters(), vec2(1280.0, 720.0));
    open_page(&mut harness, "Net worth chart");

    let plot = harness
        .query_all_by_label("Net worth chart")
        .next()
        .expect("the chart")
        .rect();
    let first = day_at(1);
    let last = day_at(LAST_DAY);
    let at = day_at(STRETCHED_DAY);
    let fraction = fraction(at - first, last - first);
    let x = plot.min.x + plot.width() * fraction;
    let tip = hover_at(&mut harness, pos2(x, plot.center().y));
    for text in [
        "23 Nov",
        "Net worth",
        "Assets",
        "4,806,440,240.00",
        "Wallet",
        "1,908,636,960.87",
        "Sell orders",
        "861,769,793.33",
        "PLEX vault",
        "595,320,000.00",
        "Jobs",
        "61,284,000.00",
        "Buy escrow",
        "14,223,687.72",
        "Total",
        "8,247,674,681.92",
        "Forge sell 5%, recorded 19:40",
    ] {
        assert!(has_line(&tip, text), "missing {text:?} in {tip:?}");
    }
    assert!(
        !tip.iter().any(|line| line.contains("Older data")),
        "{tip:?}"
    );
    picture(&mut harness, "networth-hover");
}

#[test]
fn networth_gaps_picture_joins_the_records_across_the_gaps() {
    let env = env();
    let jeve = seed_jeve(&env);
    seed_store_skipping(&env, |day| {
        (23..=45).contains(&day) || (71..=75).contains(&day)
    });
    let mut harness = pictures_start(&env, Some(jeve), login_characters(), vec2(1280.0, 720.0));
    open_page(&mut harness, "Net worth chart");

    let plot = harness
        .query_all_by_label("Net worth chart")
        .next()
        .expect("the chart")
        .rect();
    let first = day_at(1);
    let last = day_at(LAST_DAY);
    let at = day_at(35);
    let fraction = fraction(at - first, last - first);
    let x = plot.min.x + plot.width() * fraction;
    let tip = hover_at(&mut harness, pos2(x, plot.center().y));
    for text in [
        "No record",
        "19 Oct to 10 Nov",
        "18 Oct",
        "7,279,248,567.02",
        "11 Nov",
        "7,920,532,643.62",
        "The dashed line is not a value",
    ] {
        assert!(has_line(&tip, text), "missing {text:?} in {tip:?}");
    }
    assert!(!has_line(&tip, "Total"), "{tip:?}");
    picture(&mut harness, "networth-gaps");
}

#[test]
fn networth_characters_picture_counts_only_tamo() {
    let (env, jeve) = pictures_env(false);
    let mut harness = pictures_start(&env, Some(jeve), login_characters(), vec2(1280.0, 720.0));
    open_page(&mut harness, "Net worth chart");

    harness.get_by_label("Characters All").click();
    harness.run_steps(2);
    harness
        .get_by_role_and_label(Role::CheckBox, "Kessa Dorn")
        .click();
    harness.run_steps(3);
    harness
        .get_by_role_and_label(Role::CheckBox, "Orin Vask")
        .click();
    until(&mut harness, "Tamo alone", |h| {
        shown(h, "Characters 1/3") && shown(h, "1.71B")
    });
    harness.run_steps(2);

    for text in [
        "Characters 1/3",
        "1.71B",
        "1 day",
        "−3M (−0.2%)",
        "Price moves",
        "−4.6M",
        "Other",
        "+1.6M",
        "90 days",
        "+504.7M (+41.9%)",
        "Range 90 days",
        "Prices Forge sell 5%",
        "Show All parts",
        "Kessa Dorn",
        "Tamo Rhul",
        "Orin Vask",
    ] {
        assert!(shown(&harness, text), "{text:?} is shown");
    }
    assert_row(
        &harness,
        "Tamo Rhul",
        &["1.22B", "428.2M", "56.2M", "–", "1.71B"],
    );
    assert_row(
        &harness,
        "Total",
        &["1.22B", "428.2M", "56.2M", "–", "1.71B"],
    );
    assert_row(
        &harness,
        "Assets",
        &["1,224,300,000.00", "71.7%", "Forge sell 5%"],
    );
    assert_row(&harness, "Wallet", &["428,200,000.00", "25.1%", "–"]);
    assert_row(
        &harness,
        "Sell orders",
        &["56,200,000.00", "3.3%", "Own price"],
    );
    assert!(!shown(&harness, "595.3M"), "the PLEX vault is left out");
    let drawn = drawn_texts(&harness);
    for value in ["6.01B", "618.6M", "8.34B"] {
        assert!(
            drawn.iter().any(|text| text == value),
            "the list draws {value}: {drawn:?}"
        );
    }
    crate::ui::snapshot(&mut harness, "networth-characters");

    // The list lies over the chart: pointing at a name must not open the chart's own box.
    let name = harness
        .get_by_role_and_label(Role::CheckBox, "Tamo Rhul")
        .rect()
        .center();
    harness.hover_at(name);
    harness.run_steps(4);
    let drawn = drawn_texts(&harness);
    assert!(
        !drawn.iter().any(|text| text.contains(", recorded ")),
        "the chart's box covers the list: {drawn:?}"
    );
}

#[test]
fn networth_jeve_picture_shows_contracts_collateral_and_implants() {
    let (env, jeve) = pictures_env(true);
    let mut harness = pictures_start(&env, Some(jeve), login_characters(), vec2(1280.0, 720.0));
    open_page(&mut harness, "Net worth chart");

    for text in [
        "Net worth",
        "Updated 4 min ago",
        "252M",
        "1 day",
        "+200,000 (+0.1%)",
        "Price moves",
        "0",
        "Other",
        "+200,000",
        "90 days",
        "+18M (+7.7%)",
        "Range 90 days",
        "Show All parts",
        "Characters All",
        "Contracts",
        "Collateral",
        "Implants",
        "jEve",
    ] {
        assert!(shown(&harness, text), "{text:?} is shown");
    }
    assert_row(&harness, "Kessa Dorn", &["–", "–", "–", "252M", "252M"]);
    assert_row(&harness, "Total", &["–", "–", "–", "252M", "252M"]);
    assert_row(&harness, "Contracts", &["124,500,000.00", "49.4%", "jEve"]);
    assert_row(&harness, "Collateral", &["46,700,000.00", "18.5%", "jEve"]);
    assert_row(&harness, "Implants", &["80,800,000.00", "32.1%", "jEve"]);
    crate::ui::snapshot(&mut harness, "networth-jeve");
}

#[test]
fn networth_jeve_minus_picture_marks_contracts_below_zero() {
    let env = env();
    let jeve = seed_jeve(&env);
    seed_minus_store(&env);
    let mut harness = pictures_start(&env, Some(jeve), login_characters(), vec2(1280.0, 720.0));
    open_page(&mut harness, "Net worth chart");

    let plot = harness
        .query_all_by_label("Net worth chart")
        .next()
        .expect("the chart")
        .rect();
    let first = day_at(1);
    let last = day_at(LAST_DAY);
    let at = day_at(STRETCHED_DAY);
    let fraction = fraction(at - first, last - first);
    let x = plot.min.x + plot.width() * fraction;
    let tip = hover_at(&mut harness, pos2(x, plot.center().y));
    let mut lines: Vec<&str> = tip.iter().map(String::as_str).collect();
    lines.sort_unstable();
    let mut expected = [
        "23 Nov",
        "Net worth",
        "Assets",
        "4,974,846,234.70",
        "Wallet",
        "1,927,413,678.38",
        "Sell orders",
        "875,577,528.47",
        "Jobs",
        "59,783,071.55",
        "Buy escrow",
        "14,467,552.85",
        "Contracts",
        "−150,000,000.00",
        "Total",
        "7,702,088,065.95",
        "jEve, recorded 19:40",
    ];
    expected.sort_unstable();
    assert_eq!(lines, expected);
    picture(&mut harness, "networth-jeve-minus");
}

#[test]
fn networth_small_picture_scrolls_at_840_by_509() {
    let (env, jeve) = pictures_env(false);
    let mut harness = pictures_start(&env, Some(jeve), login_characters(), vec2(840.0, 509.0));
    open_page(&mut harness, "Net worth chart");

    assert!(shown(&harness, "Net worth"));
    assert!(shown(&harness, "8.94B"));
    assert!(shown(&harness, "Range 90 days"));
    crate::ui::snapshot(&mut harness, "networth-small-top");
    let before = harness
        .query_all_by_label("Parts")
        .next()
        .expect("the parts card")
        .rect()
        .min
        .y;
    harness.hover_at(pos2(420.0, 150.0));
    harness.event(Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: vec2(0.0, -1_000.0),
        phase: TouchPhase::Move,
        modifiers: Modifiers::NONE,
    });
    harness.run_steps(20);
    let after = harness
        .query_all_by_label("Parts")
        .next()
        .expect("the parts card")
        .rect()
        .min
        .y;
    assert!(
        after < before,
        "the page scrolls up from {before} to {after}"
    );
    assert_row(
        &harness,
        "Kessa Dorn",
        &["3.6B", "1.41B", "922.4M", "77.8M", "6.01B"],
    );
    // Every row is there: no table hides one under its Total or its edge.
    assert_row(&harness, "Orin Vask", &["554.5M", "64.1M", "618.6M"]);
    assert_row(&harness, "PLEX vault", &["595.3M"]);
    assert_row(&harness, "Buy escrow", &["16,553,998.18", "0.2%", "Escrow"]);
    crate::ui::snapshot(&mut harness, "networth-small");
}

#[test]
fn networth_empty_picture_offers_a_first_character() {
    let env = env();
    {
        let mut store = Store::open(&env.data.join("user.sqlite"), NW_NOW)
            .expect("the store opens")
            .store;
        save_settings(&mut store);
    }
    let mut harness = pictures_start(&env, None, Vec::new(), vec2(1280.0, 720.0));
    open_page(&mut harness, "No characters yet.");

    assert!(shown(&harness, "Net worth"));
    assert!(shown(&harness, "No characters yet."));
    assert!(shown(&harness, "Add character"));
    assert!(shown(&harness, "Import jEve history"));
    assert!(!shown(&harness, "Net worth chart"));
    crate::ui::snapshot(&mut harness, "networth-empty");
}

/// The right update of 23 November, at 14:05.
const EARLIER: i64 = NW_FIRST + 58 * NW_DAY - 20_100;

/// 23 November as a bad read leaves it: a right update at 14:05, then one at 19:40 with every
/// asset counted ten times.
fn seed_spike(env: &Env) {
    let mut store = Store::open(&env.data.join("user.sqlite"), NW_NOW)
        .expect("the store opens")
        .store;
    let day = STRETCHED_DAY;
    for (at, times) in [(EARLIER, 1), (day_at(day), 10)] {
        for (id, pilot) in [(KESSA, "Kessa"), (TAMO, "Tamo"), (ORIN, "Orin")] {
            let assets = units(pilot, day)
                .into_iter()
                .map(|(type_id, count)| (type_id, count * times))
                .collect();
            let (wallet, sells, escrow, jobs) = match pilot {
                "Kessa" => (
                    wallet_kessa(day),
                    sell_kessa(day),
                    escrow_kessa(day),
                    BTreeMap::from([(PAU, JOB_UNITS)]),
                ),
                "Tamo" => (wallet_tamo(day), sell_tamo(day), Money::ZERO, empty_units()),
                _ => (wallet_orin(day), Money::ZERO, Money::ZERO, empty_units()),
            };
            store
                .add_record(&Record {
                    character: CharacterKey::Id(id),
                    at,
                    snapshot: seen(wallet, assets, sells, escrow, jobs),
                })
                .expect("the update is written");
        }
    }
    store
        .save_point_prices(&PointPrices {
            at: EARLIER,
            ..point_copy(day)
        })
        .expect("the earlier prices are saved");
}

/// Where 23 November stands on the chart.
fn spike_at(harness: &Harness<'_, App>) -> egui::Pos2 {
    let plot = harness
        .query_all_by_label("Net worth chart")
        .next()
        .expect("the chart")
        .rect();
    let first = day_at(1);
    let fraction = fraction(day_at(STRETCHED_DAY) - first, day_at(LAST_DAY) - first);
    pos2(plot.min.x + plot.width() * fraction, plot.min.y + 24.0)
}

#[test]
fn networth_a_bad_point_is_removed_by_right_click_and_brought_back() {
    let (env, jeve) = pictures_env(false);
    seed_spike(&env);
    let mut harness = pictures_start(&env, Some(jeve), login_characters(), vec2(1280.0, 720.0));
    open_page(&mut harness, "Net worth chart");
    assert!(!shown(&harness, "Removed points"), "nothing is removed yet");
    let at = spike_at(&harness);

    crate::build_ui::press(&mut harness, at, egui::PointerButton::Secondary);
    harness.run_steps(4);

    for text in ["23 Nov 19:40", "51.51B", "Remove point"] {
        assert!(shown(&harness, text), "the menu shows {text:?}");
    }
    let drawn = drawn_texts(&harness);
    assert!(
        !drawn.iter().any(|text| text.contains(", recorded ")),
        "the hover box makes way for the menu: {drawn:?}"
    );
    picture(&mut harness, "networth-remove");

    crate::ui::click(&mut harness, "Remove point");
    until(&mut harness, "the point is gone", |h| {
        shown(h, "Removed points 1")
    });
    harness.run_steps(3);

    // Today's numbers stay; the day falls back to its update of 14:05.
    assert_main_numbers(&harness);
    crate::ui::snapshot(&mut harness, "networth-removed");
    let tip = hover_at(&mut harness, at);
    for text in ["8,247,674,681.92", "Forge sell 5%, recorded 14:05"] {
        assert!(has_line(&tip, text), "missing {text:?} in {tip:?}");
    }

    harness.get_by_label("Removed points 1").click();
    harness.run_steps(3);
    for text in ["23 Nov 19:40", "51.51B", "Bring back"] {
        assert!(shown(&harness, text), "the list shows {text:?}");
    }
    crate::ui::click(&mut harness, "Bring back");
    until(&mut harness, "the point is back", |h| {
        !shown(h, "Removed points 1")
    });
    // The pointer may rest on another day's box, whose equal lines would not count as new.
    harness.remove_cursor();
    harness.run_steps(3);
    let tip = hover_at(&mut harness, at);
    for text in ["51,505,636,841.92", "Forge sell 5%, recorded 19:40"] {
        assert!(has_line(&tip, text), "missing {text:?} in {tip:?}");
    }
}

/// Three removed points: the spike, a day in October, and one from jEve before the app's own.
fn seed_removed(env: &Env) {
    seed_spike(env);
    let mut store = Store::open(&env.data.join("user.sqlite"), NW_NOW)
        .expect("the store opens")
        .store;
    let from_jeve = Record {
        character: CharacterKey::Id(KESSA),
        at: NW_FIRST - 24 * NW_DAY,
        snapshot: Snapshot::Imported(BTreeMap::from([(Part::Assets, isk("15,420,000,000.00"))])),
    };
    let report = store
        .import_records(std::slice::from_ref(&from_jeve))
        .expect("the jEve point is written");
    assert_eq!(report.added, 1);
    for at in [from_jeve.at, day_at(18), day_at(STRETCHED_DAY)] {
        assert!(store.hide_point(at, NW_NOW).expect("the point is hidden"));
    }
}

#[test]
fn networth_removed_list_picture_names_each_point_newest_first() {
    let (env, jeve) = pictures_env(false);
    seed_removed(&env);
    let mut harness = pictures_start(&env, Some(jeve), login_characters(), vec2(1280.0, 720.0));
    open_page(&mut harness, "Net worth chart");
    assert_main_numbers(&harness);

    harness.get_by_label("Removed points 3").click();
    harness.run_steps(3);

    let tops =
        ["23 Nov 19:40", "14 Oct 19:40", "2 Sep 19:40"].map(|when| crate::ui::top(&harness, when));
    assert!(tops[0] < tops[1] && tops[1] < tops[2], "{tops:?}");
    assert_row(&harness, "23 Nov 19:40", &["51.51B", "Bring back"]);
    assert_row(&harness, "2 Sep 19:40", &["jEve", "15.42B", "Bring back"]);
    crate::ui::snapshot(&mut harness, "networth-removed-list");
}

#[test]
fn networth_removed_chip_has_its_own_row_in_a_narrow_window() {
    let (env, jeve) = pictures_env(false);
    seed_removed(&env);
    let mut harness = pictures_start(&env, Some(jeve), login_characters(), vec2(840.0, 509.0));
    open_page(&mut harness, "Net worth chart");

    let import = harness.get_by_label("Import jEve history").rect();
    let range = harness.get_by_label("Range 90 days").rect();
    let chip = harness.get_by_label("Removed points 3").rect();
    assert!(import.right() <= 840.0, "{import:?}");
    assert!(
        chip.top() >= import.bottom(),
        "{chip:?} is under {import:?}"
    );
    assert!(
        (chip.left() - range.left()).abs() < 0.5,
        "{chip:?} {range:?}"
    );
    crate::ui::snapshot(&mut harness, "networth-removed-small");
}
