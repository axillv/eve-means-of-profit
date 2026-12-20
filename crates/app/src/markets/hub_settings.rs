//! The `Hub settings` window: edits one saved hub or creates a new one.

use std::collections::BTreeSet;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};

use egui::{Context, Key, Modifiers, TextEdit, Ui, WidgetInfo, WidgetType, Window};
use mop_core::money::{Money, Rate};
use mop_core::stock::CharacterId;
use mop_esi::places::FIRST_STRUCTURE_ID;
use mop_store::Store;
use mop_store::hubs::{BuyStyle, Hub};
use mop_store::plans::SellMode;

use super::books::{broker_rate, sales_rate};
use super::buy_style;
use crate::Shared;
use crate::kit::cards::{form_card, form_row};
use crate::kit::tabs::view_tabs;
use crate::kit::{ButtonKind, add_button, add_small_button};
use crate::session::{EveAccess, lock_eve};
use crate::status::Notice;
use crate::theme::{Style, space, width};

/// What the player did with the window this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    None,
    Saved(i64),
    Deleted(i64),
}

/// The hub settings window and any structure search it is waiting for.
#[derive(Default)]
pub struct HubSettings {
    editor: Option<Editor>,
    search: Option<Search>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    From,
    To,
}

#[derive(Debug, Clone)]
struct Place {
    id: i64,
    name: String,
    query: String,
    asked: String,
    structures: Vec<(i64, String)>,
}

#[derive(Debug, Clone)]
struct Editor {
    base: Hub,
    name: String,
    from: Place,
    to: Place,
    buy_style: BuyStyle,
    sell_style: SellMode,
    fill_days: String,
    buy_fee: String,
    sell_fee: String,
    stock_days: String,
    max_per_item: String,
    min_sold_per_day: String,
    top_n: String,
    all: bool,
    picked: BTreeSet<CharacterId>,
    confirm_delete: bool,
    error: Option<String>,
}

struct Search {
    receiver: Receiver<Result<Vec<(i64, String)>, String>>,
    side: Side,
    query: String,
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
    pub fn open(&mut self, hub: Hub, characters: &BTreeSet<CharacterId>, cx: &Shared) {
        self.search = None;
        let sde = cx.sde.as_ref();
        let from_name = cx.session.place_label(hub.from_station, sde);
        let to_name = cx.session.place_label(hub.to_station, sde);
        let editor = Editor {
            name: hub.name.clone(),
            from: Place {
                id: hub.from_station,
                name: from_name,
                query: String::new(),
                asked: String::new(),
                structures: Vec::new(),
            },
            to: Place {
                id: hub.to_station,
                name: to_name,
                query: String::new(),
                asked: String::new(),
                structures: Vec::new(),
            },
            buy_style: hub.buy_style,
            sell_style: hub.sell_style,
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
            all: characters.is_empty(),
            picked: characters.clone(),
            confirm_delete: false,
            error: None,
            base: hub,
        };
        self.editor = Some(editor);
    }

    /// Drops the editor and any running search.
    pub fn close(&mut self) {
        self.editor = None;
        self.search = None;
    }

    pub fn show(&mut self, ui: &mut Ui, cx: &mut Shared) -> Outcome {
        let Self { editor, search } = self;
        if editor.is_none() {
            *search = None;
            return Outcome::None;
        }
        drain_search(search, editor, cx, ui.ctx());
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
            *editor = None;
            *search = None;
            return Outcome::None;
        }
        let title = if editor.as_ref().is_some_and(|ed| ed.base.id == 0) {
            "New hub"
        } else {
            "Hub settings"
        };
        let mut open = true;
        let mut action = ButtonAction::None;
        Window::new(title)
            .collapsible(false)
            .default_width(width::FORM_LABEL + width::POPOVER + width::RAIL)
            .open(&mut open)
            .show(ui.ctx(), |ui| {
                egui::ScrollArea::vertical().animated(false).show(ui, |ui| {
                    let Some(ed) = editor.as_mut() else {
                        return;
                    };
                    draw_cards(ui, cx, ed, search);
                    action = draw_buttons(ui, cx.style, ed);
                });
            });
        if !open || action == ButtonAction::Cancel {
            *editor = None;
            *search = None;
            return Outcome::None;
        }
        match action {
            ButtonAction::None | ButtonAction::Cancel => Outcome::None,
            ButtonAction::Save => save_clicked(editor, search, cx),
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
            ButtonAction::ConfirmDelete => delete_clicked(editor, search, cx),
        }
    }
}

impl Editor {
    fn place_mut(&mut self, side: Side) -> &mut Place {
        match side {
            Side::From => &mut self.from,
            Side::To => &mut self.to,
        }
    }
}

fn money_text(amount: Money) -> String {
    let raw = amount.ten_thousandths();
    match (raw.checked_rem(10_000), raw.checked_div(10_000)) {
        (Some(0), Some(whole)) => whole.to_string(),
        _ => amount.to_plain(),
    }
}

fn drain_search(
    search: &mut Option<Search>,
    editor: &mut Option<Editor>,
    cx: &mut Shared,
    ctx: &Context,
) {
    let Some(current) = search.take() else {
        return;
    };
    match current.receiver.try_recv() {
        Ok(result) => {
            if let Some(ed) = editor.as_mut() {
                let place = ed.place_mut(current.side);
                if place.asked == current.query && place.query.trim() == current.query {
                    match result {
                        Ok(structures) => place.structures = structures,
                        Err(error) => cx.notices.push(Notice::error(format!(
                            "Could not search structures: {error}"
                        ))),
                    }
                }
            }
        }
        Err(TryRecvError::Empty) => {
            ctx.request_repaint();
            *search = Some(current);
        }
        Err(TryRecvError::Disconnected) => {
            cx.notices.push(Notice::error(
                "The background worker has stopped. Restart the app.",
            ));
        }
    }
}

fn search_structures(
    eve: &Arc<Mutex<Box<dyn EveAccess>>>,
    character_id: u64,
    query: &str,
    now: i64,
) -> Result<Vec<(i64, String)>, String> {
    let mut login = lock_eve(eve);
    let ids = login
        .search_structures(character_id, query, now)
        .map_err(|error| error.to_string())?;
    let mut found = Vec::new();
    for id in ids.into_iter().take(8) {
        if let Ok(Some(info)) = login.structure_info(character_id, id, now) {
            found.push((id, info.name));
        }
    }
    Ok(found)
}

fn request_structures(
    side: Side,
    place: &mut Place,
    search: &mut Option<Search>,
    cx: &mut Shared,
    ctx: &Context,
) {
    if search.is_some() {
        return;
    }
    let query = place.query.trim().to_owned();
    if query.chars().count() < 3 || query == place.asked {
        return;
    }
    let Some(character) = cx.session.characters().first() else {
        return;
    };
    let character_id = character.id;
    place.asked = query.clone();
    place.structures.clear();
    let eve = cx.session.eve();
    let now = (cx.clock)();
    let (tx, receiver) = mpsc::channel();
    let text = query.clone();
    let job = Box::new(move || {
        let result = search_structures(&eve, character_id, &text, now);
        drop(tx.send(result));
    });
    if cx.worker.run(job) {
        *search = Some(Search {
            receiver,
            side,
            query,
        });
    } else {
        cx.notices.push(Notice::error(
            "The background worker has stopped. Restart the app.",
        ));
    }
    ctx.request_repaint();
}

fn draw_cards(ui: &mut Ui, cx: &mut Shared, ed: &mut Editor, search: &mut Option<Search>) {
    hub_card(ui, cx, ed, search);
    ui.add_space(space::M);
    buying_card(ui, &cx.style, ed);
    ui.add_space(space::M);
    selling_card(ui, cx, ed);
    ui.add_space(space::M);
    limits_card(ui, &cx.style, ed);
    ui.add_space(space::M);
}

fn text_field(ui: &mut Ui, text: &mut String, label: &str) {
    let response = ui.add(TextEdit::singleline(text));
    let current = text.clone();
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(WidgetType::TextEdit, ui.is_enabled(), label);
        info.current_text_value = Some(current.clone());
        info
    });
}

fn place_row(
    ui: &mut Ui,
    style: &Style,
    cx: &mut Shared,
    search: &mut Option<Search>,
    place: &mut Place,
    side: Side,
    label: &str,
) {
    form_row(ui, style, label, |ui| {
        ui.label(place.name.as_str());
        ui.add_space(space::S);
        text_field(ui, &mut place.query, label);
    });
    if place.query.trim().is_empty() {
        return;
    }
    let query = place.query.trim();
    let mut matches: Vec<(i64, String)> = Vec::new();
    if let Some(sde) = cx.sde.as_ref()
        && let Ok(stations) = sde.search_stations(query, 8)
    {
        matches.extend(stations);
    }
    let known: BTreeSet<i64> = matches.iter().map(|(id, _)| *id).collect();
    matches.extend(
        place
            .structures
            .iter()
            .filter(|(id, _)| !known.contains(id))
            .cloned(),
    );
    let mut picked = None;
    if !matches.is_empty() {
        ui.horizontal_wrapped(|ui| {
            for (id, name) in &matches {
                if add_small_button(ui, style, name.as_str(), ButtonKind::Plain).clicked() {
                    picked = Some((*id, name.clone()));
                }
            }
        });
    }
    if let Some((id, name)) = picked {
        place.id = id;
        place.name = name;
        place.query.clear();
        place.structures.clear();
    }
    request_structures(side, place, search, cx, ui.ctx());
}

fn hub_card(ui: &mut Ui, cx: &mut Shared, ed: &mut Editor, search: &mut Option<Search>) {
    let style = cx.style;
    form_card(ui, &style, "Hub", |ui| {
        form_row(ui, &style, "Name", |ui| {
            text_field(ui, &mut ed.name, "Name");
        });
        place_row(ui, &style, cx, search, &mut ed.from, Side::From, "From");
        place_row(ui, &style, cx, search, &mut ed.to, Side::To, "To");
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
        form_row(ui, &style, "Characters", |ui| {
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
                form_row(ui, &style, "", |ui| {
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
    });
}

fn buying_card(ui: &mut Ui, style: &Style, ed: &mut Editor) {
    form_card(ui, style, "Buying", |ui| {
        form_row(ui, style, "Buy from", |ui| {
            let selected = match ed.buy_style {
                BuyStyle::SellOrders => 0,
                BuyStyle::BuyOrder => 1,
            };
            if let Some(index) = view_tabs(ui, style, &["Sell orders", "Buy order"], selected) {
                ed.buy_style = if index == 0 {
                    BuyStyle::SellOrders
                } else {
                    BuyStyle::BuyOrder
                };
            }
        });
        if ed.buy_style == BuyStyle::BuyOrder {
            form_row(ui, style, "Days to fill", |ui| {
                text_field(ui, &mut ed.fill_days, "Days to fill");
            });
            if ed.from.id >= FIRST_STRUCTURE_ID {
                form_row(ui, style, "Structure broker fee %", |ui| {
                    text_field(ui, &mut ed.buy_fee, "Structure broker fee %");
                });
            }
        }
    });
}

fn fee_labels(cx: &mut Shared) -> (String, String) {
    match cx.store.fee_settings() {
        Ok(fees) => (
            format!("{}%", buy_style::percent_two(broker_rate(&fees))),
            format!("{}%", buy_style::percent_two(sales_rate(&fees))),
        ),
        Err(error) => {
            cx.notices.push(Notice::error(format!(
                "Could not read the fee settings: {error}"
            )));
            ("—".to_owned(), "—".to_owned())
        }
    }
}

fn selling_card(ui: &mut Ui, cx: &mut Shared, ed: &mut Editor) {
    let style = cx.style;
    let (broker, sales) = fee_labels(cx);
    form_card(ui, &style, "Selling", |ui| {
        form_row(ui, &style, "Sell to", |ui| {
            let selected = match ed.sell_style {
                SellMode::SellOrder => 0,
                SellMode::BuyOrders => 1,
            };
            if let Some(index) = view_tabs(ui, &style, &["Sell order", "Buy orders"], selected) {
                ed.sell_style = if index == 0 {
                    SellMode::SellOrder
                } else {
                    SellMode::BuyOrders
                };
            }
        });
        if ed.sell_style == SellMode::SellOrder && ed.to.id >= FIRST_STRUCTURE_ID {
            form_row(ui, &style, "Structure broker fee %", |ui| {
                text_field(ui, &mut ed.sell_fee, "Structure broker fee %");
            });
        }
        form_row(ui, &style, "Broker fee", |ui| {
            ui.label(broker.as_str());
        });
        form_row(ui, &style, "Sales tax", |ui| {
            ui.label(sales.as_str());
        });
    });
}

fn limits_card(ui: &mut Ui, style: &Style, ed: &mut Editor) {
    form_card(ui, style, "Limits", |ui| {
        form_row(ui, style, "Stock days", |ui| {
            text_field(ui, &mut ed.stock_days, "Stock days");
        });
        form_row(ui, style, "Max per item (ISK)", |ui| {
            text_field(ui, &mut ed.max_per_item, "Max per item (ISK)");
        });
        form_row(ui, style, "Min sold/day", |ui| {
            text_field(ui, &mut ed.min_sold_per_day, "Min sold/day");
        });
        form_row(ui, style, "Items to check", |ui| {
            text_field(ui, &mut ed.top_n, "Items to check");
        });
    });
}

fn draw_buttons(ui: &mut Ui, style: Style, ed: &Editor) -> ButtonAction {
    if let Some(error) = &ed.error {
        ui.colored_label(style.neg, error.as_str());
    }
    let mut action = ButtonAction::None;
    ui.horizontal(|ui| {
        if ed.confirm_delete {
            ui.label("Delete this hub?");
            if add_button(ui, &style, "Delete", ButtonKind::Plain).clicked() {
                action = ButtonAction::ConfirmDelete;
            }
            if add_button(ui, &style, "Keep", ButtonKind::Plain).clicked() {
                action = ButtonAction::Keep;
            }
        } else {
            if add_button(ui, &style, "Save", ButtonKind::Primary).clicked() {
                action = ButtonAction::Save;
            }
            if add_button(ui, &style, "Cancel", ButtonKind::Plain).clicked() {
                action = ButtonAction::Cancel;
            }
            if ed.base.id != 0 && add_button(ui, &style, "Delete hub", ButtonKind::Plain).clicked()
            {
                action = ButtonAction::StartDelete;
            }
        }
    });
    action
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

fn build(editor: &Editor) -> Result<(Hub, BTreeSet<CharacterId>), String> {
    if editor.name.trim().is_empty() {
        return Err("Give the hub a name.".to_owned());
    }
    if editor.from.id == editor.to.id {
        return Err("From and To are the same place.".to_owned());
    }
    let buy_order = editor.buy_style == BuyStyle::BuyOrder;
    let sell_order = editor.sell_style == SellMode::SellOrder;
    let fill_days = if buy_order {
        let text = editor.fill_days.trim();
        if text.is_empty() {
            None
        } else {
            match text.parse::<u32>() {
                Ok(days) if (1..=365).contains(&days) => Some(days),
                _ => return Err("Days to fill must be 1 to 365.".to_owned()),
            }
        }
    } else {
        None
    };
    let buy_fee = if buy_order && editor.from.id >= FIRST_STRUCTURE_ID {
        parse_fee(editor.buy_fee.trim())?
    } else {
        None
    };
    let sell_fee = if sell_order && editor.to.id >= FIRST_STRUCTURE_ID {
        parse_fee(editor.sell_fee.trim())?
    } else {
        None
    };
    let stock_days = match editor.stock_days.trim().parse::<u32>() {
        Ok(days) if days >= 1 => days,
        _ => return Err("Stock days must be at least 1.".to_owned()),
    };
    let max_per_item = match Money::parse_isk(editor.max_per_item.trim()) {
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

fn save_clicked(
    editor: &mut Option<Editor>,
    search: &mut Option<Search>,
    cx: &mut Shared,
) -> Outcome {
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
            *search = None;
            Outcome::Saved(id)
        }
        Err(error) => {
            ed.error = Some(error);
            Outcome::None
        }
    }
}

fn delete_clicked(
    editor: &mut Option<Editor>,
    search: &mut Option<Search>,
    cx: &mut Shared,
) -> Outcome {
    let Some(ed) = editor.as_mut() else {
        return Outcome::None;
    };
    let id = ed.base.id;
    match cx.store.delete_hub(id) {
        Ok(()) => {
            *editor = None;
            *search = None;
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
    use std::cell::Cell;
    use std::collections::BTreeSet;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
    use std::thread;
    use std::time::{Duration, Instant};

    use egui::accesskit::Role;
    use egui::{Key, Modifiers, vec2};
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use mop_core::money::{Money, Rate};
    use mop_core::volume::Volume;
    use mop_esi::character_data::{CharacterData, Kind, Refreshed};
    use mop_esi::characters::{Character, Login};
    use mop_esi::error::EsiError;
    use mop_esi::industry::IndustryData;
    use mop_esi::places::{NamingReport, StructureNames};
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError};
    use mop_store::hubs::{BuyStyle, Hub, PriceMode, RateMode};
    use mop_store::plans::SellMode;
    use mop_store::{Density, Store, StoreError};
    use tempfile::TempDir;

    use super::{Editor, HubSettings, Outcome, build};
    use crate::Shared;
    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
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
            Ok(self.state.ids.clone())
        }

        fn structure_info(
            &mut self,
            character_id: u64,
            structure_id: i64,
            _now: i64,
        ) -> Result<Option<StructureInfo>, EsiError> {
            locked(&self.state.infos).push((character_id, structure_id));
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

    fn valid_editor(shared: &Shared) -> Editor {
        let mut settings = HubSettings::default();
        settings.open(full_hub(), &BTreeSet::new(), shared);
        settings.editor.clone().expect("an editor")
    }

    struct Bench {
        settings: HubSettings,
        cx: Shared,
        outcomes: Vec<Outcome>,
    }

    fn start(shared: Shared, settings: HubSettings) -> Harness<'static, Bench> {
        let style = shared.style;
        let ready = Rc::new(Cell::new(false));
        let ready_out = Rc::clone(&ready);
        let mut harness = Harness::builder()
            .with_size(vec2(900.0, 1100.0))
            .build_ui_state(
                move |ui, state: &mut Bench| {
                    style.apply(ui.ctx());
                    if !ready_out.replace(true) {
                        return;
                    }
                    let outcome = state.settings.show(ui, &mut state.cx);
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

    #[test]
    fn a_saved_hub_round_trips_unchanged_through_the_window() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        shared.session.put_character(character(9001, "Pilot"));
        let mut hub = full_hub();
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::from([9001]));
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub.clone(), &BTreeSet::from([9001]), &shared);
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
        let shared = shared(&dir);
        let base = valid_editor(&shared);
        let mut ed = base.clone();
        ed.name = "   ".to_owned();
        assert_eq!(build(&ed).unwrap_err(), "Give the hub a name.");
        let mut ed = base.clone();
        ed.to.id = ed.from.id;
        assert_eq!(build(&ed).unwrap_err(), "From and To are the same place.");
        let mut ed = base.clone();
        ed.fill_days = "0".to_owned();
        assert_eq!(build(&ed).unwrap_err(), "Days to fill must be 1 to 365.");
        let mut ed = base.clone();
        ed.buy_fee = "50.01".to_owned();
        assert_eq!(build(&ed).unwrap_err(), "The broker fee must be 0 to 50%.");
        let mut ed = base.clone();
        ed.stock_days = "0".to_owned();
        assert_eq!(build(&ed).unwrap_err(), "Stock days must be at least 1.");
        let mut ed = base.clone();
        ed.max_per_item = "0".to_owned();
        assert_eq!(
            build(&ed).unwrap_err(),
            "Max per item must be more than 0 ISK."
        );
        let mut ed = base.clone();
        ed.min_sold_per_day = "1.5".to_owned();
        assert_eq!(
            build(&ed).unwrap_err(),
            "Min sold/day must be a whole number."
        );
        let mut ed = base.clone();
        ed.top_n = "0".to_owned();
        assert_eq!(build(&ed).unwrap_err(), "Items to check must be 1 to 500.");
        let mut ed = base;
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
        settings.open(hub.clone(), &BTreeSet::from([9001]), &shared);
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
    fn hidden_fee_fields_are_saved_as_none() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        let mut hub = full_hub();
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::new());
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &shared);
        let mut harness = start(shared, settings);
        click(&mut harness, "Sell orders");
        click(&mut harness, "Buy orders");
        click(&mut harness, "Save");
        let state = harness.state_mut();
        let saved = state.cx.store.hub(id).expect("the hub");
        assert_eq!(saved.fill_days, None);
        assert_eq!(saved.buy_structure_fee, None);
        assert_eq!(saved.sell_structure_fee, None);
    }

    #[test]
    fn a_station_destination_hides_its_structure_fee() {
        let dir = TempDir::new().expect("a temporary directory");
        let mut shared = shared(&dir);
        let mut hub = full_hub();
        hub.to_station = STATION;
        hub.sell_style = SellMode::SellOrder;
        hub.sell_structure_fee = Some(Rate::from_ppm(15_000));
        let id = stored_hub(&mut shared, hub.clone(), &BTreeSet::new());
        hub.id = id;
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &shared);
        let mut harness = start(shared, settings);
        click(&mut harness, "Save");
        let state = harness.state_mut();
        assert_eq!(
            state.cx.store.hub(id).expect("the hub").sell_structure_fee,
            None
        );
    }

    #[test]
    fn a_new_hub_saves_the_typed_name_and_keeps_cargo_and_budget() {
        let dir = TempDir::new().expect("a temporary directory");
        let shared = shared(&dir);
        let cargo = Volume::from_ten_thousandths(800_000_000);
        let budget = Some(Money::from_ten_thousandths(7_500_000_000_000));
        let hub = Hub {
            name: String::new(),
            cargo,
            budget,
            ..Hub::default()
        };
        let mut settings = HubSettings::default();
        settings.open(hub, &BTreeSet::new(), &shared);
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
            &shared,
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
        settings.open(hub, &BTreeSet::new(), &shared);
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
        settings.open(hub, &BTreeSet::new(), &shared);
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
        settings.open(hub, &BTreeSet::new(), &shared);
        let mut harness = start(shared, settings);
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
            assert!(ed.from.query.is_empty());
            assert!(ed.from.structures.is_empty());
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
        settings.open(hub.clone(), &BTreeSet::new(), &shared);
        let mut harness = start(shared, settings);
        harness.key_press(Key::Escape);
        harness.run_steps(2);
        {
            let state = harness.state();
            assert!(!state.settings.is_open());
            assert!(state.settings.editor.is_none());
            assert!(state.settings.search.is_none());
        }
        assert_eq!(harness.state_mut().cx.store.hub(id).expect("the hub"), hub);
        {
            let bench = harness.state_mut();
            let characters = BTreeSet::new();
            bench.settings.open(hub.clone(), &characters, &bench.cx);
        }
        harness.run_steps(2);
        click(&mut harness, "Cancel");
        {
            let state = harness.state();
            assert!(!state.settings.is_open());
            assert!(state.settings.editor.is_none());
            assert!(state.settings.search.is_none());
            assert!(state.outcomes.is_empty());
        }
        assert_eq!(harness.state_mut().cx.store.hub(id).expect("the hub"), hub);
    }
}
