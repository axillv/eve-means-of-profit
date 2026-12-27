use super::*;

/// Sets the price rule that new plans start with, in the store the app opens.
fn default_rule(env: &Env, rule: PriceRule) {
    let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
        .expect("the store opens")
        .store;
    let mut settings = store.settings().expect("settings");
    settings.default_price_rule = rule;
    store.save_settings(&settings).expect("settings saved");
}

/// The Buy list of a new plan under `rule`, once its prices are in.
fn list_under(world: &World, rule: PriceRule) -> (Env, Harness<'static, App>) {
    let env = make_env(&standard_services());
    default_rule(&env, rule);
    let mut harness = start(&env, world);
    harness.run();
    buy_list_for(&mut harness);
    settle(&mut harness, "Updated 4 min ago");
    (env, harness)
}

#[test]
fn the_median_rule_prices_each_line_at_its_median() {
    let (_env, mut harness) = list_under(&World::new(), PriceRule::SellMedian);
    assert_row(&harness, "Robotics", &["401,000"]);
    build_ui::hover(&mut harness, Card::Buy, "Robotics", "Buy");
    assert!(shown(&harness, "40,100.00"));
    assert!(shown(&harness, "401,000.00"));
}

#[test]
fn the_lowest_sell_rule_prices_each_line_at_its_lowest_sell() {
    let (_env, mut harness) = list_under(&World::new(), PriceRule::LowestSell);
    assert_row(&harness, "Robotics", &["395,000"]);
    build_ui::hover(&mut harness, Card::Buy, "Robotics", "Buy");
    assert!(shown(&harness, "39,500.00"));
    assert!(shown(&harness, "395,000.00"));
}

#[test]
fn the_weighted_average_rule_prices_each_line_at_its_average() {
    let (_env, mut harness) = list_under(&World::new(), PriceRule::SellWeightedAverage);
    assert_row(&harness, "Robotics", &["405,000"]);
    build_ui::hover(&mut harness, Card::Buy, "Robotics", "Buy");
    assert!(shown(&harness, "40,500.00"));
    assert!(shown(&harness, "405,000.00"));
}

#[test]
fn an_old_walk_the_book_plan_reads_the_five_percent_price() {
    let (_env, mut harness) = list_under(&World::new(), PriceRule::WalkSell);
    assert_eq!(build_ui::chip_value(&harness, "Prices"), "Forge sell 5%");
    assert_row(&harness, "Robotics", &["399,900"]);
    build_ui::hover(&mut harness, Card::Buy, "Robotics", "Buy");
    assert!(shown(&harness, "39,990.00"));
    assert!(shown(&harness, "399,900.00"));
}

#[test]
fn highest_buy_prices_only_the_line_with_buy_orders() {
    let (_env, mut harness) = list_under(&World::new(), PriceRule::HighestBuy);
    assert_row(&harness, "R.A.M.- Robotics", &["4,316"]);
    build_ui::hover(&mut harness, Card::Buy, "R.A.M.- Robotics", "Buy");
    assert!(shown(&harness, "431.60"));
    assert!(shown(&harness, "4,316.00"));
    for row in [
        "Hobgoblin I",
        "Guidance Systems",
        "Robotics",
        "Morphite",
        "Particle Accelerator Unit",
    ] {
        assert_eq!(
            build_ui::row(&harness, Card::Buy, row)
                .last()
                .map(String::as_str),
            Some("–"),
            "{row}"
        );
    }
    build_ui::hover(&mut harness, Card::Buy, "Robotics", "Buy");
    assert!(shown(&harness, "No Forge buy orders"));
    let missing = footer_hover_lines(&mut harness, "Volume").join("\n");
    assert!(missing.contains("Robotics: no price"), "{missing:?}");
}

#[test]
fn a_thin_side_and_a_missing_side_are_marked_and_left_out_of_the_value() {
    let world = World::new();
    {
        let mut forge = lock(&world.forge);
        forge.line_mut(11688, false).volume = 4;
        forge.lines.retain(|line| line.type_id != 9848);
    }
    let mut harness = aged_list(&world, 240, "Updated 4 min ago");
    // A thin line keeps the summary price; only its value is cut to the units on the market.
    assert_eq!(
        build_ui::row(&harness, Card::Buy, "Particle Accelerator Unit"),
        [
            "Particle Accelerator Unit".to_owned(),
            "10".to_owned(),
            "–".to_owned(),
            "10".to_owned(),
            "–".to_owned(),
        ]
    );
    build_ui::hover(&mut harness, Card::Buy, "Particle Accelerator Unit", "Buy");
    let thin = shown(&harness, "30,900.00");
    let on_market = shown(&harness, "On market");
    assert!(thin && on_market, "thin: {thin}, on market: {on_market}");
    assert_eq!(
        build_ui::row(&harness, Card::Buy, "Robotics"),
        [
            "Robotics".to_owned(),
            "10".to_owned(),
            "–".to_owned(),
            "10".to_owned(),
            "–".to_owned(),
        ]
    );
    build_ui::hover(&mut harness, Card::Buy, "Robotics", "Buy");
    assert!(shown(&harness, "No Forge sell orders"));
    // The missing price leaves Robotics' value out of the sum, while the known lines' total
    // still lands in the footer and the setup card.
    assert_eq!(footer_value(&harness, "Cost"), "687,036");
    assert_eq!(buy_cost(&mut harness), isk("687036.00"));
    let missing = footer_hover_lines(&mut harness, "Volume").join("\n");
    assert!(
        missing.contains("Particle Accelerator Unit: only 4 on market"),
        "{missing:?}"
    );
    assert!(missing.contains("Robotics: no price"), "{missing:?}");
    let freight = footer_hover_lines(&mut harness, "Freight").join("\n");
    assert!(freight.contains("Collateral 687,036.00"), "{freight:?}");
}

#[test]
fn a_missing_price_shows_a_dash_and_says_why_on_hover() {
    let world = World::new();
    lock(&world.forge).lines.retain(|line| line.type_id != 9848);
    let mut harness = aged_list(&world, 240, "Updated 4 min ago");
    assert_eq!(
        build_ui::row(&harness, Card::Buy, "Robotics")
            .last()
            .map(String::as_str),
        Some("–")
    );
    build_ui::hover(&mut harness, Card::Buy, "Robotics", "Buy");
    assert!(shown(&harness, "No Forge sell orders"));
}

#[test]
fn old_prices_show_their_age_and_the_status_line_names_the_oldest() {
    let world = World::new();
    lock(&world.forge).published = NOW - 21_601;
    let env = make_env(&standard_services());
    let mut harness = start(&env, &world);
    harness.run();
    buy_list_for(&mut harness);
    settle(&mut harness, "Updated 6 h ago");
    lock_folders(&world).push(env);
    assert!(shown(&harness, "Market data: oldest 6h"));
    // The age of the prices in the header is in the stale colour; the hover names the same age.
    let old = harness.get_by_label("Updated 6 h ago").rect();
    assert!(coloured(&mut harness, old));
    build_ui::hover(&mut harness, Card::Buy, "Robotics", "Buy");
    assert!(shown(&harness, "Forge sell 5%, 6 h ago"));

    // A file made 4 minutes ago is not stale: its age is in the text colour.
    world.at(NOW + 900);
    lock(&world.forge).publish(standard_lines(), NOW + 660);
    click(&mut harness, "Update");
    settle(&mut harness, "Updated 4 min ago");
    let fresh = harness.get_by_label("Updated 4 min ago").rect();
    assert!(!coloured(&mut harness, fresh));
}

#[test]
fn a_price_exactly_six_hours_old_keeps_the_text_colour() {
    let world = World::new();
    let mut harness = aged_list(&world, 21_600, "Updated 6 h ago");
    assert!(shown(&harness, "Market data: oldest 6h"));
    // Six hours is the limit itself, not past it: the age is in the text colour.
    let limit = harness.get_by_label("Updated 6 h ago").rect();
    assert!(!coloured(&mut harness, limit));
}

#[test]
fn a_price_exactly_six_hours_old_keeps_the_row_in_the_text_colour() {
    let world = World::new();
    let mut harness = aged_list(&world, 21_600, "Updated 6 h ago");
    let cell = harness.get_by_label("399,900").rect();
    assert!(!coloured(&mut harness, cell));
    build_ui::hover(&mut harness, Card::Buy, "Robotics", "Buy");
    assert!(shown(&harness, "Forge sell 5%, 6 h ago"));
}

#[test]
fn an_age_past_a_day_says_old_and_warns_before_buying() {
    // A second past six hours: the header age is stale.
    let world = World::new();
    let mut harness = aged_list(&world, 21_601, "Updated 6 h ago");
    let old = harness.get_by_label("Updated 6 h ago").rect();
    assert!(coloured(&mut harness, old));
    build_ui::hover(&mut harness, Card::Buy, "Robotics", "Buy");
    assert!(shown(&harness, "Forge sell 5%, 6 h ago"));

    // Exactly a day is stale too, and its age reads `1 d ago`.
    let world = World::new();
    let mut harness = aged_list(&world, 86_400, "Updated 1 d ago");
    let old = harness.get_by_label("Updated 1 d ago").rect();
    assert!(coloured(&mut harness, old));
    build_ui::hover(&mut harness, Card::Buy, "Robotics", "Buy");
    assert!(shown(&harness, "Forge sell 5%, 1 d ago"));

    // A second past a day is stale as well, and with a missing price the footer says prices are
    // over a day old.
    let world = World::new();
    lock(&world.forge).lines.retain(|line| line.type_id != 9848);
    let mut harness = aged_list(&world, 86_401, "Updated 1 d ago");
    let old = harness.get_by_label("Updated 1 d ago").rect();
    assert!(coloured(&mut harness, old));
    build_ui::hover(&mut harness, Card::Buy, "Hobgoblin I", "Buy");
    assert!(shown(&harness, "Forge sell 5%, 1 d ago"));
    let missing = footer_hover_lines(&mut harness, "Volume").join("\n");
    assert!(missing.contains("Prices over a day old"), "{missing:?}");
}

#[test]
fn the_oldest_line_asks_for_a_refresh_once_the_prices_are_over_a_day_old() {
    let world = World::new();
    lock(&world.forge).lines.retain(|line| line.type_id != 9848);
    let mut harness = aged_list(&world, 172_800, "Updated 2 d ago");
    assert!(shown(&harness, "Market data: oldest 2d"));
    let old = harness.get_by_label("Updated 2 d ago").rect();
    assert!(coloured(&mut harness, old));
    let missing = footer_hover_lines(&mut harness, "Volume").join("\n");
    assert!(missing.contains("Prices over a day old"), "{missing:?}");

    // An hour old is not stale: the header is in the text colour and no missing advice names age.
    let world = World::new();
    lock(&world.forge).lines.retain(|line| line.type_id != 9848);
    let mut harness = aged_list(&world, 3_600, "Updated 1 h ago");
    assert!(shown(&harness, "Market data: oldest 1h"));
    let fresh = harness.get_by_label("Updated 1 h ago").rect();
    assert!(!coloured(&mut harness, fresh));
    let missing = footer_hover_lines(&mut harness, "Volume").join("\n");
    assert!(!missing.contains("Prices over a day old"), "{missing:?}");
}

#[test]
fn a_rate_limit_keeps_the_prices_and_names_the_wait() {
    let world = World::new();
    let mut harness = complete_list(&world, &standard_services());
    world.at(NOW + 900);
    lock(&world.forge).fault = Fault::RateLimit;
    click(&mut harness, "Update");
    settle(&mut harness, "ERROR");
    assert!(shown(
        &harness,
        "Market prices paused for 30 s (rate limited)."
    ));
    assert_row(&harness, "Hobgoblin I", &["275,000"]);
    assert_row(&harness, "Robotics", &["399,900"]);
}

#[test]
fn an_unavailable_file_keeps_the_prices_and_names_the_error() {
    let world = World::new();
    let mut harness = complete_list(&world, &standard_services());
    world.at(NOW + 900);
    lock(&world.forge).fault = Fault::Unavailable;
    click(&mut harness, "Update");
    settle(&mut harness, "ERROR");
    assert!(shown(
        &harness,
        "Could not get market prices: ESI answered with status 503"
    ));
    assert_row(&harness, "Hobgoblin I", &["275,000"]);
    assert_row(&harness, "Robotics", &["399,900"]);
}
