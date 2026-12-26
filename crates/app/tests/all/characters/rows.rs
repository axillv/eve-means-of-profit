use super::*;

fn press_row_button(harness: &mut Harness<'_, App>, anchor: &str, label: &str) {
    hover_row(harness, anchor);
    let y = row_y(harness, anchor);
    let target = harness
        .get_all_by_label(label)
        .filter(|node| node.accesskit_node().role() == Role::Button)
        .find(|node| (node.rect().center().y - y).abs() < 12.0)
        .unwrap_or_else(|| panic!("no {label:?} button on the {anchor} row"));
    target.click();
    frames(harness);
}

#[test]
fn the_card_shows_the_columns_the_login_the_ages_and_the_row_actions() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the rows", |h| shown(h, "5m"));
    for label in [
        "Character",
        "Short name",
        "Login",
        "Account",
        "Assets",
        "Orders",
        "Jobs",
        "Wallet",
    ] {
        assert!(shown(&harness, label), "{label} is drawn");
    }
    assert!(!shown(&harness, "Columns"));
    assert!(shown(&harness, "Main"));
    assert!(shown(&harness, "OK"));
    assert!(shown(&harness, "Expired"));
    assert!(shown(&harness, "None"));
    for age in ["0s", "5m", "30s"] {
        assert!(shown(&harness, age), "{age} is drawn");
    }
    assert_eq!(
        count(&harness, "Update"),
        1,
        "only the header shows until a row is hovered"
    );
    assert!(!shown(&harness, "Remove"));
    hover_row(&mut harness, "Main");
    assert!(shown(&harness, "Update"));
    assert!(shown(&harness, "Remove"));
    assert_eq!(
        harness
            .get_all_by_label("Update")
            .filter(|node| node.accesskit_node().role() == Role::Button)
            .count(),
        2
    );
}

#[test]
fn the_card_always_shows_the_same_columns_without_a_columns_menu() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the rows", |h| shown(h, "5m"));
    harness.set_size(vec2(1800.0, 800.0));
    frames(&mut harness);
    let labels = [
        "Character",
        "Short name",
        "Login",
        "Account",
        "Assets",
        "Orders",
        "Jobs",
        "Wallet",
    ];
    for label in labels {
        assert!(shown(&harness, label), "{label} is drawn");
    }
    assert!(!shown(&harness, "Columns"));
    for level in ["Summary", "Standard", "Technical"] {
        assert!(!shown(&harness, level), "{level} is gone");
    }
}

#[test]
fn an_expired_login_is_marked_with_the_hover_to_the_header_button() {
    let env = env();
    let eve = FakeEve::new(&env, all_not_yet);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the rows", |h| shown(h, "Expired"));
    hover_row(&mut harness, "Alt");
    assert_eq!(
        hover(&mut harness, "Expired"),
        vec!["Log in again with the button above.".to_owned()]
    );
}

#[test]
fn rows_are_sorted_by_name_with_the_login_and_the_age_of_each_kind() {
    let env = env();
    // Nothing is due, so the start-up refresh leaves the saved ages as they are.
    let eve = FakeEve::new(&env, all_not_yet);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the rows", |h| shown(h, "Expired"));
    assert!(row_y(&harness, "Alt") < row_y(&harness, "Main"));
    assert!(shown(&harness, "OK"));
    for age in ["1h", "5m", "30s"] {
        assert_eq!(count(&harness, age), 1, "{age}");
    }
    // Alt has fetched nothing and Main has no jobs: five dashes.
    assert_eq!(count(&harness, "–"), 5);
}

#[test]
fn each_age_and_the_login_carry_their_colour() {
    let style = Style::eve_dense();
    let assets = kind_view(Some((NOW - 4_000, Ok(NOW - 400))), NOW, &style);
    assert_eq!((assets.text.as_str(), assets.color), ("1h", style.text));
    assert_eq!(assets.hover, "Can be refreshed now");
    let orders = kind_view(Some((NOW - 300, Ok(NOW + 900))), NOW, &style);
    assert_eq!((orders.text.as_str(), orders.color), ("5m", style.text));
    assert_eq!(orders.hover, "Next refresh allowed in 15m");
    let jobs = kind_view(None, NOW, &style);
    assert_eq!((jobs.text.as_str(), jobs.color), ("–", style.text));
    assert_eq!(jobs.hover, "Not read yet");
    let wallet = kind_view(Some((NOW - 30, Ok(NOW + 90))), NOW, &style);
    assert_eq!((wallet.text.as_str(), wallet.color), ("30s", style.text));
    assert_eq!(wallet.hover, "Next refresh allowed in 1m");
    assert_eq!(login_view(false, &style), ("OK", style.text));
    assert_eq!(login_view(true, &style), ("Expired", style.stale));
}

#[test]
fn a_next_refresh_that_cannot_be_worked_out_shows_the_error() {
    let style = Style::eve_dense();
    let broken = kind_view(Some((NOW - 30, Err("bad time".to_owned()))), NOW, &style);
    assert_eq!(broken.text, "30s");
    assert_eq!(broken.color, style.text);
    assert_eq!(
        broken.hover,
        "Could not work out the next refresh: bad time"
    );
}

#[test]
fn an_age_is_orange_after_a_full_day_and_not_at_exactly_one() {
    let style = Style::eve_dense();
    let at_limit = kind_view(Some((NOW - 86_400, Ok(NOW + 1))), NOW, &style);
    assert_eq!(at_limit.text, "1d");
    assert_eq!(
        at_limit.color, style.text,
        "exactly one day is not yet stale"
    );
    let past_limit = kind_view(Some((NOW - 86_401, Ok(NOW + 1))), NOW, &style);
    assert_eq!(past_limit.text, "1d");
    assert_eq!(
        past_limit.color, style.stale,
        "one second past a day is orange"
    );
}

#[test]
fn the_row_actions_are_absent_without_the_pointer_on_the_row() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the rows", |h| shown(h, "5m"));
    assert!(!shown(&harness, "Remove"));
    hover_row(&mut harness, "Main");
    assert!(shown(&harness, "Remove"));
    harness.remove_cursor();
    frames(&mut harness);
    assert!(!shown(&harness, "Remove"));
    assert_eq!(count(&harness, "Update"), 1);
}

#[test]
fn an_age_without_its_permission_is_a_grey_dash_with_the_reason() {
    let env = env();
    let mut eve = FakeEve::new(&env, all_not_yet);
    if let Some(main) = eve.characters.first_mut() {
        main.scopes = BTreeSet::from(["esi-assets.read_assets.v1".to_owned()]);
    }
    let mut harness = open(&env, &eve);
    until(&mut harness, "the rows", |h| shown(h, "Expired"));
    hover_row(&mut harness, "Main");
    let orders_header = harness
        .get_all_by_label("Orders")
        .max_by(|a, b| a.rect().right().total_cmp(&b.rect().right()))
        .expect("the Orders column")
        .rect();
    let main_y = row_y(&harness, "Main");
    let dash_at = harness
        .get_all_by_label("–")
        .find(|node| {
            let rect = node.rect();
            (rect.center().y - main_y).abs() < 5.0
                && (rect.right() - orders_header.right()).abs() < 12.0
        })
        .map(|node| node.rect().center())
        .expect("Main's Orders dash");
    let tip = crate::ui::hover_at(&mut harness, dash_at);
    assert!(
        tip.iter().any(|line| line
            == "Not permitted. Tick Market orders under Permissions, then log in again."),
        "{tip:?}"
    );
}

#[test]
fn hovering_an_age_tells_when_eve_allows_the_next_refresh() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the rows", |h| shown(h, "5m"));
    harness
        .get_all_by_label("5m")
        .next()
        .expect("Main's orders age")
        .hover();
    frames(&mut harness);
    assert!(shown(&harness, "Next refresh allowed in 15m"));
}

#[test]
fn the_row_update_refreshes_only_that_character() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the rows", |h| shown(h, "5m"));
    press_row_button(&mut harness, "Main", "Update");
    until(&mut harness, "the refresh", |h| !disabled(h, "Update"));
    assert_eq!(eve.log(|log| log.refreshed.clone()), vec![MAIN]);
}

#[test]
fn the_page_and_its_table_fit_a_narrow_window() {
    let env = env();
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    until(&mut harness, "the rows", |h| shown(h, "5m"));
    harness.set_size(vec2(840.0, 509.0));
    frames(&mut harness);
    let window_right = 840.0;
    let title = harness
        .get_all_by_label("Characters")
        .next()
        .expect("the page title")
        .rect();
    let login = harness.get_by_label(LOGIN).rect();
    let permissions = harness
        .get_all_by_label("Permissions")
        .find(|node| node.accesskit_node().role() == Role::Button)
        .expect("Permissions")
        .rect();
    let update = harness
        .get_all_by_label("Update")
        .find(|node| node.accesskit_node().role() == Role::Button)
        .expect("Update")
        .rect();
    assert!(title.right() < login.left(), "{title:?} before {login:?}");
    assert!(
        login.right() <= permissions.left(),
        "{login:?} before {permissions:?}"
    );
    assert!(
        permissions.right() <= update.left(),
        "{permissions:?} before {update:?}"
    );
    assert!(update.right() <= window_right, "{update:?} in the window");
    assert!(login.left() >= 0.0 && title.left() >= 0.0);
    let wallet = harness
        .get_all_by_label("Wallet")
        .next()
        .expect("the Wallet header")
        .rect();
    // The tight columns leave the room of the row buttons right of Wallet.
    assert!(
        wallet.right() + 156.0 <= window_right,
        "the row buttons fit beside {wallet:?}"
    );
}
