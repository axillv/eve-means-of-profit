//! The Freight chip on the hub card and the unsaved pair, and its menu.

use egui::{
    Align, Area, Color32, CornerRadius, Frame, Id, Key, Label, Layout, Order, Rect, Response,
    RichText, Sense, Stroke, StrokeKind, Ui, UiBuilder, WidgetInfo, WidgetType, pos2, vec2,
};
use mop_core::freight::{CargoLine, RateCard, shared_quote};
use mop_core::money::Money;
use mop_store::hubs::Hauling;

use crate::Shared;
use crate::freight_presets::{PRESETS, Preset};
use crate::kit::controls::{self, ChipState, chip};
use crate::kit::fmt::{self, Separators};
use crate::kit::numbers;
use crate::kit::{self, ButtonKind};
use crate::setup::freight::{parse_isk, parse_percent};
use crate::status::Notice;
use crate::theme::{Style, height, space, text, width};

use super::footer;
use super::freight::{self, Choice, Freight};
use super::hub_settings;

/// The width of the menu's contents inside its frame.
const POPUP_INNER: f32 = width::POPOVER - 2.0 * space::XS - 2.0;
/// The width of the bar down the left of the active row.
const CHOSEN_BAR: f32 = 3.0;
/// The height of a one point rule.
const RULE: f32 = 1.0;
/// The width of the unit after an own-rate field.
const UNIT_WIDTH: f32 = space::XL + space::XL;

/// What the caller passes in for the card the chip sits on.
pub struct View<'a> {
    /// The source station of the route.
    pub from_station: i64,
    /// The destination station of the route.
    pub to_station: i64,
    /// The hauling choice in force.
    pub choice: &'a Choice,
    /// The freight worked out for the choice in force.
    pub freight: &'a Freight,
    /// The rows the footer shows, in drawn order.
    pub rows: &'a [footer::Shown],
}

/// The chip's menu state kept between frames.
#[derive(Debug)]
pub struct Menu {
    open: bool,
    popup: Rect,
    services: ServicesCache,
    quotes: QuotesCache,
    fields: OwnFields,
    save: SavePrompt,
    /// Why the last preset click added no service.
    preset_error: Option<String>,
}

impl Default for Menu {
    fn default() -> Self {
        Self {
            open: false,
            popup: Rect::NOTHING,
            services: ServicesCache::default(),
            quotes: QuotesCache::default(),
            fields: OwnFields::default(),
            save: SavePrompt::default(),
            preset_error: None,
        }
    }
}

#[derive(Debug, Default)]
struct ServicesCache {
    key: Option<ServicesKey>,
    from_system: Option<u32>,
    to_system: Option<u32>,
    services: Vec<MenuService>,
    generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ServicesKey {
    from_station: i64,
    to_station: i64,
    revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MenuService {
    id: i64,
    name: String,
    freight: Freight,
}

#[derive(Debug, Default)]
struct QuotesCache {
    key: Option<QuoteKey>,
    services: Vec<Option<Money>>,
    own: Option<Money>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct QuoteKey {
    cargo: Vec<CargoLine>,
    rows_empty: bool,
    own_rates: RateCard,
    from_system: Option<u32>,
    to_system: Option<u32>,
    services_generation: u64,
}

#[derive(Debug, Default)]
struct OwnFields {
    /// The separators the fields are written with.
    sep: Separators,
    card: RateCard,
    rate: String,
    collateral: String,
    minimum: String,
    rate_error: Option<String>,
    collateral_error: Option<String>,
    minimum_error: Option<String>,
}

impl OwnFields {
    /// Writes the fields with the player's separators, which is also how they are read back.
    fn use_separators(&mut self, sep: Separators) {
        let from = std::mem::replace(&mut self.sep, sep);
        for text in [&mut self.rate, &mut self.collateral, &mut self.minimum] {
            *text = fmt::restyle(text, from, sep);
        }
    }

    fn reset(&mut self, card: RateCard) {
        let sep = self.sep;
        self.rate = card
            .per_m3
            .map(|amount| {
                fmt::restyle(&hub_settings::money_text(amount), Separators::CommaDot, sep)
            })
            .unwrap_or_default();
        self.collateral = card
            .collateral
            .map(|rate| fmt::field(&rate.to_percent_string(), sep))
            .unwrap_or_default();
        self.minimum = card
            .minimum
            .map(|amount| {
                fmt::restyle(&hub_settings::money_text(amount), Separators::CommaDot, sep)
            })
            .unwrap_or_default();
        self.rate_error = None;
        self.collateral_error = None;
        self.minimum_error = None;
        self.card = card;
    }
}

#[derive(Debug, Default)]
struct SavePrompt {
    open: bool,
    name: String,
    error: Option<String>,
}

impl SavePrompt {
    fn close(&mut self) {
        self.open = false;
        self.name.clear();
        self.error = None;
    }
}

/// One row the player can choose in the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowChoice {
    NotCounted,
    Myself,
    Service(i64),
    OwnRates,
}

#[derive(Debug, Default)]
struct BodyResult {
    row: Option<RowChoice>,
    preset: Option<&'static Preset>,
    fields_changed: bool,
    save_service: bool,
    edit_services: bool,
}

impl Menu {
    /// Whether the menu is open, with its fields written in the player's separators.
    fn opened(&mut self, sep: Separators) -> bool {
        self.fields.use_separators(sep);
        self.open
    }

    fn begin(&mut self, view: &View<'_>) {
        self.fields.reset(view.choice.own_rates.clone());
        self.save.close();
        self.preset_error = None;
    }

    /// Refreshes the route's services and the menu's amounts only when something they depend on
    /// changed. While nothing changed this reads no store rows and quotes no cargo.
    fn sync(&mut self, cx: &mut Shared, view: &View<'_>) {
        let key = ServicesKey {
            from_station: view.from_station,
            to_station: view.to_station,
            revision: cx.store.revision(),
        };
        if self.services.key.as_ref() != Some(&key) {
            let from_system =
                freight::place_system(view.from_station, cx.sde.as_ref(), &cx.session);
            let to_system = freight::place_system(view.to_station, cx.sde.as_ref(), &cx.session);
            let services = match freight::route_services(
                &mut cx.store,
                cx.sde.as_ref(),
                from_system,
                to_system,
            ) {
                Ok(list) => list
                    .into_iter()
                    .map(|found| MenuService {
                        id: found.service.id,
                        name: found.name,
                        freight: found.freight,
                    })
                    .collect::<Vec<_>>(),
                Err(error) => {
                    cx.notices.push(Notice::error(error));
                    Vec::new()
                }
            };
            if services != self.services.services {
                self.services.generation = self.services.generation.saturating_add(1);
            }
            self.services.services = services;
            self.services.from_system = from_system;
            self.services.to_system = to_system;
            self.services.key = Some(key);
        }
        if self.fields.card != view.choice.own_rates {
            self.fields.reset(view.choice.own_rates.clone());
        }
        let key = QuoteKey {
            cargo: cargo_lines(view.rows),
            rows_empty: view.rows.is_empty(),
            own_rates: self.fields.card.clone(),
            from_system: self.services.from_system,
            to_system: self.services.to_system,
            services_generation: self.services.generation,
        };
        if self.quotes.key.as_ref() == Some(&key) {
            return;
        }
        let own_freight = freight::own_rates_at(
            cx.sde.as_ref(),
            key.from_system,
            key.to_system,
            &key.own_rates,
        );
        self.quotes.own = quote_amount(&own_freight, &key.cargo, key.rows_empty);
        self.quotes.services = self
            .services
            .services
            .iter()
            .map(|service| quote_amount(&service.freight, &key.cargo, key.rows_empty))
            .collect();
        self.quotes.key = Some(key);
    }
}

/// The chip's value, whether it is stale, and the reason for an unknown freight.
fn freight_chip_text(freight: &Freight) -> (String, bool, Option<&str>) {
    match freight {
        Freight::NotCounted => ("Not counted".to_owned(), true, None),
        Freight::Myself => ("Self".to_owned(), false, None),
        Freight::Card { name, .. } => (name.clone(), false, None),
        Freight::Unknown(reason) => ("Unknown".to_owned(), true, Some(reason.as_str())),
    }
}

fn cargo_lines(rows: &[footer::Shown]) -> Vec<CargoLine> {
    rows.iter()
        .filter(|row| row.units > 0)
        .map(|row| CargoLine {
            type_id: row.type_id,
            units: row.units,
            unit_volume: row.unit_volume,
            unit_value: row.unit_value,
        })
        .collect()
}

/// What one choice would charge the rows on screen, or `None` when it is a dash.
fn quote_amount(freight: &Freight, cargo: &[CargoLine], rows_empty: bool) -> Option<Money> {
    if rows_empty {
        return None;
    }
    match freight {
        Freight::Card { card, jumps, .. } => shared_quote(card, *jumps, cargo)
            .ok()
            .map(|shared| shared.quote.total),
        Freight::NotCounted | Freight::Myself | Freight::Unknown(_) => None,
    }
}

/// Draws the Freight chip and, while it is open, its menu. Returns the changed choice when the
/// player picked a row, changed an own rate or saved a service.
pub fn show(ui: &mut Ui, cx: &mut Shared, menu: &mut Menu, view: &View<'_>) -> Option<Choice> {
    let style = cx.style;
    let sep = numbers::style(ui.ctx()).separators;
    let (value, warn, reason) = freight_chip_text(view.freight);
    let was_open = menu.opened(sep);
    let state = if was_open {
        ChipState::Open
    } else if warn {
        ChipState::Warn
    } else {
        ChipState::Plain
    };
    let anchor = chip(ui, &style, "Freight", &value, state);
    let anchor = if let Some(reason) = reason {
        anchor.on_hover_text(reason)
    } else {
        anchor
    };
    let clicked_chip = anchor.clicked();
    if clicked_chip && !was_open {
        menu.begin(view);
        menu.open = true;
    }
    let closing_click = was_open && clicked_chip;
    let draw_popup = was_open || menu.open;
    if !draw_popup {
        return None;
    }
    let outside = was_open
        && ui.input(|input| {
            input.key_pressed(Key::Escape)
                || (input.pointer.primary_clicked()
                    && input
                        .pointer
                        .interact_pos()
                        .is_some_and(|at| !menu.popup.contains(at) && !anchor.rect.contains(at)))
        });
    let mut close = closing_click || outside;
    if menu.open {
        menu.sync(cx, view);
    }
    let mut result = BodyResult::default();
    let x = (anchor.rect.left())
        .min(ui.ctx().content_rect().right() - width::POPOVER - 2.0 * space::XS)
        .max(space::XS);
    let shown = Area::new(Id::new("markets freight menu"))
        .order(Order::Foreground)
        .fixed_pos(pos2(x, anchor.rect.bottom() + space::XS))
        .show(ui.ctx(), |ui| {
            popup_body(ui, &style, menu, view, sep, &mut result);
        });
    menu.popup = shown.response.rect;
    if result.edit_services {
        hub_settings::open_freight_services(ui.ctx());
        close = true;
    }
    let change = changed_choice(cx, menu, view, &result);
    if close {
        menu.open = false;
        menu.save.close();
    }
    change
}

/// The choice the menu asks for this frame, after saving or adding the service it names.
fn changed_choice(
    cx: &mut Shared,
    menu: &mut Menu,
    view: &View<'_>,
    result: &BodyResult,
) -> Option<Choice> {
    let mut change = None;
    if result.save_service {
        let saved = freight::save_service(
            &mut cx.store,
            cx.sde.as_ref(),
            &cx.session,
            view.from_station,
            view.to_station,
            &menu.save.name,
            &menu.fields.card,
        );
        match saved {
            Ok(id) => {
                menu.save.close();
                let candidate = Choice {
                    hauling: Hauling::Service,
                    service: Some(id),
                    own_rates: menu.fields.card.clone(),
                };
                if candidate != *view.choice {
                    change = Some(candidate);
                }
            }
            Err(error) => menu.save.error = Some(error),
        }
    } else if let Some(preset) = result.preset {
        let added = freight::add_preset(
            &mut cx.store,
            cx.sde.as_ref(),
            &cx.session,
            view.from_station,
            view.to_station,
            preset,
        );
        match added {
            Ok(id) => {
                menu.preset_error = None;
                change = Some(choice_for(
                    RowChoice::Service(id),
                    view,
                    menu.fields.card.clone(),
                ));
            }
            Err(error) => menu.preset_error = Some(error),
        }
    } else if let Some(row) = result.row {
        menu.preset_error = None;
        let candidate = choice_for(row, view, menu.fields.card.clone());
        if candidate != *view.choice {
            change = Some(candidate);
        }
    } else if result.fields_changed {
        let candidate = Choice {
            hauling: view.choice.hauling,
            service: view.choice.service,
            own_rates: menu.fields.card.clone(),
        };
        if candidate != *view.choice {
            change = Some(candidate);
        }
    }
    change
}

fn choice_for(row: RowChoice, view: &View<'_>, card: RateCard) -> Choice {
    match row {
        RowChoice::NotCounted => Choice {
            hauling: Hauling::NotCounted,
            service: view.choice.service,
            own_rates: card,
        },
        RowChoice::Myself => Choice {
            hauling: Hauling::Myself,
            service: view.choice.service,
            own_rates: card,
        },
        RowChoice::Service(id) => Choice {
            hauling: Hauling::Service,
            service: Some(id),
            own_rates: card,
        },
        RowChoice::OwnRates => Choice {
            hauling: Hauling::OwnRates,
            service: view.choice.service,
            own_rates: card,
        },
    }
}

fn popup_frame(style: &Style) -> Frame {
    Frame::NONE
        .fill(style.panel)
        .stroke(Stroke::new(1.0, style.tick))
        .corner_radius(CornerRadius::same(style.radius))
        .inner_margin(space::XS)
}

fn popup_body(
    ui: &mut Ui,
    style: &Style,
    menu: &mut Menu,
    view: &View<'_>,
    sep: Separators,
    result: &mut BodyResult,
) {
    popup_frame(style).show(ui, |ui| {
        ui.set_width(POPUP_INNER);
        ui.spacing_mut().item_spacing.y = 0.0;
        let active = view.choice.hauling;
        if menu_row(ui, style, "Not counted", "", active == Hauling::NotCounted) {
            result.row = Some(RowChoice::NotCounted);
        }
        if menu_row(ui, style, "Self", "0", active == Hauling::Myself) {
            result.row = Some(RowChoice::Myself);
        }
        for (index, service) in menu.services.services.iter().enumerate() {
            let amount = menu
                .quotes
                .services
                .get(index)
                .copied()
                .flatten()
                .map_or_else(|| fmt::MISSING.to_owned(), |amount| fmt::short(amount, sep));
            let chosen = active == Hauling::Service && view.choice.service == Some(service.id);
            if menu_row(ui, style, &service.name, &amount, chosen) {
                result.row = Some(RowChoice::Service(service.id));
            }
        }
        let own_amount = menu
            .quotes
            .own
            .map_or_else(|| fmt::MISSING.to_owned(), |amount| fmt::short(amount, sep));
        if menu_row(
            ui,
            style,
            "Own rates",
            &own_amount,
            active == Hauling::OwnRates,
        ) {
            result.row = Some(RowChoice::OwnRates);
        }
        if active == Hauling::OwnRates {
            let rate = own_field_row(
                ui,
                style,
                "Rate",
                "ISK/m³",
                &mut menu.fields.rate,
                menu.fields.rate_error.as_deref(),
            );
            if committed(ui, &rate) && commit_rate(&mut menu.fields) {
                result.fields_changed = true;
            }
            let collateral = own_field_row(
                ui,
                style,
                "Collateral",
                "%",
                &mut menu.fields.collateral,
                menu.fields.collateral_error.as_deref(),
            );
            if committed(ui, &collateral) && commit_collateral(&mut menu.fields) {
                result.fields_changed = true;
            }
            let minimum = own_field_row(
                ui,
                style,
                "Minimum",
                "ISK",
                &mut menu.fields.minimum,
                menu.fields.minimum_error.as_deref(),
            );
            if committed(ui, &minimum) && commit_minimum(&mut menu.fields) {
                result.fields_changed = true;
            }
        }
        ui.add_space(space::XS);
        separator(ui, style);
        preset_rows(ui, style, menu.preset_error.as_deref(), result);
        links_row(ui, style, menu, result);
        if menu.save.open {
            save_prompt(ui, style, menu, result);
        }
    });
}

/// The presets under their heading, each adding its service to this route when clicked.
fn preset_rows(ui: &mut Ui, style: &Style, error: Option<&str>, result: &mut BodyResult) {
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), height::COMPACT), Sense::hover());
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(rect.shrink2(vec2(space::S, 0.0)))
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.label(
        RichText::new("Presets")
            .font(text::SMALL.font())
            .color(style.mute),
    );
    for preset in &PRESETS {
        let (response, clicked) = menu_row_response(ui, style, preset.name, preset.price, false);
        response.on_hover_text(preset.tip);
        if clicked {
            result.preset = Some(preset);
        }
    }
    if let Some(error) = error {
        ui.add(
            Label::new(
                RichText::new(error)
                    .font(text::SMALL.font())
                    .color(style.neg),
            )
            .wrap(),
        );
    }
    ui.add_space(space::XS);
    separator(ui, style);
    ui.add_space(space::XS);
}

fn menu_row(ui: &mut Ui, style: &Style, name: &str, amount: &str, chosen: bool) -> bool {
    menu_row_response(ui, style, name, amount, chosen).1
}

/// Draws one row of the menu. Returns its response, for a tooltip, and whether it was clicked.
fn menu_row_response(
    ui: &mut Ui,
    style: &Style,
    name: &str,
    amount: &str,
    chosen: bool,
) -> (Response, bool) {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height::CONTROL), Sense::click());
    if chosen {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(style.icon_radius), style.sel);
        let bar = Rect::from_min_size(rect.min, vec2(CHOSEN_BAR, rect.height()));
        ui.painter().rect_filled(bar, 0.0, style.accent);
    }
    let font = text::LABEL.font();
    let middle = rect.center().y;
    let name_galley = ui
        .painter()
        .layout_no_wrap(name.to_owned(), font.clone(), style.text);
    let name_pos = pos2(rect.left() + space::S, middle - name_galley.size().y / 2.0);
    part(ui, response.id, "name", name_pos, name_galley.size(), name);
    ui.painter().galley(name_pos, name_galley, style.text);
    if !amount.is_empty() {
        let amount_galley = ui
            .painter()
            .layout_no_wrap(amount.to_owned(), font, style.text);
        let amount_pos = pos2(
            rect.right() - space::S - amount_galley.size().x,
            middle - amount_galley.size().y / 2.0,
        );
        part(
            ui,
            response.id,
            "amount",
            amount_pos,
            amount_galley.size(),
            amount,
        );
        ui.painter().galley(amount_pos, amount_galley, style.text);
    }
    let label = if amount.is_empty() {
        format!("{name} ")
    } else {
        format!("{name} {amount}")
    };
    response
        .widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), label.clone()));
    let clicked = response.clicked();
    (response, clicked)
}

fn part(ui: &Ui, row: Id, salt: &str, pos: egui::Pos2, size: egui::Vec2, label: &str) {
    let rect = Rect::from_min_size(pos, size);
    ui.interact(rect, row.with(salt), Sense::hover())
        .widget_info(|| WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), label));
}

fn separator(ui: &mut Ui, style: &Style) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), RULE), Sense::hover());
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.center().y,
        Stroke::new(1.0, style.line),
    );
}

fn own_field_row(
    ui: &mut Ui,
    style: &Style,
    label: &str,
    unit: &str,
    text: &mut String,
    error: Option<&str>,
) -> Response {
    let mut field = None;
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), height::CONTROL), Sense::hover());
    let inner = Rect::from_min_max(
        pos2(rect.left() + space::S, rect.top()),
        pos2(rect.right() - space::S, rect.bottom()),
    );
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = space::S;
    row.label(
        RichText::new(label)
            .font(text::LABEL.font())
            .color(style.mute),
    );
    row.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.allocate_ui_with_layout(
            vec2(UNIT_WIDTH, height::CONTROL),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.label(
                    RichText::new(unit)
                        .font(text::LABEL.font())
                        .color(style.mute),
                );
            },
        );
        field = Some(controls::text_input(
            ui,
            style,
            text,
            label,
            controls::FIELD_WIDTH,
            Align::Max,
        ));
    });
    let Some(response) = field else {
        return ui.interact(
            Rect::NOTHING,
            ui.id().with("own rate field"),
            Sense::hover(),
        );
    };
    if error.is_some() {
        ui.painter().rect(
            response.rect,
            CornerRadius::same(style.icon_radius),
            Color32::TRANSPARENT,
            Stroke::new(1.0, style.stale),
            StrokeKind::Inside,
        );
    }
    match error {
        Some(error) => response.on_hover_text(error),
        None => response,
    }
}

fn committed(ui: &Ui, response: &Response) -> bool {
    let enter = ui.input(|input| input.key_pressed(Key::Enter));
    response.lost_focus() || (enter && response.has_focus())
}

fn commit_rate(fields: &mut OwnFields) -> bool {
    match parse_isk("Rate", &fmt::typed(fields.rate.trim(), fields.sep)) {
        Ok(parsed) => {
            fields.rate_error = None;
            if fields.card.per_m3 != parsed {
                fields.card.per_m3 = parsed;
                return true;
            }
        }
        Err(error) => fields.rate_error = Some(error),
    }
    false
}

fn commit_collateral(fields: &mut OwnFields) -> bool {
    match parse_percent(
        "Collateral",
        &fmt::typed(fields.collateral.trim(), fields.sep),
    ) {
        Ok(parsed) => {
            fields.collateral_error = None;
            if fields.card.collateral != parsed {
                fields.card.collateral = parsed;
                return true;
            }
        }
        Err(error) => fields.collateral_error = Some(error),
    }
    false
}

fn commit_minimum(fields: &mut OwnFields) -> bool {
    match parse_isk("Minimum", &fmt::typed(fields.minimum.trim(), fields.sep)) {
        Ok(parsed) => {
            fields.minimum_error = None;
            if fields.card.minimum != parsed {
                fields.card.minimum = parsed;
                return true;
            }
        }
        Err(error) => fields.minimum_error = Some(error),
    }
    false
}

fn link(ui: &mut Ui, style: &Style, text: &str) -> Response {
    let response = ui.add(
        Label::new(
            RichText::new(text)
                .font(text::LABEL.font())
                .color(style.accent)
                .underline(),
        )
        .sense(Sense::click()),
    );
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Link, ui.is_enabled(), text));
    response
}

fn links_row(ui: &mut Ui, style: &Style, menu: &mut Menu, result: &mut BodyResult) {
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), height::CONTROL), Sense::hover());
    let inner = Rect::from_min_max(
        pos2(rect.left() + space::S, rect.top()),
        pos2(rect.right() - space::S, rect.bottom()),
    );
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = space::S;
    if link(&mut row, style, "Save as service").clicked() {
        menu.save = SavePrompt {
            open: true,
            name: String::new(),
            error: None,
        };
    }
    row.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if link(ui, style, "Edit services").clicked() {
            result.edit_services = true;
        }
    });
}

fn save_prompt(ui: &mut Ui, style: &Style, menu: &mut Menu, result: &mut BodyResult) {
    ui.add_space(space::XS);
    separator(ui, style);
    ui.add_space(space::XS);
    let mut enter = false;
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), height::CONTROL), Sense::hover());
    let inner = Rect::from_min_max(
        pos2(rect.left() + space::S, rect.top()),
        pos2(rect.right() - space::S, rect.bottom()),
    );
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = space::S;
    row.label(
        RichText::new("Service name")
            .font(text::LABEL.font())
            .color(style.mute),
    );
    let field_width = row.available_width().max(controls::FIELD_WIDTH);
    let response = controls::text_input(
        &mut row,
        style,
        &mut menu.save.name,
        "Service name",
        field_width,
        Align::Min,
    );
    if response.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter)) {
        enter = true;
    }
    let (buttons, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), height::COMPACT), Sense::hover());
    let inner = Rect::from_min_max(
        pos2(buttons.left() + space::S, buttons.top()),
        pos2(buttons.right() - space::S, buttons.bottom()),
    );
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = space::S;
    if kit::add_small_button(&mut row, style, "Save service", ButtonKind::Plain).clicked() {
        result.save_service = true;
    }
    if kit::add_small_button(&mut row, style, "Discard", ButtonKind::Plain).clicked() {
        menu.save.close();
    }
    if enter {
        result.save_service = true;
    }
    if let Some(error) = menu.save.error.as_deref() {
        let (line, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), height::CONTROL), Sense::hover());
        let inner = Rect::from_min_max(
            pos2(line.left() + space::S, line.top()),
            pos2(line.right() - space::S, line.bottom()),
        );
        let mut row = ui.new_child(
            UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::left_to_right(Align::Center)),
        );
        row.label(
            RichText::new(error)
                .font(text::SMALL.font())
                .color(style.neg),
        );
    }
}
