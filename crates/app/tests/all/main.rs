mod assets_table;
mod assets_tree;
mod build;
mod build_stock;
mod build_ui;
mod buy_list;
mod characters;
mod costs;
mod folder_gate;
mod history;
mod invention;
mod item_panel;
mod jobs;
mod kit_rules;
mod names;
mod net_worth;
mod offline;
mod orders;
mod pages;
mod permission_line;
mod reserve;
mod setup;
mod setup_costs;
mod setup_invention;
mod setup_read;
mod setup_rules;
mod setup_structures;
mod shell;
mod stockpile_edit;
mod stockpiles;
mod table;
mod ui;
mod whats_new;

/// Frames [`egui_kittest::Harness::run`] may step to settle. The app's worker thread asks for a
/// repaint as each background job ends, and that request can land on the last of the four frames
/// `run` allows by default; a few more frames let it settle.
pub(crate) const SETTLE_STEPS: u64 = 16;
