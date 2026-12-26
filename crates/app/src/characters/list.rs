//! The Characters card: the login characters, the account each one belongs to, how old each kind
//! of their data is, and the buttons that fetch, log in again and remove.

use std::collections::BTreeMap;

use egui::{
    Align, Area, Button, Color32, Context, Id, Key, Label, Layout, Order, Rect, RichText, Sense,
    TextEdit, Ui, pos2, vec2,
};
use mop_esi::character_data::{CharacterData, Fetched, Kind};
use mop_esi::characters::{Character, Login};
use mop_esi::permissions as scopes;
use mop_store::net_worth::Account;
use mop_store::{Density, StoreError};

use super::Inner;
use super::short_names;
use crate::Shared;
use crate::build::prices::age_text;
use crate::images::{self, Picture};
use crate::kit;
use crate::kit::cards::table_card;
use crate::kit::fmt::MISSING;
use crate::kit::marks::{self, State};
use crate::session::eve::NO_CLIENT_ID;
use crate::status::Notice;
use crate::table::Table;
use crate::table::model::{Cell, Column, ColumnKind, Row, row_height};
use crate::theme::{Style, space, text};

/// One kind's column: the age text, its colour, and the hover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KindView {
    pub text: String,
    /// The stale colour once the data is older than a day, the text colour otherwise.
    pub color: Color32,
    pub hover: String,
}

/// The column for data fetched at the time given (`None` when never) with the time EVE lets the
/// player refresh it again, or why that time is not known.
pub fn kind_view(held: Option<(i64, Result<i64, String>)>, now: i64, style: &Style) -> KindView {
    let Some((fetched_at, next_refresh)) = held else {
        return KindView {
            text: MISSING.to_owned(),
            color: style.text,
            hover: "Not read yet".to_owned(),
        };
    };
    // A floor at 0 is meant here: a fetch time after `now` (clock skew) shows as age zero, not a negative age.
    let age = now.saturating_sub(fetched_at);
    let text = age_text(age);
    let color = if age > crate::STALE_DATA_SECS {
        style.stale
    } else {
        style.text
    };
    let hover = match next_refresh {
        Err(error) => format!("Could not work out the next refresh: {error}"),
        Ok(next) if now < next => format!(
            "Next refresh allowed in {}",
            // Cannot saturate: the guard above makes now < next, and both are Unix seconds, so the gap is far below i64::MAX.
            age_text(next.saturating_sub(now))
        ),
        Ok(_) => "Can be refreshed now".to_owned(),
    };
    KindView { text, color, hover }
}

/// When EVE gives no expiry time, a refresh is allowed this long after the fetch. These match the
/// defaults in the esi crate (`Kind::default_age` in `character_data.rs`, private there).
fn default_age(kind: Kind) -> i64 {
    match kind {
        Kind::Assets => 3_600,
        Kind::Orders => 1_200,
        Kind::Jobs => 300,
        Kind::Wallet => 120,
    }
}

/// The scope a kind's data needs.
fn kind_scope(kind: Kind) -> &'static str {
    match kind {
        Kind::Assets => scopes::ASSETS,
        Kind::Orders => scopes::MARKET_ORDERS,
        Kind::Jobs => scopes::JOBS,
        Kind::Wallet => scopes::WALLET,
    }
}

/// The permission's label, as the Permissions window words it.
fn kind_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Assets => "Assets",
        Kind::Orders => "Market orders",
        Kind::Jobs => "Jobs",
        Kind::Wallet => "Wallet",
    }
}

/// The column of a Kind the player's login may read, or the grey `–` that says its permission
/// is missing.
fn view_of<T>(
    held: Option<&Fetched<T>>,
    kind: Kind,
    permitted: bool,
    now: i64,
    style: &Style,
) -> KindView {
    if !permitted {
        return KindView {
            text: MISSING.to_owned(),
            color: style.mute,
            hover: format!(
                "Not permitted. Tick {} under Permissions, then log in again.",
                kind_label(kind)
            ),
        };
    }
    kind_view(
        held.map(|fetched| {
            let next = fetched
                .next_refresh(default_age(kind))
                .map_err(|error| error.to_string());
            (fetched.fetched_at, next)
        }),
        now,
        style,
    )
}

/// The four kind columns of one character's data, in column order.
fn kinds(
    character: &Character,
    data: Option<&CharacterData>,
    now: i64,
    style: &Style,
) -> [KindView; 4] {
    [
        view_of(
            data.and_then(|held| held.assets.as_ref()),
            Kind::Assets,
            character.permits(kind_scope(Kind::Assets)),
            now,
            style,
        ),
        view_of(
            data.and_then(|held| held.orders.as_ref()),
            Kind::Orders,
            character.permits(kind_scope(Kind::Orders)),
            now,
            style,
        ),
        view_of(
            data.and_then(|held| held.jobs.as_ref()),
            Kind::Jobs,
            character.permits(kind_scope(Kind::Jobs)),
            now,
            style,
        ),
        view_of(
            data.and_then(|held| held.wallet.as_ref()),
            Kind::Wallet,
            character.permits(kind_scope(Kind::Wallet)),
            now,
            style,
        ),
    ]
}

/// The login column's text.
pub fn login_text(expired: bool) -> &'static str {
    if expired { "Expired" } else { "OK" }
}

/// The login column: its text and colour.
pub fn login_view(expired: bool, style: &Style) -> (&'static str, Color32) {
    if expired {
        (login_text(expired), State::Expired.color(style))
    } else {
        (login_text(expired), style.text)
    }
}

/// What the player typed in the always-open fields of the page.
#[derive(Debug, Default)]
pub(super) struct Typed {
    new_account: String,
    renames: BTreeMap<i64, String>,
    counts: BTreeMap<i64, String>,
    dates: BTreeMap<i64, String>,
}

/// The Short name field being edited: which character and what has been typed.
#[derive(Debug)]
pub(super) struct ShortEdit {
    pub(super) id: u64,
    text: String,
    focused: bool,
}

/// The open Account menu of one row and the rectangles that close it.
#[derive(Debug)]
pub(super) struct AccountMenu {
    pub(super) key: u64,
    anchor: Rect,
    popup: Rect,
}

/// What the player pressed.
#[derive(Debug, Clone, Copy)]
pub(super) enum Click {
    Login,
    Permissions,
    RefreshAll,
    Refresh(u64),
    Remove(u64),
    ConfirmRemove,
    Keep,
    Cancel,
    RetryAccounts,
}

/// A row of the table, worked out before the table draws it.
struct Line {
    id: u64,
    name: String,
    expired: bool,
    kinds: [KindView; 4],
}

/// The columns of the Characters card.
fn columns() -> Vec<Column> {
    let column = |id: &'static str, label: &str, kind: ColumnKind, width: f32| Column {
        id,
        label: label.to_owned(),
        kind,
        width,
    };
    vec![
        column("character", "Character", ColumnKind::Text, 180.0),
        column("short", "Short name", ColumnKind::Text, 120.0),
        column("login", "Login", ColumnKind::Text, 100.0),
        column("account", "Account", ColumnKind::Text, ACCOUNT_WIDTH),
        column("assets", "Assets", ColumnKind::Number, 80.0),
        column("orders", "Orders", ColumnKind::Number, 80.0),
        column("jobs", "Jobs", ColumnKind::Number, 80.0),
        column("wallet", "Wallet", ColumnKind::Number, 80.0),
        column("actions", "", ColumnKind::Text, 170.0),
    ]
}

/// The cells of one row, in the order of `columns`.
fn cells(line: &Line, accounts: Option<&[Account]>, columns: &[Column]) -> Vec<Cell> {
    columns
        .iter()
        .map(|column| match column.id {
            "character" => Cell::text(line.name.as_str()),
            "login" => Cell::text(login_text(line.expired)),
            "account" => Cell::text(account_text(accounts, line.id)),
            "assets" | "orders" | "jobs" | "wallet" => {
                let position = KIND_COLUMNS.iter().position(|id| *id == column.id);
                position
                    .and_then(|at| line.kinds.get(at))
                    .map_or_else(|| Cell::text(""), |kind| Cell::text(kind.text.as_str()))
            }
            // The short name has its own widget and the actions their buttons; both copy nothing.
            _ => Cell::text(""),
        })
        .collect()
}

/// Why the buttons of a page are off, shown on hover: what runs, or that this build has no login.
struct Gates {
    busy: Option<String>,
    login: Option<String>,
}

/// Draws the page header, the lines under it, the Characters card and the account fields.
pub(super) fn show(
    ui: &mut Ui,
    cx: &mut Shared,
    inner: &mut Inner,
    ctx: &Context,
) -> Option<Click> {
    let style = cx.style;
    let busy = inner.busy.as_deref().map(|what| format!("Busy: {what}"));
    let login_possible = super::login_possible(ctx);
    let login = busy
        .clone()
        .or_else(|| (!login_possible).then(|| NO_CLIENT_ID.to_owned()));
    let gates = Gates { busy, login };
    let mut click = header(ui, &style, &gates);

    if let Some(chosen) = lines_below(ui, inner, &style, login_possible) {
        click = Some(chosen);
    }
    if inner.accounts_failed && kit::notes::error_line(ui, &style, "Accounts failed to load.") {
        click = Some(Click::RetryAccounts);
    }

    let accounts = inner.accounts.clone();
    let now = (cx.clock)();
    let mut lines: Vec<Line> = cx
        .session
        .characters()
        .iter()
        .map(|character| Line {
            id: character.id,
            name: character.name.clone(),
            expired: character.login == Login::Expired,
            kinds: kinds(
                character,
                cx.session.character_data(character.id),
                now,
                &style,
            ),
        })
        .collect();
    lines.sort_by_key(|line| (line.name.to_lowercase(), line.name.clone()));

    if let Some(chosen) =
        characters_card(ui, cx, inner, &style, &lines, accounts.as_deref(), &gates)
    {
        click = Some(chosen);
    }
    if let Some(accounts) = accounts.as_deref() {
        show_account_menu(ui, cx, &style, inner, accounts);
        ui.add_space(space::M);
        if login_possible {
            new_account(ui, cx, inner);
        }
        account_blocks(ui, cx, inner, accounts, now);
    }
    click
}

/// The title row: the login image, Permissions and Update at the right end.
fn header(ui: &mut Ui, style: &Style, gates: &Gates) -> Option<Click> {
    let mut click = None;
    kit::frame::page_header(
        ui,
        style,
        kit::frame::Header {
            title: "Characters",
            age: None,
            age_stale: false,
            age_hover: None,
            action: None,
        },
        |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = space::L;
                let enabled = gates.busy.is_none();
                let response =
                    kit::add_enabled_button(ui, style, enabled, "Update", kit::ButtonKind::Act);
                let response = match gates.busy.as_deref() {
                    Some(reason) if !enabled => response.on_disabled_hover_text(reason),
                    _ => response,
                };
                if response.clicked() {
                    click = Some(Click::RefreshAll);
                }
                if kit::add_button(ui, style, "Permissions", kit::ButtonKind::Plain).clicked() {
                    click = Some(Click::Permissions);
                }
                let enabled = gates.login.is_none();
                let response = ui
                    .add_enabled_ui(enabled, |ui| kit::login::eve_login(ui, style))
                    .inner;
                let response = match gates.login.as_deref() {
                    Some(reason) if !enabled => response.on_disabled_hover_text(reason),
                    _ => response,
                };
                if response.clicked() {
                    click = Some(Click::Login);
                }
            });
        },
    );
    click
}

/// The lines under the header that apply: the browser wait, no login in this build, and the
/// keychain warning.
fn lines_below(ui: &mut Ui, inner: &Inner, style: &Style, login_possible: bool) -> Option<Click> {
    let mut click = None;
    let mut any = false;
    if inner.waiting.is_some() {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S;
            ui.label("Waiting for the EVE login in the browser.");
            if kit::add_small_button(ui, style, "Cancel", kit::ButtonKind::Plain).clicked() {
                click = Some(Click::Cancel);
            }
        });
        any = true;
    }
    if !login_possible {
        if any {
            ui.add_space(space::S);
        }
        ui.label(NO_CLIENT_ID);
        any = true;
    }
    if let Some(text) = inner.keychain.as_deref() {
        if any {
            ui.add_space(space::S);
        }
        ui.label(RichText::new(text).color(style.mute));
        any = true;
    }
    if any {
        ui.add_space(space::M);
    }
    click
}

/// The Characters card: its title, the Remove question and the table or the empty message.
fn characters_card(
    ui: &mut Ui,
    cx: &mut Shared,
    inner: &mut Inner,
    style: &Style,
    lines: &[Line],
    accounts: Option<&[Account]>,
    gates: &Gates,
) -> Option<Click> {
    let mut click = None;
    let confirm_name = inner.confirm.as_ref().map(|(_, name)| name.clone());
    table_card(
        ui,
        style,
        |ui| {
            ui.label(
                RichText::new("Characters")
                    .font(text::TITLE.font())
                    .color(style.text),
            );
        },
        |_ui| {},
        |ui| {
            if let Some(name) = confirm_name.as_deref()
                && let Some(chosen) = confirm(ui, style, name)
            {
                click = Some(chosen);
            }
            if lines.is_empty() {
                kit::notes::empty(ui, style, "No characters yet.", None);
            } else if let Some(chosen) = table(ui, cx, inner, style, lines, accounts, gates) {
                click = Some(chosen);
            }
        },
    );
    click
}

/// Draws the Characters table in the card body.
fn table(
    ui: &mut Ui,
    cx: &mut Shared,
    inner: &mut Inner,
    style: &Style,
    lines: &[Line],
    accounts: Option<&[Account]>,
    gates: &Gates,
) -> Option<Click> {
    let columns = columns();
    let rows: Vec<Row> = lines
        .iter()
        .map(|line| Row {
            key: line.id,
            depth: 0,
            cells: cells(line, accounts, &columns),
        })
        .collect();
    let portrait = portrait_size(cx.density);
    let density = cx.density;
    let table_left = ui.cursor().min.x;
    let table_width = ui.available_width();
    let mut click = None;
    let mut draw = |ui: &mut Ui, key: u64, column: &'static str| -> bool {
        let Some(line) = lines.iter().find(|line| line.id == key) else {
            return false;
        };
        match column {
            "character" => {
                images::show(ui, Picture::Character(key), portrait);
                ui.add_space(space::XS);
                let shown = short_names::current(ui.ctx(), cx, key, &line.name);
                let response = ui.add(Label::new(shown.as_str()).selectable(false));
                if shown != line.name {
                    response.on_hover_text(line.name.as_str());
                }
                true
            }
            "short" => {
                short_cell(ui, cx, inner, key, &line.name);
                true
            }
            "login" => {
                if line.expired {
                    marks::state(ui, style, State::Expired, false)
                        .on_hover_text("Log in again with the button above.");
                } else {
                    ui.add(
                        Label::new(
                            RichText::new(login_text(false))
                                .font(text::BODY.font())
                                .color(style.text),
                        )
                        .selectable(false),
                    );
                }
                true
            }
            "account" => {
                account_cell(ui, style, accounts, inner, key);
                true
            }
            "assets" | "orders" | "jobs" | "wallet" => {
                let position = KIND_COLUMNS.iter().position(|id| *id == column);
                let Some(kind) = position.and_then(|at| line.kinds.get(at)) else {
                    return false;
                };
                let text = RichText::new(kind.text.as_str()).color(kind.color);
                ui.add(Label::new(text).selectable(false))
                    .on_hover_text(kind.hover.as_str());
                true
            }
            "actions" => {
                actions_cell(ui, style, gates, table_left, table_width, key, &mut click);
                true
            }
            _ => false,
        }
    };
    Table::new(Id::new("Characters"), &columns)
        .no_arrows()
        .fill()
        .fit_rows(lines.len())
        .show_with(ui, style, density, &rows, None, &mut draw);
    drop(draw);
    click
}

/// The Short name cell: plain text that turns into a field on a click; Enter or leaving saves it
/// and Escape puts the saved one back.
fn short_cell(ui: &mut Ui, cx: &mut Shared, inner: &mut Inner, key: u64, full: &str) {
    if inner.short_edit.as_ref().is_some_and(|edit| edit.id == key) {
        let mut finish: Option<ShortFinish> = None;
        if let Some(edit) = inner.short_edit.as_mut() {
            let response =
                ui.add(TextEdit::singleline(&mut edit.text).desired_width(ui.available_width()));
            if !edit.focused {
                response.request_focus();
                edit.focused = true;
            }
            let escape = ui.input(|input| input.key_pressed(Key::Escape));
            let enter = ui.input(|input| input.key_pressed(Key::Enter));
            if escape {
                finish = Some(ShortFinish::Cancel);
                response.surrender_focus();
            } else if enter || response.lost_focus() {
                finish = Some(ShortFinish::Save(edit.text.clone()));
            }
        }
        match finish {
            Some(ShortFinish::Cancel) => inner.short_edit = None,
            Some(ShortFinish::Save(text)) if short_names::set(ui.ctx(), cx, key, &text) => {
                inner.short_edit = None;
            }
            Some(ShortFinish::Save(_)) | None => {}
        }
        return;
    }
    let shown = short_names::current(ui.ctx(), cx, key, full);
    let response = ui.add(
        Label::new(shown.as_str())
            .selectable(false)
            .sense(Sense::click()),
    );
    if response.clicked() {
        inner.short_edit = Some(ShortEdit {
            id: key,
            text: shown,
            focused: false,
        });
    }
}

/// How a Short name edit ended.
enum ShortFinish {
    Save(String),
    Cancel,
}

/// The Account cell: plain text, grey `None` without an account, and a click opens its menu.
fn account_cell(
    ui: &mut Ui,
    style: &Style,
    accounts: Option<&[Account]>,
    inner: &mut Inner,
    key: u64,
) {
    let Some(accounts) = accounts else {
        ui.add(Label::new(RichText::new(MISSING).color(style.mute)).selectable(false));
        return;
    };
    let held = held_account(accounts, key);
    let (shown, color) = held.map_or((NO_ACCOUNT, style.mute), |account| {
        (account.name.as_str(), style.text)
    });
    let response = ui.add(
        Label::new(RichText::new(shown).color(color))
            .selectable(false)
            .sense(Sense::click()),
    );
    if response.clicked() {
        if inner
            .account_menu
            .as_ref()
            .is_some_and(|menu| menu.key == key)
        {
            inner.account_menu = None;
        } else {
            let anchor = response.rect;
            inner.account_menu = Some(AccountMenu {
                key,
                anchor,
                popup: Rect::NOTHING,
            });
        }
    }
}

/// Draws the open Account menu, applies a pick and closes it on a click outside or Escape.
fn show_account_menu(
    ui: &mut Ui,
    cx: &mut Shared,
    style: &Style,
    inner: &mut Inner,
    accounts: &[Account],
) {
    let Some(menu) = inner.account_menu.as_ref() else {
        return;
    };
    let key = menu.key;
    let anchor = menu.anchor;
    let popup = menu.popup;
    let escape = ui.input(|input| input.key_pressed(Key::Escape));
    let outside = ui.input(|input| {
        input.pointer.primary_clicked()
            && input
                .pointer
                .interact_pos()
                .is_some_and(|at| !anchor.contains(at) && !popup.contains(at))
    });
    if escape || outside {
        inner.account_menu = None;
        return;
    }
    let held = held_account(accounts, key);
    let mut picked: Option<Option<i64>> = None;
    let shown = Area::new(Id::new(("characters account menu", key)))
        .order(Order::Foreground)
        .fixed_pos(pos2(anchor.left(), anchor.bottom() + space::XS))
        .show(ui.ctx(), |ui| {
            kit::sheet_body(ui, style, vec2(space::S, space::S), |ui| {
                ui.set_min_width(ACCOUNT_WIDTH - 2.0 * space::S);
                if ui.selectable_label(held.is_none(), NO_ACCOUNT).clicked() {
                    picked = Some(None);
                }
                for account in accounts {
                    let others = account
                        .characters
                        .iter()
                        .filter(|&&character| character != key)
                        .count();
                    let selected = held.is_some_and(|held| held.id == account.id);
                    let response = ui.add_enabled(
                        others < ACCOUNT_SIZE,
                        Button::selectable(selected, account.name.as_str()),
                    );
                    if others >= ACCOUNT_SIZE {
                        response.on_disabled_hover_text(ACCOUNT_FULL);
                    } else if response.clicked() {
                        picked = Some(Some(account.id));
                    }
                }
            });
        });
    if let Some(menu) = inner.account_menu.as_mut() {
        menu.popup = shown.response.rect;
    }
    if let Some(account) = picked {
        inner.account_menu = None;
        if let Err(error) = cx.store.set_account(key, account) {
            cx.notices.push(Notice::error(pick_error(&error)));
        }
    }
}

/// Draws the row's action buttons, only while the pointer is on the row.
fn actions_cell(
    ui: &mut Ui,
    style: &Style,
    gates: &Gates,
    table_left: f32,
    table_width: f32,
    key: u64,
    click: &mut Option<Click>,
) {
    let cell = ui.max_rect();
    let row = Rect::from_min_max(
        pos2(table_left, cell.top()),
        pos2(table_left + table_width, cell.bottom()),
    );
    if !ui.rect_contains_pointer(row) {
        return;
    }
    ui.spacing_mut().item_spacing.x = space::S;
    if gated_small(ui, style, "Update", gates.busy.as_deref()) {
        *click = Some(Click::Refresh(key));
    }
    if gated_small(ui, style, "Remove", gates.busy.as_deref()) {
        *click = Some(Click::Remove(key));
    }
}

/// A small plain button that can be off, with its reason on hover.
fn gated_small(ui: &mut Ui, style: &Style, label: &str, reason: Option<&str>) -> bool {
    let enabled = reason.is_none();
    let response = ui
        .scope(|ui| {
            if !enabled {
                ui.disable();
            }
            kit::add_small_button(ui, style, label, kit::ButtonKind::Plain)
        })
        .inner;
    let response = match reason {
        Some(text) if !enabled => response.on_disabled_hover_text(text),
        _ => response,
    };
    response.clicked()
}

/// The line that asks before a character is removed, at the top of the card's body.
fn confirm(ui: &mut Ui, style: &Style, name: &str) -> Option<Click> {
    let mut click = None;
    ui.add_space(space::S);
    ui.horizontal(|ui| {
        ui.add_space(space::L);
        ui.spacing_mut().item_spacing.x = space::S;
        ui.label(format!(
            "Remove {name}? Its saved data is deleted. Net worth history is kept."
        ));
        if kit::add_button(ui, style, "Remove", kit::ButtonKind::Plain).clicked() {
            click = Some(Click::ConfirmRemove);
        }
        if kit::add_button(ui, style, "Keep", kit::ButtonKind::Plain).clicked() {
            click = Some(Click::Keep);
        }
    });
    ui.add_space(space::S);
    click
}

/// The accounts under the table: their characters, the rename field and the PLEX count for a date.
fn account_blocks(ui: &mut Ui, cx: &mut Shared, inner: &mut Inner, accounts: &[Account], now: i64) {
    let style = cx.style;
    let names: Vec<(u64, String)> = cx
        .session
        .characters()
        .iter()
        .map(|character| (character.id, character.name.clone()))
        .collect();
    for account in accounts {
        ui.separator();
        let members = member_text(account, &names);
        ui.horizontal(|ui| {
            ui.label(RichText::new(account.name.as_str()).strong());
            ui.label(RichText::new(members).color(style.mute));
        });
        rename_line(ui, cx, inner, account);
        plex_line(ui, cx, inner, account, now);
    }
}

/// The account's characters by name, or `no characters` when it holds none. A character the
/// session does not know is shown by its id.
fn member_text(account: &Account, names: &[(u64, String)]) -> String {
    if account.characters.is_empty() {
        return "no characters".to_owned();
    }
    let mut members: Vec<String> = account
        .characters
        .iter()
        .map(|id| {
            names
                .iter()
                .find(|(known, _)| known == id)
                .map_or_else(|| format!("Character {id}"), |(_, name)| name.clone())
        })
        .collect();
    members.sort_by_key(|name| (name.to_lowercase(), name.clone()));
    members.join(", ")
}

/// The `Rename <name>` field and button of one account. The name being typed lives in the page's
/// state; a name the store keeps drops the buffer, and one it refuses becomes an ERROR notice.
fn rename_line(ui: &mut Ui, cx: &mut Shared, inner: &mut Inner, account: &Account) {
    let key = account.id;
    let mut name = inner
        .typed
        .renames
        .get(&key)
        .cloned()
        .unwrap_or_else(|| account.name.clone());
    let mut rename = false;
    ui.horizontal(|ui| {
        let caption = ui.label(format!("Rename {}", account.name));
        ui.add(TextEdit::singleline(&mut name).desired_width(220.0))
            .labelled_by(caption.id);
        rename = ui.button("Rename").clicked();
    });
    if rename {
        match cx.store.rename_account(key, &name) {
            Ok(()) => {
                inner.typed.renames.remove(&key);
            }
            Err(error) => {
                cx.notices.push(Notice::error(rename_error(&error)));
                inner.typed.renames.insert(key, name);
            }
        }
    } else {
        inner.typed.renames.insert(key, name);
    }
}

/// The `PLEX in <name>` and `Date (UTC)` fields with the `Set PLEX` button of one account, and the
/// newest count's age. A good count empties the count field and puts the date back to today.
fn plex_line(ui: &mut Ui, cx: &mut Shared, inner: &mut Inner, account: &Account, now: i64) {
    let style = cx.style;
    let today = now.div_euclid(SECONDS_PER_DAY);
    let key = account.id;
    let mut count = inner.typed.counts.get(&key).cloned().unwrap_or_default();
    let mut date = inner
        .typed
        .dates
        .get(&key)
        .cloned()
        .unwrap_or_else(|| date_text(today));
    let mut set = false;
    ui.horizontal(|ui| {
        let caption = ui.label(format!("PLEX in {}", account.name));
        ui.add(TextEdit::singleline(&mut count).desired_width(90.0))
            .labelled_by(caption.id);
        let caption = ui.label("Date (UTC)");
        ui.add(TextEdit::singleline(&mut date).desired_width(110.0))
            .labelled_by(caption.id);
        if ui.button("Set PLEX").clicked() {
            set = true;
        }
        let latest = latest_plex(inner.plex.get(&key), now);
        ui.label(RichText::new(latest).color(style.mute));
    });
    if set {
        match save_plex(cx, key, &count, &date, today, now) {
            Ok(()) => {
                count.clear();
                date = date_text(today);
            }
            Err(error) => cx.notices.push(Notice::error(error)),
        }
    }
    inner.typed.counts.insert(key, count);
    inner.typed.dates.insert(key, date);
}

/// Reads the count and date the player typed and stores the count for that day. The error text is
/// what the player sees.
fn save_plex(
    cx: &mut Shared,
    account: i64,
    count: &str,
    date: &str,
    today: i64,
    now: i64,
) -> Result<(), String> {
    let count = parse_plex(count)?;
    let date = date.trim();
    let day = if date.is_empty() {
        today
    } else {
        parse_date(date).ok_or_else(|| DATE_ERROR.to_owned())?
    };
    if day > today {
        return Err("The date cannot be in the future.".to_owned());
    }
    let at = if day == today {
        now
    } else {
        day.checked_mul(SECONDS_PER_DAY)
            .ok_or_else(|| DATE_ERROR.to_owned())?
    };
    cx.store
        .set_plex(account, count, at)
        .map_err(|error| format!("Could not save the PLEX count: {error}"))
}

/// The number of PLEX the player typed: commas are allowed and the rest must be a whole number.
fn parse_plex(text: &str) -> Result<u64, String> {
    let cleaned = text.replace(',', "");
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return Err("Type the number of PLEX.".to_owned());
    }
    match trimmed.parse::<u64>() {
        Ok(count) => Ok(count),
        Err(_) => Err("Type a whole number of PLEX.".to_owned()),
    }
}

/// The newest stored count of the account and how long ago it was set.
fn latest_plex(counts: Option<&Result<Vec<(i64, u64)>, String>>, now: i64) -> String {
    match counts {
        Some(Ok(counts)) => match counts.last() {
            Some((at, count)) => format!(
                "{} PLEX, set {} ago",
                plex_text(*count),
                // A floor at 0 is meant here: a count stored after now (clock set back) reads as just now.
                age_text(now.saturating_sub(*at))
            ),
            None => "no PLEX count yet".to_owned(),
        },
        Some(Err(error)) => format!("Could not read the PLEX counts: {error}"),
        None => "no PLEX count yet".to_owned(),
    }
}

/// The count with its thousands grouped by commas.
pub fn plex_text(count: u64) -> String {
    let digits = count.to_string();
    let mut text = String::with_capacity(digits.len() + digits.len() / 3);
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// The days since 1970-01-01 that `YYYY-MM-DD` names, or `None` when it is not a real date.
pub fn parse_date(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() != 10 {
        return None;
    }
    if bytes.get(4) != Some(&b'-') || bytes.get(7) != Some(&b'-') {
        return None;
    }
    let year = digits(bytes.get(0..4)?)?;
    let month = digits(bytes.get(5..7)?)?;
    let day = digits(bytes.get(8..10)?)?;
    if !(1..=12).contains(&month) || !(1..=days_in_month(year, month)).contains(&day) {
        return None;
    }
    days_from_civil(year, month, day)
}

fn digits(bytes: &[u8]) -> Option<i64> {
    let mut value = 0_i64;
    for byte in bytes {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(i64::from(byte - b'0'))?;
    }
    Some(value)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days from 1970-01-01 to the given civil date (proleptic Gregorian calendar).
fn days_from_civil(year: i64, month: i64, day: i64) -> Option<i64> {
    let year = if month <= 2 {
        year.checked_sub(1)?
    } else {
        year
    };
    let era = year.div_euclid(400);
    let year_of_era = year.checked_sub(era.checked_mul(400)?)?;
    let shifted_month = (month + 9) % 12;
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era
        .checked_mul(365)?
        .checked_add(year_of_era / 4)?
        .checked_sub(year_of_era / 100)?
        .checked_add(day_of_year)?;
    era.checked_mul(146_097)?
        .checked_add(day_of_era)?
        .checked_sub(719_468)
}

/// The day number as `YYYY-MM-DD`, counted from 1970-01-01.
pub fn date_text(day: i64) -> String {
    // Civil date from a day count, after Howard Hinnant's algorithm.
    let z = day.saturating_add(719_468);
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The account holding the character, when the accounts are read and one of them holds it.
fn held_account(accounts: &[Account], character: u64) -> Option<&Account> {
    accounts
        .iter()
        .find(|account| account.characters.contains(&character))
}

/// The `New account` field and the `Add account` button. The name being typed lives in the page's
/// state; a name the store stores empties the field, and one it refuses becomes an ERROR notice.
fn new_account(ui: &mut Ui, cx: &mut Shared, inner: &mut Inner) {
    let mut add = false;
    ui.horizontal(|ui| {
        let caption = ui.label("New account");
        ui.add(TextEdit::singleline(&mut inner.typed.new_account).desired_width(220.0))
            .labelled_by(caption.id);
        add = ui.button("Add account").clicked();
    });
    if add {
        match cx.store.add_account(&inner.typed.new_account) {
            Ok(_) => inner.typed.new_account.clear(),
            Err(error) => cx.notices.push(Notice::error(add_error(&error))),
        }
    }
}

/// The side of a character portrait, in points: the row height less the gap around it, never so
/// small that the blank square is hard to see.
pub fn portrait_size(density: Density) -> f32 {
    (row_height(density) - 4.0).max(8.0)
}

/// What the Account cell shows and copies: the account's name, `None` when the character is in
/// no account, and a dash when the accounts could not be read.
fn account_text(accounts: Option<&[Account]>, character: u64) -> String {
    let Some(accounts) = accounts else {
        return MISSING.to_owned();
    };
    held_account(accounts, character)
        .map_or_else(|| NO_ACCOUNT.to_owned(), |account| account.name.clone())
}

/// What an error from adding an account says to the player.
fn add_error(error: &StoreError) -> String {
    if let StoreError::EmptyName = error {
        return "Type a name for the account.".to_owned();
    }
    if let StoreError::NameTaken(name) = error {
        return format!("An account called \"{name}\" already exists.");
    }
    format!("Could not add the account: {error}")
}

/// What an error from renaming an account says to the player.
fn rename_error(error: &StoreError) -> String {
    if let StoreError::EmptyName = error {
        return "Type a name for the account.".to_owned();
    }
    if let StoreError::NameTaken(name) = error {
        return format!("An account called \"{name}\" already exists.");
    }
    format!("Could not rename the account: {error}")
}

/// What an error from putting a character in an account says to the player.
fn pick_error(error: &StoreError) -> String {
    if let StoreError::TooLarge = error {
        return ACCOUNT_FULL.to_owned();
    }
    format!("Could not save the account: {error}")
}

const KIND_COLUMNS: [&str; 4] = ["assets", "orders", "jobs", "wallet"];

/// The width of the Account column, also the least width of its menu.
const ACCOUNT_WIDTH: f32 = 130.0;

/// The seconds in a UTC day.
const SECONDS_PER_DAY: i64 = 86_400;

/// What a date the player typed must look like.
const DATE_ERROR: &str = "Type the date as year-month-day, like 2026-10-18.";

/// What an Account cell says when the character belongs to no account, and the menu's entry for
/// it.
const NO_ACCOUNT: &str = "None";

/// Why an account's menu entry is off: it holds three other characters already.
const ACCOUNT_FULL: &str = "This account already has 3 characters.";

/// The most characters one EVE account holds.
const ACCOUNT_SIZE: usize = 3;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_of_an_account_error_says_what_happened() {
        assert_eq!(
            pick_error(&StoreError::TooLarge),
            "This account already has 3 characters."
        );
        assert_eq!(
            pick_error(&StoreError::NotFound),
            "Could not save the account: not found"
        );
        assert_eq!(
            add_error(&StoreError::EmptyName),
            "Type a name for the account."
        );
        assert_eq!(
            add_error(&StoreError::NameTaken("Main acct".to_owned())),
            "An account called \"Main acct\" already exists."
        );
    }
}
