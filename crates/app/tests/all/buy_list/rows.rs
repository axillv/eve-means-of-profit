use super::*;

use super::plans::assert_datacore_rows;

/// The six rows of the complete plan, at the prices of the standard file.
fn assert_complete_rows(harness: &mut Harness<'_, App>) {
    for (name, need, buy, total, price, volume, cost) in [
        (
            "Hobgoblin I",
            "10",
            "10",
            "275,000",
            "27,500.00",
            "50 m³",
            "275,000.00",
        ),
        (
            "Guidance Systems",
            "10",
            "10",
            "104,500",
            "10,450.00",
            "30 m³",
            "104,500.00",
        ),
        (
            "Robotics",
            "10",
            "10",
            "399,900",
            "39,990.00",
            "30 m³",
            "399,900.00",
        ),
        (
            "Morphite",
            "10",
            "10",
            "21,500",
            "2,150.00",
            "0.1 m³",
            "21,500.00",
        ),
        (
            "R.A.M.- Robotics",
            "10",
            "10",
            "4,786",
            "478.60",
            "0.4 m³",
            "4,786.00",
        ),
        (
            "Particle Accelerator Unit",
            "10",
            "10",
            "309,000",
            "30,900.00",
            "10 m³",
            "309,000.00",
        ),
    ] {
        assert_eq!(
            build_ui::row(harness, Card::Buy, name),
            [
                name.to_owned(),
                need.to_owned(),
                "–".to_owned(),
                buy.to_owned(),
                total.to_owned(),
            ]
        );
        build_ui::hover(harness, Card::Buy, name, "Buy");
        for expected in [price, volume, cost, "Forge sell 5%, 4 min ago"] {
            assert!(shown(harness, expected), "{name}: no {expected:?} in hover");
        }
        assert!(!shown(harness, "Market"), "{name}: no typed price is shown");
        assert!(
            !shown(harness, "Difference"),
            "{name}: no typed price is shown"
        );
    }
}

#[test]
fn the_buy_list_rows_and_the_footer_are_complete() {
    let world = World::new();
    let mut harness = complete_list(&world, &standard_services());
    assert_eq!(build_ui::chip_value(&harness, "Prices"), "Forge sell 5%");
    assert_complete_rows(&mut harness);
    assert_datacore_rows(&mut harness);
    assert_eq!(footer_value(&harness, "Volume"), "121.1 m³");
    assert_eq!(footer_value(&harness, "Cost"), "1.4M");
    assert_eq!(footer_value(&harness, "Freight"), "109,915");
    assert_eq!(build_ui::chip_value(&harness, "Freight"), "Alliance");
    assert_eq!(buy_cost(&mut harness), isk("1,395,936.00"));
    // No line is missing, so the footer has no missing list and the freight names only collateral.
    assert!(footer_hover_lines(&mut harness, "Volume").is_empty());
    assert_eq!(
        footer_hover_lines(&mut harness, "Freight"),
        vec!["Collateral 1,395,936.00".to_owned()]
    );
    // The charged service carries one contract, whose line is its popover row's hover.
    open_chip(&mut harness, "Freight");
    let contracts = hover_option_lines(&mut harness, "Alliance").join("\n");
    assert!(contracts.contains("1: 121.10 m³"), "{contracts:?}");
    assert!(contracts.contains("109,914.68"), "{contracts:?}");
}

#[test]
fn the_need_own_and_price_headers_are_in_view_at_1280() {
    let world = World::new();
    let harness = complete_list(&world, &standard_services());
    let item = buy_header(&harness, "Item");
    let need = buy_header(&harness, "Need");
    let own = buy_header(&harness, "Own");
    let buy = buy_header(&harness, "Buy");
    let cost = buy_header(&harness, "Cost");
    assert!(need.min.x > item.min.x, "Need is right of Item");
    assert!(own.min.x > need.min.x, "Own is right of Need");
    assert!(buy.min.x > own.min.x, "Buy is right of own");
    assert!(cost.min.x > buy.min.x, "Cost is right of Buy");
    // The Buy list is the rightmost card of the Build page, so its content ends at the window's
    // right edge; the Item header sits at its left edge.
    let panel = Rect::from_min_max(
        egui::pos2(item.min.x, item.min.y),
        egui::pos2(harness.ctx.content_rect().max.x, item.max.y),
    );
    for (name, cell) in [("Need", need), ("Own", own), ("Buy", buy), ("Cost", cost)] {
        assert!(
            cell.min.x >= panel.min.x - 1.0,
            "{name} starts outside the Buy list card: {cell:?} vs {panel:?}"
        );
        assert!(
            cell.max.x <= panel.max.x + 1.0,
            "{name} ends outside the Buy list card: {cell:?} vs {panel:?}"
        );
    }
}

#[test]
fn the_footer_shows_the_totals_at_1600() {
    let world = World::new();
    let mut harness = complete_list_sized(&world, &standard_services(), 1600.0);
    let headers: Vec<Rect> = ["Item", "Need", "Own", "Buy", "Cost"]
        .iter()
        .map(|label| buy_header(&harness, label))
        .collect();
    assert!(
        headers.windows(2).all(|pair| pair[0].min.x < pair[1].min.x),
        "the headers are out of order: {headers:?}"
    );
    for header in &headers {
        assert!(
            header.max.x <= harness.ctx.content_rect().max.x + 1.0,
            "a header ends outside the window: {header:?}"
        );
    }
    assert_eq!(footer_value(&harness, "Volume"), "121.1 m³");
    assert_eq!(footer_value(&harness, "Cost"), "1.4M");
    assert_eq!(footer_value(&harness, "Freight"), "109,915");
    assert_eq!(buy_cost(&mut harness), isk("1,395,936.00"));
    assert_eq!(
        footer_hover_lines(&mut harness, "Freight"),
        vec!["Collateral 1,395,936.00".to_owned()]
    );
}
