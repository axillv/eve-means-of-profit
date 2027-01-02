//! The Display, Data and logs and About sections of the Settings page: the interface size, the
//! height of table rows, the rail's look, how numbers are written, the checks for a new version,
//! the data folder with its backup, log and change-folder window, and what the app is.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use egui::{Align, Color32, Context, Id, Key, Label, Layout, Modifiers, RichText, Ui};
use mop_core::money::Money;
use mop_store::{Density, InterfaceSize, Store};

use crate::Shared;
use crate::data_folder::{self, DestinationCheck, FolderChange};
use crate::kit::cards::{FormRows, dialog_form_card, dialog_width, form_rows, note};
use crate::kit::controls::choices;
use crate::kit::fmt::{self, Separators};
use crate::kit::numbers::{self, NumberStyle};
use crate::kit::{ButtonKind, add_button, add_enabled_button};
use crate::request_new_version_check;
use crate::setup::{number_style, parts};
use crate::status::Notice;
use crate::status::logfile;
use crate::theme::{Style, space, text};

/// The version of the running app.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The owner's codes for buying game time or PLEX at Markee Dragon.
pub const MARKEE_CODES: [&str; 2] = ["MOP", "TYRON"];

/// The owner's Markee Dragon page for EVE.
pub const MARKEE_URL: &str = "https://markeedragon.com/eve/MOP";

/// The owner's EVE sign-up link, whose bonus is 1,000,000 skill points.
pub const REFERRAL_URL: &str =
    "https://www.eveonline.com/signup?invc=3862ab66-7627-401c-8ccc-2b463ab6c7ef";

/// The app's Discord server, for questions, bugs and ideas. The invite never expires.
pub const DISCORD_URL: &str = "https://discord.gg/YTbCbuYGR5";

/// The trademark notice EVE's own website shows, standing for the proprietary notice EVE's developer
/// licence asks for.
pub const TRADEMARK_NOTICE: &str = "EVE Online® and Fenris Creations™ and all related logos and other elements are trademarks of Fenris Creations. ©2026 Fenris Creations. All rights reserved.";

/// The line saying the app is not Fenris Creations'.
pub const NOT_ENDORSED: &str = "EVE Means of Profit is not made or endorsed by Fenris Creations.";

/// The width of the label column on the About card, in points: its labels are the longest.
const ABOUT_LABEL: f32 = 150.0;

/// The width of the Change data folder window, in points.
const FOLDER_DIALOG_WIDTH: f32 = 660.0;
/// The label column of the Change data folder rows, in points.
const FOLDER_LABEL: f32 = 120.0;
/// The muted text in the New folder row while no folder is chosen.
const NO_FOLDER_CHOSEN: &str = "No folder chosen";
/// The error in the Change data folder window when the app's own folder cannot be found.
const NEXT_TO_APP_FAILED: &str = "Could not find the app's folder.";
/// The error when the chosen folder cannot be written to or created.
const UNWRITABLE_NOTICE: &str = "Could not write to that folder. Choose another folder.";
/// What a move does to the data folder.
const MOVES_ALL: &str = "Everything in the data folder";
/// What using an existing data folder does to it.
const MOVES_NONE: &str = "Nothing is moved";
/// The footer note for a move.
const RESTART_AFTER_MOVE: &str = "The app restarts after the move";
/// The footer note for using an existing data folder.
const RESTART_AND_USE: &str = "The app restarts and uses that folder";

/// Put in the egui context's temporary memory to answer the folder picker in a test instead of
/// opening the native picker. The first read removes it; `None` stands for cancelling the picker.
#[derive(Debug, Clone, Default)]
pub struct StubPickFolder(pub Option<PathBuf>);

/// Put in the egui context's temporary memory by the Change data folder tests to answer the
/// `Next to the app` button. The first read removes it; `None` stands for no folder found.
#[cfg(test)]
#[derive(Debug, Clone, Default)]
struct StubNextToApp(Option<PathBuf>);

/// What the Display and Data and logs sections keep between frames.
#[derive(Debug, Default)]
pub(crate) struct Panel {
    /// Whether the app checks for a new version at start, once it has been read.
    check_at_start: Option<bool>,
    /// The Change data folder window while it is open.
    folder_dialog: Option<FolderDialog>,
}

/// The Change data folder window's state: the chosen folder, what was found there when it was
/// chosen, and an action error.
#[derive(Debug, Default)]
struct FolderDialog {
    chosen: Option<PathBuf>,
    ready: Readiness,
    error: Option<String>,
}

impl Panel {
    /// Reads the saved choices again the next time the section draws and closes the Change data
    /// folder window.
    pub(crate) fn refresh(&mut self) {
        self.check_at_start = None;
        self.folder_dialog = None;
    }
}

/// Draws the Display section. Every choice is saved as soon as it is made.
pub(crate) fn show(panel: &mut Panel, ui: &mut Ui, cx: &mut Shared) {
    let style = cx.style;
    dialog_form_card(ui, &style, "Display", |rows| display_rows(rows, cx));
    ui.add_space(space::M);
    dialog_form_card(ui, &style, "Numbers", |rows| number_rows(rows, cx));
    ui.add_space(space::M);
    dialog_form_card(ui, &style, "Updates", |rows| update_rows(panel, rows, cx));
}

/// Draws the Data and logs section: the data folder with its backup and log, and the Change data
/// folder window while it is open.
pub(crate) fn show_data_logs(panel: &mut Panel, ui: &mut Ui, cx: &mut Shared) {
    let style = cx.style;
    dialog_form_card(ui, &style, "Data and logs", |rows| {
        data_rows(panel, rows, cx);
    });
    if panel.folder_dialog.is_some() {
        show_folder_dialog(panel, ui, cx);
    }
}

/// One row of choices. Returns the choice the player picked, when it is not the current one.
fn choice_row<T: Copy + PartialEq>(
    rows: &mut FormRows<'_>,
    style: &Style,
    label: &str,
    options: &[(T, String)],
    current: T,
) -> Option<T> {
    let labels: Vec<&str> = options.iter().map(|(_, words)| words.as_str()).collect();
    let selected = options
        .iter()
        .position(|(option, _)| *option == current)
        .unwrap_or(options.len());
    let mut picked = None;
    rows.narrow(label, |ui| {
        picked = choices(ui, style, &labels, selected)
            .filter(|index| *index != selected)
            .and_then(|index| options.get(index))
            .map(|(option, _)| *option);
    });
    picked
}

/// The interface size, the height of table rows and the look of the rail.
fn display_rows(rows: &mut FormRows<'_>, cx: &mut Shared) {
    let style = cx.style;
    let size = zoomed_size(rows.ui().ctx().zoom_factor());
    let sizes = InterfaceSize::ALL.map(|size| (size, size_label(size)));
    if let Some(size) = choice_row(rows, &style, "Interface size", &sizes, size)
        && cx.change_settings(|settings| settings.interface_size = size)
    {
        rows.ui()
            .ctx()
            .set_zoom_factor(f32::from(size.percent()) / 100.0);
    }
    let densities = [Density::Sparse, Density::Normal, Density::Dense]
        .map(|density| (density, density_label(density).to_owned()));
    if let Some(density) = choice_row(rows, &style, "Rows", &densities, cx.density)
        && cx.change_settings(|settings| settings.density = density)
    {
        cx.density = density;
    }
    let rails = [(false, "Labels".to_owned()), (true, "Icons".to_owned())];
    if let Some(icons) = choice_row(rows, &style, "Rail", &rails, cx.rail_icons_only)
        && cx.change_settings(|settings| settings.rail_icons_only = icons)
    {
        cx.rail_icons_only = icons;
    }
}

/// How every number is written. Whether numbers may be shortened is saved with it, and gets its own
/// row once the pages follow it.
fn number_rows(rows: &mut FormRows<'_>, cx: &mut Shared) {
    let style = cx.style;
    let ctx = rows.ui().ctx().clone();
    let now = numbers::style(&ctx);
    let sample = Money::from_ten_thousandths(12_345_600);
    let separators = [
        Separators::CommaDot,
        Separators::DotComma,
        Separators::SpaceComma,
    ]
    .map(|separators| (separators, fmt::isk(sample, separators)));
    if let Some(separators) = choice_row(rows, &style, "Separators", &separators, now.separators) {
        number_style::choose(cx, &ctx, NumberStyle { separators, ..now });
    }
}

/// The check for a new version, and whether the app keeps refreshing while it is open.
fn update_rows(panel: &mut Panel, rows: &mut FormRows<'_>, cx: &mut Shared) {
    let style = cx.style;
    let at_start = *panel
        .check_at_start
        .get_or_insert_with(|| new_version_check_at_start(cx));
    rows.narrow("Version check", |ui| {
        if parts::check(ui, &style, "Check at start", "At start", at_start) {
            let value = if at_start { "0" } else { "1" };
            match cx.store.set_setting("new_version_check", value) {
                Ok(()) => panel.check_at_start = Some(!at_start),
                Err(error) => cx.notices.push(Notice::error(format!(
                    "Could not save the settings: {error}"
                ))),
            }
        }
        parts::from_right(ui, |ui| {
            if parts::small(ui, &style, "Check now") {
                request_new_version_check(ui.ctx());
            }
        });
    });
    rows.narrow("Auto refresh", |ui| {
        let keep = cx.refresh_while_open;
        if parts::check(ui, &style, "Auto refresh", "On", keep) && cx.save_refresh_while_open(!keep)
        {
            cx.refresh_while_open = !keep;
        }
    });
}

/// The data folder, the backup and the log, each with its buttons at the right.
fn data_rows(panel: &mut Panel, rows: &mut FormRows<'_>, cx: &mut Shared) {
    let style = cx.style;
    let data_dir = cx.data_dir.clone();
    rows.narrow("Data folder", |ui| {
        parts::from_right(ui, |ui| {
            if parts::small(ui, &style, "Change folder") {
                panel
                    .folder_dialog
                    .get_or_insert_with(FolderDialog::default);
            }
            if parts::small(ui, &style, "Open folder")
                && let Err(error) = open_folder(ui.ctx(), &data_dir)
            {
                cx.notices.push(Notice::error(format!(
                    "Could not open the data folder: {error}"
                )));
            }
            if parts::small(ui, &style, "Copy path") {
                ui.ctx().copy_text(data_dir.display().to_string());
            }
            let folder = crate::shown_path_or(ui, || shown_folder(&data_dir));
            cut_text(ui, &folder, style.text);
        });
    });
    rows.narrow("Backup", |ui| {
        parts::from_right(ui, |ui| {
            if parts::small(ui, &style, "Save backup") {
                let name = backup_name((cx.clock)());
                if let Some(path) = rfd::FileDialog::new()
                    .set_file_name(name)
                    .add_filter("Database", &["sqlite"])
                    .save_file()
                {
                    let notice = save_backup_to(&cx.store, &path);
                    cx.notices.push(notice);
                }
            }
            cut_text(ui, "Hubs, settings, wallet and price history", style.mute);
        });
    });
    rows.narrow("Log", |ui| {
        parts::from_right(ui, |ui| {
            if parts::small(ui, &style, "Open log folder")
                && let Err(error) = open_log_folder(ui.ctx(), &data_dir)
            {
                cx.notices.push(Notice::error(format!(
                    "Could not open the log folder: {error}"
                )));
            }
            if parts::small(ui, &style, "Save log file")
                && let Some(path) = rfd::FileDialog::new()
                    .set_file_name("eve-means-of-profit-log.txt")
                    .save_file()
            {
                let notice = save_log_to(&data_dir, &path);
                cx.notices.push(notice);
            }
            if parts::small(ui, &style, "Copy log") {
                let text = logfile::kept_text(&data_dir);
                if let Ok(text) = &text
                    && !text.is_empty()
                {
                    ui.ctx().copy_text(text.clone());
                }
                cx.notices.push(copy_log_notice(&text));
            }
            cut_text(ui, "Holds no logins", style.mute);
        });
    });
}

/// How the chosen folder will be used once it is validated.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum Readiness {
    #[default]
    None,
    Refused(String),
    Move,
    UseExisting,
}

/// Validates `chosen` against `current` and checks the app could write there without creating it.
fn readiness(current: &Path, chosen: Option<&Path>) -> Readiness {
    let Some(chosen) = chosen else {
        return Readiness::None;
    };
    let destination = match data_folder::check_destination(current, chosen) {
        DestinationCheck::Refused(text) => return Readiness::Refused(text),
        DestinationCheck::Move => Readiness::Move,
        DestinationCheck::UseExisting => Readiness::UseExisting,
    };
    if data_folder::check_destination_writable(chosen).is_err() {
        return Readiness::Refused(UNWRITABLE_NOTICE.to_owned());
    }
    destination
}

/// What the player pressed in the Change data folder window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DialogAction {
    None,
    ChooseFolder,
    NextToApp,
    Cancel,
    Confirm,
}

/// Draws the body rows of the Change data folder window and records a row button press.
fn draw_folder_dialog_body(
    ui: &mut Ui,
    style: &Style,
    current: &Path,
    chosen: Option<&Path>,
    ready: &Readiness,
    error: Option<&str>,
    body_action: &mut DialogAction,
) {
    let moves = match ready {
        Readiness::UseExisting => MOVES_NONE,
        Readiness::None | Readiness::Move | Readiness::Refused(_) => MOVES_ALL,
    };
    form_rows(ui, style, |rows| {
        rows.at("Current folder", FOLDER_LABEL, |ui| {
            let folder = crate::shown_path_or(ui, || shown_folder(current));
            cut_text(ui, &folder, style.mute);
        });
        rows.at("New folder", FOLDER_LABEL, |ui| {
            parts::from_right(ui, |ui| {
                if parts::small(ui, style, "Next to the app") {
                    *body_action = DialogAction::NextToApp;
                }
                if parts::small(ui, style, "Choose folder…") {
                    *body_action = DialogAction::ChooseFolder;
                }
                match chosen {
                    Some(path) => cut_text(ui, &path.display().to_string(), style.text),
                    None => cut_text(ui, NO_FOLDER_CHOSEN, style.mute),
                }
            });
        });
        rows.at("Moves", FOLDER_LABEL, |ui| {
            parts::mute(ui, style, moves);
        });
    });
    if let Some(error) = error {
        ui.add_space(space::S);
        ui.horizontal(|ui| {
            ui.add_space(space::L);
            ui.add(
                Label::new(
                    RichText::new(error)
                        .font(text::BODY.font())
                        .color(style.neg),
                )
                .wrap(),
            );
        });
    }
}

/// Draws the Change data folder window and applies the button the player pressed.
fn show_folder_dialog(panel: &mut Panel, ui: &mut Ui, cx: &mut Shared) {
    let style = cx.style;
    let Some(dialog) = panel.folder_dialog.as_ref() else {
        return;
    };
    if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
        panel.folder_dialog = None;
        return;
    }
    let current = cx.data_dir.clone();
    let chosen = dialog.chosen.clone();
    let ready = dialog.ready.clone();
    let error = dialog.error.clone().or_else(|| match &ready {
        Readiness::Refused(text) => Some(text.clone()),
        Readiness::None | Readiness::Move | Readiness::UseExisting => None,
    });
    let restart = match &ready {
        Readiness::UseExisting => RESTART_AND_USE,
        Readiness::None | Readiness::Move | Readiness::Refused(_) => RESTART_AFTER_MOVE,
    };
    let (primary, can_confirm) = match &ready {
        Readiness::UseExisting => ("Use this folder", true),
        Readiness::Move => ("Move and restart", true),
        Readiness::None | Readiness::Refused(_) => ("Move and restart", false),
    };
    let mut body_action = DialogAction::None;
    let mut footer_action = DialogAction::None;
    let close = dialog_width(
        ui.ctx(),
        &style,
        Id::new("change data folder"),
        "Change data folder",
        FOLDER_DIALOG_WIDTH,
        |ui| {
            draw_folder_dialog_body(
                ui,
                &style,
                &current,
                chosen.as_deref(),
                &ready,
                error.as_deref(),
                &mut body_action,
            );
        },
        |ui| {
            parts::mute(ui, &style, restart);
        },
        |ui| {
            if add_enabled_button(ui, &style, can_confirm, primary, ButtonKind::Primary).clicked() {
                footer_action = DialogAction::Confirm;
            }
            if add_button(ui, &style, "Cancel", ButtonKind::Plain).clicked() {
                footer_action = DialogAction::Cancel;
            }
        },
    );
    let action = if body_action == DialogAction::None {
        footer_action
    } else {
        body_action
    };
    if close || action == DialogAction::Cancel {
        panel.folder_dialog = None;
        return;
    }
    match action {
        DialogAction::ChooseFolder => {
            if let Some(path) = pick_folder(ui.ctx())
                && let Some(dialog) = panel.folder_dialog.as_mut()
            {
                dialog.ready = readiness(&current, Some(&path));
                dialog.chosen = Some(path);
                dialog.error = None;
            }
        }
        DialogAction::NextToApp => {
            let folder = next_to_app_folder(ui.ctx());
            if let Some(dialog) = panel.folder_dialog.as_mut() {
                match folder {
                    Some(path) => {
                        dialog.ready = readiness(&current, Some(&path));
                        dialog.chosen = Some(path);
                        dialog.error = None;
                    }
                    None => {
                        dialog.ready = Readiness::None;
                        dialog.chosen = None;
                        dialog.error = Some(NEXT_TO_APP_FAILED.to_owned());
                    }
                }
            }
        }
        DialogAction::Confirm => {
            confirm_folder_change(panel, &current, chosen.as_deref(), &ready, ui.ctx(), cx);
        }
        DialogAction::Cancel | DialogAction::None => {}
    }
}

/// Writes the pending folder change and asks the app to restart, or shows the write error.
fn confirm_folder_change(
    panel: &mut Panel,
    current: &Path,
    chosen: Option<&Path>,
    ready: &Readiness,
    ctx: &Context,
    cx: &mut Shared,
) {
    let Some(chosen) = chosen else {
        return;
    };
    // The folder may have changed since it was chosen. The window then shows what is there now,
    // and nothing is written until the player confirms that.
    let now = readiness(current, Some(chosen));
    if now != *ready {
        if let Some(dialog) = panel.folder_dialog.as_mut() {
            dialog.ready = now;
            dialog.error = None;
        }
        return;
    }
    let change = match ready {
        Readiness::Move => FolderChange::Move {
            from: current.to_path_buf(),
            to: chosen.to_path_buf(),
        },
        Readiness::UseExisting => FolderChange::Use {
            to: chosen.to_path_buf(),
        },
        Readiness::None | Readiness::Refused(_) => return,
    };
    match data_folder::write_change(&cx.config_dir, &change) {
        Ok(()) => {
            panel.folder_dialog = None;
            crate::request_folder_restart(ctx);
        }
        Err(error) => {
            let text = format!("Could not save the folder change: {error}");
            cx.notices.push(Notice::error(text.clone()));
            if let Some(dialog) = panel.folder_dialog.as_mut() {
                dialog.error = Some(text);
            }
        }
    }
}

/// Asks for a folder with the native picker, or with [`StubPickFolder`] in a test.
fn pick_folder(ctx: &Context) -> Option<PathBuf> {
    if let Some(stub) = ctx.data_mut(|data| data.remove_temp::<StubPickFolder>(Id::NULL)) {
        return stub.0;
    }
    rfd::FileDialog::new().pick_folder()
}

/// The folder beside the app, or with [`StubNextToApp`] in a unit test.
#[cfg(not(test))]
fn next_to_app_folder(_ctx: &Context) -> Option<PathBuf> {
    data_folder::next_to_app()
}

/// The folder beside the app, or with [`StubNextToApp`] in a unit test.
#[cfg(test)]
fn next_to_app_folder(ctx: &Context) -> Option<PathBuf> {
    if let Some(stub) = ctx.data_mut(|data| data.remove_temp::<StubNextToApp>(Id::NULL)) {
        return stub.0;
    }
    data_folder::next_to_app()
}

/// A text at the left of what a row has left beside its buttons, cut with an ellipsis when it does
/// not fit; the whole text then shows on hover.
fn cut_text(ui: &mut Ui, words: &str, color: Color32) {
    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
        ui.add(Label::new(RichText::new(words).font(text::BODY.font()).color(color)).truncate());
    });
}

/// The data folder as the row shows it: the player's home folder as `~`.
fn shown_folder(data_dir: &Path) -> String {
    let home = std::env::home_dir();
    under_home(data_dir, home.as_deref())
}

fn under_home(folder: &Path, home: Option<&Path>) -> String {
    home.filter(|home| !home.as_os_str().is_empty())
        .and_then(|home| folder.strip_prefix(home).ok())
        .map_or_else(
            || folder.display().to_string(),
            |rest| Path::new("~").join(rest).display().to_string(),
        )
}

/// Draws the About section: the version, the owner's Markee Dragon codes with their Copy buttons,
/// the EVE sign-up link, and the notices the game's maker asks the app to show.
pub(crate) fn show_about(ui: &mut Ui, style: &Style) {
    dialog_form_card(ui, style, "About", |rows| {
        rows.at("Version", ABOUT_LABEL, |ui| {
            parts::value(ui, style, VERSION);
        });
        rows.at("Markee Dragon code", ABOUT_LABEL, |ui| {
            ui.spacing_mut().item_spacing.x = space::M;
            for code in MARKEE_CODES {
                ui.label(
                    RichText::new(code)
                        .font(
                            text::Text {
                                semibold: true,
                                ..text::BODY
                            }
                            .font(),
                        )
                        .color(style.text),
                )
                .on_hover_text("For game time and PLEX at Markee Dragon.");
                if parts::small(ui, style, "Copy") {
                    ui.ctx().copy_text(code.to_owned());
                }
            }
            parts::link(ui, style, "markeedragon.com/eve/MOP", MARKEE_URL);
        });
        rows.at("EVE sign-up", ABOUT_LABEL, |ui| {
            ui.spacing_mut().item_spacing.x = space::M;
            parts::link(ui, style, "Sign up for EVE Online", REFERRAL_URL);
            parts::mute(ui, style, "1,000,000 bonus SP");
        });
        rows.at("Discord", ABOUT_LABEL, |ui| {
            ui.spacing_mut().item_spacing.x = space::M;
            parts::link(ui, style, "discord.gg/YTbCbuYGR5", DISCORD_URL);
            parts::mute(ui, style, "Questions, bugs and ideas");
        });
        note(rows.ui(), style, &[TRADEMARK_NOTICE, NOT_ENDORSED]);
    });
}

/// Whether the app checks for a new version at start: on unless the saved value is `"0"`. A failed
/// read counts as on, as the start-up check does.
fn new_version_check_at_start(cx: &Shared) -> bool {
    cx.store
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

/// Opens a folder in the system's file manager.
pub type FolderOpener = Arc<dyn Fn(&Path) -> Result<(), String> + Send + Sync>;

#[derive(Clone)]
struct FolderOpenerSlot(FolderOpener);

/// Test hook: replaces the file manager for the app that owns `ctx`.
pub fn set_folder_opener(ctx: &Context, opener: FolderOpener) {
    ctx.data_mut(|data| data.insert_temp(Id::new("folder-opener"), FolderOpenerSlot(opener)));
}

fn folder_opener(ctx: &Context) -> FolderOpener {
    ctx.data(|data| data.get_temp::<FolderOpenerSlot>(Id::new("folder-opener")))
        .map_or_else(
            || -> FolderOpener { Arc::new(open_in_file_manager) },
            |slot| slot.0,
        )
}

/// Opens `folder` with the hooked opener, or with the file manager when no hook is set.
fn open_folder(ctx: &Context, folder: &Path) -> Result<(), String> {
    folder_opener(ctx)(folder)
}

/// Opens the log folder in the system's file manager, creating it first when it is missing.
pub(crate) fn open_log_folder(ctx: &Context, data_dir: &Path) -> Result<(), String> {
    let folder = logfile::folder(data_dir);
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    open_folder(ctx, &folder)
}

/// Starts the platform's file manager on `folder` without waiting for it: `explorer` reports
/// failure even when it opened the folder, so its exit is never read.
fn open_in_file_manager(folder: &Path) -> Result<(), String> {
    let mut command = if cfg!(target_os = "macos") {
        Command::new("open")
    } else if cfg!(target_os = "windows") {
        Command::new("explorer")
    } else {
        Command::new("xdg-open")
    };
    command
        .arg(folder)
        .spawn()
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// The name a backup saved now is offered with: the database's name and today's date.
fn backup_name(now: i64) -> String {
    let stamp = logfile::utc(now);
    let date = stamp.split(' ').next().unwrap_or(&stamp);
    format!("eve-means-of-profit-backup-{date}.sqlite")
}

/// The notice the `Copy log` button shows: the text was copied, there was nothing to copy, or
/// the log could not be read.
fn copy_log_notice(text: &io::Result<String>) -> Notice {
    match text {
        Ok(text) if !text.is_empty() => {
            Notice::info("Copied the log of the last starts. Paste it into your message.")
        }
        Ok(_) => Notice::info("The log is empty."),
        Err(error) => Notice::error(format!("Could not read the log: {error}")),
    }
}

/// Writes the kept starts' text to `to`, as the `Save log file…` button does.
fn save_log_to(data_dir: &Path, to: &Path) -> Notice {
    let text = match logfile::kept_text(data_dir) {
        Ok(text) => text,
        Err(error) => return Notice::error(format!("Could not save the log: {error}")),
    };
    match std::fs::write(to, text) {
        Ok(()) => Notice::info(format!("Saved the log to {}.", to.display())),
        Err(error) => Notice::error(format!("Could not save the log: {error}")),
    }
}

/// Writes a complete copy of the database to `to`, as the `Save backup…` button does.
fn save_backup_to(store: &Store, to: &Path) -> Notice {
    match store.save_copy(to) {
        Ok(()) => Notice::info(format!("Saved a backup to {}.", to.display())),
        Err(error) => Notice::error(format!("Could not save the backup: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    use egui::vec2;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use mop_esi::industry::IndustryData;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError};
    use mop_store::{Density, Store};
    use tempfile::TempDir;

    use super::{
        MARKEE_CODES, MARKEE_URL, NEXT_TO_APP_FAILED, NOT_ENDORSED, REFERRAL_URL, StubNextToApp,
        StubPickFolder, TRADEMARK_NOTICE, backup_name, copy_log_notice, save_backup_to,
        save_log_to, show, show_about, show_data_logs, under_home,
    };
    use crate::Shared;
    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
    use crate::data_folder::{self, DestinationCheck, FolderChange};
    use crate::kit::fmt::Separators;
    use crate::kit::numbers::{self, Compact, NumberStyle};
    use crate::selection::Selection;
    use crate::session::{NoEve, Session};
    use crate::setup::number_style;
    use crate::status::Level;
    use crate::theme::Style;
    use crate::worker::Worker;

    const NOW: i64 = 1_765_450_923;

    /// The network, never reached: these tests never start a read.
    struct NoFetch;

    impl Fetch for NoFetch {
        fn get_text(&self, _url: &str) -> Result<String, FetchError> {
            Err(FetchError::Http { status: 503 })
        }

        fn download(
            &self,
            _url: &str,
            _dest: &mut dyn Write,
            _progress: &mut dyn FnMut(u64, Option<u64>) -> ControlFlow<()>,
        ) -> Result<u64, FetchError> {
            Err(FetchError::Http { status: 503 })
        }
    }

    /// A market that never answers: no price is read in these tests.
    struct NoHttp;

    impl BytesHttp for NoHttp {
        fn get_bytes(
            &self,
            _url: &str,
            _if_none_match: Option<&str>,
        ) -> Result<BytesResponse, MarketError> {
            Err(MarketError::Network("not in these tests".to_owned()))
        }
    }

    /// An empty user store with everything a panel reads around it. The clock is fixed at [`NOW`].
    fn shared(dir: &TempDir) -> Shared {
        shared_with(dir.path(), dir.path())
    }

    /// A [`Shared`] whose data and config folders are the given paths.
    fn shared_with(data_dir: &Path, config_dir: &Path) -> Shared {
        Shared {
            sde: None,
            store: Store::open(&data_dir.join("user.sqlite"), NOW)
                .expect("the store opens")
                .store,
            worker: Worker::spawn(egui::Context::default(), Box::new(NoFetch)),
            market: Arc::new(Prices::new(Box::new(NoHttp))),
            plex_http: Arc::new(mop_esi::http::UreqHttp::new()),
            copy_notices: Arc::new(Mutex::new(Vec::new())),
            style: Style::eve_dense(),
            density: Density::Normal,
            rail_icons_only: false,
            refresh_while_open: false,
            data_dir: data_dir.to_path_buf(),
            config_dir: config_dir.to_path_buf(),
            notices: Vec::new(),
            clock: Box::new(|| NOW),
            session: Session::new(Box::new(NoEve)),
            selection: Selection::default(),
            industry: IndustryData::default(),
            claims: ClaimsState::default(),
        }
    }

    fn panel(dir: &TempDir) -> Harness<'static, Shared> {
        let shared = shared(dir);
        let style = shared.style;
        let mut panel = super::Panel::default();
        let mut ready = false;
        Harness::builder()
            .with_size(vec2(860.0, 900.0))
            .build_ui_state(
                move |ui, shared: &mut Shared| {
                    style.apply(ui.ctx());
                    // egui takes the theme's fonts one frame after they are set.
                    if !std::mem::replace(&mut ready, true) {
                        return;
                    }
                    show(&mut panel, ui, shared);
                    show_about(ui, &style);
                },
                shared,
            )
    }

    /// A harness over the Data and logs section with separate data and config folders.
    fn data_panel_in(data_dir: &Path, config_dir: &Path) -> Harness<'static, Shared> {
        let shared = shared_with(data_dir, config_dir);
        let style = shared.style;
        let mut panel = super::Panel::default();
        let mut ready = false;
        Harness::builder()
            .with_size(vec2(900.0, 700.0))
            .build_ui_state(
                move |ui, shared: &mut Shared| {
                    style.apply(ui.ctx());
                    // egui takes the theme's fonts one frame after they are set.
                    if !std::mem::replace(&mut ready, true) {
                        return;
                    }
                    show_data_logs(&mut panel, ui, shared);
                },
                shared,
            )
    }

    /// A temporary data folder and config folder for the Change data folder tests.
    struct DialogTree {
        dir: TempDir,
        data: PathBuf,
        config: PathBuf,
    }

    impl DialogTree {
        fn new() -> Self {
            let dir = TempDir::new().expect("a temporary directory");
            let data = dir.path().join("data");
            let config = dir.path().join("config");
            fs::create_dir_all(&data).expect("the data folder");
            fs::create_dir_all(&config).expect("the config folder");
            Self { dir, data, config }
        }

        fn sibling(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }

        fn harness(&self) -> Harness<'static, Shared> {
            data_panel_in(&self.data, &self.config)
        }
    }

    fn open_change(harness: &mut Harness<'static, Shared>) {
        harness.run_steps(2);
        harness.get_by_label("Change folder").click();
        harness.run_steps(2);
    }

    fn choose(harness: &mut Harness<'static, Shared>, folder: Option<PathBuf>) {
        harness.ctx.data_mut(|data| {
            data.insert_temp(egui::Id::NULL, StubPickFolder(folder));
        });
        harness.get_by_label("Choose folder…").click();
        harness.run_steps(4);
    }

    fn next_to_app(harness: &mut Harness<'static, Shared>, folder: Option<PathBuf>) {
        harness.ctx.data_mut(|data| {
            data.insert_temp(egui::Id::NULL, StubNextToApp(folder));
        });
        harness.get_by_label("Next to the app").click();
        harness.run_steps(4);
    }

    fn shown(harness: &Harness<'_, Shared>, text: &str) -> bool {
        harness.query_all_by_label(text).next().is_some()
    }

    fn disabled(harness: &Harness<'_, Shared>, label: &str) -> bool {
        harness
            .query_all_by_label(label)
            .next()
            .unwrap_or_else(|| panic!("no node labelled {label}"))
            .accesskit_node()
            .is_disabled()
    }

    fn entries(dir: &Path) -> Vec<String> {
        let Ok(read) = fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut names: Vec<String> = read
            .map(|entry| {
                entry
                    .expect("an entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    fn restart_asked(harness: &Harness<'_, Shared>) -> bool {
        harness
            .ctx
            .data(|data| data.get_temp::<bool>(crate::folder_restart_id()))
            .unwrap_or(false)
    }

    #[test]
    fn a_folder_in_the_home_folder_is_shown_with_a_tilde() {
        let home = Path::new("/Users/ana");
        let folder = home.join("Library").join("mop");
        let short = Path::new("~").join("Library").join("mop");
        assert_eq!(under_home(&folder, Some(home)), short.display().to_string());
        assert_eq!(
            under_home(&folder, Some(Path::new("/Users/bo"))),
            folder.display().to_string()
        );
        assert_eq!(under_home(&folder, None), folder.display().to_string());
    }

    #[test]
    fn a_number_style_is_used_at_once_and_saved() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut harness = panel(&dir);
        harness.run_steps(2);
        harness.get_by_label("1.234,56").click();
        harness.run_steps(2);
        assert!(
            harness.query_by_label("Length").is_none(),
            "no row for a choice no page follows"
        );

        let chosen = NumberStyle {
            separators: Separators::DotComma,
            compact: Compact::Auto,
        };
        assert_eq!(numbers::style(&harness.ctx), chosen);
        assert_eq!(
            number_style::load(&harness.state().store).expect("the style reads"),
            Some(chosen)
        );
    }

    #[test]
    fn a_backup_is_named_for_today() {
        assert_eq!(
            backup_name(NOW),
            "eve-means-of-profit-backup-2025-12-11.sqlite"
        );
    }

    #[test]
    fn a_saved_backup_opens_with_the_setting_it_held() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut store = Store::open(&dir.path().join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        store.set_setting("a", "1").expect("the setting saves");
        let to = dir.path().join("backup.sqlite");

        let notice = save_backup_to(&store, &to);

        assert_eq!(notice.level, Level::Notice);
        assert!(
            notice.text.starts_with("Saved a backup to "),
            "{}",
            notice.text
        );
        let reopened = Store::open(&to, NOW).expect("the backup opens").store;
        assert_eq!(
            reopened.setting("a").expect("the setting reads"),
            Some("1".to_owned())
        );
    }

    #[test]
    fn a_backup_into_a_missing_folder_is_reported() {
        let dir = TempDir::new().expect("a temporary directory");
        let store = Store::open(&dir.path().join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        let to = dir.path().join("missing").join("backup.sqlite");

        let notice = save_backup_to(&store, &to);

        assert_eq!(notice.level, Level::Error);
        assert!(
            notice.text.starts_with("Could not save the backup: "),
            "{}",
            notice.text
        );
    }

    #[test]
    fn the_log_is_written_out() {
        let dir = TempDir::new().expect("a temporary directory");
        let folder = dir.path().join("logs");
        fs::create_dir_all(&folder).expect("the logs folder");
        fs::write(folder.join("start-100.log"), "hello").expect("the log");
        let to = dir.path().join("log.txt");

        let notice = save_log_to(dir.path(), &to);

        assert_eq!(notice.level, Level::Notice);
        assert_eq!(notice.text, format!("Saved the log to {}.", to.display()));
        let text = fs::read_to_string(&to).expect("the saved log");
        assert!(text.contains("=== start-100.log ==="), "{text}");
        assert!(text.contains("hello"), "{text}");
    }

    #[test]
    fn a_copied_log_is_announced() {
        assert_eq!(
            copy_log_notice(&Ok(String::new())).text,
            "The log is empty."
        );
        assert!(
            copy_log_notice(&Ok("hello".to_owned()))
                .text
                .starts_with("Copied the log"),
            "a non-empty log is copied"
        );
        let failed: std::io::Result<String> = Err(std::io::Error::other("no"));
        let notice = copy_log_notice(&failed);
        assert_eq!(notice.level, Level::Error);
        assert!(
            notice.text.starts_with("Could not read the log: "),
            "{}",
            notice.text
        );
    }

    #[test]
    fn the_panel_offers_the_data_buttons_and_an_empty_log_says_so() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut harness = data_panel_in(dir.path(), dir.path());
        harness.run_steps(2);
        for label in [
            "Copy path",
            "Open folder",
            "Change folder",
            "Save backup",
            "Copy log",
            "Save log file",
            "Open log folder",
        ] {
            assert!(
                harness.query_by_label(label).is_some(),
                "{label} is missing"
            );
        }
        assert!(
            harness.query_by_label("Holds no logins").is_some(),
            "the log line is missing"
        );

        harness.get_by_label("Copy log").click();
        harness.run_steps(2);

        assert!(
            harness
                .state()
                .notices
                .iter()
                .any(|notice| notice.text.contains("The log is empty.")),
            "{:?}",
            harness.state().notices
        );
    }

    /// Replaces the file manager with one that records each folder it is asked to open.
    fn recording_opener(harness: &Harness<'_, Shared>) -> Arc<Mutex<Vec<PathBuf>>> {
        let opened = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&opened);
        super::set_folder_opener(
            &harness.ctx,
            Arc::new(move |folder: &Path| {
                seen.lock()
                    .expect("the recorded folders")
                    .push(folder.to_path_buf());
                Ok(())
            }),
        );
        opened
    }

    #[test]
    fn open_log_folder_follows_a_moved_data_folder() {
        let dir = TempDir::new().expect("a temporary directory");
        let config = dir.path().join("config");
        let old = dir.path().join("old");
        let new = dir.path().join("new");
        fs::create_dir_all(old.join("logs")).expect("the old log folder");
        fs::write(old.join("logs").join("start-100.log"), "old start").expect("an old log");
        drop(Store::open(&old.join("user.sqlite"), 0).expect("a database"));
        data_folder::write_pointer(&config, &old).expect("pointer");
        let change = FolderChange::Move {
            from: old,
            to: new.clone(),
        };
        data_folder::write_change(&config, &change).expect("pending");
        let start = data_folder::prepare_start(&config, &dir.path().join("default"));
        let data_folder::Start::Open { data_dir, .. } = start else {
            panic!("the moved folder opens: {start:?}");
        };
        let mut harness = data_panel_in(&data_dir, &config);
        harness.run_steps(2);
        let opened = recording_opener(&harness);

        harness.get_by_label("Open log folder").click();
        harness.run_steps(2);

        assert_eq!(
            *opened.lock().expect("the recorded folders"),
            vec![new.join("logs")]
        );
        assert_eq!(
            fs::read_to_string(new.join("logs").join("start-100.log")).expect("the moved log"),
            "old start"
        );
    }

    #[test]
    fn open_log_folder_creates_a_missing_log_folder_and_opens_it() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut harness = data_panel_in(dir.path(), dir.path());
        harness.run_steps(2);
        let opened = recording_opener(&harness);

        harness.get_by_label("Open log folder").click();
        harness.run_steps(2);

        assert_eq!(
            *opened.lock().expect("the recorded folders"),
            vec![dir.path().join("logs")]
        );
        assert!(
            dir.path().join("logs").is_dir(),
            "the log folder is created"
        );
        assert!(
            harness.state().notices.is_empty(),
            "{:?}",
            harness.state().notices
        );
    }

    #[test]
    fn open_folder_opens_the_data_folder() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut harness = data_panel_in(dir.path(), dir.path());
        harness.run_steps(2);
        let opened = recording_opener(&harness);

        harness.get_by_label("Open folder").click();
        harness.run_steps(2);

        assert_eq!(
            *opened.lock().expect("the recorded folders"),
            vec![dir.path().to_path_buf()]
        );
    }

    #[test]
    fn a_failing_file_manager_is_reported_for_the_log_folder() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut harness = data_panel_in(dir.path(), dir.path());
        harness.run_steps(2);
        super::set_folder_opener(
            &harness.ctx,
            Arc::new(|_: &Path| Err("no file manager".to_owned())),
        );

        harness.get_by_label("Open log folder").click();
        harness.run_steps(2);

        let notices = &harness.state().notices;
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert_eq!(notices[0].level, Level::Error);
        assert_eq!(
            notices[0].text,
            "Could not open the log folder: no file manager"
        );
    }

    #[test]
    fn a_file_named_logs_is_reported_and_nothing_is_opened() {
        let dir = TempDir::new().expect("a temporary directory");
        fs::write(dir.path().join("logs"), "not a folder").expect("the file");
        let mut harness = data_panel_in(dir.path(), dir.path());
        harness.run_steps(2);
        let opened = recording_opener(&harness);

        harness.get_by_label("Open log folder").click();
        harness.run_steps(2);

        assert!(opened.lock().expect("the recorded folders").is_empty());
        let notices = &harness.state().notices;
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert_eq!(notices[0].level, Level::Error);
        assert!(
            notices[0]
                .text
                .starts_with("Could not open the log folder: "),
            "{}",
            notices[0].text
        );
    }

    /// The text the clipboard was last given, if any.
    fn copied_text(harness: &Harness<'_, Shared>) -> Option<String> {
        harness
            .output()
            .platform_output
            .commands
            .iter()
            .rev()
            .find_map(|command| {
                if let egui::OutputCommand::CopyText(text) = command {
                    Some(text.clone())
                } else {
                    None
                }
            })
    }

    #[test]
    fn the_about_texts_are_the_owner_s_codes_and_fenris_s_wording() {
        assert_eq!(MARKEE_CODES, ["MOP", "TYRON"]);
        assert_eq!(MARKEE_URL, "https://markeedragon.com/eve/MOP");
        assert_eq!(
            REFERRAL_URL,
            "https://www.eveonline.com/signup?invc=3862ab66-7627-401c-8ccc-2b463ab6c7ef"
        );
        assert_eq!(super::DISCORD_URL, "https://discord.gg/YTbCbuYGR5");
        assert_eq!(
            TRADEMARK_NOTICE,
            "EVE Online® and Fenris Creations™ and all related logos and other elements are \
             trademarks of Fenris Creations. ©2026 Fenris Creations. All rights reserved."
        );
        assert_eq!(
            NOT_ENDORSED,
            "EVE Means of Profit is not made or endorsed by Fenris Creations."
        );
    }

    #[test]
    fn the_about_block_shows_the_codes_the_links_and_the_notice() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut harness = panel(&dir);
        harness.run_steps(2);

        for label in [
            "About",
            "MOP",
            "TYRON",
            "Version",
            super::VERSION,
            "Markee Dragon code",
            "markeedragon.com/eve/MOP",
            "EVE sign-up",
            "Sign up for EVE Online",
            "1,000,000 bonus SP",
            "Discord",
            "discord.gg/YTbCbuYGR5",
        ] {
            assert!(
                harness.query_by_label(label).is_some(),
                "{label} is missing"
            );
        }
        for text in [TRADEMARK_NOTICE, NOT_ENDORSED] {
            assert!(
                harness.query_all_by_label_contains(text).next().is_some(),
                "{text} is missing"
            );
        }

        assert_eq!(
            harness.query_all_by_label("Copy").count(),
            2,
            "each code has a Copy button"
        );
        harness
            .get_all_by_label("Copy")
            .next()
            .expect("the first Copy button")
            .click();
        harness.run_steps(1);
        assert_eq!(copied_text(&harness).as_deref(), Some("MOP"));
        harness
            .get_all_by_label("Copy")
            .nth(1)
            .expect("the second Copy button")
            .click();
        harness.run_steps(1);
        assert_eq!(copied_text(&harness).as_deref(), Some("TYRON"));
    }

    #[test]
    fn change_folder_opens_the_dialog_with_its_rows_and_buttons() {
        let tree = DialogTree::new();
        let mut harness = tree.harness();
        open_change(&mut harness);

        for label in [
            "Change data folder",
            "Current folder",
            "New folder",
            "Moves",
            "Choose folder…",
            "Next to the app",
            "Cancel",
            "Move and restart",
            "No folder chosen",
            "The app restarts after the move",
            "Everything in the data folder",
        ] {
            assert!(shown(&harness, label), "{label} is missing");
        }
        assert!(shown(&harness, &tree.data.display().to_string()));
        assert!(
            disabled(&harness, "Move and restart"),
            "no folder chosen means no primary action"
        );
        assert_eq!(entries(&tree.config), Vec::<String>::new());
    }

    #[test]
    fn choose_folder_sets_the_path_and_cancelling_the_picker_keeps_it() {
        let tree = DialogTree::new();
        let chosen = tree.sibling("new-data");
        let mut harness = tree.harness();
        open_change(&mut harness);

        choose(&mut harness, Some(chosen.clone()));
        assert!(shown(&harness, &chosen.display().to_string()));
        assert!(!disabled(&harness, "Move and restart"));
        assert!(!chosen.exists(), "validating a new folder creates nothing");
        assert_eq!(entries(&tree.config), Vec::<String>::new());

        choose(&mut harness, None);
        assert!(shown(&harness, &chosen.display().to_string()));
        assert!(!disabled(&harness, "Move and restart"));
        assert_eq!(entries(&tree.config), Vec::<String>::new());
    }

    #[test]
    fn next_to_the_app_sets_its_folder_or_reports_that_it_is_missing() {
        let tree = DialogTree::new();
        let folder = tree.sibling("portable-data");
        let mut harness = tree.harness();
        open_change(&mut harness);

        next_to_app(&mut harness, None);
        assert!(shown(&harness, NEXT_TO_APP_FAILED));
        assert!(disabled(&harness, "Move and restart"));

        next_to_app(&mut harness, Some(folder.clone()));
        assert!(
            !shown(&harness, NEXT_TO_APP_FAILED),
            "the error line clears"
        );
        assert!(shown(&harness, &folder.display().to_string()));
        assert!(!disabled(&harness, "Move and restart"));
        assert!(!folder.exists(), "validating a new folder creates nothing");
    }

    #[test]
    fn the_same_folder_is_refused_and_nothing_is_written() {
        let tree = DialogTree::new();
        let mut harness = tree.harness();
        open_change(&mut harness);

        choose(&mut harness, Some(tree.data.clone()));
        assert!(shown(&harness, data_folder::SAME_FOLDER_NOTICE));
        assert!(disabled(&harness, "Move and restart"));
        assert_eq!(entries(&tree.config), Vec::<String>::new());
        assert!(!data_folder::has_pending(&tree.config));
    }

    #[test]
    fn a_chosen_folder_is_checked_again_only_when_the_change_is_confirmed() {
        let tree = DialogTree::new();
        let chosen = tree.sibling("new-data");
        fs::create_dir_all(&chosen).expect("the chosen folder");
        let mut harness = tree.harness();
        open_change(&mut harness);
        choose(&mut harness, Some(chosen.clone()));

        fs::write(chosen.join("keep.txt"), b"keep").expect("a file arrives");
        harness.run_steps(4);
        assert!(
            !shown(&harness, data_folder::EMPTY_FOLDER_NOTICE),
            "the folder is not read on every frame"
        );

        harness.get_by_label("Move and restart").click();
        harness.run_steps(2);

        assert!(shown(&harness, data_folder::EMPTY_FOLDER_NOTICE));
        assert!(disabled(&harness, "Move and restart"));
        assert!(!data_folder::has_pending(&tree.config));
        assert!(!restart_asked(&harness));
    }

    #[test]
    fn a_non_empty_folder_without_app_data_is_refused() {
        let tree = DialogTree::new();
        let folder = tree.sibling("other");
        fs::create_dir_all(&folder).expect("the other folder");
        fs::write(folder.join("keep.txt"), b"keep").expect("the other file");
        let mut harness = tree.harness();
        open_change(&mut harness);

        choose(&mut harness, Some(folder.clone()));
        assert!(shown(&harness, data_folder::EMPTY_FOLDER_NOTICE));
        assert!(disabled(&harness, "Move and restart"));
        assert_eq!(fs::read(folder.join("keep.txt")).expect("kept"), b"keep");
        assert_eq!(entries(&tree.config), Vec::<String>::new());
    }

    #[test]
    fn an_existing_app_data_folder_uses_it_and_writes_use() {
        let tree = DialogTree::new();
        let folder = tree.sibling("existing-data");
        fs::create_dir_all(&folder).expect("the existing folder");
        fs::write(folder.join("user.sqlite"), b"user").expect("the database");
        let mut harness = tree.harness();
        open_change(&mut harness);

        choose(&mut harness, Some(folder.clone()));
        assert!(shown(&harness, "Use this folder"));
        assert!(!disabled(&harness, "Use this folder"));
        assert!(!shown(&harness, "Move and restart"));
        assert!(shown(&harness, "The app restarts and uses that folder"));
        assert!(shown(&harness, "Nothing is moved"));
        assert_eq!(entries(&tree.config), Vec::<String>::new());
        assert_eq!(entries(&folder), vec!["user.sqlite".to_owned()]);

        harness.get_by_label("Use this folder").click();
        harness.run_steps(2);

        assert!(!shown(&harness, "Use this folder"), "dialog closes");
        assert_eq!(
            data_folder::read_change(&tree.config).expect("the pending change reads"),
            Some(FolderChange::Use { to: folder.clone() })
        );
        assert_eq!(
            entries(&tree.config),
            vec!["data-folder-pending.json".to_owned()]
        );
        assert!(restart_asked(&harness), "the app is asked to restart");
        assert!(!data_folder::pointer_path(&tree.config).exists());
        assert_eq!(entries(&folder), vec!["user.sqlite".to_owned()]);
    }

    #[test]
    fn an_empty_destination_writes_a_move_and_asks_to_restart() {
        let tree = DialogTree::new();
        let chosen = tree.sibling("new-data");
        let mut harness = tree.harness();
        open_change(&mut harness);

        choose(&mut harness, Some(chosen.clone()));
        assert_eq!(
            data_folder::check_destination(&tree.data, &chosen),
            DestinationCheck::Move
        );
        assert!(shown(&harness, "Move and restart"));
        assert!(!disabled(&harness, "Move and restart"));
        assert!(shown(&harness, "The app restarts after the move"));
        assert!(shown(&harness, "Everything in the data folder"));
        assert!(!chosen.exists(), "validation creates nothing");
        assert_eq!(entries(&tree.config), Vec::<String>::new());

        harness.get_by_label("Move and restart").click();
        harness.run_steps(2);

        assert!(!shown(&harness, "Change data folder"), "dialog closes");
        assert_eq!(
            data_folder::read_change(&tree.config).expect("the pending change reads"),
            Some(FolderChange::Move {
                from: tree.data.clone(),
                to: chosen.clone(),
            })
        );
        assert_eq!(
            entries(&tree.config),
            vec!["data-folder-pending.json".to_owned()]
        );
        assert!(!chosen.exists(), "the dialog does not move or create files");
        assert!(restart_asked(&harness), "the app is asked to restart");
        assert!(!data_folder::pointer_path(&tree.config).exists());
    }

    #[test]
    fn cancel_and_close_leave_the_window_with_nothing_written() {
        let tree = DialogTree::new();
        let chosen = tree.sibling("new-data");
        let mut harness = tree.harness();

        open_change(&mut harness);
        choose(&mut harness, Some(chosen.clone()));
        harness.get_by_label("Cancel").click();
        harness.run_steps(2);
        assert!(!shown(&harness, "Change data folder"));
        assert_eq!(entries(&tree.config), Vec::<String>::new());
        assert!(!data_folder::has_pending(&tree.config));
        assert!(!restart_asked(&harness));
        assert!(!chosen.exists());

        open_change(&mut harness);
        choose(&mut harness, Some(chosen.clone()));
        harness.get_by_label("Close").click();
        harness.run_steps(2);
        assert!(!shown(&harness, "Change data folder"));
        assert_eq!(entries(&tree.config), Vec::<String>::new());
        assert!(!data_folder::has_pending(&tree.config));
        assert!(!restart_asked(&harness));
        assert!(!chosen.exists());
    }

    #[test]
    fn a_write_failure_shows_a_notice_and_keeps_the_window_open() {
        let tree = DialogTree::new();
        let blocked = tree.sibling("config-file");
        fs::write(&blocked, b"not a folder").expect("the blocking file");
        let chosen = tree.sibling("new-data");
        let mut harness = data_panel_in(&tree.data, &blocked);
        open_change(&mut harness);
        choose(&mut harness, Some(chosen.clone()));

        harness.get_by_label("Move and restart").click();
        harness.run_steps(2);

        assert!(shown(&harness, "Change data folder"));
        assert!(
            harness.state().notices.iter().any(|notice| {
                notice.level == Level::Error
                    && notice
                        .text
                        .starts_with("Could not save the folder change: ")
            }),
            "{:?}",
            harness.state().notices
        );
        assert!(!restart_asked(&harness));
        assert!(!chosen.exists());
        assert_eq!(
            fs::read(&blocked).expect("the blocking file is untouched"),
            b"not a folder"
        );
    }
}
