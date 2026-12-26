//! The Settings page's Display panel: the interface size, the market density and the rail's look
//! (all saved at once), whether to keep refreshing while open, the data folder, the app's version,
//! whether to check for a new version at start, and the About block.

use std::io;
use std::path::Path;
use std::process::Command;

use egui::{Label, RichText, TextStyle, TextWrapMode, Ui, WidgetText};
use mop_store::{Density, InterfaceSize, Store};

use crate::Shared;
use crate::request_new_version_check;
use crate::status::Notice;
use crate::status::logfile;

/// The version of the running app.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The owner's codes for buying game time or PLEX at Markee Dragon.
pub const MARKEE_CODES: [&str; 2] = ["MOP", "TYRON"];

/// The owner's Markee Dragon page for EVE.
pub const MARKEE_URL: &str = "https://markeedragon.com/eve/MOP";

/// The owner's EVE sign-up link, whose bonus is 1,000,000 skill points.
pub const REFERRAL_URL: &str =
    "https://www.eveonline.com/signup?invc=3862ab66-7627-401c-8ccc-2b463ab6c7ef";

/// The trademark notice EVE's own website shows, standing for the proprietary notice EVE's developer
/// licence asks for.
pub const TRADEMARK_NOTICE: &str = "EVE Online® and Fenris Creations™ and all related logos and other elements are trademarks of Fenris Creations. ©2026 Fenris Creations. All rights reserved.";

/// The line saying the app is not Fenris Creations'.
pub const NOT_ENDORSED: &str = "EVE Means of Profit is not made or endorsed by Fenris Creations.";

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
    // Keep the row within the visible part of the page: at a larger interface size the body is
    // wider than the window, and a wrapped row must not place the button past the edge. A short
    // path stays one line, exactly as before; a long one wraps and the button drops below it.
    let visible = (ui.clip_rect().max.x - ui.cursor().min.x).max(0.0);
    ui.scope(|ui| {
        ui.set_max_width(ui.available_width().min(visible));
        ui.horizontal_wrapped(|ui| {
            let text = format!("Data folder: {}", crate::shown_path_text(ui, data_dir));
            let width = WidgetText::from(text.as_str())
                .into_galley(
                    ui,
                    Some(TextWrapMode::Extend),
                    f32::INFINITY,
                    TextStyle::Body,
                )
                .size()
                .x;
            let label = Label::new(text);
            ui.add(if width > ui.available_width() {
                label.wrap()
            } else {
                label.extend()
            });
            if ui.button("Copy path").clicked() {
                ui.ctx().copy_text(data_dir.display().to_string());
            }
        });
    });
    data_rows(ui, shared, data_dir);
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
    ui.add_space(8.0);
    ui.label("About");
    about_rows(ui, shared);
}

/// The owner's Markee Dragon codes with their Copy buttons, the EVE sign-up link, and the notices
/// the game's maker asks the app to show.
fn about_rows(ui: &mut Ui, shared: &Shared) {
    ui.horizontal(|ui| {
        ui.label("Buying game time or PLEX at Markee Dragon? Use code");
        for (index, code) in MARKEE_CODES.iter().enumerate() {
            if index > 0 {
                ui.label("or");
            }
            ui.label(RichText::new(*code).strong());
            if ui.small_button("Copy").clicked() {
                ui.ctx().copy_text((*code).to_owned());
            }
        }
    });
    ui.hyperlink_to("Open Markee Dragon", MARKEE_URL);
    ui.horizontal(|ui| {
        ui.label(
            "New to EVE? Sign up with this link and get 1,000,000 bonus skill points to use once \
             your account is made.",
        );
        ui.hyperlink_to("Sign up for EVE Online", REFERRAL_URL);
    });
    for text in [TRADEMARK_NOTICE, NOT_ENDORSED] {
        ui.add(Label::new(RichText::new(text).color(shared.style.mute).small()).wrap());
    }
}

/// The data folder's buttons: open it, save a backup of the database, copy the kept log's text
/// and save it to a file, then the line saying what the log holds.
fn data_rows(ui: &mut Ui, shared: &mut Shared, data_dir: &Path) {
    ui.horizontal(|ui| {
        if ui.button("Open data folder").clicked()
            && let Err(error) = open_data_folder(data_dir)
        {
            shared.notices.push(Notice::error(format!(
                "Could not open the data folder: {error}"
            )));
        }
        if ui.button("Save backup…").clicked() {
            let name = backup_name((shared.clock)());
            if let Some(path) = rfd::FileDialog::new()
                .set_file_name(name)
                .add_filter("Database", &["sqlite"])
                .save_file()
            {
                let notice = save_backup_to(&shared.store, &path);
                shared.notices.push(notice);
            }
        }
    });
    ui.horizontal(|ui| {
        if ui.button("Copy log").clicked() {
            let text = logfile::kept_text(data_dir);
            if let Ok(text) = &text
                && !text.is_empty()
            {
                ui.ctx().copy_text(text.clone());
            }
            let notice = copy_log_notice(&text);
            shared.notices.push(notice);
        }
        if ui.button("Save log file…").clicked()
            && let Some(path) = rfd::FileDialog::new()
                .set_file_name("eve-means-of-profit-log.txt")
                .save_file()
        {
            let notice = save_log_to(data_dir, &path);
            shared.notices.push(notice);
        }
    });
    ui.label(
        RichText::new("The log never holds your login. Send it when you report a problem.")
            .color(shared.style.mute),
    );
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

/// Starts the platform's file manager on `data_dir` without waiting for it: `explorer` reports
/// failure even when it opened the folder, so its exit is never read.
fn open_data_folder(data_dir: &Path) -> Result<(), String> {
    let mut command = if cfg!(target_os = "macos") {
        Command::new("open")
    } else if cfg!(target_os = "windows") {
        Command::new("explorer")
    } else {
        Command::new("xdg-open")
    };
    command
        .arg(data_dir)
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
        copy_log_notice, save_backup_to, save_log_to, show,
    };
    use crate::Shared;
    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
    use crate::selection::Selection;
    use crate::session::{NoEve, Session};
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
        let data_dir = dir.path().to_path_buf();
        Harness::builder()
            .with_size(vec2(700.0, 700.0))
            .build_ui_state(
                move |ui, shared: &mut Shared| {
                    style.apply(ui.ctx());
                    show(ui, shared, &data_dir);
                },
                shared,
            )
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
            "Open data folder",
            "Save backup…",
            "Copy log",
            "Save log file…",
        ] {
            assert!(
                harness.query_by_label(label).is_some(),
                "{label} is missing"
            );
        }
        assert!(
            harness
                .query_by_label(
                    "The log never holds your login. Send it when you report a problem."
                )
                .is_some(),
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
            "Open Markee Dragon",
            "Sign up for EVE Online",
            "New to EVE? Sign up with this link and get 1,000,000 bonus skill points to use once \
             your account is made.",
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
