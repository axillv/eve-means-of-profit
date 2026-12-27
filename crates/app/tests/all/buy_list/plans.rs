use super::*;

use super::copy::copy_multibuy;
use egui::Id;
use eve_means_of_profit::table::{has_table, shown_order};

/// The two datacores the invention buys for the whole attempts of Hobgoblin II.
pub(super) fn assert_datacore_rows(harness: &mut Harness<'_, App>) {
    for (name, total, price, cost) in [
        (
            "Datacore - Electronic Engineering",
            "150,000",
            "50,000.00",
            "150,000.00",
        ),
        (
            "Datacore - Graviton Physics",
            "131,250",
            "43,750.00",
            "131,250.00",
        ),
    ] {
        assert_eq!(
            build_ui::row(harness, Card::Buy, name),
            [
                name.to_owned(),
                "3".to_owned(),
                "–".to_owned(),
                "3".to_owned(),
                total.to_owned(),
            ]
        );
        build_ui::hover(harness, Card::Buy, name, "Buy");
        for expected in [price, "0.3 m³", cost, "Forge sell 5%, 4 min ago"] {
            assert!(shown(harness, expected), "{name}: no {expected:?} in hover");
        }
    }
}

/// The six lines of the Hobgoblin II × 8 plan, as the multibuy copy writes them.
const PLAN_COPY: &str = "Hobgoblin I\t8\nGuidance Systems\t8\nRobotics\t8\nMorphite\t8\nR.A.M.- Robotics\t8\nParticle Accelerator Unit\t8";

#[test]
fn the_rows_are_sorted_by_item() {
    let world = World::new();
    let harness = complete_list(&world, &standard_services());
    let names = [
        "Datacore - Electronic Engineering",
        "Datacore - Graviton Physics",
        "Guidance Systems",
        "Hobgoblin I",
        "Morphite",
        "Particle Accelerator Unit",
        "R.A.M.- Robotics",
        "Robotics",
    ];
    let tops: Vec<f32> = names
        .iter()
        .map(|name| build_ui::row_top(&harness, Card::Buy, name))
        .collect();
    assert!(
        tops.windows(2).all(|pair| pair[0] < pair[1]),
        "the rows are out of order: {tops:?}"
    );
}

#[test]
fn rows_a_switched_part_adds_go_to_their_place() {
    let world = World::new();
    let mut harness = complete_list(&world, &standard_services());
    let plan = harness.state().build_plan().expect("a plan on screen");
    let list = Id::new(("build buys", plan));
    // The second switch adds Mexallon and also needs more of the minerals already on the list.
    for part in ["Hobgoblin I", "R.A.M.- Robotics"] {
        build_ui::menu(&mut harness, Card::Parts, part, &["Build instead"]);
    }
    let order = shown_order(&harness.ctx, list).expect("a drawn list");
    let place = |type_id: u64| order.iter().position(|key| *key == type_id);
    let (mexallon, morphite) = (place(36), place(11399));
    assert!(mexallon.is_some(), "Mexallon is not in {order:?}");
    assert!(mexallon < morphite, "Mexallon is out of place: {order:?}");
}

#[test]
fn the_buy_list_says_it_has_a_table() {
    let world = World::new();
    let harness = complete_list(&world, &standard_services());
    let plan = harness.state().build_plan().expect("a plan on screen");
    assert_eq!(
        harness
            .ctx
            .data(|data| data.get_temp::<bool>(has_table(Id::new(("build buys", plan))))),
        Some(true)
    );
}

#[test]
fn the_datacores_of_the_whole_attempts_join_the_buy_list() {
    let world = World::new();
    let mut unticked = invention_list(
        &world,
        InventionChoice {
            invent: false,
            decryptor: None,
        },
    );
    let without = buy_cost(&mut unticked);
    let mut harness = invention_list(
        &world,
        InventionChoice {
            invent: true,
            decryptor: None,
        },
    );
    assert_datacore_rows(&mut harness);
    assert_eq!(
        buy_cost(&mut harness).checked_sub(without),
        Some(isk("281250.00"))
    );
}

#[test]
fn the_attainment_decryptor_is_bought_for_the_attempts_it_shortens() {
    let world = World::new();
    let mut unticked = invention_list(
        &world,
        InventionChoice {
            invent: false,
            decryptor: None,
        },
    );
    let without = buy_cost(&mut unticked);
    let mut harness = invention_list(
        &world,
        InventionChoice {
            invent: true,
            decryptor: Some(34202),
        },
    );
    assert_row(
        &harness,
        "Datacore - Electronic Engineering",
        &["2", "–", "2", "100,000"],
    );
    build_ui::hover(
        &mut harness,
        Card::Buy,
        "Datacore - Electronic Engineering",
        "Buy",
    );
    for expected in ["50,000.00", "0.2 m³", "100,000.00"] {
        assert!(shown(&harness, expected), "no {expected:?} in hover");
    }
    assert_row(
        &harness,
        "Datacore - Graviton Physics",
        &["2", "–", "2", "87,500"],
    );
    build_ui::hover(
        &mut harness,
        Card::Buy,
        "Datacore - Graviton Physics",
        "Buy",
    );
    for expected in ["43,750.00", "0.2 m³", "87,500.00"] {
        assert!(shown(&harness, expected), "no {expected:?} in hover");
    }
    assert_row(&harness, "Attainment Decryptor", &["2", "–", "2", "2.4M"]);
    build_ui::hover(&mut harness, Card::Buy, "Attainment Decryptor", "Buy");
    for expected in ["1,200,000.00", "0.2 m³", "2,400,000.00"] {
        assert!(shown(&harness, expected), "no {expected:?} in hover");
    }
    assert_eq!(
        buy_cost(&mut harness).checked_sub(without),
        Some(isk("2587500.00"))
    );
}

#[test]
fn a_datacore_in_stock_lowers_what_the_buy_list_and_the_copy_ask_for() {
    let world = World::new();
    let mut harness = invention_list(
        &world,
        InventionChoice {
            invent: true,
            decryptor: None,
        },
    );
    let before = copy_multibuy(&mut harness);
    assert!(
        before.ends_with("Datacore - Electronic Engineering\t3\nDatacore - Graviton Physics\t3"),
        "{before}"
    );
    paste(&mut harness, "Datacore - Electronic Engineering\t1");
    assert_eq!(
        build_ui::row(&harness, Card::Buy, "Datacore - Electronic Engineering"),
        [
            "Datacore - Electronic Engineering".to_owned(),
            "3".to_owned(),
            "1".to_owned(),
            "2".to_owned(),
            "100,000".to_owned(),
        ]
    );
    build_ui::hover(
        &mut harness,
        Card::Buy,
        "Datacore - Electronic Engineering",
        "Buy",
    );
    for expected in ["50,000.00", "0.2 m³", "100,000.00"] {
        assert!(shown(&harness, expected), "no {expected:?} in hover");
    }
    let after = copy_multibuy(&mut harness);
    assert!(
        after.ends_with("Datacore - Electronic Engineering\t2\nDatacore - Graviton Physics\t3"),
        "{after}"
    );
}

#[test]
fn an_uninvented_part_buys_no_datacores_or_decryptor() {
    let world = World::new();
    let mut harness = invention_list(
        &world,
        InventionChoice {
            invent: false,
            decryptor: None,
        },
    );
    assert_eq!(
        harness.query_all(by().label_contains("Datacore")).count(),
        0
    );
    assert_eq!(
        harness
            .query_all(by().label_contains("Attainment Decryptor"))
            .count(),
        0
    );
    assert_eq!(copy_multibuy(&mut harness), PLAN_COPY);
}
