//! The Settings page's Display panel: the interface size, the market density and the rail's look
//! (all saved at once), whether to keep refreshing while open, the data folder, and the app's
//! version.

use std::path::Path;

use egui::Ui;
use mop_store::{Density, InterfaceSize};

use crate::Shared;

/// The version of the running app.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Draws every Settings control. Choosing an interface size, a density or a rail look saves it at
/// once; the keep-refreshing choice saves as soon as it is ticked or unticked.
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
