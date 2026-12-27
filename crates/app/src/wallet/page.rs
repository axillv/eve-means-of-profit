//! The Wallet page: the setup card, the ledger, the trades and the journal over the kept history.

use std::cell::Cell as Flag;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use egui::{
    Align, Area, Color32, Context, CornerRadius, Id, Key, Label, Layout, Order, Rect, Response,
    RichText, Sense, Ui, UiBuilder, WidgetInfo, WidgetType, pos2, vec2,
};
use mop_core::industry::TypeId;
use mop_core::ledger::{Kind, LedgerError};
use mop_core::money::Money;

use crate::Shared;
use crate::build::state::type_name;
use crate::characters::{self, JeveWallet};
use crate::empty;
use crate::kit::cards::{Setup, setup_card, table_card};
use crate::kit::character_filter::{self, Entry, Pick};
use crate::kit::controls::{self, ChipState};
use crate::kit::fmt::{self, Separators};
use crate::kit::frame::{self, Header, Pair, ValueTone};
use crate::kit::numbers;
use crate::kit::tabs::view_tabs;
use crate::kit::{self, notes};
use crate::orders::rows::{civil_from_days, utc_text};
use crate::rail::Page;
use crate::status::Notice;
use crate::table::Table;
use crate::table::model::{Cell, Column, ColumnKind, Direction, Row, SortKey, row_height};
use crate::theme::{Style, height, space, text, width};
use crate::wallet::data::{self, History, Listed, Worth};
use crate::wallet::model::{self, Flow, Input, Model, Period, Side};

/// The setting holding the ticked characters of the Wallet page.
const CHARACTERS_SETTING: &str = "wallet.characters";
/// The setting holding the period of the Wallet page.
const PERIOD_SETTING: &str = "wallet.period";
/// The line shown when the history read failed.
const LOAD_ERROR: &str = "Wallet history failed to load.";
/// The hover on the Purchases row of the ledger and its entries.
const PURCHASES_HOVER: &str = "Filled buy orders have no journal line";
/// Seconds in one day.
const ONE_DAY: i64 = 86_400;
/// The width of the chosen row's amber bar in a one-of popup.
const CHOSEN_BAR: f32 = 2.0;
/// The narrowest Type column of the ledger table.
const LEDGER_TYPE_MIN: f32 = 160.0;
/// The width of the Entries column of the ledger table.
const LEDGER_ENTRIES: f32 = 110.0;
/// The width of each money column of the ledger table.
const LEDGER_MONEY: f32 = 210.0;
/// The Date column of the transactions table.
const TRANSACTIONS_DATE: f32 = 145.0;
/// The narrowest Item column of the transactions table.
const TRANSACTIONS_ITEM_MIN: f32 = 150.0;
/// The fixed widths of the transactions table around its Item column.
const TRANSACTIONS_OTHERS: f32 = 72.0 + 70.0 + 118.0 + 130.0 + 110.0 + 92.0 + 106.0;
/// The Date column of the journal table.
const JOURNAL_DATE: f32 = 150.0;
/// The narrowest Description column of the journal table.
const JOURNAL_DESCRIPTION_MIN: f32 = 180.0;
/// The fixed widths of the journal table around its Description column.
const JOURNAL_OTHERS: f32 = 140.0 + 140.0 + 160.0 + 120.0;
/// The row key of the ledger's net change row.
const LEDGER_TOTAL_KEY: u64 = 10;

/// Which table the card shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Ledger,
    Transactions,
    Journal,
}

impl Tab {
    fn index(self) -> usize {
        match self {
            Tab::Ledger => 0,
            Tab::Transactions => 1,
            Tab::Journal => 2,
        }
    }

    fn from_index(index: usize) -> Tab {
        match index {
            0 => Tab::Ledger,
            1 => Tab::Transactions,
            _ => Tab::Journal,
        }
    }
}

/// The open one-of menus and the last drawn rectangle of each popup, for outside clicks.
#[derive(Debug, Default)]
struct Menus {
    period: bool,
    kind: bool,
    period_rect: Option<Rect>,
    kind_rect: Option<Rect>,
    /// The frame the page was last drawn, so a list closes when the page was left.
    frame: Option<u64>,
}

/// The characters, revisions and import count the held history was read for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ReadKey {
    listed: Vec<Listed>,
    revisions: Vec<(u64, u64)>,
    imports: u64,
}

/// What a model build is for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ModelKey {
    history: u64,
    names: u64,
    pick: Pick,
    period: Period,
    side: Side,
    flow: Flow,
    kind: Option<Kind>,
    sep: Separators,
    minute: i64,
}

/// What the balance and the worth were last read for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SummaryKey {
    revisions: Vec<(u64, u64)>,
    store: u64,
    listed: Vec<Listed>,
    history: u64,
}

/// Each character's balance, the worth and the login wallet fetch times.
#[derive(Debug, Default)]
struct Summary {
    balances: BTreeMap<u64, Option<Money>>,
    worth: Option<Worth>,
    wallet_at: BTreeMap<u64, i64>,
}

/// What the setup card's sums were last worked out for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TotalsKey {
    summary: SummaryKey,
    pick: Pick,
}

/// The sums of the ticked characters.
#[derive(Debug, Clone, Copy, Default)]
struct Totals {
    balance: Option<Money>,
    worth: Option<Money>,
}

/// What the page asks for after drawing.
#[derive(Debug, Default, Clone, Copy)]
struct Actions {
    update: bool,
    import: bool,
}

/// What one party-names ask gave the page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct PartyAnswer {
    names: BTreeMap<i64, String>,
    due_left: bool,
    learned: bool,
    failed: bool,
}

/// A party-names job and the history revision it was started for.
type PartyJob = (u64, Receiver<Result<PartyAnswer, String>>);

/// Everything the Wallet page holds between frames.
pub struct WalletPage {
    started: bool,
    pick: Pick,
    period: Period,
    tab: Tab,
    side: Side,
    flow: Flow,
    kind: Option<Kind>,
    menus: Menus,
    read_key: Option<ReadKey>,
    history_rx: Option<Receiver<Result<History, String>>>,
    history: Option<History>,
    history_seq: u64,
    error_line: bool,
    names_seq: u64,
    items: BTreeMap<TypeId, String>,
    places: BTreeMap<i64, String>,
    hubs: BTreeMap<i64, String>,
    hub_revision: Option<u64>,
    parties: BTreeMap<i64, String>,
    parties_rx: Option<PartyJob>,
    parties_asked: Option<u64>,
    summary: Option<Summary>,
    summary_key: Option<SummaryKey>,
    totals: Totals,
    totals_key: Option<TotalsKey>,
    model: Option<Model>,
    /// The Transactions and Journal rows of the model, built with it and not while drawing.
    trade_rows: Vec<Row>,
    line_rows: Vec<Row>,
    model_key: Option<ModelKey>,
    builds: u64,
    summary_reads: u64,
    history_reads: u64,
    party_reads: u64,
}

impl Default for WalletPage {
    fn default() -> Self {
        Self {
            started: false,
            pick: Pick::All,
            period: Period::Month,
            tab: Tab::Ledger,
            side: Side::All,
            flow: Flow::All,
            kind: None,
            menus: Menus::default(),
            read_key: None,
            history_rx: None,
            history: None,
            history_seq: 0,
            error_line: false,
            names_seq: 0,
            items: BTreeMap::new(),
            places: BTreeMap::new(),
            hubs: BTreeMap::new(),
            hub_revision: None,
            parties: BTreeMap::new(),
            parties_rx: None,
            parties_asked: None,
            summary: None,
            summary_key: None,
            totals: Totals::default(),
            totals_key: None,
            model: None,
            trade_rows: Vec::new(),
            line_rows: Vec::new(),
            model_key: None,
            builds: 0,
            summary_reads: 0,
            history_reads: 0,
            party_reads: 0,
        }
    }
}

/// Draws the Wallet page: header, setup card, error line and the table card.
pub fn show(ui: &mut Ui, cx: &mut Shared, page: &mut WalletPage) {
    let ctx = ui.ctx().clone();
    if !page.started {
        page.started = true;
        read_settings(cx, page);
    }
    let now = (cx.clock)();
    drain_history(page, cx);
    drain_parties(page);
    let listed = data::listed(&cx.session);
    let imports = characters::wallet_imports(&ctx);
    let jeve = characters::jeve_wallet(cx, &ctx);
    let key = read_key(cx, &listed, imports);
    if page.history_rx.is_none() && page.read_key.as_ref() != Some(&key) {
        start_history_read(page, cx, &ctx, &listed, key, now);
    }
    start_parties(page, cx, &ctx, now);
    refresh_hubs(cx, page);
    refresh_summary(cx, page, &listed);
    refresh_totals(cx, page);
    let sep = numbers::style(&ctx).separators;
    refresh_model(page, cx, now, sep);
    draw(ui, cx, page, &listed, jeve);
}

fn read_settings(cx: &mut Shared, page: &mut WalletPage) {
    match cx.store.setting(CHARACTERS_SETTING) {
        Ok(Some(text)) => page.pick = Pick::from_text(&text),
        Ok(None) => {}
        Err(error) => cx.notices.push(Notice::error(format!(
            "Could not read the settings: {error}"
        ))),
    }
    match cx.store.setting(PERIOD_SETTING) {
        Ok(Some(code)) => {
            if let Some(period) = Period::from_code(&code) {
                page.period = period;
            }
        }
        Ok(None) => {}
        Err(error) => cx.notices.push(Notice::error(format!(
            "Could not read the settings: {error}"
        ))),
    }
}

fn save_setting(cx: &mut Shared, page: &mut WalletPage, key: &str, value: &str) {
    if let Err(error) = cx.store.set_setting(key, value) {
        cx.notices.push(Notice::error(format!(
            "Could not save the settings: {error}"
        )));
    }
    // The page's own save is not a change it needs to read the worth or hubs again for.
    let revision = cx.store.revision();
    if let Some(key) = &mut page.summary_key {
        key.store = revision;
    }
    if let Some(key) = &mut page.totals_key {
        key.summary.store = revision;
    }
    page.hub_revision = Some(revision);
}

fn read_key(cx: &Shared, listed: &[Listed], imports: u64) -> ReadKey {
    ReadKey {
        listed: listed.to_vec(),
        revisions: listed
            .iter()
            .map(|character| (character.id, cx.session.revision(character.id)))
            .collect(),
        imports,
    }
}

fn start_history_read(
    page: &mut WalletPage,
    cx: &mut Shared,
    ctx: &Context,
    listed: &[Listed],
    key: ReadKey,
    now: i64,
) {
    let user_db = cx.data_dir.join(crate::USER_DB);
    let characters = listed.to_vec();
    let (tx, rx) = mpsc::channel();
    let repaint = ctx.clone();
    let job = Box::new(move || {
        let result = data::read_history(&user_db, now, &characters);
        drop(tx.send(result));
        repaint.request_repaint();
    });
    page.read_key = Some(key);
    // The count rises by one per started history read, far from the top of u64.
    page.history_reads = page.history_reads.saturating_add(1);
    if cx.worker.run(job) {
        page.history_rx = Some(rx);
    } else {
        page.error_line = true;
        cx.notices.push(Notice::error(
            "The background worker has stopped. Restart the app.",
        ));
    }
}

fn drain_history(page: &mut WalletPage, cx: &mut Shared) {
    let received = match page.history_rx.as_ref() {
        Some(rx) => match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(String::new()),
        },
        None => return,
    };
    page.history_rx = None;
    match received {
        Ok(history) => {
            page.history = Some(history);
            // The count rises by one per arrived history, far from the top of u64.
            page.history_seq = page.history_seq.saturating_add(1);
            page.error_line = false;
            page.parties_asked = None;
            look_up_names(cx, page);
        }
        Err(_error) => {
            page.error_line = true;
        }
    }
}

fn look_up_names(cx: &mut Shared, page: &mut WalletPage) {
    let (items, places) = {
        let Some(history) = page.history.as_ref() else {
            return;
        };
        let mut item_ids = BTreeSet::new();
        let mut place_ids = BTreeSet::new();
        for character in &history.characters {
            for row in &character.transactions {
                item_ids.insert(row.type_id);
                place_ids.insert(row.location_id);
            }
            for placement in &character.placements {
                place_ids.insert(placement.location_id);
            }
        }
        let mut items = BTreeMap::new();
        for id in item_ids {
            items.insert(id, type_name(id, cx.sde.as_ref(), &mut cx.notices));
        }
        let mut places = BTreeMap::new();
        for id in place_ids {
            places.insert(id, cx.session.place_label(id, cx.sde.as_ref()));
        }
        (items, places)
    };
    page.items = items;
    page.places = places;
    // The count rises by one per arrived history, far from the top of u64.
    page.names_seq = page.names_seq.saturating_add(1);
}

fn drain_parties(page: &mut WalletPage) {
    let received = match page.parties_rx.as_ref() {
        Some((seq, rx)) => match rx.try_recv() {
            Ok(result) => Some((*seq, result)),
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Some((*seq, Err(String::new()))),
        },
        None => return,
    };
    page.parties_rx = None;
    let Some((seq, result)) = received else {
        return;
    };
    let Ok(answer) = result else {
        // A failure waits for the next history.
        return;
    };
    let mut changed = false;
    for (id, name) in answer.names {
        if page.parties.get(&id) != Some(&name) {
            page.parties.insert(id, name);
            changed = true;
        }
    }
    if changed {
        // The count rises by one per arrived name set, far from the top of u64.
        page.names_seq = page.names_seq.saturating_add(1);
    }
    if seq == page.history_seq && answer.due_left && answer.learned && !answer.failed {
        page.parties_asked = None;
    }
}

fn start_parties(page: &mut WalletPage, cx: &mut Shared, ctx: &Context, now: i64) {
    if page.parties_rx.is_some() || page.parties_asked == Some(page.history_seq) {
        return;
    }
    let Some(history) = page.history.as_ref() else {
        return;
    };
    let seq = page.history_seq;
    let ids = data::party_ids(history);
    if ids.is_empty() {
        page.parties_asked = Some(seq);
        return;
    }
    let eve = cx.session.eve();
    let (tx, rx) = mpsc::channel();
    let repaint = ctx.clone();
    let job = Box::new(move || {
        let result = crate::session::lock_eve(&eve)
            .name_parties_report(&ids, now)
            .map(|(names, report)| PartyAnswer {
                names: names
                    .into_iter()
                    .filter_map(|(id, party)| party.name.map(|name| (id, name)))
                    .collect(),
                due_left: report.due_left,
                learned: report.learned,
                failed: report.failed.is_some(),
            })
            .map_err(|error| error.to_string());
        drop(tx.send(result));
        repaint.request_repaint();
    });
    page.parties_asked = Some(seq);
    // The count rises by one per started name lookup, far from the top of u64.
    page.party_reads = page.party_reads.saturating_add(1);
    if cx.worker.run(job) {
        page.parties_rx = Some((seq, rx));
    } else {
        cx.notices.push(Notice::error(
            "The background worker has stopped. Restart the app.",
        ));
    }
}

fn refresh_hubs(cx: &mut Shared, page: &mut WalletPage) {
    let revision = cx.store.revision();
    if page.hub_revision == Some(revision) {
        return;
    }
    page.hub_revision = Some(revision);
    let hubs = match cx.store.hubs() {
        Ok(hubs) => hubs,
        Err(error) => {
            cx.notices
                .push(Notice::error(format!("Could not read the hubs: {error}")));
            return;
        }
    };
    let mut named = BTreeMap::new();
    for hub in hubs {
        named.insert(hub.to_station, hub.name);
    }
    if named != page.hubs {
        page.hubs = named;
        // The count rises by one per hub change, far from the top of u64.
        page.names_seq = page.names_seq.saturating_add(1);
    }
}

fn character_balance(cx: &Shared, history: Option<&History>, id: u64) -> Option<Money> {
    if let Some(fetched) = cx
        .session
        .character_data(id)
        .and_then(|data| data.wallet.as_ref())
    {
        return Some(fetched.data);
    }
    let history = history?;
    let character = history.characters.iter().find(|held| held.id == id)?;
    let newest = character
        .journal
        .iter()
        .max_by_key(|row| (row.at, row.id))?;
    newest.balance
}

fn refresh_summary(cx: &mut Shared, page: &mut WalletPage, listed: &[Listed]) {
    let key = SummaryKey {
        revisions: cx
            .session
            .characters()
            .iter()
            .map(|character| (character.id, cx.session.revision(character.id)))
            .collect(),
        store: cx.store.revision(),
        listed: listed.to_vec(),
        history: page.history_seq,
    };
    if page.summary_key.as_ref() == Some(&key) {
        return;
    }
    // The count rises by one per summary read, far from the top of u64.
    page.summary_reads = page.summary_reads.saturating_add(1);
    let mut balances = BTreeMap::new();
    for character in listed {
        balances.insert(
            character.id,
            character_balance(cx, page.history.as_ref(), character.id),
        );
    }
    let worth = match data::worth(cx) {
        Ok(worth) => Some(worth),
        Err(error) => {
            cx.notices.push(Notice::error(format!(
                "Could not work out the asset worth: {error}"
            )));
            None
        }
    };
    let mut wallet_at = BTreeMap::new();
    for character in cx.session.characters() {
        if let Some(at) = cx
            .session
            .character_data(character.id)
            .and_then(|data| data.wallet.as_ref())
            .map(|fetched| fetched.fetched_at)
        {
            wallet_at.insert(character.id, at);
        }
    }
    page.summary = Some(Summary {
        balances,
        worth,
        wallet_at,
    });
    page.summary_key = Some(key);
}

fn add_total(total: &mut Option<Money>, amount: Money) -> Result<(), LedgerError> {
    let next = match *total {
        Some(held) => held.checked_add(amount).ok_or(LedgerError::OutOfRange)?,
        None => amount,
    };
    *total = Some(next);
    Ok(())
}

fn refresh_totals(cx: &mut Shared, page: &mut WalletPage) {
    let Some(summary_key) = page.summary_key.clone() else {
        return;
    };
    let key = TotalsKey {
        summary: summary_key,
        pick: page.pick.clone(),
    };
    if page.totals_key.as_ref() == Some(&key) {
        return;
    }
    let Some(summary) = page.summary.as_ref() else {
        return;
    };
    let computed = (|| -> Result<(Option<Money>, Option<Money>), LedgerError> {
        let mut balance = None;
        let mut worth = None;
        for character in &key.summary.listed {
            if !key.pick.holds(character.id) {
                continue;
            }
            if let Some(Some(amount)) = summary.balances.get(&character.id) {
                add_total(&mut balance, *amount)?;
            }
            if let Some(held) = summary.worth.as_ref()
                && let Some(amount) = held.by_character.get(&character.id)
            {
                add_total(&mut worth, *amount)?;
            }
        }
        Ok((balance, worth))
    })();
    match computed {
        Ok((balance, worth)) => {
            page.totals = Totals { balance, worth };
        }
        Err(_error) => {
            cx.notices.push(Notice::error(
                "Could not add up the wallet totals: an amount is out of range.",
            ));
            page.totals = Totals::default();
        }
    }
    page.totals_key = Some(key);
}

fn refresh_model(page: &mut WalletPage, cx: &mut Shared, now: i64, sep: Separators) {
    let Some(_history) = page.history.as_ref() else {
        page.model = None;
        page.model_key = None;
        return;
    };
    let key = ModelKey {
        history: page.history_seq,
        names: page.names_seq,
        pick: page.pick.clone(),
        period: page.period,
        side: page.side,
        flow: page.flow,
        kind: page.kind,
        sep,
        minute: now.div_euclid(60),
    };
    if page.model_key.as_ref() == Some(&key) {
        return;
    }
    let balances: BTreeMap<u64, Money> = cx
        .session
        .characters()
        .iter()
        .filter_map(|character| {
            let wallet = cx.session.character_data(character.id)?.wallet.as_ref()?;
            Some((character.id, wallet.data))
        })
        .collect();
    let built = {
        let Some(history) = page.history.as_ref() else {
            return;
        };
        let input = Input {
            history,
            pick: &page.pick,
            period: page.period,
            now,
            items: &page.items,
            places: &page.places,
            hubs: &page.hubs,
            balances: &balances,
            parties: &page.parties,
            side: page.side,
            flow: page.flow,
            kind: page.kind,
            sep,
        };
        model::build(&input)
    };
    page.model_key = Some(key);
    // The count rises by one per model build, far from the top of u64.
    page.builds = page.builds.saturating_add(1);
    match built {
        Ok(model) => {
            page.trade_rows = transaction_rows(&model, sep);
            page.line_rows = journal_rows(&model, sep);
            page.model = Some(model);
        }
        Err(_error) => {
            page.model = None;
            cx.notices.push(Notice::error(
                "Could not work out the wallet: an amount is out of range.",
            ));
        }
    }
}

fn age_text(cx: &Shared, page: &WalletPage) -> (String, bool) {
    let Some(summary) = page.summary.as_ref() else {
        return ("Not updated yet".to_owned(), false);
    };
    let mut oldest: Option<i64> = None;
    for character in cx.session.characters() {
        if !page.pick.holds(character.id) {
            continue;
        }
        if let Some(at) = summary.wallet_at.get(&character.id) {
            oldest = Some(oldest.map_or(*at, |held| held.min(*at)));
        }
    }
    age_words(oldest, (cx.clock)())
}

/// How long ago `at` was, for a page header, and whether that is more than a day.
pub(crate) fn age_words(at: Option<i64>, now: i64) -> (String, bool) {
    let Some(at) = at else {
        return ("Not updated yet".to_owned(), false);
    };
    // A floor at 0 is meant: a wallet fetch stamped after now (clock skew) reads as just now.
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

fn draw(ui: &mut Ui, cx: &mut Shared, page: &mut WalletPage, listed: &[Listed], jeve: JeveWallet) {
    let style = cx.style;
    let ctx = ui.ctx().clone();
    let frame = ctx.cumulative_frame_nr();
    if page
        .menus
        .frame
        .is_some_and(|last| frame > last.saturating_add(1))
    {
        page.menus.period = false;
        page.menus.kind = false;
        page.menus.period_rect = None;
        page.menus.kind_rect = None;
    }
    page.menus.frame = Some(frame);
    let mut actions = Actions::default();
    let (age_words, stale) = age_text(cx, page);
    let refreshing = characters::refreshing(&ctx);
    let action_label = if refreshing { "Updating…" } else { "Update" };
    let clicked = frame::page_header(
        ui,
        &style,
        Header {
            title: "Wallet",
            age: Some(&age_words),
            age_stale: stale,
            age_hover: None,
            action: Some(action_label),
        },
        |_| {},
    );
    if clicked && !refreshing {
        actions.update = true;
    }
    if listed.is_empty() {
        let mut add_character = false;
        table_card(
            ui,
            &style,
            |_| {},
            |_| {},
            |ui| {
                if notes::empty(ui, &style, "No characters yet.", Some("Add character")) {
                    add_character = true;
                }
            },
        );
        if add_character {
            empty::request(&ctx, Page::Characters);
        }
        apply_actions(cx, &ctx, page, actions);
        return;
    }
    draw_setup(ui, cx, page, listed, jeve, &mut actions);
    if page.error_line && notes::error_line(ui, &style, LOAD_ERROR) {
        page.error_line = false;
        page.read_key = None;
    }
    ui.add_space(space::M);
    draw_tables(ui, cx, page, &mut actions);
    apply_actions(cx, &ctx, page, actions);
}

fn apply_actions(cx: &mut Shared, ctx: &Context, page: &mut WalletPage, actions: Actions) {
    if actions.update {
        characters::refresh_all(cx, ctx, true);
    }
    if actions.import {
        characters::import_jeve_wallet(cx, ctx);
    }
    if actions.update || actions.import {
        page.totals_key = None;
    }
}

fn setup_name(page: &WalletPage, listed: &[Listed]) -> String {
    let characters: Vec<(u64, &str)> = match page.history.as_ref() {
        Some(history) => history
            .characters
            .iter()
            .map(|character| (character.id, character.name.as_str()))
            .collect(),
        None => listed
            .iter()
            .map(|character| (character.id, character.name.as_str()))
            .collect(),
    };
    let total = characters.len();
    let ticked: Vec<&str> = characters
        .iter()
        .filter(|(id, _)| page.pick.holds(*id))
        .map(|(_, name)| *name)
        .collect();
    if total == 0 || ticked.len() == total {
        "All characters".to_owned()
    } else if ticked.len() == 1 {
        ticked.first().copied().unwrap_or_default().to_owned()
    } else {
        format!("{} characters", ticked.len())
    }
}

fn day_text(seconds: i64) -> String {
    let (year, month, day) = civil_from_days(seconds.div_euclid(ONE_DAY));
    format!("{year:04}-{month:02}-{day:02}")
}

#[expect(
    clippy::too_many_lines,
    reason = "one setup card: its words, sums, chip change and import click"
)]
fn draw_setup(
    ui: &mut Ui,
    cx: &mut Shared,
    page: &mut WalletPage,
    listed: &[Listed],
    jeve: JeveWallet,
    actions: &mut Actions,
) {
    let style = cx.style;
    let sep = numbers::style(ui.ctx()).separators;
    let name = setup_name(page, listed);
    let since = page
        .model
        .as_ref()
        .and_then(|model| model.since)
        .map(|at| format!("since {}", day_text(at)));
    let balance_text = page
        .totals
        .balance
        .map_or_else(|| fmt::MISSING.to_owned(), |amount| fmt::short(amount, sep));
    let worth_label = page
        .summary
        .as_ref()
        .and_then(|summary| summary.worth.as_ref())
        .map(|worth| worth.label.clone());
    let worth_text = page
        .totals
        .worth
        .map_or_else(|| fmt::MISSING.to_owned(), |amount| fmt::short(amount, sep));
    let mut pairs: Vec<Pair<'_>> = vec![Pair {
        label: "Balance",
        value: &balance_text,
        tone: ValueTone::Plain,
    }];
    if let Some(label) = worth_label.as_deref() {
        pairs.push(Pair {
            label,
            value: &worth_text,
            tone: ValueTone::Plain,
        });
    }
    let mut chars: Vec<(u64, String, Option<String>)> = Vec::new();
    let mut all_total: Option<Money> = None;
    if let Some(history) = page.history.as_ref() {
        for character in &history.characters {
            let balance = page
                .summary
                .as_ref()
                .and_then(|summary| summary.balances.get(&character.id))
                .copied()
                .flatten();
            if let Some(amount) = balance
                && add_total(&mut all_total, amount).is_err()
            {
                all_total = None;
                break;
            }
            chars.push((
                character.id,
                character.name.clone(),
                balance.map(|amount| fmt::short(amount, sep)),
            ));
        }
    }
    let all_value = all_total.map(|amount| fmt::short(amount, sep));
    let entries: Vec<Entry<'_>> = chars
        .iter()
        .map(|(id, name, value)| Entry {
            id: *id,
            name: name.as_str(),
            value: value.as_deref(),
        })
        .collect();
    let period_options: Vec<(Period, &str)> = Period::ALL
        .into_iter()
        .map(|period| (period, period.label()))
        .collect();
    let pick = page.pick.clone();
    let period = page.period;
    let mut open_period = page.menus.period;
    let mut period_rect = page.menus.period_rect;
    let mut new_pick = None;
    let mut new_period = None;
    let button = match jeve {
        JeveWallet::Ready => Some("Import jEve history"),
        JeveWallet::Importing => Some("Importing…"),
        JeveWallet::None => None,
    };
    let clicked = setup_card(
        ui,
        &style,
        Setup {
            name: &name,
            from: since.as_deref(),
            numbers: &pairs,
            button,
        },
        |ui| {
            if let Some(picked) = character_filter::character_filter(
                ui,
                &style,
                "wallet-characters",
                &pick,
                &entries,
                all_value.as_deref(),
            ) {
                new_pick = Some(picked);
            }
            if let Some(picked) = one_of(
                ui,
                &style,
                "Period",
                period.label(),
                &period_options,
                &mut open_period,
                &mut period_rect,
                false,
            ) {
                new_period = Some(picked);
            }
        },
    );
    page.menus.period = open_period;
    page.menus.period_rect = period_rect;
    if clicked && jeve == JeveWallet::Ready {
        actions.import = true;
    }
    if let Some(picked) = new_pick {
        page.pick = picked;
        let text = page.pick.to_text();
        save_setting(cx, page, CHARACTERS_SETTING, &text);
    }
    if let Some(picked) = new_period {
        page.period = picked;
        save_setting(cx, page, PERIOD_SETTING, picked.code());
    }
}

/// One row of a one-of popup, its word in the body face and the chosen row filled with an amber bar.
fn option_row(ui: &mut Ui, style: &Style, label: &str, chosen: bool) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height::CONTROL), Sense::click());
    if chosen {
        ui.painter()
            .rect_filled(rect, CornerRadius::ZERO, style.sel);
        let bar = Rect::from_min_size(rect.min, vec2(CHOSEN_BAR, rect.height()));
        ui.painter()
            .rect_filled(bar, CornerRadius::ZERO, style.accent);
    }
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), text::LABEL.font(), style.text);
    let pos = pos2(
        rect.left() + space::S,
        rect.center().y - galley.size().y / 2.0,
    );
    ui.painter().galley(pos, galley, style.text);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), label));
    response.clicked()
}

/// Draws a one-of chip and its list popover. Returns the option clicked this frame.
#[expect(
    clippy::too_many_arguments,
    reason = "one popover: its chip words, options, open flag, last rectangle and chip size"
)]
pub(crate) fn one_of<T: Copy + PartialEq>(
    ui: &mut Ui,
    style: &Style,
    label: &str,
    value: &str,
    options: &[(T, &str)],
    open: &mut bool,
    popup_rect: &mut Option<Rect>,
    compact: bool,
) -> Option<T> {
    let state = if *open {
        ChipState::Open
    } else {
        ChipState::Plain
    };
    let anchor = if compact {
        controls::compact_chip(ui, style, label, value, state)
    } else {
        controls::chip(ui, style, label, value, state)
    };
    if anchor.clicked() {
        *open = !*open;
    }
    if !*open {
        return None;
    }
    let popup = popup_rect.unwrap_or(Rect::NOTHING);
    let outside = ui.input(|input| {
        input.key_pressed(Key::Escape)
            || (input.pointer.primary_clicked()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|at| !popup.contains(at) && !anchor.rect.contains(at)))
    });
    if outside {
        *open = false;
        return None;
    }
    let id = ui.make_persistent_id(("wallet one of", label));
    let shown = Area::new(id.with("popup"))
        .order(Order::Foreground)
        .fixed_pos(pos2(anchor.rect.left(), anchor.rect.bottom() + space::XS))
        .show(ui.ctx(), |ui| {
            let mut picked = None;
            kit::sheet_body(ui, style, vec2(space::XS, space::XS), |ui| {
                ui.set_width(width::POPOVER);
                ui.spacing_mut().item_spacing.y = 0.0;
                for (option, option_label) in options {
                    if option_row(ui, style, option_label, *option_label == value) {
                        picked = Some(*option);
                    }
                }
            });
            picked
        });
    popup_rect.replace(shown.response.rect);
    let picked = shown.inner;
    if picked.is_some() {
        *open = false;
    }
    picked
}

fn history_is_empty(history: &History) -> bool {
    history
        .characters
        .iter()
        .all(|character| character.journal.is_empty() && character.transactions.is_empty())
}

#[expect(
    clippy::too_many_lines,
    reason = "one table card: its tabs, type chip, segment filters and the three tables"
)]
fn draw_tables(ui: &mut Ui, cx: &mut Shared, page: &mut WalletPage, actions: &mut Actions) {
    let style = cx.style;
    let density = cx.density;
    let sep = numbers::style(ui.ctx()).separators;
    let has_history = page.history.is_some();
    let empty_history = page.history.as_ref().is_some_and(history_is_empty);
    let loading_first = page.history_rx.is_some();
    let failed = page.error_line;
    let period = page.period;
    let shown_tab = Flag::new(page.tab);
    let mut side = page.side;
    let mut flow = page.flow;
    let mut kind = page.kind;
    let mut open_kind = page.menus.kind;
    let mut kind_rect = page.menus.kind_rect;
    let mut clicked_trade = None;
    let mut empty_update = false;
    {
        let model = page.model.as_ref();
        let (trade_rows, line_rows) = (&page.trade_rows, &page.line_rows);
        table_card(
            ui,
            &style,
            |ui| {
                if let Some(index) = view_tabs(
                    ui,
                    &style,
                    &["Ledger", "Transactions", "Journal"],
                    shown_tab.get().index(),
                ) {
                    shown_tab.set(Tab::from_index(index));
                }
                if shown_tab.get() == Tab::Journal {
                    ui.add_space(space::S);
                    let mut options: Vec<(Option<Kind>, &str)> = vec![(None, "All")];
                    if let Some(model) = model {
                        for line in &model.ledger.lines {
                            if line.entries > 0 {
                                options.push((Some(line.kind), kind_label(line.kind)));
                            }
                        }
                    }
                    let value = kind.map_or("All", kind_label);
                    if let Some(picked) = one_of(
                        ui,
                        &style,
                        "Type",
                        value,
                        &options,
                        &mut open_kind,
                        &mut kind_rect,
                        true,
                    ) {
                        kind = picked;
                    }
                }
            },
            |ui| {
                let Some(model) = model else {
                    return;
                };
                match shown_tab.get() {
                    Tab::Ledger => {}
                    Tab::Transactions => {
                        let items = [
                            ("All", model.trade_counts.all),
                            ("Sold", model.trade_counts.sold),
                            ("Bought", model.trade_counts.bought),
                        ];
                        let selected = match side {
                            Side::All => 0,
                            Side::Sold => 1,
                            Side::Bought => 2,
                        };
                        if let Some(index) = controls::segments(ui, &style, &items, selected) {
                            side = match index {
                                0 => Side::All,
                                1 => Side::Sold,
                                _ => Side::Bought,
                            };
                        }
                    }
                    Tab::Journal => {
                        let items = [
                            ("All", model.line_counts.all),
                            ("Income", model.line_counts.income),
                            ("Expense", model.line_counts.expense),
                        ];
                        let selected = match flow {
                            Flow::All => 0,
                            Flow::Income => 1,
                            Flow::Expense => 2,
                        };
                        if let Some(index) = controls::segments(ui, &style, &items, selected) {
                            flow = match index {
                                0 => Flow::All,
                                1 => Flow::Income,
                                _ => Flow::Expense,
                            };
                        }
                    }
                }
            },
            |ui| {
                if !has_history {
                    if loading_first || failed {
                        return;
                    }
                    return;
                }
                if empty_history {
                    if notes::empty(ui, &style, "No wallet history yet.", Some("Update")) {
                        empty_update = true;
                    }
                    return;
                }
                let Some(model) = model else {
                    return;
                };
                match shown_tab.get() {
                    Tab::Ledger => show_ledger(
                        ui,
                        &style,
                        density,
                        sep,
                        model,
                        period,
                        LedgerHovers {
                            late: model.late.as_deref(),
                            partial: model.partial.as_deref(),
                        },
                    ),
                    Tab::Transactions => {
                        if model.trades.is_empty() {
                            notes::empty(ui, &style, "Nothing in this period.", None);
                        } else {
                            clicked_trade =
                                show_transactions(ui, &style, density, sep, model, trade_rows);
                        }
                    }
                    Tab::Journal => {
                        if model.lines.is_empty() {
                            notes::empty(ui, &style, "Nothing in this period.", None);
                        } else {
                            show_journal(ui, &style, density, sep, model, line_rows);
                        }
                    }
                }
            },
        );
    }
    page.tab = shown_tab.get();
    page.side = side;
    page.flow = flow;
    page.kind = kind;
    page.menus.kind = open_kind;
    page.menus.kind_rect = kind_rect;
    if empty_update {
        actions.update = true;
    }
    if let Some(type_id) = clicked_trade {
        cx.selection.item = Some(type_id);
    }
}

fn kind_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Sales => "Sales",
        Kind::Bounties => "Bounties",
        Kind::Purchases => "Purchases",
        Kind::BrokerAndRelist => "Broker and relist",
        Kind::SalesTax => "Sales tax",
        Kind::Courier => "Courier contracts",
        Kind::BuyEscrow => "Buy escrow",
        Kind::IndustryJobs => "Industry jobs",
        Kind::OwnTransfers => "Own transfers",
        Kind::Other => "Other",
    }
}

/// A cell of this page. Its copy value stays empty, since the shared table reads a changed copy
/// value under the same row key as fresh data, and here only the filters move the rows.
pub(crate) fn cell(shown: impl Into<String>, key: SortKey) -> Cell {
    Cell {
        text: shown.into(),
        lead: None,
        note: None,
        plain: String::new(),
        key,
    }
}

fn missing_cell() -> Cell {
    cell(fmt::MISSING, SortKey::Missing)
}

/// A ledger cell: the ledger keeps its own order, so its cells carry no value to sort by.
fn fixed_cell(shown: &str) -> Cell {
    cell(shown, SortKey::Missing)
}

fn text_cell(shown: &str) -> Cell {
    cell(shown, SortKey::Text(shown.to_lowercase()))
}

fn date_cell(at: i64) -> Cell {
    cell(utc_text(at), SortKey::Int(i128::from(at)))
}

fn with_minus(text: String) -> String {
    match text.strip_prefix('-') {
        Some(rest) => format!("−{rest}"),
        None => text,
    }
}

fn signed_full(amount: Money, sep: Separators) -> String {
    if amount > Money::ZERO {
        format!("+{}", fmt::isk(amount, sep))
    } else if amount < Money::ZERO {
        with_minus(fmt::isk(amount, sep))
    } else {
        fmt::MISSING.to_owned()
    }
}

fn short_text(amount: Money, sep: Separators) -> String {
    with_minus(fmt::short(amount, sep))
}

fn plain_isk(amount: Money, sep: Separators) -> String {
    with_minus(fmt::isk(amount, sep))
}

pub(crate) fn grouped_units(value: u64, sep: Separators) -> String {
    let digits = value.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (len - index).is_multiple_of(3) {
            out.push(sep.group());
        }
        out.push(digit);
    }
    out
}

fn entry_cell(entries: u64, sep: Separators) -> Cell {
    if entries == 0 {
        missing_cell()
    } else {
        fixed_cell(&grouped_units(entries, sep))
    }
}

fn amount_cell(amount: Option<Money>, sep: Separators) -> Cell {
    match amount {
        Some(value) if value != Money::ZERO => fixed_cell(&signed_full(value, sep)),
        Some(_) | None => missing_cell(),
    }
}

fn unsigned_money_cell(amount: Money, sep: Separators) -> Cell {
    cell(plain_isk(amount, sep), money_key(amount))
}

fn signed_money_cell(amount: Money, sep: Separators) -> Cell {
    if amount == Money::ZERO {
        missing_cell()
    } else {
        cell(signed_full(amount, sep), money_key(amount))
    }
}

fn money_key(amount: Money) -> SortKey {
    SortKey::Int(i128::from(amount.ten_thousandths()))
}

fn percent_text(tenths: i64) -> String {
    let value = i128::from(tenths);
    let sign = if value < 0 { "−" } else { "" };
    let magnitude = value.unsigned_abs();
    format!("{sign}{}.{}%", magnitude / 10, magnitude % 10)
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

pub(crate) fn column(id: &'static str, label: &str, kind: ColumnKind, width: f32) -> Column {
    Column {
        id,
        label: label.to_owned(),
        kind,
        width,
    }
}

fn cell_font(semibold: bool) -> egui::FontId {
    if semibold {
        text::Text {
            size: text::BODY.size,
            semibold: true,
        }
        .font()
    } else {
        text::BODY.font()
    }
}

pub(crate) fn paint_cell(ui: &mut Ui, text: &str, color: Color32, semibold: bool) -> Response {
    let rich = RichText::new(text).font(cell_font(semibold)).color(color);
    ui.add(Label::new(rich).selectable(false))
}

pub(crate) fn cut_cell(ui: &mut Ui, text: &str, color: Color32) -> (Response, bool) {
    let room = ui.available_width();
    let font = cell_font(false);
    let width = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font.clone(), color)
        .size()
        .x;
    let rich = RichText::new(text).font(font).color(color);
    let response = ui.add(Label::new(rich).truncate().selectable(false));
    (response, width > room)
}

fn ledger_rows(model: &Model, period: Period, sep: Separators) -> Vec<Row> {
    let mut rows = Vec::with_capacity(11);
    for (index, kind) in Kind::ALL.into_iter().enumerate() {
        let Some(line) = model.ledger.lines.iter().find(|line| line.kind == kind) else {
            continue;
        };
        let label = kind_label(kind);
        let mut cells = vec![
            fixed_cell(label),
            entry_cell(line.entries, sep),
            amount_cell(Some(line.current), sep),
        ];
        if period != Period::All {
            cells.push(amount_cell(line.prior, sep));
            cells.push(amount_cell(line.change, sep));
        }
        rows.push(Row {
            key: u64::try_from(index).unwrap_or(u64::MAX),
            depth: 0,
            cells,
        });
    }
    let mut cells = vec![
        fixed_cell("Net change"),
        entry_cell(model.ledger.entries, sep),
        amount_cell(Some(model.ledger.current), sep),
    ];
    if period != Period::All {
        cells.push(amount_cell(model.ledger.prior, sep));
        cells.push(amount_cell(model.ledger.change, sep));
    }
    rows.push(Row {
        key: LEDGER_TOTAL_KEY,
        depth: 0,
        cells,
    });
    rows
}

/// The hover texts of the ledger's cells.
#[derive(Debug, Clone, Copy)]
struct LedgerHovers<'a> {
    late: Option<&'a str>,
    partial: Option<&'a str>,
}

/// Adds the cell's hover text, when it has one.
fn ledger_hover(
    response: Response,
    column_id: &str,
    text: &str,
    purchases: bool,
    hovers: LedgerHovers<'_>,
) {
    if purchases && matches!(column_id, "type" | "entries") {
        response.on_hover_text(PURCHASES_HOVER);
    } else if matches!(column_id, "prior" | "change") && text == fmt::MISSING {
        if let Some(reason) = hovers.late {
            response.on_hover_text(reason);
        }
    } else if column_id == "current"
        && let Some(reason) = hovers.partial
    {
        response.on_hover_text(reason);
    }
}

fn show_ledger(
    ui: &mut Ui,
    style: &Style,
    density: mop_store::Density,
    sep: Separators,
    model: &Model,
    period: Period,
    hovers: LedgerHovers<'_>,
) {
    let panel = ui.available_width();
    let money_columns: f32 = if period == Period::All { 1.0 } else { 3.0 };
    let fixed = LEDGER_ENTRIES + money_columns * LEDGER_MONEY;
    let type_width = (panel - fixed).max(LEDGER_TYPE_MIN);
    let mut columns = vec![
        column("type", "Type", ColumnKind::Text, type_width),
        column("entries", "Entries", ColumnKind::Number, LEDGER_ENTRIES),
        column("current", period.label(), ColumnKind::Money, LEDGER_MONEY),
    ];
    if period != Period::All {
        columns.push(column(
            "prior",
            &period.prior_label(),
            ColumnKind::Money,
            LEDGER_MONEY,
        ));
        columns.push(column("change", "Change", ColumnKind::Money, LEDGER_MONEY));
    }
    let rows = ledger_rows(model, period, sep);
    let table_height = (ui.available_height() - (height::CARD_FOOTER + 1.0)).max(0.0);
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), table_height), Sense::hover());
    {
        let mut draw = |ui: &mut Ui, key: u64, column_id: &'static str| -> bool {
            let Some(row) = rows.iter().find(|row| row.key == key) else {
                return false;
            };
            let Some(position) = columns.iter().position(|column| column.id == column_id) else {
                return false;
            };
            let Some(cell) = row.cells.get(position) else {
                return false;
            };
            let text = cell.text.as_str();
            let total = key == LEDGER_TOTAL_KEY;
            let color = if text == fmt::MISSING {
                style.mute
            } else if matches!(column_id, "current" | "prior" | "change") && text.starts_with('+') {
                style.pos
            } else {
                style.text
            };
            let response = paint_cell(ui, text, color, total);
            let purchases = row
                .cells
                .first()
                .is_some_and(|first| first.text == kind_label(Kind::Purchases));
            ledger_hover(response, column_id, text, purchases, hovers);
            true
        };
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                Table::new(Id::new("Wallet ledger"), &columns)
                    .no_arrows()
                    .show_with(ui, style, density, &rows, None, &mut draw);
            },
        );
    }
    let net = short_text(model.ledger.current, sep);
    let per_day = model
        .ledger
        .net_per_day
        .map_or_else(|| fmt::MISSING.to_owned(), |amount| short_text(amount, sep));
    let fees = short_text(model.ledger.fees, sep);
    let share = model
        .ledger
        .fee_share
        .map_or_else(|| fmt::MISSING.to_owned(), percent_text);
    let pairs = [
        Pair {
            label: "Net change",
            value: &net,
            tone: tone_of(model.ledger.current),
        },
        Pair {
            label: "Net/day",
            value: &per_day,
            tone: ValueTone::Plain,
        },
        Pair {
            label: "Fees and tax",
            value: &fees,
            tone: ValueTone::Plain,
        },
        Pair {
            label: "Of sales",
            value: &share,
            tone: ValueTone::Plain,
        },
    ];
    frame::footer(ui, style, &pairs, None);
}

/// The Transactions rows, keyed by position, with cells in the table's column order.
fn transaction_rows(model: &Model, sep: Separators) -> Vec<Row> {
    let cells = |trade: &model::Trade| {
        vec![
            date_cell(trade.at),
            text_cell(&trade.item),
            text_cell(if trade.sold { "Sold" } else { "Bought" }),
            cell(
                grouped_units(u64::from(trade.quantity), sep),
                SortKey::Int(i128::from(trade.quantity)),
            ),
            unsigned_money_cell(trade.unit_price, sep),
            signed_money_cell(trade.total, sep),
            trade.client.as_deref().map_or_else(missing_cell, text_cell),
            text_cell(&trade.place_short),
            text_cell(&trade.character),
        ]
    };
    keyed_rows(model.trades.iter().map(cells))
}

/// Rows keyed by their position, which is also their place in the model's list.
fn keyed_rows(cells: impl Iterator<Item = Vec<Cell>>) -> Vec<Row> {
    (0_u64..)
        .zip(cells)
        .map(|(key, cells)| Row {
            key,
            depth: 0,
            cells,
        })
        .collect()
}

/// The item of `list` a row key names.
fn at_key<T>(list: &[T], key: u64) -> Option<&T> {
    usize::try_from(key).ok().and_then(|at| list.get(at))
}

/// The Transactions columns, in the order of the cells of [`transaction_rows`].
fn transaction_columns(item_width: f32) -> Vec<Column> {
    vec![
        column("date", "Date", ColumnKind::Text, TRANSACTIONS_DATE),
        column("item", "Item", ColumnKind::Text, item_width),
        column("side", "Side", ColumnKind::Text, 72.0),
        column("qty", "Qty", ColumnKind::Number, 70.0),
        column("price", "Price", ColumnKind::Money, 118.0),
        column("total", "Total", ColumnKind::Money, 130.0),
        column("client", "Client", ColumnKind::Text, 110.0),
        column("station", "Station", ColumnKind::Text, 92.0),
        column("character", "Character", ColumnKind::Text, 106.0),
    ]
}

fn show_transactions(
    ui: &mut Ui,
    style: &Style,
    density: mop_store::Density,
    sep: Separators,
    model: &Model,
    rows: &[Row],
) -> Option<TypeId> {
    let panel = ui.available_width();
    let item_width = (panel - TRANSACTIONS_DATE - TRANSACTIONS_OTHERS).max(TRANSACTIONS_ITEM_MIN);
    let columns = transaction_columns(item_width);
    let table_height = (ui.available_height() - (height::CARD_FOOTER + 1.0)).max(0.0);
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), table_height), Sense::hover());
    let response = {
        let height = row_height(density);
        let mut draw = |ui: &mut Ui, key: u64, column: &'static str| -> bool {
            let Some(trade) = at_key(&model.trades, key) else {
                return false;
            };
            match column {
                "date" => {
                    paint_cell(ui, &utc_text(trade.at), style.mute, false);
                }
                "item" => {
                    crate::table::cell_icon(ui, height, trade.type_id);
                    let (response, cut) = cut_cell(ui, &trade.item, style.text);
                    if cut {
                        response.on_hover_text(&trade.item);
                    }
                }
                "total" => {
                    let color = if trade.total > Money::ZERO {
                        style.pos
                    } else if trade.total < Money::ZERO {
                        style.text
                    } else {
                        style.mute
                    };
                    paint_cell(ui, &signed_full(trade.total, sep), color, false);
                }
                "client" => match trade.client.as_deref() {
                    Some(client) => {
                        let (response, cut) = cut_cell(ui, client, style.text);
                        if cut {
                            response.on_hover_text(client);
                        }
                    }
                    None => {
                        paint_cell(ui, fmt::MISSING, style.mute, false);
                    }
                },
                "station" => {
                    let (response, _cut) = cut_cell(ui, &trade.place_short, style.text);
                    if trade.place_full != trade.place_short {
                        response.on_hover_text(&trade.place_full);
                    }
                }
                "character" => {
                    let (response, cut) = cut_cell(ui, &trade.character, style.text);
                    if cut {
                        response.on_hover_text(&trade.character);
                    }
                }
                _ => return false,
            }
            true
        };
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                Table::new(Id::new("Wallet transactions"), &columns)
                    .no_arrows()
                    .start(BTreeSet::new(), Some((0, Direction::Descending)))
                    .show_with(ui, style, density, rows, None, &mut draw)
            },
        )
        .inner
    };
    let sold = short_text(model.sold, sep);
    let bought = short_text(model.bought, sep);
    let pairs = [
        Pair {
            label: "Sold",
            value: &sold,
            tone: ValueTone::Plain,
        },
        Pair {
            label: "Bought",
            value: &bought,
            tone: ValueTone::Plain,
        },
    ];
    frame::footer(ui, style, &pairs, None);
    response
        .clicked
        .and_then(|key| at_key(&model.trades, key).map(|trade| trade.type_id))
}

/// The Journal rows, keyed by position, with cells in the table's column order.
fn journal_rows(model: &Model, sep: Separators) -> Vec<Row> {
    let cells = |line: &model::JournalLine| {
        vec![
            date_cell(line.at),
            text_cell(&line.type_label),
            line.amount
                .map_or_else(missing_cell, |amount| signed_money_cell(amount, sep)),
            line.balance
                .map_or_else(missing_cell, |balance| unsigned_money_cell(balance, sep)),
            text_cell(&line.character),
            text_cell(&line.description),
        ]
    };
    keyed_rows(model.lines.iter().map(cells))
}

#[expect(
    clippy::too_many_lines,
    reason = "one table: its columns, rows, cell painting and footer"
)]
fn show_journal(
    ui: &mut Ui,
    style: &Style,
    density: mop_store::Density,
    sep: Separators,
    model: &Model,
    rows: &[Row],
) {
    let panel = ui.available_width();
    let description_width = (panel - JOURNAL_DATE - JOURNAL_OTHERS).max(JOURNAL_DESCRIPTION_MIN);
    let columns = vec![
        column("date", "Date", ColumnKind::Text, JOURNAL_DATE),
        column("type", "Type", ColumnKind::Text, 140.0),
        column("amount", "Amount", ColumnKind::Money, 140.0),
        column("balance", "Balance", ColumnKind::Money, 160.0),
        column("character", "Character", ColumnKind::Text, 120.0),
        column(
            "description",
            "Description",
            ColumnKind::Text,
            description_width,
        ),
    ];
    let table_height = (ui.available_height() - (height::CARD_FOOTER + 1.0)).max(0.0);
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), table_height), Sense::hover());
    {
        let mut draw = |ui: &mut Ui, key: u64, column: &'static str| -> bool {
            let Some(line) = at_key(&model.lines, key) else {
                return false;
            };
            match column {
                "date" => {
                    paint_cell(ui, &utc_text(line.at), style.mute, false);
                }
                "type" => {
                    let (response, cut) = cut_cell(ui, &line.type_label, style.text);
                    if cut {
                        response.on_hover_text(&line.type_label);
                    }
                }
                "amount" => {
                    let (text, color) = match line.amount {
                        Some(amount) if amount != Money::ZERO => {
                            let color = if amount > Money::ZERO {
                                style.pos
                            } else {
                                style.text
                            };
                            (signed_full(amount, sep), color)
                        }
                        Some(_) | None => (fmt::MISSING.to_owned(), style.mute),
                    };
                    paint_cell(ui, &text, color, false);
                }
                "balance" => match line.balance {
                    Some(balance) => {
                        let text = plain_isk(balance, sep);
                        let (response, cut) = cut_cell(ui, &text, style.text);
                        if cut {
                            response.on_hover_text(&text);
                        }
                    }
                    None => {
                        paint_cell(ui, fmt::MISSING, style.mute, false);
                    }
                },
                "character" => {
                    let (response, cut) = cut_cell(ui, &line.character, style.text);
                    if cut {
                        response.on_hover_text(&line.character);
                    }
                }
                "description" => {
                    let (response, cut) = cut_cell(ui, &line.description, style.mute);
                    if cut {
                        response.on_hover_text(&line.description);
                    }
                }
                _ => return false,
            }
            true
        };
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                Table::new(Id::new("Wallet journal"), &columns)
                    .no_arrows()
                    .start(BTreeSet::new(), Some((0, Direction::Descending)))
                    .show_with(ui, style, density, rows, None, &mut draw);
            },
        );
    }
    let income = short_text(model.income, sep);
    let expense = short_text(model.expense, sep);
    let net = short_text(model.net, sep);
    let pairs = [
        Pair {
            label: "Income",
            value: &income,
            tone: ValueTone::Plain,
        },
        Pair {
            label: "Expense",
            value: &expense,
            tone: ValueTone::Plain,
        },
        Pair {
            label: "Net change",
            value: &net,
            tone: tone_of(model.net),
        },
    ];
    frame::footer(ui, style, &pairs, None);
}

#[cfg(test)]
mod tests {
    use std::cell::Cell as Flag;
    use std::collections::BTreeSet;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::Duration;

    use egui::accesskit::Role;
    use egui::{Context, Key, vec2};
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use mop_esi::character_data::{CharacterData, Fetched, Kind as DataKind, Refreshed};
    use mop_esi::characters::{Character, Login};
    use mop_esi::error::EsiError;
    use mop_esi::http::{Http, HttpRequest, HttpResponse};
    use mop_esi::places::{NamingReport, StructureNames};
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError};
    use mop_store::Density;
    use mop_store::wallet::{JournalRow, TransactionRow};
    use tempfile::TempDir;

    use super::*;
    use crate::build::prices::Prices;
    use crate::claims::ClaimsState;
    use crate::selection::Selection;
    use crate::session::{EveAccess, PendingLogin, Saved, Session};
    use crate::table::model::{cell_values, changed_cells, sort_order};
    use crate::wallet::data::CharacterHistory;
    use crate::worker::Worker;

    const NOW: i64 = 1_800_000_000;
    const ONE_DAY: i64 = 86_400;
    const KESSA: u64 = 90_000_001;
    const TAMO: u64 = 90_000_002;
    const TYPE_A: TypeId = 1_001;
    const TYPE_B: TypeId = 1_002;
    const STATION: i64 = 60_003_760;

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

    struct TestEve {
        folder: Option<PathBuf>,
        refreshes: Arc<AtomicUsize>,
    }

    impl TestEve {
        fn new(folder: Option<PathBuf>) -> (Self, Arc<AtomicUsize>) {
            let refreshes = Arc::new(AtomicUsize::new(0));
            (
                Self {
                    folder,
                    refreshes: Arc::clone(&refreshes),
                },
                refreshes,
            )
        }
    }

    impl EveAccess for TestEve {
        fn characters(&self) -> Vec<Character> {
            Vec::new()
        }

        fn begin_login(&mut self) -> Result<PendingLogin, String> {
            Err("not in these tests".to_owned())
        }

        fn finish_login(&mut self, _code: &str) -> Result<Character, EsiError> {
            Err(EsiError::Cancelled)
        }

        fn refresh_all(
            &mut self,
            _data: &mut CharacterData,
            _now: i64,
        ) -> Vec<(DataKind, Result<Refreshed, EsiError>)> {
            self.refreshes.fetch_add(1, Ordering::SeqCst);
            Vec::new()
        }

        fn save_character(&mut self, _data: &CharacterData) -> Result<(), EsiError> {
            Ok(())
        }

        fn remove(&mut self, character_id: u64) -> Result<(), EsiError> {
            Err(EsiError::UnknownCharacter(character_id))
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

        fn keychain_warning(&self) -> Option<String> {
            None
        }

        fn jeve_folder(&self) -> Option<PathBuf> {
            self.folder.clone()
        }
    }

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).expect("an ISK amount")
    }

    fn make_shared(user_db: &Path, data_dir: PathBuf, eve: Box<dyn EveAccess>) -> Shared {
        let store = mop_store::Store::open(user_db, NOW)
            .expect("the store opens")
            .store;
        Shared {
            sde: None,
            store,
            worker: Worker::spawn(Context::default(), Box::new(NoNetwork)),
            market: Arc::new(Prices::new(Box::new(NoHttp))),
            plex_http: Arc::new(NoPlex),
            copy_notices: Arc::new(Mutex::new(Vec::new())),
            style: Style::eve_dense(),
            density: Density::Normal,
            rail_icons_only: false,
            refresh_while_open: false,
            data_dir,
            notices: Vec::new(),
            clock: Box::new(|| NOW),
            session: Session::new(eve),
            selection: Selection::default(),
            industry: mop_esi::industry::IndustryData::default(),
            claims: ClaimsState::default(),
        }
    }

    fn shared(dir: &TempDir) -> Shared {
        let (eve, _refreshes) = TestEve::new(None);
        make_shared(
            &dir.path().join("user.sqlite"),
            dir.path().to_path_buf(),
            Box::new(eve),
        )
    }

    fn login_character(id: u64, name: &str) -> Character {
        Character {
            id,
            name: name.to_owned(),
            scopes: BTreeSet::new(),
            added_at: NOW,
            login: Login::Ok,
        }
    }

    fn set_login(
        shared: &mut Shared,
        characters: Vec<Character>,
        wallets: &[(u64, Option<&str>, i64)],
    ) {
        let data = wallets
            .iter()
            .map(|(id, balance, fetched_at)| CharacterData {
                character_id: *id,
                assets: None,
                orders: None,
                jobs: None,
                wallet: balance.map(|text| Fetched {
                    data: isk(text),
                    fetched_at: *fetched_at,
                    last_modified: None,
                    expires: None,
                }),
                contracts: None,
            })
            .collect();
        shared.session.set_saved(Saved {
            characters,
            data,
            structures: StructureNames::new(),
        });
        shared.session.mark_loaded();
    }

    fn journal(
        id: i64,
        at: i64,
        ref_type: &str,
        amount: Option<&str>,
        balance: Option<&str>,
    ) -> JournalRow {
        JournalRow {
            id,
            at,
            ref_type: ref_type.to_owned(),
            ref_id: None,
            first_party_id: None,
            second_party_id: None,
            amount: amount.map(isk),
            balance: balance.map(isk),
            reason: None,
            tax: None,
            tax_receiver_id: None,
            context_id: None,
            context_id_type: None,
            description: format!("line {id}"),
        }
    }

    fn trade(
        id: i64,
        at: i64,
        type_id: TypeId,
        is_buy: bool,
        quantity: u32,
        price: &str,
        client: i64,
    ) -> TransactionRow {
        TransactionRow {
            transaction_id: id,
            at,
            client_id: client,
            is_buy,
            is_personal: true,
            journal_ref_id: 0,
            location_id: STATION,
            quantity,
            type_id,
            unit_price: isk(price),
        }
    }

    fn save_rows(shared: &mut Shared, id: u64, journals: &[JournalRow], trades: &[TransactionRow]) {
        shared
            .store
            .save_journal(id, NOW, journals)
            .expect("the journal saves");
        shared
            .store
            .save_transactions(id, NOW, trades)
            .expect("the transactions save");
    }

    struct Bench {
        shared: Shared,
        page: WalletPage,
    }

    fn page_harness(shared: Shared) -> Harness<'static, Bench> {
        page_harness_showing(shared, Rc::new(Flag::new(true)))
    }

    fn page_harness_showing(shared: Shared, showing: Rc<Flag<bool>>) -> Harness<'static, Bench> {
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
                    let ctx = ui.ctx().clone();
                    characters::tick(&mut state.shared, &ctx);
                    if showing.get() {
                        show(ui, &mut state.shared, &mut state.page);
                    }
                },
                Bench {
                    shared,
                    page: WalletPage::default(),
                },
            );
        harness.run_steps(2);
        harness
    }

    fn settled(harness: &Harness<'_, Bench>) -> bool {
        let page = &harness.state().page;
        page.history_rx.is_none()
            && page.parties_rx.is_none()
            && page.history.is_some()
            && page.model.is_some()
            && page.summary_key.is_some()
            && page.totals_key.is_some()
            && page.parties_asked == Some(page.history_seq)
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

    fn settle(harness: &mut Harness<'_, Bench>) {
        until(harness, "the wallet history", settled);
    }

    fn count(harness: &Harness<'_, Bench>, label: &str) -> usize {
        harness.query_all_by_label(label).count()
    }

    fn shown(harness: &Harness<'_, Bench>, label: &str) -> bool {
        harness.query_all_by_label(label).next().is_some()
    }

    #[test]
    fn the_three_tabs_show_their_exact_footers() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let mut shared = shared(&dir);
        set_login(
            &mut shared,
            vec![login_character(KESSA, "Kessa Dorn")],
            &[(KESSA, Some("5,000,000.00"), NOW - 240)],
        );
        let journals = [
            journal(
                1,
                NOW - 100,
                "market_transaction",
                Some("1,000,000.00"),
                None,
            ),
            journal(2, NOW - 101, "transaction_tax", Some("-40,000.00"), None),
            journal(3, NOW - 102, "brokers_fee", Some("-6,000.00"), None),
            journal(4, NOW - 103, "bounty_prizes", Some("200,000.00"), None),
            journal(5, NOW - 104, "market_escrow", Some("-10,000.00"), None),
            journal(6, NOW - 105, "industry_job_tax", Some("-4,000.00"), None),
            journal(7, NOW - 106, "insurance", Some("-5,000.00"), None),
        ];
        let trades = [
            trade(101, NOW - 200, TYPE_A, false, 5, "200,000.00", 5_001),
            trade(102, NOW - 300, TYPE_A, true, 2, "100,000.00", 5_002),
        ];
        save_rows(&mut shared, KESSA, &journals, &trades);
        let mut harness = page_harness(shared);
        settle(&mut harness);

        // Ledger: net change 1,135,000.00; fees 46,000.00; 4.6% of sales; one day's average 1.1M.
        assert!(shown(&harness, "Type"));
        assert!(shown(&harness, "Entries"));
        assert!(shown(&harness, "30 days"));
        assert!(shown(&harness, "Prior 30 days"));
        assert!(shown(&harness, "Change"));
        assert_eq!(count(&harness, "1.1M"), 2, "Net change and Net/day");
        assert_eq!(count(&harness, "46,000"), 1, "Fees and tax");
        assert_eq!(count(&harness, "4.6%"), 1, "Of sales");
        assert_eq!(count(&harness, "+1,000,000.00"), 1, "Sales current");

        harness.get_by_label("Transactions").click();
        harness.run_steps(3);
        assert_eq!(count(&harness, "1M"), 1, "Sold");
        assert_eq!(count(&harness, "200,000"), 1, "Bought");
        assert!(shown(&harness, "All 2"));
        assert!(shown(&harness, "Sold 1"));
        assert!(shown(&harness, "Bought 1"));
        assert_eq!(count(&harness, "+1,000,000.00"), 1);
        assert_eq!(count(&harness, "−200,000.00"), 1);

        harness.get_by_label("Journal").click();
        harness.run_steps(3);
        assert_eq!(count(&harness, "1.2M"), 1, "Income");
        assert_eq!(count(&harness, "65,000"), 1, "Expense");
        assert_eq!(count(&harness, "1.1M"), 1, "Net change");
        assert!(shown(&harness, "All 7"));
        assert!(shown(&harness, "Income 2"));
        assert!(shown(&harness, "Expense 5"));
        assert!(shown(&harness, "Type All"));
    }

    fn two_character_data(shared: &mut Shared) {
        set_login(
            shared,
            vec![
                login_character(KESSA, "Kessa Dorn"),
                login_character(TAMO, "Tamo Rhul"),
            ],
            &[
                (KESSA, Some("1,410,000,000.00"), NOW - 60),
                (TAMO, Some("428,200,000.00"), NOW - 120),
            ],
        );
        let kessa_journal = [journal(
            1,
            NOW - 100,
            "market_transaction",
            Some("100,000.00"),
            Some("1,410,100,000.00"),
        )];
        let kessa_trades = [trade(101, NOW - 200, TYPE_A, false, 1, "100,000.00", 5_001)];
        save_rows(shared, KESSA, &kessa_journal, &kessa_trades);
        let tamo_journal = [journal(
            2,
            NOW - 110,
            "bounty_prizes",
            Some("50,000.00"),
            Some("428,250,000.00"),
        )];
        let tamo_trades = [trade(102, NOW - 400, TYPE_B, true, 1, "20,000.00", 5_002)];
        save_rows(shared, TAMO, &tamo_journal, &tamo_trades);
    }

    #[test]
    fn picking_one_character_changes_ledger_balance_trades_and_lines_and_survives_a_restart() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let mut shared = shared(&dir);
        two_character_data(&mut shared);
        let mut harness = page_harness(shared);
        settle(&mut harness);

        assert!(shown(&harness, "All characters"));
        assert_eq!(count(&harness, "1.84B"), 1, "both balances");
        assert_eq!(count(&harness, "+150,000.00"), 1, "both net changes");
        assert_eq!(
            count(&harness, "150,000"),
            2,
            "ledger footer net change and net/day"
        );

        harness.get_by_label("Characters All").click();
        harness.run_steps(2);
        harness
            .get_by_role_and_label(Role::CheckBox, "Tamo Rhul")
            .click();
        harness.run_steps(2);
        harness.key_press(Key::Escape);
        harness.run_steps(3);

        assert!(shown(&harness, "Characters 1/2"));
        assert_eq!(count(&harness, "Kessa Dorn"), 1, "the setup card's name");
        assert!(!shown(&harness, "All characters"));
        assert_eq!(count(&harness, "1.41B"), 1, "Kessa's balance");
        assert!(!shown(&harness, "1.84B"));
        assert_eq!(
            count(&harness, "+100,000.00"),
            2,
            "Kessa's sale and net change rows"
        );
        assert!(!shown(&harness, "+150,000.00"));
        assert!(!shown(&harness, "+50,000.00"));
        assert_eq!(
            count(&harness, "100,000"),
            2,
            "Kessa's net change and net/day"
        );

        harness.get_by_label("Transactions").click();
        harness.run_steps(3);
        assert_eq!(count(&harness, "type 1001"), 1);
        assert!(!shown(&harness, "type 1002"));
        assert_eq!(count(&harness, "0"), 1, "Bought footer");

        harness.get_by_label("Journal").click();
        harness.run_steps(3);
        assert_eq!(count(&harness, "line 1"), 1);
        assert!(!shown(&harness, "line 2"));
        assert_eq!(count(&harness, "0"), 1, "Expense footer");
        assert_eq!(count(&harness, "100,000"), 2, "Income and Net change");

        let saved = harness
            .state_mut()
            .shared
            .store
            .setting("wallet.characters")
            .expect("the setting reads");
        assert_eq!(saved, Some(KESSA.to_string()));
        drop(harness);

        let (eve, _refreshes) = TestEve::new(None);
        let mut restarted = make_shared(
            &dir.path().join("user.sqlite"),
            dir.path().to_path_buf(),
            Box::new(eve),
        );
        two_character_data(&mut restarted);
        let mut harness = page_harness(restarted);
        settle(&mut harness);
        assert!(shown(&harness, "Characters 1/2"));
        assert_eq!(count(&harness, "Kessa Dorn"), 1);
        assert_eq!(count(&harness, "1.41B"), 1);
        assert_eq!(count(&harness, "100,000"), 2);
    }

    #[test]
    fn changing_the_period_changes_the_trades_and_saves_the_period() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let mut shared = shared(&dir);
        set_login(
            &mut shared,
            vec![login_character(KESSA, "Kessa Dorn")],
            &[(KESSA, None, NOW)],
        );
        let trades = [
            trade(101, NOW - 10, TYPE_A, false, 1, "100,000.00", 5_001),
            trade(
                102,
                NOW - 2 * ONE_DAY,
                TYPE_A,
                false,
                1,
                "500,000.00",
                5_001,
            ),
        ];
        save_rows(&mut shared, KESSA, &[], &trades);
        let mut harness = page_harness(shared);
        settle(&mut harness);
        harness.get_by_label("Transactions").click();
        harness.run_steps(3);
        assert_eq!(count(&harness, "600,000"), 1, "both sales in 30 days");
        assert!(shown(&harness, "Sold 2"));

        harness.get_by_label("Period 30 days").click();
        harness.run_steps(2);
        assert!(shown(&harness, "24 hours"));
        harness.get_by_label("24 hours").click();
        harness.run_steps(3);
        assert!(shown(&harness, "Period 24 hours"));
        assert_eq!(count(&harness, "100,000"), 1, "the sale in 24 hours");
        assert!(!shown(&harness, "600,000"));
        assert!(shown(&harness, "Sold 1"));
        let saved = harness
            .state_mut()
            .shared
            .store
            .setting("wallet.period")
            .expect("the setting reads");
        assert_eq!(saved, Some("24h".to_owned()));

        harness.get_by_label("Ledger").click();
        harness.run_steps(2);
        assert!(shown(&harness, "Prior 24 hours"));
        harness.get_by_label("Period 24 hours").click();
        harness.run_steps(2);
        harness.get_by_role_and_label(Role::Button, "All").click();
        harness.run_steps(3);
        assert!(shown(&harness, "Period All"));
        assert!(!shown(&harness, "Prior 24 hours"));
        assert!(!shown(&harness, "Change"));
    }

    #[test]
    fn ten_still_frames_build_the_model_once_and_write_nothing() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let mut shared = shared(&dir);
        two_character_data(&mut shared);
        let mut harness = page_harness(shared);
        settle(&mut harness);
        let builds = harness.state().page.builds;
        let revision = harness.state().shared.store.revision();
        let history_seq = harness.state().page.history_seq;
        let names_seq = harness.state().page.names_seq;
        let summary_reads = harness.state().page.summary_reads;
        let history_reads = harness.state().page.history_reads;
        let party_reads = harness.state().page.party_reads;

        harness.run_steps(10);

        let page = &harness.state().page;
        assert_eq!(page.builds, builds, "the model is not built again");
        assert_eq!(page.history_seq, history_seq);
        assert_eq!(page.names_seq, names_seq);
        assert_eq!(page.summary_reads, summary_reads, "no summary read starts");
        assert_eq!(page.history_reads, history_reads, "no history read starts");
        assert_eq!(page.party_reads, party_reads, "no name read starts");
        assert!(page.history_rx.is_none());
        assert!(page.parties_rx.is_none());
        assert_eq!(
            harness.state().shared.store.revision(),
            revision,
            "still frames write nothing to the store"
        );
    }

    fn jeve_folder(dir: &TempDir) -> PathBuf {
        let folder = dir.path().join("jeve");
        std::fs::create_dir_all(&folder).expect("the jeve folder");
        let connection = rusqlite::Connection::open(folder.join("#Default.db")).expect("the file");
        connection
            .execute_batch(
                "CREATE TABLE owners (accountid TEXT, ownerid INTEGER, scopes TEXT);\
                 INSERT INTO owners (accountid, ownerid, scopes) VALUES ('j1', 90000001, '');",
            )
            .expect("the owners table");
        folder
    }

    /// A jEve profile with owners and wallet tables, holding Kessa's bounty and sale.
    fn jeve_wallet_folder(dir: &TempDir, extra: &str) -> PathBuf {
        let folder = jeve_folder(dir);
        let connection = rusqlite::Connection::open(folder.join("#Default.db")).expect("database");
        let at = NOW;
        connection
            .execute_batch(&format!(
                "CREATE TABLE journals (accountid TEXT, amount REAL, balance REAL, contextid INTEGER, \
                 contexttype TEXT, contexttypestring TEXT, date INTEGER, description TEXT, \
                 ownerid1 INTEGER, ownerid2 INTEGER, reason TEXT, refid INTEGER, reftypeid INTEGER, \
                 reftypestring TEXT, taxamount REAL, taxreceiverid INTEGER, accountkey INTEGER);\
                 CREATE TABLE transactions (accountid TEXT, transactiondatetime INTEGER, \
                 transactionid INTEGER, quantity INTEGER, typeid INTEGER, price REAL, clientid INTEGER, \
                 stationid INTEGER, transactiontype TEXT, transactionfor TEXT, \
                 journaltransactionid INTEGER, clienttypeid INTEGER, accountkey INTEGER);\
                 INSERT INTO journals (accountid, refid, date, reftypestring, amount, balance, \
                 ownerid1, ownerid2, reason, taxamount, taxreceiverid, contextid, contexttypestring, \
                 description) VALUES\
                  ('j1', 9001, {bounty_at}, 'bounty_prizes', 250000.0, 50000000.0, 90000001, 90000002, \
                   'a bounty', NULL, NULL, 0, 'character_id', 'A bounty'),\
                  ('j1', 9002, {sale_at}, 'market_transaction', 1250000.0, 51250000.0, 90000001, \
                   90000002, NULL, 12500.0, 1000125, 7001, 'market_transaction_id', \
                   'Sold Tritanium');\
                 INSERT INTO transactions (accountid, transactiondatetime, transactionid, quantity, \
                 typeid, price, clientid, stationid, transactiontype, transactionfor, \
                 journaltransactionid, clienttypeid, accountkey) VALUES\
                  ('j1', {sale_at}, 7001, 100, 34, 12500.0, 90000002, 60003760, 'sell', \
                   'personal', 9002, 2, 0);\
                 {extra}",
                bounty_at = (at - 3_600) * 1_000,
                sale_at = (at - 1_800) * 1_000,
            ))
            .expect("wallet fixture builds");
        drop(connection);
        folder
    }

    fn saved_stamp(path: &Path) -> (u64, u128) {
        let metadata = std::fs::metadata(path).expect("metadata");
        let modified = metadata
            .modified()
            .expect("modified")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after the epoch")
            .as_nanos();
        (metadata.len(), modified)
    }

    #[test]
    fn the_import_button_shows_only_when_ready_and_returns_when_the_file_changes() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let folder = jeve_wallet_folder(&dir, "");
        let file = folder.join("#Default.db");
        let (eve, _refreshes) = TestEve::new(Some(folder));
        let mut shared = make_shared(
            &dir.path().join("user.sqlite"),
            dir.path().to_path_buf(),
            Box::new(eve),
        );
        // A saved path without size and time counts as not imported.
        shared
            .store
            .set_setting("jeve.wallet_imported", &file.display().to_string())
            .expect("the old setting saves");
        set_login(
            &mut shared,
            vec![login_character(KESSA, "Kessa Dorn")],
            &[(KESSA, Some("1,000,000.00"), NOW - 240)],
        );
        let showing = Rc::new(Flag::new(true));
        let mut harness = page_harness_showing(shared, Rc::clone(&showing));
        until(&mut harness, "the jEve import button", |h| {
            shown(h, "Import jEve history")
        });
        assert!(!shown(&harness, "Importing…"));
        let (size, modified) = saved_stamp(&file);
        harness.get_by_label("Import jEve history").click();
        until(&mut harness, "the import to finish", |h| {
            !shown(h, "Import jEve history") && !shown(h, "Importing…")
        });
        assert!(!shown(&harness, "Import jEve history"));
        assert_eq!(characters::wallet_imports(&harness.ctx), 1);
        let saved = harness
            .state_mut()
            .shared
            .store
            .setting("jeve.wallet_imported")
            .expect("the setting reads");
        assert_eq!(saved, Some(format!("{size} {modified} {}", file.display())));
        let notices = &harness.state().shared.notices;
        assert!(
            notices
                .iter()
                .any(|notice| notice.text.starts_with("Imported jEve's wallet history")),
            "the import notice is shown"
        );
        until(&mut harness, "the imported rows in the ledger", |h| {
            shown(h, "+1,250,000.00") && shown(h, "+250,000.00")
        });

        // The same file and stamp keep the button away; a changed file brings it back when the
        // page is opened again.
        harness.run_steps(5);
        assert!(!shown(&harness, "Import jEve history"));
        let connection = rusqlite::Connection::open(&file).expect("the wallet file");
        connection
            .execute_batch(
                "INSERT INTO journals (accountid, refid, date, reftypestring, amount, balance) \
                 VALUES ('j1', 9100, 1700000000000, 'bounty_prizes', 10.0, 10.0);",
            )
            .expect("the file changes");
        drop(connection);
        showing.set(false);
        harness.run_steps(2);
        showing.set(true);
        harness.run_steps(2);
        until(&mut harness, "the import button again", |h| {
            shown(h, "Import jEve history")
        });
    }

    #[test]
    fn a_file_with_no_wallet_rows_is_not_marked_as_imported() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let folder = jeve_folder(&dir);
        let (eve, _refreshes) = TestEve::new(Some(folder));
        let mut shared = make_shared(
            &dir.path().join("user.sqlite"),
            dir.path().to_path_buf(),
            Box::new(eve),
        );
        set_login(
            &mut shared,
            vec![login_character(KESSA, "Kessa Dorn")],
            &[(KESSA, Some("1,000,000.00"), NOW - 240)],
        );
        let mut harness = page_harness(shared);
        until(&mut harness, "the jEve import button", |h| {
            shown(h, "Import jEve history")
        });
        harness.get_by_label("Import jEve history").click();
        until(&mut harness, "the empty import to finish", |h| {
            characters::wallet_imports(&h.ctx) == 1
        });
        harness.run_steps(3);
        assert!(shown(&harness, "Import jEve history"));
        assert_eq!(characters::wallet_imports(&harness.ctx), 1);
        assert_eq!(
            harness
                .state_mut()
                .shared
                .store
                .setting("jeve.wallet_imported")
                .expect("the setting reads"),
            None
        );
    }

    #[test]
    fn a_failed_import_counts_as_finished_and_is_not_marked() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let folder = jeve_wallet_folder(
            &dir,
            "INSERT INTO journals (accountid, refid, date, reftypestring, amount) \
             VALUES ('j1', 9003, 1700000200000, 'market_transaction', 1e300);",
        );
        let (eve, _refreshes) = TestEve::new(Some(folder));
        let mut shared = make_shared(
            &dir.path().join("user.sqlite"),
            dir.path().to_path_buf(),
            Box::new(eve),
        );
        set_login(
            &mut shared,
            vec![login_character(KESSA, "Kessa Dorn")],
            &[(KESSA, Some("1,000,000.00"), NOW - 240)],
        );
        let mut harness = page_harness(shared);
        until(&mut harness, "the jEve import button", |h| {
            shown(h, "Import jEve history")
        });
        harness.get_by_label("Import jEve history").click();
        until(&mut harness, "the failed import", |h| {
            h.state().shared.notices.iter().any(|notice| {
                notice
                    .text
                    .starts_with("Could not import jEve's wallet history: ")
            })
        });
        assert_eq!(characters::wallet_imports(&harness.ctx), 1);
        harness.run_steps(3);
        assert!(shown(&harness, "Import jEve history"));
        assert_eq!(
            harness
                .state_mut()
                .shared
                .store
                .setting("jeve.wallet_imported")
                .expect("the setting reads"),
            None
        );
    }

    #[test]
    fn the_pages_own_setting_saves_do_not_read_the_summary_again() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let mut shared = shared(&dir);
        two_character_data(&mut shared);
        let mut harness = page_harness(shared);
        settle(&mut harness);
        let reads = harness.state().page.summary_reads;

        harness.get_by_label("Characters All").click();
        harness.run_steps(2);
        harness
            .get_by_role_and_label(Role::CheckBox, "Tamo Rhul")
            .click();
        harness.run_steps(3);
        harness.key_press(Key::Escape);
        harness.run_steps(3);
        assert!(shown(&harness, "Characters 1/2"));
        assert_eq!(
            harness.state().page.summary_reads,
            reads,
            "ticking a character reads nothing again"
        );

        harness.get_by_label("Period 30 days").click();
        harness.run_steps(2);
        harness.get_by_label("24 hours").click();
        harness.run_steps(3);
        assert!(shown(&harness, "Period 24 hours"));
        assert_eq!(
            harness.state().page.summary_reads,
            reads,
            "changing the period reads nothing again"
        );

        harness
            .state_mut()
            .shared
            .store
            .add_record(&mop_core::net_worth::Record {
                character: mop_core::net_worth::CharacterKey::Id(KESSA),
                at: NOW,
                snapshot: mop_core::net_worth::Snapshot::Removed,
            })
            .expect("the net worth record is written");
        until(&mut harness, "the new summary read", |h| {
            h.state().page.summary_reads == reads + 1
        });
    }

    #[test]
    fn new_history_keeps_client_names_and_an_older_answer_is_added() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let mut cx = shared(&dir);
        let mut page = WalletPage::default();
        page.parties.insert(5_001, "Varr Oksaen".to_owned());
        page.history_seq = 4;
        page.parties_asked = Some(4);

        let (tx, rx) = mpsc::channel();
        tx.send(Ok(History {
            characters: Vec::new(),
        }))
        .expect("the new history");
        page.history_rx = Some(rx);
        drain_history(&mut page, &mut cx);
        assert_eq!(
            page.parties.get(&5_001).map(String::as_str),
            Some("Varr Oksaen"),
            "a new history does not blank out the names held"
        );
        assert_eq!(page.history_seq, 5);
        assert_eq!(page.parties_asked, None);

        let (tx, rx) = mpsc::channel();
        tx.send(Ok(PartyAnswer {
            names: BTreeMap::from([(5_009, "Late Client".to_owned())]),
            due_left: false,
            learned: true,
            failed: false,
        }))
        .expect("the older answer");
        page.parties_rx = Some((4, rx));
        let names_seq = page.names_seq;
        drain_parties(&mut page);
        assert_eq!(
            page.parties.get(&5_001).map(String::as_str),
            Some("Varr Oksaen")
        );
        assert_eq!(
            page.parties.get(&5_009).map(String::as_str),
            Some("Late Client"),
            "an answer for an older history is accepted"
        );
        assert_eq!(page.names_seq, names_seq + 1);
    }

    #[test]
    fn a_name_answer_continues_only_after_learning_without_failure() {
        let mut page = WalletPage::default();
        page.parties_asked = Some(page.history_seq);

        let answer = |due_left, learned, failed| {
            let (tx, rx) = mpsc::channel();
            tx.send(Ok(PartyAnswer {
                names: BTreeMap::new(),
                due_left,
                learned,
                failed,
            }))
            .expect("the answer");
            (tx, rx)
        };

        let (_tx, rx) = answer(true, true, true);
        page.parties_rx = Some((page.history_seq, rx));
        drain_parties(&mut page);
        assert_eq!(page.parties_asked, Some(page.history_seq));

        let (_tx, rx) = answer(true, false, false);
        page.parties_rx = Some((page.history_seq, rx));
        drain_parties(&mut page);
        assert_eq!(page.parties_asked, Some(page.history_seq));

        let (_tx, rx) = answer(false, true, false);
        page.parties_rx = Some((page.history_seq, rx));
        drain_parties(&mut page);
        assert_eq!(page.parties_asked, Some(page.history_seq));

        let (_tx, rx) = answer(true, true, false);
        page.parties_rx = Some((page.history_seq, rx));
        drain_parties(&mut page);
        assert_eq!(page.parties_asked, None);
    }

    fn drawn_texts(harness: &Harness<'_, Bench>) -> Vec<String> {
        fn collect(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, out);
                    }
                }
                egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
                egui::Shape::Noop
                | egui::Shape::Circle(_)
                | egui::Shape::Ellipse(_)
                | egui::Shape::LineSegment { .. }
                | egui::Shape::Path(_)
                | egui::Shape::Rect(_)
                | egui::Shape::Mesh(_)
                | egui::Shape::QuadraticBezier(_)
                | egui::Shape::CubicBezier(_)
                | egui::Shape::Callback(_) => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &harness.output().shapes {
            collect(&clipped.shape, &mut out);
        }
        out
    }

    #[test]
    fn an_open_list_closes_when_the_page_was_left() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let mut shared = shared(&dir);
        two_character_data(&mut shared);
        let showing = Rc::new(Flag::new(true));
        let mut harness = page_harness_showing(shared, Rc::clone(&showing));
        settle(&mut harness);

        harness.get_by_label("Period 30 days").click();
        harness.run_steps(2);
        assert!(shown(&harness, "24 hours"));
        showing.set(false);
        harness.run_steps(2);
        showing.set(true);
        harness.run_steps(2);
        assert!(!shown(&harness, "24 hours"), "the Period list closed");
        assert!(shown(&harness, "Period 30 days"));

        harness.get_by_label("Journal").click();
        harness.run_steps(3);
        harness.get_by_label("Type All").click();
        harness.run_steps(2);
        assert!(shown(&harness, "Sales"));
        showing.set(false);
        harness.run_steps(2);
        showing.set(true);
        harness.run_steps(2);
        assert!(!shown(&harness, "Sales"), "the Type list closed");
        assert!(shown(&harness, "Type All"));
    }

    #[test]
    fn the_purchases_row_and_its_entries_explain_the_missing_journal_line() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let mut shared = shared(&dir);
        set_login(
            &mut shared,
            vec![login_character(KESSA, "Kessa Dorn")],
            &[(KESSA, Some("1,000,000.00"), NOW - 240)],
        );
        let journals = [journal(
            1,
            NOW - 100,
            "bounty_prizes",
            Some("50,000.00"),
            None,
        )];
        let trades = [trade(101, NOW - 50, TYPE_A, true, 1, "20,000.00", 5_001)];
        save_rows(&mut shared, KESSA, &journals, &trades);
        let mut harness = page_harness(shared);
        settle(&mut harness);

        let purchases = harness.get_by_label("Purchases");
        let row_y = purchases.rect().center().y;
        purchases.hover();
        harness.run_steps(40);
        assert!(
            drawn_texts(&harness)
                .iter()
                .any(|text| text == PURCHASES_HOVER),
            "the name shows why the row has no journal line"
        );

        harness.remove_cursor();
        harness.run_steps(2);
        let entries = harness
            .query_all_by_label("1")
            .find(|node| (node.rect().center().y - row_y).abs() < 2.0)
            .expect("the Purchases entries cell");
        entries.hover();
        harness.run_steps(40);
        assert!(
            drawn_texts(&harness)
                .iter()
                .any(|text| text == PURCHASES_HOVER),
            "the entries cell shows why the row has no journal line"
        );
    }

    #[test]
    fn a_missing_prior_cell_shows_the_late_reason() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let mut shared = shared(&dir);
        two_character_data(&mut shared);
        let mut harness = page_harness(shared);
        settle(&mut harness);
        let late = harness
            .state()
            .page
            .model
            .as_ref()
            .and_then(|model| model.late.clone())
            .expect("a late reason");
        let sales = harness.get_by_label("Sales");
        let row_y = sales.rect().center().y;
        let prior = harness
            .query_all_by_label(fmt::MISSING)
            .find(|node| {
                (node.rect().center().y - row_y).abs() < 2.0
                    && node.rect().left() > sales.rect().right()
            })
            .expect("a missing prior or change cell");
        prior.hover();
        harness.run_steps(40);
        assert!(
            drawn_texts(&harness).iter().any(|text| text == &late),
            "the missing cell shows the late reason"
        );
    }

    #[test]
    fn a_current_period_cell_shows_the_partial_reason_when_one_is_held() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let mut shared = shared(&dir);
        set_login(
            &mut shared,
            vec![login_character(KESSA, "Kessa Dorn")],
            &[(KESSA, Some("1,000,000.00"), NOW - 240)],
        );
        shared
            .store
            .import_journal(
                KESSA,
                &[journal(
                    1,
                    NOW - 3_600,
                    "market_transaction",
                    Some("125,000.00"),
                    None,
                )],
            )
            .expect("the imported journal line");
        let mut harness = page_harness(shared);
        settle(&mut harness);
        let partial = harness
            .state()
            .page
            .model
            .as_ref()
            .and_then(|model| model.partial.clone())
            .expect("a partial reason");
        let current = harness
            .query_all_by_label("+125,000.00")
            .next()
            .expect("a current period cell");
        current.hover();
        harness.run_steps(40);
        assert!(
            drawn_texts(&harness).iter().any(|text| text == &partial),
            "the current cell shows the partial reason"
        );
    }

    #[test]
    fn with_no_characters_the_page_offers_to_add_one() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let (eve, _refreshes) = TestEve::new(None);
        let shared = make_shared(
            &dir.path().join("user.sqlite"),
            dir.path().to_path_buf(),
            Box::new(eve),
        );
        let mut harness = page_harness(shared);
        harness.run_steps(2);
        assert!(shown(&harness, "No characters yet."));
        assert!(shown(&harness, "Add character"));
        assert!(!shown(&harness, "No wallet history yet."));
        harness.get_by_label("Add character").click();
        harness.run_steps(2);
        assert_eq!(empty::take(&harness.ctx), Some(Page::Characters));
    }

    #[test]
    fn with_no_history_the_page_offers_to_update() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let (eve, refreshes) = TestEve::new(None);
        let mut shared = make_shared(
            &dir.path().join("user.sqlite"),
            dir.path().to_path_buf(),
            Box::new(eve),
        );
        set_login(
            &mut shared,
            vec![login_character(KESSA, "Kessa Dorn")],
            &[(KESSA, Some("1,000,000.00"), NOW - 240)],
        );
        let mut harness = page_harness(shared);
        settle(&mut harness);
        assert!(shown(&harness, "No wallet history yet."));
        assert_eq!(count(&harness, "Update"), 2, "header and empty card");
        let before = refreshes.load(Ordering::SeqCst);
        harness
            .get_all_by_label("Update")
            .last()
            .expect("an Update button")
            .click();
        until(&mut harness, "the update to start", |_| {
            refreshes.load(Ordering::SeqCst) > before
        });
    }

    #[test]
    fn retry_after_a_failed_read_loads_the_rows() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let good = dir.path().join("good");
        std::fs::create_dir_all(&good).expect("the good folder");
        let bad = dir.path().join("bad");
        std::fs::create_dir_all(bad.join("user.sqlite")).expect("the bad folder");
        let (eve, _refreshes) = TestEve::new(None);
        let mut shared = make_shared(&good.join("user.sqlite"), bad, Box::new(eve));
        set_login(
            &mut shared,
            vec![login_character(KESSA, "Kessa Dorn")],
            &[(KESSA, Some("1,000,000.00"), NOW - 240)],
        );
        let journals = [journal(
            1,
            NOW - 100,
            "market_transaction",
            Some("100,000.00"),
            None,
        )];
        save_rows(&mut shared, KESSA, &journals, &[]);
        let mut harness = page_harness(shared);
        until(&mut harness, "the failed read", |h| {
            shown(h, "Wallet history failed to load.")
        });
        assert!(shown(&harness, "Retry"));
        assert!(!shown(&harness, "100,000"));

        harness.state_mut().shared.data_dir = good;
        harness.get_by_label("Retry").click();
        settle(&mut harness);
        assert!(!shown(&harness, "Wallet history failed to load."));
        assert_eq!(
            count(&harness, "100,000"),
            2,
            "ledger footer net change and net/day"
        );
        assert_eq!(
            count(&harness, "+100,000.00"),
            2,
            "the Sales and net change rows"
        );
    }

    #[test]
    fn filters_change_the_rows_and_an_empty_filter_keeps_the_header() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let mut shared = shared(&dir);
        set_login(
            &mut shared,
            vec![login_character(KESSA, "Kessa Dorn")],
            &[(KESSA, Some("5,000,000.00"), NOW - 240)],
        );
        let journals = [
            journal(1, NOW - 100, "market_transaction", Some("100,000.00"), None),
            journal(2, NOW - 101, "bounty_prizes", Some("50,000.00"), None),
        ];
        let trades = [trade(101, NOW - 200, TYPE_A, false, 1, "30,000.00", 5_001)];
        save_rows(&mut shared, KESSA, &journals, &trades);
        let mut harness = page_harness(shared);
        settle(&mut harness);

        harness.get_by_label("Transactions").click();
        harness.run_steps(3);
        assert!(shown(&harness, "All 1"));
        assert!(shown(&harness, "Sold 1"));
        assert!(shown(&harness, "Bought 0"));
        harness
            .get_by_role_and_label(Role::Button, "Bought 0")
            .click();
        harness.run_steps(3);
        assert!(shown(&harness, "Nothing in this period."));
        assert!(shown(&harness, "Sold 1"));
        assert!(!shown(&harness, "type 1001"));
        harness
            .get_by_role_and_label(Role::Button, "Sold 1")
            .click();
        harness.run_steps(3);
        assert!(!shown(&harness, "Nothing in this period."));
        assert_eq!(count(&harness, "30,000"), 1, "Sold footer");
        assert!(shown(&harness, "type 1001"));

        harness.get_by_label("Journal").click();
        harness.run_steps(3);
        harness.get_by_label("Type All").click();
        harness.run_steps(2);
        harness
            .get_by_role_and_label(Role::Button, "Bounties")
            .click();
        harness.run_steps(3);
        assert!(shown(&harness, "Type Bounties"));
        assert!(shown(&harness, "All 1"));
        assert!(shown(&harness, "Income 1"));
        assert!(shown(&harness, "Expense 0"));
        assert_eq!(
            count(&harness, "50,000"),
            2,
            "Income and Net change footers"
        );
        harness
            .get_by_role_and_label(Role::Button, "Expense 0")
            .click();
        harness.run_steps(3);
        assert!(shown(&harness, "Nothing in this period."));
        assert!(shown(&harness, "Type Bounties"));
        assert!(shown(&harness, "Income 1"));
    }

    /// Three lines in one minute, so only their seconds tell them apart.
    fn three_lines(flow: Flow) -> Model {
        let mut kessa = CharacterHistory {
            id: 101,
            name: "Kessa Dorn".to_owned(),
            journal: Vec::new(),
            fetched_at: None,
            transactions: Vec::new(),
            placements: Vec::new(),
        };
        for (id, at, amount) in [
            (1, 1_020, "-58,806.00"),
            (2, 1_021, "5,445,000.00"),
            (3, 1_022, "-183,496.50"),
        ] {
            kessa.journal.push(JournalRow {
                id,
                at,
                ref_type: "insurance".to_owned(),
                ref_id: None,
                first_party_id: None,
                second_party_id: None,
                amount: Some(isk(amount)),
                balance: Some(isk("1,000.00")),
                reason: None,
                tax: None,
                tax_receiver_id: None,
                context_id: None,
                context_id_type: None,
                description: format!("line {id}"),
            });
        }
        let history = History {
            characters: vec![kessa],
        };
        model::build(&Input {
            history: &history,
            pick: &Pick::All,
            period: Period::All,
            now: 2_000,
            items: &BTreeMap::new(),
            places: &BTreeMap::new(),
            hubs: &BTreeMap::new(),
            balances: &BTreeMap::new(),
            parties: &BTreeMap::new(),
            side: Side::All,
            flow,
            kind: None,
            sep: Separators::CommaDot,
        })
        .expect("a model")
    }

    #[test]
    fn journal_rows_sort_by_amount_and_by_the_second() {
        let rows = journal_rows(&three_lines(Flow::All), Separators::CommaDot);
        let shown = |column, direction| -> Vec<String> {
            sort_order(&rows, Some(column), direction)
                .into_iter()
                .map(|at| rows[at].cells[2].text.clone())
                .collect()
        };
        assert_eq!(
            shown(2, Direction::Descending),
            ["+5,445,000.00", "−58,806.00", "−183,496.50"]
        );
        assert_eq!(
            shown(2, Direction::Ascending),
            ["−183,496.50", "−58,806.00", "+5,445,000.00"]
        );
        assert_eq!(
            shown(0, Direction::Descending),
            ["−183,496.50", "+5,445,000.00", "−58,806.00"]
        );
    }

    #[test]
    fn a_filter_change_marks_no_cell_as_changed() {
        let before = journal_rows(&three_lines(Flow::All), Separators::CommaDot);
        let after = journal_rows(&three_lines(Flow::Income), Separators::CommaDot);
        assert_eq!(after.len(), 1);
        assert_ne!(before[0], after[0]);
        assert!(changed_cells(&after, &cell_values(&before)).is_empty());
    }
}
