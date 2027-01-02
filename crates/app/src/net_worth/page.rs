//! The Net worth page: the headline card over the kept history, the chart and the character and
//! part tables.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use egui::{
    Align, Color32, Context, CornerRadius, Id, Label, Layout, Rect, Response, RichText, ScrollArea,
    Sense, Ui, UiBuilder, pos2, vec2,
};
use mop_core::industry::TypeId;
use mop_core::money::Money;
use mop_core::net_worth::{CharacterKey, Part, PriceBasis, Record};
use mop_core::price_history::day_of;
use mop_jeve::{read_tracker, tracker_path};
use mop_market::book::PriceRule;
use mop_store::net_worth::ImportReport;
use mop_store::{NetWorthSettings, Store, StoreError};

use crate::Shared;
use crate::build::inputs::rule_name;
use crate::characters;
use crate::empty;
use crate::kit::cards::table_card;
use crate::kit::character_filter::{self, Entry, Pick, Words};
use crate::kit::fmt::{self, Separators};
use crate::kit::frame::{self, Header, ValueTone};
use crate::kit::notes;
use crate::kit::numbers;
use crate::kit::one_of::one_of;
use crate::kit::{self, ButtonKind};
use crate::net_worth::data::MemberValue;
use crate::net_worth::data::read::{self, Read};
use crate::net_worth::model::{
    self, Band, ChangeResult, CharacterRow, HiddenRow, Input, Model, PartRow, Value,
};
use crate::net_worth::{
    CHARACTERS_SETTING, PLEX_SETTING, RANGE_SETTING, Range, join_pick, known_names,
};
use crate::net_worth::{hidden, plot};
use crate::rail::Page;
use crate::session::{EveAccess, lock_eve};
use crate::status::{Notice, logfile};
use crate::table::model::{Cell, Column, ColumnKind, Row, SortKey, row_height};
use crate::table::{HEADER_HEIGHT, Table};
use crate::theme::{Style, height, space, text};

/// One day, in seconds.
const ONE_DAY: i64 = 86_400;
/// The width of the Parts table card.
const PARTS_WIDTH: f32 = 480.0;
/// The page width under which the two table cards stack.
const STACK_BELOW: f32 = 900.0;
/// The character table column widths.
const CHAR_ASSETS: f32 = 76.0;
const CHAR_WALLET: f32 = 76.0;
const CHAR_SELL_ORDERS: f32 = 88.0;
const CHAR_OTHER: f32 = 96.0;
const CHAR_TOTAL: f32 = 80.0;
/// The parts table fixed columns: Value, Share and Prices.
const PART_VALUE: f32 = 150.0;
const PART_SHARE: f32 = 76.0;
const PART_PRICES: f32 = 130.0;
/// The swatch beside a band's name.
const SWATCH: f32 = 10.0;
/// How many pixels apart the headline pairs stand.
const PAIR_GAP: f32 = space::XL;
/// The hover of a character's stale mark.
const STALE_HOVER: &str = "Updated";

/// The setting holding the range, price and parts the page last read.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ReadKey {
    range: Range,
    price: PriceRule,
    store: u64,
    login: Vec<(u64, u64)>,
    /// The session's stock revision: it moves when jEve's characters arrive.
    stock: u64,
    minute: i64,
}

/// What a model build is for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ModelKey {
    read: u64,
    chars: Pick,
    shown: BTreeSet<Band>,
    sep: Separators,
    day: i64,
}

/// What the jEve import job left for the page.
#[derive(Debug)]
enum ImportAnswer {
    NoHistory,
    Failed,
    Imported {
        report: ImportReport,
        read: Box<Result<Read, String>>,
        key: ReadKey,
    },
}

/// The open one-of menus and the last drawn rectangle of each popup.
#[derive(Debug, Default)]
struct Menus {
    range: bool,
    price: bool,
    range_rect: Option<Rect>,
    price_rect: Option<Rect>,
    hidden: bool,
    hidden_rect: Option<Rect>,
    /// The moment of the chart point whose right-click menu is open.
    point: Option<i64>,
    frame: Option<u64>,
}

/// One headline pair.
struct PairRow {
    label: String,
    value: String,
    tone: ValueTone,
    hover: Option<String>,
}

/// One cell to draw in a footer.
struct FooterCell {
    text: String,
    hover: Option<String>,
    colour: Color32,
    right: bool,
}

/// Everything the Net worth page holds between frames.
pub struct NetWorthPage {
    started: bool,
    settings_revision: Option<u64>,
    /// Whether the last settings read failed, so the player is told once and not at every save.
    settings_failed: bool,
    range: Range,
    price: PriceRule,
    basis: PriceBasis,
    shown: BTreeSet<Band>,
    chars: Pick,
    menus: Menus,
    read_key: Option<ReadKey>,
    read_rx: Option<Receiver<Result<Read, String>>>,
    read: Option<Read>,
    read_error: bool,
    read_seq: u64,
    model: Option<Model>,
    model_key: Option<ModelKey>,
    /// The points taken off the chart, newest first.
    hidden: Vec<HiddenRow>,
    /// The range and the price rule the held points were read for.
    read_for: Option<(Range, PriceRule)>,
    import_rx: Option<Receiver<ImportAnswer>>,
    reads: u64,
    builds: u64,
}

impl Default for NetWorthPage {
    fn default() -> Self {
        Self {
            started: false,
            settings_revision: None,
            settings_failed: false,
            range: Range::default(),
            price: PriceRule::SellFivePercent,
            basis: PriceBasis::Midpoint,
            shown: all_bands(),
            chars: Pick::All,
            menus: Menus::default(),
            read_key: None,
            read_rx: None,
            read: None,
            read_error: false,
            read_seq: 0,
            model: None,
            model_key: None,
            hidden: Vec::new(),
            read_for: None,
            import_rx: None,
            reads: 0,
            builds: 0,
        }
    }
}

/// Every band.
fn all_bands() -> BTreeSet<Band> {
    Band::ALL.into_iter().collect()
}

/// Draws the Net worth page.
pub fn show(ui: &mut Ui, cx: &mut Shared, page: &mut NetWorthPage) {
    let ctx = ui.ctx().clone();
    refresh_settings(cx, page);
    close_menus_when_left(page, &ctx);
    let now = (cx.clock)();
    drain_read(page);
    drain_import(page, cx);
    let key = read_key(cx, page, now);
    if page.read_rx.is_none() && page.read_key.as_ref() != Some(&key) {
        start_read(page, cx, &ctx, key, now);
    }
    let sep = numbers::style(&ctx).separators;
    if let Some(read) = page.read.as_ref() {
        join_pick(&mut page.chars, &read.known);
    }
    refresh_model(page, cx, now, sep);
    let refreshing = characters::refreshing(&ctx);
    let age = age_text(cx, page, now);
    let action_label = if refreshing { "Updating…" } else { "Update" };
    let clicked = frame::page_header(
        ui,
        &cx.style,
        Header {
            title: "Net worth",
            age: Some(&age.0),
            age_stale: age.1,
            age_hover: None,
            action: Some(action_label),
        },
        |_| {},
    );
    if clicked && !refreshing {
        characters::refresh_all(cx, &ctx, true);
    }
    if page.read_error && notes::error_line(ui, &cx.style, "Net worth failed to load.") {
        page.read_error = false;
        page.read_key = None;
    }
    let Some(read) = page.read.as_ref() else {
        return;
    };
    let has_login = !cx.session.characters().is_empty();
    let has_records = !read.characters.is_empty();
    let no_points = read.points.is_empty();
    if no_points && !has_records {
        let (sentence, action) = if has_login {
            ("No net worth history yet.", "Update")
        } else {
            ("No characters yet.", "Add character")
        };
        let importing = page.import_rx.is_some();
        match empty_card(ui, &cx.style, sentence, action, importing) {
            Some(EmptyClick::Import) => start_import(page, cx, &ctx, now),
            Some(EmptyClick::Action) if has_login => characters::refresh_all(cx, &ctx, true),
            Some(EmptyClick::Action) => empty::request(&ctx, Page::Characters),
            None => {}
        }
        return;
    }
    let viewport = ui.available_height().max(0.0);
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // The gap between the cards is exact.
            ui.spacing_mut().item_spacing.y = 0.0;
            let top = ui.cursor().top();
            draw_main_card(ui, cx, page, &ctx, now, sep);
            if let Some(model) = page.model.as_ref()
                && !model.bands.is_empty()
            {
                let used = ui.cursor().top() - top;
                let height = (viewport - used - space::M).max(0.0);
                ui.add_space(space::M);
                draw_tables(ui, cx, page, model, sep, height);
            }
        });
}

/// What the player clicked on the empty page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EmptyClick {
    Action,
    Import,
}

/// The page before its first record: one sentence, the main button, and jEve's history, which
/// needs no login.
fn empty_card(
    ui: &mut Ui,
    style: &Style,
    sentence: &str,
    action: &str,
    importing: bool,
) -> Option<EmptyClick> {
    let mut clicked = None;
    kit::sheet_body(ui, style, vec2(space::L, space::XL), |ui| {
        ui.set_min_width(ui.available_width());
        ui.spacing_mut().item_spacing = vec2(space::S, 0.0);
        ui.label(
            RichText::new(sentence)
                .font(text::BODY.font())
                .color(style.text),
        );
        ui.add_space(space::M);
        ui.horizontal(|ui| {
            if kit::add_button(ui, style, action, ButtonKind::Primary).clicked() {
                clicked = Some(EmptyClick::Action);
            }
            if import_button(ui, style, importing) {
                clicked = Some(EmptyClick::Import);
            }
        });
    });
    clicked
}

/// The jEve import button; returns whether it was clicked.
fn import_button(ui: &mut Ui, style: &Style, importing: bool) -> bool {
    let label = import_label(importing);
    kit::add_enabled_button(ui, style, !importing, label, ButtonKind::Plain).clicked()
}

fn import_label(importing: bool) -> &'static str {
    if importing {
        "Importing…"
    } else {
        "Import jEve history"
    }
}

/// Reads the saved settings on the first frame and after a change this page did not make.
fn refresh_settings(cx: &mut Shared, page: &mut NetWorthPage) {
    if !page.started {
        page.started = true;
        page.settings_revision = None;
    }
    let revision = cx.store.revision();
    if page.settings_revision == Some(revision) {
        return;
    }
    match try_read_settings(cx) {
        Ok((range, price, basis, shown, chars)) => {
            page.range = range;
            page.price = price;
            page.basis = basis;
            page.shown = shown;
            page.chars = chars;
            page.settings_failed = false;
        }
        // The page keeps the choices it has: the defaults at the first read.
        Err(error) if !page.settings_failed => {
            page.settings_failed = true;
            cx.notices.push(Notice::error(format!(
                "Could not read the net worth settings: {error}"
            )));
        }
        Err(_) => {}
    }
    page.settings_revision = Some(revision);
}

fn try_read_settings(
    cx: &mut Shared,
) -> Result<(Range, PriceRule, PriceBasis, BTreeSet<Band>, Pick), StoreError> {
    let range = cx
        .store
        .setting(RANGE_SETTING)?
        .as_deref()
        .and_then(Range::from_code)
        .unwrap_or_default();
    let price = cx.store.value_price()?;
    let settings = cx.store.net_worth_settings()?;
    let mut shown: BTreeSet<Band> = settings.shown.into_iter().map(Band::Part).collect();
    // An unset or unknown text keeps the vault on.
    if cx.store.setting(PLEX_SETTING)?.as_deref() != Some("0") {
        shown.insert(Band::Plex);
    }
    let chars = cx
        .store
        .setting(CHARACTERS_SETTING)?
        .as_deref()
        .map_or(Pick::All, Pick::from_text);
    Ok((range, price, settings.basis, shown, chars))
}

/// Closes the one-of popups when the page was not drawn in the frame before.
fn close_menus_when_left(page: &mut NetWorthPage, ctx: &Context) {
    let frame = ctx.cumulative_frame_nr();
    if page
        .menus
        .frame
        .is_some_and(|last| frame > last.saturating_add(1))
    {
        page.menus.range = false;
        page.menus.price = false;
        page.menus.range_rect = None;
        page.menus.price_rect = None;
        page.menus.hidden = false;
        page.menus.hidden_rect = None;
        page.menus.point = None;
    }
    page.menus.frame = Some(frame);
}

/// The start of the day the range reaches back to, so its first day counts whole.
fn range_start(range: Range, now: i64) -> i64 {
    day_of(range.from(now)).saturating_mul(ONE_DAY)
}

/// The key the current settings and clock ask to read for.
fn read_key(cx: &Shared, page: &NetWorthPage, now: i64) -> ReadKey {
    ReadKey {
        range: page.range,
        price: page.price,
        store: cx.store.revision(),
        login: cx
            .session
            .characters()
            .iter()
            .map(|character| (character.id, cx.session.revision(character.id)))
            .collect(),
        stock: cx.session.stock_revision(),
        minute: now.div_euclid(60),
    }
}

fn start_read(page: &mut NetWorthPage, cx: &mut Shared, ctx: &Context, key: ReadKey, now: i64) {
    let user_db = cx.data_dir.join(crate::USER_DB);
    let sde_path = cx.data_dir.join(crate::SDE_DB);
    let from = range_start(page.range, now);
    let known = read_names(cx);
    let (tx, rx) = mpsc::channel();
    let repaint = ctx.clone();
    let job = Box::new(move || {
        let result = known.and_then(|known| read::read(&user_db, &sde_path, from, now, &known));
        drop(tx.send(result));
        repaint.request_repaint();
    });
    page.read_key = Some(key);
    // The count rises by one per started read, far from the top of u64.
    page.reads = page.reads.saturating_add(1);
    if cx.worker.run(job) {
        page.read_rx = Some(rx);
    } else {
        page.read_error = true;
        cx.notices.push(Notice::error(
            "The background worker has stopped. Restart the app.",
        ));
    }
}

fn drain_read(page: &mut NetWorthPage) {
    let received = match page.read_rx.as_ref() {
        Some(rx) => match rx.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Some(Err(String::new())),
        },
        None => return,
    };
    page.read_rx = None;
    match received {
        Some(Ok(read)) => {
            if let Some(error) = read.price_error.as_ref() {
                logfile::write("error", &format!("Net worth failed to load: {error}"));
                page.read_error = true;
            } else {
                page.read_for = page.read_key.as_ref().map(|key| (key.range, key.price));
                page.read = Some(read);
                page.read_error = false;
                // The count rises by one per arrived read, far from the top of u64.
                page.read_seq = page.read_seq.saturating_add(1);
            }
        }
        Some(Err(error)) => {
            logfile::write("error", &format!("Net worth failed to load: {error}"));
            page.read_error = true;
        }
        None => {}
    }
}

fn drain_import(page: &mut NetWorthPage, cx: &mut Shared) {
    let received = match page.import_rx.as_ref() {
        Some(rx) => match rx.try_recv() {
            Ok(answer) => answer,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => ImportAnswer::Failed,
        },
        None => return,
    };
    page.import_rx = None;
    match received {
        ImportAnswer::NoHistory => {
            cx.notices.push(Notice::info("No jEve history found."));
        }
        ImportAnswer::Failed => {
            cx.notices
                .push(Notice::error("jEve history failed to import."));
        }
        ImportAnswer::Imported { report, read, key } => {
            cx.notices.push(Notice::info(format!(
                "Imported {} {} from jEve. {} already there, {} after your own data.",
                report.added,
                if report.added == 1 { "point" } else { "points" },
                report.duplicates,
                report.after_app_data
            )));
            match *read {
                Ok(found) => {
                    if let Some(error) = found.price_error.as_ref() {
                        logfile::write("error", &format!("Net worth failed to load: {error}"));
                        page.read_error = true;
                    } else {
                        page.read_for = Some((key.range, key.price));
                        page.read = Some(found);
                        page.read_error = false;
                        page.read_key = Some(key);
                        // The count rises by one per arrived read, far from the top of u64.
                        page.read_seq = page.read_seq.saturating_add(1);
                    }
                }
                Err(error) => {
                    logfile::write("error", &format!("Net worth failed to load: {error}"));
                    page.read_error = true;
                }
            }
        }
    }
}

/// Writes why an import failed to the log; the player gets the short notice.
fn import_failed(error: &dyn std::fmt::Display) -> ImportAnswer {
    logfile::write("error", &format!("jEve history failed to import: {error}"));
    ImportAnswer::Failed
}

/// Runs the whole jEve import on the worker with its own connection, then reads the points again.
fn run_import(
    eve: &Mutex<Box<dyn EveAccess>>,
    user_db: &Path,
    sde_path: &Path,
    from: i64,
    now: i64,
    key: ReadKey,
    known: Result<BTreeMap<String, u64>, String>,
) -> ImportAnswer {
    let Some(profiles) = lock_eve(eve).jeve_folder() else {
        return ImportAnswer::NoHistory;
    };
    let Some(parent) = profiles.parent() else {
        return ImportAnswer::NoHistory;
    };
    let records: Vec<Record> = match read_tracker(&tracker_path(parent)) {
        Ok(Some(records)) => records,
        Ok(None) => return ImportAnswer::NoHistory,
        Err(error) => return import_failed(&error),
    };
    let mut store = match Store::open(user_db, now) {
        Ok(opened) => opened.store,
        Err(error) => return import_failed(&error),
    };
    let report = match store.import_records(&records) {
        Ok(report) => report,
        Err(error) => return import_failed(&error),
    };
    let read = Box::new(known.and_then(|known| read::read(user_db, sde_path, from, now, &known)));
    ImportAnswer::Imported { report, read, key }
}

fn start_import(page: &mut NetWorthPage, cx: &mut Shared, ctx: &Context, now: i64) {
    if page.import_rx.is_some() {
        return;
    }
    let key = read_key(cx, page, now);
    let from = range_start(page.range, now);
    let user_db = cx.data_dir.join(crate::USER_DB);
    let sde_path = cx.data_dir.join(crate::SDE_DB);
    let eve = cx.session.eve();
    let known = read_names(cx);
    let (tx, rx) = mpsc::channel();
    let repaint = ctx.clone();
    let job = Box::new(move || {
        let answer = run_import(&eve, &user_db, &sde_path, from, now, key, known);
        drop(tx.send(answer));
        repaint.request_repaint();
    });
    if cx.worker.run(job) {
        page.import_rx = Some(rx);
    } else {
        cx.notices
            .push(Notice::error("jEve history failed to import."));
    }
}

/// The known characters' names for a read on the worker.
fn read_names(cx: &Shared) -> Result<BTreeMap<String, u64>, String> {
    known_names(&cx.store, &cx.session)
        .map_err(|error| format!("Could not read the character names: {error}"))
}

/// The names of characters from the login first, then jEve's own, then those the records were
/// read with, which holds the removed characters.
fn display_names(cx: &Shared, read: Option<&Read>) -> BTreeMap<u64, String> {
    let mut names = BTreeMap::new();
    for character in cx.session.characters() {
        names.insert(character.id, character.name.clone());
    }
    if let Some(jeve) = cx.session.jeve() {
        for held in &jeve.characters {
            if let Ok(id) = u64::try_from(held.character_id)
                && !names.contains_key(&id)
            {
                names.insert(id, held.name.clone());
            }
        }
    }
    for (name, &id) in read.iter().flat_map(|read| &read.known) {
        names.entry(id).or_insert_with(|| name.clone());
    }
    names
}

fn name_of(key: &CharacterKey, names: &BTreeMap<u64, String>) -> String {
    match key {
        CharacterKey::Id(id) => names
            .get(id)
            .cloned()
            .unwrap_or_else(|| format!("Character {id}")),
        CharacterKey::Name(name) => name.clone(),
    }
}

/// Rebuilds the model when the read, pick, shown bands, number style or day changes.
fn refresh_model(page: &mut NetWorthPage, cx: &mut Shared, now: i64, sep: Separators) {
    let Some(read) = page.read.as_ref() else {
        page.model = None;
        page.model_key = None;
        page.hidden = Vec::new();
        return;
    };
    let key = ModelKey {
        read: page.read_seq,
        chars: page.chars.clone(),
        shown: page.shown.clone(),
        sep,
        day: day_of(now),
    };
    if page.model_key.as_ref() == Some(&key) {
        return;
    }
    let names = display_names(cx, Some(read));
    // The points keep the words of what they were read for until the next ones are in.
    let (range, price) = page.read_for.unwrap_or((page.range, page.price));
    let price = rule_name(price);
    let from = range_start(range, now);
    let range_days = range.days();
    let name_fn = |key: &CharacterKey| name_of(key, &names);
    let (built, hidden) = {
        let input = Input {
            points: &read.points,
            repriced: read.repriced.as_ref(),
            accounts: &read.accounts,
            pick: &page.chars,
            shown: &page.shown,
            from,
            range_days,
            now,
            price,
            name: &name_fn,
        };
        (
            model::build(&input),
            model::hidden_rows(&read.hidden, &input),
        )
    };
    page.hidden = hidden;
    page.model_key = Some(key);
    // The count rises by one per model build, far from the top of u64.
    page.builds = page.builds.saturating_add(1);
    match built {
        Ok(Some(model)) => {
            page.model = Some(model);
        }
        Ok(None) => {
            page.model = None;
        }
        Err(_) => {
            page.model = None;
            cx.notices.push(Notice::error(
                "Could not add up net worth: the sum is too large",
            ));
        }
    }
}

/// The page's age words and whether they are stale.
fn age_text(cx: &Shared, page: &NetWorthPage, now: i64) -> (String, bool) {
    let Some(last) = page.read.as_ref().and_then(|read| read.points.last()) else {
        return ("Not updated yet".to_owned(), false);
    };
    let mut oldest: Option<i64> = None;
    for character in cx.session.characters() {
        if !page.chars.holds(character.id) {
            continue;
        }
        let key = CharacterKey::Id(character.id);
        if let Some(member) = last.members.get(&key) {
            oldest = Some(oldest.map_or(member.record_at, |held| held.min(member.record_at)));
        }
    }
    let Some(at) = oldest else {
        return ("Not updated yet".to_owned(), false);
    };
    // A floor at 0 is meant: a record stamped after now (clock skew) reads as just now.
    let age = now.saturating_sub(at).max(0);
    let stale = age > ONE_DAY;
    let ago = if age < 60 {
        "just now".to_owned()
    } else if age < 3_600 {
        format!("{} min ago", age / 60)
    } else if age < ONE_DAY {
        format!("{} h ago", age / 3_600)
    } else {
        let days = age / ONE_DAY;
        if days == 1 {
            "1 day ago".to_owned()
        } else {
            format!("{days} days ago")
        }
    };
    (format!("Updated {ago}"), stale)
}

/// Draws the main card: headline, chips and chart or its empty words.
fn draw_main_card(
    ui: &mut Ui,
    cx: &mut Shared,
    page: &mut NetWorthPage,
    ctx: &Context,
    now: i64,
    sep: Separators,
) {
    let style = cx.style;
    kit::sheet_body(ui, &style, vec2(space::L, space::M), |ui| {
        ui.spacing_mut().item_spacing.y = space::M;
        if let Some(model) = page.model.as_ref()
            && !model.bands.is_empty()
        {
            draw_headline(ui, &style, page, model, sep);
        }
        draw_chips(ui, cx, page, ctx, now, sep);
        match page.model.as_ref() {
            Some(model) if !model.bands.is_empty() => {
                if let Some(at) = plot::show(ui, cx, model, &mut page.menus.point) {
                    remove_point(cx, at, now);
                }
            }
            _ => {
                ui.label(
                    RichText::new("Nothing in this range.")
                        .font(text::BODY.font())
                        .color(style.mute),
                );
            }
        }
    });
}

/// Takes a point off the chart. The save moves the store's revision, so the page reads again.
fn remove_point(cx: &mut Shared, at: i64, now: i64) {
    if let Err(error) = cx.store.hide_point(at, now) {
        cx.notices.push(Notice::error(format!(
            "Could not remove the point: {error}"
        )));
    }
}

/// Puts a removed point back on the chart, read again in the same way.
fn bring_back_point(cx: &mut Shared, at: i64) {
    if let Err(error) = cx.store.show_point(at) {
        cx.notices.push(Notice::error(format!(
            "Could not bring back the point: {error}"
        )));
    }
}

/// Whether the removed points chip fits in the space left on the chips row beside the import
/// button. The sides and gaps inside the chip are counted a little too wide.
fn hidden_chip_fits(ui: &Ui, style: &Style, count: usize, importing: bool) -> bool {
    let chip = text_width(ui, hidden::CHIP_LABEL, text::LABEL.font(), style)
        + text_width(ui, &count.to_string(), text::LABEL.font(), style)
        + 2.0 * space::M
        + 2.0 * space::S;
    let import = text_width(ui, import_label(importing), text::BODY.font(), style) + 2.0 * space::M;
    chip + space::S + import <= ui.available_width()
}

/// The width of `text` in `font`.
fn text_width(ui: &Ui, text: &str, font: egui::FontId, style: &Style) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), font, style.text)
        .size()
        .x
}

/// Row 1: the total, its flags and the change pairs.
fn draw_headline(ui: &mut Ui, style: &Style, page: &NetWorthPage, model: &Model, sep: Separators) {
    let body = text::BODY.font();
    let big = text::BIG.font();
    let total_text = fmt::short(model.total, sep);
    let exact = format!("{} ISK", with_minus(fmt::isk(model.total, sep)));
    let mut flags: Vec<(String, String, bool)> = Vec::new();
    if !model.incomplete.is_empty() {
        flags.push(("Incomplete".to_owned(), model.incomplete.join("\n"), true));
    }
    if !model.unpriced.is_empty() {
        let hover = unpriced_hover(page, &model.unpriced);
        flags.push((format!("{} unpriced", model.unpriced.len()), hover, false));
    }
    let mut left_width = text_width(ui, &total_text, big, style)
        + space::S
        + text_width(ui, "ISK", body.clone(), style);
    for (word, _hover, _warn) in &flags {
        left_width += space::M + text_width(ui, word, body.clone(), style);
    }
    let pairs = headline_pairs(model, sep);
    let mut pairs_width = 0.0;
    for (index, pair) in pairs.iter().enumerate() {
        if index > 0 {
            pairs_width += PAIR_GAP;
        }
        pairs_width += text_width(ui, &pair.label, body.clone(), style)
            + space::S
            + text_width(ui, &pair.value, body.clone(), style);
    }
    let fits = left_width + space::M + pairs_width <= ui.available_width();
    if fits {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            draw_headline_left(ui, style, &total_text, &exact, &flags);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let mut first = true;
                for pair in pairs.iter().rev() {
                    if !first {
                        ui.add_space(PAIR_GAP);
                    }
                    first = false;
                    draw_pair_rtl(ui, style, pair);
                }
            });
        });
    } else {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            draw_headline_left(ui, style, &total_text, &exact, &flags);
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = PAIR_GAP;
            ui.spacing_mut().item_spacing.y = space::XS;
            for pair in &pairs {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.label(
                        RichText::new(&pair.label)
                            .font(body.clone())
                            .color(style.mute),
                    );
                    ui.add_space(space::S);
                    let value = ui.label(
                        RichText::new(&pair.value)
                            .font(body.clone())
                            .color(tone_color(style, pair.tone)),
                    );
                    if let Some(reason) = &pair.hover {
                        value.on_hover_text(reason);
                    }
                });
            }
        });
    }
}

fn draw_headline_left(
    ui: &mut Ui,
    style: &Style,
    total: &str,
    exact: &str,
    flags: &[(String, String, bool)],
) {
    ui.label(
        RichText::new(total)
            .font(text::BIG.font())
            .color(style.text),
    )
    .on_hover_text(exact);
    ui.add_space(space::S);
    ui.label(
        RichText::new("ISK")
            .font(text::BODY.font())
            .color(style.mute),
    );
    for (word, hover, warn) in flags {
        ui.add_space(space::M);
        let color = if *warn { style.stale } else { style.mute };
        let response = ui.label(RichText::new(word).font(text::BODY.font()).color(color));
        if !hover.is_empty() {
            response.on_hover_text(hover);
        }
    }
}

fn draw_pair_rtl(ui: &mut Ui, style: &Style, pair: &PairRow) {
    let body = text::BODY.font();
    let value = ui.label(
        RichText::new(&pair.value)
            .font(body.clone())
            .color(tone_color(style, pair.tone)),
    );
    if let Some(reason) = &pair.hover {
        value.on_hover_text(reason);
    }
    ui.add_space(space::S);
    ui.label(RichText::new(&pair.label).font(body).color(style.mute));
}

fn tone_color(style: &Style, tone: ValueTone) -> Color32 {
    match tone {
        ValueTone::Plain => style.text,
        ValueTone::Good => style.pos,
        ValueTone::Bad => style.neg,
        ValueTone::Stale => style.stale,
    }
}

fn tone_of(amount: Money) -> ValueTone {
    if amount > Money::ZERO {
        ValueTone::Good
    } else if amount < Money::ZERO {
        ValueTone::Bad
    } else {
        ValueTone::Plain
    }
}

fn headline_pairs(model: &Model, sep: Separators) -> Vec<PairRow> {
    let mut pairs = Vec::new();
    if let Some(since) = &model.since {
        match &since.change {
            ChangeResult::Change {
                amount,
                percent,
                price_moves,
                everything_else,
                left_out,
            } => {
                pairs.push(PairRow {
                    label: since.label.clone(),
                    value: change_text(*amount, *percent, sep),
                    tone: tone_of(*amount),
                    hover: left_out_text(left_out),
                });
                if let Some(price_moves) = price_moves {
                    pairs.push(PairRow {
                        label: "Price moves".to_owned(),
                        value: signed_short(*price_moves, sep),
                        tone: tone_of(*price_moves),
                        hover: None,
                    });
                }
                if let Some(other) = everything_else {
                    pairs.push(PairRow {
                        label: "Other".to_owned(),
                        value: signed_short(*other, sep),
                        tone: tone_of(*other),
                        hover: None,
                    });
                }
            }
            ChangeResult::Missing(reason) => {
                pairs.push(PairRow {
                    label: since.label.clone(),
                    value: fmt::MISSING.to_owned(),
                    tone: ValueTone::Plain,
                    hover: Some(reason.clone()),
                });
            }
        }
    }
    if let Some(over) = &model.over_range {
        match &over.change {
            ChangeResult::Change {
                amount,
                percent,
                left_out,
                ..
            } => {
                pairs.push(PairRow {
                    label: over.label.clone(),
                    value: change_text(*amount, *percent, sep),
                    tone: tone_of(*amount),
                    hover: left_out_text(left_out),
                });
            }
            ChangeResult::Missing(reason) => {
                pairs.push(PairRow {
                    label: over.label.clone(),
                    value: fmt::MISSING.to_owned(),
                    tone: ValueTone::Plain,
                    hover: Some(reason.clone()),
                });
            }
        }
    }
    pairs
}

/// The hover of a change that leaves something out.
fn left_out_text(left_out: &[String]) -> Option<String> {
    (!left_out.is_empty()).then(|| format!("Not compared:\n{}", left_out.join("\n")))
}

fn unpriced_hover(page: &NetWorthPage, unpriced: &BTreeMap<TypeId, u64>) -> String {
    let mut lines = Vec::with_capacity(unpriced.len());
    for (type_id, units) in unpriced {
        let name = page
            .read
            .as_ref()
            .and_then(|read| read.names.get(type_id))
            .cloned()
            .unwrap_or_else(|| format!("Type {type_id}"));
        lines.push(format!("{name} × {units}"));
    }
    lines.join("\n")
}

/// Row 2: the chips and the import button.
#[expect(
    clippy::too_many_lines,
    reason = "one chips row with its controls and the saves they trigger"
)]
fn draw_chips(
    ui: &mut Ui,
    cx: &mut Shared,
    page: &mut NetWorthPage,
    ctx: &Context,
    now: i64,
    sep: Separators,
) {
    let style = cx.style;
    let show_listed = listed_show_bands(page);
    let show_entries: Vec<(u64, Band)> = show_listed.clone();
    let show_entries_ui: Vec<Entry<'_>> = show_entries
        .iter()
        .map(|(id, band)| Entry {
            id: *id,
            name: band.label(),
            value: None,
        })
        .collect();
    let show_pick = show_pick_of(&page.shown);
    let chars_entries = character_entries(cx, page.read.as_ref(), &page.shown, sep);
    let chars_ui: Vec<Entry<'_>> = chars_entries
        .iter()
        .map(|(id, name, value)| Entry {
            id: *id,
            name: name.as_str(),
            value: value.as_deref(),
        })
        .collect();
    let all_value = all_characters_total(page.read.as_ref(), &page.shown, sep);
    let range = page.range;
    let price = page.price;
    let chars = page.chars.clone();
    let range_options: Vec<(Range, &str)> = Range::ALL
        .into_iter()
        .map(|held| (held, held.label()))
        .collect();
    let price_options: Vec<(PriceRule, &str)> = crate::build::inputs::PRICE_RULES
        .into_iter()
        .map(|rule| (rule, rule_name(rule)))
        .collect();
    let mut open_range = page.menus.range;
    let mut open_price = page.menus.price;
    let mut range_rect = page.menus.range_rect;
    let mut price_rect = page.menus.price_rect;
    let mut new_range = None;
    let mut new_price = None;
    let mut new_show = None;
    let mut new_chars = None;
    let mut import_clicked = false;
    let importing = page.import_rx.is_some();
    let hidden_rows = page.hidden.as_slice();
    let mut open_hidden = page.menus.hidden && !hidden_rows.is_empty();
    let mut hidden_rect = page.menus.hidden_rect;
    let mut bring_back = None;
    // In a narrow window the removed points chip goes on a row of its own.
    let mut hidden_left = !hidden_rows.is_empty();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S;
        if let Some(picked) = one_of(
            ui,
            &style,
            "net worth",
            "Range",
            range.label(),
            &range_options,
            &mut open_range,
            &mut range_rect,
            false,
            None,
        ) {
            new_range = Some(picked);
        }
        if let Some(picked) = one_of(
            ui,
            &style,
            "net worth",
            "Prices",
            rule_name(price),
            &price_options,
            &mut open_price,
            &mut price_rect,
            false,
            None,
        ) {
            new_price = Some(picked);
        }
        let words = Words {
            chip: "Show",
            all_row: "All parts",
            all_word: "All parts",
        };
        if let Some(picked) = character_filter::tick_filter(
            ui,
            &style,
            words,
            "net-worth-show",
            &show_pick,
            &show_entries_ui,
            None,
        ) {
            new_show = Some(picked);
        }
        if let Some(picked) = character_filter::character_filter(
            ui,
            &style,
            "net-worth-characters",
            &chars,
            &chars_ui,
            all_value.as_deref(),
        ) {
            new_chars = Some(picked);
        }
        if hidden_left && hidden_chip_fits(ui, &style, hidden_rows.len(), importing) {
            hidden_left = false;
            bring_back = hidden::list(
                ui,
                &style,
                sep,
                hidden_rows,
                &mut open_hidden,
                &mut hidden_rect,
            );
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            import_clicked = import_button(ui, &style, importing);
        });
    });
    if hidden_left {
        bring_back = hidden::list(
            ui,
            &style,
            sep,
            hidden_rows,
            &mut open_hidden,
            &mut hidden_rect,
        );
    }
    page.menus.range = open_range;
    page.menus.price = open_price;
    page.menus.range_rect = range_rect;
    page.menus.price_rect = price_rect;
    page.menus.hidden = open_hidden;
    page.menus.hidden_rect = hidden_rect;
    if let Some(at) = bring_back {
        bring_back_point(cx, at);
    }
    if let Some(range) = new_range {
        save_range(page, cx, range);
    }
    if let Some(price) = new_price {
        save_price(page, cx, price);
    }
    if let Some(picked) = new_show {
        let listed_ids: BTreeSet<u64> = show_listed.iter().map(|(id, _)| *id).collect();
        let mut shown = BTreeSet::new();
        for (index, band) in Band::ALL.into_iter().enumerate() {
            let id = u64::try_from(index).unwrap_or(u64::MAX);
            if listed_ids.contains(&id) {
                if picked.holds(id) {
                    shown.insert(band);
                }
            } else if page.shown.contains(&band) {
                shown.insert(band);
            }
        }
        if shown != page.shown {
            save_shown(page, cx, shown);
        }
    }
    if let Some(picked) = new_chars {
        save_chars(page, cx, picked);
    }
    if import_clicked {
        start_import(page, cx, ctx, now);
    }
}

fn show_pick_of(shown: &BTreeSet<Band>) -> Pick {
    if Band::ALL.iter().all(|band| shown.contains(band)) {
        return Pick::All;
    }
    let mut ids = BTreeSet::new();
    for (index, band) in Band::ALL.into_iter().enumerate() {
        if !shown.contains(&band) {
            continue;
        }
        if let Ok(id) = u64::try_from(index) {
            ids.insert(id);
        }
    }
    Pick::Only(ids)
}

fn listed_show_bands(page: &NetWorthPage) -> Vec<(u64, Band)> {
    let listed = |band: Band| -> bool {
        let Band::Part(Part::Contracts | Part::ContractCollateral | Part::Implants) = band else {
            return true;
        };
        let has_points = page
            .read
            .as_ref()
            .is_some_and(|read| points_have(read, band));
        has_points || !page.shown.contains(&band)
    };
    let mut out = Vec::new();
    for (index, band) in Band::ALL.into_iter().enumerate() {
        if !listed(band) {
            continue;
        }
        if let Ok(id) = u64::try_from(index) {
            out.push((id, band));
        }
    }
    out
}

fn points_have(read: &Read, band: Band) -> bool {
    let Band::Part(part) = band else {
        return read.points.iter().any(|point| point.plex_units > 0);
    };
    read.points.iter().any(|point| {
        point
            .value
            .by_part
            .get(&part)
            .is_some_and(|amount| *amount != Money::ZERO)
            || point
                .value
                .unknown
                .get(&part)
                .is_some_and(|keys| !keys.is_empty())
            || point.members.values().any(|member| {
                member
                    .unpriced
                    .get(&part)
                    .is_some_and(|units| !units.is_empty())
            })
    })
}

/// The character filter's entries in their order and with their totals.
fn character_entries(
    cx: &Shared,
    read: Option<&Read>,
    shown: &BTreeSet<Band>,
    sep: Separators,
) -> Vec<(u64, String, Option<String>)> {
    let mut out: Vec<(u64, String, Option<String>)> = Vec::new();
    let mut login_ids = BTreeSet::new();
    for character in cx.session.characters() {
        login_ids.insert(character.id);
        let key = CharacterKey::Id(character.id);
        out.push((
            character.id,
            character.name.clone(),
            character_total(read, &key, shown, sep),
        ));
    }
    let names = display_names(cx, read);
    let Some(read) = read else {
        return out;
    };
    let mut extra: Vec<(u64, String)> = Vec::new();
    for key in &read.characters {
        if let CharacterKey::Id(id) = key
            && login_ids.contains(id)
        {
            continue;
        }
        extra.push((model::filter_id(key), name_of(key, &names)));
    }
    extra.sort_by(|left, right| {
        left.1
            .to_lowercase()
            .cmp(&right.1.to_lowercase())
            .then_with(|| left.1.cmp(&right.1))
            .then_with(|| left.0.cmp(&right.0))
    });
    for (id, name) in extra {
        // The name is unique enough to find the key back among the read's characters.
        let value = read
            .characters
            .iter()
            .find(|key| model::filter_id(key) == id)
            .and_then(|key| character_total(Some(read), key, shown, sep));
        out.push((id, name, value));
    }
    out
}

/// The shown parts of one character on the last day, or none when nothing of it is known.
fn character_total(
    read: Option<&Read>,
    key: &CharacterKey,
    shown: &BTreeSet<Band>,
    sep: Separators,
) -> Option<String> {
    let member = read?.points.last()?.members.get(key)?;
    let total = member_total(member, shown)?;
    let unknown = shown
        .iter()
        .any(|band| matches!(band, Band::Part(part) if member.unknown.contains(part)));
    if unknown && total == Money::ZERO {
        return None;
    }
    Some(fmt::short(total, sep))
}

/// The sum of one character's shown parts; none when it does not fit.
fn member_total(member: &MemberValue, shown: &BTreeSet<Band>) -> Option<Money> {
    let mut total = Money::ZERO;
    for band in shown {
        if let Band::Part(part) = band {
            let amount = member.parts.get(part).copied().unwrap_or(Money::ZERO);
            total = total.checked_add(amount)?;
        }
    }
    Some(total)
}

/// The shown parts of every character on the last day, ticked or not.
fn all_characters_total(
    read: Option<&Read>,
    shown: &BTreeSet<Band>,
    sep: Separators,
) -> Option<String> {
    let last = read?.points.last()?;
    let mut total = Money::ZERO;
    for member in last.members.values() {
        total = total.checked_add(member_total(member, shown)?)?;
    }
    Some(fmt::short(total, sep))
}

fn absorb_own_save(page: &mut NetWorthPage, cx: &Shared) {
    let revision = cx.store.revision();
    page.settings_revision = Some(revision);
    if let Some(key) = page.read_key.as_mut() {
        key.store = revision;
    }
}

fn save_range(page: &mut NetWorthPage, cx: &mut Shared, range: Range) {
    match cx.store.set_setting(RANGE_SETTING, range.code()) {
        Ok(()) => {
            page.range = range;
            absorb_own_save(page, cx);
        }
        Err(error) => save_error(cx, &error),
    }
}

fn save_price(page: &mut NetWorthPage, cx: &mut Shared, price: PriceRule) {
    match cx.store.set_value_price(price) {
        Ok(()) => {
            page.price = price;
            absorb_own_save(page, cx);
        }
        Err(error) => save_error(cx, &error),
    }
}

fn save_shown(page: &mut NetWorthPage, cx: &mut Shared, shown: BTreeSet<Band>) {
    let parts: BTreeSet<Part> = shown
        .iter()
        .filter_map(|band| match band {
            Band::Part(part) => Some(*part),
            Band::Plex => None,
        })
        .collect();
    let settings = NetWorthSettings {
        basis: page.basis,
        shown: parts,
    };
    if let Err(error) = cx.store.save_net_worth_settings(&settings) {
        save_error(cx, &error);
        return;
    }
    let plex = if shown.contains(&Band::Plex) {
        "1"
    } else {
        "0"
    };
    if let Err(error) = cx.store.set_setting(PLEX_SETTING, plex) {
        save_error(cx, &error);
        return;
    }
    page.shown = shown;
    absorb_own_save(page, cx);
}

fn save_chars(page: &mut NetWorthPage, cx: &mut Shared, pick: Pick) {
    match cx.store.set_setting(CHARACTERS_SETTING, &pick.to_text()) {
        Ok(()) => {
            page.chars = pick;
            absorb_own_save(page, cx);
        }
        Err(error) => save_error(cx, &error),
    }
}

fn save_error(cx: &mut Shared, error: &StoreError) {
    cx.notices.push(Notice::error(format!(
        "Could not save the net worth settings: {error}"
    )));
}

/// A signed short amount with the typographic minus.
fn signed_short(amount: Money, sep: Separators) -> String {
    let text = with_minus(fmt::short(amount, sep));
    if amount > Money::ZERO && text != "0" {
        format!("+{text}")
    } else {
        text
    }
}

fn with_minus(text: String) -> String {
    match text.strip_prefix('-') {
        Some(rest) => format!("−{rest}"),
        None => text,
    }
}

/// A signed change with its percentage in brackets, when the earlier total gave one.
fn change_text(amount: Money, percent: Option<i64>, sep: Separators) -> String {
    match percent {
        Some(percent) => format!("{} ({})", signed_short(amount, sep), percent_text(percent)),
        None => signed_short(amount, sep),
    }
}

/// `hundredths` of a percent with one decimal, halves rounded away from zero, and always a sign
/// unless it shows as zero: 1,700 is `+17.0%`.
fn percent_text(hundredths: i64) -> String {
    let magnitude = hundredths.unsigned_abs();
    // At most a tenth of u64's range plus one, so it always fits.
    let tenths = magnitude / 10 + u64::from(magnitude % 10 >= 5);
    let sign = match hundredths.signum() {
        _ if tenths == 0 => "",
        -1 => "−",
        _ => "+",
    };
    format!("{sign}{}.{}%", tenths / 10, tenths % 10)
}

fn share_text(tenths: i64) -> String {
    let value = i128::from(tenths);
    let sign = if value < 0 { "−" } else { "" };
    let magnitude = value.unsigned_abs();
    format!("{sign}{}.{}%", magnitude / 10, magnitude % 10)
}

/// The height a table card needs to show all its rows, a card gap of room under them included.
fn full_height(rows: usize, density: mop_store::Density) -> f32 {
    let rows = f32::from(u16::try_from(rows.max(1)).unwrap_or(u16::MAX)) * row_height(density);
    // One point each for the lines under the two headers.
    height::CARD_HEADER + 1.0 + HEADER_HEIGHT + 1.0 + rows + space::M
}

/// Draws the two table cards. They fill the height left, and grow past it in a low window, where
/// the page scrolls, so no table hides a row.
fn draw_tables(
    ui: &mut Ui,
    cx: &mut Shared,
    page: &NetWorthPage,
    model: &Model,
    sep: Separators,
    left: f32,
) {
    let style = cx.style;
    let width = ui.available_width();
    // The Characters table has a Total row more than its characters.
    let chars_full = full_height(model.characters.len().saturating_add(1), cx.density);
    let parts_full = full_height(model.parts.len(), cx.density);
    if width >= STACK_BELOW {
        let height = left.max(chars_full).max(parts_full);
        let parts_width = PARTS_WIDTH;
        let chars_width = (width - space::M - parts_width).max(0.0);
        let (row_rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        let chars_rect = Rect::from_min_size(row_rect.min, vec2(chars_width, height));
        let parts_rect = Rect::from_min_size(
            pos2(row_rect.min.x + chars_width + space::M, row_rect.min.y),
            vec2(parts_width, height),
        );
        draw_table_card(ui, &style, chars_rect, "Characters", |ui, body_h| {
            show_character_table(ui, cx, page, model, sep, body_h);
        });
        draw_table_card(ui, &style, parts_rect, "Parts", |ui, body_h| {
            show_parts_table(ui, cx, model, sep, body_h);
        });
    } else {
        let total = chars_full + space::M + parts_full;
        let (rects, _) = ui.allocate_exact_size(vec2(width, total), Sense::hover());
        let chars_rect = Rect::from_min_size(rects.min, vec2(width, chars_full));
        let parts_rect = Rect::from_min_size(
            pos2(rects.min.x, chars_rect.bottom() + space::M),
            vec2(width, parts_full),
        );
        draw_table_card(ui, &style, chars_rect, "Characters", |ui, body_h| {
            show_character_table(ui, cx, page, model, sep, body_h);
        });
        draw_table_card(ui, &style, parts_rect, "Parts", |ui, body_h| {
            show_parts_table(ui, cx, model, sep, body_h);
        });
    }
}

fn draw_table_card(
    ui: &mut Ui,
    style: &Style,
    rect: Rect,
    title: &str,
    body: impl FnOnce(&mut Ui, f32),
) {
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::top_down(Align::Min)),
    );
    table_card(
        &mut child,
        style,
        |ui| {
            ui.label(
                RichText::new(title)
                    .font(text::TITLE.font())
                    .color(style.text),
            );
        },
        |_| {},
        |ui| {
            let available = ui.available_height().max(0.0);
            ui.set_min_height(available);
            body(ui, available);
        },
    );
}

fn column(id: &'static str, label: &str, kind: ColumnKind, width: f32) -> Column {
    Column {
        id,
        label: label.to_owned(),
        kind,
        width,
    }
}

fn character_columns(shown: &BTreeSet<Band>, panel: f32) -> Vec<Column> {
    let mut others = 0.0;
    let mut columns = Vec::new();
    let mut push = |id, label, width| {
        columns.push(column(id, label, ColumnKind::Money, width));
        others += width;
    };
    if shown.contains(&Band::Part(Part::Assets)) {
        push("assets", "Assets", CHAR_ASSETS);
    }
    if shown.contains(&Band::Part(Part::Wallet)) {
        push("wallet", "Wallet", CHAR_WALLET);
    }
    if shown.contains(&Band::Part(Part::SellOrders)) {
        push("sell-orders", "Sell orders", CHAR_SELL_ORDERS);
    }
    let has_other = Band::ALL.iter().any(|band| {
        !matches!(
            band,
            Band::Part(Part::Assets | Part::Wallet | Part::SellOrders)
        ) && shown.contains(band)
    });
    if has_other {
        push("other", "Other parts", CHAR_OTHER);
    }
    push("total", "Total", CHAR_TOTAL);
    let first = column(
        "character",
        "Character",
        ColumnKind::Text,
        (panel - others).max(0.0),
    );
    columns.insert(0, first);
    columns
}

#[expect(
    clippy::too_many_arguments,
    reason = "one table: its id, columns, rows, footer, density, cell drawing and height"
)]
fn draw_table(
    ui: &mut Ui,
    style: &Style,
    id: &'static str,
    columns: &[Column],
    rows: &[Row],
    footer: Option<&[FooterCell]>,
    density: mop_store::Density,
    draw: &mut dyn FnMut(&mut Ui, u64, &'static str) -> bool,
    body_height: f32,
) {
    let footer_height = if footer.is_some() {
        row_height(density)
    } else {
        0.0
    };
    let table_height = (body_height - footer_height).max(0.0);
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, table_height), Sense::hover());
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            Table::new(Id::new(id), columns)
                .no_arrows()
                .fill()
                .fit_rows(rows.len())
                .show_with(ui, style, density, rows, None, draw);
        },
    );
    if let Some(footer) = footer {
        // Right under the last row, or at the card's foot when the rows scroll. The header takes
        // one more point for the line under it.
        let rows_height =
            f32::from(u16::try_from(rows.len().max(1)).unwrap_or(u16::MAX)) * row_height(density);
        let below = (HEADER_HEIGHT + 1.0 + rows_height).min(table_height);
        let footer_rect = Rect::from_min_size(
            pos2(rect.min.x, rect.min.y + below),
            vec2(width, footer_height),
        );
        draw_footer_row(ui, style, columns, footer, footer_rect);
    }
}

fn draw_footer_row(
    ui: &mut Ui,
    style: &Style,
    columns: &[Column],
    cells: &[FooterCell],
    rect: Rect,
) {
    let panel = ui.painter();
    panel.rect_filled(rect, CornerRadius::ZERO, style.panel);
    let mut x = rect.left();
    for (column, cell) in columns.iter().zip(cells) {
        let cell_rect = Rect::from_min_size(pos2(x, rect.top()), vec2(column.width, rect.height()));
        x += column.width;
        let layout = if cell.right {
            Layout::right_to_left(Align::Center)
        } else {
            Layout::left_to_right(Align::Center)
        };
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(cell_rect.shrink2(vec2(space::S, 0.0)))
                .layout(layout),
        );
        if !cell.right {
            // The table draws the first cell of its rows this much further in.
            child.add_space(space::XS);
        }
        let font = text::Text {
            semibold: true,
            ..text::BODY
        }
        .font();
        let response = child.add(
            Label::new(RichText::new(&cell.text).font(font).color(cell.colour)).selectable(false),
        );
        if let Some(hover) = &cell.hover {
            response.on_hover_text(hover);
        }
    }
}

fn value_of(row: &CharacterRow, column: &'static str) -> Option<Value> {
    match column {
        "assets" => Some(row.assets),
        "wallet" => Some(row.wallet),
        "sell-orders" => Some(row.sell_orders),
        "other" => Some(row.other),
        "total" => Some(row.total),
        _ => None,
    }
}

fn draw_value_cell(
    ui: &mut Ui,
    style: &Style,
    value: Value,
    sep: Separators,
    short: bool,
    plex: bool,
) -> Response {
    let (text, colour) = if value.amount == Money::ZERO {
        (fmt::MISSING.to_owned(), style.mute)
    } else {
        let shown = if short {
            fmt::short(value.amount, sep)
        } else {
            fmt::isk(value.amount, sep)
        };
        (with_minus(shown), style.text)
    };
    let response = ui.add(
        Label::new(RichText::new(text).font(text::BODY.font()).color(colour)).selectable(false),
    );
    if value.incomplete {
        let hover = if plex { "No price" } else { "Not fetched yet" };
        response.on_hover_text(hover)
    } else {
        response
    }
}

fn value_sort_key(value: Value) -> SortKey {
    SortKey::Int(i128::from(value.amount.ten_thousandths()))
}

/// A cell of this page. Its copy value stays empty, since the shared table reads a changed copy
/// value under the same row key as fresh data, and here a tick changes the numbers too.
fn value_cell(value: Value, sep: Separators, short: bool) -> Cell {
    let text = if value.amount == Money::ZERO {
        fmt::MISSING.to_owned()
    } else {
        let shown = if short {
            fmt::short(value.amount, sep)
        } else {
            fmt::isk(value.amount, sep)
        };
        with_minus(shown)
    };
    Cell {
        text,
        lead: None,
        note: None,
        plain: String::new(),
        key: value_sort_key(value),
    }
}

/// A text cell with no copy value, for the reason [`value_cell`] gives.
fn text_cell(shown: &str) -> Cell {
    Cell {
        plain: String::new(),
        ..Cell::text(shown)
    }
}

fn ago_text(age: i64) -> String {
    let days = age / ONE_DAY;
    if days <= 1 {
        "1 day ago".to_owned()
    } else {
        format!("{days} days ago")
    }
}

fn show_character_table(
    ui: &mut Ui,
    cx: &mut Shared,
    page: &NetWorthPage,
    model: &Model,
    sep: Separators,
    body_height: f32,
) {
    let style = cx.style;
    let density = cx.density;
    let panel = ui.available_width();
    let columns = character_columns(&page.shown, panel);
    let rows: Vec<Row> = model
        .characters
        .iter()
        .enumerate()
        .filter_map(|(index, row)| {
            let key = u64::try_from(index).ok()?;
            let mut cells = Vec::with_capacity(columns.len());
            for column in &columns {
                if column.id == "character" {
                    cells.push(text_cell(&row.name));
                } else {
                    let value = value_of(row, column.id)?;
                    cells.push(value_cell(value, sep, true));
                }
            }
            Some(Row {
                key,
                depth: 0,
                cells,
            })
        })
        .collect();
    let footer = character_footer(model, &columns, &style, sep);
    let mut draw = |ui: &mut Ui, key: u64, column: &'static str| -> bool {
        let Ok(index) = usize::try_from(key) else {
            return false;
        };
        let Some(row) = model.characters.get(index) else {
            return false;
        };
        if column == "character" {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = space::S;
                let room = ui.available_width();
                let mark = if row.stale.is_some() {
                    space::S + text_width(ui, "Stale", text::SMALL.font(), &style)
                } else {
                    0.0
                };
                let name = RichText::new(&row.name)
                    .font(text::BODY.font())
                    .color(style.text);
                let wanted = text_width(ui, &row.name, text::BODY.font(), &style);
                let label = Label::new(name).selectable(false);
                if wanted + mark > room {
                    let size = vec2((room - mark).max(0.0), ui.available_height());
                    ui.add_sized(size, label.truncate())
                        .on_hover_text(&row.name);
                } else {
                    ui.add(label);
                }
                if let Some(age) = row.stale {
                    let stale = ui.add(
                        Label::new(
                            RichText::new("Stale")
                                .font(text::SMALL.font())
                                .color(style.stale),
                        )
                        .selectable(false),
                    );
                    stale.on_hover_text(format!("{STALE_HOVER} {}", ago_text(age)));
                }
            });
            return true;
        }
        let Some(value) = value_of(row, column) else {
            return false;
        };
        let plex = row.name == "PLEX vault";
        draw_value_cell(ui, &style, value, sep, true, plex);
        true
    };
    draw_table(
        ui,
        &style,
        "Net worth characters",
        &columns,
        &rows,
        footer.as_deref(),
        density,
        &mut draw,
        body_height,
    );
}

fn character_footer(
    model: &Model,
    columns: &[Column],
    style: &Style,
    sep: Separators,
) -> Option<Vec<FooterCell>> {
    let totals = model.character_totals;
    let mut cells = Vec::with_capacity(columns.len());
    for column in columns {
        if column.id == "character" {
            cells.push(FooterCell {
                text: "Total".to_owned(),
                hover: None,
                colour: style.text,
                right: false,
            });
            continue;
        }
        let value = match column.id {
            "assets" => totals.assets,
            "wallet" => totals.wallet,
            "sell-orders" => totals.sell_orders,
            "other" => totals.other,
            "total" => totals.total,
            _ => return None,
        };
        let text = if value.amount == Money::ZERO {
            fmt::MISSING.to_owned()
        } else {
            with_minus(fmt::short(value.amount, sep))
        };
        let hover = value.incomplete.then(|| "Not fetched yet".to_owned());
        cells.push(FooterCell {
            text,
            hover,
            colour: if value.amount == Money::ZERO {
                style.mute
            } else {
                style.text
            },
            right: true,
        });
    }
    Some(cells)
}

/// The rows of the Parts table, keyed by their position in the model.
fn part_table_rows(model: &Model, sep: Separators) -> Vec<Row> {
    (0_u64..)
        .zip(&model.parts)
        .map(|(key, row)| Row {
            key,
            depth: 0,
            cells: vec![
                text_cell(row.band.label()),
                value_cell(row.value, sep, false),
                Cell {
                    plain: String::new(),
                    ..Cell::int(i128::from(row.share), part_share(row))
                },
                text_cell(&row.prices),
            ],
        })
        .collect()
}

/// A part's share, or a dash when nothing of the part is known.
fn part_share(row: &PartRow) -> String {
    if row.value.amount == Money::ZERO {
        fmt::MISSING.to_owned()
    } else {
        share_text(row.share)
    }
}

fn show_parts_table(
    ui: &mut Ui,
    cx: &mut Shared,
    model: &Model,
    sep: Separators,
    body_height: f32,
) {
    let style = cx.style;
    let density = cx.density;
    let panel = ui.available_width();
    let part_width = (panel - PART_VALUE - PART_SHARE - PART_PRICES).max(0.0);
    let columns = vec![
        column("part", "Part", ColumnKind::Text, part_width),
        column("value", "Value", ColumnKind::Money, PART_VALUE),
        column("share", "Share", ColumnKind::Number, PART_SHARE),
        column("prices", "Prices", ColumnKind::Text, PART_PRICES),
    ];
    let rows = part_table_rows(model, sep);
    let mut draw = |ui: &mut Ui, key: u64, column: &'static str| -> bool {
        let Ok(index) = usize::try_from(key) else {
            return false;
        };
        let Some(row) = model.parts.get(index) else {
            return false;
        };
        match column {
            "part" => {
                let index = Band::ALL
                    .iter()
                    .position(|held| *held == row.band)
                    .unwrap_or(0);
                let colour = crate::theme::BAND_COLORS
                    .get(index)
                    .copied()
                    .unwrap_or(Color32::TRANSPARENT);
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = space::S;
                    let (rect, _) = ui.allocate_exact_size(vec2(SWATCH, SWATCH), Sense::hover());
                    ui.painter()
                        .rect_filled(rect, CornerRadius::same(style.icon_radius), colour);
                    ui.add(
                        Label::new(
                            RichText::new(row.band.label())
                                .font(text::BODY.font())
                                .color(style.text),
                        )
                        .selectable(false),
                    );
                });
            }
            "value" => {
                let plex = row.band == Band::Plex;
                draw_value_cell(ui, &style, row.value, sep, false, plex);
            }
            "share" => {
                ui.add(
                    Label::new(
                        RichText::new(part_share(row))
                            .font(text::BODY.font())
                            .color(style.text),
                    )
                    .selectable(false),
                );
            }
            "prices" => {
                ui.add(
                    Label::new(
                        RichText::new(&row.prices)
                            .font(text::BODY.font())
                            .color(style.mute),
                    )
                    .selectable(false),
                );
            }
            _ => return false,
        }
        true
    };
    draw_table(
        ui,
        &style,
        "Net worth parts",
        &columns,
        &rows,
        None,
        density,
        &mut draw,
        body_height,
    );
}

#[cfg(test)]
mod tests {
    use std::cell::Cell as Flag;
    use std::collections::BTreeSet;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::Duration;

    use egui::accesskit::Role;
    use egui::{Context, Key, vec2};
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use mop_core::money::Money;
    use mop_core::net_worth::{CharacterKey, Holdings, Record, Snapshot};
    use mop_esi::characters::{Character, Login};
    use mop_esi::error::EsiError;
    use mop_esi::http::{Http, HttpRequest, HttpResponse};
    use mop_esi::industry::IndustryData;
    use mop_esi::places::StructureNames;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse, Side, SummaryRow};
    use mop_sde::{Fetch, FetchError};
    use mop_store::price_history::PointPrices;

    use super::*;
    use crate::Shared;
    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
    use crate::selection::Selection;
    use crate::session::{NoEve, Saved, Session};
    use crate::theme::Style;
    use crate::worker::Worker;

    const NOW: i64 = 1_000_000_000;
    const MAIN: u64 = 90_000_001;
    const ALT: u64 = 90_000_002;
    const TYPE_A: u32 = 12_612;

    struct NoNetwork;

    impl Fetch for NoNetwork {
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

    struct NoPlex;

    impl Http for NoPlex {
        fn send(&self, _request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            Err(EsiError::Network("not in these tests".to_owned()))
        }
    }

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("an ISK amount")
    }

    fn row(price: &str) -> SummaryRow {
        let price = isk(price);
        SummaryRow {
            min: price,
            max: price,
            weighted_average: price,
            median: price,
            five_percent: price,
            volume: 1_000,
            orders: 7,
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

    fn holdings(wallet: &str, assets: &[(u32, u64)]) -> Snapshot {
        Snapshot::Seen(Holdings {
            wallet: Some(isk(wallet)),
            assets: Some(assets.iter().copied().collect()),
            sell_orders: Some(Money::ZERO),
            buy_escrow: Some(Money::ZERO),
            jobs_output: Some(BTreeMap::new()),
            contracts: Some(mop_core::net_worth::ContractHoldings::default()),
        })
    }

    fn add_points(store: &mut Store) {
        store
            .add_record(&Record {
                character: CharacterKey::Id(MAIN),
                at: NOW,
                snapshot: holdings("1,000,000.00", &[(TYPE_A, 160)]),
            })
            .expect("Main's record is written");
        store
            .add_record(&Record {
                character: CharacterKey::Id(ALT),
                at: NOW,
                snapshot: holdings("500,000.00", &[]),
            })
            .expect("Alt's record is written");
        store
            .save_point_prices(&PointPrices {
                at: NOW,
                published_at: None,
                rows: BTreeMap::from([
                    ((TYPE_A, Side::Sell), row("61,200.00")),
                    ((TYPE_A, Side::Buy), row("55,010.00")),
                ]),
            })
            .expect("the price copy is saved");
    }

    fn shared(dir: &tempfile::TempDir) -> Shared {
        let data_dir = dir.path().to_path_buf();
        let store = Store::open(&data_dir.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        let mut session = Session::new(Box::new(NoEve));
        session.set_saved(Saved {
            characters: vec![character(MAIN, "Main"), character(ALT, "Alt")],
            data: Vec::new(),
            structures: StructureNames::new(),
        });
        Shared {
            sde: None,
            store,
            worker: Worker::spawn(Context::default(), Box::new(NoNetwork)),
            market: Arc::new(Prices::new(Box::new(NoHttp))),
            plex_http: Arc::new(NoPlex),
            copy_notices: Arc::new(Mutex::new(Vec::new())),
            style: Style::eve_dense(),
            density: mop_store::Density::Normal,
            rail_icons_only: false,
            refresh_while_open: false,
            config_dir: data_dir.clone(),
            data_dir,
            notices: Vec::new(),
            clock: Box::new(|| NOW),
            session,
            selection: Selection::default(),
            industry: IndustryData::default(),
            claims: ClaimsState::default(),
        }
    }

    struct Bench {
        shared: Shared,
        page: NetWorthPage,
    }

    fn page_harness(shared: Shared) -> Harness<'static, Bench> {
        let style = shared.style;
        let ready = Rc::new(Flag::new(false));
        let mut harness = Harness::builder()
            .with_size(vec2(1280.0, 900.0))
            .build_ui_state(
                move |ui, state: &mut Bench| {
                    style.apply(ui.ctx());
                    if !ready.replace(true) {
                        return;
                    }
                    show(ui, &mut state.shared, &mut state.page);
                },
                Bench {
                    shared,
                    page: NetWorthPage::default(),
                },
            );
        harness.run_steps(2);
        harness
    }

    fn settled(harness: &Harness<'_, Bench>) -> bool {
        let page = &harness.state().page;
        page.read.is_some()
            && page.read_rx.is_none()
            && page.model.is_some()
            && page.model_key.is_some()
            && page.import_rx.is_none()
    }

    fn settle(harness: &mut Harness<'_, Bench>) {
        for _ in 0..600 {
            harness.step();
            if settled(harness) {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("the net worth read did not arrive");
    }

    fn until<F>(harness: &mut Harness<'_, Bench>, what: &str, done: F)
    where
        F: Fn(&Harness<'_, Bench>) -> bool,
    {
        for _ in 0..600 {
            harness.step();
            if done(harness) {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("{what} did not happen");
    }

    fn total(harness: &Harness<'_, Bench>) -> Money {
        harness
            .state()
            .page
            .model
            .as_ref()
            .map_or(Money::ZERO, |model| model.total)
    }

    #[test]
    fn ten_still_frames_start_no_read_and_build_the_model_once() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let mut shared = shared(&dir);
        add_points(&mut shared.store);
        let mut harness = page_harness(shared);
        settle(&mut harness);
        let reads = harness.state().page.reads;
        let builds = harness.state().page.builds;
        let read_seq = harness.state().page.read_seq;
        let revision = harness.state().shared.store.revision();

        harness.run_steps(10);

        let page = &harness.state().page;
        assert_eq!(page.reads, reads, "no read starts");
        assert_eq!(page.builds, builds, "the model is not built again");
        assert_eq!(page.read_seq, read_seq);
        assert!(page.read_rx.is_none());
        assert!(page.import_rx.is_none());
        assert_eq!(
            harness.state().shared.store.revision(),
            revision,
            "still frames write nothing to the store"
        );
    }

    #[test]
    fn a_tick_on_show_or_characters_changes_the_numbers_without_a_new_read() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let mut shared = shared(&dir);
        add_points(&mut shared.store);
        let mut harness = page_harness(shared);
        settle(&mut harness);
        let reads = harness.state().page.reads;
        let builds = harness.state().page.builds;
        assert_eq!(total(&harness), isk("11,292,000.00"));

        harness.get_by_label("Characters All").click();
        harness.run_steps(2);
        harness.get_by_role_and_label(Role::CheckBox, "Alt").click();
        harness.run_steps(3);
        harness.key_press(Key::Escape);
        harness.run_steps(3);
        assert_eq!(harness.state().page.reads, reads, "no read for a tick");
        assert_eq!(harness.state().page.builds, builds + 1);
        assert_eq!(total(&harness), isk("10,792,000.00"));

        harness.get_by_label("Show All parts").click();
        harness.run_steps(2);
        harness
            .get_by_role_and_label(Role::CheckBox, "Wallet")
            .click();
        harness.run_steps(3);
        harness.key_press(Key::Escape);
        harness.run_steps(3);
        assert_eq!(harness.state().page.reads, reads, "no read for a tick");
        assert_eq!(harness.state().page.builds, builds + 2);
        assert_eq!(total(&harness), isk("9,792,000.00"));
    }

    #[test]
    fn a_price_picked_elsewhere_is_picked_up() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let mut shared = shared(&dir);
        add_points(&mut shared.store);
        let mut harness = page_harness(shared);
        settle(&mut harness);
        let reads = harness.state().page.reads;
        assert_eq!(total(&harness), isk("11,292,000.00"));

        harness
            .state_mut()
            .shared
            .store
            .set_value_price(PriceRule::BuyFivePercent)
            .expect("the price changes elsewhere");

        until(&mut harness, "the repriced read", |h| {
            h.state().page.reads > reads
                && h.state().page.read_rx.is_none()
                && total(h) == isk("10,301,600.00")
        });
        assert_eq!(harness.state().page.price, PriceRule::BuyFivePercent);
    }
}

#[cfg(test)]
mod table_tests {
    use std::collections::BTreeSet;

    use mop_core::money::Money;
    use mop_core::net_worth::Part;

    use super::{
        character_columns, percent_text, share_text, signed_short, value_cell, value_sort_key,
    };
    use crate::kit::fmt::{self, Separators};
    use crate::net_worth::model::{Band, Value};
    use crate::table::model::SortKey;

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("an ISK amount")
    }

    fn all() -> BTreeSet<Band> {
        Band::ALL.into_iter().collect()
    }

    #[test]
    fn percent_text_keeps_one_decimal_and_its_sign() {
        assert_eq!(percent_text(-906), "−9.1%");
        assert_eq!(percent_text(-170), "−1.7%");
        assert_eq!(percent_text(3_320), "+33.2%");
        assert_eq!(percent_text(5), "+0.1%");
        assert_eq!(percent_text(-4), "0.0%");
        assert_eq!(percent_text(0), "0.0%");
        assert_eq!(percent_text(i64::MIN), "−92233720368547758.1%");
    }

    #[test]
    fn share_text_keeps_one_decimal_and_the_minus_sign() {
        assert_eq!(share_text(602), "60.2%");
        assert_eq!(share_text(0), "0.0%");
        assert_eq!(share_text(1_000), "100.0%");
        assert_eq!(share_text(-35), "−3.5%");
    }

    #[test]
    fn signed_short_marks_gains_and_the_minus() {
        let sep = Separators::CommaDot;
        assert_eq!(signed_short(isk("151,400,000.00"), sep), "+151.4M");
        assert_eq!(signed_short(isk("-151,400,000.00"), sep), "−151.4M");
        assert_eq!(signed_short(Money::ZERO, sep), "0");
        assert_eq!(signed_short(isk("804,000.00"), sep), "+804,000");
        assert_eq!(signed_short(isk("2,230,000,000.00"), sep), "+2.23B");
    }

    #[test]
    fn a_zero_value_cell_is_a_dash_and_sorts_as_zero() {
        let value = Value {
            amount: Money::ZERO,
            incomplete: true,
        };
        let cell = value_cell(value, Separators::CommaDot, true);
        assert_eq!(cell.text, fmt::MISSING);
        assert!(cell.plain.is_empty());
        assert_eq!(value_sort_key(value), SortKey::Int(0));
        assert_eq!(cell.note, None);
    }

    #[test]
    fn a_nonzero_value_cell_shows_the_full_or_short_amount() {
        let value = Value {
            amount: isk("1,234,567.89"),
            incomplete: false,
        };
        let full = value_cell(value, Separators::CommaDot, false);
        let short = value_cell(value, Separators::CommaDot, true);
        assert_eq!(full.text, "1,234,567.89");
        assert_eq!(short.text, "1.2M");
        assert!(
            full.plain.is_empty(),
            "a changed copy value would flash the cell"
        );
        assert_eq!(full.key, short.key);
    }

    #[test]
    fn the_character_columns_keep_their_fixed_widths() {
        let columns = character_columns(&all(), 1_076.0);
        let ids: Vec<&'static str> = columns.iter().map(|column| column.id).collect();
        assert_eq!(
            ids,
            vec![
                "character",
                "assets",
                "wallet",
                "sell-orders",
                "other",
                "total"
            ]
        );
        assert_eq!(columns[1].width, 76.0);
        assert_eq!(columns[2].width, 76.0);
        assert_eq!(columns[3].width, 88.0);
        assert_eq!(columns[4].width, 96.0);
        assert_eq!(columns[5].width, 80.0);
        assert_eq!(columns[0].width, 1_076.0 - 416.0);
    }

    #[test]
    fn a_hidden_part_drops_its_character_column() {
        let shown: BTreeSet<Band> = all()
            .into_iter()
            .filter(|band| *band != Band::Part(Part::Assets))
            .collect();
        let columns = character_columns(&shown, 1_000.0);
        let ids: Vec<&'static str> = columns.iter().map(|column| column.id).collect();
        assert!(!ids.contains(&"assets"));
        assert!(ids.contains(&"wallet"));
        assert!(ids.contains(&"other"));
        assert!(ids.contains(&"total"));
    }

    #[test]
    fn other_parts_go_when_none_of_its_parts_is_shown() {
        let shown: BTreeSet<Band> = [Band::Part(Part::Assets)].into_iter().collect();
        let columns = character_columns(&shown, 500.0);
        let ids: Vec<&'static str> = columns.iter().map(|column| column.id).collect();
        assert_eq!(ids, vec!["character", "assets", "total"]);
        assert_eq!(columns.len(), 3);
        assert_eq!(columns[1].width, 76.0);
        assert_eq!(columns[2].width, 80.0);
    }
}
