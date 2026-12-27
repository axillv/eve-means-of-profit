use super::*;

#[test]
fn the_assets_page_matches_its_snapshot() {
    let env = env();
    let mut harness = start(&env, FakeEve::new(Vec::new(), None), NOW);
    loaded(&mut harness);
    rail(&mut harness, "Assets");
    harness.run();
    harness.snapshot("pages-assets");
}

#[test]
fn the_assets_page_with_no_characters_says_why_and_offers_add_character() {
    let env = env();
    let mut harness = start(&env, FakeEve::new(Vec::new(), None), NOW);
    loaded(&mut harness);
    rail(&mut harness, "Assets");
    harness.run();

    assert_eq!(harness.query_all_by_label("No characters yet.").count(), 1);
    assert!(!shown(&harness, "No assets yet."));
    assert!(!shown(&harness, "Game data not loaded yet."));
    click_nth(&mut harness, "Add character", 0);
    assert!(
        shown(&harness, "jEve data"),
        "Add character shows the Characters page"
    );
}

#[test]
fn a_character_without_saved_assets_offers_update() {
    let env = env();
    let eve = FakeEve::new(vec![character(MAIN, "Main")], None);
    let refreshes = eve.refreshes();
    let mut harness = start(&env, eve, NOW);
    loaded(&mut harness);
    rail(&mut harness, "Assets");
    harness.run();

    assert!(shown(&harness, "No assets yet."));
    assert!(!shown(&harness, "No characters yet."));
    assert!(!shown(&harness, "Game data not loaded yet."));
    assert!(!shown(&harness, "Refresh a character"));
    click_nth(&mut harness, "Update", 1);
    until(&mut harness, "the refresh", |_| {
        *refreshes.lock().unwrap_or_else(PoisonError::into_inner) >= 1
    });
}

#[test]
fn j_eve_stock_without_game_data_says_so() {
    let env = env();
    let jeve = jeve_profile();
    let mut harness = start(
        &env,
        FakeEve::new(Vec::new(), Some(jeve.path().to_path_buf())),
        NOW,
    );
    harness.state_mut().shared_mut().sde = None;
    loaded(&mut harness);
    rail(&mut harness, "Assets");
    harness.run();

    assert!(shown(&harness, "Game data not loaded yet."));
    assert!(!shown(&harness, "Add character"));
    assert!(!shown(&harness, "Refresh a character"));
    assert!(!shown(&harness, "No assets yet."));
    assert!(!shown(&harness, "No characters yet."));
}
