use super::*;

use eve_means_of_profit::rail;

/// The pages on the rail, top to bottom, with Characters and Settings at the bottom.
fn rail_pages() -> [Page; 10] {
    [
        Page::Markets,
        Page::Orders,
        Page::Contracts,
        Page::Wallet,
        Page::Stockpiles,
        Page::Assets,
        Page::NetWorth,
        Page::Jobs,
        Page::Characters,
        Page::Setup,
    ]
}

/// The pages that have no rail entry.
const HIDDEN: [Page; 3] = [Page::Today, Page::WhatToBuild, Page::Build];

/// Today's panel titles on `page`, keyed by page. Markets has its own tests in `markets.rs`.
fn page_panels(page: Page) -> &'static [&'static str] {
    match page {
        Page::Today => &["Today"],
        Page::Markets | Page::Stockpiles | Page::Contracts | Page::Wallet => &[],
        Page::WhatToBuild => &["What could I build?"],
        Page::Build => &["Plans", "Plan", "Steps", "Buy list"],
        Page::Jobs => &["Industry jobs"],
        Page::Orders => &["Orders"],
        Page::Assets => &["Places", "Assets"],
        Page::NetWorth => &["Net worth", "By character", "Right now"],
        Page::Characters => &["Accounts", "jEve data"],
        Page::Setup => &["Facilities", "Freight services", "Price rules"],
    }
}

#[test]
fn the_rail_lists_the_pages_and_each_shows_its_panels() {
    let env = env();
    let mut harness = start(&env, FakeEve::new(Vec::new(), None), NOW);
    loaded(&mut harness);
    for page in Page::ALL {
        let panels = page_panels(page);
        if panels.is_empty() {
            continue;
        }
        harness.state_mut().show_page(page);
        harness.run();
        for panel in panels {
            // Once each (a tab bar or a second copy would show twice); a title that is also
            // a rail label shows once more, on the rail.
            let on_rail = rail_pages().iter().any(|other| other.label() == *panel);
            assert_eq!(
                harness.query_all_by_label(panel).count(),
                if on_rail { 2 } else { 1 },
                "{}: {panel} is shown once",
                page.label()
            );
        }
    }
}

#[test]
fn the_settings_entry_is_on_the_rail_once_and_shows_the_settings_panels() {
    let env = env();
    let mut harness = start(&env, FakeEve::new(Vec::new(), None), NOW);
    loaded(&mut harness);
    let left = rail_left(&harness);
    let settings: Vec<Rect> = harness
        .query_all_by_label("Settings")
        .filter(|node| (node.rect().min.x - left).abs() < 1.0)
        .map(|node| node.rect())
        .collect();
    assert_eq!(settings.len(), 1, "Settings is on the rail exactly once");
    assert!(
        harness.query_all_by_label("Setup").next().is_none(),
        "no entry is labelled Setup"
    );

    harness.state_mut().show_page(Page::Setup);
    harness.run();
    for panel in ["Facilities", "Freight services", "Price rules"] {
        assert!(shown(&harness, panel), "{panel} is shown");
    }
}

/// The rail's left edge. Every rail entry starts there; panel titles start to its right.
fn rail_left(harness: &Harness<'_, App>) -> f32 {
    harness.get_by_label(Page::Markets.label()).rect().min.x
}

/// The rect of the rail entry named `label`, not a same-named page title.
fn rail_entry(harness: &Harness<'_, App>, label: &str) -> Rect {
    let left = rail_left(harness);
    harness
        .get_all_by_label(label)
        .find(|node| (node.rect().min.x - left).abs() < 1.0)
        .unwrap_or_else(|| panic!("no rail entry labelled {label:?}"))
        .rect()
}

#[test]
fn the_rail_groups_the_pages_and_wraps_only_at_spaces() {
    let env = env();
    let mut harness = start(&env, FakeEve::new(Vec::new(), None), NOW);
    loaded(&mut harness);

    let labels: Vec<&'static str> = rail_pages().iter().map(|page| page.label()).collect();
    let entries: Vec<Rect> = labels
        .iter()
        .map(|label| rail_entry(&harness, label))
        .collect();
    for pair in entries.windows(2) {
        assert!(
            pair[1].top() > pair[0].top(),
            "each rail entry is below the one before it"
        );
    }
    let left = rail_left(&harness);
    for label in labels {
        assert_eq!(
            harness
                .query_all_by_label(label)
                .filter(|node| (node.rect().min.x - left).abs() < 1.0)
                .count(),
            1,
            "{label} is on the rail exactly once"
        );
    }

    // Every entry is the same width; the rail adds the panel's padding around them and is
    // 172 px wide.
    let widest = entries.iter().map(|rect| rect.width()).fold(0.0, f32::max);
    assert_eq!(widest + 16.0, 172.0, "the rail is 172 px wide");
    for entry in &entries {
        assert_eq!(entry.width(), widest, "every entry is the same width");
    }

    let gap = |above: Rect, below: Rect| below.top() - above.bottom();
    let gaps: Vec<f32> = entries
        .windows(2)
        .map(|pair| gap(pair[0], pair[1]))
        .collect();
    let ordinary = gaps.iter().copied().fold(f32::MAX, f32::min);
    assert!(
        gaps.iter().any(|&g| g >= ordinary + 16.0),
        "one gap separates two groups"
    );
    assert!(
        gaps.iter().any(|&g| (g - ordinary).abs() <= 1.0),
        "one gap is the ordinary space between entries"
    );
}

/// A plain harness that draws only the rail, with `show_with` and either its labels or its
/// icons.
fn rail_only(icons_only: bool) -> Harness<'static, Page> {
    let style = Style::eve_dense();
    Harness::builder()
        .with_size(vec2(400.0, 800.0))
        .build_ui_state(
            move |ui, page| {
                style.apply(ui.ctx());
                rail::show_with(ui, &style, page, icons_only);
            },
            Page::Build,
        )
}

/// The rail's labels, top to bottom.
fn rail_labels(harness: &Harness<'_, Page>) -> Vec<&'static str> {
    let mut labels: Vec<(&'static str, f32)> = rail_pages()
        .iter()
        .map(|page| {
            (
                page.label(),
                harness.get_by_label(page.label()).rect().top(),
            )
        })
        .collect();
    labels.sort_by(|left, right| left.1.total_cmp(&right.1));
    labels.into_iter().map(|(label, _)| label).collect()
}

#[test]
fn the_icons_only_rail_is_narrow_and_lists_the_pages_in_the_same_order() {
    let labelled = rail_only(false);
    let icons = rail_only(true);
    let expected: Vec<&'static str> = rail_pages().iter().map(|page| page.label()).collect();
    assert_eq!(rail_labels(&labelled), expected);
    assert_eq!(
        rail_labels(&icons),
        expected,
        "icons-only keeps the labels' order"
    );
    for page in rail_pages() {
        let label = page.label();
        let rect = icons.get_by_label(label).rect();
        assert!(
            rect.width() <= 48.0,
            "{label} is at most 48 px wide, not {}",
            rect.width()
        );
    }
    for page in HIDDEN {
        assert!(
            labelled.query_all_by_label(page.label()).next().is_none(),
            "{} has no labelled rail entry",
            page.label()
        );
        assert!(
            icons.query_all_by_label(page.label()).next().is_none(),
            "{} has no icons-only rail entry",
            page.label()
        );
    }
}

#[test]
fn hovering_an_icons_only_entry_shows_its_label() {
    let mut harness = rail_only(true);
    for page in rail_pages() {
        let tip = crate::ui::hover(&mut harness, page.label());
        assert!(
            tip.iter().any(|text| text == page.title()),
            "{} shows its title {:?}: {tip:?}",
            page.label(),
            page.title()
        );
    }
}

#[test]
fn clicking_an_icons_only_entry_shows_its_page() {
    let mut harness = rail_only(true);
    for page in HIDDEN {
        assert!(
            harness.query_by_label(page.label()).is_none(),
            "{} has no rail entry",
            page.label()
        );
    }
    for page in rail_pages() {
        harness.get_by_label(page.label()).click();
        harness.run();
        assert_eq!(*harness.state(), page);
    }
}

#[test]
fn every_page_has_a_distinct_label_and_a_non_empty_title() {
    let labels: Vec<&str> = Page::ALL.iter().map(|page| page.label()).collect();
    let mut unique = labels.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), labels.len(), "every page has its own label");
    let titles: Vec<&str> = Page::ALL.iter().map(|page| page.title()).collect();
    assert_eq!(titles.len(), labels.len(), "every page has a title");
    assert!(
        labels.iter().all(|label| !label.is_empty()),
        "no page has an empty label"
    );
    assert!(
        titles.iter().all(|title| !title.is_empty()),
        "no page has an empty title"
    );
}

#[test]
fn the_labelled_rail_lists_every_page_once_at_a_positive_size() {
    let harness = rail_only(false);
    for page in rail_pages() {
        assert_eq!(
            harness.query_all_by_label(page.label()).count(),
            1,
            "{} is on the rail once",
            page.label()
        );
        let rect = harness.get_by_label(page.label()).rect();
        assert!(rect.width() > 0.0, "{} has a width", page.label());
        assert!(rect.height() > 0.0, "{} has a height", page.label());
    }
}

#[test]
fn clicking_a_labelled_rail_entry_shows_its_page() {
    let mut harness = rail_only(false);
    for page in HIDDEN {
        assert!(
            harness.query_by_label(page.label()).is_none(),
            "{} has no rail entry",
            page.label()
        );
    }
    for page in rail_pages() {
        harness.get_by_label(page.label()).click();
        harness.run();
        assert_eq!(*harness.state(), page, "{} is shown", page.label());
        assert!(
            harness.get_by_label(page.label()).rect().min.x >= 0.0,
            "{} stays on the rail",
            page.label()
        );
    }
}

#[test]
fn every_icons_only_entry_sits_inside_the_rail() {
    let harness = rail_only(true);
    for page in rail_pages() {
        let rect = harness.get_by_label(page.label()).rect();
        assert!(rect.width() > 0.0, "{} has a width", page.label());
        assert!(rect.height() > 0.0, "{} has a height", page.label());
        assert!(rect.min.x >= 0.0, "{} starts inside the rail", page.label());
    }
}

#[test]
fn an_empty_panel_draws_its_why_what_and_one_button_and_a_pageless_click_is_the_callers() {
    let style = Style::eve_dense();
    let mut harness = Harness::builder()
        .with_size(vec2(400.0, 800.0))
        .build_ui_state(
            move |ui, clicked: &mut bool| {
                style.apply(ui.ctx());
                *clicked |= empty::show(
                    ui,
                    &style,
                    "Why it is empty.",
                    "What to do about it.",
                    Some(Fill {
                        label: "Fill it",
                        page: None,
                    }),
                );
            },
            false,
        );
    harness.run();
    assert!(crate::ui::shown(&harness, "Why it is empty."));
    assert!(crate::ui::shown(&harness, "What to do about it."));
    assert_eq!(harness.get_all_by_role(Role::Button).count(), 1);
    harness.get_by_label("Fill it").click();
    harness.run();
    assert!(*harness.state(), "the click reaches the caller");
    assert_eq!(
        empty::take(&harness.ctx),
        None,
        "a fill without a page stores nothing"
    );
}

#[test]
fn a_fill_with_a_page_makes_the_next_rail_frame_draw_it_and_stores_nothing_after() {
    let style = Style::eve_dense();
    let mut harness = Harness::builder()
        .with_size(vec2(400.0, 800.0))
        .build_ui_state(
            move |ui, page: &mut Page| {
                style.apply(ui.ctx());
                rail::show_with(ui, &style, page, false);
                empty::show(
                    ui,
                    &style,
                    "Why it is empty.",
                    "What to do about it.",
                    Some(Fill {
                        label: "Go",
                        page: Some(Page::Characters),
                    }),
                );
            },
            Page::Today,
        );
    harness.run();
    assert_eq!(*harness.state(), Page::Today);
    harness.get_by_label("Go").click();
    harness.run();
    assert_eq!(
        *harness.state(),
        Page::Characters,
        "the next rail frame shows Characters"
    );
    assert_eq!(
        empty::take(&harness.ctx),
        None,
        "the rail takes the page once"
    );
}

/// A Markets harness at 1280x720, with the same start-up as `start`.
pub(super) fn markets_harness(env: &Env) -> Harness<'static, App> {
    let config = AppConfig {
        data_dir: env.data.clone(),
        cache_dir: env.cache.clone(),
        fetch: Box::new(NoNetwork),
        clock: Box::new(|| NOW),
        eve: Box::new(FakeEve::new(Vec::new(), None)),
        market: Box::new(crate::offline::Offline),
    };
    let mut harness = Harness::builder()
        .with_size(vec2(1280.0, 720.0))
        .with_max_steps(crate::SETTLE_STEPS)
        .build_eframe(move |cc| crate::ui::start_on_today(&cc.egui_ctx, config));
    crate::ui::no_images(&mut harness);
    harness.state_mut().shared_mut().market = Arc::new(Prices::new(Box::new(EmptyForge)));
    harness
}
