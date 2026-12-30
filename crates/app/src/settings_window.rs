//! The Display and About sections of the Settings page: the interface size, the height of table
//! rows, the rail's look, how numbers are written, the checks for a new version, the data folder
//! with its backup and log, and what the app is.

use std::io;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use egui::{Align, Color32, Context, Id, Label, Layout, RichText, Ui};
use mop_core::money::Money;
use mop_store::{Density, InterfaceSize, Store};

use crate::Shared;
use crate::kit::cards::{FormRows, dialog_form_card, note};
use crate::kit::controls::choices;
use crate::kit::fmt::{self, Separators};
use crate::kit::numbers::{self, NumberStyle};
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

/// What the Display section keeps between frames.
#[derive(Debug, Default)]
pub(crate) struct Panel {
    /// Whether the app checks for a new version at start, once it has been read.
    check_at_start: Option<bool>,
}

impl Panel {
    /// Reads the saved choices again the next time the section draws.
    pub(crate) fn refresh(&mut self) {
        self.check_at_start = None;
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
    ui.add_space(space::M);
    dialog_form_card(ui, &style, "Data and logs", |rows| data_rows(rows, cx));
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
fn data_rows(rows: &mut FormRows<'_>, cx: &mut Shared) {
    let style = cx.style;
    let data_dir = cx.data_dir.clone();
    rows.narrow("Data folder", |ui| {
        parts::from_right(ui, |ui| {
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
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use egui::vec2;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use mop_esi::industry::IndustryData;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError};
    use mop_store::{Density, Store};
    use tempfile::TempDir;

    use super::{
        MARKEE_CODES, MARKEE_URL, NOT_ENDORSED, REFERRAL_URL, TRADEMARK_NOTICE, backup_name,
        copy_log_notice, save_backup_to, save_log_to, show, show_about, under_home,
    };
    use crate::Shared;
    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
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
        Shared {
            sde: None,
            store: Store::open(&dir.path().join("user.sqlite"), NOW)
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
            data_dir: dir.path().to_path_buf(),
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
        std::fs::create_dir_all(&folder).expect("the logs folder");
        std::fs::write(folder.join("start-100.log"), "hello").expect("the log");
        let to = dir.path().join("log.txt");

        let notice = save_log_to(dir.path(), &to);

        assert_eq!(notice.level, Level::Notice);
        assert_eq!(notice.text, format!("Saved the log to {}.", to.display()));
        let text = std::fs::read_to_string(&to).expect("the saved log");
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
        let mut harness = panel(&dir);
        harness.run_steps(2);
        for label in [
            "Copy path",
            "Open folder",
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
    fn recording_opener(harness: &Harness<'_, Shared>) -> Arc<Mutex<Vec<std::path::PathBuf>>> {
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
    fn open_log_folder_creates_a_missing_log_folder_and_opens_it() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut harness = panel(&dir);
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
        let mut harness = panel(&dir);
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
        let mut harness = panel(&dir);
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
        std::fs::write(dir.path().join("logs"), "not a folder").expect("the file");
        let mut harness = panel(&dir);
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
}
