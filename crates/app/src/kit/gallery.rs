//! The kit gallery: every part of the kit drawn once, at its real size, in the app style.
//!
//! The picture it draws is snapshot-tested, so a change to any kit part shows up as a change to
//! one picture the owner can look at, the way they look at the mock-up.

use std::cell::Cell;
use std::rc::Rc;

use egui::{Align, Layout, RichText, Sense, Ui, UiBuilder, vec2};
use egui_kittest::Harness;
use egui_kittest::SnapshotResults;
use egui_kittest::kittest::Queryable;
use egui_phosphor::regular::COPY;
use mop_core::money::Money;

use super::fmt::{self, Separators};
use super::numbers::{self, NumberStyle};
use super::presets::{Choice, Preset, Presets, Unit};
use super::{
    ButtonKind, add_button, add_small_button, cards, controls, frame, login, marks, notes,
    preset_list, presets, tabs,
};
use crate::theme::{Style, height, space, text};

/// The cargo hold's presets: two boxes, a jet can and a freighter, with the DST in force.
fn volume_presets() -> Presets {
    Presets {
        unit: Unit::Volume,
        list: vec![
            Preset {
                name: "BR".to_owned(),
                value: 12_500,
            },
            Preset {
                name: "DST".to_owned(),
                value: 62_500,
            },
            Preset {
                name: "JF".to_owned(),
                value: 360_000,
            },
            Preset {
                name: "Freighter".to_owned(),
                value: 1_127_000,
            },
        ],
        default: 1,
        chosen: Choice::Preset(1),
    }
}

/// `amount` whole ISK as the money type the formats take.
fn whole_isk(amount: i64) -> Money {
    Money::from_ten_thousandths(amount * 10_000)
}

/// Draws one table row: the item on the left, its tag beside it, the price and the sold-a-day
/// rate at the right.
fn item_row(ui: &mut Ui, style: &Style, item: &str, tag: Option<&str>, price: &str, rate: &str) {
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), height::ROW_ROOMY),
        Sense::hover(),
    );
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(rect.shrink2(vec2(space::L, 0.0)))
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.label(
        RichText::new(item)
            .font(text::BODY.font())
            .color(style.text),
    );
    if let Some(tag) = tag {
        marks::tag(&mut row, style, tag, marks::Tone::Warn);
    }
    row.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.label(
            RichText::new(rate)
                .font(text::BODY.font())
                .color(style.mute),
        );
        ui.label(
            RichText::new(price)
                .font(text::BODY.font())
                .color(style.text),
        );
    });
}

/// The page title row: the Markets title with its age, its action and the hub tabs.
fn header(ui: &mut Ui, style: &Style) {
    frame::page_header(
        ui,
        style,
        frame::Header {
            title: "Markets",
            age: Some("Updated 4 min ago"),
            age_stale: false,
            age_hover: None,
            action: Some("Update"),
        },
        |ui| {
            let hubs = [
                tabs::Tab {
                    label: "Amamake",
                    divider_before: false,
                },
                tabs::Tab {
                    label: "Rens",
                    divider_before: false,
                },
                tabs::Tab {
                    label: "Any pair",
                    divider_before: true,
                },
            ];
            tabs::object_tabs(ui, style, &hubs, 0, Some("Hub"));
        },
    );
}

/// The setup card: the hub, its numbers, its one button, and the chips that change it.
fn setup(ui: &mut Ui, style: &Style) {
    let numbers = [
        frame::Pair {
            label: "7d sales",
            value: "186.4M",
            tone: frame::ValueTone::Plain,
        },
        frame::Pair {
            label: "Profit",
            value: "21.3M",
            tone: frame::ValueTone::Good,
        },
        frame::Pair {
            label: "Fees",
            value: "4.1M",
            tone: frame::ValueTone::Plain,
        },
    ];
    cards::setup_card(
        ui,
        style,
        cards::Setup {
            name: "Amamake Keepstar",
            from: Some("from Jita 4-4"),
            numbers: &numbers,
            button: Some("Hub settings"),
        },
        |ui| {
            controls::chip(ui, style, "Buy", "Sell orders", controls::ChipState::Plain);
            controls::chip(ui, style, "Budget", "500M", controls::ChipState::Plain);
            let mut cargo = volume_presets();
            presets::preset_chip(ui, style, "Cargo", &mut cargo);
        },
    );
}

/// The table card: the restock view, its filters, three item rows and the card footer.
fn table(ui: &mut Ui, style: &Style) {
    cards::table_card(
        ui,
        style,
        |ui| {
            tabs::view_tabs(ui, style, &["Restock", "Explore"], 0);
            controls::compact_chip(ui, style, "Stock", "7 days", controls::ChipState::Plain);
            controls::compact_chip(ui, style, "Max", "200M/item", controls::ChipState::Plain);
        },
        |ui| {
            let filters = [("All", 14), ("Buy now", 6), ("Flagged", 4)];
            controls::segments(ui, style, &filters, 0);
        },
        |ui| {
            let sep = Separators::CommaDot;
            item_row(
                ui,
                style,
                "Hobgoblin II",
                Some("Spike"),
                &fmt::isk(whole_isk(1_089_000), sep),
                &fmt::per_day(45.0, sep),
            );
            item_row(
                ui,
                style,
                "Cap Booster 800",
                None,
                &fmt::isk(whole_isk(42_990), sep),
                &fmt::per_day(61.0, sep),
            );
            item_row(
                ui,
                style,
                "Hammerhead II",
                None,
                &fmt::isk(whole_isk(1_620_000), sep),
                &fmt::per_day(6.2, sep),
            );
            let totals = [
                frame::Pair {
                    label: "Items",
                    value: "6",
                    tone: frame::ValueTone::Plain,
                },
                frame::Pair {
                    label: "Volume",
                    value: "2,397 m³",
                    tone: frame::ValueTone::Plain,
                },
                frame::Pair {
                    label: "Cost",
                    value: "239.6M",
                    tone: frame::ValueTone::Plain,
                },
                frame::Pair {
                    label: "Profit",
                    value: "31.2M",
                    tone: frame::ValueTone::Good,
                },
            ];
            frame::footer(ui, style, &totals, Some("Copy multibuy"));
        },
    );
}

/// The one-word states, the tags and the icon button, in one row.
fn mark_row(ui: &mut Ui, style: &Style) {
    ui.horizontal(|ui| {
        for state in [
            marks::State::SoldOut,
            marks::State::Undercut,
            marks::State::Stale,
            marks::State::Expired,
            marks::State::Capped,
            marks::State::Missing,
        ] {
            marks::state(ui, style, state, false);
        }
        marks::tag(ui, style, "Spike", marks::Tone::Warn);
        marks::tag(ui, style, "Dry", marks::Tone::Plain);
        marks::tag(ui, style, "Flooded", marks::Tone::Warn);
        marks::tag(ui, style, "Bid", marks::Tone::Good);
        marks::tag(ui, style, "Hub", marks::Tone::Plain);
        marks::icon_button(ui, style, COPY, "Copy name");
    });
}

/// The three button kinds, the small button and the EVE login button, in one row.
fn button_row(ui: &mut Ui, style: &Style) {
    ui.horizontal(|ui| {
        add_button(ui, style, "Update", ButtonKind::Act);
        add_button(ui, style, "Hub settings", ButtonKind::Plain);
        add_small_button(ui, style, "Retry", ButtonKind::Plain);
        login::eve_login(ui, style);
    });
}

/// The empty card with its error line on the left, the receipt on the right.
fn columns(ui: &mut Ui, style: &Style) {
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(
            vec2(600.0, ui.available_height()),
            Layout::top_down(Align::Min),
            |ui| {
                cards::form_card(ui, style, "Hubs", |ui| {
                    notes::empty(ui, style, "No hubs yet.", Some("Add hub"));
                });
                notes::error_line(ui, style, "Order books failed to load.");
            },
        );
        ui.allocate_ui_with_layout(
            vec2(600.0, ui.available_height()),
            Layout::top_down(Align::Min),
            |ui| {
                let receipt = notes::Receipt {
                    title: "Hobgoblin II",
                    subtitle: Some("To buy"),
                    lines: &[
                        ("Sold/day", "45"),
                        ("Stock", "7 days"),
                        ("Wanted", "315"),
                        ("Listed", "−22"),
                        ("Max", "200M/item −31"),
                    ],
                    total: ("To buy", "262"),
                    source: "Forge sell, ESI, 4 min ago",
                };
                notes::receipt(ui, style, &receipt);
            },
        );
    });
}

/// The presets list and the About card, the two Settings parts of the kit.
fn settings(ui: &mut Ui, style: &Style) {
    let mut cargo = volume_presets();
    preset_list::preset_list(ui, style, "Cargo presets", &mut cargo);
    cards::form_card(ui, style, "About", |ui| {
        cards::form_row(ui, style, "Version", |ui| {
            ui.label(
                RichText::new("0.1.0")
                    .font(text::BODY.font())
                    .color(style.text),
            );
        });
    });
}

/// Draws the whole gallery inside the page frame, top to bottom.
fn gallery(ui: &mut Ui, style: &Style) {
    frame::page(ui, |ui| {
        header(ui, style);
        setup(ui, style);
        table(ui, style);
        mark_row(ui, style);
        button_row(ui, style);
        columns(ui, style);
        settings(ui, style);
    });
}

#[test]
fn the_kit_gallery_matches_its_snapshot() {
    let style = Style::eve_dense();
    // egui takes the theme's fonts one frame after they are set, so the first frame only
    // installs them: the page title and the tabs are set in the bundled semibold face.
    let ready = Rc::new(Cell::new(false));
    let mut harness = Harness::builder()
        .with_size(vec2(1280.0, 900.0))
        .build_ui(move |ui| {
            style.apply(ui.ctx());
            if !ready.replace(true) {
                return;
            }
            numbers::set_style(ui.ctx(), NumberStyle::default());
            gallery(ui, &style);
        });
    harness.run_steps(2);

    for label in [
        "Markets",
        "+ Hub",
        "Amamake Keepstar",
        "Cargo 62,500 m³",
        "Restock",
        "All 14",
        "Copy multibuy",
        "Sold out",
        "Log in with EVE Online",
        "No hubs yet.",
        "Order books failed to load.",
        "Forge sell, ESI, 4 min ago",
        "Cargo presets",
        "0.1.0",
        "Rens",
        "Fees",
        "Cap Booster 800",
        "Bid",
        "Retry",
        "Add hub",
        "Version",
    ] {
        assert!(
            harness.query_all_by_label(label).count() >= 1,
            "the gallery is missing {label:?}"
        );
    }

    let mut results = SnapshotResults::new();
    harness.snapshot("kit-gallery");
    results.extend_harness(&mut harness);
    let failures = results.into_inner();
    assert!(failures.is_empty(), "{failures:?}");
}
