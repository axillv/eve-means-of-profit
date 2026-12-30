use std::collections::{BTreeMap, BTreeSet};

use super::*;
use eve_means_of_profit::table::layout::{ColumnLayout, Placed};

fn named(ids: &[&'static str]) -> Vec<Column> {
    ids.iter()
        .map(|&id| Column {
            id,
            label: id.to_owned(),
            kind: ColumnKind::Text,
            width: 100.0,
        })
        .collect()
}

fn indices(placed: &[Placed]) -> Vec<usize> {
    placed.iter().map(|placed| placed.index).collect()
}

#[test]
fn default_layout_keeps_columns_as_given() {
    let layout = ColumnLayout::default();
    assert!(layout.is_default());
    assert_eq!(
        layout.placed(&columns(), &[]),
        vec![
            Placed {
                index: 0,
                width: 220.0,
            },
            Placed {
                index: 1,
                width: 80.0,
            },
            Placed {
                index: 2,
                width: 140.0,
            },
        ]
    );
}

#[test]
fn order_skips_unknown_ids_and_counts_repeats_once() {
    let layout = ColumnLayout {
        order: vec![
            "bogus".to_owned(),
            "value".to_owned(),
            "value".to_owned(),
            "item".to_owned(),
            "need".to_owned(),
        ],
        ..ColumnLayout::default()
    };
    assert_eq!(indices(&layout.placed(&columns(), &[])), [2, 0, 1]);
}

#[test]
fn missing_columns_follow_their_predecessor_in_order() {
    let columns = named(&["a", "b", "c", "d"]);
    let layout = ColumnLayout {
        order: vec!["d".to_owned(), "b".to_owned()],
        ..ColumnLayout::default()
    };
    assert_eq!(indices(&layout.placed(&columns, &[])), [0, 3, 1, 2]);
}

#[test]
fn columns_lacking_from_order_land_first_or_in_a_run_in_table_order() {
    let columns = named(&["a", "b", "c", "d", "e"]);
    let layout = ColumnLayout {
        order: vec!["e".to_owned(), "d".to_owned()],
        ..ColumnLayout::default()
    };
    assert_eq!(indices(&layout.placed(&columns, &[])), [0, 1, 2, 4, 3]);
}

#[test]
fn hidden_columns_are_left_out_except_the_first() {
    let columns = columns();
    let layout = ColumnLayout {
        hidden: ["need".to_owned()].into_iter().collect(),
        ..ColumnLayout::default()
    };
    assert_eq!(indices(&layout.placed(&columns, &[])), [0, 2]);
    let all = ColumnLayout {
        hidden: ["item", "need", "value"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        ..ColumnLayout::default()
    };
    assert_eq!(indices(&all.placed(&columns, &[])), [0]);
}

#[test]
fn saved_width_replaces_the_column_width_within_limits() {
    let layout = ColumnLayout {
        widths: [
            ("item".to_owned(), 1305),
            ("need".to_owned(), 100),
            ("value".to_owned(), 50_000),
        ]
        .into_iter()
        .collect(),
        ..ColumnLayout::default()
    };
    let widths: Vec<f32> = layout
        .placed(&columns(), &[])
        .into_iter()
        .map(|placed| placed.width)
        .collect();
    assert_eq!(widths, [130.5, 40.0, 1200.0]);
}

#[test]
fn every_lists_columns_in_order_with_shown_state() {
    let layout = ColumnLayout {
        order: vec!["value".to_owned(), "item".to_owned()],
        hidden: ["need".to_owned()].into_iter().collect(),
        ..ColumnLayout::default()
    };
    assert_eq!(
        layout.every(&columns(), &[]),
        vec![(2, true), (0, true), (1, false)]
    );
}

#[test]
fn move_to_places_before_a_column_or_last() {
    let columns = columns();
    let mut layout = ColumnLayout::default();
    layout.move_to(&columns, "need", Some("item"));
    assert_eq!(layout.order, ["need", "item", "value"]);
    layout.move_to(&columns, "need", None);
    assert_eq!(layout.order, ["item", "value", "need"]);
}

#[test]
fn move_to_writes_hidden_columns_and_keeps_ids_the_table_lacks() {
    let columns = columns();
    let mut layout = ColumnLayout {
        order: vec!["old".to_owned(), "value".to_owned()],
        hidden: ["need".to_owned()].into_iter().collect(),
        ..ColumnLayout::default()
    };
    layout.move_to(&columns, "value", Some("item"));
    assert_eq!(layout.order, ["value", "item", "need", "old"]);
    assert!(layout.hidden.contains("need"));
}

#[test]
fn moving_to_own_place_or_unknown_id_changes_nothing() {
    let columns = columns();
    let mut layout = ColumnLayout::default();
    layout.move_to(&columns, "item", Some("need"));
    assert!(layout.is_default());
    layout.move_to(&columns, "missing", Some("item"));
    assert!(layout.is_default());
    layout.move_to(&columns, "value", Some("missing"));
    assert!(layout.is_default());
    let mut moved = ColumnLayout {
        order: vec!["value".to_owned(), "item".to_owned(), "need".to_owned()],
        ..ColumnLayout::default()
    };
    let before = moved.clone();
    moved.move_to(&columns, "value", Some("item"));
    assert_eq!(moved, before);
    moved.move_to(&columns, "need", Some("need"));
    assert_eq!(moved, before);
}

#[test]
fn moving_a_column_and_moving_it_back_is_default() {
    let columns = columns();
    let mut layout = ColumnLayout::default();
    layout.move_to(&columns, "need", Some("item"));
    assert!(!layout.is_default());
    layout.move_to(&columns, "item", Some("need"));
    assert!(layout.is_default());
    assert!(layout.order.is_empty());
}

#[test]
fn set_width_rounds_to_a_tenth_and_holds_the_limits() {
    let mut layout = ColumnLayout::default();
    layout.set_width("price", 130.5);
    assert_eq!(layout.widths["price"], 1305);
    layout.set_width("price", 130.25);
    assert_eq!(layout.widths["price"], 1303);
    layout.set_width("price", 130.24);
    assert_eq!(layout.widths["price"], 1302);
    layout.set_width("narrow", 5.0);
    assert_eq!(layout.widths["narrow"], 400);
    layout.set_width("wide", 5000.0);
    assert_eq!(layout.widths["wide"], 12_000);
    let mut untouched = ColumnLayout::default();
    untouched.set_width("nan", f32::NAN);
    untouched.set_width("inf", f32::INFINITY);
    untouched.set_width("neg", f32::NEG_INFINITY);
    assert!(untouched.widths.is_empty());
}

#[test]
fn set_shown_hides_and_shows_but_never_hides_the_first_column() {
    let columns = columns();
    let mut layout = ColumnLayout::default();
    layout.set_shown(&columns, "item", false, &[]);
    assert!(layout.hidden.is_empty());
    layout.set_shown(&columns, "need", false, &[]);
    assert!(layout.hidden.contains("need"));
    layout.set_shown(&columns, "need", true, &[]);
    assert!(layout.hidden.is_empty());
}

#[test]
fn reset_returns_to_default() {
    let mut layout = ColumnLayout {
        order: vec!["value".to_owned(), "item".to_owned(), "need".to_owned()],
        hidden: ["need".to_owned()].into_iter().collect(),
        widths: [("item".to_owned(), 2400)].into_iter().collect(),
        ..ColumnLayout::default()
    };
    assert!(!layout.is_default());
    layout.reset();
    assert!(layout.is_default());
    assert_eq!(layout, ColumnLayout::default());
}

#[test]
fn text_of_default_is_empty_and_a_full_layout_round_trips() {
    assert_eq!(ColumnLayout::default().to_text(), "");
    assert_eq!(ColumnLayout::from_text(""), ColumnLayout::default());
    let layout = ColumnLayout {
        order: vec!["item".to_owned(), "price".to_owned()],
        hidden: ["side".to_owned()].into_iter().collect(),
        shown: ["share".to_owned()].into_iter().collect(),
        widths: [("price".to_owned(), 1305), ("item".to_owned(), 2400)]
            .into_iter()
            .collect(),
    };
    let text = layout.to_text();
    assert_eq!(
        text,
        "order=item,price;hidden=side;shown=share;width=item:2400,price:1305"
    );
    assert_eq!(ColumnLayout::from_text(&text), layout);
}

#[test]
fn from_text_skips_malformed_parts_and_keeps_the_rest() {
    let layout = ColumnLayout::from_text(
        "other=1;order=item,a=b,value,,item;hidden=need,side:bad,memo;width=item:abc,need:400,value:12x,item:;badtoken",
    );
    assert_eq!(layout.order, ["item", "value"]);
    assert_eq!(
        layout.hidden,
        ["need", "memo"]
            .into_iter()
            .map(str::to_owned)
            .collect::<BTreeSet<_>>()
    );
    assert_eq!(
        layout.widths,
        [("need".to_owned(), 400)]
            .into_iter()
            .collect::<BTreeMap<_, _>>()
    );
    let held = ColumnLayout::from_text("width=item:99999,narrow:10");
    assert_eq!(held.widths["item"], 12_000);
    assert_eq!(held.widths["narrow"], 400);
}

#[test]
fn from_text_never_panics_on_strange_input() {
    for text in [
        ";",
        "=",
        "order",
        "width=item:",
        "width=item:999999999999999999999999",
        ";;;;",
        "hidden=,,,",
        "order=a:b",
    ] {
        assert!(ColumnLayout::from_text(text).is_default());
    }
}

#[test]
fn to_text_leaves_out_ids_with_marks() {
    let layout = ColumnLayout {
        order: ["item", "a=b", "bad;", "c:d", "e,f", ""]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        hidden: ["side", "x=y", ""].into_iter().map(str::to_owned).collect(),
        widths: [
            ("good".to_owned(), 400),
            ("bad;".to_owned(), 500),
            ("".to_owned(), 600),
        ]
        .into_iter()
        .collect(),
        ..ColumnLayout::default()
    };
    assert_eq!(layout.to_text(), "order=item;hidden=side;width=good:400");
}

#[test]
fn from_hidden_reads_the_older_comma_separated_form() {
    let layout = ColumnLayout::from_hidden("need,value");
    assert_eq!(
        layout.hidden,
        ["need", "value"]
            .into_iter()
            .map(str::to_owned)
            .collect::<BTreeSet<_>>()
    );
    assert!(layout.order.is_empty());
    assert!(layout.widths.is_empty());
    assert!(ColumnLayout::from_hidden("").is_default());
}

#[test]
fn a_column_added_in_the_middle_lands_after_its_predecessor() {
    let old = columns();
    let mut layout = ColumnLayout::default();
    layout.move_to(&old, "value", Some("item"));
    assert_eq!(layout.order, ["value", "item", "need"]);
    let new = named(&["item", "gain", "need", "value"]);
    assert_eq!(indices(&layout.placed(&new, &[])), [3, 0, 1, 2]);
}

#[test]
fn a_saved_text_hiding_every_column_still_draws_the_first() {
    let layout = ColumnLayout::from_text("hidden=item,need,value");
    let columns = columns();
    assert_eq!(
        layout.placed(&columns, &[]),
        vec![Placed {
            index: 0,
            width: 220.0,
        }]
    );
    assert_eq!(
        layout.every(&columns, &[]),
        vec![(0, true), (1, false), (2, false)]
    );
}

#[test]
fn columns_off_by_default_are_shown_only_when_ticked_on() {
    let columns = columns();
    let off = &["need"];
    let layout = ColumnLayout::default();
    assert_eq!(indices(&layout.placed(&columns, off)), [0, 2]);
    assert_eq!(
        layout.every(&columns, off),
        vec![(0, true), (1, false), (2, true)]
    );

    let mut layout = ColumnLayout::default();
    layout.set_shown(&columns, "need", true, off);
    assert_eq!(
        layout.shown,
        ["need"].into_iter().map(str::to_owned).collect()
    );
    assert_eq!(indices(&layout.placed(&columns, off)), [0, 1, 2]);
    assert_eq!(
        layout.every(&columns, off),
        vec![(0, true), (1, true), (2, true)]
    );
    assert_eq!(layout.to_text(), "shown=need");
    assert_eq!(ColumnLayout::from_text("shown=need"), layout);

    layout.set_shown(&columns, "need", false, off);
    assert!(layout.is_default());
    assert_eq!(indices(&layout.placed(&columns, off)), [0, 2]);
}

#[test]
fn a_column_off_by_default_is_never_hidden_or_forced_shown_as_the_first_column() {
    let columns = columns();
    let off = &["item", "need"];
    let mut layout = ColumnLayout::default();
    layout.set_shown(&columns, "need", false, off);
    assert!(!layout.hidden.contains("need"));
    assert!(!layout.shown.contains("need"));
    layout.set_shown(&columns, "item", true, off);
    assert!(!layout.hidden.contains("item"));
    assert_eq!(indices(&layout.placed(&columns, off)), [0, 2]);
}

#[test]
fn reset_clears_the_columns_shown_off_by_default() {
    let columns = columns();
    let off = &["need"];
    let mut layout = ColumnLayout::default();
    layout.set_shown(&columns, "need", true, off);
    layout.set_shown(&columns, "value", false, off);
    layout.set_width("item", 250.0);
    assert!(!layout.is_default());
    layout.reset();
    assert!(layout.is_default());
    assert_eq!(layout, ColumnLayout::default());
    assert_eq!(indices(&layout.placed(&columns, off)), [0, 2]);
}

#[test]
fn a_damaged_shown_part_is_skipped_and_the_rest_is_kept() {
    let layout = ColumnLayout::from_text("shown=need,bad=id,,value;other=1");
    assert_eq!(
        layout.shown,
        ["need", "value"].into_iter().map(str::to_owned).collect()
    );
    assert!(ColumnLayout::from_text("shown=;===;").is_default());
}
