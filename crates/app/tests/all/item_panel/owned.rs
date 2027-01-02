use super::*;

#[test]
fn owned_rows_and_the_total_for_pau() {
    let env = env();
    with_main(&env);
    name_home_fort(&env);
    let jeve = jeve_profile();
    let eve = FakeEve {
        characters: vec![character(MAIN, "Main")],
        jeve: Some(jeve.path().to_path_buf()),
    };
    let (mut harness, _) = start(&env, eve, fresh_market(NOW - 240));
    loaded(&mut harness);
    select(&mut harness, PAU);

    assert!(shown(&harness, "Home Fort"));
    assert!(shown(&harness, "Alt (jEve)"));
    assert!(shown(&harness, JITA_NAME));
    assert!(!shown(&harness, "None owned."));
    // Rows in order: Main's 120 in Home Fort, Alt's 61 in Jita, Main's 40 in Jita, then the total.
    let home = centre_ys(&harness, "Home Fort");
    let alt = centre_ys(&harness, "Alt (jEve)");
    let jita = centre_ys(&harness, JITA_NAME);
    let total = centre_ys(&harness, "Total");
    assert!(
        on_row(&harness, "Home Fort", &["120", "120"]),
        "Main's row in Home Fort"
    );
    assert!(on_row(&harness, "Alt (jEve)", &["61", "60"]), "Alt's row");
    assert!(
        on_row(&harness, JITA_NAME, &["40", "40"]),
        "Main's row in Jita"
    );
    assert!(on_row(&harness, "Total", &["221", "220"]), "the footer");
    let first_alt = alt.iter().copied().fold(f32::MAX, f32::min);
    let last_jita = jita.iter().copied().fold(f32::MIN, f32::max);
    let first_total = total.iter().copied().fold(f32::MAX, f32::min);
    assert!(
        home.iter().any(|y| *y < first_alt),
        "Home Fort's row is first"
    );
    assert!(first_alt < last_jita, "Alt's row is above Main's Jita row");
    assert!(last_jita < first_total, "the footer is last");
}

/// The centre heights of the labels `text`, one per node with that label.
fn centre_ys(harness: &Harness<'_, App>, text: &str) -> Vec<f32> {
    harness
        .query_all_by_label(text)
        .map(|node| node.rect().center().y)
        .collect()
}

/// Whether each of `cells` is drawn on the same line as a label `anchor`.
fn on_row(harness: &Harness<'_, App>, anchor: &str, cells: &[&str]) -> bool {
    let rows = centre_ys(harness, anchor);
    cells.iter().all(|cell| {
        centre_ys(harness, cell)
            .iter()
            .any(|y| rows.iter().any(|row| (row - y).abs() < 3.0))
    })
}

/// Main's saved data with its job ending at `end`.
fn save_main_with_job_ending(env: &Env, end: i64) {
    let mut data = main_data(990_000, NOW);
    if let Some(jobs) = data.jobs.as_mut() {
        for job in &mut jobs.data {
            job.end = end;
        }
    }
    saved::save_character(&esi_dir(env), &data).expect("Main's data saved");
}

#[test]
fn a_job_that_has_ended_shows_ready() {
    let env = env();
    save_main_with_job_ending(&env, NOW);
    name_home_fort(&env);
    let (mut harness, _) = start(
        &env,
        FakeEve {
            characters: vec![character(MAIN, "Main")],
            jeve: None,
        },
        Answer::Down,
    );
    loaded(&mut harness);
    select(&mut harness, PAU);

    assert!(
        on_row(&harness, "Home Fort", &["ready"]),
        "a job that ends now is ready"
    );
    assert!(!shown(&harness, "in 0s"));
}

#[test]
fn the_counted_column_can_be_hidden_and_the_choice_survives_a_restart() {
    let env = env();
    with_main(&env);
    name_home_fort(&env);
    let (mut harness, _) = start(
        &env,
        FakeEve {
            characters: vec![character(MAIN, "Main")],
            jeve: None,
        },
        Answer::Down,
    );
    loaded(&mut harness);
    select(&mut harness, PAU);
    assert!(header_shown(&harness, "Counted"));

    harness
        .get_all_by_label("Columns")
        .next()
        .expect("a Columns button")
        .click();
    harness.run();
    harness
        .get_by_role_and_label(egui::accesskit::Role::CheckBox, "Counted")
        .click();
    harness.run();
    harness
        .get_all_by_label("Columns")
        .next()
        .expect("a Columns button")
        .click();
    harness.run();

    assert!(
        !header_shown(&harness, "Counted"),
        "the Counted column is hidden"
    );
    assert_eq!(header_count(&harness, "Place"), 2, "the table stays open");
    let key = columns_key();
    let saved = harness
        .state_mut()
        .shared_mut()
        .store
        .setting(&key)
        .expect("the setting reads");
    assert_eq!(saved.as_deref(), Some("hidden=counted"));
    assert_eq!(
        harness
            .state_mut()
            .shared_mut()
            .store
            .setting("columns.item_owned")
            .expect("the old setting reads"),
        None,
        "the old setting is never written"
    );
    drop(harness);

    let (mut harness, _) = start(
        &env,
        FakeEve {
            characters: vec![character(MAIN, "Main")],
            jeve: None,
        },
        Answer::Down,
    );
    loaded(&mut harness);
    select(&mut harness, PAU);
    assert!(header_shown(&harness, "Place"));
    assert!(
        !header_shown(&harness, "Counted"),
        "the choice survives a restart"
    );
}

#[test]
fn an_older_hidden_choice_is_taken_over_and_a_new_choice_wins() {
    let env = env();
    with_main(&env);
    name_home_fort(&env);
    let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store;
    store
        .set_setting("columns.item_owned", "counted")
        .expect("the old setting saves");
    let (mut harness, _) = start(
        &env,
        FakeEve {
            characters: vec![character(MAIN, "Main")],
            jeve: None,
        },
        Answer::Down,
    );
    loaded(&mut harness);
    select(&mut harness, PAU);
    for _ in 0..5 {
        if !header_shown(&harness, "Counted") {
            break;
        }
        harness.run();
    }
    assert!(
        !header_shown(&harness, "Counted"),
        "the older choice is taken over"
    );
    assert_eq!(header_count(&harness, "Place"), 2);
    assert_eq!(
        harness
            .state_mut()
            .shared_mut()
            .store
            .setting("columns.item_owned")
            .expect("the old setting reads")
            .as_deref(),
        Some("counted")
    );

    harness
        .get_all_by_label("Columns")
        .next()
        .expect("a Columns button")
        .click();
    harness.run();
    harness
        .get_by_role_and_label(egui::accesskit::Role::CheckBox, "Counted")
        .click();
    harness.run();
    harness
        .get_by_role_and_label(egui::accesskit::Role::CheckBox, "Place")
        .click();
    harness.run();
    harness
        .get_all_by_label("Columns")
        .next()
        .expect("a Columns button")
        .click();
    harness.run();
    assert!(header_shown(&harness, "Counted"));
    assert_eq!(header_count(&harness, "Place"), 1, "Owned hides Place");
    drop(harness);

    let (mut harness, _) = start(
        &env,
        FakeEve {
            characters: vec![character(MAIN, "Main")],
            jeve: None,
        },
        Answer::Down,
    );
    loaded(&mut harness);
    select(&mut harness, PAU);
    assert!(header_shown(&harness, "Counted"), "the new choice wins");
    assert_eq!(
        header_count(&harness, "Place"),
        1,
        "the new choice survives"
    );
    let layout =
        eve_means_of_profit::table::column_layout(&harness.ctx, egui::Id::new("item panel owned"));
    assert!(layout.hidden.contains("place"));
    assert!(!layout.hidden.contains("counted"));
    assert_eq!(
        harness
            .state_mut()
            .shared_mut()
            .store
            .setting("columns.item_owned")
            .expect("the old setting reads")
            .as_deref(),
        Some("counted"),
        "the old setting stays untouched"
    );
}

fn columns_key() -> String {
    format!(
        "table_columns.{:016x}",
        egui::Id::new("item panel owned").value()
    )
}

fn header_shown(harness: &Harness<'_, App>, label: &str) -> bool {
    header_count(harness, label) > 0
}

fn header_count(harness: &Harness<'_, App>, label: &str) -> usize {
    harness
        .query_all_by(|node| {
            node.role() == egui::accesskit::Role::Label && node.value().as_deref() == Some(label)
        })
        .count()
}

#[test]
fn running_job_row_for_pau() {
    let env = env();
    with_main(&env);
    name_home_fort(&env);
    let (mut harness, _) = start(
        &env,
        FakeEve {
            characters: vec![character(MAIN, "Main")],
            jeve: None,
        },
        Answer::Down,
    );
    loaded(&mut harness);
    select(&mut harness, PAU);

    assert!(shown(&harness, "Running jobs"));
    assert!(
        on_row(&harness, "Home Fort", &["10", "in 2h"]),
        "Main · Home Fort · 10 · in 2h"
    );
}

#[test]
fn a_running_job_follows_new_game_data_while_the_window_is_open() {
    let env = env();
    with_main(&env);
    name_home_fort(&env);
    let (mut harness, _) = start(
        &env,
        FakeEve {
            characters: vec![character(MAIN, "Main")],
            jeve: None,
        },
        Answer::Down,
    );
    loaded(&mut harness);
    select(&mut harness, PAU);
    assert!(on_row(&harness, "Home Fort", &["10", "in 2h"]));

    // A game data update: the run now gives 3 units, and the file is opened again.
    let path = env.data.join("sde.sqlite");
    harness.state_mut().shared_mut().sde = None;
    rusqlite::Connection::open(&path)
        .expect("the game data opens")
        .execute(
            "UPDATE recipes SET output_per_run = 3 WHERE product_id = ?1",
            [PAU],
        )
        .expect("the recipe changes");
    harness.state_mut().shared_mut().sde = Some(Sde::open(&path).expect("the game data opens"));
    harness.run();

    assert!(on_row(&harness, "Home Fort", &["30", "in 2h"]));
}

#[test]
fn the_owned_rows_follow_a_new_stock_while_the_window_is_open() {
    let env = env();
    with_main(&env);
    name_home_fort(&env);
    let (mut harness, _) = start(
        &env,
        FakeEve {
            characters: vec![character(MAIN, "Main")],
            jeve: None,
        },
        Answer::Down,
    );
    loaded(&mut harness);
    select(&mut harness, PAU);
    assert!(on_row(&harness, "Total", &["160", "160"]));

    let mut newer = main_data(995_000, NOW);
    if let Some(held) = newer.assets.as_mut() {
        held.data.assets.assets = vec![asset(1, PAU, JITA_4_4, 7, false)];
    }
    let session = &mut harness.state_mut().shared_mut().session;
    session.replace(newer);
    harness.run();

    assert!(on_row(&harness, "Total", &["7", "7"]));
}
