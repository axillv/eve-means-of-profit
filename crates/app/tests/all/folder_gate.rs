#![cfg(test)]

//! Pictures of the start-up window for a data folder that cannot be opened, at its real size.

use std::path::PathBuf;

use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use eve_means_of_profit::data_folder::{FolderState, Gate, gate_view};
use eve_means_of_profit::theme::Style;

/// The start box for `folder` in `state`, drawn once the theme's fonts are in.
fn start_box(folder: &str, state: FolderState) -> Harness<'static> {
    // A settings folder path ending in a slash shows the same on every system.
    draw(Gate::new(
        PathBuf::from("/home/pilot/.config/eve-means-of-profit/"),
        PathBuf::from("/home/pilot/.local/share/eve-means-of-profit"),
        PathBuf::from(folder),
        state,
    ))
}

fn draw(gate: Gate) -> Harness<'static> {
    let style = Style::eve_dense();
    let mut ready = false;
    let mut harness = Harness::builder()
        .with_size(vec2(620.0, 260.0))
        .build_ui(move |ui| {
            style.apply(ui.ctx());
            if !std::mem::replace(&mut ready, true) {
                return;
            }
            gate_view(ui, &style, &gate);
        });
    harness.run_steps(2);
    for label in ["Try again", "Choose folder…", "Quit"] {
        assert!(harness.query_by_label(label).is_some(), "{label}");
    }
    harness
}

#[test]
fn the_start_box_for_a_folder_without_app_data() {
    let mut harness = start_box(r"E:\EVE", FolderState::NoData);
    crate::ui::snapshot(&mut harness, "folder-gate-no-data");
}

#[test]
fn the_start_box_for_an_unreadable_pointer() {
    let mut harness = start_box("/home/pilot/eve", FolderState::Unreadable);
    crate::ui::snapshot(&mut harness, "folder-gate-unreadable");
}

#[test]
fn the_start_box_for_data_that_would_not_open() {
    let mut harness = draw(Gate::open_failed(
        PathBuf::from("/home/pilot/.config/eve-means-of-profit/"),
        PathBuf::from("/home/pilot/.local/share/eve-means-of-profit"),
        PathBuf::from(r"E:\EVE"),
        "Made by a newer version. Update the app.".to_owned(),
    ));
    assert!(harness.query_by_label("No files were changed.").is_none());
    crate::ui::snapshot(&mut harness, "folder-gate-open-failed");
}
