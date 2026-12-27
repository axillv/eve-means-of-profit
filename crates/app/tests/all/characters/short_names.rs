use super::*;

use eve_means_of_profit::characters::short_names;

/// A jEve profile holding only Main, with one asset at Jita 4-4, updated 700,000 s ago (3d).
fn fill_main_jeve(folder: &Path) {
    let connection = Connection::open(folder.join("#Default.db")).expect("database");
    connection
        .execute_batch(
            "CREATE TABLE owners (accountid TEXT, ownerid INTEGER, name TEXT, corp TEXT, show NUMERIC, \
             invalid NUMERIC, assetslastupdate INTEGER, assetsnextupdate INTEGER, scopes TEXT, \
             UNIQUE(accountid));
             CREATE TABLE assets (accountid TEXT, count INTEGER, flagid INTEGER, flagstring TEXT, \
             itemid INTEGER, typeid INTEGER, locationid INTEGER, singleton NUMERIC, rawquantity INTEGER, \
             UNIQUE(accountid, itemid));
             CREATE TABLE blueprints (accountid TEXT, itemid INTEGER, locationid INTEGER, typeid INTEGER, \
             flagid INTEGER, flagstring TEXT, quantity INTEGER, timeefficiency INTEGER, \
             materialefficiency INTEGER, runs NUMERIC, UNIQUE(accountid, itemid));
             INSERT INTO owners (accountid, ownerid, name, show, invalid, assetslastupdate, scopes) VALUES
              ('j1', 2112000001, 'Main', 1, 0, 700000000, 'esi-assets.read_assets.v1');
             INSERT INTO assets (accountid, itemid, typeid, locationid, flagid, flagstring, count, singleton, rawquantity) VALUES
              ('j1', 7001, 11481, 60003760, 4, 'Hangar', 60, 0, NULL);",
        )
        .expect("fixture builds");
    drop(connection);
}

/// Main's sell order of the Particle Accelerator Unit at Jita 4-4, open for 3 more days.
fn sell_order() -> Order {
    Order {
        order_id: 9_001,
        type_id: PAU,
        location_id: JITA_4_4,
        region_id: 10_000_002,
        is_buy: false,
        price: Money::from_ten_thousandths(615_000_000),
        volume_remain: 100,
        volume_total: 200,
        issued: 900_000,
        expires: NOW + 260_000,
        range: "station".to_owned(),
        escrow: None,
        min_volume: None,
        is_corporation: false,
    }
}

/// Main's active job, making one Particle Accelerator Unit at Home Fort.
fn active_job() -> Job {
    Job {
        job_id: 5_001,
        activity_id: 1,
        blueprint_type_id: RIFTER_BLUEPRINT,
        product_type_id: Some(PAU),
        runs: 1,
        status: JobStatus::Active,
        start: NOW - 86_400,
        end: NOW + 7_500,
        completed: None,
        facility_id: HOME_FORT,
        station_id: HOME_FORT,
        output_location_id: HOME_FORT,
        installer_id: i64::try_from(MAIN).expect("an id that fits"),
        cost: None,
        licensed_runs: None,
    }
}

/// Main's asset, order and job: a row for every table with a Character column. Nothing is
/// fetched for the other characters, so their rows stay empty.
fn tables(data: &mut CharacterData) -> Results {
    let found = data.character_id == MAIN;
    if found {
        let asset = Asset {
            item_id: 7,
            type_id: PAU,
            location_id: HOME_FORT,
            flag: Some("Hangar".to_owned()),
            quantity: 3,
            singleton: false,
        };
        data.assets = Some(held(owned(MAIN, vec![asset]), NOW, None));
        data.orders = Some(held(vec![sell_order()], NOW, None));
        data.jobs = Some(held(vec![active_job()], NOW, None));
    }
    Kind::ALL
        .into_iter()
        .map(|kind| {
            let answer = if found {
                Ok(Refreshed::Fetched)
            } else {
                Ok(Refreshed::NotYet { until: NOW + 90 })
            };
            (kind, answer)
        })
        .collect()
}

const JITA_4_4: i64 = 60_003_760;

/// The Particle Accelerator Unit: a type the game data names, holds in the fixture and builds.
const PAU: u32 = 11_688;
/// The blueprint the fixture's manufacturing job uses.
const RIFTER_BLUEPRINT: u32 = 691;

/// The short name the app's own store holds for Main.
fn main_short_name(harness: &mut Harness<'_, App>) -> Option<String> {
    harness
        .state_mut()
        .shared_mut()
        .store
        .setting("character.short.2112000001")
        .expect("the setting reads")
}

/// The saved short name of a character.
fn short_name_in(harness: &mut Harness<'_, App>, id: u64) -> Option<String> {
    harness
        .state_mut()
        .shared_mut()
        .store
        .setting(&format!("character.short.{id}"))
        .expect("the setting reads")
}

/// The Short name field of the row whose character cell shows `anchor`: the text input drawn
/// in the same table row.
fn short_field<'a>(harness: &'a Harness<'a, App>, anchor: &str) -> egui_kittest::Node<'a> {
    let y = row_y(harness, anchor);
    harness
        .query_all(by().role(Role::TextInput))
        .find(|node| (node.rect().center().y - y).abs() < 12.0)
        .unwrap_or_else(|| panic!("no Short name field on the {anchor} row"))
}

/// The plain Short name text of the row whose character cell shows `anchor`, when it shows
/// `text`. The Character cell may show the same word left of it, so the rightmost one is the
/// Short name cell.
fn short_text_node<'a>(
    harness: &'a Harness<'_, App>,
    anchor: &str,
    text: &'a str,
) -> Option<egui_kittest::Node<'a>> {
    let y = row_y(harness, anchor);
    harness
        .query_all_by_label(text)
        .filter(|node| {
            node.accesskit_node().role() == Role::Label && (node.rect().center().y - y).abs() < 5.0
        })
        .max_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
}

/// Clicks the Short name text of the row whose character cell shows `anchor`, turning it into a
/// field.
fn click_short(harness: &mut Harness<'_, App>, anchor: &str, shown: &str) {
    short_text_node(harness, anchor, shown)
        .unwrap_or_else(|| panic!("no Short name {shown:?} on the {anchor} row"))
        .hover();
    harness.run_steps(2);
    short_text_node(harness, anchor, shown)
        .unwrap_or_else(|| panic!("no Short name {shown:?} on the {anchor} row"))
        .click();
    harness.run_steps(3);
}

/// Types into the Short name field of the row whose character cell shows `anchor`, selecting
/// what the field holds first. The Short name text has already been clicked.
fn type_short(harness: &mut Harness<'_, App>, anchor: &str, text: &str) {
    short_field(harness, anchor).hover();
    harness.run_steps(2);
    short_field(harness, anchor).click();
    harness.run_steps(2);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
    short_field(harness, anchor).type_text(text);
    harness.run_steps(3);
}

/// Empties the Short name field of the row whose character cell shows `anchor`.
fn clear_short(harness: &mut Harness<'_, App>, anchor: &str) {
    short_field(harness, anchor).hover();
    harness.run_steps(2);
    short_field(harness, anchor).click();
    harness.run_steps(2);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
    harness.key_press(Key::Backspace);
    harness.run_steps(3);
}

#[test]
fn a_short_name_is_saved_trimmed_shown_on_hover_and_cleared() {
    let env = env();
    let eve = FakeEve::new(&env, all_not_yet);
    let mut harness = open(&env, &eve);
    clear_notices(&mut harness);
    let ctx = harness.ctx.clone();

    // A short name is trimmed, saved under the character's key and drawn in its place.
    {
        let cx = harness.state_mut().shared_mut();
        assert!(short_names::set(&ctx, cx, MAIN, "  Indy 2  "));
        assert_eq!(
            cx.store
                .setting("character.short.2112000001")
                .expect("the setting reads")
                .as_deref(),
            Some("Indy 2")
        );
        assert_eq!(short_names::current(&ctx, cx, MAIN, "Main"), "Indy 2");
    }
    until(&mut harness, "the short name on Main's row", |h| {
        shown(h, "Indy 2")
    });
    assert!(
        short_text_node(&harness, "Main", "Indy 2").is_some(),
        "the short name sits in its own column"
    );
    assert!(
        shown(&harness, "Main"),
        "the Character column keeps the full name"
    );
    let tip = hover(&mut harness, "Indy 2");
    assert!(!tip.contains(&"Main".to_owned()), "{tip:?}");

    // One over the long limit is refused: the saved name stands and the reason is said.
    let long = "1234567890123456789012345";
    assert_eq!(long.chars().count(), 25);
    {
        let cx = harness.state_mut().shared_mut();
        assert!(!short_names::set(&ctx, cx, MAIN, long));
        assert_eq!(
            cx.store
                .setting("character.short.2112000001")
                .expect("the setting reads")
                .as_deref(),
            Some("Indy 2")
        );
        assert_eq!(short_names::current(&ctx, cx, MAIN, "Main"), "Indy 2");
    }
    assert_eq!(
        notices(&mut harness),
        vec!["A short name can have at most 24 characters.".to_owned()]
    );
    clear_notices(&mut harness);

    // An empty one clears the key: the row draws the full name again, with nothing on hover.
    harness.remove_cursor();
    {
        let cx = harness.state_mut().shared_mut();
        assert!(short_names::set(&ctx, cx, MAIN, ""));
        assert_eq!(
            cx.store
                .setting("character.short.2112000001")
                .expect("the setting reads"),
            None
        );
        assert_eq!(short_names::current(&ctx, cx, MAIN, "Main"), "Main");
    }
    until(&mut harness, "the full name on Main's row", |h| {
        !shown(h, "Indy 2") && short_text_node(h, "Main", "Main").is_some()
    });
    hover_row(&mut harness, "Main");
    let tip = hover(&mut harness, "Main");
    assert!(!tip.contains(&"Main".to_owned()), "{tip:?}");
}

#[test]
fn typing_a_short_name_saves_it_and_clearing_the_field_removes_it() {
    let env = env();
    let eve = FakeEve::new(&env, all_not_yet);
    // The player clicks Main's Short name text, types the name and presses Enter.
    {
        let mut harness = open(&env, &eve);
        until(&mut harness, "the rows", |h| shown(h, "5m"));
        click_short(&mut harness, "Main", "Main");
        type_short(&mut harness, "Main", "Indy 2");
        harness.key_press(Key::Enter);
        until(&mut harness, "the row redrawn", |h| shown(h, "Indy 2"));
        assert_eq!(main_short_name(&mut harness).as_deref(), Some("Indy 2"));
        assert!(short_text_node(&harness, "Main", "Indy 2").is_some());
        assert!(
            shown(&harness, "Main"),
            "the Character column keeps the full name"
        );
    }

    // A new app reads the saved name back.
    let mut harness = open(&env, &eve);
    until(&mut harness, "the short name after a restart", |h| {
        shown(h, "Indy 2")
    });

    // Clearing the field and pressing Enter clears the key: the full name is drawn again.
    click_short(&mut harness, "Main", "Indy 2");
    clear_short(&mut harness, "Main");
    harness.key_press(Key::Enter);
    until(&mut harness, "the full name on the row", |h| {
        !shown(h, "Indy 2")
    });
    assert_eq!(main_short_name(&mut harness), None);
    assert!(short_text_node(&harness, "Main", "Main").is_some());
    harness.remove_cursor();
    hover_row(&mut harness, "Main");
    let tip = hover(&mut harness, "Main");
    assert!(!tip.contains(&"Main".to_owned()), "{tip:?}");
}

#[test]
fn escape_puts_the_short_name_back() {
    let env = env();
    let eve = FakeEve::new(&env, all_not_yet);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the rows", |h| shown(h, "5m"));
    click_short(&mut harness, "Main", "Main");
    type_short(&mut harness, "Main", "Indy 2");
    harness.key_press(Key::Escape);
    frames(&mut harness);
    assert_eq!(main_short_name(&mut harness), None);
    assert!(short_text_node(&harness, "Main", "Main").is_some());
    assert!(!shown(&harness, "Indy 2"));
    let y = row_y(&harness, "Main");
    assert!(
        harness
            .query_all(by().role(Role::TextInput))
            .all(|node| (node.rect().center().y - y).abs() >= 12.0),
        "the field closes"
    );
    // Opening it again starts from the saved name.
    click_short(&mut harness, "Main", "Main");
    assert_eq!(
        short_field(&harness, "Main").value().as_deref(),
        Some("Main")
    );
}

#[test]
fn every_table_draws_the_short_name_with_the_full_name_on_hover() {
    let env = env();
    let jeve = TempDir::new().expect("a temp folder");
    fill_main_jeve(jeve.path());
    let mut eve = FakeEve::new(&env, tables);
    eve.jeve = Some(jeve.path().to_path_buf());
    let mut harness = open(&env, &eve);
    let ctx = harness.ctx.clone();
    clear_notices(&mut harness);
    {
        let cx = harness.state_mut().shared_mut();
        assert!(short_names::set(&ctx, cx, MAIN, "Indy 2"));
    }

    // The Characters page: the short name has its own column, and both tables keep the full
    // names in their Character columns with nothing on hover.
    until(
        &mut harness,
        "the short name in the Short name column",
        |h| count(h, "Indy 2") == 1 && count(h, "Main") >= 2,
    );
    assert!(shown(&harness, "Main"));
    let short_tip = hover(&mut harness, "Indy 2");
    assert!(!short_tip.contains(&"Main".to_owned()), "{short_tip:?}");
    let full_tip = hover(&mut harness, "Main");
    assert!(!full_tip.contains(&"Main".to_owned()), "{full_tip:?}");

    rail(&mut harness, "Orders");
    until(&mut harness, "Main's order row", |h| shown(h, "Indy 2"));
    // The fee bill's numbers arrive after the rows; a hover would take them for its own text.
    crate::ui::wait_for_app(&mut harness);
    assert_eq!(hover(&mut harness, "Indy 2"), vec!["Main".to_owned()]);

    rail(&mut harness, "Industry jobs");
    until(&mut harness, "Main's job row", |h| shown(h, "Indy 2"));
    assert_eq!(hover(&mut harness, "Indy 2"), vec!["Main".to_owned()]);

    rail(&mut harness, "Assets");
    until(&mut harness, "Main's asset row", |h| shown(h, "Indy 2"));
    assert_eq!(hover(&mut harness, "Indy 2"), vec!["Main".to_owned()]);

    // The Item panel's two tables: who holds the item, and the job making it.
    rail(&mut harness, "Build");
    harness.state_mut().shared_mut().selection.item = Some(PAU);
    frames(&mut harness);
    until(&mut harness, "the Owned and Running jobs rows", |h| {
        count(h, "Indy 2") >= 2
    });
    assert_eq!(hover(&mut harness, "Indy 2"), vec!["Main".to_owned()]);

    // Without a saved key every table draws the full name again, with nothing on hover.
    harness.remove_cursor();
    {
        let cx = harness.state_mut().shared_mut();
        assert!(short_names::set(&ctx, cx, MAIN, ""));
    }
    frames(&mut harness);
    rail(&mut harness, "Orders");
    until(&mut harness, "the full name on the order row", |h| {
        shown(h, "Main")
    });
    assert!(hover(&mut harness, "Main").is_empty());
}

#[test]
fn leaving_the_short_name_field_saves_it() {
    let env = env();
    let eve = FakeEve::new(&env, all_not_yet);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the rows", |h| shown(h, "5m"));
    click_short(&mut harness, "Main", "Main");
    type_short(&mut harness, "Main", "Indy 2");
    harness.get_by_label("+ Account").click();
    until(&mut harness, "the saved short name", |h| shown(h, "Indy 2"));
    assert_eq!(main_short_name(&mut harness).as_deref(), Some("Indy 2"));
}

#[test]
fn clicking_another_short_name_saves_the_open_one_both_ways() {
    let long = "1234567890123456789012345";

    // Lower row open, then click the upper row's name: the lower name is saved and the upper
    // field opens.
    let lower_env = env();
    let eve = FakeEve::new(&lower_env, all_not_yet);
    let mut harness = open(&lower_env, &eve);
    until(&mut harness, "the rows", |h| shown(h, "Expired"));
    clear_notices(&mut harness);
    click_short(&mut harness, "Main", "Main");
    type_short(&mut harness, "Main", "Indy");
    click_short(&mut harness, "Alt", "Alt");
    frames(&mut harness);
    assert_eq!(short_name_in(&mut harness, MAIN).as_deref(), Some("Indy"));
    assert!(shown(&harness, "Indy"));
    assert_eq!(short_field(&harness, "Alt").value().as_deref(), Some("Alt"));

    // Upper row open, then click the lower row's name: the upper name is saved and the lower
    // field opens.
    let upper_env = env();
    let eve = FakeEve::new(&upper_env, all_not_yet);
    let mut harness = open(&upper_env, &eve);
    until(&mut harness, "the rows", |h| shown(h, "Expired"));
    clear_notices(&mut harness);
    click_short(&mut harness, "Alt", "Alt");
    type_short(&mut harness, "Alt", "Alt 2");
    click_short(&mut harness, "Main", "Main");
    frames(&mut harness);
    assert_eq!(short_name_in(&mut harness, ALT).as_deref(), Some("Alt 2"));
    assert!(shown(&harness, "Alt 2"));
    assert_eq!(
        short_field(&harness, "Main").value().as_deref(),
        Some("Main")
    );

    // A refused long name stays open on the row it was typed in, and the clicked name does not
    // open.
    let refuse_env = env();
    let eve = FakeEve::new(&refuse_env, all_not_yet);
    let mut harness = open(&refuse_env, &eve);
    until(&mut harness, "the rows", |h| shown(h, "Expired"));
    clear_notices(&mut harness);
    click_short(&mut harness, "Main", "Main");
    type_short(&mut harness, "Main", long);
    click_short(&mut harness, "Alt", "Alt");
    frames(&mut harness);
    assert_eq!(
        notices(&mut harness),
        vec!["A short name can have at most 24 characters.".to_owned()]
    );
    assert_eq!(short_field(&harness, "Main").value().as_deref(), Some(long));
    let alt_y = row_y(&harness, "Alt");
    assert!(
        harness
            .query_all(by().role(Role::TextInput))
            .all(|node| (node.rect().center().y - alt_y).abs() >= 12.0),
        "the clicked upper name does not open"
    );
    harness.key_press(Key::Escape);
    frames(&mut harness);
    assert!(short_text_node(&harness, "Main", "Main").is_some());
}

#[test]
fn a_refused_short_name_reports_once_and_escape_restores_the_saved_name() {
    let env = env();
    let eve = FakeEve::new(&env, all_not_yet);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the rows", |h| shown(h, "Expired"));
    clear_notices(&mut harness);
    click_short(&mut harness, "Main", "Main");
    let long = "1234567890123456789012345";
    assert_eq!(long.chars().count(), 25);
    type_short(&mut harness, "Main", long);
    harness.key_press(Key::Enter);
    for _ in 0..10 {
        harness.step();
    }
    assert_eq!(
        notices(&mut harness),
        vec!["A short name can have at most 24 characters.".to_owned()],
        "one attempt gives one notice"
    );
    assert_eq!(
        short_field(&harness, "Main").value().as_deref(),
        Some(long),
        "the field stays open with the typed text"
    );
    assert_eq!(short_name_in(&mut harness, MAIN), None);
    harness.key_press(Key::Escape);
    frames(&mut harness);
    assert!(short_text_node(&harness, "Main", "Main").is_some());
    assert!(!shown(&harness, long));
    assert_eq!(short_name_in(&mut harness, MAIN), None);
}

#[test]
fn leaving_the_page_saves_the_open_short_name() {
    let env = env();
    let eve = FakeEve::new(&env, all_not_yet);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the rows", |h| shown(h, "Expired"));
    clear_notices(&mut harness);
    click_short(&mut harness, "Main", "Main");
    type_short(&mut harness, "Main", "Indy");
    rail(&mut harness, "Orders");
    frames(&mut harness);
    assert_eq!(short_name_in(&mut harness, MAIN).as_deref(), Some("Indy"));
    rail(&mut harness, "Characters");
    until(&mut harness, "the saved short name", |h| shown(h, "Indy"));
}

#[test]
fn leaving_a_short_name_unchanged_saves_nothing() {
    let env = env();
    let eve = FakeEve::new(&env, all_not_yet);
    let mut harness = open(&env, &eve);
    assert_eq!(main_short_name(&mut harness), None);
    harness
        .get_all_by_label("Main")
        .nth(1)
        .expect("Main's short name")
        .click();
    frames(&mut harness);
    harness.key_press(Key::Enter);
    frames(&mut harness);
    assert_eq!(main_short_name(&mut harness), None);
}
