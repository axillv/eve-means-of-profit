//! The one popup the Markets setup chips open.
//!
//! A chip click keeps its menu in the window's temporary memory. A radio saves at once; a typed
//! field saves on Enter or when the menu closes. Every save goes through this module so the page
//! reads the new setup on the next frame and the held books are handled deliberately.

use std::collections::BTreeMap;

use egui::{
    Align, Align2, Area, Color32, Context, CornerRadius, FontId, Frame, Id, Key, Label, Layout,
    Order, Pos2, Rect, RichText, Sense, Shadow, Stroke, TextEdit, Ui, WidgetInfo, WidgetType, pos2,
    vec2,
};
use mop_core::freight::RateCard;
use mop_core::money::{Money, Rate};
use mop_core::trade_route::{self, RouteInput};
use mop_core::volume::Volume;
use mop_sde::RouteKind;
use mop_store::FeeSettings;
use mop_store::freight::{RouteRow, ServiceRow};
use mop_store::trade_routes::TradeRouteSetup;

use super::books::{self, Book};
use super::buy_style::{self, Style as BuyStyle};
use super::{millions, short_station};
use crate::Shared;
use crate::empty;
use crate::rail::Page;
use crate::setup::freight::{FieldKind, FieldValue, parse_field};
use crate::status::Notice;
use crate::theme::Style;

const NAME: &str = "Main run";
const CARGO_WIDTH: f32 = 330.0;
const WIDE_WIDTH: f32 = 470.0;
const BUY_WIDTH: f32 = 452.0;

/// The setup chip that owns the open menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chip {
    From,
    To,
    Cargo,
    Budget,
    Buy,
    Sell,
    Margin,
    Taxes,
    Freight,
}

impl Chip {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::From => "From",
            Self::To => "To",
            Self::Cargo => "Cargo",
            Self::Budget => "Budget",
            Self::Buy => "Buy",
            Self::Sell => "Sell",
            Self::Margin => "Margin",
            Self::Taxes => "Taxes",
            Self::Freight => "Freight",
        }
    }
}

/// A typed value with its own error and focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Field {
    Cargo,
    Budget,
    BuyFillDays,
    StructureFee,
    Margin,
    PerContract,
    PerM3,
    PerJump,
    Collateral,
    Minimum,
    MaxM3,
    MaxCollateral,
    Station,
}

impl Field {
    fn key(self) -> &'static str {
        match self {
            Self::Cargo => "cargo",
            Self::Budget => "budget",
            Self::BuyFillDays => "buy fill days",
            Self::StructureFee => "structure fee",
            Self::Margin => "margin",
            Self::PerContract => "per contract",
            Self::PerM3 => "per m3",
            Self::PerJump => "per jump",
            Self::Collateral => "collateral",
            Self::Minimum => "minimum",
            Self::MaxM3 => "max m3",
            Self::MaxCollateral => "max collateral",
            Self::Station => "station",
        }
    }
}

/// The text of every field, kept so a bad value stays put while the rest is typed.
#[derive(Clone, Default)]
struct Texts {
    cargo: String,
    budget: String,
    buy_fill_days: String,
    structure_fee: String,
    margin: String,
    per_contract: String,
    per_m3: String,
    per_jump: String,
    collateral: String,
    minimum: String,
    max_m3: String,
    max_collateral: String,
}

impl Texts {
    fn new(setup: &TradeRouteSetup, card: &RateCard, buy: &buy_style::Buy) -> Self {
        let money =
            |amount: Option<Money>| amount.map_or_else(String::new, |amount| amount.format_isk());
        Self {
            cargo: String::new(),
            budget: setup
                .budget
                .map_or_else(String::new, |amount| amount.format_isk()),
            buy_fill_days: buy
                .fill_days
                .map_or_else(String::new, |days| days.to_string()),
            structure_fee: buy
                .structure_fee
                .map_or_else(String::new, buy_style::percent_two),
            margin: if setup.min_margin == Rate::from_ppm(0) {
                String::new()
            } else {
                setup.min_margin.to_percent_string()
            },
            per_contract: money(card.per_contract),
            per_m3: money(card.per_m3),
            per_jump: money(card.per_jump),
            collateral: card
                .collateral
                .map_or_else(String::new, Rate::to_percent_string),
            minimum: money(card.minimum),
            max_m3: card
                .max_m3
                .map_or_else(String::new, |volume| volume.format_m3()),
            max_collateral: money(card.max_collateral),
        }
    }

    fn get_mut(&mut self, field: Field) -> Option<&mut String> {
        match field {
            Field::Cargo => Some(&mut self.cargo),
            Field::Budget => Some(&mut self.budget),
            Field::BuyFillDays => Some(&mut self.buy_fill_days),
            Field::StructureFee => Some(&mut self.structure_fee),
            Field::Margin => Some(&mut self.margin),
            Field::PerContract => Some(&mut self.per_contract),
            Field::PerM3 => Some(&mut self.per_m3),
            Field::PerJump => Some(&mut self.per_jump),
            Field::Collateral => Some(&mut self.collateral),
            Field::Minimum => Some(&mut self.minimum),
            Field::MaxM3 => Some(&mut self.max_m3),
            Field::MaxCollateral => Some(&mut self.max_collateral),
            Field::Station => None,
        }
    }
}

/// What the open menu holds between frames.
#[derive(Clone)]
struct State {
    chip: Option<Chip>,
    rect: Rect,
    query: String,
    results: Vec<(i64, String)>,
    focus: Option<Field>,
    errors: BTreeMap<Field, String>,
    setup: TradeRouteSetup,
    fees: FeeSettings,
    buy: buy_style::Buy,
    service: Option<ServiceRow>,
    card: RateCard,
    saved_card: RateCard,
    texts: Texts,
}

impl Default for State {
    fn default() -> Self {
        Self {
            chip: None,
            rect: Rect::NOTHING,
            query: String::new(),
            results: Vec::new(),
            focus: None,
            errors: BTreeMap::new(),
            setup: TradeRouteSetup::default(),
            fees: FeeSettings::default(),
            buy: buy_style::Buy::default(),
            service: None,
            card: RateCard::default(),
            saved_card: RateCard::default(),
            texts: Texts::default(),
        }
    }
}

fn is_card_field(field: Field) -> bool {
    matches!(
        field,
        Field::PerContract
            | Field::PerM3
            | Field::PerJump
            | Field::Collateral
            | Field::Minimum
            | Field::MaxM3
            | Field::MaxCollateral
    )
}

fn key() -> Id {
    Id::new("markets setup menu")
}

fn load(ctx: &Context) -> State {
    ctx.data(|data| data.get_temp::<State>(key()))
        .unwrap_or_default()
}

fn store(ctx: &Context, state: State) {
    ctx.data_mut(|data| data.insert_temp(key(), state));
}

/// The rect of the open menu, for the frame's own click checks and the menu pictures.
pub fn rect(ctx: &Context) -> Option<Rect> {
    let state = load(ctx);
    (state.chip.is_some()).then_some(state.rect)
}

/// Which chip owns the open menu, if any.
pub fn open(ctx: &Context) -> Option<Chip> {
    load(ctx).chip
}

fn report(cx: &mut Shared, text: String) {
    cx.notices.push(Notice::error(text));
}

fn error(state: &mut State, cx: &mut Shared, field: Field, text: &str) {
    if state.errors.get(&field).map(String::as_str) != Some(text) {
        report(cx, text.to_owned());
        state.errors.insert(field, text.to_owned());
    }
}

fn clear_error(state: &mut State, field: Field) {
    state.errors.remove(&field);
}

/// Opens one chip's menu, commits the old one first, and closes a chip that was already open.
pub fn toggle(ctx: &Context, cx: &mut Shared, chip: Chip) {
    let mut state = load(ctx);
    close(&mut state, ctx, cx);
    if state.chip != Some(chip) {
        state = fresh(ctx, cx, chip);
        state.focus = matches!(chip, Chip::From | Chip::To).then_some(Field::Station);
    }
    store(ctx, state);
    ctx.request_repaint();
}

fn fresh(ctx: &Context, cx: &mut Shared, chip: Chip) -> State {
    let setup = match cx.store.trade_route_setup(NAME) {
        Ok(setup) => setup,
        Err(error) => {
            report(cx, format!("Could not read the trade route setup: {error}"));
            TradeRouteSetup::default()
        }
    };
    let fees = match cx.store.fee_settings() {
        Ok(fees) => fees,
        Err(error) => {
            report(cx, format!("Could not read the fees: {error}"));
            FeeSettings::default()
        }
    };
    let buy = buy_style::load(cx, ctx);
    let service = service_for(cx, &setup);
    let card = service
        .as_ref()
        .map_or_else(RateCard::default, |row| row.card.clone());
    State {
        chip: Some(chip),
        setup,
        fees,
        buy,
        service,
        texts: Texts::new(&setup, &card, &buy),
        card: card.clone(),
        saved_card: card,
        ..State::default()
    }
}

fn station_system(cx: &Shared, station: i64) -> Option<u32> {
    let sde = cx.sde.as_ref()?;
    sde.station(station).ok()?.map(|station| station.system_id)
}

/// The route between the setup's two systems, with its services, when the map knows both.
fn route_for(cx: &mut Shared, setup: &TradeRouteSetup) -> Option<(RouteRow, Vec<ServiceRow>)> {
    let from = station_system(cx, setup.from_station)?;
    let to = station_system(cx, setup.to_station)?;
    let route = cx.store.routes().ok()?.into_iter().find(|route| {
        (route.from_system == from && route.to_system == to)
            || (route.from_system == to && route.to_system == from)
    })?;
    let services = cx.store.services(route.id).ok()?;
    Some((route, services))
}

/// The setup's service when it belongs to this route, else the route's courier, else none.
fn service_for(cx: &mut Shared, setup: &TradeRouteSetup) -> Option<ServiceRow> {
    let (_, services) = route_for(cx, setup)?;
    services
        .iter()
        .find(|service| Some(service.id) == setup.service)
        .cloned()
        .or_else(|| {
            services
                .into_iter()
                .find(|service| service.name == "Courier")
        })
}

fn on_route(cx: &mut Shared, setup: &TradeRouteSetup, service: &ServiceRow) -> bool {
    route_for(cx, setup).is_some_and(|(route, services)| {
        route.id == service.route_id && services.iter().any(|row| row.id == service.id)
    })
}

/// The service a card change belongs to: the chosen one, the route's courier, or a new one.
fn choose_service(cx: &mut Shared, state: &mut State) -> Option<i64> {
    if let Some(service) = state.service.clone()
        && on_route(cx, &state.setup, &service)
    {
        return Some(service.id);
    }
    if let Some((_route, services)) = route_for(cx, &state.setup)
        && let Some(courier) = services
            .into_iter()
            .find(|service| service.name == "Courier")
    {
        state.service = Some(courier.clone());
        return Some(courier.id);
    }
    let route_id = route_for(cx, &state.setup)
        .map(|(route, _)| route.id)
        .or_else(|| add_route(cx, &state.setup))?;
    let card = state.card.clone();
    match cx
        .store
        .add_service(route_id, "Courier", &card, RouteKind::Shortest, None)
    {
        Ok(id) => {
            state.service = Some(ServiceRow {
                id,
                route_id,
                name: "Courier".to_owned(),
                card,
                route_kind: RouteKind::Shortest,
                jumps_override: None,
            });
            Some(id)
        }
        Err(error) => {
            report(cx, format!("Could not save the courier service: {error}"));
            None
        }
    }
}

fn add_route(cx: &mut Shared, setup: &TradeRouteSetup) -> Option<i64> {
    let (Some(from), Some(to)) = (
        station_system(cx, setup.from_station),
        station_system(cx, setup.to_station),
    ) else {
        report(
            cx,
            "Could not save the freight route: the station is unknown.".to_owned(),
        );
        return None;
    };
    match cx.store.add_route(from, to) {
        Ok(id) => Some(id),
        Err(error) => {
            report(cx, format!("Could not save the freight route: {error}"));
            None
        }
    }
}

fn persist(ctx: &Context, cx: &mut Shared, state: &State) {
    if let Err(error) = cx.store.save_trade_route_setup(NAME, &state.setup) {
        report(cx, format!("Could not save the trade route setup: {error}"));
    }
    books::clear_cache(ctx);
    ctx.request_repaint();
}

/// Saves only the card, leaving the service's name, route kind and jumps override as stored.
fn save_card(ctx: &Context, cx: &mut Shared, state: &mut State) {
    let Some(id) = choose_service(cx, state) else {
        return;
    };
    let Some(mut service) = state.service.clone() else {
        return;
    };
    if let Err(error) = cx.store.update_service(
        id,
        &service.name,
        &state.card,
        service.route_kind,
        service.jumps_override,
    ) {
        report(cx, format!("Could not save the courier card: {error}"));
    }
    service.card = state.card.clone();
    state.service = Some(service);
    state.setup.service = Some(id);
    state.saved_card = state.card.clone();
    persist(ctx, cx, state);
}

/// The freight jumps the service charges for, else the shortest gate route.
fn freight_jumps(ui: &Ui, state: &State, cx: &Shared) -> Option<u32> {
    state
        .service
        .as_ref()
        .and_then(|service| service.jumps_override)
        .or_else(|| books::route_jumps(ui, &state.setup, cx))
}

fn set_cargo(state: &mut State, ctx: &Context, cx: &mut Shared, volume: Volume) {
    state.setup.cargo = volume;
    clear_error(state, Field::Cargo);
    persist(ctx, cx, state);
}

fn commit(state: &mut State, ctx: &Context, cx: &mut Shared, field: Field) {
    let Some(text) = state.texts.get_mut(field) else {
        return;
    };
    let text = text.trim().to_owned();
    if field == Field::BuyFillDays {
        commit_fill_days(state, ctx, cx, &text);
        return;
    }
    if field == Field::StructureFee {
        commit_structure_fee(state, ctx, cx, &text);
        return;
    }
    let (label, kind) = match field {
        Field::Cargo => ("m³", FieldKind::M3),
        Field::Budget => ("Budget", FieldKind::Isk),
        Field::BuyFillDays | Field::StructureFee | Field::Station => return,
        Field::Margin => ("Margin", FieldKind::Percent),
        Field::PerContract => ("ISK/contract", FieldKind::Isk),
        Field::PerM3 => ("ISK/m³", FieldKind::Isk),
        Field::PerJump => ("ISK/jump", FieldKind::Isk),
        Field::Collateral => ("Collateral %", FieldKind::Percent),
        Field::Minimum => ("Minimum", FieldKind::Isk),
        Field::MaxM3 => ("Largest contract", FieldKind::M3),
        Field::MaxCollateral => ("Max collateral", FieldKind::Isk),
    };
    let parsed = match parse_field(label, &text, kind) {
        Ok(parsed) => parsed,
        Err(message) => {
            error(state, cx, field, &message);
            return;
        }
    };
    match (field, parsed) {
        // Cargo has no empty value: a blank field is left as it was, not saved as zero.
        (Field::Cargo, None) => clear_error(state, field),
        (Field::Cargo, Some(FieldValue::M3(volume))) if volume > Volume::default() => {
            if volume != state.setup.cargo {
                set_cargo(state, ctx, cx, volume);
            } else {
                clear_error(state, field);
            }
        }
        (Field::Cargo, Some(_)) => error(state, cx, field, "Cargo must be more than 0 m³."),
        // An empty budget removes the limit, so the change is saved like any other.
        (Field::Budget, None) => {
            if state.setup.budget.is_some() {
                state.setup.budget = None;
                clear_error(state, field);
                persist(ctx, cx, state);
            } else {
                clear_error(state, field);
            }
        }
        (Field::Budget, Some(FieldValue::Isk(amount))) if amount >= Money::ZERO => {
            if Some(amount) != state.setup.budget {
                state.setup.budget = Some(amount);
                clear_error(state, field);
                persist(ctx, cx, state);
            } else {
                clear_error(state, field);
            }
        }
        (Field::Budget, Some(_)) => error(state, cx, field, "Budget cannot be negative."),
        // An empty margin means no least margin, which is the zero the stored setup reads as blank.
        (Field::Margin, None) => {
            if state.setup.min_margin != Rate::from_ppm(0) {
                state.setup.min_margin = Rate::from_ppm(0);
                clear_error(state, field);
                persist(ctx, cx, state);
            } else {
                clear_error(state, field);
            }
        }
        (Field::Margin, Some(FieldValue::Percent(rate))) if rate < Rate::from_ppm(1_000_000) => {
            if rate != state.setup.min_margin {
                state.setup.min_margin = rate;
                clear_error(state, field);
                persist(ctx, cx, state);
            } else {
                clear_error(state, field);
            }
        }
        (Field::Margin, Some(_)) => error(state, cx, field, "Margin must be less than 100%."),
        (field, value) => {
            if let Some(FieldValue::Isk(amount)) = value
                && amount < Money::ZERO
            {
                error(state, cx, field, &format!("{label} cannot be negative."));
                return;
            }
            if assign_card(state, field, value) {
                clear_error(state, field);
            }
        }
    }
}

/// A whole number of days from 1 to 365, or empty for no limit.
fn commit_fill_days(state: &mut State, ctx: &Context, cx: &mut Shared, text: &str) {
    const MESSAGE: &str = "Fill days must be a whole number from 1 to 365.";
    let days = if text.is_empty() {
        None
    } else {
        match text.parse::<u32>() {
            Ok(days) if (1..=365).contains(&days) => Some(days),
            Ok(_) | Err(_) => {
                error(state, cx, Field::BuyFillDays, MESSAGE);
                return;
            }
        }
    };
    if days == state.buy.fill_days {
        clear_error(state, Field::BuyFillDays);
        return;
    }
    if buy_style::set_fill_days(cx, ctx, days) {
        state.buy.fill_days = days;
        clear_error(state, Field::BuyFillDays);
    }
}

/// The structure's broker rate, 0.00 to 50.00 with two decimals. An empty field on a chosen
/// structure saves 0.00%; a station keeps no structure fee.
fn commit_structure_fee(state: &mut State, ctx: &Context, cx: &mut Shared, text: &str) {
    const MESSAGE: &str = "The broker % must be between 0.00 and 50.00.";
    if state.buy.structure_fee.is_none() {
        clear_error(state, Field::StructureFee);
        return;
    }
    let rate = if text.is_empty() {
        Rate::from_ppm(0)
    } else {
        match parse_field("Broker", text, FieldKind::Percent) {
            Ok(Some(FieldValue::Percent(rate))) => rate,
            Ok(None) => Rate::from_ppm(0),
            Ok(Some(FieldValue::Isk(_) | FieldValue::M3(_))) | Err(_) => {
                error(state, cx, Field::StructureFee, MESSAGE);
                return;
            }
        }
    };
    if rate.ppm() > 500_000 {
        error(state, cx, Field::StructureFee, MESSAGE);
        return;
    }
    if Some(rate) == state.buy.structure_fee {
        clear_error(state, Field::StructureFee);
        return;
    }
    if buy_style::set_structure_fee(cx, ctx, Some(rate)) {
        state.buy.structure_fee = Some(rate);
        state.texts.structure_fee = buy_style::percent_two(rate);
        clear_error(state, Field::StructureFee);
    }
}

fn assign_card(state: &mut State, field: Field, value: Option<FieldValue>) -> bool {
    let isk = |value: Option<FieldValue>| match value {
        Some(FieldValue::Isk(amount)) => Some(Some(amount)),
        None => Some(None),
        Some(FieldValue::M3(_) | FieldValue::Percent(_)) => None,
    };
    match field {
        Field::PerContract => match isk(value) {
            Some(amount) => state.card.per_contract = amount,
            None => return false,
        },
        Field::PerM3 => match isk(value) {
            Some(amount) => state.card.per_m3 = amount,
            None => return false,
        },
        Field::PerJump => match isk(value) {
            Some(amount) => state.card.per_jump = amount,
            None => return false,
        },
        Field::Minimum => match isk(value) {
            Some(amount) => state.card.minimum = amount,
            None => return false,
        },
        Field::MaxCollateral => match isk(value) {
            Some(amount) => state.card.max_collateral = amount,
            None => return false,
        },
        Field::Collateral => match value {
            Some(FieldValue::Percent(rate)) => state.card.collateral = Some(rate),
            None => state.card.collateral = None,
            Some(FieldValue::Isk(_) | FieldValue::M3(_)) => return false,
        },
        Field::MaxM3 => match value {
            Some(FieldValue::M3(volume)) => state.card.max_m3 = Some(volume),
            None => state.card.max_m3 = None,
            Some(FieldValue::Isk(_) | FieldValue::Percent(_)) => return false,
        },
        Field::Cargo
        | Field::Budget
        | Field::BuyFillDays
        | Field::StructureFee
        | Field::Margin
        | Field::Station => return false,
    }
    true
}

fn close(state: &mut State, ctx: &Context, cx: &mut Shared) {
    let Some(chip) = state.chip else {
        return;
    };
    let fields: &[Field] = match chip {
        Chip::Cargo => &[Field::Cargo],
        Chip::Budget => &[Field::Budget],
        Chip::Buy => &[Field::BuyFillDays, Field::StructureFee],
        Chip::Margin => &[Field::Margin],
        Chip::Freight => &[
            Field::PerContract,
            Field::PerM3,
            Field::PerJump,
            Field::Collateral,
            Field::Minimum,
            Field::MaxM3,
            Field::MaxCollateral,
        ],
        Chip::From | Chip::To | Chip::Sell | Chip::Taxes => &[],
    };
    for &field in fields {
        commit(state, ctx, cx, field);
    }
    if chip == Chip::Freight && state.card != state.saved_card {
        save_card(ctx, cx, state);
    }
    state.chip = None;
    state.rect = Rect::NOTHING;
    state.errors.clear();
    state.focus = None;
    state.query.clear();
    state.results.clear();
}

/// Draws the menu of the owning chip, in a single popup four points below it.
pub fn show(
    ui: &mut Ui,
    cx: &mut Shared,
    books: &[Book],
    inputs: &[RouteInput<'_>],
    chips: &[(Chip, Rect)],
) {
    let ctx = ui.ctx().clone();
    let mut state = load(&ctx);
    let outside = ctx.input(|input| {
        (input.key_pressed(Key::Escape))
            || (input.pointer.primary_clicked()
                && input.pointer.interact_pos().is_some_and(|at| {
                    !state.rect.contains(at) && !chips.iter().any(|(_, rect)| rect.contains(at))
                }))
    });
    if outside {
        close(&mut state, &ctx, cx);
    }
    let Some(chip) = state.chip else {
        store(&ctx, state);
        return;
    };
    let Some(anchor) = chips
        .iter()
        .find(|(open, _)| *open == chip)
        .map(|(_, rect)| *rect)
    else {
        state.chip = None;
        store(&ctx, state);
        return;
    };
    let pos = position(ui.max_rect(), anchor, chip);
    let style = cx.style;
    let frame = menu_frame(&style);
    let width = frame_width(chip) - 12.0;
    let response = Area::new(key())
        .order(Order::Foreground)
        .fixed_pos(pos)
        .default_width(width)
        .show(&ctx, |ui| {
            ui.style_mut().override_font_id = Some(FontId::proportional(13.0));
            ui.spacing_mut().item_spacing.y = 0.0;
            frame.show(ui, |ui| {
                ui.set_width(width);
                draw(ui, cx, &mut state, chip, books, inputs);
            });
        });
    state.rect = if state.chip.is_some() {
        response.response.rect
    } else {
        Rect::NOTHING
    };
    store(&ctx, state);
}

fn frame_width(chip: Chip) -> f32 {
    match chip {
        Chip::Buy => BUY_WIDTH,
        Chip::Freight | Chip::From | Chip::To => WIDE_WIDTH,
        Chip::Cargo | Chip::Budget | Chip::Sell | Chip::Margin | Chip::Taxes => CARGO_WIDTH,
    }
}

/// The menu's top-left: under the chip, kept inside the page's own bounds rather than the
/// window's, so it never hangs over the margin around the page.
fn position(page: Rect, anchor: Rect, chip: Chip) -> Pos2 {
    let width = frame_width(chip);
    let wanted = match chip {
        // The buy menu's right edge sits on the chip's right edge.
        Chip::Buy => anchor.right() - width,
        Chip::From
        | Chip::To
        | Chip::Cargo
        | Chip::Budget
        | Chip::Sell
        | Chip::Margin
        | Chip::Taxes
        | Chip::Freight => anchor.left(),
    };
    let x = wanted
        .min(page.right() - width - 8.0)
        .max(page.left() + 8.0);
    pos2(x, anchor.bottom() + 4.0)
}

fn menu_frame(style: &Style) -> Frame {
    Frame::new()
        .fill(style.panel)
        .stroke(Stroke::new(1.0, style.tick))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(6.0)
        .shadow(Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(140),
        })
}

fn draw(
    ui: &mut Ui,
    cx: &mut Shared,
    state: &mut State,
    chip: Chip,
    books: &[Book],
    inputs: &[RouteInput<'_>],
) {
    let style = cx.style;
    match chip {
        Chip::Cargo => cargo(ui, &style, cx, state),
        Chip::Budget => {
            number_field(ui, cx, state, Field::Budget, "Budget", "ISK", 110.0);
            hint(ui, &style, "ISK you will spend; empty means no limit.");
        }
        Chip::Buy => buy(ui, &style, cx, state),
        Chip::Sell => sell(ui, &style, cx, state),
        Chip::Margin => {
            number_field(ui, cx, state, Field::Margin, "Least margin", "%", 110.0);
            hint(ui, &style, "The least profit per ISK worth a run.");
        }
        Chip::Taxes => taxes(ui, &style),
        Chip::From | Chip::To => station(ui, &style, cx, state, chip),
        Chip::Freight => freight(ui, cx, state, books, inputs),
    }
}

fn cargo(ui: &mut Ui, style: &Style, cx: &mut Shared, state: &mut State) {
    for (volume, label, note) in [
        (125_000_000, "12,500 m³", "Blockade runner"),
        (625_000_000, "62,500 m³", "Deep space transport"),
        (9_500_000_000, "950,000 m³", "Freighter, fitted"),
    ] {
        if option(
            ui,
            style,
            state.setup.cargo.ten_thousandths() == volume,
            label,
            note,
        ) && state.setup.cargo.ten_thousandths() != volume
        {
            set_cargo(state, ui.ctx(), cx, Volume::from_ten_thousandths(volume));
        }
    }
    ui.add_space(6.0);
    ui.painter().hline(
        ui.available_rect_before_wrap().x_range(),
        ui.cursor().top() + 0.5,
        Stroke::new(1.0, style.line),
    );
    number_field(ui, cx, state, Field::Cargo, "Other", "m³", 110.0);
    hint(
        ui,
        style,
        "The hold of the ship you fly. Saved with your setup.",
    );
}

fn sell(ui: &mut Ui, style: &Style, cx: &mut Shared, state: &mut State) {
    use mop_store::plans::SellMode;
    for (mode, label, note) in [
        (SellMode::BuyOrders, "into buy orders", "sell at the bid"),
        (SellMode::SellOrder, "list and wait", "list at Amarr VIII"),
    ] {
        if option(ui, style, state.setup.sell_mode == mode, label, note)
            && state.setup.sell_mode != mode
        {
            state.setup.sell_mode = mode;
            persist(ui.ctx(), cx, state);
        }
    }
    hint(ui, style, "Where the cargo is sold. Saved with your setup.");
}

fn buy(ui: &mut Ui, style: &Style, cx: &mut Shared, state: &mut State) {
    if option(
        ui,
        style,
        state.buy.style == BuyStyle::SellOrders,
        "From sell orders now",
        "pay the asking price, no broker fee",
    ) && state.buy.style != BuyStyle::SellOrders
        && buy_style::set_style(cx, ui.ctx(), BuyStyle::SellOrders)
    {
        state.buy.style = BuyStyle::SellOrders;
    }
    if option(
        ui,
        style,
        state.buy.style == BuyStyle::BuyOrder,
        "Place a buy order",
        "bid lower and wait, broker fee",
    ) && state.buy.style != BuyStyle::BuyOrder
        && buy_style::set_style(cx, ui.ctx(), BuyStyle::BuyOrder)
    {
        state.buy.style = BuyStyle::BuyOrder;
        state.texts.buy_fill_days = state
            .buy
            .fill_days
            .map_or_else(String::new, |days| days.to_string());
    }
    if state.buy.style != BuyStyle::BuyOrder {
        return;
    }
    ui.add_space(6.0);
    ui.painter().hline(
        ui.available_rect_before_wrap().x_range(),
        ui.cursor().top() + 0.5,
        Stroke::new(1.0, style.line),
    );
    let region = source_region(cx, state.setup.from_station);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = 8.0;
    row.add_sized(
        vec2(120.0, 32.0),
        Label::new(RichText::new("Fill within").color(style.mute)),
    );
    inline(&mut row, style, cx, state, Field::BuyFillDays, 64.0);
    row.label(RichText::new(format!("days of sales in {region}")).color(style.mute));
    if let Some(error) = state.errors.get(&Field::BuyFillDays) {
        row.label(RichText::new(error.as_str()).color(style.neg));
    }
    placed_in(ui, style, cx, state);
    let from = station_name(state.setup.from_station, cx);
    hint_wrapped(
        ui,
        style,
        &format!(
            "Your bid is one price step over the best buy order that reaches {from}. A run never counts on more units than sell in the days above; leave it empty for no limit."
        ),
    );
}

/// The source region of the From station, as the fill-days label names it.
fn source_region(cx: &Shared, station: i64) -> String {
    let Some(sde) = cx.sde.as_ref() else {
        return "the source region".to_owned();
    };
    let Some(station) = sde.station(station).ok().flatten() else {
        return "the source region".to_owned();
    };
    let Some(system) = sde.system(station.system_id).ok().flatten() else {
        return "the source region".to_owned();
    };
    system.region_name
}

/// The two places a buy order can wait: the NPC station of the From chip, with the broker fee the
/// Taxes chip holds, or a player structure with its own rate.
fn placed_in(ui: &mut Ui, style: &Style, cx: &mut Shared, state: &mut State) {
    let from = station_name(state.setup.from_station, cx);
    let broker = books::broker_rate(&state.fees);
    let note = format!("· {}% broker, from Taxes", broker.to_percent_string());
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = 8.0;
    row.add_sized(
        vec2(120.0, 32.0),
        Label::new(RichText::new("Order placed in").color(style.mute)),
    );
    let station_chosen = state.buy.structure_fee.is_none();
    let radio_width = row.available_width();
    let at_station = radio(
        &mut row,
        style,
        radio_width,
        station_chosen,
        &from,
        Some(&note),
    );
    if at_station && state.buy.structure_fee.is_some() {
        let ctx = ui.ctx().clone();
        if buy_style::set_structure_fee(cx, &ctx, None) {
            state.buy.structure_fee = None;
            state.texts.structure_fee.clear();
            clear_error(state, Field::StructureFee);
        }
    }

    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = 8.0;
    row.add_sized(vec2(120.0, 32.0), Label::new(""));
    let structure_chosen = state.buy.structure_fee.is_some();
    if radio(
        &mut row,
        style,
        170.0,
        structure_chosen,
        "A player structure",
        None,
    ) && !structure_chosen
    {
        let ctx = row.ctx().clone();
        let free = Rate::from_ppm(0);
        if buy_style::set_structure_fee(cx, &ctx, Some(free)) {
            state.buy.structure_fee = Some(free);
            state.texts.structure_fee = buy_style::percent_two(free);
            state.focus = Some(Field::StructureFee);
            clear_error(state, Field::StructureFee);
        }
    }
    inline(&mut row, style, cx, state, Field::StructureFee, 64.0);
    row.label(RichText::new("% broker").color(style.mute));
    if let Some(error) = state.errors.get(&Field::StructureFee) {
        row.label(RichText::new(error.as_str()).color(style.neg));
    }
}

/// A radio row of `width` points, with an optional muted note at its right edge.
fn radio(
    ui: &mut Ui,
    style: &Style,
    width: f32,
    chosen: bool,
    label: &str,
    note: Option<&str>,
) -> bool {
    let width = width.min(ui.available_width()).max(0.0);
    let (rect, response) = ui.allocate_exact_size(vec2(width, 30.0), Sense::click());
    let centre = pos2(rect.left() + 17.0, rect.center().y);
    ui.painter()
        .circle_stroke(centre, 7.0, Stroke::new(1.0, style.tick));
    if chosen {
        ui.painter().circle_filled(centre, 3.0, style.accent);
    }
    ui.painter().text(
        pos2(rect.left() + 34.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.0),
        style.text,
    );
    if let Some(note) = note {
        ui.painter().text(
            pos2(rect.right() - 10.0, rect.center().y),
            Align2::RIGHT_CENTER,
            note,
            FontId::proportional(12.0),
            style.mute,
        );
    }
    response.widget_info(|| WidgetInfo::labeled(WidgetType::RadioButton, ui.is_enabled(), label));
    response.clicked()
}

fn taxes(ui: &mut Ui, style: &Style) {
    hint(ui, style, "Taxes come from Settings > Fees and skills.");
    ui.add_space(2.0);
    if crate::kit::add_small_button(ui, style, "Open Settings", crate::kit::ButtonKind::Act)
        .clicked()
    {
        empty::request(ui.ctx(), Page::Setup);
    }
}

fn station(ui: &mut Ui, style: &Style, cx: &mut Shared, state: &mut State, chip: Chip) {
    let focus = state.focus == Some(Field::Station);
    let query_response = ui.add(
        TextEdit::singleline(&mut state.query)
            .id(key().with("station query"))
            .hint_text("Station name")
            .min_size(vec2(WIDE_WIDTH - 24.0, 26.0))
            .desired_width(WIDE_WIDTH - 24.0),
    );
    query_response
        .widget_info(|| WidgetInfo::labeled(WidgetType::TextEdit, ui.is_enabled(), "Station name"));
    if focus {
        query_response.request_focus();
        state.focus = None;
    }
    if query_response.changed() {
        state.results.clear();
    }
    let enter = query_response.has_focus() && ui.input(|input| input.key_pressed(Key::Enter));
    state.results = search(cx, &state.query);
    let results = state.results.clone();
    for (id, name) in results {
        if option(ui, style, false, &name, "") {
            let ctx = ui.ctx().clone();
            pick_station(&ctx, cx, state, chip, id, &name);
            return;
        }
    }
    hint(
        ui,
        style,
        "NPC stations only. Hubs: Jita 4-4, Amarr VIII, Dodixie IX, Rens VI, Hek VIII.",
    );
    let Some((id, name)) = state.results.first().cloned().filter(|_| enter) else {
        return;
    };
    pick_station(ui.ctx(), cx, state, chip, id, &name);
}

fn search(cx: &mut Shared, query: &str) -> Vec<(i64, String)> {
    let Some(sde) = cx.sde.as_ref() else {
        return Vec::new();
    };
    match sde.search_stations(query, 8) {
        Ok(results) => results,
        Err(error) => {
            report(cx, format!("Could not search the stations: {error}"));
            Vec::new()
        }
    }
}

fn pick_station(
    ctx: &Context,
    cx: &mut Shared,
    state: &mut State,
    chip: Chip,
    id: i64,
    _name: &str,
) {
    match chip {
        Chip::From => state.setup.from_station = id,
        Chip::To => state.setup.to_station = id,
        Chip::Cargo
        | Chip::Budget
        | Chip::Buy
        | Chip::Sell
        | Chip::Margin
        | Chip::Taxes
        | Chip::Freight => return,
    }
    state.setup.service = None;
    state.card = RateCard::default();
    state.service = None;
    books::clear(ctx);
    persist(ctx, cx, state);
    state.chip = None;
    state.rect = Rect::NOTHING;
}

fn freight(
    ui: &mut Ui,
    cx: &mut Shared,
    state: &mut State,
    books: &[Book],
    inputs: &[RouteInput<'_>],
) {
    let style = cx.style;
    if option(
        ui,
        &style,
        state.setup.service.is_none(),
        "I fly it myself",
        "0 ISK",
    ) && state.setup.service.is_some()
    {
        state.setup.service = None;
        persist(ui.ctx(), cx, state);
    }
    if option(
        ui,
        &style,
        state.setup.service.is_some(),
        "A courier contract",
        "rate card below",
    ) && state.setup.service.is_none()
        && let Some(id) = choose_service(cx, state)
    {
        state.setup.service = Some(id);
        persist(ui.ctx(), cx, state);
    }
    ui.add_space(6.0);
    ui.painter().hline(
        ui.available_rect_before_wrap().x_range(),
        ui.cursor().top() + 0.5,
        Stroke::new(1.0, style.line),
    );
    for (field, label, unit, width) in [
        (Field::PerContract, "Per contract", "ISK", 110.0),
        (Field::PerM3, "Per m³", "ISK", 110.0),
        (Field::PerJump, "Per jump", "ISK", 110.0),
        (Field::Collateral, "Collateral", "% of cargo value", 90.0),
        (Field::Minimum, "Minimum", "ISK", 110.0),
    ] {
        number_field(ui, cx, state, field, label, unit, width);
    }
    largest(ui, &style, cx, state);
    let jumps = freight_jumps(ui, state, cx);
    let line = freight_line(&state.setup, &state.card, books, inputs, jumps, cx);
    hint(ui, &style, &line);
}

/// The last row holds the two limits of one contract side by side.
fn largest(ui: &mut Ui, style: &Style, cx: &mut Shared, state: &mut State) {
    let (rect, _) = ui.allocate_exact_size(vec2(WIDE_WIDTH - 12.0, 32.0), Sense::hover());
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = 8.0;
    row.label(RichText::new("Largest contract").color(style.mute));
    inline(&mut row, style, cx, state, Field::MaxM3, 110.0);
    row.label(RichText::new("m³ ·").color(style.mute));
    inline(&mut row, style, cx, state, Field::MaxCollateral, 90.0);
    row.label(RichText::new("B ISK").color(style.mute));
    for field in [Field::MaxM3, Field::MaxCollateral] {
        if let Some(error) = state.errors.get(&field) {
            row.label(RichText::new(error.as_str()).color(style.neg));
        }
    }
}

fn inline(
    ui: &mut Ui,
    style: &Style,
    cx: &mut Shared,
    state: &mut State,
    field: Field,
    width: f32,
) {
    let Some(text) = state.texts.get_mut(field) else {
        return;
    };
    let focused = state.focus == Some(field);
    let response = ui.add(
        TextEdit::singleline(text)
            .id(key().with(field.key()))
            .horizontal_align(Align::Max)
            .frame(
                Frame::new()
                    .fill(style.bg)
                    .stroke(Stroke::new(
                        1.0,
                        if focused { style.accent } else { style.line },
                    ))
                    .corner_radius(CornerRadius::same(2))
                    .inner_margin(vec2(6.0, 4.0)),
            )
            .min_size(vec2(width, 26.0))
            .desired_width(width),
    );
    if focused {
        response.request_focus();
        state.focus = None;
    }
    if (response.has_focus() || response.lost_focus())
        && ui.input(|input| input.key_pressed(Key::Enter))
    {
        let ctx = ui.ctx().clone();
        commit(state, &ctx, cx, field);
        if state.card != state.saved_card {
            save_card(&ctx, cx, state);
        }
    }
    if field == Field::StructureFee {
        response
            .widget_info(|| WidgetInfo::labeled(WidgetType::TextEdit, ui.is_enabled(), "Broker %"));
    }
}

fn number_field(
    ui: &mut Ui,
    cx: &mut Shared,
    state: &mut State,
    field: Field,
    label: &str,
    unit: &str,
    width: f32,
) -> egui::Response {
    let style = cx.style;
    let focused = state.focus == Some(field);
    let total = (120.0 + 8.0 + width + 8.0 + 110.0).min(ui.available_width());
    let (rect, _) = ui.allocate_exact_size(vec2(total, 32.0), Sense::hover());
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = 8.0;
    let caption = (!label.is_empty()).then(|| row.label(RichText::new(label).color(style.mute)));
    let Some(text) = state.texts.get_mut(field) else {
        return row.horizontal(|ui| ui.label(unit)).response;
    };
    let edit = TextEdit::singleline(text)
        .id(key().with(field.key()))
        .horizontal_align(Align::Max)
        .frame(
            Frame::new()
                .fill(style.bg)
                .stroke(Stroke::new(
                    1.0,
                    if focused { style.accent } else { style.line },
                ))
                .corner_radius(CornerRadius::same(2))
                .inner_margin(vec2(6.0, 4.0)),
        )
        .min_size(vec2(width, 26.0))
        .desired_width(width);
    let response = row.add(edit);
    let response = match caption {
        Some(caption) => response.labelled_by(caption.id),
        None => response,
    };
    if focused {
        response.request_focus();
        state.focus = None;
    }
    // A single-line edit gives up focus on Enter, so the press arrives with `lost_focus`.
    if (response.has_focus() || response.lost_focus())
        && row.input(|input| input.key_pressed(Key::Enter))
    {
        let ctx = row.ctx().clone();
        commit(state, &ctx, cx, field);
        if is_card_field(field) && state.card != state.saved_card {
            save_card(&ctx, cx, state);
        }
    }
    if !unit.is_empty() {
        row.label(RichText::new(unit).color(style.mute));
    }
    if let Some(error) = state.errors.get(&field) {
        row.label(RichText::new(error.as_str()).color(style.neg));
    }
    response
}

fn option(ui: &mut Ui, style: &Style, chosen: bool, label: &str, note: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
    if chosen {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(2), style.sel);
        ui.painter().rect_filled(
            Rect::from_min_size(rect.min, vec2(3.0, rect.height())),
            CornerRadius::ZERO,
            style.accent,
        );
    }
    let centre = pos2(rect.left() + 17.0, rect.center().y);
    ui.painter()
        .circle_stroke(centre, 7.0, Stroke::new(1.0, style.tick));
    if chosen {
        ui.painter().circle_filled(centre, 3.0, style.accent);
    }
    ui.painter().text(
        pos2(rect.left() + 34.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.0),
        style.text,
    );
    if !note.is_empty() {
        ui.painter().text(
            pos2(rect.right() - 10.0, rect.center().y),
            Align2::RIGHT_CENTER,
            note,
            FontId::proportional(12.0),
            style.mute,
        );
    }
    response.widget_info(|| WidgetInfo::labeled(WidgetType::RadioButton, ui.is_enabled(), label));
    response.clicked()
}

fn hint(ui: &mut Ui, style: &Style, text: &str) {
    ui.add_space(2.0);
    ui.label(
        RichText::new(text)
            .color(style.mute)
            .font(FontId::proportional(12.0)),
    );
}

fn hint_wrapped(ui: &mut Ui, style: &Style, text: &str) {
    ui.add_space(2.0);
    ui.add(
        Label::new(
            RichText::new(text)
                .color(style.mute)
                .font(FontId::proportional(12.0)),
        )
        .wrap(),
    );
}

fn station_name(id: i64, cx: &Shared) -> String {
    let full = cx.session.place_label(id, cx.sde.as_ref());
    short_station(&full)
}

/// The freight line: the whole quote when books are held, else the card and the route only.
fn freight_line(
    setup: &TradeRouteSetup,
    card: &RateCard,
    books: &[Book],
    inputs: &[RouteInput<'_>],
    jumps: Option<u32>,
    cx: &Shared,
) -> String {
    let route = format!(
        "From {} to {}",
        station_name(setup.from_station, cx),
        station_name(setup.to_station, cx)
    );
    let route = match jumps {
        Some(jumps) => format!("{route}, {jumps} jumps"),
        None => route,
    };
    let card_text = card_line(card);
    if books.is_empty() {
        return format!("{card_text} · {route}");
    }
    let Some(jumps) = jumps else {
        return format!("{card_text} · {route}");
    };
    let Ok(fill) = fill(inputs, setup, jumps, card) else {
        return format!("{card_text} · {route}");
    };
    let per_m3 = card
        .per_m3
        .unwrap_or(Money::ZERO)
        .checked_mul_volume(fill.volume)
        .unwrap_or(Money::ZERO);
    let cost = format!("{} M", millions(fill.cost));
    let collateral = card
        .collateral
        .map_or_else(|| "0".to_owned(), |rate| rate.to_percent_string());
    format!(
        "{card_text} · {route}: {} + {collateral}% of {cost} = {} ISK",
        per_m3.format_isk(),
        fill.freight.format_isk()
    )
}

/// The hold's one quote on the finished books, so fixed charges count once.
fn fill(
    inputs: &[RouteInput<'_>],
    setup: &TradeRouteSetup,
    jumps: u32,
    card: &RateCard,
) -> Result<trade_route::HoldFill, trade_route::RouteError> {
    trade_route::fill_hold(inputs, setup.cargo, setup.budget, jumps, Some(card))
}

fn card_line(card: &RateCard) -> String {
    let mut parts = Vec::new();
    if let Some(amount) = card.per_m3 {
        parts.push(format!("{} ISK/m³", amount.format_isk()));
    }
    if let Some(rate) = card.collateral {
        parts.push(format!("{}% collateral", rate.to_percent_string()));
    }
    if let Some(amount) = card.minimum {
        parts.push(format!("{} minimum", amount.format_isk_short()));
    }
    parts.join(" · ")
}
