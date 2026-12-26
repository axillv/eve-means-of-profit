//! The Markets settings panel: the Cargo and Budget preset lists and the Spike and Dip limits.

use egui::{Button, Context, Id, TextEdit, Ui};
use mop_core::money::Rate;

use crate::Shared;
use crate::kit::cards::{form_card, form_row};
use crate::kit::preset_list::preset_list;
use crate::markets::settings_store::{self, MarketSettings};
use crate::status::Notice;

/// What the panel keeps between frames, in the window's temporary memory.
#[derive(Clone)]
struct Panel {
    settings: MarketSettings,
    spike_text: String,
    dip_text: String,
}

pub(super) fn show(ui: &mut Ui, cx: &mut Shared) {
    let id = Id::new("setup markets panel");
    let mut panel = match ui.data(|data| data.get_temp::<Panel>(id)) {
        Some(panel) => panel,
        None => {
            let (settings, notices) = settings_store::load(&cx.store);
            cx.notices.extend(notices);
            let spike_text = settings.spike.to_percent_string();
            let dip_text = settings.dip.to_percent_string();
            Panel {
                settings,
                spike_text,
                dip_text,
            }
        }
    };
    draw(&mut panel, ui, cx);
    ui.data_mut(|data| data.insert_temp(id, panel));
}

pub(super) fn forget_panel(ctx: &Context) {
    ctx.data_mut(|data| data.remove::<Panel>(Id::new("setup markets panel")));
}

fn draw(panel: &mut Panel, ui: &mut Ui, cx: &mut Shared) {
    let style = cx.style;
    preset_list(ui, &style, "Cargo presets", &mut panel.settings.cargo);
    preset_list(ui, &style, "Budget presets", &mut panel.settings.budget);
    let mut save = false;
    form_card(ui, &style, "Flag limits", |ui| {
        form_row(ui, &style, "Spike limit", |ui| {
            ui.add(TextEdit::singleline(&mut panel.spike_text));
        });
        form_row(ui, &style, "Dip limit", |ui| {
            ui.add(TextEdit::singleline(&mut panel.dip_text));
        });
        save = ui.add(Button::new("Save")).clicked();
    });
    if save {
        save_limits(panel, cx);
    }
}

fn save_limits(panel: &mut Panel, cx: &mut Shared) {
    let spike = Rate::parse_percent(&panel.spike_text);
    let dip = Rate::parse_percent(&panel.dip_text);
    if let Err(error) = &spike {
        cx.notices
            .push(Notice::error(format!("Spike limit: {error}")));
    }
    if let Err(error) = &dip {
        cx.notices
            .push(Notice::error(format!("Dip limit: {error}")));
    }
    let (Ok(spike), Ok(dip)) = (spike, dip) else {
        return;
    };
    panel.settings.spike = spike;
    panel.settings.dip = dip;
    match settings_store::save(&mut cx.store, &panel.settings) {
        Ok(()) => {
            panel.spike_text = panel.settings.spike.to_percent_string();
            panel.dip_text = panel.settings.dip.to_percent_string();
        }
        Err(text) => cx.notices.push(Notice::error(text)),
    }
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
    use super::{settings_store, show};
    use crate::Shared;
    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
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
        Harness::builder()
            .with_size(vec2(900.0, 1000.0))
            .build_ui_state(
                move |ui, shared: &mut Shared| {
                    style.apply(ui.ctx());
                    if !ready.replace(true) {
                        return;
                    }
                    show(ui, shared);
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

    fn click_save(harness: &mut Harness<'static, Shared>) {
        harness.get_by_label("Save").click();
        harness.run_steps(2);
    }

    #[test]
    fn the_app_group_lists_display_then_markets_and_a_request_opens_it() {
        assert_eq!(
            SECTIONS[2],
            ("APP", &[SetupPanel::Display, SetupPanel::Markets][..])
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
            replace_field(&mut harness, "20", 0, "35");
            click_save(&mut harness);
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
        click_save(&mut harness);
        let (loaded, notices) = settings_store::load(&harness.state().store);
        assert!(notices.is_empty());
        assert_eq!(loaded.cargo.list.len(), 1);
        assert_eq!(loaded.cargo.list[0].name, "Freighter");
    }

    #[test]
    fn an_out_of_range_spike_limit_reports_one_notice_and_keeps_the_saved_key() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut harness = panel_harness(&dir);
        harness.run_steps(2);
        click_save(&mut harness);
        assert_eq!(
            harness
                .state()
                .store
                .setting("markets.spike_limit")
                .expect("the spike key reads"),
            Some("200000".to_owned())
        );
        replace_field(&mut harness, "20", 0, "101");
        click_save(&mut harness);
        let notices = &harness.state().notices;
        assert_eq!(notices.len(), 1);
        assert_eq!(
            notices[0].text,
            "Spike limit: The number is outside the supported range."
        );
        assert_eq!(
            harness
                .state()
                .store
                .setting("markets.spike_limit")
                .expect("the spike key reads"),
            Some("200000".to_owned())
        );
    }
}
