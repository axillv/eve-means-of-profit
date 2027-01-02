use super::*;

use super::loading::*;
use egui::Key;

/// The chart's 30-day scenario: Main records one a day at `NOW - k x 86,400` for k 0 to 29,
/// its wallet rising by 50,000.00 a day from 1,000,000.00 with 160 PAU; PAU's Forge history is
/// 60,000.00 on each of those days. No price copy is kept.
fn add_thirty_days(store: &mut Store) {
    let market = forge_id(store);
    let newest = NOW.div_euclid(86_400);
    for k in 0..30_i64 {
        let wallet = isk("1,000,000.00")
            .checked_add(
                isk("50,000.00")
                    .checked_mul_qty(u64::try_from(29 - k).expect("a small day count"))
                    .expect("a wallet step"),
            )
            .expect("a wallet");
        store
            .add_record(&load_record(
                MAIN,
                NOW - k * 86_400,
                Snapshot::Seen(Holdings {
                    wallet: Some(wallet),
                    assets: Some(BTreeMap::from([(LOAD_PAU, 160)])),
                    sell_orders: None,
                    buy_escrow: None,
                    jobs_output: Some(BTreeMap::new()),
                    contracts: Some(ContractHoldings::default()),
                }),
            ))
            .expect("a day's record is written");
    }
    for day in (newest - 29)..=newest {
        store
            .record(
                market,
                day,
                &[(LOAD_PAU, Side::Sell, load_row("60,000.00"))],
            )
            .expect("a day's history is written");
    }
}

/// Waits for the chart to be drawn.
fn wait_chart(harness: &mut Harness<'static, App>) {
    settle(harness, "the chart", |h| {
        h.query_all_by_label("Net worth chart").next().is_some()
    });
}

/// The tooltip of the chart's right edge less one point, mid height.
fn hover_chart(harness: &mut Harness<'static, App>) -> Vec<String> {
    wait_chart(harness);
    harness.remove_cursor();
    harness.run();
    for _ in 0..4 {
        let plot = harness
            .query_all_by_label("Net worth chart")
            .next()
            .expect("the chart")
            .rect();
        let tip = hover_at(harness, pos2(plot.max.x - 1.0, plot.center().y));
        let stayed = harness
            .query_all_by_label("Net worth chart")
            .next()
            .expect("the chart")
            .rect()
            == plot;
        if !tip.is_empty() && stayed {
            return tip;
        }
        harness.remove_cursor();
        harness.run();
    }
    panic!("the chart tooltip did not show");
}

/// The tooltip of the chart's dot of day `k` of the thirty-day scenario, counting from the
/// latest day as 0. The plot's width holds the 29 steps between the first and last points.
fn hover_day(harness: &mut Harness<'static, App>, k: i64) -> Vec<String> {
    wait_chart(harness);
    harness.remove_cursor();
    harness.run();
    let plot = harness
        .query_all_by_label("Net worth chart")
        .next()
        .expect("the chart")
        .rect();
    let days = u16::try_from(29 - k).expect("a day of the thirty-day scenario");
    let x = plot.min.x + plot.width() * f32::from(days) / 29.0;
    hover_at(harness, pos2(x, plot.center().y))
}

/// Whether the tooltip `labels` contains the exact text or one of its lines.
fn has_line(labels: &[String], text: &str) -> bool {
    labels
        .iter()
        .any(|entry| entry == text || entry.lines().any(|line| line == text))
}

fn has_older(labels: &[String]) -> bool {
    labels
        .iter()
        .any(|entry| entry.lines().any(|line| line.starts_with("Older data:")))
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

/// Adds Main's wallet-only records, each `days_ago` days before `NOW`.
fn add_wallets(store: &mut Store, records: &[(i64, &str)]) {
    for &(days_ago, wallet) in records {
        store
            .add_record(&load_record(
                MAIN,
                NOW - days_ago * 86_400,
                load_seen(Some(wallet), &[], None, None, &[]),
            ))
            .expect("a wallet record is written");
    }
}

/// Adds Main's imported jEve records, each `days_ago` days before `NOW`.
fn add_imported(store: &mut Store, records: &[(i64, &[(Part, &str)])]) {
    let records: Vec<Record> = records
        .iter()
        .map(|&(days_ago, parts)| {
            load_record(
                MAIN,
                NOW - days_ago * 86_400,
                Snapshot::Imported(
                    parts
                        .iter()
                        .map(|&(part, amount)| (part, isk(amount)))
                        .collect(),
                ),
            )
        })
        .collect();
    let report = store
        .import_records(&records)
        .expect("the imported records are written");
    assert_eq!(report.added, records.len());
}

/// The chart's plot rect, with the pointer removed and the chart drawn.
fn clear_hover(harness: &mut Harness<'static, App>) -> egui::Rect {
    wait_chart(harness);
    harness.remove_cursor();
    harness.run();
    harness
        .query_all_by_label("Net worth chart")
        .next()
        .expect("the chart")
        .rect()
}

/// The x of the day `days_ago` days before `NOW`, on a plot from `oldest` to `newest` days ago.
fn day_x(plot: egui::Rect, oldest: i64, newest: i64, days_ago: i64) -> f32 {
    plot.min.x + plot.width() * fraction(oldest - days_ago, oldest - newest)
}

/// Whether the harness draws a circle of `radius`.
fn draws_circle(harness: &Harness<'static, App>, radius: f32) -> bool {
    fn collect(shape: &egui::Shape, radius: f32, out: &mut bool) {
        match shape {
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect(shape, radius, out);
                }
            }
            egui::Shape::Circle(circle) => {
                if (circle.radius - radius).abs() < 0.01 {
                    *out = true;
                }
            }
            egui::Shape::Noop
            | egui::Shape::Ellipse(_)
            | egui::Shape::LineSegment { .. }
            | egui::Shape::Path(_)
            | egui::Shape::Rect(_)
            | egui::Shape::Mesh(_)
            | egui::Shape::QuadraticBezier(_)
            | egui::Shape::CubicBezier(_)
            | egui::Shape::Text(_)
            | egui::Shape::Callback(_) => {}
        }
    }
    let mut found = false;
    for clipped in &harness.output().shapes {
        collect(&clipped.shape, radius, &mut found);
    }
    found
}

#[test]
fn the_thirty_day_chart_draws_its_stack_and_names_the_day_on_hover() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    add_thirty_days(&mut harness.state_mut().shared_mut().store);

    open_net_worth(&mut harness);
    let tip = hover_chart(&mut harness);
    for text in [
        "9 Sep",
        "Net worth",
        "Wallet",
        "2,450,000.00",
        "Assets",
        "9,600,000.00",
        "Total",
        "12,050,000.00",
        "Sell orders",
        "–",
        "Buy escrow",
        "Forge sell 5%, recorded 01:46",
    ] {
        assert!(has_line(&tip, text), "missing {text:?} in {tip:?}");
    }
    assert!(!has_line(&tip, "PLEX vault"), "{tip:?}");
    assert!(!has_line(&tip, "Jobs"), "{tip:?}");
    assert!(has_line(&tip, "2,450,000.00"), "{tip:?}");
    assert!(!has_older(&tip), "{tip:?}");
}

#[test]
fn a_carried_character_marks_the_day_with_older_data() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start_with_characters(
        &dir,
        Box::new(EmptyForge),
        vec![character(MAIN, "Main"), character(ALT, "Alt")],
    );
    {
        let store = &mut harness.state_mut().shared_mut().store;
        add_thirty_days(store);
        store
            .add_record(&load_record(
                ALT,
                NOW - 691_200,
                load_seen(Some("500,000.00"), &[], None, None, &[]),
            ))
            .expect("the alt record is written");
    }

    open_net_worth(&mut harness);
    let tip = hover_day(&mut harness, 0);
    assert!(has_line(&tip, "2,950,000.00"), "{tip:?}");
    assert!(has_line(&tip, "12,550,000.00"), "{tip:?}");
    assert!(has_older(&tip), "{tip:?}");
    assert!(has_line(&tip, "Older data: Alt"), "{tip:?}");
    assert!(!shown(&harness, "Alt: last data"));
    assert!(!labelled_with_prefix(&harness, "Leave out"));
}

/// The thirty-day chart with Alt's one record eight days before `NOW`: its data is stale.
fn start_with_carried_alt(dir: &TempDir) -> Window {
    let mut harness = start_with_characters(
        dir,
        Box::new(EmptyForge),
        vec![character(MAIN, "Main"), character(ALT, "Alt")],
    );
    {
        let store = &mut harness.state_mut().shared_mut().store;
        add_thirty_days(store);
        store
            .add_record(&load_record(
                ALT,
                NOW - 691_200,
                load_seen(Some("500,000.00"), &[], None, None, &[]),
            ))
            .expect("the alt record is written");
    }
    harness
}

#[test]
fn a_carried_character_can_be_left_out_with_a_tick() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start_with_carried_alt(&dir);
    open_net_worth(&mut harness);
    wait_chart(&mut harness);

    click(&mut harness, "Characters All");
    click_checkbox(&mut harness, "Alt");
    harness.key_press(Key::Escape);
    harness.run_steps(4);
    assert!(shown(&harness, "Characters 1/2"));
    let tip = hover_day(&mut harness, 0);
    assert!(has_line(&tip, "12,050,000.00"), "{tip:?}");
    assert!(has_line(&tip, "2,450,000.00"), "{tip:?}");
    assert!(!has_older(&tip), "{tip:?}");
    assert!(!has_line(&tip, "12,550,000.00"), "{tip:?}");

    click(&mut harness, "Characters 1/2");
    click_checkbox(&mut harness, "Alt");
    harness.key_press(Key::Escape);
    harness.run_steps(4);
    assert!(shown(&harness, "Characters All"));
    let tip = hover_day(&mut harness, 0);
    assert!(has_line(&tip, "12,550,000.00"), "{tip:?}");
}

#[test]
fn a_left_out_character_stays_ticked_when_the_page_is_left_and_come_back_to() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start_with_carried_alt(&dir);
    open_net_worth(&mut harness);
    wait_chart(&mut harness);
    click(&mut harness, "Characters All");
    click_checkbox(&mut harness, "Alt");
    harness.key_press(Key::Escape);
    harness.run_steps(4);

    harness.get_by_label("Orders").click();
    harness.run();
    open_net_worth(&mut harness);
    settle(&mut harness, "the character filter", |h| {
        shown(h, "Characters 1/2")
    });
    let tip = hover_day(&mut harness, 0);
    assert!(has_line(&tip, "12,050,000.00"), "{tip:?}");
}

#[test]
fn only_main_records_show_no_older_data_and_the_chart_as_before() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    add_thirty_days(&mut harness.state_mut().shared_mut().store);
    open_net_worth(&mut harness);

    wait_chart(&mut harness);
    assert!(!labelled_with_prefix(&harness, "Leave out"));
    let tip = hover_day(&mut harness, 0);
    assert!(has_line(&tip, "12,050,000.00"), "{tip:?}");
    assert!(!has_older(&tip), "{tip:?}");
}

#[test]
fn without_the_wallet_tick_the_hover_names_the_rest_alone() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    add_thirty_days(&mut harness.state_mut().shared_mut().store);
    open_net_worth(&mut harness);
    wait_chart(&mut harness);

    click(&mut harness, "Show All parts");
    click_checkbox(&mut harness, "Wallet");
    harness.key_press(Key::Escape);
    harness.run_steps(4);
    let tip = hover_day(&mut harness, 0);
    assert!(has_line(&tip, "9,600,000.00"), "{tip:?}");
    assert!(!has_line(&tip, "Wallet"), "{tip:?}");
    assert!(!has_line(&tip, "2,450,000.00"), "{tip:?}");
    assert!(has_line(&tip, "Assets"), "{tip:?}");
    assert!(has_line(&tip, "Total"), "{tip:?}");
}

#[test]
fn a_lone_point_draws_a_chart_and_an_empty_store_draws_none() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    {
        let store = &mut harness.state_mut().shared_mut().store;
        store
            .add_record(&load_record(
                MAIN,
                NOW,
                Snapshot::Seen(Holdings {
                    wallet: Some(isk("2,450,000.00")),
                    assets: Some(BTreeMap::from([(LOAD_PAU, 160)])),
                    sell_orders: None,
                    buy_escrow: None,
                    jobs_output: Some(BTreeMap::new()),
                    contracts: Some(ContractHoldings::default()),
                }),
            ))
            .expect("the only record is written");
        let market = forge_id(store);
        store
            .record(
                market,
                NOW.div_euclid(86_400),
                &[(LOAD_PAU, Side::Sell, load_row("60,000.00"))],
            )
            .expect("the day's history is written");
    }

    open_net_worth(&mut harness);
    let tip = hover_chart(&mut harness);
    assert!(has_line(&tip, "Total"), "{tip:?}");
    assert!(has_line(&tip, "12,050,000.00"), "{tip:?}");

    let empty = TempDir::new().expect("a temp folder");
    let mut empty_harness = start(&empty);
    open_net_worth(&mut empty_harness);
    settle(&mut empty_harness, "the empty history card", |h| {
        shown(h, "No net worth history yet.")
    });
    assert!(!shown(&empty_harness, "Net worth chart"));
}

#[test]
fn a_gap_hover_shows_no_record_the_missing_days_and_both_totals() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    add_wallets(
        &mut harness.state_mut().shared_mut().store,
        &[(20, "7,150,000,000.10"), (4, "8,050,000,000.20")],
    );
    open_net_worth(&mut harness);
    let plot = clear_hover(&mut harness);
    let tip = hover_at(&mut harness, pos2(plot.center().x, plot.center().y));
    for text in [
        "No record",
        "21 Aug to 4 Sep",
        "20 Aug",
        "7,150,000,000.10",
        "5 Sep",
        "8,050,000,000.20",
        "The dashed line is not a value",
    ] {
        assert!(has_line(&tip, text), "missing {text:?} in {tip:?}");
    }
    assert!(!has_line(&tip, "Total"), "{tip:?}");
    assert!(!has_line(&tip, "Net worth"), "{tip:?}");
}

#[test]
fn hover_right_at_each_record_of_a_gap_shows_its_total() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    add_wallets(
        &mut harness.state_mut().shared_mut().store,
        &[(20, "7,150,000,000.10"), (4, "8,050,000,000.20")],
    );
    open_net_worth(&mut harness);

    let plot = clear_hover(&mut harness);
    let before = hover_at(&mut harness, pos2(plot.min.x + 1.0, plot.center().y));
    assert!(has_line(&before, "Total"), "{before:?}");
    assert!(has_line(&before, "7,150,000,000.10"), "{before:?}");
    assert!(!has_line(&before, "No record"), "{before:?}");

    let plot = clear_hover(&mut harness);
    let after = hover_at(&mut harness, pos2(plot.max.x - 1.0, plot.center().y));
    assert!(has_line(&after, "Total"), "{after:?}");
    assert!(has_line(&after, "8,050,000,000.20"), "{after:?}");
    assert!(!has_line(&after, "No record"), "{after:?}");
}

#[test]
fn right_click_in_a_gap_offers_no_remove_point_but_right_click_on_a_record_does() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    add_wallets(
        &mut harness.state_mut().shared_mut().store,
        &[(20, "7,150,000,000.10"), (4, "8,050,000,000.20")],
    );
    open_net_worth(&mut harness);
    let plot = clear_hover(&mut harness);

    crate::build_ui::press(
        &mut harness,
        pos2(plot.center().x, plot.center().y),
        egui::PointerButton::Secondary,
    );
    harness.run_steps(3);
    assert!(!shown(&harness, "Remove point"));

    crate::build_ui::press(
        &mut harness,
        pos2(plot.min.x + 1.0, plot.center().y),
        egui::PointerButton::Secondary,
    );
    harness.run_steps(3);
    assert!(shown(&harness, "Remove point"));

    // A right click inside the gap closes the menu that was open.
    crate::build_ui::press(
        &mut harness,
        pos2(plot.max.x - 40.0, plot.center().y),
        egui::PointerButton::Secondary,
    );
    harness.run_steps(3);
    assert!(!shown(&harness, "Remove point"));

    crate::build_ui::press(
        &mut harness,
        pos2(plot.max.x - 1.0, plot.center().y),
        egui::PointerButton::Secondary,
    );
    harness.run_steps(3);
    assert!(shown(&harness, "Remove point"));
}

#[test]
fn two_gaps_either_side_of_a_lone_record_show_their_own_records_and_the_dot() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    add_wallets(
        &mut harness.state_mut().shared_mut().store,
        &[
            (29, "7,000,000,000.00"),
            (17, "7,500,000,000.00"),
            (5, "8,000,000,000.00"),
        ],
    );
    open_net_worth(&mut harness);
    let plot = clear_hover(&mut harness);

    let first = hover_at(&mut harness, pos2(day_x(plot, 29, 5, 23), plot.center().y));
    for text in [
        "No record",
        "12 Aug to 22 Aug",
        "11 Aug",
        "7,000,000,000.00",
        "23 Aug",
        "7,500,000,000.00",
    ] {
        assert!(has_line(&first, text), "missing {text:?} in {first:?}");
    }

    let plot = clear_hover(&mut harness);
    let second = hover_at(&mut harness, pos2(day_x(plot, 29, 5, 11), plot.center().y));
    for text in [
        "No record",
        "24 Aug to 3 Sep",
        "23 Aug",
        "7,500,000,000.00",
        "4 Sep",
        "8,000,000,000.00",
    ] {
        assert!(has_line(&second, text), "missing {text:?} in {second:?}");
    }

    let plot = clear_hover(&mut harness);
    let middle = hover_at(&mut harness, pos2(day_x(plot, 29, 5, 17), plot.center().y));
    assert!(has_line(&middle, "Total"), "{middle:?}");
    assert!(has_line(&middle, "23 Aug"), "{middle:?}");
    assert!(has_line(&middle, "7,500,000,000.00"), "{middle:?}");
    assert!(!has_line(&middle, "No record"), "{middle:?}");
    assert!(draws_circle(&harness, 3.0), "the lone record has its dot");
}

#[test]
fn a_gap_hover_keeps_an_absent_part_and_writes_a_negative_total_with_a_minus() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    add_imported(
        &mut harness.state_mut().shared_mut().store,
        &[
            (
                20,
                &[
                    (Part::Assets, "100,000,000.00"),
                    (Part::Contracts, "-150,000,000.00"),
                ],
            ),
            (4, &[(Part::Assets, "250,000,000.00")]),
        ],
    );
    open_net_worth(&mut harness);
    let plot = clear_hover(&mut harness);
    let tip = hover_at(&mut harness, pos2(plot.center().x, plot.center().y));
    for text in [
        "No record",
        "21 Aug to 4 Sep",
        "20 Aug",
        "−50,000,000.00",
        "5 Sep",
        "250,000,000.00",
    ] {
        assert!(has_line(&tip, text), "missing {text:?} in {tip:?}");
    }
    assert!(!has_line(&tip, "Total"), "{tip:?}");
}

#[test]
fn one_record_hover_is_normal_and_shows_no_gap() {
    let dir = TempDir::new().expect("a temp folder");
    let mut harness = start(&dir);
    add_wallets(
        &mut harness.state_mut().shared_mut().store,
        &[(0, "2,450,000.00")],
    );
    open_net_worth(&mut harness);
    let tip = hover_chart(&mut harness);
    assert!(has_line(&tip, "Total"), "{tip:?}");
    assert!(has_line(&tip, "2,450,000.00"), "{tip:?}");
    assert!(!has_line(&tip, "No record"), "{tip:?}");
}
