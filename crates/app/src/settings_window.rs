//! The Settings page's Display panel: the interface size, the market density and the rail's look
//! (all saved at once), whether to keep refreshing while open, the data folder, the app's version,
//! and whether to check for a new version at start.

use std::path::Path;

use egui::Ui;
use mop_store::{Density, InterfaceSize};

use crate::Shared;
use crate::request_new_version_check;
use crate::status::Notice;

/// The version of the running app.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Draws every Settings control. Choosing an interface size, a density or a rail look saves it at
/// once; the keep-refreshing and new-version-check choices save as soon as they are ticked or
/// unticked.
pub fn show(ui: &mut Ui, shared: &mut Shared, data_dir: &Path) {
    ui.label("Interface size");
    let mut size = zoomed_size(ui.ctx().zoom_factor());
    ui.horizontal(|ui| {
        for choice in InterfaceSize::ALL {
            let picked = ui
                .radio_value(&mut size, choice, size_label(choice))
                .changed();
            if picked {
                ui.ctx()
                    .set_zoom_factor(f32::from(choice.percent()) / 100.0);
                shared.change_settings(|settings| settings.interface_size = choice);
            }
        }
    });
    ui.add_space(8.0);
    ui.label("Density");
    let mut density = shared.density;
    for choice in [Density::Sparse, Density::Normal, Density::Dense] {
        let picked = ui
            .radio_value(&mut density, choice, density_label(choice))
            .changed();
        if picked && shared.change_settings(|settings| settings.density = choice) {
            shared.density = choice;
        }
    }
    ui.add_space(8.0);
    ui.label("Rail");
    let mut icons_only = shared.rail_icons_only;
    for (choice, label) in [(false, "Icons and labels"), (true, "Icons only")] {
        let picked = ui.radio_value(&mut icons_only, choice, label).changed();
        if picked && shared.change_settings(|settings| settings.rail_icons_only = choice) {
            shared.rail_icons_only = choice;
        }
    }
    ui.add_space(8.0);
    ui.label("Refresh");
    let mut keep = shared.refresh_while_open;
    if ui
        .checkbox(&mut keep, "Keep refreshing while open")
        .changed()
        && shared.save_refresh_while_open(keep)
    {
        shared.refresh_while_open = keep;
    }
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.label(format!("Data folder: {}", data_dir.display()));
        if ui.button("Copy path").clicked() {
            ui.ctx().copy_text(data_dir.display().to_string());
        }
    });
    ui.add_space(8.0);
    ui.label(format!("Version {VERSION}"));
    ui.horizontal(|ui| {
        let mut at_start = new_version_check_at_start(shared);
        if ui
            .checkbox(&mut at_start, "Check for a new version at start")
            .changed()
        {
            let value = if at_start { "1" } else { "0" };
            if let Err(error) = shared.store.set_setting("new_version_check", value) {
                shared.notices.push(Notice::error(format!(
                    "Could not save the settings: {error}"
                )));
            }
        }
        if ui.button("Check now").clicked() {
            request_new_version_check(ui.ctx());
        }
    });
}

/// Whether the app checks for a new version at start: on unless the saved value is `"0"`. A failed
/// read counts as on, as the start-up check does.
fn new_version_check_at_start(shared: &Shared) -> bool {
    shared
        .store
        .setting("new_version_check")
        .map(|value| value.as_deref() != Some("0"))
        .unwrap_or(true)
}

/// The interface size whose zoom is `zoom`: the saved size, which the app starts with and Ctrl +
/// and Ctrl − set.
fn zoomed_size(zoom: f32) -> InterfaceSize {
    InterfaceSize::ALL
        .into_iter()
        .find(|size| (f32::from(size.percent()) / 100.0 - zoom).abs() < 0.001)
        .unwrap_or(InterfaceSize::P100)
}

fn size_label(size: InterfaceSize) -> String {
    format!("{}%", size.percent())
}

fn density_label(density: Density) -> &'static str {
    match density {
        Density::Sparse => "Roomy",
        Density::Normal => "Normal",
        Density::Dense => "Dense",
    }
}
