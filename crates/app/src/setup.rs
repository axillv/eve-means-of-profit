//! The Settings page: the section list on the left and the chosen section's cards on the right. The
//! page keeps what each section holds between frames; a section reads the store when it opens and
//! after its own changes, never while it draws. The read of a character's skills and standings that
//! two sections share lives here.

mod facilities;
mod fees;
mod fields;
pub(crate) mod freight;
pub mod history;
mod invention;
pub(crate) mod market_data;
mod markets;
pub mod number_style;
pub(crate) mod parts;
mod price_rule;
mod structures;
pub mod value_prices;

use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};

use egui::{
    Color32, Context, CornerRadius, Id, Rect, Response, RichText, ScrollArea, Sense, Ui,
    WidgetInfo, WidgetType, pos2, vec2,
};

use std::collections::BTreeMap;

use mop_core::fees::Standing;
use mop_core::industry::TypeId;
use mop_esi::error::EsiError;
use mop_esi::skills::{CharacterSkills, NpcStanding};
use mop_store::{CharacterStanding, StandingKind, StoreError};

use crate::Shared;
use crate::kit::cards::FormRows;
use crate::kit::fmt::Separators;
use crate::kit::frame::{self, Header};
use crate::kit::numbers;
use crate::session::lock_eve;
use crate::settings_window;
use crate::status::Notice;
use crate::theme::{Style, height, space, text};

const READING: &str = "Reading";
const REFUSED: &str = "EVE refused. Log in again and allow skills and standings.";
/// Accounting and Broker Relations are the two skills the fee fields edit.
pub(super) const ACCOUNTING: TypeId = 16_622;
pub(super) const BROKER_RELATIONS: TypeId = 3_446;
/// The Caldari State faction and Caldari Navy corporation of the Typed fallback standings.
const CALDARI_STATE: u32 = 500_001;
const CALDARI_NAVY: u32 = 1_000_035;

/// The Typed fallback standings copied to a character with no values of its own yet: its faction
/// and corporation values for the Caldari fallback and for every faction and NPC corporation in
/// the game data, so a station outside Jita keeps the same numbers as the Typed fallback.
pub(super) fn typed_standings(cx: &mut Shared) -> Result<Vec<CharacterStanding>, String> {
    let typed = cx.store.fee_settings().map_err(|error| error.to_string())?;
    let mut standings = Vec::new();
    put_standing(
        &mut standings,
        StandingKind::Faction,
        CALDARI_STATE,
        typed.faction_standing,
    );
    put_standing(
        &mut standings,
        StandingKind::NpcCorp,
        CALDARI_NAVY,
        typed.corporation_standing,
    );
    if let Some(sde) = cx.sde.as_ref() {
        if let Ok(ids) = sde.faction_ids() {
            for id in ids {
                put_standing(
                    &mut standings,
                    StandingKind::Faction,
                    id,
                    typed.faction_standing,
                );
            }
        }
        if let Ok(ids) = sde.npc_corporation_ids() {
            for id in ids {
                put_standing(
                    &mut standings,
                    StandingKind::NpcCorp,
                    id,
                    typed.corporation_standing,
                );
            }
        }
    }
    Ok(standings)
}

fn put_standing(
    standings: &mut Vec<CharacterStanding>,
    from: StandingKind,
    from_id: u32,
    standing: Standing,
) {
    if let Some(entry) = standings
        .iter_mut()
        .find(|entry| entry.from == from && entry.from_id == from_id)
    {
        entry.standing = standing;
    } else {
        standings.push(CharacterStanding {
            from,
            from_id,
            standing,
        });
    }
}

/// The full profile shown at the moment a character gets its first own value: Typed fee skills,
/// standings and invention levels. The caller then applies the one field the player changed.
pub(super) fn initial_character_profile(
    cx: &mut Shared,
) -> Result<(BTreeMap<TypeId, u8>, Vec<CharacterStanding>), String> {
    let typed = cx.store.fee_settings().map_err(|error| error.to_string())?;
    let mut skills = cx
        .store
        .invention_skills()
        .map_err(|error| error.to_string())?;
    if let Some(sde) = cx.sde.as_ref()
        && let Ok(list) = sde.invention_skills()
    {
        for skill in list {
            skills.entry(skill.type_id).or_insert(0);
        }
    }
    skills.insert(ACCOUNTING, typed.accounting);
    skills.insert(BROKER_RELATIONS, typed.broker_relations);
    let standings = typed_standings(cx)?;
    Ok((skills, standings))
}

/// What one read answers: the character's skills and standings, or why they could not be read.
pub(super) type ReadResult = Result<(CharacterSkills, Vec<NpcStanding>), EsiError>;
/// The channel a read's answer comes back on.
pub(super) type ReadChannel = Arc<Mutex<Receiver<ReadResult>>>;

/// The read a panel waits for: the character's id and name, and the channel the worker answers on.
#[derive(Debug, Clone)]
pub(crate) struct Reading {
    character: u64,
    name: String,
    result: ReadChannel,
}

/// A good read's answer: the character it read, and the skills and standings it found.
pub(super) struct ReadAnswer {
    pub(super) character: u64,
    pub(super) name: String,
    pub(super) skills: CharacterSkills,
    pub(super) standings: Vec<NpcStanding>,
}

/// The Settings page: which section is on show, and what each section keeps between frames.
#[derive(Default)]
pub struct SetupPage {
    selected: SetupPanel,
    /// The section the player clicked, and whether the one on show has drawn once more since: a
    /// field that was being typed in saves in that frame.
    next: Option<(SetupPanel, bool)>,
    /// The separators the sections' fields are written with.
    sep: Separators,
    /// The pass the page last drew in. A gap means the player was on another page, so what the
    /// sections read may be old.
    drawn: Option<u64>,
    market_data: market_data::Panel,
    history: history::Panel,
    price_rule: price_rule::Panel,
    value_prices: value_prices::Panel,
    fees: fees::Panel,
    freight: freight::Panel,
    facilities: facilities::Panel,
    invention: invention::Panel,
    structures: structures::Panel,
    display: settings_window::Panel,
    markets: markets::Panel,
}

impl SetupPage {
    /// Starts the sections whose fields hold typed numbers again when the player picked other
    /// separators: a field written `300,000` must never be read as three hundred.
    fn use_separators(&mut self, sep: Separators) {
        if self.sep == sep {
            return;
        }
        self.sep = sep;
        self.market_data = market_data::Panel::default();
        self.history = history::Panel::default();
        self.value_prices = value_prices::Panel::default();
        self.freight = freight::Panel::default();
        self.facilities = facilities::Panel::default();
        self.refresh();
    }

    /// Asks every section to read the store again the next time it draws. Forms being filled in and
    /// reads under way stay.
    fn refresh(&mut self) {
        self.market_data.refresh();
        self.history.refresh();
        self.price_rule.refresh();
        self.value_prices.refresh();
        self.fees.refresh();
        self.freight.refresh();
        self.facilities.refresh();
        self.invention.refresh();
        self.structures.refresh();
        self.display.refresh();
        self.markets.refresh();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SetupPanel {
    #[default]
    MarketData,
    PriceHistory,
    PriceRules,
    Fees,
    FreightServices,
    Facilities,
    Invention,
    Structures,
    Display,
    Markets,
    DataLogs,
    About,
}

impl SetupPanel {
    pub fn title(self) -> &'static str {
        match self {
            Self::MarketData => "Market data",
            Self::PriceHistory => "Price history",
            Self::PriceRules => "Price rules",
            Self::Fees => "Fees and skills",
            Self::FreightServices => "Freight services",
            Self::Facilities => "Facilities",
            Self::Invention => "Invention skills",
            Self::Structures => "Structures",
            Self::Display => "Display",
            Self::Markets => "Markets",
            Self::DataLogs => "Data and logs",
            Self::About => "About",
        }
    }
}

/// The sections of the Settings page, under their headings.
pub const SECTIONS: &[(&str, &[SetupPanel])] = &[
    (
        "Prices",
        &[
            SetupPanel::MarketData,
            SetupPanel::PriceHistory,
            SetupPanel::PriceRules,
        ],
    ),
    (
        "Costs",
        &[
            SetupPanel::Fees,
            SetupPanel::FreightServices,
            SetupPanel::Facilities,
            SetupPanel::Invention,
            SetupPanel::Structures,
        ],
    ),
    (
        "App",
        &[
            SetupPanel::Display,
            SetupPanel::Markets,
            SetupPanel::DataLogs,
            SetupPanel::About,
        ],
    ),
];

/// Width of the section list, in points.
const LIST_WIDTH: f32 = 200.0;
/// Width of the section list on a page too narrow for the wide one, in points.
const LIST_NARROW: f32 = 144.0;
/// The page width under which the section list is the narrow one, in points.
const NARROW_PAGE: f32 = 800.0;
/// Height of a heading over its sections, in points.
const HEADING_HEIGHT: f32 = 20.0;
/// Width of the bar on the left edge of the chosen section, in points.
const BAR_WIDTH: f32 = 3.0;

/// Asks the Settings page to open the Markets section on its next frame.
pub fn request_markets_section(ctx: &Context) {
    request_section(ctx, SetupPanel::Markets);
}

/// Asks the Settings page to open `panel` on its next frame.
pub fn request_section(ctx: &Context, panel: SetupPanel) {
    ctx.data_mut(|d| d.insert_temp(Id::new("settings section asked"), panel));
}

/// Draws the Settings page: the title, then the section list on the left and the chosen section's
/// cards on the right, each scrolling on its own when the window is short.
pub fn show_page(page: &mut SetupPage, ui: &mut Ui, cx: &mut Shared) {
    let pass = ui.ctx().cumulative_pass_nr();
    let away = page
        .drawn
        .is_none_or(|drawn| pass.checked_sub(drawn).is_none_or(|gap| gap > 1));
    page.drawn = Some(pass);
    if away {
        page.refresh();
    }
    page.use_separators(numbers::style(ui.ctx()).separators);
    let asked = ui
        .ctx()
        .data_mut(|data| data.remove_temp::<SetupPanel>(Id::new("settings section asked")));
    if let Some(section) = asked {
        open(page, section);
    }
    let style = cx.style;
    let header = Header {
        title: "Settings",
        age: None,
        age_stale: false,
        age_hover: None,
        action: None,
    };
    frame::page_header(ui, &style, header, |_| {});
    let list_width = if ui.available_width() < NARROW_PAGE {
        LIST_NARROW
    } else {
        LIST_WIDTH
    };
    let area = ui.available_rect_before_wrap();
    let list = Rect::from_min_max(area.min, pos2(area.left() + list_width, area.bottom()));
    let body = Rect::from_min_max(pos2(list.right() + space::L, area.top()), area.max);
    ui.scope_builder(egui::UiBuilder::new().max_rect(list), |ui| {
        ScrollArea::vertical()
            .id_salt("settings sections")
            .auto_shrink([false, false])
            .show(ui, |ui| section_list(page, ui, &style, list_width));
    });
    ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
        ScrollArea::vertical()
            .id_salt(("settings body", page.selected.title()))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                show(page, page.selected, ui, cx);
            });
    });
    match page.next.take() {
        Some((section, true)) => {
            open(page, section);
            ui.ctx().request_repaint();
        }
        Some((section, false)) => page.next = Some((section, true)),
        None => {}
    }
}

/// Opens a section, which reads the store again.
fn open(page: &mut SetupPage, section: SetupPanel) {
    page.selected = section;
    page.refresh();
}

/// Draws the section list: grey headings over their entries, the chosen one marked.
fn section_list(page: &mut SetupPage, ui: &mut Ui, style: &Style, list_width: f32) {
    ui.spacing_mut().item_spacing.y = 0.0;
    for (index, (heading, panels)) in SECTIONS.iter().enumerate() {
        if index > 0 {
            ui.add_space(space::M);
        }
        ui.allocate_ui_with_layout(
            vec2(list_width, HEADING_HEIGHT),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_min_height(HEADING_HEIGHT);
                ui.add_space(space::M);
                ui.label(
                    RichText::new(*heading)
                        .font(
                            text::Text {
                                semibold: true,
                                ..text::SMALL
                            }
                            .font(),
                        )
                        .color(style.mute),
                );
            },
        );
        ui.add_space(space::XS);
        for &panel in *panels {
            let chosen = page.selected == panel;
            if section_entry(ui, style, panel, chosen, list_width).clicked() && !chosen {
                page.next = Some((panel, false));
                ui.ctx().request_repaint();
            }
        }
    }
}

/// Draws one section entry and returns its response. The chosen entry has a filled row and a bar on
/// its left edge; a hovered one is shaded.
fn section_entry(
    ui: &mut Ui,
    style: &Style,
    panel: SetupPanel,
    chosen: bool,
    list_width: f32,
) -> Response {
    let (rect, response) =
        ui.allocate_exact_size(vec2(list_width, height::CONTROL), Sense::click());
    let fill = if chosen {
        style.sel
    } else if response.hovered() {
        style.row
    } else {
        Color32::TRANSPARENT
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(style.radius), fill);
    if chosen {
        let bar = Rect::from_min_size(rect.left_top(), vec2(BAR_WIDTH, rect.height()));
        let corners = CornerRadius {
            nw: style.radius,
            sw: style.radius,
            ne: 0,
            se: 0,
        };
        ui.painter().rect_filled(bar, corners, style.accent);
    }
    let color = if chosen { style.text } else { style.mute };
    let galley = ui
        .painter()
        .layout_no_wrap(panel.title().to_owned(), text::LABEL.font(), color);
    let at = pos2(
        rect.left() + space::M,
        rect.center().y - galley.size().y / 2.0,
    );
    ui.painter().galley(at, galley, color);
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::Button, ui.is_enabled(), chosen, panel.title())
    });
    response
}

/// The text a store error shows under a Setup panel, for the errors the panels share.
pub(super) fn store_text(error: &StoreError) -> String {
    if matches!(error, StoreError::RouteExists) {
        "This route already exists.".to_owned()
    } else if let StoreError::InUse { plans } = error {
        format!("In use by: {}", plans.join(", "))
    } else {
        error.to_string()
    }
}

/// The first row of a section that reads skills: pick a logged-in character and read them.
pub(super) fn read_row(
    rows: &mut FormRows<'_>,
    character: &mut Option<u64>,
    reading: &mut Option<Reading>,
    cx: &mut Shared,
    needs: Needs,
) {
    let characters: Vec<(u64, String)> = cx
        .session
        .characters()
        .iter()
        .map(|character| (character.id, character.name.clone()))
        .collect();
    if let Some(id) = *character
        && !characters.iter().any(|(held, _)| *held == id)
    {
        *character = characters.first().map(|(id, _)| *id);
    }
    let style = cx.style;
    rows.narrow("Character", |ui| {
        let busy = reading.is_some();
        let enabled = character.is_some() && !characters.is_empty();
        parts::from_right(ui, |ui| {
            let words = if busy { READING } else { "Read skills" };
            let clicked = ui
                .add_enabled_ui(enabled && !busy, |ui| parts::small(ui, &style, words))
                .inner;
            let field_width = ui.available_width();
            let mut options: Vec<(Option<u64>, String)> = characters
                .iter()
                .map(|(id, name)| (Some(*id), name.clone()))
                .collect();
            options.push((None, "Typed".to_owned()));
            let picked = parts::dropdown_with_hover(
                ui,
                &style,
                "Character",
                field_width,
                Some(*character),
                "Typed",
                &options,
                "Whose saved values this section shows and edits.",
            );
            if let Some(picked) = picked {
                *character = picked;
            }
            if clicked {
                start_read(*character, reading, cx, ui.ctx(), needs);
            }
        });
    });
}

/// What a panel's Read button asks for: a panel that uses no standings must not need the
/// permission for them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Needs {
    Skills,
    SkillsAndStandings,
}

/// Asks the worker for what `needs` says of one character. The answer comes back on a channel
/// the panel keeps, and is taken in by [`take_read`].
fn start_read(
    character: Option<u64>,
    reading: &mut Option<Reading>,
    cx: &mut Shared,
    ctx: &Context,
    needs: Needs,
) {
    let Some(id) = character else {
        return;
    };
    let Some(name) = cx
        .session
        .characters()
        .iter()
        .find(|character| character.id == id)
        .map(|character| character.name.clone())
    else {
        return;
    };
    let eve = cx.session.eve();
    let now = (cx.clock)();
    let (tx, rx) = mpsc::channel();
    *reading = Some(Reading {
        character: id,
        name,
        result: Arc::new(Mutex::new(rx)),
    });
    let ctx = ctx.clone();
    let job = move || {
        let result = match needs {
            Needs::SkillsAndStandings => lock_eve(&eve).read_skills_and_standings(id, now),
            Needs::Skills => lock_eve(&eve)
                .read_skills(id, now)
                .map(|skills| (skills, Vec::new())),
        };
        drop(tx.send(result));
        ctx.request_repaint();
    };
    if !cx.worker.run(Box::new(job)) {
        *reading = None;
        cx.notices.push(Notice::error(
            "The background worker has stopped. Restart the app.",
        ));
    }
}

/// Asks for the invention skills of a character, for a page outside Settings.
pub(crate) fn read_invention_skills(
    character: u64,
    reading: &mut Option<Reading>,
    cx: &mut Shared,
    ctx: &Context,
) {
    if reading.is_none() {
        start_read(Some(character), reading, cx, ctx, Needs::Skills);
    }
}

/// Saves the invention skills [`read_invention_skills`] asked for, once they are in.
pub(crate) fn take_invention_skills(reading: &mut Option<Reading>, cx: &mut Shared) {
    if let Some(answer) = take_read(reading, cx) {
        invention::save_answer(cx, &answer);
    }
}

/// The notice for a read that failed. EVE's refusal tells the player to log in again and allow
/// skills and standings; anything else shows the error itself.
fn read_error(name: &str, error: &EsiError) -> String {
    if matches!(
        error,
        EsiError::Server(403)
            | EsiError::Denied(_)
            | EsiError::NoPermission { .. }
            | EsiError::Forbidden { .. }
    ) {
        format!("Could not read {name}: {REFUSED}")
    } else {
        format!("Could not read {name}: {error}")
    }
}

/// Takes in the answer of a read, when it has come back. A good answer is returned; a failure
/// shows its notice and leaves the panel's fields as they were.
pub(super) fn take_read(reading: &mut Option<Reading>, cx: &mut Shared) -> Option<ReadAnswer> {
    let held = reading.as_ref()?;
    let received = held
        .result
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .try_recv();
    match received {
        Ok(result) => {
            let character = held.character;
            let name = held.name.clone();
            *reading = None;
            match result {
                Ok((skills, standings)) => Some(ReadAnswer {
                    character,
                    name,
                    skills,
                    standings,
                }),
                Err(error) => {
                    cx.notices.push(Notice::error(read_error(&name, &error)));
                    None
                }
            }
        }
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => {
            let name = held.name.clone();
            *reading = None;
            cx.notices.push(Notice::error(format!(
                "Could not read {name}: the read stopped unexpectedly."
            )));
            None
        }
    }
}

/// Draws the cards of one section.
fn show(page: &mut SetupPage, panel: SetupPanel, ui: &mut Ui, cx: &mut Shared) {
    match panel {
        SetupPanel::MarketData => market_data::show(&mut page.market_data, ui, cx),
        SetupPanel::Facilities => facilities::show(&mut page.facilities, ui, cx),
        SetupPanel::FreightServices => freight::show(&mut page.freight, ui, cx),
        SetupPanel::PriceHistory => history::show(&mut page.history, ui, cx),
        SetupPanel::PriceRules => {
            price_rule::show(&mut page.price_rule, ui, cx);
            value_prices::show(&mut page.value_prices, ui, cx);
        }
        SetupPanel::Structures => structures::show(&mut page.structures, ui, cx),
        SetupPanel::Fees => fees::show(&mut page.fees, ui, cx),
        SetupPanel::Invention => invention::show(&mut page.invention, ui, cx),
        SetupPanel::Markets => markets::show(&mut page.markets, ui, cx),
        SetupPanel::Display => settings_window::show(&mut page.display, ui, cx),
        SetupPanel::DataLogs => settings_window::show_data_logs(&mut page.display, ui, cx),
        SetupPanel::About => settings_window::show_about(ui, &cx.style),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex};

    use mop_esi::error::EsiError;
    use mop_esi::industry::IndustryData;
    use mop_esi::skills::{CharacterSkills, NpcStanding, StandingFrom};
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError};
    use mop_store::{Density, Store};
    use tempfile::TempDir;

    use super::{
        ReadResult, Reading, SECTIONS, SetupPage, SetupPanel, read_error, request_section,
        show_page, take_read,
    };
    use crate::Shared;
    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
    use crate::selection::Selection;
    use crate::session::{NoEve, Session};
    use crate::status::Level;
    use crate::theme::Style;
    use crate::worker::Worker;

    const NOW: i64 = 1_000_000;
    const ANA: u64 = 90_000_001;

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

    /// `rx` as the read Ana Tester is waiting on.
    fn waiting_on(rx: mpsc::Receiver<ReadResult>) -> Reading {
        Reading {
            character: ANA,
            name: "Ana Tester".to_owned(),
            result: Arc::new(Mutex::new(rx)),
        }
    }

    #[test]
    fn a_read_waiting_for_its_answer_stays_waiting() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut cx = shared(&dir);
        let (_tx, rx) = mpsc::channel();
        let mut reading = Some(waiting_on(rx));

        assert!(take_read(&mut reading, &mut cx).is_none());
        assert!(reading.is_some());
        assert!(cx.notices.is_empty());
    }

    #[test]
    fn a_good_answer_ends_the_read_and_is_returned() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut cx = shared(&dir);
        let skills = CharacterSkills {
            levels: BTreeMap::new(),
            total_sp: 4_000_000,
        };
        let standings = vec![NpcStanding {
            from_id: 500_001,
            from: StandingFrom::Faction,
            hundredths: -250,
        }];
        let (tx, rx) = mpsc::channel();
        let mut reading = Some(waiting_on(rx));
        tx.send(Ok((skills.clone(), standings.clone())))
            .expect("the answer is sent");

        let answer = take_read(&mut reading, &mut cx).expect("the answer is returned");
        assert_eq!(answer.character, ANA);
        assert_eq!(answer.name, "Ana Tester");
        assert_eq!(answer.skills, skills);
        assert_eq!(answer.standings, standings);
        assert!(reading.is_none());
        assert!(cx.notices.is_empty());
    }

    #[test]
    fn a_refused_answer_clears_the_read_and_notifies() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut cx = shared(&dir);
        let (tx, rx) = mpsc::channel();
        let mut reading = Some(waiting_on(rx));
        tx.send(Err(EsiError::Server(403)))
            .expect("the refusal is sent");

        assert!(take_read(&mut reading, &mut cx).is_none());
        assert!(reading.is_none());
        assert_eq!(cx.notices.len(), 1);
        assert_eq!(cx.notices[0].level, Level::Error);
        assert_eq!(
            cx.notices[0].text,
            "Could not read Ana Tester: EVE refused. Log in again and allow skills and standings."
        );
    }

    #[test]
    fn a_dropped_channel_ends_the_read_with_a_notice() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut cx = shared(&dir);
        let (tx, rx) = mpsc::channel::<ReadResult>();
        drop(tx);
        let mut reading = Some(waiting_on(rx));

        assert!(take_read(&mut reading, &mut cx).is_none());
        assert!(reading.is_none());
        assert_eq!(cx.notices.len(), 1);
        assert_eq!(cx.notices[0].level, Level::Error);
        assert_eq!(
            cx.notices[0].text,
            "Could not read Ana Tester: the read stopped unexpectedly."
        );
    }

    #[test]
    fn a_refused_read_says_to_log_in_again() {
        for error in [
            EsiError::Server(403),
            EsiError::Denied("no scope".to_owned()),
            EsiError::NoPermission {
                permission: "skills",
            },
            EsiError::Forbidden {
                route: "/characters/90/skills".to_owned(),
            },
        ] {
            assert_eq!(
                read_error("Ana Tester", &error),
                "Could not read Ana Tester: EVE refused. Log in again and allow skills and standings."
            );
        }
    }

    #[test]
    fn another_read_error_shows_the_error_itself() {
        let error = EsiError::Network("timed out".to_owned());
        assert_eq!(
            read_error("Ana Tester", &error),
            format!("Could not read Ana Tester: {error}")
        );
    }

    #[test]
    fn the_sections_are_the_twelve_the_page_lists_in_order() {
        let listed: Vec<(&str, Vec<&str>)> = SECTIONS
            .iter()
            .map(|(heading, panels)| {
                (
                    *heading,
                    panels.iter().map(|panel| panel.title()).collect::<Vec<_>>(),
                )
            })
            .collect();
        assert_eq!(
            listed,
            [
                (
                    "Prices",
                    vec!["Market data", "Price history", "Price rules"]
                ),
                (
                    "Costs",
                    vec![
                        "Fees and skills",
                        "Freight services",
                        "Facilities",
                        "Invention skills",
                        "Structures",
                    ]
                ),
                ("App", vec!["Display", "Markets", "Data and logs", "About"]),
            ]
        );
    }

    #[test]
    fn the_page_opens_on_market_data() {
        assert_eq!(SetupPage::default().selected, SetupPanel::MarketData);
    }

    #[test]
    fn a_section_another_page_asks_for_is_the_one_that_opens() {
        let dir = TempDir::new().expect("a temporary directory");
        let cx = shared(&dir);
        let mut ready = false;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1000.0, 700.0))
            .build_ui_state(
                move |ui, (page, cx): &mut (SetupPage, Shared)| {
                    cx.style.apply(ui.ctx());
                    // egui takes the theme's fonts one frame after they are set.
                    if std::mem::replace(&mut ready, true) {
                        show_page(page, ui, cx);
                    }
                },
                (SetupPage::default(), cx),
            );
        harness.run_steps(2);
        request_section(&harness.ctx, SetupPanel::About);
        harness.run_steps(2);
        assert_eq!(harness.state().0.selected, SetupPanel::About);
    }
}
