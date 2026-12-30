//! The Markets settings panel: the Cargo and Budget preset lists and the Spike and Dip limits.
//! Every change saves at once; saving reads the store fresh so a change made elsewhere is kept.

use egui::Ui;
use mop_core::money::Rate;

use super::parts::{committed, number_row};
use crate::Shared;
use crate::kit::cards::dialog_form_card;
use crate::kit::fmt::{self, Separators};
use crate::kit::numbers;
use crate::kit::preset_list::preset_list;
use crate::kit::presets::{Choice, Presets};
use crate::markets::settings_store::{self, MarketSettings};
use crate::status::Notice;
use crate::theme::space;

/// What the section keeps between frames: nothing until it has read the store.
#[derive(Default)]
pub(super) struct Panel {
    held: Option<Held>,
}

impl Panel {
    /// Reads the store again the next time the section draws.
    pub(super) fn refresh(&mut self) {
        self.held = None;
    }
}

/// The settings as the store holds them, and the text of the two limit fields.
struct Held {
    settings: MarketSettings,
    spike_text: String,
    dip_text: String,
    sep: Separators,
}

pub(super) fn show(panel: &mut Panel, ui: &mut Ui, cx: &mut Shared) {
    let sep = numbers::style(ui.ctx()).separators;
    let held = panel.held.get_or_insert_with(|| {
        let (settings, notices) = settings_store::load(&cx.store);
        cx.notices.extend(notices);
        Held {
            spike_text: fmt::field(&settings.spike.to_percent_string(), sep),
            dip_text: fmt::field(&settings.dip.to_percent_string(), sep),
            settings,
            sep,
        }
    });
    draw(held, ui, cx);
}

fn draw(panel: &mut Held, ui: &mut Ui, cx: &mut Shared) {
    let style = cx.style;
    let sep = panel.sep;
    let cargo_changed = preset_list(ui, &style, "Cargo presets", &mut panel.settings.cargo);
    ui.add_space(space::M);
    let budget_changed = preset_list(ui, &style, "Budget presets", &mut panel.settings.budget);
    ui.add_space(space::M);

    let spike = parse_limit("Spike", &panel.spike_text, sep);
    let dip = parse_limit("Dip", &panel.dip_text, sep);
    let mut spike_committed = false;
    let mut dip_committed = false;
    dialog_form_card(ui, &style, "Flag limits", |rows| {
        let response = number_row(
            rows,
            &style,
            "Spike",
            &mut panel.spike_text,
            "% over 30d median",
            spike.as_ref().err().map(String::as_str),
        );
        spike_committed = committed(response.as_ref());
        let response = number_row(
            rows,
            &style,
            "Dip",
            &mut panel.dip_text,
            "% under 30d median",
            dip.as_ref().err().map(String::as_str),
        );
        dip_committed = committed(response.as_ref());
    });

    if cargo_changed || budget_changed {
        let mut fresh = fresh(cx);
        if cargo_changed {
            apply_presets(&mut fresh.cargo, &panel.settings.cargo);
        }
        if budget_changed {
            apply_presets(&mut fresh.budget, &panel.settings.budget);
        }
        save(panel, cx, fresh);
    }
    if spike_committed && let Ok(rate) = spike {
        let mut fresh = fresh(cx);
        fresh.spike = rate;
        if save(panel, cx, fresh) {
            panel.spike_text = fmt::field(&rate.to_percent_string(), sep);
        }
    }
    if dip_committed && let Ok(rate) = dip {
        let mut fresh = fresh(cx);
        fresh.dip = rate;
        if save(panel, cx, fresh) {
            panel.dip_text = fmt::field(&rate.to_percent_string(), sep);
        }
    }
}

/// The settings as the store holds them now, with any read notices passed on.
fn fresh(cx: &mut Shared) -> MarketSettings {
    let (settings, notices) = settings_store::load(&cx.store);
    cx.notices.extend(notices);
    settings
}

/// Puts the preset list and default the player changed here onto `fresh`. The preset in use stays
/// the one the store names: when the player removed a preset above it, its place moves with it.
fn apply_presets(fresh: &mut Presets, local: &Presets) {
    if local.list.len() < fresh.list.len() {
        let removed = fresh
            .list
            .iter()
            .zip(&local.list)
            .position(|(before, after)| before != after)
            .unwrap_or(local.list.len());
        fresh.remove(removed);
    }
    fresh.list = local.list.clone();
    fresh.default = local.default.min(local.list.len().saturating_sub(1));
    if let Choice::Preset(index) = fresh.chosen
        && index >= fresh.list.len()
    {
        fresh.chosen = Choice::Preset(fresh.default);
    }
}

/// Saves the settings and makes them the panel's own. A failed save shows one notice and leaves
/// the panel as it was.
fn save(panel: &mut Held, cx: &mut Shared, settings: MarketSettings) -> bool {
    match settings_store::save(&mut cx.store, &settings) {
        Ok(()) => {
            panel.settings = settings;
            true
        }
        Err(text) => {
            cx.notices.push(Notice::error(text));
            false
        }
    }
}

/// A limit as a percentage in range, or what is wrong with it beside the field.
fn parse_limit(label: &str, typed: &str, sep: Separators) -> Result<Rate, String> {
    Rate::parse_percent(&fmt::typed(typed, sep)).map_err(|error| format!("{label}: {error}"))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};

    use egui::accesskit::Role;
    use egui::{Key, Modifiers, vec2};
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use mop_core::money::Rate;
    use mop_esi::industry::IndustryData;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError};
    use mop_store::{Density, Store};
    use tempfile::TempDir;

    use super::super::{SECTIONS, SetupPage, SetupPanel, request_markets_section, show_page};
    use super::{Panel, settings_store, show};
    use crate::Shared;
    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
    use crate::kit::presets::Choice;
    use crate::selection::Selection;
    use crate::session::{NoEve, Session};
    use crate::theme::Style;
    use crate::worker::Worker;

    const NOW: i64 = 1_000_000;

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
            config_dir: dir.path().to_path_buf(),
            notices: Vec::new(),
            clock: Box::new(|| NOW),
            session: Session::new(Box::new(NoEve)),
            selection: Selection::default(),
            industry: IndustryData::default(),
            claims: ClaimsState::default(),
        }
    }

    fn panel_harness(dir: &TempDir) -> Harness<'static, Shared> {
        let shared = shared(dir);
        let style = shared.style;
        let ready = Rc::new(Cell::new(false));
        let mut panel = Panel::default();
        Harness::builder()
            .with_size(vec2(900.0, 1000.0))
            .build_ui_state(
                move |ui, shared: &mut Shared| {
                    style.apply(ui.ctx());
                    if !ready.replace(true) {
                        return;
                    }
                    show(&mut panel, ui, shared);
                },
                shared,
            )
    }

    struct PageState {
        page: SetupPage,
        shared: Shared,
    }

    fn page_harness(dir: &TempDir) -> Harness<'static, PageState> {
        let shared = shared(dir);
        let style = shared.style;
        let ready = Rc::new(Cell::new(false));
        let state = PageState {
            page: SetupPage::default(),
            shared,
        };
        Harness::builder()
            .with_size(vec2(1000.0, 900.0))
            .build_ui_state(
                move |ui, state: &mut PageState| {
                    style.apply(ui.ctx());
                    if !ready.replace(true) {
                        return;
                    }
                    show_page(&mut state.page, ui, &mut state.shared);
                },
                state,
            )
    }

    fn fields_with(harness: &Harness<'static, Shared>, value: &str) -> usize {
        harness
            .query_all_by(|node| {
                node.role() == Role::TextInput && node.value().as_deref() == Some(value)
            })
            .count()
    }

    fn replace_field(
        harness: &mut Harness<'static, Shared>,
        value: &str,
        index: usize,
        text: &str,
    ) {
        let field = harness
            .query_all_by(|node| {
                node.role() == Role::TextInput && node.value().as_deref() == Some(value)
            })
            .nth(index)
            .expect("the text field shows");
        field.click();
        harness.run_steps(2);
        harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
        harness.event(egui::Event::Text(text.to_owned()));
        harness.run_steps(2);
    }

    /// Leaves the focused field by pressing Enter, so a field that saves on leaving does.
    fn leave_field(harness: &mut Harness<'static, Shared>) {
        harness.key_press(Key::Enter);
        harness.run_steps(3);
    }

    #[test]
    fn removing_a_preset_above_the_one_in_use_keeps_the_same_preset_in_use() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut harness = panel_harness(&dir);
        harness.run_steps(2);
        let (mut settings, _) = settings_store::load(&harness.state().store);
        assert_eq!(settings.cargo.list[2].name, "JF");
        settings.cargo.chosen = Choice::Preset(2);
        settings_store::save(&mut harness.state_mut().store, &settings).expect("it saves");

        harness.get_by_label("Remove BR").click();
        harness.run_steps(2);

        let (saved, _) = settings_store::load(&harness.state().store);
        assert_eq!(saved.cargo.list.len(), 3);
        assert_eq!(saved.cargo.chosen, Choice::Preset(1));
        assert_eq!(saved.cargo.list[1].name, "JF");
        assert_eq!(saved.cargo.value(), Some(360_000));
    }

    #[test]
    fn the_app_group_lists_display_markets_data_and_logs_and_a_request_opens_markets() {
        assert_eq!(
            SECTIONS[2],
            (
                "App",
                &[
                    SetupPanel::Display,
                    SetupPanel::Markets,
                    SetupPanel::DataLogs,
                    SetupPanel::About
                ][..]
            )
        );
        assert_eq!(SetupPanel::Markets.title(), "Markets");
        let dir = TempDir::new().expect("a temporary directory");
        let mut harness = page_harness(&dir);
        harness.run_steps(2);
        request_markets_section(&harness.ctx);
        harness.run_steps(2);
        assert_eq!(harness.state().page.selected, SetupPanel::Markets);
        assert!(harness.query_by_label("Cargo presets").is_some());
    }

    #[test]
    fn a_fresh_store_shows_the_default_budget_preset_and_limit_fields() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut harness = panel_harness(&dir);
        harness.run_steps(2);
        assert!(harness.query_by_label("Budget presets").is_some());
        assert_eq!(fields_with(&harness, "500M"), 1);
        assert_eq!(fields_with(&harness, "20"), 2);
    }

    #[test]
    fn renaming_a_preset_and_changing_the_spike_limit_saves_and_reloads_in_a_fresh_context() {
        let dir = TempDir::new().expect("a temporary directory");
        {
            let mut harness = panel_harness(&dir);
            harness.run_steps(2);
            replace_field(&mut harness, "BR", 0, "Hold");
            leave_field(&mut harness);
            replace_field(&mut harness, "20", 0, "35");
            leave_field(&mut harness);
            let (loaded, notices) = settings_store::load(&harness.state().store);
            assert!(notices.is_empty());
            assert_eq!(loaded.cargo.list[0].name, "Hold");
            assert_eq!(loaded.spike, Rate::from_ppm(350_000));
        }
        let mut fresh = panel_harness(&dir);
        fresh.run_steps(2);
        assert_eq!(fields_with(&fresh, "Hold"), 1);
    }

    #[test]
    fn removing_the_last_preset_keeps_it_and_saving_keeps_one() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut harness = panel_harness(&dir);
        harness.run_steps(2);
        for name in ["BR", "DST", "JF"] {
            harness.get_by_label(&format!("Remove {name}")).click();
            harness.run_steps(2);
        }
        assert_eq!(fields_with(&harness, "Freighter"), 1);
        harness.get_by_label("Remove Freighter").click();
        harness.run_steps(2);
        assert_eq!(fields_with(&harness, "Freighter"), 1);
        let (loaded, notices) = settings_store::load(&harness.state().store);
        assert!(notices.is_empty());
        assert_eq!(loaded.cargo.list.len(), 1);
        assert_eq!(loaded.cargo.list[0].name, "Freighter");
    }

    #[test]
    fn an_out_of_range_spike_limit_shows_its_error_and_keeps_the_saved_key() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut harness = panel_harness(&dir);
        harness.run_steps(2);
        replace_field(&mut harness, "20", 0, "35");
        leave_field(&mut harness);
        assert_eq!(
            harness
                .state()
                .store
                .setting("markets.spike_limit")
                .expect("the spike key reads"),
            Some("350000".to_owned())
        );
        replace_field(&mut harness, "35", 0, "101");
        leave_field(&mut harness);
        assert!(
            harness
                .query_all_by_label("Spike: The number is outside the supported range.")
                .next()
                .is_some(),
            "the error shows beside the field"
        );
        assert_eq!(
            harness
                .state()
                .store
                .setting("markets.spike_limit")
                .expect("the spike key reads"),
            Some("350000".to_owned())
        );
        assert!(
            harness.state().notices.is_empty(),
            "an invalid limit is shown beside the field, not as a notice"
        );
    }

    #[test]
    fn a_preset_change_keeps_a_budget_chosen_in_the_store_since_the_section_opened() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut harness = panel_harness(&dir);
        harness.run_steps(2);
        {
            let shared = harness.state_mut();
            let (mut settings, notices) = settings_store::load(&shared.store);
            assert!(notices.is_empty());
            settings.budget.chosen = Choice::Preset(0);
            settings_store::save_presets(&mut shared.store, None, Some(&settings.budget))
                .expect("the chosen budget saves");
            let (reloaded, notices) = settings_store::load(&shared.store);
            assert!(notices.is_empty());
            assert_eq!(reloaded.budget.chosen, Choice::Preset(0));
        }
        replace_field(&mut harness, "BR", 0, "Hold");
        leave_field(&mut harness);
        let (loaded, notices) = settings_store::load(&harness.state().store);
        assert!(notices.is_empty());
        assert_eq!(loaded.cargo.list[0].name, "Hold");
        assert_eq!(
            loaded.budget.chosen,
            Choice::Preset(0),
            "the chosen budget from the store is kept"
        );
    }
}
