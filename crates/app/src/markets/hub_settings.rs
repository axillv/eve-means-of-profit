//! The `Hub settings` window: edits one saved hub or creates a new one.

use std::collections::BTreeSet;

use egui::{Align, Area, Id, Key, Layout, Modifiers, Order, Rect, RichText, Ui, pos2, vec2};
use mop_core::fees::{BrokerFee, broker_charge, sales_tax};
use mop_core::freight::RateCard;
use mop_core::money::{Money, Rate};
use mop_core::stock::CharacterId;
use mop_core::volume::Volume;
use mop_esi::places::FIRST_STRUCTURE_ID;
use mop_store::hubs::{BuyStyle, Hauling, Hub, Reach};
use mop_store::plans::SellMode;
use mop_store::{FeeSettings, Store};

use super::books::{self, StationFees, broker_rate, sales_rate};
use super::buy_style;
use super::footer;
use super::freight::{self, Freight};
use super::place::PlaceSearch;
use crate::Shared;
use crate::kit::cards::{FormRows, dialog, dialog_form_card, dialog_form_card_with};
use crate::kit::controls::{self, FIELD_WIDTH};
use crate::kit::fmt::{self, Separators};
use crate::kit::notes::{self, DetailLine, DetailReceipt, ValueTone};
use crate::kit::numbers;
use crate::kit::{ButtonKind, add_button, add_small_button};
use crate::setup::freight::{parse_isk, parse_m3, parse_percent};
use crate::status::Notice;
use crate::theme::{Style, space, text, width};

/// What the player did with the window this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    None,
    Saved(i64),
    Deleted(i64),
}

/// The hub settings window.
#[derive(Default)]
pub struct HubSettings {
    editor: Option<Editor>,
}

#[derive(Debug)]
struct Place {
    id: i64,
    name: String,
    search: PlaceSearch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlaceSide {
    From,
    To,
}

/// Whether the Hub card's seller dropdown is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum SellerMenu {
    #[default]
    Closed,
    Open,
}

impl SellerMenu {
    fn is_open(self) -> bool {
        matches!(self, Self::Open)
    }

    fn toggle(&mut self) {
        *self = match self {
            Self::Closed => Self::Open,
            Self::Open => Self::Closed,
        };
    }

    fn close(&mut self) {
        *self = Self::Closed;
    }
}

#[derive(Debug)]
struct PlacePopup {
    open: Option<PlaceSide>,
    rect: Rect,
    anchors: [Rect; 2],
}

#[derive(Debug)]
struct Editor {
    /// The separators the number fields are written with.
    sep: Separators,
    base: Hub,
    name: String,
    from: Place,
    to: Place,
    buy_style: BuyStyle,
    outbid: Reach,
    sell_style: SellMode,
    undercut: Reach,
    fill_days: String,
    buy_fee: String,
    sell_fee: String,
    stock_days: String,
    max_per_item: String,
    min_sold_per_day: String,
    top_n: String,
    hauling: Hauling,
    service: Option<i64>,
    own_rate: String,
    own_jump: String,
    own_contract: String,
    own_collateral: String,
    own_minimum: String,
    own_max_contract: String,
    services: Vec<freight::RouteService>,
    from_system: Option<u32>,
    to_system: Option<u32>,
    service_name: Option<String>,
    service_open: bool,
    service_popup_rect: Rect,
    place_popup: PlacePopup,
    seller: Option<u64>,
    seller_open: SellerMenu,
    seller_anchor: Rect,
    seller_popup_rect: Rect,
    seller_choices: Vec<(Option<u64>, String)>,
    fee_key: Option<FeeKey>,
    fee_view: Option<StationFees>,
    all: bool,
    picked: BTreeSet<CharacterId>,
    confirm_delete: bool,
    error: Option<String>,
    preview: PreviewCache,
}

/// The last `To buy` preview the Freight card drew and the values it was worked out from.
#[derive(Debug, Default)]
struct PreviewCache {
    rows: Vec<footer::Shown>,
    choice: Option<PreviewChoice>,
    sep: Option<Separators>,
    totals: Option<footer::Totals>,
}

/// The values the Selling card's fee rows were last worked out from.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FeeKey {
    seller: Option<u64>,
    station: i64,
    all: bool,
    picked: BTreeSet<CharacterId>,
    logged_in: Vec<(u64, String)>,
    revision: u64,
}

/// One fee receipt's text, ready for the hover card.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FeeReceipt {
    sales_label: String,
    sales_value: String,
    broker_label: String,
    broker_value: String,
    total_value: String,
    source: String,
}

/// The freight choice an unsaved edit asks the preview to count.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PreviewChoice {
    Own {
        card: Result<RateCard, String>,
        from_system: Option<u32>,
        to_system: Option<u32>,
    },
    Service {
        service: Option<mop_store::ServiceRow>,
        from_system: Option<u32>,
        to_system: Option<u32>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ButtonAction {
    None,
    Save,
    Cancel,
    StartDelete,
    ConfirmDelete,
    Keep,
}

impl HubSettings {
    pub fn is_open(&self) -> bool {
        self.editor.is_some()
    }

    /// `hub.id == 0` creates a new hub on save; any other id edits that hub. An empty `characters`
    /// set means all.
    pub fn open(&mut self, hub: Hub, characters: &BTreeSet<CharacterId>, cx: &mut Shared) {
        let sde = cx.sde.as_ref();
        let from_name = cx.session.place_label(hub.from_station, sde);
        let to_name = cx.session.place_label(hub.to_station, sde);
        let seller_choices = seller_options(cx, hub.seller);
        let mut editor = Editor {
            sep: Separators::default(),
            name: hub.name.clone(),
            from: Place {
                id: hub.from_station,
                name: from_name,
                search: PlaceSearch::default(),
            },
            to: Place {
                id: hub.to_station,
                name: to_name,
                search: PlaceSearch::default(),
            },
            buy_style: hub.buy_style,
            outbid: hub.outbid,
            sell_style: hub.sell_style,
            undercut: hub.undercut,
            fill_days: hub
                .fill_days
                .map(|days| days.to_string())
                .unwrap_or_default(),
            buy_fee: hub
                .buy_structure_fee
                .map(buy_style::percent_two)
                .unwrap_or_default(),
            sell_fee: hub
                .sell_structure_fee
                .map(buy_style::percent_two)
                .unwrap_or_default(),
            stock_days: hub.stock_days.to_string(),
            max_per_item: money_text(hub.max_per_item),
            min_sold_per_day: hub.min_sold_per_day.to_string(),
            top_n: hub.top_n.to_string(),
            hauling: hub.hauling,
            service: hub.service,
            own_rate: hub.own_rates.per_m3.map(money_text).unwrap_or_default(),
            own_jump: hub.own_rates.per_jump.map(money_text).unwrap_or_default(),
            own_contract: hub
                .own_rates
                .per_contract
                .map(money_text)
                .unwrap_or_default(),
            own_collateral: hub
                .own_rates
                .collateral
                .map(Rate::to_percent_string)
                .unwrap_or_default(),
            own_minimum: hub.own_rates.minimum.map(money_text).unwrap_or_default(),
            own_max_contract: hub.own_rates.max_m3.map(volume_text).unwrap_or_default(),
            services: Vec::new(),
            from_system: None,
            to_system: None,
            service_name: None,
            service_open: false,
            service_popup_rect: Rect::NOTHING,
            place_popup: PlacePopup {
                open: None,
                rect: Rect::NOTHING,
                anchors: [Rect::NOTHING; 2],
            },
            seller: hub.seller,
            seller_open: SellerMenu::Closed,
            seller_anchor: Rect::NOTHING,
            seller_popup_rect: Rect::NOTHING,
            seller_choices,
            fee_key: None,
            fee_view: None,
            all: characters.is_empty(),
            picked: characters.clone(),
            confirm_delete: false,
            error: None,
            preview: PreviewCache::default(),
            base: hub,
        };
        refresh_route(&mut editor, cx, false);
        self.editor = Some(editor);
    }

    /// Drops the editor and any running search.
    pub fn close(&mut self) {
        self.editor = None;
    }

    pub fn show(&mut self, ui: &mut Ui, cx: &mut Shared, shown: &[footer::Shown]) -> Outcome {
        let editor = &mut self.editor;
        if editor.is_none() {
            return Outcome::None;
        }
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
            *editor = None;
            return Outcome::None;
        }
        if let Some(editor) = editor.as_mut() {
            use_separators(editor, numbers::style(ui.ctx()).separators);
        }
        let title = if editor.as_ref().is_some_and(|ed| ed.base.id == 0) {
            "New hub"
        } else {
            "Hub settings"
        };
        let style = cx.style;
        let confirm_delete = editor.as_ref().is_some_and(|ed| ed.confirm_delete);
        let saved = editor.as_ref().is_some_and(|ed| ed.base.id != 0);
        let mut left_action = ButtonAction::None;
        let mut right_action = ButtonAction::None;
        let close = dialog(
            ui.ctx(),
            &style,
            Id::new("hub settings"),
            title,
            |ui| {
                let Some(ed) = editor.as_mut() else {
                    return;
                };
                draw_cards(ui, cx, ed, shown);
                if let Some(error) = &ed.error {
                    ui.add_space(space::M);
                    ui.colored_label(style.neg, error.as_str());
                }
            },
            |ui| {
                if confirm_delete {
                    ui.label("Delete this hub?");
                    if add_button(ui, &style, "Delete", ButtonKind::Plain).clicked() {
                        left_action = ButtonAction::ConfirmDelete;
                    }
                    if add_button(ui, &style, "Keep", ButtonKind::Plain).clicked() {
                        left_action = ButtonAction::Keep;
                    }
                } else if saved && add_button(ui, &style, "Delete hub", ButtonKind::Plain).clicked()
                {
                    left_action = ButtonAction::StartDelete;
                }
            },
            |ui| {
                if !confirm_delete {
                    if add_button(ui, &style, "Save", ButtonKind::Primary).clicked() {
                        right_action = ButtonAction::Save;
                    }
                    if add_button(ui, &style, "Cancel", ButtonKind::Plain).clicked() {
                        right_action = ButtonAction::Cancel;
                    }
                }
            },
        );
        let action = if left_action != ButtonAction::None {
            left_action
        } else {
            right_action
        };
        if close || action == ButtonAction::Cancel {
            *editor = None;
            return Outcome::None;
        }
        match action {
            ButtonAction::None | ButtonAction::Cancel => Outcome::None,
            ButtonAction::Save => save_clicked(editor, cx),
            ButtonAction::StartDelete => {
                if let Some(ed) = editor.as_mut() {
                    ed.confirm_delete = true;
                }
                Outcome::None
            }
            ButtonAction::Keep => {
                if let Some(ed) = editor.as_mut() {
                    ed.confirm_delete = false;
                }
                Outcome::None
            }
            ButtonAction::ConfirmDelete => delete_clicked(editor, cx),
        }
    }
}

pub(super) fn money_text(amount: Money) -> String {
    let raw = amount.ten_thousandths();
    match (raw.checked_rem(10_000), raw.checked_div(10_000)) {
        (Some(0), Some(whole)) => mop_core::format::group_thousands(whole),
        _ => amount.to_plain(),
    }
}

fn volume_text(volume: Volume) -> String {
    let raw = volume.ten_thousandths();
    match (raw.checked_rem(10_000), raw.checked_div(10_000)) {
        (Some(0), Some(whole)) => mop_core::format::group_thousands(whole),
        _ => volume.to_plain(),
    }
}

fn seller_options(cx: &mut Shared, selected: Option<u64>) -> Vec<(Option<u64>, String)> {
    let mut options = vec![(None, "Best skilled".to_owned())];
    let mut seen: BTreeSet<u64> = BTreeSet::new();
    for character in cx.session.characters() {
        seen.insert(character.id);
        options.push((Some(character.id), character.name.clone()));
    }
    match cx.store.character_reads() {
        Ok(reads) => {
            for (id, read) in reads {
                if !seen.contains(&id) {
                    seen.insert(id);
                    options.push((Some(id), format!("{} (not logged in)", read.name)));
                }
            }
        }
        Err(error) => cx.notices.push(Notice::error(format!(
            "Could not read the characters' skills: {error}"
        ))),
    }
    if let Some(id) = selected
        && !seen.contains(&id)
    {
        let name = cx
            .store
            .character_read(id)
            .ok()
            .flatten()
            .map_or_else(|| format!("Character {id}"), |read| read.name);
        options.push((Some(id), format!("{name} (not logged in)")));
    }
    options
}

fn logged_in(cx: &Shared) -> Vec<(u64, String)> {
    cx.session
        .characters()
        .iter()
        .map(|character| (character.id, character.name.clone()))
        .collect()
}

/// Resolves the selling fee rows' profile when the seller, destination, characters or store changed.
fn ensure_fee_view(ed: &mut Editor, cx: &mut Shared) {
    let logged = logged_in(cx);
    let covered = if ed.all {
        BTreeSet::new()
    } else {
        ed.picked.clone()
    };
    let key = FeeKey {
        seller: ed.seller,
        station: ed.to.id,
        all: ed.all,
        picked: ed.picked.clone(),
        logged_in: logged.clone(),
        revision: cx.store.revision(),
    };
    if ed.fee_key.as_ref() == Some(&key) && ed.fee_view.is_some() {
        return;
    }
    let legacy = match cx.store.fee_settings() {
        Ok(fees) => fees,
        Err(error) => {
            cx.notices.push(Notice::error(format!(
                "Could not read the fee settings: {error}"
            )));
            if ed.fee_view.is_some() {
                ed.fee_key = Some(key);
                return;
            }
            FeeSettings::default()
        }
    };
    let view = books::station_fees(
        &mut cx.store,
        cx.sde.as_ref(),
        ed.to.id,
        ed.seller,
        &covered,
        &logged,
        legacy,
    )
    .unwrap_or_else(|error| {
        cx.notices.push(Notice::error(format!(
            "Could not read the fee settings: {error}"
        )));
        StationFees::from_settings(legacy)
    });
    ed.fee_view = Some(view);
    ed.fee_key = Some(key);
}

/// One billion ISK, the sale value the fee receipt shows.
fn one_billion() -> Money {
    Money::from_ten_thousandths(10_000_000_000_000)
}

/// An amount in millions with two decimals, as the fee receipt writes it: `33.75M`, `105.00M`.
fn million_text(amount: Money) -> String {
    let raw = i128::from(amount.ten_thousandths());
    let Some(cents) = raw
        .checked_add(50_000_000)
        .and_then(|value| value.checked_div(100_000_000))
    else {
        return "—".to_owned();
    };
    let whole = cents.checked_div(100).unwrap_or(0);
    let part = cents.checked_rem(100).unwrap_or(0);
    format!("{whole}.{part:02}M")
}

/// The 1B ISK fee receipt of one resolved seller at an NPC station.
fn fee_receipt(view: &StationFees) -> FeeReceipt {
    let fee = BrokerFee::Npc(broker_rate(&view.settings));
    fee_receipt_for(view, fee)
}

/// The 1B ISK fee receipt of one resolved seller with the broker fee the sale pays.
fn fee_receipt_for(view: &StationFees, fee: BrokerFee) -> FeeReceipt {
    let tax_rate = sales_rate(&view.settings);
    let broker_rate = books::broker_percent(fee);
    let sale = one_billion();
    let tax = sales_tax(sale, tax_rate).unwrap_or(Money::ZERO);
    let broker = broker_charge(sale, fee)
        .ok()
        .and_then(|charge| charge.total())
        .unwrap_or(Money::ZERO);
    let total = tax.checked_add(broker).unwrap_or(Money::ZERO);
    FeeReceipt {
        sales_label: format!("Sales tax {}", books::percent_text(tax_rate)),
        sales_value: million_text(tax),
        broker_label: format!("Broker fee {}", books::percent_text(broker_rate)),
        broker_value: million_text(broker),
        total_value: million_text(total),
        source: view.receipt_source(),
    }
}

fn place_system(cx: &Shared, id: i64) -> Option<u32> {
    freight::place_system(id, cx.sde.as_ref(), &cx.session)
}

/// Re-reads the services of the routes between the two places from the store. With
/// `clear_on_change`, a service that no longer carries between them is dropped, and so is a
/// started "Save as service" when the places moved to other systems.
fn refresh_route(ed: &mut Editor, cx: &mut Shared, clear_on_change: bool) {
    let from_system = place_system(cx, ed.from.id);
    let to_system = place_system(cx, ed.to.id);
    let services = services_between(cx, from_system, to_system);
    let moved = (ed.from_system, ed.to_system) != (from_system, to_system);
    ed.from_system = from_system;
    ed.to_system = to_system;
    ed.services = services;
    if !clear_on_change {
        return;
    }
    if let Some(id) = ed.service
        && !ed.services.iter().any(|found| found.service.id == id)
    {
        ed.service = None;
    }
    if moved {
        ed.service_open = false;
        ed.service_name = None;
    }
}

fn services_between(
    cx: &mut Shared,
    from: Option<u32>,
    to: Option<u32>,
) -> Vec<freight::RouteService> {
    match freight::route_services(&mut cx.store, cx.sde.as_ref(), from, to) {
        Ok(services) => services,
        Err(error) => {
            cx.notices.push(Notice::error(error));
            Vec::new()
        }
    }
}

/// The narrowest the window's body may be and still hold two columns.
const TWO_COLUMNS_WIDTH: f32 = 880.0;

fn draw_cards(ui: &mut Ui, cx: &mut Shared, ed: &mut Editor, shown: &[footer::Shown]) {
    let style = cx.style;
    ui.spacing_mut().item_spacing.x = space::M;
    // Two columns need the whole dialog; a narrower one shows the cards under each other.
    if ui.available_width() < TWO_COLUMNS_WIDTH {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.vertical(|ui| {
            hub_card(ui, cx, ed);
            ui.add_space(space::M);
            buying_card(ui, &style, ed);
            ui.add_space(space::M);
            selling_card(ui, cx, ed);
            ui.add_space(space::M);
            freight_card(ui, cx, ed, shown);
            ui.add_space(space::M);
            limits_card(ui, &style, ed);
        });
        return;
    }
    ui.columns(2, |columns| {
        let [left, right] = columns else {
            return;
        };
        left.spacing_mut().item_spacing.y = 0.0;
        right.spacing_mut().item_spacing.y = 0.0;
        hub_card(left, cx, ed);
        left.add_space(space::M);
        buying_card(left, &style, ed);
        left.add_space(space::M);
        selling_card(left, cx, ed);
        freight_card(right, cx, ed, shown);
        right.add_space(space::M);
        limits_card(right, &style, ed);
    });
}

fn place_row(
    rows: &mut FormRows<'_>,
    style: &Style,
    cx: &mut Shared,
    place: &mut Place,
    label: &str,
    side: PlaceSide,
    popup: &mut PlacePopup,
) -> bool {
    let mut anchor = Rect::NOTHING;
    let mut field_clicked = false;
    let shown_name = super::short_station(&place.name);
    rows.narrow(label, |ui| {
        let accessible = format!("{label} {shown_name}");
        let width = ui.available_width();
        let response = controls::dropdown_field(
            ui,
            style,
            &accessible,
            &shown_name,
            width,
            popup.open == Some(side),
        );
        anchor = response.rect;
        if response.clicked() {
            field_clicked = true;
        }
    });
    let index = match side {
        PlaceSide::From => 0,
        PlaceSide::To => 1,
    };
    if let Some(slot) = popup.anchors.get_mut(index) {
        *slot = anchor;
    }
    if field_clicked {
        if popup.open == Some(side) {
            popup.open = None;
        } else {
            popup.open = Some(side);
        }
        place.search = PlaceSearch::default();
    }
    if popup.open != Some(side) {
        return false;
    }
    let ui = rows.ui();
    if !field_clicked {
        let clicked = ui.input(|input| input.pointer.primary_clicked());
        let at = ui.input(|input| input.pointer.interact_pos());
        if clicked
            && at.is_some_and(|at| {
                !popup.anchors.iter().any(|rect| rect.contains(at)) && !popup.rect.contains(at)
            })
        {
            popup.open = None;
            place.search = PlaceSearch::default();
            return false;
        }
    }
    let mut picked = None;
    let shown = Area::new(Id::new(("hub settings place popup", label)))
        .order(Order::Foreground)
        .fixed_pos(pos2(anchor.left(), anchor.bottom() + space::XS))
        .show(ui.ctx(), |ui| {
            crate::kit::sheet_body(ui, style, vec2(space::XS, space::XS), |ui| {
                ui.set_width(width::POPOVER);
                ui.spacing_mut().item_spacing.y = 0.0;
                picked = place.search.show(ui, cx, label);
            });
        });
    popup.rect = shown.response.rect;
    if let Some((id, name)) = picked {
        place.id = id;
        place.name = name;
        popup.open = None;
        place.search = PlaceSearch::default();
        return true;
    }
    false
}

fn text_row(
    rows: &mut FormRows<'_>,
    style: &Style,
    label: &str,
    field: &mut String,
    unit: Option<&str>,
) {
    rows.narrow(label, |ui| {
        controls::text_input(ui, style, field, label, FIELD_WIDTH, Align::Max);
        if let Some(unit) = unit {
            ui.add_space(space::M);
            controls::unit(ui, style, unit);
        }
    });
}

fn read_only_row(rows: &mut FormRows<'_>, style: &Style, label: &str, value: &str) {
    rows.narrow(label, |ui| {
        ui.label(
            RichText::new(value)
                .font(text::BODY.font())
                .color(style.text),
        );
    });
}

fn fee_receipt_hover(ui: &mut Ui, style: &Style, receipt: &FeeReceipt) {
    let lines = [
        DetailLine {
            label: receipt.sales_label.as_str(),
            value: receipt.sales_value.as_str(),
            tone: ValueTone::Plain,
            indent: false,
        },
        DetailLine {
            label: receipt.broker_label.as_str(),
            value: receipt.broker_value.as_str(),
            tone: ValueTone::Plain,
            indent: false,
        },
    ];
    let total = DetailLine {
        label: "Total",
        value: receipt.total_value.as_str(),
        tone: ValueTone::Plain,
        indent: false,
    };
    notes::detailed_receipt(
        ui,
        style,
        &DetailReceipt {
            title: "Fee receipt",
            subtitle: Some("1B ISK"),
            lines: &lines,
            total,
            source: receipt.source.as_str(),
        },
    );
}

fn read_only_row_hover(
    rows: &mut FormRows<'_>,
    style: &Style,
    label: &str,
    value: &str,
    receipt: Option<&FeeReceipt>,
) {
    rows.narrow(label, |ui| {
        ui.label(
            RichText::new(value)
                .font(text::BODY.font())
                .color(style.text),
        );
        if let Some(receipt) = receipt {
            let row = ui.interact(
                ui.max_rect(),
                ui.id().with(("fee receipt row", label)),
                egui::Sense::hover(),
            );
            row.on_hover_ui(|ui| fee_receipt_hover(ui, style, receipt));
        }
    });
}

fn seller_dropdown(rows: &mut FormRows<'_>, style: &Style, ed: &mut Editor) -> bool {
    let mut clicked = false;
    rows.narrow("Seller", |ui| {
        let label = ed
            .seller_choices
            .iter()
            .find(|(id, _)| *id == ed.seller)
            .map_or_else(
                || match ed.seller {
                    Some(id) => format!("Character {id}"),
                    None => "Best skilled".to_owned(),
                },
                |(_, name)| name.clone(),
            );
        let width = ui.available_width();
        let accessible = format!("Seller {label}");
        let response = controls::dropdown_field(
            ui,
            style,
            &accessible,
            &label,
            width,
            ed.seller_open.is_open(),
        )
        .on_hover_text("Whose skills and standings set this hub's tax and broker fee.");
        ed.seller_anchor = response.rect;
        clicked = response.clicked();
    });
    clicked
}

fn seller_popup(ui: &mut Ui, style: &Style, ed: &mut Editor, clicked: bool) {
    if clicked {
        ed.seller_open.toggle();
    }
    if !ed.seller_open.is_open() {
        return;
    }
    if !clicked {
        let clicked = ui.input(|input| input.pointer.primary_clicked());
        let at = ui.input(|input| input.pointer.interact_pos());
        if clicked
            && at.is_some_and(|at| {
                !ed.seller_anchor.contains(at) && !ed.seller_popup_rect.contains(at)
            })
        {
            ed.seller_open.close();
        }
    }
    if !ed.seller_open.is_open() {
        return;
    }
    let choices = ed.seller_choices.clone();
    let selected = ed.seller;
    let anchor = ed.seller_anchor;
    let mut picked: Option<Option<u64>> = None;
    let shown = Area::new(Id::new("hub settings seller popup"))
        .order(Order::Foreground)
        .fixed_pos(pos2(anchor.left(), anchor.bottom() + space::XS))
        .show(ui.ctx(), |ui| {
            crate::kit::sheet_body(ui, style, vec2(space::XS, space::XS), |ui| {
                ui.set_width(anchor.width());
                ui.spacing_mut().item_spacing.y = 0.0;
                for (value, label) in choices {
                    if ui
                        .selectable_label(selected == value, label.as_str())
                        .clicked()
                    {
                        picked = Some(value);
                    }
                }
            });
        });
    ed.seller_popup_rect = shown.response.rect;
    if let Some(value) = picked {
        ed.seller = value;
        ed.seller_open.close();
    }
}

fn hub_card(ui: &mut Ui, cx: &mut Shared, ed: &mut Editor) {
    let style = cx.style;
    let mut place_changed = false;
    let mut seller_clicked = false;
    dialog_form_card(ui, &style, "Hub", |rows| {
        rows.narrow("Name", |ui| {
            let width = ui.available_width();
            controls::text_input(ui, &style, &mut ed.name, "Name", width, Align::Min);
        });
        if place_row(
            rows,
            &style,
            cx,
            &mut ed.from,
            "From",
            PlaceSide::From,
            &mut ed.place_popup,
        ) {
            place_changed = true;
        }
        if place_row(
            rows,
            &style,
            cx,
            &mut ed.to,
            "To",
            PlaceSide::To,
            &mut ed.place_popup,
        ) {
            place_changed = true;
        }
        let characters: Vec<(CharacterId, String)> = cx
            .session
            .characters()
            .iter()
            .filter_map(|character| {
                i64::try_from(character.id)
                    .ok()
                    .map(|id| (id, character.name.clone()))
            })
            .collect();
        rows.narrow("Characters", |ui| {
            let mut all = ed.all;
            if ui.checkbox(&mut all, "All characters").changed() {
                ed.all = all;
                if all {
                    ed.picked.clear();
                } else {
                    ed.picked = characters.iter().map(|(id, _)| *id).collect();
                }
            }
        });
        if !ed.all {
            for (id, name) in &characters {
                rows.narrow("", |ui| {
                    let mut ticked = ed.picked.contains(id);
                    if ui.checkbox(&mut ticked, name.as_str()).changed() {
                        if ticked {
                            ed.picked.insert(*id);
                        } else {
                            ed.picked.remove(id);
                        }
                    }
                });
            }
        }
        seller_clicked = seller_dropdown(rows, &style, ed);
    });
    seller_popup(ui, &style, ed, seller_clicked);
    if place_changed {
        refresh_route(ed, cx, true);
    }
}

fn buying_card(ui: &mut Ui, style: &Style, ed: &mut Editor) {
    dialog_form_card(ui, style, "Buying", |rows| {
        rows.narrow("Buy from", |ui| {
            let selected = match ed.buy_style {
                BuyStyle::SellOrders => 0,
                BuyStyle::BuyOrder => 1,
            };
            if let Some(index) =
                controls::choices(ui, style, &["Sell orders", "Buy order"], selected)
            {
                ed.buy_style = if index == 0 {
                    BuyStyle::SellOrders
                } else {
                    BuyStyle::BuyOrder
                };
            }
        });
        rows.narrow("Outbid", |ui| {
            let selected = match ed.outbid {
                Reach::Market => 0,
                Reach::Region => 1,
            };
            if let Some(index) = controls::choices(ui, style, &["Market", "Region"], selected) {
                ed.outbid = if index == 0 {
                    Reach::Market
                } else {
                    Reach::Region
                };
            }
        });
        if ed.buy_style == BuyStyle::BuyOrder {
            text_row(rows, style, "Days to fill", &mut ed.fill_days, None);
        }
        if ed.from.id >= FIRST_STRUCTURE_ID {
            text_row(
                rows,
                style,
                "Structure broker fee",
                &mut ed.buy_fee,
                Some("%"),
            );
        }
    });
}

fn selling_card(ui: &mut Ui, cx: &mut Shared, ed: &mut Editor) {
    let style = cx.style;
    ensure_fee_view(ed, cx);
    let view = ed.fee_view.clone().unwrap_or_default();
    let structure = ed.to.id >= FIRST_STRUCTURE_ID;
    let receipt = if structure {
        let fee = parse_percent("Structure broker fee", &ed.sell_fee)
            .ok()
            .flatten()
            .map(BrokerFee::structure)
            .unwrap_or_else(|| BrokerFee::Npc(broker_rate(&view.settings)));
        Some(fee_receipt_for(&view, fee))
    } else {
        Some(fee_receipt(&view))
    };
    let broker_text = books::percent_text(broker_rate(&view.settings));
    let tax_text = books::percent_text(sales_rate(&view.settings));
    dialog_form_card(ui, &style, "Selling", |rows| {
        rows.narrow("Sell to", |ui| {
            let selected = match ed.sell_style {
                SellMode::SellOrder => 0,
                SellMode::BuyOrders => 1,
            };
            if let Some(index) =
                controls::choices(ui, &style, &["List sell orders", "Buy orders"], selected)
            {
                ed.sell_style = if index == 0 {
                    SellMode::SellOrder
                } else {
                    SellMode::BuyOrders
                };
            }
        });
        rows.narrow("Undercut", |ui| {
            let selected = match ed.undercut {
                Reach::Market => 0,
                Reach::Region => 1,
            };
            if let Some(index) = controls::choices(ui, &style, &["Market", "Region"], selected) {
                ed.undercut = if index == 0 {
                    Reach::Market
                } else {
                    Reach::Region
                };
            }
        });
        if structure {
            text_row(
                rows,
                &style,
                "Structure broker fee",
                &mut ed.sell_fee,
                Some("%"),
            );
        } else {
            read_only_row_hover(rows, &style, "Broker fee", &broker_text, receipt.as_ref());
        }
        read_only_row_hover(rows, &style, "Sales tax", &tax_text, receipt.as_ref());
    });
}

fn freight_card(ui: &mut Ui, cx: &mut Shared, ed: &mut Editor, shown: &[footer::Shown]) {
    let style = cx.style;
    let mut start_service = false;
    let mut edit_services = false;
    let mut pick_service = None;
    let mut save_service = false;
    let mut discard_service = false;
    let known_systems = ed.from_system.is_some() && ed.to_system.is_some();
    let own_rates_active = ed.hauling == Hauling::OwnRates;
    dialog_form_card_with(
        ui,
        &style,
        "Freight",
        |ui| {
            if own_rates_active {
                let response = ui
                    .add_enabled_ui(known_systems, |ui| {
                        add_small_button(ui, &style, "Save as service", ButtonKind::Plain)
                    })
                    .inner;
                let response = if known_systems {
                    response
                } else {
                    response.on_disabled_hover_text("From and To must both be in a known system.")
                };
                if response.clicked() {
                    start_service = true;
                }
            }
        },
        |rows| {
            hauling_row(rows, &style, ed);
            if ed.hauling == Hauling::Service {
                service_rows(rows, &style, ed, &mut edit_services, &mut pick_service);
            } else if ed.hauling == Hauling::OwnRates {
                own_rates_rows(rows, &style, ed, &mut save_service, &mut discard_service);
            }
            refresh_preview(ed, cx, shown, rows.ui());
            if let Some(totals) = &ed.preview.totals {
                preview_row(rows, &style, totals);
            }
        },
    );
    if start_service {
        ed.service_name = Some(String::new());
        ed.service_open = false;
        ed.error = None;
    }
    if discard_service {
        ed.service_name = None;
    }
    if let Some(id) = pick_service {
        ed.service = Some(id);
        ed.service_open = false;
    }
    if save_service {
        save_service_as(ed, cx);
        ui.ctx().request_repaint();
    }
    if edit_services {
        open_freight_services(ui.ctx());
    }
}

fn hauling_row(rows: &mut FormRows<'_>, style: &Style, ed: &mut Editor) {
    let mut changed = None;
    rows.thin("Hauling", |ui| {
        let selected = match ed.hauling {
            Hauling::NotCounted => 0,
            Hauling::Service => 1,
            Hauling::OwnRates => 2,
            Hauling::Myself => 3,
        };
        if let Some(index) = controls::choices(
            ui,
            style,
            &["Not counted", "Service", "Own rates", "Self"],
            selected,
        ) {
            changed = Some(match index {
                0 => Hauling::NotCounted,
                1 => Hauling::Service,
                2 => Hauling::OwnRates,
                _ => Hauling::Myself,
            });
        }
    });
    if let Some(hauling) = changed {
        ed.hauling = hauling;
        ed.service_open = false;
        if hauling != Hauling::OwnRates {
            ed.service_name = None;
        }
    }
}

fn own_rates_rows(
    rows: &mut FormRows<'_>,
    style: &Style,
    ed: &mut Editor,
    save_service: &mut bool,
    discard_service: &mut bool,
) {
    if ed.service_name.is_some()
        && service_name_rows(rows, style, ed, save_service, discard_service)
    {
        *save_service = true;
    }
    text_row(rows, style, "Rate", &mut ed.own_rate, Some("ISK/m³"));
    text_row(rows, style, "Jump rate", &mut ed.own_jump, Some("ISK/jump"));
    text_row(
        rows,
        style,
        "Contract rate",
        &mut ed.own_contract,
        Some("ISK/contract"),
    );
    text_row(
        rows,
        style,
        "Collateral",
        &mut ed.own_collateral,
        Some("% of cost"),
    );
    text_row(
        rows,
        style,
        "Minimum",
        &mut ed.own_minimum,
        Some("ISK/contract"),
    );
    text_row(
        rows,
        style,
        "Max contract",
        &mut ed.own_max_contract,
        Some("m³"),
    );
}

fn service_rows(
    rows: &mut FormRows<'_>,
    style: &Style,
    ed: &mut Editor,
    edit_services: &mut bool,
    pick_service: &mut Option<i64>,
) {
    if ed.services.is_empty() {
        rows.narrow("Service", |ui| {
            ui.label(
                RichText::new("No services for this route")
                    .font(text::BODY.font())
                    .color(style.mute),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if add_small_button(ui, style, "Edit", ButtonKind::Plain).clicked() {
                    *edit_services = true;
                }
            });
        });
        return;
    }
    let selected_name = ed
        .service
        .and_then(|id| {
            ed.services
                .iter()
                .find(|found| found.service.id == id)
                .map(|found| found.name.clone())
        })
        .unwrap_or_else(|| "Pick a service".to_owned());
    let mut anchor = Rect::NOTHING;
    let mut field_clicked = false;
    rows.narrow("Service", |ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if add_small_button(ui, style, "Edit", ButtonKind::Plain).clicked() {
                *edit_services = true;
            }
            ui.add_space(space::M);
            let width = ui.available_width();
            let accessible = format!("Service {selected_name}");
            let response = controls::dropdown_field(
                ui,
                style,
                &accessible,
                &selected_name,
                width,
                ed.service_open,
            );
            anchor = response.rect;
            if response.clicked() {
                field_clicked = true;
            }
        });
    });
    if field_clicked {
        ed.service_open = !ed.service_open;
    }
    {
        let ui = rows.ui();
        if ed.service_open && !field_clicked {
            let clicked = ui.input(|input| input.pointer.primary_clicked());
            let at = ui.input(|input| input.pointer.interact_pos());
            if clicked
                && at.is_some_and(|at| !anchor.contains(at) && !ed.service_popup_rect.contains(at))
            {
                ed.service_open = false;
            }
        }
        if ed.service_open {
            let services = &ed.services;
            let selected_id = ed.service;
            let shown = Area::new(Id::new("hub settings service popup"))
                .order(Order::Foreground)
                .fixed_pos(pos2(anchor.left(), anchor.bottom() + space::XS))
                .show(ui.ctx(), |ui| {
                    crate::kit::sheet_body(ui, style, vec2(space::XS, space::XS), |ui| {
                        ui.set_width(anchor.width());
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for found in services {
                            if ui
                                .selectable_label(
                                    selected_id == Some(found.service.id),
                                    found.name.as_str(),
                                )
                                .clicked()
                            {
                                *pick_service = Some(found.service.id);
                            }
                        }
                    });
                });
            ed.service_popup_rect = shown.response.rect;
        }
    }
    if let Some(card) = ed
        .service
        .and_then(|id| ed.services.iter().find(|found| found.service.id == id))
        .map(|found| found.service.card.clone())
    {
        read_only_card(rows, style, &card);
    }
}

fn service_name_rows(
    rows: &mut FormRows<'_>,
    style: &Style,
    ed: &mut Editor,
    save_service: &mut bool,
    discard_service: &mut bool,
) -> bool {
    let Some(name) = ed.service_name.as_mut() else {
        return false;
    };
    let mut enter = false;
    rows.narrow("Service name", |ui| {
        let width = ui.available_width();
        let response = controls::text_input(ui, style, name, "Service name", width, Align::Min);
        if response.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter)) {
            enter = true;
        }
    });
    rows.thin("", |ui| {
        if add_small_button(ui, style, "Save service", ButtonKind::Plain).clicked() {
            *save_service = true;
        }
        ui.add_space(space::S);
        if add_small_button(ui, style, "Discard", ButtonKind::Plain).clicked() {
            *discard_service = true;
        }
    });
    enter
}

fn contract_amount_text(amount: Money) -> String {
    amount.format_isk_short().replace(' ', "")
}

fn read_only_card(rows: &mut FormRows<'_>, style: &Style, card: &RateCard) {
    let sep = numbers::style(rows.ui().ctx()).separators;
    if let Some(amount) = card.per_m3 {
        read_only_row(
            rows,
            style,
            "Rate",
            &format!("{} ISK/m³", fmt::isk(amount, sep)),
        );
    }
    if let Some(amount) = card.per_jump {
        read_only_row(
            rows,
            style,
            "Jump rate",
            &format!("{} ISK/jump", fmt::isk(amount, sep)),
        );
    }
    if let Some(amount) = card.per_contract {
        read_only_row(
            rows,
            style,
            "Contract rate",
            &format!("{} ISK/contract", fmt::isk(amount, sep)),
        );
    }
    if let Some(rate) = card.collateral {
        read_only_row(
            rows,
            style,
            "Collateral",
            &format!("{}%", rate.to_percent_string()),
        );
    }
    if let Some(amount) = card.minimum {
        read_only_row(
            rows,
            style,
            "Minimum",
            &format!("{} ISK", fmt::isk(amount, sep)),
        );
    }
    let mut contract = Vec::new();
    if let Some(volume) = card.max_m3 {
        contract.push(format!("{} m³", volume_text(volume)));
    }
    if let Some(amount) = card.max_collateral {
        contract.push(contract_amount_text(amount));
    }
    if !contract.is_empty() {
        read_only_row(rows, style, "Max contract", &contract.join(", "));
    }
}

fn limits_card(ui: &mut Ui, style: &Style, ed: &mut Editor) {
    dialog_form_card(ui, style, "Limits", |rows| {
        text_row(rows, style, "Stock", &mut ed.stock_days, Some("days"));
        text_row(rows, style, "Max/item", &mut ed.max_per_item, Some("ISK"));
        text_row(rows, style, "Min sold/day", &mut ed.min_sold_per_day, None);
        text_row(rows, style, "Explore items", &mut ed.top_n, None);
    });
}

pub(super) fn open_freight_services(ctx: &egui::Context) {
    crate::setup::request_section(ctx, crate::setup::SetupPanel::FreightServices);
    crate::empty::request(ctx, crate::rail::Page::Setup);
}

/// Writes the number fields with the player's separators, which is also how they are read back.
fn use_separators(ed: &mut Editor, sep: Separators) {
    let from = std::mem::replace(&mut ed.sep, sep);
    for text in [
        &mut ed.buy_fee,
        &mut ed.sell_fee,
        &mut ed.max_per_item,
        &mut ed.own_rate,
        &mut ed.own_jump,
        &mut ed.own_contract,
        &mut ed.own_collateral,
        &mut ed.own_minimum,
        &mut ed.own_max_contract,
    ] {
        *text = fmt::restyle(text, from, sep);
    }
}

fn parse_fee(text: &str) -> Result<Option<Rate>, String> {
    if text.is_empty() {
        return Ok(None);
    }
    match Rate::parse_percent(text) {
        Ok(rate) if rate.ppm() <= 500_000 => Ok(Some(rate)),
        _ => Err("The broker fee must be 0 to 50%.".to_owned()),
    }
}

fn parse_own_rates(editor: &Editor) -> Result<RateCard, String> {
    let typed = |text: &str| fmt::typed(text.trim(), editor.sep);
    Ok(RateCard {
        per_m3: parse_isk("Rate", &typed(&editor.own_rate))?,
        per_jump: parse_isk("Jump rate", &typed(&editor.own_jump))?,
        per_contract: parse_isk("Contract rate", &typed(&editor.own_contract))?,
        collateral: parse_percent("Collateral", &typed(&editor.own_collateral))?,
        minimum: parse_isk("Minimum", &typed(&editor.own_minimum))?,
        max_m3: parse_m3("Max contract", &typed(&editor.own_max_contract))?,
        max_collateral: editor.base.own_rates.max_collateral,
    })
}

fn save_service_as(ed: &mut Editor, cx: &mut Shared) {
    let Some(name) = ed.service_name.as_deref().map(str::trim).map(str::to_owned) else {
        return;
    };
    if name.is_empty() {
        ed.error = Some("Give the service a name.".to_owned());
        return;
    }
    if ed.from_system.is_none() || ed.to_system.is_none() {
        ed.error = Some("From and To must both be in a known system.".to_owned());
        return;
    }
    let card = match parse_own_rates(ed) {
        Ok(card) => card,
        Err(error) => {
            ed.error = Some(error);
            return;
        }
    };
    let service = match freight::save_service(
        &mut cx.store,
        cx.sde.as_ref(),
        &cx.session,
        ed.from.id,
        ed.to.id,
        &name,
        &card,
    ) {
        Ok(service) => service,
        Err(error) => {
            ed.error = Some(error);
            return;
        }
    };
    refresh_route(ed, cx, false);
    ed.hauling = Hauling::Service;
    ed.service = Some(service);
    ed.service_name = None;
    ed.service_open = false;
    ed.error = None;
}

/// The preview choice of the hauling choice being edited, or `None` when no preview applies.
fn preview_choice(ed: &Editor) -> Option<PreviewChoice> {
    match ed.hauling {
        Hauling::OwnRates => Some(PreviewChoice::Own {
            card: parse_own_rates(ed),
            from_system: ed.from_system,
            to_system: ed.to_system,
        }),
        Hauling::Service => {
            let service = ed.service.and_then(|id| {
                ed.services
                    .iter()
                    .find(|found| found.service.id == id)
                    .map(|found| found.service.clone())
            });
            Some(PreviewChoice::Service {
                service,
                from_system: ed.from_system,
                to_system: ed.to_system,
            })
        }
        Hauling::NotCounted | Hauling::Myself => None,
    }
}

/// Works out the Freight card's last row for the edited choice, keeping the last result until the
/// rows, the choice or the separators change.
fn refresh_preview(ed: &mut Editor, cx: &Shared, shown: &[footer::Shown], ui: &Ui) {
    let choice = preview_choice(ed);
    let Some(choice) = choice else {
        ed.preview.totals = None;
        ed.preview.rows.clear();
        ed.preview.choice = None;
        ed.preview.sep = None;
        return;
    };
    if ed.base.id == 0 || shown.is_empty() {
        ed.preview.totals = None;
        ed.preview.rows.clear();
        ed.preview.choice = None;
        ed.preview.sep = None;
        return;
    }
    let sep = numbers::style(ui.ctx()).separators;
    let same = ed.preview.rows.as_slice() == shown
        && ed.preview.choice.as_ref() == Some(&choice)
        && ed.preview.sep == Some(sep);
    if same {
        return;
    }
    let freight = match &choice {
        PreviewChoice::Own {
            card: Ok(card),
            from_system,
            to_system,
        } => freight::own_rates_at(cx.sde.as_ref(), *from_system, *to_system, card),
        PreviewChoice::Own {
            card: Err(reason), ..
        } => Freight::Unknown(reason.clone()),
        PreviewChoice::Service {
            service: Some(service),
            from_system: Some(from),
            to_system: Some(to),
        } => freight::service_freight_for(cx.sde.as_ref(), *from, *to, service),
        PreviewChoice::Service {
            service: Some(_), ..
        } => Freight::Unknown("From and To must both be in a known system.".to_owned()),
        PreviewChoice::Service { service: None, .. } => Freight::NotCounted,
    };
    ed.preview.totals = Some(footer::totals(shown, sep, &freight));
    ed.preview.rows = shown.to_vec();
    ed.preview.choice = Some(choice);
    ed.preview.sep = Some(sep);
}

/// The Freight card's last row: the cargo volume and what the edited choice would charge for it.
fn preview_row(rows: &mut FormRows<'_>, style: &Style, totals: &footer::Totals) {
    rows.narrow("To buy", |ui| {
        ui.label(
            RichText::new(totals.volume.as_str())
                .font(text::BODY.font())
                .color(style.text),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                RichText::new(totals.freight.as_str())
                    .font(text::BODY.font())
                    .color(style.text),
            );
            ui.add_space(space::S);
            ui.label(
                RichText::new("Freight")
                    .font(text::BODY.font())
                    .color(style.mute),
            );
        });
    });
}

fn build(editor: &Editor) -> Result<(Hub, BTreeSet<CharacterId>), String> {
    if editor.name.trim().is_empty() {
        return Err("Give the hub a name.".to_owned());
    }
    if editor.from.id == editor.to.id {
        return Err("From and To are the same place.".to_owned());
    }
    let fill_days = {
        let text = editor.fill_days.trim();
        if text.is_empty() {
            None
        } else {
            match text.parse::<u32>() {
                Ok(days) if (1..=365).contains(&days) => Some(days),
                _ => return Err("Days to fill must be 1 to 365.".to_owned()),
            }
        }
    };
    let buy_fee = if editor.from.id >= FIRST_STRUCTURE_ID {
        parse_fee(&fmt::typed(editor.buy_fee.trim(), editor.sep))?
    } else {
        editor.base.buy_structure_fee
    };
    let sell_fee = if editor.to.id >= FIRST_STRUCTURE_ID {
        parse_fee(&fmt::typed(editor.sell_fee.trim(), editor.sep))?
    } else {
        editor.base.sell_structure_fee
    };
    let own_rates = parse_own_rates(editor)?;
    let stock_days = match editor.stock_days.trim().parse::<u32>() {
        Ok(days) if days >= 1 => days,
        _ => return Err("Stock days must be at least 1.".to_owned()),
    };
    let max_per_item = match Money::parse_isk(&fmt::typed(editor.max_per_item.trim(), editor.sep)) {
        Ok(amount) if amount.ten_thousandths() > 0 => amount,
        _ => return Err("Max per item must be more than 0 ISK.".to_owned()),
    };
    let Ok(min_sold_per_day) = editor.min_sold_per_day.trim().parse::<u32>() else {
        return Err("Min sold/day must be a whole number.".to_owned());
    };
    let top_n = match editor.top_n.trim().parse::<u32>() {
        Ok(count) if (1..=500).contains(&count) => count,
        _ => return Err("Items to check must be 1 to 500.".to_owned()),
    };
    let characters = if editor.all {
        BTreeSet::new()
    } else if editor.picked.is_empty() {
        return Err("Pick at least one character.".to_owned());
    } else {
        editor.picked.clone()
    };
    let mut hub = editor.base.clone();
    hub.name = editor.name.trim().to_owned();
    hub.from_station = editor.from.id;
    hub.to_station = editor.to.id;
    hub.buy_style = editor.buy_style;
    hub.sell_style = editor.sell_style;
    hub.fill_days = fill_days;
    hub.buy_structure_fee = buy_fee;
    hub.sell_structure_fee = sell_fee;
    hub.stock_days = stock_days;
    hub.max_per_item = max_per_item;
    hub.min_sold_per_day = min_sold_per_day;
    hub.top_n = top_n;
    hub.seller = editor.seller;
    hub.outbid = editor.outbid;
    hub.undercut = editor.undercut;
    hub.hauling = editor.hauling;
    hub.service = editor.service;
    hub.own_rates = own_rates;
    Ok((hub, characters))
}

fn save(
    store: &mut Store,
    mut hub: Hub,
    characters: &BTreeSet<CharacterId>,
) -> Result<i64, String> {
    if hub.id == 0 {
        let id = store
            .add_hub(&hub.name)
            .map_err(|error| format!("Could not save the hub: {error}"))?;
        hub.id = id;
        if let Err(error) = store
            .save_hub(&hub)
            .and_then(|()| store.set_hub_characters(id, characters))
        {
            drop(store.delete_hub(id));
            return Err(format!("Could not save the hub: {error}"));
        }
        Ok(id)
    } else {
        let id = hub.id;
        store
            .save_hub(&hub)
            .and_then(|()| store.set_hub_characters(id, characters))
            .map_err(|error| format!("Could not save the hub: {error}"))?;
        Ok(id)
    }
}

fn keep_structure_names(cx: &mut Shared, places: &[(i64, String)], now: i64) {
    let mut names = Vec::new();
    {
        let sde = cx.sde.as_ref();
        for (id, name) in places {
            if *id >= FIRST_STRUCTURE_ID
                && cx.session.place_label(*id, sde).starts_with("Structure ")
            {
                names.push((*id, name.clone()));
            }
        }
    }
    if names.is_empty() {
        return;
    }
    let mut failed: Option<String> = None;
    for (id, name) in names {
        if let Err(error) = cx.store.set_structure_name(id, &name, now)
            && failed.is_none()
        {
            failed = Some(error.to_string());
        }
    }
    match cx.store.structure_names() {
        Ok(typed) => cx.session.set_typed_names(typed),
        Err(error) => {
            if failed.is_none() {
                failed = Some(error.to_string());
            }
        }
    }
    if let Some(error) = failed {
        cx.notices.push(Notice::error(format!(
            "Could not save the structure name: {error}"
        )));
    }
}

fn save_clicked(editor: &mut Option<Editor>, cx: &mut Shared) -> Outcome {
    let Some(ed) = editor.as_mut() else {
        return Outcome::None;
    };
    let (hub, characters) = match build(ed) {
        Ok(parts) => parts,
        Err(error) => {
            ed.error = Some(error);
            return Outcome::None;
        }
    };
    match save(&mut cx.store, hub, &characters) {
        Ok(id) => {
            let now = (cx.clock)();
            let places = [
                (ed.from.id, ed.from.name.clone()),
                (ed.to.id, ed.to.name.clone()),
            ];
            keep_structure_names(cx, &places, now);
            *editor = None;
            Outcome::Saved(id)
        }
        Err(error) => {
            ed.error = Some(error);
            Outcome::None
        }
    }
}

fn delete_clicked(editor: &mut Option<Editor>, cx: &mut Shared) -> Outcome {
    let Some(ed) = editor.as_mut() else {
        return Outcome::None;
    };
    let id = ed.base.id;
    match cx.store.delete_hub(id) {
        Ok(()) => {
            *editor = None;
            Outcome::Deleted(id)
        }
        Err(error) => {
            ed.error = Some(format!("Could not delete the hub: {error}"));
            ed.confirm_delete = false;
            Outcome::None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Separators, parse_own_rates, use_separators};
    use std::cell::Cell;
    use std::collections::BTreeSet;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
    use std::thread;
    use std::time::{Duration, Instant};

    use egui::accesskit::Role;
    use egui::{Id, Key, Modifiers, Rect, Shape, Vec2, pos2, vec2};
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use mop_core::freight::RateCard;
    use mop_core::money::{Money, Rate};
    use mop_core::volume::Volume;
    use mop_esi::character_data::{CharacterData, Kind, Refreshed};
    use mop_esi::characters::{Character, Login};
    use mop_esi::error::EsiError;
    use mop_esi::industry::IndustryData;
    use mop_esi::places::{NamingReport, StructureNames};
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError, RouteKind, Sde};
    use mop_store::hubs::{BuyStyle, Hauling, Hub, PriceMode, RateMode, Reach};
    use mop_store::plans::SellMode;
    use mop_store::{Density, RouteEnd, Store, StoreError};
    use rusqlite::{Connection, params};
    use tempfile::TempDir;

    use super::{Editor, HubSettings, Outcome, build};
    use crate::Shared;
    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
    use crate::kit::{ButtonKind, add_button};
    use crate::markets::place::{PlaceSearch, place_chip};
    use crate::selection::Selection;
    use crate::session::eve::StructureInfo;
    use crate::session::{EveAccess, NoEve, PendingLogin, Session};
    use crate::theme::Style;
    use crate::worker::Worker;

    const NOW: i64 = 1_765_450_923;
    const STRUCT_A: i64 = 1_028_858_195_912;
    const STRUCT_B: i64 = 1_028_858_195_913;
    const STATION: i64 = 60_003_760;
    const STRUCT_NAME: &str = "Jita Trade Fort";
    const AMARR_STATION: i64 = 60_008_494;
    const AMARR_NAME: &str = "Amarr VIII (FromOris) - Emperor Family Academy";
    const OTHER_STATION: i64 = 60_008_500;
    const OTHER_NAME: &str = "Rens VI - Moon 8 - Brutor Tribe Treasury";
    const DODIXIE_STATION: i64 = 60_001_216;
    const DODIXIE_NAME: &str = "Dodixie IX - Moon 20 - Federation Navy Assembly Plant";
    const JITA_SYSTEM: u32 = 30_000_142;
    const AMARR_SYSTEM: u32 = 30_002_187;
    const JITA_STATION_NAME: &str = "Jita IV - Moon 4 - Caldari Navy Assembly Plant";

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

    #[derive(Clone)]
    struct FakeState {
        ids: Vec<i64>,
        searches: Arc<Mutex<Vec<(u64, String)>>>,
        infos: Arc<Mutex<Vec<(u64, i64)>>>,
        query_ids: Arc<Mutex<Vec<(String, i64)>>>,
        names: Arc<Mutex<Vec<(i64, String)>>>,
        hold: Arc<Mutex<Option<String>>>,
        release: Arc<(Mutex<bool>, Condvar)>,
    }

    struct FakeEve {
        state: FakeState,
    }

    impl FakeEve {
        fn new(ids: Vec<i64>) -> (Self, FakeState) {
            let state = FakeState {
                ids,
                searches: Arc::default(),
                infos: Arc::default(),
                query_ids: Arc::default(),
                names: Arc::default(),
                hold: Arc::default(),
                release: Arc::new((Mutex::new(false), Condvar::new())),
            };
            (
                Self {
                    state: state.clone(),
                },
                state,
            )
        }
    }

    fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    impl EveAccess for FakeEve {
        fn characters(&self) -> Vec<Character> {
            Vec::new()
        }

        fn begin_login(&mut self) -> Result<PendingLogin, String> {
            Err("no login in tests".to_owned())
        }

        fn finish_login(&mut self, _code: &str) -> Result<Character, EsiError> {
            Err(EsiError::StateMismatch)
        }

        fn refresh_all(
            &mut self,
            _data: &mut CharacterData,
            _now: i64,
        ) -> Vec<(Kind, Result<Refreshed, EsiError>)> {
            Vec::new()
        }

        fn search_structures(
            &mut self,
            character_id: u64,
            text: &str,
            _now: i64,
        ) -> Result<Vec<i64>, EsiError> {
            locked(&self.state.searches).push((character_id, text.to_owned()));
            let hold = locked(&self.state.hold).clone();
            if hold.as_deref() == Some(text) {
                let (open, changed) = &*self.state.release;
                let mut released = locked(open);
                while !*released {
                    released = changed
                        .wait(released)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            }
            let ids: Vec<i64> = locked(&self.state.query_ids)
                .iter()
                .filter(|(query, _)| query == text)
                .map(|(_, id)| *id)
                .collect();
            if !ids.is_empty() {
                return Ok(ids);
            }
            Ok(self.state.ids.clone())
        }

        fn structure_info(
            &mut self,
            character_id: u64,
            structure_id: i64,
            _now: i64,
        ) -> Result<Option<StructureInfo>, EsiError> {
            locked(&self.state.infos).push((character_id, structure_id));
            let name = locked(&self.state.names)
                .iter()
                .find(|(id, _)| *id == structure_id)
                .map(|(_, name)| name.clone());
            if let Some(name) = name {
                return Ok(Some(StructureInfo {
                    name,
                    system_id: 30_000_142,
                    type_id: None,
                }));
            }
            if self.state.ids.first() == Some(&structure_id) {
                Ok(Some(StructureInfo {
                    name: STRUCT_NAME.to_owned(),
                    system_id: 30_000_142,
                    type_id: None,
                }))
            } else {
                Ok(None)
            }
        }

        fn name_structures(
            &mut self,
            _names: &mut StructureNames,
            _ids: &[i64],
            _now: i64,
        ) -> Result<NamingReport, EsiError> {
            Ok(NamingReport {
                asked: 0,
                failed: Vec::new(),
            })
        }

        fn save_character(&mut self, _data: &CharacterData) -> Result<(), EsiError> {
            Ok(())
        }

        fn remove(&mut self, character_id: u64) -> Result<(), EsiError> {
            Err(EsiError::UnknownCharacter(character_id))
        }

        fn keychain_warning(&self) -> Option<String> {
            None
        }

        fn jeve_folder(&self) -> Option<PathBuf> {
            None
        }
    }

    fn character(id: u64, name: &str) -> Character {
        Character {
            id,
            name: name.to_owned(),
            scopes: BTreeSet::new(),
            added_at: NOW,
            login: Login::Ok,
        }
    }

    fn shared_with(dir: &TempDir, eve: Box<dyn EveAccess>, characters: Vec<Character>) -> Shared {
        let mut session = Session::new(eve);
        for character in characters {
            session.put_character(character);
        }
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
            session,
            selection: Selection::default(),
            industry: IndustryData::default(),
            claims: ClaimsState::default(),
        }
    }

    fn shared(dir: &TempDir) -> Shared {
        shared_with(dir, Box::new(NoEve), Vec::new())
    }

    fn full_hub() -> Hub {
        Hub {
            id: 0,
            name: "Main".to_owned(),
            from_station: STRUCT_A,
            to_station: STRUCT_B,
            buy_style: BuyStyle::BuyOrder,
            sell_style: SellMode::SellOrder,
            fill_days: Some(3),
            buy_structure_fee: Some(Rate::from_ppm(20_000)),
            sell_structure_fee: Some(Rate::from_ppm(15_000)),
            stock_days: 14,
            max_per_item: Money::from_ten_thousandths(1_500_000_000_000),
            min_sold_per_day: 12,
            rate_mode: RateMode::Yours,
            price_mode: PriceMode::List,
            top_n: 25,
            cargo: Volume::from_ten_thousandths(800_000_000),
            budget: Some(Money::from_ten_thousandths(7_500_000_000_000)),
            ..Hub::default()
        }
    }

    fn stored_hub(
        shared: &mut Shared,
        mut hub: Hub,
        characters: &BTreeSet<mop_core::stock::CharacterId>,
    ) -> i64 {
        let id = shared.store.add_hub(&hub.name).expect("add hub");
        hub.id = id;
        shared.store.save_hub(&hub).expect("save hub");
        shared
            .store
            .set_hub_characters(id, characters)
            .expect("hub characters");
        id
    }

    fn valid_editor(shared: &mut Shared) -> Editor {
        let mut settings = HubSettings::default();
        settings.open(full_hub(), &BTreeSet::new(), shared);
        settings.editor.take().expect("an editor")
    }

    struct Bench {
        settings: HubSettings,
        cx: Shared,
        outcomes: Vec<Outcome>,
    }

    fn start_at(shared: Shared, settings: HubSettings, size: Vec2) -> Harness<'static, Bench> {
        let style = shared.style;
        let ready = Rc::new(Cell::new(false));
        let ready_out = Rc::clone(&ready);
        let mut harness = Harness::builder().with_size(size).build_ui_state(
            move |ui, state: &mut Bench| {
                style.apply(ui.ctx());
                if !ready_out.replace(true) {
                    return;
                }
                let outcome = state.settings.show(ui, &mut state.cx, &[]);
                if outcome != Outcome::None {
                    state.outcomes.push(outcome);
                }
            },
            Bench {
                settings,
                cx: shared,
                outcomes: Vec::new(),
            },
        );
        harness.run_steps(2);
        harness
    }

    fn start(shared: Shared, settings: HubSettings) -> Harness<'static, Bench> {
        start_at(shared, settings, vec2(1280.0, 720.0))
    }

    fn window_rect(harness: &Harness<'static, Bench>) -> Rect {
        harness
            .ctx
            .memory(|memory| memory.area_rect(Id::new("hub settings")))
            .expect("the dialog window has a rect")
    }

    fn assert_inside_window(harness: &Harness<'static, Bench>, labels: &[&str]) {
        let window = window_rect(harness);
        let screen = harness.ctx.content_rect();
        assert!(
            (window.width() - crate::kit::cards::DIALOG_WIDTH).abs() < 1.0,
            "the window {window:?} is the dialog width"
        );
        assert!(
            screen.contains_rect(window),
            "the window {window:?} sits inside the screen {screen:?}"
        );
        for label in labels {
            let nodes: Vec<Rect> = harness
                .query_all_by_label(label)
                .map(|node| node.rect())
                .collect();
            assert!(!nodes.is_empty(), "{label} is drawn");
            for rect in nodes {
                assert!(
                    window.contains_rect(rect),
                    "{label} {rect:?} sits inside the window {window:?}"
                );
                assert!(
                    screen.contains_rect(rect),
                    "{label} {rect:?} sits inside the screen {screen:?}"
                );
            }
        }
    }

    fn click(harness: &mut Harness<'static, Bench>, label: &str) {
        {
            let node = harness.get_by_label(label);
            node.scroll_to_me();
        }
        harness.run_steps(2);
        harness.get_by_label(label).click();
        harness.run_steps(3);
    }

    fn type_into(harness: &mut Harness<'static, Bench>, caption: &str, nth: usize, text: &str) {
        {
            let field = harness
                .query_all_by_label(caption)
                .filter(|node| node.accesskit_node().role() == Role::TextInput)
                .nth(nth)
                .unwrap_or_else(|| panic!("no text field {nth} captioned {caption}"));
            field.scroll_to_me();
        }
        harness.run_steps(6);
        {
            let field = harness
                .query_all_by_label(caption)
                .filter(|node| node.accesskit_node().role() == Role::TextInput)
                .nth(nth)
                .unwrap_or_else(|| panic!("no text field {nth} captioned {caption}"));
            field.hover();
        }
        harness.run_steps(2);
        {
            let field = harness
                .query_all_by_label(caption)
                .filter(|node| node.accesskit_node().role() == Role::TextInput)
                .nth(nth)
                .unwrap_or_else(|| panic!("no text field {nth} captioned {caption}"));
            field.click();
        }
        harness.run_steps(2);
        harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
        {
            let field = harness
                .query_all_by_label(caption)
                .filter(|node| node.accesskit_node().role() == Role::TextInput)
                .nth(nth)
                .unwrap_or_else(|| panic!("no text field {nth} captioned {caption}"));
            field.type_text(text);
        }
        harness.run_steps(3);
    }

    fn click_role(harness: &mut Harness<'static, Bench>, label: &str) {
        {
            let node = harness.get_by_role_and_label(Role::Button, label);
            node.scroll_to_me();
        }
        harness.run_steps(2);
        harness.get_by_role_and_label(Role::Button, label).click();
        harness.run_steps(3);
    }

    fn click_button_nth(harness: &mut Harness<'static, Bench>, label: &str, nth: usize) {
        {
            let node = harness
                .query_all_by_label(label)
                .filter(|node| node.accesskit_node().role() == Role::Button)
                .nth(nth)
                .unwrap_or_else(|| panic!("no button {nth} named {label}"));
            node.scroll_to_me();
        }
        harness.run_steps(2);
        harness
            .query_all_by_label(label)
            .filter(|node| node.accesskit_node().role() == Role::Button)
            .nth(nth)
            .unwrap_or_else(|| panic!("no button {nth} named {label}"))
            .click();
        harness.run_steps(3);
    }

    fn wait_for_label(harness: &mut Harness<'static, Bench>, label: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            harness.run_steps(1);
            if harness.query_by_label(label).is_some() {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the label {label} never appeared"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_typed_rate_is_read_with_the_players_separators() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        let mut ed = valid_editor(&mut shared);
        ed.own_minimum = "5,000,000".to_owned();
        use_separators(&mut ed, Separators::DotComma);
        assert_eq!(ed.own_minimum, "5.000.000");
        ed.own_rate = "5.000".to_owned();
        ed.own_jump = "1,5".to_owned();
        let card = parse_own_rates(&ed).expect("the rates read");
        assert_eq!(
            card.minimum,
            Some(Money::from_ten_thousandths(50_000_000_000))
        );
        assert_eq!(card.per_m3, Some(Money::from_ten_thousandths(50_000_000)));
        assert_eq!(card.per_jump, Some(Money::from_ten_thousandths(15_000)));
    }

    #[test]
    fn a_saved_hub_round_trips_unchanged_through_the_window() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        shared.session.put_character(character(9001, "Pilot"));
        let mut hub = full_hub();
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::from([9001]));
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub.clone(), &BTreeSet::from([9001]), &mut shared);
        let mut harness = start(shared, settings);
        click(&mut harness, "Save");
        assert_eq!(harness.state().outcomes, vec![Outcome::Saved(id)]);
        let state = harness.state_mut();
        assert_eq!(state.cx.store.hub(id).expect("the hub"), hub);
        assert_eq!(
            state.cx.store.hub_characters(id).expect("the characters"),
            BTreeSet::from([9001])
        );
        assert!(!state.settings.is_open());
    }

    #[test]
    fn each_refused_setting_names_what_is_wrong() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        let mut ed = valid_editor(&mut shared);
        ed.name = "   ".to_owned();
        assert_eq!(build(&ed).unwrap_err(), "Give the hub a name.");
        let mut ed = valid_editor(&mut shared);
        ed.to.id = ed.from.id;
        assert_eq!(build(&ed).unwrap_err(), "From and To are the same place.");
        let mut ed = valid_editor(&mut shared);
        ed.fill_days = "0".to_owned();
        assert_eq!(build(&ed).unwrap_err(), "Days to fill must be 1 to 365.");
        let mut ed = valid_editor(&mut shared);
        ed.buy_fee = "50.01".to_owned();
        assert_eq!(build(&ed).unwrap_err(), "The broker fee must be 0 to 50%.");
        let mut ed = valid_editor(&mut shared);
        ed.stock_days = "0".to_owned();
        assert_eq!(build(&ed).unwrap_err(), "Stock days must be at least 1.");
        let mut ed = valid_editor(&mut shared);
        ed.max_per_item = "0".to_owned();
        assert_eq!(
            build(&ed).unwrap_err(),
            "Max per item must be more than 0 ISK."
        );
        let mut ed = valid_editor(&mut shared);
        ed.min_sold_per_day = "1.5".to_owned();
        assert_eq!(
            build(&ed).unwrap_err(),
            "Min sold/day must be a whole number."
        );
        let mut ed = valid_editor(&mut shared);
        ed.top_n = "0".to_owned();
        assert_eq!(build(&ed).unwrap_err(), "Items to check must be 1 to 500.");
        let mut ed = valid_editor(&mut shared);
        ed.all = false;
        ed.picked.clear();
        assert_eq!(build(&ed).unwrap_err(), "Pick at least one character.");
    }

    #[test]
    fn a_refused_save_leaves_the_stored_hub_unchanged() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        shared.session.put_character(character(9001, "Pilot"));
        let mut hub = full_hub();
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::from([9001]));
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub.clone(), &BTreeSet::from([9001]), &mut shared);
        let mut harness = start(shared, settings);
        harness
            .state_mut()
            .settings
            .editor
            .as_mut()
            .expect("an editor")
            .name
            .clear();
        harness.run_steps(2);
        click(&mut harness, "Save");
        let state = harness.state_mut();
        assert!(state.settings.is_open());
        assert!(state.outcomes.is_empty());
        assert_eq!(
            state
                .settings
                .editor
                .as_ref()
                .expect("an editor")
                .error
                .as_deref(),
            Some("Give the hub a name.")
        );
        assert_eq!(state.cx.store.hub(id).expect("the hub"), hub);
    }

    #[test]
    fn fees_and_days_stay_saved_when_the_hub_styles_change() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        let mut hub = full_hub();
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::new());
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);
        click(&mut harness, "Sell orders");
        click(&mut harness, "Buy orders");
        let fee_fields = harness
            .query_all_by_label("Structure broker fee")
            .filter(|node| node.accesskit_node().role() == Role::TextInput)
            .count();
        assert_eq!(fee_fields, 2, "both structure fees stay on screen");
        let day_fields = harness
            .query_all_by_label("Days to fill")
            .filter(|node| node.accesskit_node().role() == Role::TextInput)
            .count();
        assert_eq!(day_fields, 0, "Days to fill is shown only for Buy order");
        click(&mut harness, "Save");
        let state = harness.state_mut();
        let saved = state.cx.store.hub(id).expect("the hub");
        assert_eq!(saved.fill_days, Some(3));
        assert_eq!(saved.buy_structure_fee, Some(Rate::from_ppm(20_000)));
        assert_eq!(saved.sell_structure_fee, Some(Rate::from_ppm(15_000)));
    }

    #[test]
    fn a_station_end_keeps_its_saved_structure_fee_untouched() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        let mut hub = full_hub();
        hub.from_station = STATION;
        hub.to_station = AMARR_STATION;
        hub.buy_structure_fee = Some(Rate::from_ppm(20_000));
        hub.sell_structure_fee = Some(Rate::from_ppm(15_000));
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::new());
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);
        let fee_fields = harness
            .query_all_by_label("Structure broker fee")
            .filter(|node| node.accesskit_node().role() == Role::TextInput)
            .count();
        assert_eq!(fee_fields, 0, "stations show the NPC broker fee");
        click(&mut harness, "Save");
        let state = harness.state_mut();
        let saved = state.cx.store.hub(id).expect("the hub");
        assert_eq!(saved.buy_structure_fee, Some(Rate::from_ppm(20_000)));
        assert_eq!(saved.sell_structure_fee, Some(Rate::from_ppm(15_000)));
    }

    #[test]
    fn save_with_buy_orders_keeps_the_five_percent_fee_and_seven_days() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        let mut hub = full_hub();
        hub.from_station = STATION;
        hub.to_station = STRUCT_B;
        hub.buy_style = BuyStyle::SellOrders;
        hub.sell_style = SellMode::BuyOrders;
        hub.fill_days = Some(7);
        hub.buy_structure_fee = None;
        hub.sell_structure_fee = Some(Rate::parse_percent("5").expect("a rate"));
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::new());
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);
        let fee_fields = harness
            .query_all_by_label("Structure broker fee")
            .filter(|node| node.accesskit_node().role() == Role::TextInput)
            .count();
        assert_eq!(
            fee_fields, 1,
            "the destination structure shows its broker fee while selling to buy orders"
        );
        click(&mut harness, "Save");
        assert_eq!(harness.state().outcomes, vec![Outcome::Saved(id)]);
        let state = harness.state_mut();
        let saved = state.cx.store.hub(id).expect("the hub");
        assert_eq!(
            saved.sell_structure_fee,
            Some(Rate::parse_percent("5").expect("a rate"))
        );
        assert_eq!(saved.fill_days, Some(7));
        let fee = crate::markets::books::sell_broker(
            Some(&saved),
            STRUCT_B,
            &mop_store::FeeSettings::default(),
        );
        let charge = mop_core::fees::broker_charge(
            Money::parse_isk("10,000,000.00").expect("an order value"),
            fee,
        )
        .expect("a charge")
        .total()
        .expect("a total");
        assert_eq!(
            charge,
            Money::parse_isk("550,000.00").expect("the structure broker and SCC")
        );
    }

    #[test]
    fn a_new_hub_saves_the_typed_name_and_keeps_cargo_and_budget() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        let cargo = Volume::from_ten_thousandths(800_000_000);
        let budget = Some(Money::from_ten_thousandths(7_500_000_000_000));
        let hub = Hub {
            name: String::new(),
            cargo,
            budget,
            ..Hub::default()
        };
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);
        type_into(&mut harness, "Name", 0, "Fresh Hub");
        click(&mut harness, "Save");
        assert_eq!(harness.state().outcomes.len(), 1);
        let Outcome::Saved(id) = harness.state().outcomes[0] else {
            panic!("the hub did not save");
        };
        let state = harness.state_mut();
        let hubs = state.cx.store.hubs().expect("the hubs");
        assert_eq!(hubs.len(), 1);
        assert_eq!(hubs[0].id, id);
        assert_eq!(hubs[0].name, "Fresh Hub");
        assert_eq!(hubs[0].cargo, cargo);
        assert_eq!(hubs[0].budget, budget);
        assert_eq!(
            state.cx.store.hub_characters(id).expect("the characters"),
            BTreeSet::new()
        );
    }

    #[test]
    fn a_new_hub_with_a_used_name_reports_it_and_adds_nothing() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        let existing = shared.store.add_hub("Taken").expect("the existing hub");
        let before = shared.store.hubs().expect("the hubs").len();
        let mut settings = HubSettings::default();
        settings.open(
            Hub {
                name: String::new(),
                ..Hub::default()
            },
            &BTreeSet::new(),
            &mut shared,
        );
        let mut harness = start(shared, settings);
        type_into(&mut harness, "Name", 0, "Taken");
        click(&mut harness, "Save");
        let state = harness.state_mut();
        let error = state
            .settings
            .editor
            .as_ref()
            .expect("an editor")
            .error
            .clone()
            .expect("an error");
        assert!(error.contains("already used"), "{error}");
        assert_eq!(state.cx.store.hubs().expect("the hubs").len(), before);
        assert_eq!(
            state.cx.store.hub(existing).expect("the existing hub").name,
            "Taken"
        );
    }

    #[test]
    fn delete_asks_first_and_keep_returns_to_the_buttons() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        let mut hub = full_hub();
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::new());
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);
        click(&mut harness, "Delete hub");
        assert_eq!(
            harness.state_mut().cx.store.hub(id).expect("hub stays").id,
            id
        );
        click(&mut harness, "Keep");
        assert!(harness.query_all_by_label("Save").next().is_some());
        assert_eq!(
            harness.state_mut().cx.store.hub(id).expect("hub stays").id,
            id
        );
        click(&mut harness, "Delete hub");
        click(&mut harness, "Delete");
        let state = harness.state_mut();
        assert_eq!(state.outcomes, vec![Outcome::Deleted(id)]);
        assert!(matches!(state.cx.store.hub(id), Err(StoreError::NotFound)));
        assert!(!state.settings.is_open());
    }

    #[test]
    fn turning_all_characters_off_ticks_everyone_and_saves_the_others() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared_with(
            &dir,
            Box::new(NoEve),
            vec![character(9001, "Alpha"), character(9002, "Beta")],
        );
        let mut hub = full_hub();
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::new());
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);
        click(&mut harness, "All characters");
        {
            let ed = harness.state().settings.editor.as_ref().expect("an editor");
            assert!(!ed.all);
            assert_eq!(ed.picked, BTreeSet::from([9001, 9002]));
        }
        click(&mut harness, "Beta");
        click(&mut harness, "Save");
        let state = harness.state_mut();
        assert_eq!(
            state.cx.store.hub_characters(id).expect("the characters"),
            BTreeSet::from([9001])
        );
    }

    #[test]
    fn structure_search_fills_the_place_and_save_keeps_its_name() {
        let dir = TempDir::new().expect("a temporary directory");
        let (eve, fake) = FakeEve::new(vec![STRUCT_A, STRUCT_B]);
        let mut shared = shared_with(&dir, Box::new(eve), vec![character(9001, "Pilot")]);
        let mut hub = Hub {
            name: "Main".to_owned(),
            ..Hub::default()
        };
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::new());
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);
        let from_label = {
            let ed = harness.state().settings.editor.as_ref().expect("an editor");
            format!("From {}", crate::markets::short_station(&ed.from.name))
        };
        click_role(&mut harness, &from_label);
        type_into(&mut harness, "From", 0, "Ji");
        assert!(locked(&fake.searches).is_empty());
        type_into(&mut harness, "From", 0, "Jit");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            harness.run_steps(1);
            if harness.query_all_by_label(STRUCT_NAME).next().is_some() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the structure match never appeared"
            );
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            locked(&fake.searches).as_slice(),
            [(9001, "Jit".to_owned())]
        );
        assert_eq!(locked(&fake.infos).len(), 2);
        harness.run_steps(4);
        assert_eq!(locked(&fake.searches).len(), 1);
        click(&mut harness, STRUCT_NAME);
        {
            let ed = harness.state().settings.editor.as_ref().expect("an editor");
            assert_eq!(ed.from.id, STRUCT_A);
            assert_eq!(ed.from.name, STRUCT_NAME);
            assert!(ed.from.search.query.is_empty());
            assert!(ed.from.search.structures.is_empty());
        }
        click(&mut harness, "Save");
        assert_eq!(harness.state().outcomes, vec![Outcome::Saved(id)]);
        let state = harness.state_mut();
        let sde = state.cx.sde.as_ref();
        assert_eq!(state.cx.session.place_label(STRUCT_A, sde), STRUCT_NAME);
    }

    #[test]
    fn escape_and_cancel_close_without_saving() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        let mut hub = full_hub();
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::new());
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub.clone(), &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);
        harness.key_press(Key::Escape);
        harness.run_steps(2);
        {
            let state = harness.state();
            assert!(!state.settings.is_open());
            assert!(state.settings.editor.is_none());
        }
        assert_eq!(harness.state_mut().cx.store.hub(id).expect("the hub"), hub);
        {
            let bench = harness.state_mut();
            let characters = BTreeSet::new();
            let cx = &mut bench.cx;
            bench.settings.open(hub.clone(), &characters, cx);
        }
        harness.run_steps(2);
        click(&mut harness, "Cancel");
        {
            let state = harness.state();
            assert!(!state.settings.is_open());
            assert!(state.settings.editor.is_none());
            assert!(state.outcomes.is_empty());
        }
        assert_eq!(harness.state_mut().cx.store.hub(id).expect("the hub"), hub);
    }

    fn amarr_sde(dir: &TempDir) -> Sde {
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../sde/tests/fixtures/sde-3607705");
        let db = dir.path().join("sde.sqlite");
        mop_sde::import(&source, &db).expect("the fixture imports");
        let conn = Connection::open(&db).expect("the game data opens");
        conn.execute(
            "INSERT INTO stations (id, name, system_id, owner_id, faction_id) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                AMARR_STATION,
                AMARR_NAME,
                i64::from(AMARR_SYSTEM),
                1_000_061_i64,
                500_003_i64
            ],
        )
        .expect("the station is named");
        conn.execute(
            "INSERT INTO stations (id, name, system_id) VALUES (?1, ?2, ?3)",
            params![OTHER_STATION, OTHER_NAME, i64::from(JITA_SYSTEM)],
        )
        .expect("the other station is named");
        conn.execute(
            "INSERT INTO stations (id, name, system_id, owner_id, faction_id) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                DODIXIE_STATION,
                DODIXIE_NAME,
                i64::from(JITA_SYSTEM),
                1_000_120_i64,
                500_004_i64
            ],
        )
        .expect("the Dodixie station is named");
        drop(conn);
        Sde::open(&db).expect("the fixture opens")
    }

    struct PlaceBench {
        from: PlaceSearch,
        to: PlaceSearch,
        cx: Shared,
        picked_from: Vec<(i64, String)>,
        picked_to: Vec<(i64, String)>,
    }

    fn place_harness(shared: Shared) -> Harness<'static, PlaceBench> {
        let style = shared.style;
        let ready = Rc::new(Cell::new(false));
        let ready_out = Rc::clone(&ready);
        let mut harness = Harness::builder()
            .with_size(vec2(900.0, 700.0))
            .build_ui_state(
                move |ui, state: &mut PlaceBench| {
                    style.apply(ui.ctx());
                    if !ready_out.replace(true) {
                        return;
                    }
                    ui.horizontal(|ui| {
                        if let Some(pair) =
                            place_chip(ui, &mut state.cx, "From", "Jita 4-4", &mut state.from)
                        {
                            state.picked_from.push(pair);
                        }
                        if let Some(pair) =
                            place_chip(ui, &mut state.cx, "To", "Amarr VIII", &mut state.to)
                        {
                            state.picked_to.push(pair);
                        }
                    });
                },
                PlaceBench {
                    from: PlaceSearch::default(),
                    to: PlaceSearch::default(),
                    cx: shared,
                    picked_from: Vec::new(),
                    picked_to: Vec::new(),
                },
            );
        harness.run_steps(2);
        harness
    }

    fn place_field<'h>(
        harness: &'h Harness<'static, PlaceBench>,
        label: &'h str,
    ) -> egui_kittest::Node<'h> {
        harness
            .query_all_by_label(label)
            .find(|node| node.accesskit_node().role() == Role::TextInput)
            .unwrap_or_else(|| panic!("no place field captioned {label}"))
    }

    fn has_place_field(harness: &Harness<'static, PlaceBench>, label: &str) -> bool {
        harness
            .query_all_by_label(label)
            .any(|node| node.accesskit_node().role() == Role::TextInput)
    }

    fn type_place(harness: &mut Harness<'static, PlaceBench>, label: &str, text: &str) {
        {
            let field = place_field(harness, label);
            assert!(field.is_focused(), "the {label} field is focused");
            field.type_text(text);
        }
        harness.run_steps(3);
    }

    fn wait_for<F>(harness: &mut Harness<'static, PlaceBench>, mut done: F, what: &str)
    where
        F: FnMut(&Harness<'static, PlaceBench>) -> bool,
    {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            harness.run_steps(1);
            if done(harness) {
                return;
            }
            assert!(Instant::now() < deadline, "{what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_place_chip_lists_a_station_and_a_pick_clears_the_popup() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        shared.sde = Some(amarr_sde(&dir));
        let mut harness = place_harness(shared);
        harness.get_by_label("From Jita 4-4").click();
        harness.run_steps(2);
        type_place(&mut harness, "From", "Amarr");
        assert!(
            harness.query_by_label(AMARR_NAME).is_some(),
            "the Amarr station is listed"
        );
        harness.get_by_label(AMARR_NAME).click();
        harness.run_steps(3);
        assert_eq!(
            harness.state().picked_from,
            vec![(AMARR_STATION, AMARR_NAME.to_owned())]
        );
        assert!(harness.query_by_label(AMARR_NAME).is_none());
        assert!(!has_place_field(&harness, "From"));
        assert!(harness.state().from.query.is_empty());
        assert!(harness.state().from.structures.is_empty());
    }

    #[test]
    fn a_place_chip_lists_structures_after_stations_and_two_letters_ask_nothing() {
        let dir = TempDir::new().expect("a temporary directory");
        let (eve, fake) = FakeEve::new(vec![STRUCT_A, STRUCT_B]);
        let mut shared = shared_with(&dir, Box::new(eve), vec![character(9001, "Pilot")]);
        shared.sde = Some(amarr_sde(&dir));
        let mut harness = place_harness(shared);
        harness.get_by_label("From Jita 4-4").click();
        harness.run_steps(2);
        {
            let field = place_field(&harness, "From");
            assert!(field.is_focused());
            field.type_text("Ji");
        }
        harness.run_steps(4);
        assert!(locked(&fake.searches).is_empty());
        type_place(&mut harness, "From", "t");
        wait_for(
            &mut harness,
            |harness| {
                harness.query_by_label(JITA_STATION_NAME).is_some()
                    && harness.query_by_label(STRUCT_NAME).is_some()
            },
            "the station and structure matches never appeared",
        );
        assert_eq!(
            locked(&fake.searches).as_slice(),
            [(9001, "Jit".to_owned())]
        );
        assert_eq!(locked(&fake.infos).len(), 2);
        {
            let station = harness.get_by_label(JITA_STATION_NAME).rect();
            let structure = harness.get_by_label(STRUCT_NAME).rect();
            assert!(
                station.top() < structure.top()
                    || ((station.top() - structure.top()).abs() < 0.5
                        && station.left() < structure.left()),
                "the structure is listed after the station"
            );
        }
        harness.get_by_label(STRUCT_NAME).click();
        harness.run_steps(3);
        assert_eq!(
            harness.state().picked_from,
            vec![(STRUCT_A, STRUCT_NAME.to_owned())]
        );
        assert!(harness.state().from.query.is_empty());
    }

    #[test]
    fn a_place_chip_closes_on_escape_outside_and_when_the_other_opens() {
        let dir = TempDir::new().expect("a temporary directory");
        let shared = shared(&dir);
        let mut harness = place_harness(shared);

        harness.get_by_label("From Jita 4-4").click();
        harness.run_steps(2);
        type_place(&mut harness, "From", "Ama");
        harness.key_press(Key::Escape);
        harness.run_steps(2);
        assert!(!has_place_field(&harness, "From"));
        assert!(harness.state().picked_from.is_empty());
        assert!(harness.state().from.query.is_empty());

        harness.get_by_label("From Jita 4-4").click();
        harness.run_steps(2);
        assert!(has_place_field(&harness, "From"));
        let outside = pos2(700.0, 500.0);
        for pressed in [true, false] {
            harness.input_mut().events.push(egui::Event::PointerButton {
                pos: outside,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::default(),
            });
        }
        harness.run_steps(2);
        assert!(!has_place_field(&harness, "From"));
        assert!(harness.state().picked_from.is_empty());

        harness.get_by_label("From Jita 4-4").click();
        harness.run_steps(2);
        type_place(&mut harness, "From", "Ama");
        assert!(has_place_field(&harness, "From"));
        harness.get_by_label("To Amarr VIII").click();
        harness.run_steps(3);
        assert!(!has_place_field(&harness, "From"));
        assert!(has_place_field(&harness, "To"));
        assert!(harness.state().from.query.is_empty());
        assert!(harness.state().picked_from.is_empty());
        assert!(harness.state().picked_to.is_empty());
        assert!(place_field(&harness, "To").is_focused());
    }

    #[test]
    fn an_answer_for_an_older_query_is_not_shown() {
        let dir = TempDir::new().expect("a temporary directory");
        let (eve, fake) = FakeEve::new(Vec::new());
        locked(&fake.query_ids)
            .extend([("Ama".to_owned(), STRUCT_A), ("Amam".to_owned(), STRUCT_B)]);
        locked(&fake.names).extend([
            (STRUCT_A, "Ama Fort".to_owned()),
            (STRUCT_B, "Amam Fort".to_owned()),
        ]);
        *locked(&fake.hold) = Some("Ama".to_owned());
        let shared = shared_with(&dir, Box::new(eve), vec![character(9001, "Pilot")]);
        let mut harness = place_harness(shared);
        harness.get_by_label("From Jita 4-4").click();
        harness.run_steps(2);
        type_place(&mut harness, "From", "Ama");
        wait_for(
            &mut harness,
            |_| !locked(&fake.searches).is_empty(),
            "the first structure search never started",
        );
        type_place(&mut harness, "From", "m");
        assert_eq!(
            locked(&fake.searches).as_slice(),
            [(9001, "Ama".to_owned())]
        );
        {
            let (open, changed) = &*fake.release;
            *locked(open) = true;
            changed.notify_all();
        }
        wait_for(
            &mut harness,
            |harness| harness.query_by_label("Amam Fort").is_some(),
            "the newer structure search never finished",
        );
        assert_eq!(
            locked(&fake.searches).as_slice(),
            [(9001, "Ama".to_owned()), (9001, "Amam".to_owned())]
        );
        assert!(harness.query_by_label("Ama Fort").is_none());
        assert_eq!(
            harness.state().from.structures,
            vec![(STRUCT_B, "Amam Fort".to_owned())]
        );
    }

    #[test]
    fn the_window_fits_720_and_lays_out_its_two_columns_and_footer() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        let mut hub = full_hub();
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::new());
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let harness = start(shared, settings);
        for label in [
            "Hub",
            "Buying",
            "Selling",
            "Freight",
            "Limits",
            "Hauling",
            "Outbid",
            "Undercut",
            "Stock",
            "Max/item",
            "Min sold/day",
            "Explore items",
            "Delete hub",
            "Cancel",
            "Save",
        ] {
            assert!(
                harness.query_all_by_label(label).next().is_some(),
                "{label}"
            );
        }
        let hub_title = harness.get_by_label("Hub").rect();
        let buying = harness.get_by_label("Buying").rect();
        let selling = harness.get_by_label("Selling").rect();
        let freight = harness.get_by_label("Freight").rect();
        let limits = harness.get_by_label("Limits").rect();
        assert!(hub_title.right() < freight.left(), "two columns");
        assert!(hub_title.top() < buying.top() && buying.top() < selling.top());
        assert!(freight.top() < limits.top());
        let delete = harness.get_by_label("Delete hub").rect();
        let cancel = harness.get_by_label("Cancel").rect();
        let save = harness.get_by_label("Save").rect();
        assert!(delete.right() < cancel.left());
        assert!(cancel.right() < save.left());
        for rect in [delete, cancel, save] {
            assert!(rect.bottom() <= 720.0, "{rect:?}");
        }
    }

    /// A 1470x891 screen at 175% interface size has 840x509 points.
    #[test]
    fn on_a_zoomed_screen_the_window_fits_and_stacks_its_cards() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        let mut hub = full_hub();
        hub.id = stored_hub(&mut shared, hub.clone(), &BTreeSet::new());
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let harness = start_at(shared, settings, vec2(840.0, 509.0));
        let window = window_rect(&harness);
        let screen = harness.ctx.content_rect();
        assert!(screen.contains_rect(window), "{window:?} in {screen:?}");
        for label in ["Hub", "Delete hub", "Cancel", "Save"] {
            let rect = harness.get_by_label(label).rect();
            assert!(window.contains_rect(rect), "{label} {rect:?}");
        }
        let hub_title = harness.get_by_label("Hub").rect();
        let freight = harness.get_by_label("Freight").rect();
        assert!(hub_title.bottom() < freight.top(), "one column");
    }

    fn freight_card_with_all_rows() -> RateCard {
        RateCard {
            per_m3: Some(Money::parse_isk("50.00").expect("a rate")),
            collateral: Some(Rate::parse_percent("0.5").expect("a share")),
            minimum: Some(Money::parse_isk("1,000,000.00").expect("a minimum")),
            max_m3: Some(Volume::parse_decimal("360000").expect("a volume")),
            max_collateral: Some(Money::parse_isk("3,000,000,000.00").expect("a value")),
            ..RateCard::default()
        }
    }

    fn full_hub_with_service_or_own_rates(dir: &TempDir, hauling: Hauling) -> (Shared, Hub) {
        let mut shared = shared_with(dir, Box::new(NoEve), vec![character(9001, "Pilot")]);
        shared.sde = Some(amarr_sde(dir));
        let card = freight_card_with_all_rows();
        let service = if hauling == Hauling::Service {
            let route = shared
                .store
                .add_route(JITA_SYSTEM, AMARR_SYSTEM)
                .expect("the route saves");
            Some(
                shared
                    .store
                    .add_service(route, "Alliance courier", &card, RouteKind::Shortest, None)
                    .expect("the service saves"),
            )
        } else {
            None
        };
        let hub = Hub {
            id: 1,
            name: "Amarr".to_owned(),
            from_station: STATION,
            to_station: AMARR_STATION,
            buy_style: BuyStyle::SellOrders,
            sell_style: SellMode::SellOrder,
            hauling,
            service,
            own_rates: card,
            ..Hub::default()
        };
        (shared, hub)
    }

    #[test]
    fn the_window_fits_720_with_both_ends_structures() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        let mut hub = full_hub();
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::new());
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);
        harness.run_steps(10);
        assert_inside_window(
            &harness,
            &[
                "Structure broker fee",
                "Days to fill",
                "Sales tax",
                "Explore items",
                "Save",
                "Cancel",
                "Delete hub",
            ],
        );
        let sales_tax = harness.get_by_label("Sales tax").rect();
        let delete = harness.get_by_label("Delete hub").rect();
        assert!(
            sales_tax.bottom() < delete.top(),
            "the whole form stays above the footer without scrolling: {sales_tax:?} vs {delete:?}"
        );
    }

    #[test]
    fn the_window_fits_720_with_service_and_own_rates_and_one_character() {
        for hauling in [Hauling::Service, Hauling::OwnRates] {
            let dir = TempDir::new().expect("a temporary directory");
            let (mut shared, hub) = full_hub_with_service_or_own_rates(&dir, hauling);
            let characters = BTreeSet::from([9001]);
            let mut settings = HubSettings::default();
            settings.open(hub, &characters, &mut shared);
            let harness = start(shared, settings);
            assert_inside_window(&harness, &["Save", "Cancel", "Delete hub", "Explore items"]);
        }
    }

    #[test]
    fn the_button_row_stays_visible_and_inside_the_screen_at_1024x640() {
        let dir = TempDir::new().expect("a temporary directory");
        let (mut shared, hub) = full_hub_with_service_or_own_rates(&dir, Hauling::OwnRates);
        let characters = BTreeSet::from([9001]);
        let mut settings = HubSettings::default();
        settings.open(hub, &characters, &mut shared);
        let harness = start_at(shared, settings, vec2(1024.0, 640.0));
        assert_inside_window(&harness, &["Save", "Cancel", "Delete hub"]);
    }

    #[test]
    fn a_long_structure_name_ends_in_an_ellipsis_inside_its_box() {
        const LONG: &str =
            "Jita Trade Fortress of the Caldari Navy Assembly Plant and Shipyard Number One";
        fn collect(shape: &Shape, text: &str, found: &mut Vec<(Rect, bool, String)>) {
            match shape {
                Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, text, found);
                    }
                }
                Shape::Text(shown) => {
                    if shown.galley.text() == text {
                        found.push((
                            Rect::from_min_size(shown.pos, shown.galley.size()),
                            shown.galley.elided,
                            shown.galley.rows[0].text(),
                        ));
                    }
                }
                Shape::Noop
                | Shape::Circle(_)
                | Shape::Ellipse(_)
                | Shape::LineSegment { .. }
                | Shape::Path(_)
                | Shape::Rect(_)
                | Shape::Mesh(_)
                | Shape::QuadraticBezier(_)
                | Shape::CubicBezier(_)
                | Shape::Callback(_) => {}
            }
        }
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        shared
            .session
            .set_typed_names(std::collections::BTreeMap::from([(
                STRUCT_A,
                LONG.to_owned(),
            )]));
        let hub = Hub {
            name: "Main".to_owned(),
            from_station: STRUCT_A,
            to_station: STRUCT_B,
            ..Hub::default()
        };
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let harness = start(shared, settings);
        let accessible = format!("From {LONG}");
        let field = harness
            .get_by_role_and_label(Role::Button, accessible.as_str())
            .rect();
        let mut found = Vec::new();
        for clipped in &harness.output().shapes {
            collect(&clipped.shape, LONG, &mut found);
        }
        assert_eq!(found.len(), 1, "the dropdown draws the long name once");
        let (text_rect, elided, row) = &found[0];
        assert!(*elided, "the long name is truncated");
        assert!(
            row.ends_with('…'),
            "the truncated text ends in an ellipsis: {row}"
        );
        assert!(
            field.contains_rect(*text_rect),
            "the text {text_rect:?} stays inside its box {field:?}"
        );
    }

    #[test]
    fn from_and_to_show_the_short_station_name() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        shared.sde = Some(amarr_sde(&dir));
        let hub = Hub {
            name: "Main".to_owned(),
            from_station: STATION,
            to_station: AMARR_STATION,
            ..Hub::default()
        };
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let harness = start(shared, settings);
        assert!(
            harness.query_by_label("To Amarr VIII").is_some(),
            "the To box shows the short station name"
        );
        assert!(
            harness
                .query_by_label(&format!("To {AMARR_NAME}"))
                .is_none(),
            "the full station name is not shown"
        );
    }

    struct PageBench {
        settings: HubSettings,
        cx: Shared,
        clicks: usize,
    }

    #[test]
    fn a_click_beside_the_window_changes_nothing_on_the_page() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        let mut hub = full_hub();
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::new());
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub.clone(), &BTreeSet::new(), &mut shared);
        let style = shared.style;
        let ready = Rc::new(Cell::new(false));
        let ready_out = Rc::clone(&ready);
        let mut harness = Harness::builder()
            .with_size(vec2(1280.0, 720.0))
            .build_ui_state(
                move |ui, state: &mut PageBench| {
                    style.apply(ui.ctx());
                    if !ready_out.replace(true) {
                        return;
                    }
                    if add_button(ui, &style, "Behind", ButtonKind::Plain).clicked() {
                        state.clicks += 1;
                    }
                    state.settings.show(ui, &mut state.cx, &[]);
                },
                PageBench {
                    settings,
                    cx: shared,
                    clicks: 0,
                },
            );
        harness.run_steps(2);
        let before = harness
            .state()
            .settings
            .editor
            .as_ref()
            .expect("an editor")
            .name
            .clone();
        harness.get_by_label("Behind").click();
        harness.run_steps(3);
        {
            let state = harness.state();
            assert_eq!(state.clicks, 0, "the page did not take the click");
            assert!(state.settings.is_open(), "the window stays open");
            assert_eq!(
                state.settings.editor.as_ref().expect("an editor").name,
                before,
                "nothing on the page changed"
            );
        }
        assert_eq!(
            harness.state_mut().cx.store.hub(id).expect("the hub"),
            hub,
            "the stored hub is unchanged"
        );
    }

    #[test]
    fn the_close_box_closes_without_saving() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        let mut hub = full_hub();
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::new());
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub.clone(), &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);
        click(&mut harness, "Close");
        let state = harness.state();
        assert!(!state.settings.is_open());
        assert!(state.settings.editor.is_none());
        assert!(state.outcomes.is_empty());
        assert_eq!(harness.state_mut().cx.store.hub(id).expect("the hub"), hub);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one window pass covers every choice and field before saving it"
    )]
    fn every_choice_and_field_saves_and_reopens_with_exact_values() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        let hub = Hub {
            name: "Main".to_owned(),
            from_station: STRUCT_A,
            to_station: STRUCT_B,
            ..Hub::default()
        };
        let mut settings = HubSettings::default();
        settings.open(hub.clone(), &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);
        click_role(&mut harness, "Buy order");
        click_role(&mut harness, "Sell orders");
        click_role(&mut harness, "Buy order");
        type_into(&mut harness, "Days to fill", 0, "7");
        type_into(&mut harness, "Structure broker fee", 0, "0.5");
        click_button_nth(&mut harness, "Region", 0);
        assert_eq!(
            harness
                .state()
                .settings
                .editor
                .as_ref()
                .expect("editor")
                .outbid,
            Reach::Region
        );
        click_button_nth(&mut harness, "Region", 1);
        assert_eq!(
            harness
                .state()
                .settings
                .editor
                .as_ref()
                .expect("editor")
                .undercut,
            Reach::Region
        );
        click_button_nth(&mut harness, "Market", 1);
        assert_eq!(
            harness
                .state()
                .settings
                .editor
                .as_ref()
                .expect("editor")
                .undercut,
            Reach::Market
        );
        click_role(&mut harness, "Buy orders");
        click_role(&mut harness, "List sell orders");
        type_into(&mut harness, "Structure broker fee", 1, "1.5");
        click_role(&mut harness, "Service");
        click_role(&mut harness, "Self");
        click_role(&mut harness, "Not counted");
        click_role(&mut harness, "Own rates");
        type_into(&mut harness, "Rate", 0, "300");
        type_into(&mut harness, "Jump rate", 0, "10");
        type_into(&mut harness, "Contract rate", 0, "500000");
        type_into(&mut harness, "Collateral", 0, "1.5");
        type_into(&mut harness, "Minimum", 0, "5,000,000");
        type_into(&mut harness, "Max contract", 0, "360,000");
        type_into(&mut harness, "Stock", 0, "9");
        type_into(&mut harness, "Max/item", 0, "300,000,000");
        type_into(&mut harness, "Min sold/day", 0, "11");
        type_into(&mut harness, "Explore items", 0, "25");
        click(&mut harness, "Save");
        let Outcome::Saved(id) = harness.state().outcomes[0] else {
            panic!("the hub did not save");
        };
        let expected = Hub {
            id,
            name: "Main".to_owned(),
            from_station: STRUCT_A,
            to_station: STRUCT_B,
            buy_style: BuyStyle::BuyOrder,
            sell_style: SellMode::SellOrder,
            fill_days: Some(7),
            buy_structure_fee: Some(Rate::parse_percent("0.5").expect("a rate")),
            sell_structure_fee: Some(Rate::parse_percent("1.5").expect("a rate")),
            stock_days: 9,
            max_per_item: Money::parse_isk("300,000,000").expect("an amount"),
            min_sold_per_day: 11,
            top_n: 25,
            outbid: Reach::Region,
            undercut: Reach::Market,
            hauling: Hauling::OwnRates,
            own_rates: RateCard {
                per_m3: Some(Money::parse_isk("300").expect("an amount")),
                per_jump: Some(Money::parse_isk("10").expect("an amount")),
                per_contract: Some(Money::parse_isk("500000").expect("an amount")),
                collateral: Some(Rate::parse_percent("1.5").expect("a rate")),
                minimum: Some(Money::parse_isk("5,000,000").expect("an amount")),
                max_m3: Some(Volume::parse_decimal("360000").expect("a volume")),
                max_collateral: None,
            },
            ..hub
        };
        let state = harness.state_mut();
        assert_eq!(state.cx.store.hub(id).expect("the saved hub"), expected);
        let mut again = HubSettings::default();
        again.open(expected, &BTreeSet::new(), &mut state.cx);
        let ed = again.editor.as_ref().expect("an editor");
        assert_eq!(ed.buy_style, BuyStyle::BuyOrder);
        assert_eq!(ed.outbid, Reach::Region);
        assert_eq!(ed.sell_style, SellMode::SellOrder);
        assert_eq!(ed.undercut, Reach::Market);
        assert_eq!(ed.hauling, Hauling::OwnRates);
        assert_eq!(ed.fill_days, "7");
        assert_eq!(ed.buy_fee, "0.50");
        assert_eq!(ed.sell_fee, "1.50");
        assert_eq!(ed.own_rate, "300");
        assert_eq!(ed.own_jump, "10");
        assert_eq!(ed.own_contract, "500,000");
        assert_eq!(ed.own_collateral, "1.5");
        assert_eq!(ed.own_minimum, "5,000,000");
        assert_eq!(ed.own_max_contract, "360,000");
        assert_eq!(ed.stock_days, "9");
        assert_eq!(ed.max_per_item, "300,000,000");
        assert_eq!(ed.min_sold_per_day, "11");
        assert_eq!(ed.top_n, "25");
    }

    #[test]
    fn a_bad_own_rate_saves_nothing_and_shows_the_error_line() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        let mut hub = full_hub();
        hub.hauling = Hauling::OwnRates;
        hub.own_rates = RateCard::default();
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::new());
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub.clone(), &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);
        type_into(&mut harness, "Rate", 0, "oops");
        click(&mut harness, "Save");
        let (open, outcomes, error, stored) = {
            let state = harness.state_mut();
            (
                state.settings.is_open(),
                state.outcomes.clone(),
                state
                    .settings
                    .editor
                    .as_ref()
                    .expect("an editor")
                    .error
                    .clone(),
                state.cx.store.hub(id).expect("the hub"),
            )
        };
        assert!(open);
        assert!(outcomes.is_empty());
        let error = error.expect("an error line");
        assert!(error.starts_with("Rate:"), "{error}");
        assert!(harness.query_by_label(&error).is_some());
        assert_eq!(stored, hub);
    }

    #[test]
    fn typed_own_rates_stay_and_save_under_another_hauling_choice() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        let hub = Hub {
            name: "Main".to_owned(),
            ..Hub::default()
        };
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);
        click_role(&mut harness, "Own rates");
        type_into(&mut harness, "Rate", 0, "150");
        type_into(&mut harness, "Collateral", 0, "0.5");
        click_role(&mut harness, "Self");
        assert_eq!(
            harness
                .state()
                .settings
                .editor
                .as_ref()
                .expect("editor")
                .own_rate,
            "150"
        );
        click(&mut harness, "Save");
        let Outcome::Saved(id) = harness.state().outcomes[0] else {
            panic!("the hub did not save");
        };
        let saved = harness.state_mut().cx.store.hub(id).expect("the hub");
        assert_eq!(saved.hauling, Hauling::Myself);
        assert_eq!(
            saved.own_rates,
            RateCard {
                per_m3: Some(Money::parse_isk("150").expect("an amount")),
                collateral: Some(Rate::parse_percent("0.5").expect("a rate")),
                ..RateCard::default()
            }
        );
    }

    #[test]
    fn outbid_and_undercut_save_independently() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        let hub = Hub {
            name: "Main".to_owned(),
            ..Hub::default()
        };
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);
        click_button_nth(&mut harness, "Region", 0);
        click_button_nth(&mut harness, "Region", 1);
        click(&mut harness, "Save");
        let Outcome::Saved(id) = harness.state().outcomes[0] else {
            panic!("the hub did not save");
        };
        let state = harness.state_mut();
        let saved = state.cx.store.hub(id).expect("the hub");
        assert_eq!(saved.outbid, Reach::Region);
        assert_eq!(saved.undercut, Reach::Region);
        let mut again = HubSettings::default();
        again.open(saved, &BTreeSet::new(), &mut state.cx);
        state.settings = again;
        harness.run_steps(3);
        click_button_nth(&mut harness, "Market", 1);
        click(&mut harness, "Save");
        let saved = harness.state_mut().cx.store.hub(id).expect("the hub");
        assert_eq!(saved.outbid, Reach::Region);
        assert_eq!(saved.undercut, Reach::Market);
    }

    #[test]
    fn save_as_service_creates_the_route_and_service_with_the_exact_card() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        shared.sde = Some(amarr_sde(&dir));
        let card = RateCard {
            per_m3: Some(Money::parse_isk("300").expect("an amount")),
            per_jump: Some(Money::parse_isk("10").expect("an amount")),
            per_contract: Some(Money::parse_isk("500000").expect("an amount")),
            collateral: Some(Rate::parse_percent("1").expect("a rate")),
            minimum: Some(Money::parse_isk("5,000,000").expect("an amount")),
            max_m3: Some(Volume::parse_decimal("360000").expect("a volume")),
            max_collateral: Some(Money::parse_isk("3,000,000,000").expect("an amount")),
        };
        let hub = Hub {
            name: "Main".to_owned(),
            from_station: STATION,
            to_station: AMARR_STATION,
            hauling: Hauling::OwnRates,
            own_rates: card.clone(),
            ..Hub::default()
        };
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);
        assert!(
            !harness
                .get_by_role_and_label(Role::Button, "Save as service")
                .accesskit_node()
                .is_disabled()
        );
        click_role(&mut harness, "Save as service");
        type_into(&mut harness, "Service name", 0, "Alliance courier");
        click_role(&mut harness, "Save service");
        let (routes, services, hauling, service, error) = {
            let state = harness.state_mut();
            let routes = state.cx.store.routes().expect("routes");
            let services = routes
                .first()
                .map(|route| state.cx.store.services(route.id).expect("services"))
                .unwrap_or_default();
            let ed = state.settings.editor.as_ref().expect("an editor");
            (routes, services, ed.hauling, ed.service, ed.error.clone())
        };
        assert_eq!(error, None);
        assert_eq!(
            routes
                .iter()
                .map(|route| (route.from, route.to))
                .collect::<Vec<_>>(),
            vec![(
                RouteEnd::System(JITA_SYSTEM),
                RouteEnd::System(AMARR_SYSTEM)
            )]
        );
        assert_eq!(services.len(), 1);
        assert_eq!(services[0].name, "Alliance courier");
        assert_eq!(services[0].card, card);
        assert_eq!(services[0].route_kind, RouteKind::Shortest);
        assert_eq!(services[0].jumps_override, None);
        assert_eq!(hauling, Hauling::Service);
        assert_eq!(service, Some(services[0].id));
        assert!(harness.query_by_label("300.00 ISK/m³").is_some());
        assert!(harness.query_by_label("1%").is_some());
        assert!(harness.query_by_label("5,000,000.00 ISK").is_some());
        assert!(harness.query_by_label("360,000 m³, 3.00B").is_some());
        click(&mut harness, "Save");
        let Outcome::Saved(id) = harness.state().outcomes[0] else {
            panic!("the hub did not save");
        };
        let saved = harness.state_mut().cx.store.hub(id).expect("the hub");
        assert_eq!(saved.hauling, Hauling::Service);
        assert_eq!(saved.service, Some(services[0].id));
        assert_eq!(saved.own_rates, card);
    }

    #[test]
    fn save_as_service_with_a_bad_rate_adds_no_route_or_service() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        shared.sde = Some(amarr_sde(&dir));
        let hub = Hub {
            name: "Main".to_owned(),
            from_station: STATION,
            to_station: AMARR_STATION,
            hauling: Hauling::OwnRates,
            ..Hub::default()
        };
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);
        click_role(&mut harness, "Save as service");
        type_into(&mut harness, "Service name", 0, "Alliance courier");
        type_into(&mut harness, "Rate", 0, "oops");
        click_role(&mut harness, "Save service");
        let state = harness.state_mut();
        assert!(state.cx.store.routes().expect("routes").is_empty());
        let ed = state.settings.editor.as_ref().expect("an editor");
        assert_eq!(ed.hauling, Hauling::OwnRates);
        assert_eq!(ed.service, None);
        let error = ed.error.clone().expect("an error line");
        assert!(error.starts_with("Rate:"), "{error}");
    }

    #[test]
    fn save_as_service_is_disabled_when_a_place_is_not_in_a_known_system() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        let hub = Hub {
            name: "Main".to_owned(),
            from_station: STRUCT_A,
            to_station: STRUCT_B,
            hauling: Hauling::OwnRates,
            ..Hub::default()
        };
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let harness = start(shared, settings);
        assert!(
            harness
                .get_by_role_and_label(Role::Button, "Save as service")
                .accesskit_node()
                .is_disabled()
        );
    }

    #[test]
    fn a_picked_service_stays_while_its_route_still_carries_between_the_places() {
        const PERIMETER_STATION: i64 = 90_000_003;
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        shared.sde = Some(amarr_sde(&dir));
        Connection::open(dir.path().join("sde.sqlite"))
            .expect("the game data opens")
            .execute(
                "INSERT INTO stations (id, name, system_id) VALUES (?1, 'Perimeter', 30000144)",
                params![PERIMETER_STATION],
            )
            .expect("a station in another system of the region");
        let forge = RouteEnd::Region(10_000_002);
        let route = shared
            .store
            .add_route_between(forge, forge)
            .expect("a route");
        let service = shared
            .store
            .add_service(
                route,
                "Region courier",
                &RateCard::default(),
                RouteKind::Shortest,
                None,
            )
            .expect("a service");
        let hub = Hub {
            name: "Main".to_owned(),
            from_station: STATION,
            to_station: OTHER_STATION,
            hauling: Hauling::Service,
            service: Some(service),
            ..Hub::default()
        };
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let ed = settings.editor.as_mut().expect("editor");
        ed.to.id = PERIMETER_STATION;
        super::refresh_route(ed, &mut shared, true);
        assert_eq!(ed.to_system, Some(30_000_144));
        assert_eq!(ed.service, Some(service));
        ed.to.id = AMARR_STATION;
        super::refresh_route(ed, &mut shared, true);
        assert_eq!(ed.service, None);
        assert!(ed.services.is_empty());
    }

    #[test]
    fn changing_to_to_another_route_drops_the_picked_service() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        shared.sde = Some(amarr_sde(&dir));
        let route = shared
            .store
            .add_route(JITA_SYSTEM, AMARR_SYSTEM)
            .expect("a route");
        let service = shared
            .store
            .add_service(
                route,
                "Alliance courier",
                &RateCard::default(),
                RouteKind::Shortest,
                None,
            )
            .expect("a service");
        let mut hub = Hub {
            name: "Main".to_owned(),
            from_station: STATION,
            to_station: AMARR_STATION,
            hauling: Hauling::Service,
            service: Some(service),
            ..Hub::default()
        };
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::new());
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);
        assert_eq!(
            harness
                .state()
                .settings
                .editor
                .as_ref()
                .expect("editor")
                .service,
            Some(service)
        );
        assert!(harness.query_by_label("Service Alliance courier").is_some());
        let to_label = {
            let ed = harness.state().settings.editor.as_ref().expect("editor");
            format!("To {}", crate::markets::short_station(&ed.to.name))
        };
        click_role(&mut harness, &to_label);
        type_into(&mut harness, "To", 0, "Rens");
        wait_for_label(&mut harness, OTHER_NAME);
        click(&mut harness, OTHER_NAME);
        {
            let ed = harness.state().settings.editor.as_ref().expect("editor");
            assert_eq!(ed.service, None);
            assert_eq!(ed.service_name, None);
            assert!(ed.services.is_empty());
        }
        assert!(
            harness
                .query_by_label("No services for this route")
                .is_some()
        );
        click(&mut harness, "Save");
        assert_eq!(harness.state().outcomes, vec![Outcome::Saved(id)]);
        let state = harness.state_mut();
        let saved = state.cx.store.hub(id).expect("the hub");
        assert_eq!(saved.to_station, OTHER_STATION);
        assert_eq!(saved.service, None);
        assert_eq!(saved.hauling, Hauling::Service);
    }

    #[test]
    fn the_service_picker_selects_a_service_from_the_route() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        shared.sde = Some(amarr_sde(&dir));
        let route = shared
            .store
            .add_route(JITA_SYSTEM, AMARR_SYSTEM)
            .expect("a route");
        let first = shared
            .store
            .add_service(
                route,
                "Alliance courier",
                &RateCard::default(),
                RouteKind::Shortest,
                None,
            )
            .expect("a service");
        let second = shared
            .store
            .add_service(
                route,
                "PushX",
                &RateCard {
                    per_m3: Some(Money::parse_isk("300").expect("an amount")),
                    ..RateCard::default()
                },
                RouteKind::Shortest,
                None,
            )
            .expect("a service");
        let mut hub = Hub {
            name: "Main".to_owned(),
            from_station: STATION,
            to_station: AMARR_STATION,
            hauling: Hauling::Service,
            service: Some(first),
            ..Hub::default()
        };
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::new());
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);
        click_role(&mut harness, "Service Alliance courier");
        click(&mut harness, "PushX");
        assert_eq!(
            harness
                .state()
                .settings
                .editor
                .as_ref()
                .expect("editor")
                .service,
            Some(second)
        );
        assert!(harness.query_by_label("300.00 ISK/m³").is_some());
        click(&mut harness, "Save");
        let saved = harness.state_mut().cx.store.hub(id).expect("the hub");
        assert_eq!(saved.service, Some(second));
        assert_eq!(saved.hauling, Hauling::Service);
    }

    #[test]
    fn edit_asks_for_the_freight_services_section_in_settings() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        let hub = Hub {
            name: "Main".to_owned(),
            from_station: STATION,
            to_station: AMARR_STATION,
            hauling: Hauling::Service,
            ..Hub::default()
        };
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);
        click_role(&mut harness, "Edit");
        let asked = harness.ctx.data(|data| {
            data.get_temp::<crate::setup::SetupPanel>(Id::new("settings section asked"))
        });
        assert_eq!(asked, Some(crate::setup::SetupPanel::FreightServices));
        assert!(matches!(
            crate::empty::take(&harness.ctx),
            Some(crate::rail::Page::Setup)
        ));
    }

    fn labels<S>(harness: &Harness<'_, S>) -> Vec<String> {
        harness
            .root()
            .children_recursive()
            .filter_map(|node| {
                let node = node.accesskit_node();
                node.label().or_else(|| node.value())
            })
            .collect()
    }

    fn new_labels(before: &[String], now: &[String]) -> Vec<String> {
        let count = |list: &[String], label: &str| {
            list.iter().filter(|text| text.as_str() == label).count()
        };
        let mut found = Vec::new();
        for label in now {
            if count(now, label) > count(before, label) && !found.contains(label) {
                found.push(label.clone());
            }
        }
        found
    }

    fn hover_tip<S>(harness: &mut Harness<'_, S>, label: &str) -> Vec<String> {
        harness.get_by_label(label).scroll_to_me();
        harness.run();
        let at = harness.get_by_label(label).rect().center();
        let before = labels(harness);
        harness.hover_at(at);
        for _ in 0..8 {
            harness.run_steps(1);
            let now = labels(harness);
            if !new_labels(&before, &now).is_empty() {
                harness.run_steps(1);
                let now = labels(harness);
                return new_labels(&before, &now);
            }
        }
        Vec::new()
    }

    fn save_trader(
        shared: &mut Shared,
        id: u64,
        name: &str,
        accounting: u8,
        broker_relations: u8,
        standings: &[(mop_store::StandingKind, u32, i16)],
    ) {
        let skills = std::collections::BTreeMap::from([
            (16_622_u32, accounting),
            (3_446_u32, broker_relations),
        ]);
        shared
            .store
            .save_character_skills(id, name, &skills, NOW)
            .expect("skills");
        let entries: Vec<mop_store::CharacterStanding> = standings
            .iter()
            .map(
                |&(from, from_id, hundredths)| mop_store::CharacterStanding {
                    from,
                    from_id,
                    standing: mop_core::fees::Standing::from_hundredths(hundredths)
                        .expect("standing"),
                },
            )
            .collect();
        shared
            .store
            .save_character_standings(id, name, &entries, NOW)
            .expect("standings");
    }

    fn station_hub(from: i64, to: i64, seller: Option<u64>) -> Hub {
        Hub {
            name: "Trade".to_owned(),
            seller,
            from_station: from,
            to_station: to,
            buy_structure_fee: None,
            sell_structure_fee: None,
            hauling: Hauling::NotCounted,
            ..Hub::default()
        }
    }

    const KESSA: u64 = 90_000_011;
    const TAMO: u64 = 90_000_012;
    const OLD_PILOT: u64 = 90_000_013;

    #[test]
    fn seller_best_skilled_and_named_show_rates_the_receipt_and_save() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        shared.sde = Some(amarr_sde(&dir));
        shared.session.put_character(character(KESSA, "Kessa Dorn"));
        shared.session.put_character(character(TAMO, "Tamo Rhul"));
        save_trader(
            &mut shared,
            KESSA,
            "Kessa Dorn",
            5,
            5,
            &[
                (mop_store::StandingKind::Faction, 500_001, 523),
                (mop_store::StandingKind::NpcCorp, 1_000_035, 610),
                (mop_store::StandingKind::Faction, 500_003, 200),
                (mop_store::StandingKind::NpcCorp, 1_000_061, 0),
            ],
        );
        save_trader(&mut shared, TAMO, "Tamo Rhul", 0, 0, &[]);
        let old = std::collections::BTreeMap::from([(16_622_u32, 4)]);
        shared
            .store
            .save_character_skills(OLD_PILOT, "Old Pilot", &old, NOW)
            .expect("stored pilot");
        let hub = station_hub(AMARR_STATION, STATION, None);
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::new());
        let mut hub = hub;
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);

        assert!(harness.query_by_label("1.2211%").is_some());
        assert!(harness.query_by_label("3.375%").is_some());
        let tips = hover_tip(&mut harness, "Seller Best skilled");
        assert!(
            tips.iter()
                .any(|tip| tip == "Whose skills and standings set this hub's tax and broker fee."),
            "the seller tooltip shows: {tips:?}"
        );
        harness.remove_cursor();
        harness.run_steps(1);
        let tips = hover_tip(&mut harness, "Broker fee");
        for wanted in [
            "Fee receipt",
            "1B ISK",
            "Sales tax 3.375%",
            "33.75M",
            "Broker fee 1.2211%",
            "12.21M",
            "Total",
            "45.96M",
            "Kessa Dorn: Accounting V, Broker Relations V, Caldari State 5.23, Caldari Navy 6.10\nBest skilled",
        ] {
            assert!(
                tips.iter().any(|tip| tip == wanted),
                "the receipt shows {wanted:?}: {tips:?}"
            );
        }
        harness.remove_cursor();
        harness.run_steps(1);

        click(&mut harness, "Seller Best skilled");
        assert!(harness.query_by_label("Kessa Dorn").is_some());
        assert!(harness.query_by_label("Tamo Rhul").is_some());
        assert!(
            harness
                .query_by_label("Old Pilot (not logged in)")
                .is_some(),
            "a stored character without a login shows not logged in"
        );
        click(&mut harness, "Tamo Rhul");
        assert!(harness.query_by_label("3.00%").is_some());
        assert!(harness.query_by_label("7.5%").is_some());
        let tips = hover_tip(&mut harness, "Broker fee");
        for wanted in [
            "Fee receipt",
            "Sales tax 7.5%",
            "75.00M",
            "Broker fee 3.00%",
            "30.00M",
            "Total",
            "105.00M",
            "Tamo Rhul: Accounting 0, Broker Relations 0, Caldari State 0.00, Caldari Navy 0.00\nNamed seller",
        ] {
            assert!(
                tips.iter().any(|tip| tip == wanted),
                "the named receipt shows {wanted:?}: {tips:?}"
            );
        }
        click(&mut harness, "Save");
        let saved = harness.state_mut().cx.store.hub(id).expect("the hub");
        assert_eq!(saved.seller, Some(TAMO));
    }

    #[test]
    fn changing_destination_updates_the_seller_rates_and_receipt() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        shared.sde = Some(amarr_sde(&dir));
        shared.session.put_character(character(KESSA, "Kessa Dorn"));
        save_trader(
            &mut shared,
            KESSA,
            "Kessa Dorn",
            5,
            5,
            &[
                (mop_store::StandingKind::Faction, 500_001, 523),
                (mop_store::StandingKind::NpcCorp, 1_000_035, 610),
                (mop_store::StandingKind::Faction, 500_003, 200),
                (mop_store::StandingKind::NpcCorp, 1_000_061, 0),
            ],
        );
        let hub = station_hub(AMARR_STATION, STATION, None);
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);
        assert!(harness.query_by_label("1.2211%").is_some());

        let editor = harness
            .state_mut()
            .settings
            .editor
            .as_mut()
            .expect("an editor");
        editor.to.id = AMARR_STATION;
        editor.to.name = AMARR_NAME.to_owned();
        harness.run_steps(2);
        assert!(harness.query_by_label("1.44%").is_some());
        assert!(harness.query_by_label("3.375%").is_some());
        let tips = hover_tip(&mut harness, "Broker fee");
        for wanted in [
            "Broker fee 1.44%",
            "14.40M",
            "Kessa Dorn: Accounting V, Broker Relations V, Amarr Empire 2.00, Emperor Family 0.00\nBest skilled",
        ] {
            assert!(
                tips.iter().any(|tip| tip == wanted),
                "the Amarr receipt shows {wanted:?}: {tips:?}"
            );
        }
    }

    #[test]
    fn no_characters_falls_back_to_the_typed_fee_receipt() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        shared.sde = Some(amarr_sde(&dir));
        let hub = station_hub(AMARR_STATION, STATION, None);
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::new());
        let mut hub = hub;
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);
        assert!(harness.query_by_label("3.00%").is_some());
        assert!(harness.query_by_label("7.5%").is_some());
        let tips = hover_tip(&mut harness, "Broker fee");
        for wanted in [
            "Sales tax 7.5%",
            "75.00M",
            "Broker fee 3.00%",
            "30.00M",
            "Total",
            "105.00M",
            "Typed",
        ] {
            assert!(
                tips.iter().any(|tip| tip == wanted),
                "the typed receipt shows {wanted:?}: {tips:?}"
            );
        }
        assert!(
            !tips.iter().any(|tip| tip.contains("Kessa")),
            "no character stands in for typed settings: {tips:?}"
        );
    }

    #[test]
    fn a_structure_keeps_its_own_broker_row_without_character_standings() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        shared.session.put_character(character(KESSA, "Kessa Dorn"));
        save_trader(&mut shared, KESSA, "Kessa Dorn", 5, 5, &[]);
        let fees = mop_store::FeeSettings {
            accounting: 5,
            broker_override: Some(Rate::parse_percent("1.5").expect("a rate")),
            ..mop_store::FeeSettings::default()
        };
        shared
            .store
            .save_fee_settings(&fees)
            .expect("typed settings");
        let hub = station_hub(STATION, STRUCT_B, None);
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::new());
        let mut hub = hub;
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let harness = start(shared, settings);
        assert_eq!(
            harness
                .query_all_by_label("Structure broker fee")
                .filter(|node| node.accesskit_node().role() == Role::TextInput)
                .count(),
            1
        );
        assert!(
            harness.query_all_by_label("Broker fee").next().is_none(),
            "a structure keeps its structure broker fee row instead of the NPC broker row"
        );
        assert!(
            harness.query_by_label("3.375%").is_some(),
            "sales tax still comes from the stored profile at a structure"
        );
    }

    #[test]
    fn a_structure_uses_the_named_sellers_accounting_and_shows_a_sales_tax_receipt() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        shared.session.put_character(character(KESSA, "Kessa Dorn"));
        save_trader(&mut shared, KESSA, "Kessa Dorn", 5, 5, &[]);
        let hub = station_hub(STATION, STRUCT_B, Some(KESSA));
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::new());
        let mut hub = hub;
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);
        assert!(harness.query_by_label("3.375%").is_some());
        assert!(harness.query_by_label("7.5%").is_none());
        let tips = hover_tip(&mut harness, "Sales tax");
        for wanted in [
            "Fee receipt",
            "1B ISK",
            "Sales tax 3.375%",
            "33.75M",
            "Kessa Dorn: Accounting V\nStructure broker fee typed\nNamed seller",
        ] {
            assert!(
                tips.iter().any(|tip| tip == wanted),
                "the structure receipt shows {wanted:?}: {tips:?}"
            );
        }
    }

    #[test]
    fn a_structure_best_skilled_ignores_an_unread_character() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        shared.session.put_character(character(TAMO, "Tamo Rhul"));
        shared.session.put_character(character(KESSA, "Kessa Dorn"));
        save_trader(&mut shared, KESSA, "Kessa Dorn", 5, 5, &[]);
        let hub = station_hub(STATION, STRUCT_B, None);
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::new());
        let mut hub = hub;
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);
        assert!(harness.query_by_label("3.375%").is_some());
        let tips = hover_tip(&mut harness, "Sales tax");
        assert!(
            tips.iter().any(|tip| {
                tip == "Kessa Dorn: Accounting V\nStructure broker fee typed\nBest skilled"
            }),
            "the best-skilled structure receipt shows Kessa: {tips:?}"
        );
        assert!(
            !tips.iter().any(|tip| tip.contains("Broker Relations")),
            "the structure receipt must not state a false Broker Relations skill: {tips:?}"
        );
        assert!(
            !tips.iter().any(|tip| tip.contains("Tamo")),
            "an unread Tamo must not win with Typed values: {tips:?}"
        );
    }

    #[test]
    fn best_skilled_at_an_npc_station_ignores_an_unread_character_and_keeps_read_standings() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        shared.sde = Some(amarr_sde(&dir));
        shared.session.put_character(character(TAMO, "Tamo Rhul"));
        shared.session.put_character(character(KESSA, "Kessa Dorn"));
        save_trader(
            &mut shared,
            KESSA,
            "Kessa Dorn",
            4,
            5,
            &[
                (mop_store::StandingKind::Faction, 500_003, 200),
                (mop_store::StandingKind::NpcCorp, 1_000_061, 0),
            ],
        );
        shared
            .store
            .save_fee_settings(&mop_store::FeeSettings {
                accounting: 5,
                broker_relations: 5,
                faction_standing: mop_core::fees::Standing::from_hundredths(523).expect("standing"),
                corporation_standing: mop_core::fees::Standing::from_hundredths(610)
                    .expect("standing"),
                broker_override: None,
            })
            .expect("typed settings");
        let hub = station_hub(STATION, AMARR_STATION, None);
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::new());
        let mut hub = hub;
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);
        assert!(harness.query_by_label("4.2%").is_some());
        assert!(harness.query_by_label("1.44%").is_some());
        let tips = hover_tip(&mut harness, "Broker fee");
        for wanted in [
            "Sales tax 4.2%",
            "42.00M",
            "Broker fee 1.44%",
            "14.40M",
            "Kessa Dorn: Accounting IV, Broker Relations V, Amarr Empire 2.00, Emperor Family 0.00\nBest skilled",
        ] {
            assert!(
                tips.iter().any(|tip| tip == wanted),
                "the Amarr receipt shows {wanted:?}: {tips:?}"
            );
        }
        assert!(
            !tips.iter().any(|tip| tip.contains("Tamo")),
            "an unread Tamo must not win with Typed values: {tips:?}"
        );
    }

    #[test]
    fn hub_receipt_names_the_station_owner_and_faction_from_the_game_data() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        shared.sde = Some(amarr_sde(&dir));
        shared.session.put_character(character(KESSA, "Kessa Dorn"));
        save_trader(&mut shared, KESSA, "Kessa Dorn", 5, 5, &[]);
        let hub = station_hub(STATION, DODIXIE_STATION, None);
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::new());
        let mut hub = hub;
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &mut shared);
        let mut harness = start(shared, settings);
        let tips = hover_tip(&mut harness, "Broker fee");
        assert!(
            tips.iter().any(|tip| {
                tip == "Kessa Dorn: Accounting V, Broker Relations V, Gallente Federation 0.00, Federation Navy 0.00\nBest skilled"
            }),
            "the Dodixie receipt names its owner and faction: {tips:?}"
        );
        assert!(
            !tips.iter().any(|tip| {
                tip.contains("Corporation 1000120") || tip.contains("Faction 500004")
            }),
            "no numeric station owner stands in for the names: {tips:?}"
        );
    }
}
