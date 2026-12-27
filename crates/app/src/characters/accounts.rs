//! The Accounts card: the player's accounts, their characters and PLEX counts, and the controls
//! that add, rename and set PLEX on them.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use egui::{
    Align, Area, Button, Id, Key, Label, Layout, Order, Rect, RichText, Sense, Ui, pos2, vec2,
};
use mop_store::StoreError;
use mop_store::net_worth::Account;

use super::{Inner, NameEdit, NameTarget};
use crate::Shared;
use crate::kit;
use crate::kit::cards::table_card;
use crate::kit::fmt::{MISSING, Separators};
use crate::kit::numbers;
use crate::status::Notice;
use crate::table::Table;
use crate::table::model::{Cell, Column, ColumnKind, Row};
use crate::theme::{Style, space, text, width};

/// The account code and everything the Accounts card draws.
#[derive(Debug, Default)]
pub(super) struct State {
    /// The Account menu a character row opened, if any.
    pub(super) menu: Option<AccountMenu>,
    /// The open `+ Account` popover, if any.
    add: Option<AddAccount>,
    /// The open `Set PLEX` popover, if any.
    plex: Option<PlexEdit>,
}

impl State {
    /// Whether an open popover holds text the player typed, which no other click may throw away.
    fn has_typed_text(&self) -> bool {
        self.add
            .as_ref()
            .is_some_and(|edit| !edit.name.trim().is_empty())
            || self.plex.as_ref().is_some_and(PlexEdit::typed)
    }
}

/// The open Account menu of one character row and the rectangles that close it.
#[derive(Debug)]
pub(super) struct AccountMenu {
    key: u64,
    anchor: Rect,
    popup: Rect,
}

/// The open `+ Account` popover and what the player typed in it.
#[derive(Debug)]
struct AddAccount {
    anchor: Rect,
    popup: Rect,
    name: String,
    focused: bool,
}

/// The open `Set PLEX` popover and what the player typed in it.
#[derive(Debug)]
struct PlexEdit {
    account: i64,
    anchor: Rect,
    popup: Rect,
    count: String,
    date: String,
    /// The date the popover opened with, so a changed one counts as typed.
    opened_date: String,
}

impl PlexEdit {
    fn typed(&self) -> bool {
        !self.count.trim().is_empty() || self.date != self.opened_date
    }
}

/// One account row, worked out before the table draws it.
struct AccountLine {
    id: i64,
    name: String,
    /// The characters' names, comma separated; `None` when the account holds none.
    characters: Option<String>,
    plex: Option<u64>,
    plex_text: Option<String>,
    counted: String,
    plex_hover: Option<String>,
}

/// Draws the Accounts card: its title, the `+ Account` button and the table or the empty
/// message. Nothing is drawn until the accounts have been read.
#[expect(
    clippy::too_many_lines,
    reason = "one card: its header, table and popovers in one frame"
)]
pub(super) fn show(ui: &mut Ui, cx: &mut Shared, inner: &mut Inner) {
    let style = cx.style;
    if inner.accounts_failed {
        if kit::notes::error_line(ui, &style, "Accounts failed to load.") {
            inner.reads_revision = None;
            ui.ctx().request_repaint();
        }
        return;
    }
    let Some(accounts) = inner.accounts.clone() else {
        return;
    };
    let login_possible = super::login_possible(ui.ctx());
    let now = (cx.clock)();
    let today = now.div_euclid(SECONDS_PER_DAY);
    let sep = numbers::style(ui.ctx()).separators;
    let names: Vec<(u64, String)> = cx
        .session
        .characters()
        .iter()
        .map(|character| (character.id, character.name.clone()))
        .collect();
    let lines: Vec<AccountLine> = accounts
        .iter()
        .map(|account| {
            let (plex, plex_text, counted, plex_hover) =
                match newest_plex(inner.plex.get(&account.id)) {
                    Newest::Count { count, at } => (
                        Some(count),
                        Some(plex_text(count, sep)),
                        date_text(at.div_euclid(SECONDS_PER_DAY)),
                        None,
                    ),
                    Newest::None => (None, None, MISSING.to_owned(), None),
                    Newest::Failed(error) => (
                        None,
                        None,
                        MISSING.to_owned(),
                        Some(format!("Could not read the PLEX counts: {error}")),
                    ),
                };
            AccountLine {
                id: account.id,
                name: account.name.clone(),
                characters: member_text(account, &names),
                plex,
                plex_text,
                counted,
                plex_hover,
            }
        })
        .collect();
    let state = &mut inner.accounts_ui;
    let name_edit = &mut inner.name_edit;
    if !login_possible {
        state.add = None;
    }
    let mut open_add = None;
    ui.push_id("accounts card", |ui| {
        table_card(
            ui,
            &style,
            |ui| {
                ui.label(
                    RichText::new("Accounts")
                        .font(text::TITLE.font())
                        .color(style.text),
                );
            },
            |ui| {
                if login_possible {
                    let response =
                        kit::add_small_button(ui, &style, "+ Account", kit::ButtonKind::Plain);
                    if response.clicked() {
                        open_add = Some(response.rect);
                    }
                }
            },
            |ui| {
                if lines.is_empty() {
                    kit::notes::empty(ui, &style, "No accounts yet.", None);
                } else {
                    table(ui, cx, state, name_edit, &style, &lines, today);
                }
            },
        );
    });
    if let Some(anchor) = open_add
        && !state.has_typed_text()
    {
        if state.add.is_some() {
            state.add = None;
        } else {
            state.plex = None;
            state.add = Some(AddAccount {
                anchor,
                popup: Rect::NOTHING,
                name: String::new(),
                focused: false,
            });
        }
    }
    add_popover(ui, cx, &style, state);
    plex_popover(ui, cx, &style, state, today, now);
}

/// The room the columns need at their full widths; below it the button's column tightens.
const ROOMY_WIDTH: f32 = 800.0;

/// The columns of the Accounts card.
fn columns(room: f32) -> Vec<Column> {
    let column = |id: &'static str, label: &str, kind: ColumnKind, width: f32| Column {
        id,
        label: label.to_owned(),
        kind,
        width,
    };
    vec![
        column("account", "Account", ColumnKind::Text, 160.0),
        column("characters", "Characters", ColumnKind::Text, 220.0),
        column("plex", "PLEX", ColumnKind::Number, 120.0),
        column("counted", "Counted", ColumnKind::Number, 130.0),
        // A right-aligned column: the button ends at the row's right edge.
        column(
            "actions",
            "",
            ColumnKind::Number,
            if room < ROOMY_WIDTH { 90.0 } else { 170.0 },
        ),
    ]
}

/// The cells of one row, in the order of `columns`.
fn cells(line: &AccountLine) -> Vec<Cell> {
    let plex = match (line.plex, line.plex_text.as_deref()) {
        (Some(count), Some(text)) => Cell::int(i128::from(count), text),
        (_, _) => Cell::text("Not set"),
    };
    vec![
        Cell::text(line.name.as_str()),
        Cell::text(line.characters.as_deref().unwrap_or(NO_ACCOUNT)),
        plex,
        Cell::text(line.counted.as_str()),
        Cell::text(""),
    ]
}

/// Draws the Accounts table in the card body.
fn table(
    ui: &mut Ui,
    cx: &mut Shared,
    state: &mut State,
    name_edit: &mut Option<NameEdit>,
    style: &Style,
    lines: &[AccountLine],
    today: i64,
) {
    let columns = columns(ui.available_width());
    let rows: Vec<Row> = lines
        .iter()
        .enumerate()
        .map(|(index, line)| Row {
            key: u64::try_from(index).unwrap_or(u64::MAX),
            depth: 0,
            cells: cells(line),
        })
        .collect();
    let density = cx.density;
    let mut draw = |ui: &mut Ui, key: u64, column: &'static str| -> bool {
        let line = match usize::try_from(key) {
            Ok(index) => lines.get(index),
            Err(_) => None,
        };
        let Some(line) = line else {
            return false;
        };
        match column {
            "account" => {
                super::name_cell(
                    ui,
                    cx,
                    name_edit,
                    NameTarget::Account(line.id),
                    line.name.as_str(),
                );
                true
            }
            "characters" => {
                characters_cell(ui, style, line.characters.as_deref());
                true
            }
            "plex" => {
                plex_cell(
                    ui,
                    style,
                    line.plex_text.as_deref(),
                    line.plex_hover.as_deref(),
                );
                true
            }
            "actions" => {
                let response = kit::add_small_button(ui, style, "Set PLEX", kit::ButtonKind::Plain);
                if response.clicked() && !state.has_typed_text() {
                    if state
                        .plex
                        .as_ref()
                        .is_some_and(|edit| edit.account == line.id)
                    {
                        state.plex = None;
                    } else {
                        state.add = None;
                        state.plex = Some(PlexEdit {
                            account: line.id,
                            anchor: response.rect,
                            popup: Rect::NOTHING,
                            count: String::new(),
                            date: date_text(today),
                            opened_date: date_text(today),
                        });
                    }
                }
                true
            }
            _ => false,
        }
    };
    Table::new(Id::new("Accounts"), &columns)
        .in_card()
        .fit_rows(lines.len())
        .show_with(ui, style, density, &rows, None, &mut draw);
}

fn characters_cell(ui: &mut Ui, style: &Style, text: Option<&str>) {
    match text {
        Some(names) => {
            let response = ui.add(Label::new(names).selectable(false).truncate());
            response.on_hover_text(names);
        }
        None => {
            ui.add(Label::new(RichText::new(NO_ACCOUNT).color(style.mute)).selectable(false));
        }
    }
}

fn plex_cell(ui: &mut Ui, style: &Style, text: Option<&str>, hover: Option<&str>) {
    match text {
        Some(count) => {
            ui.add(Label::new(count).selectable(false));
        }
        None => {
            let response =
                ui.add(Label::new(RichText::new(NOT_SET).color(style.mute)).selectable(false));
            if let Some(hover) = hover {
                response.on_hover_text(hover);
            }
        }
    }
}

/// Draws the open `+ Account` popover: its Name field, focused, and its Add button. Enter adds.
fn add_popover(ui: &mut Ui, cx: &mut Shared, style: &Style, state: &mut State) {
    let Some(mut edit) = state.add.take() else {
        return;
    };
    let escape = ui.input(|input| input.key_pressed(Key::Escape));
    let outside = ui.input(|input| {
        input.pointer.primary_clicked()
            && input
                .pointer
                .interact_pos()
                .is_some_and(|at| !edit.anchor.contains(at) && !edit.popup.contains(at))
    });
    // A click elsewhere closes only an empty popover: typed text goes on Add or Escape alone.
    if escape || (outside && edit.name.trim().is_empty()) {
        return;
    }
    let mut submit = false;
    let shown = Area::new(Id::new("characters add account popover"))
        .order(Order::Foreground)
        .fixed_pos(pos2(edit.anchor.left(), edit.anchor.bottom() + space::XS))
        .show(ui.ctx(), |ui| {
            kit::sheet_body(ui, style, vec2(space::S, space::S), |ui| {
                ui.set_width(width::POPOVER);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = space::S;
                    ui.label(RichText::new("Name").color(style.mute));
                    let response = kit::controls::text_input(
                        ui,
                        style,
                        &mut edit.name,
                        "Name",
                        NAME_FIELD,
                        Align::Min,
                    );
                    if !edit.focused {
                        response.request_focus();
                        edit.focused = true;
                    }
                    let enter = ui.input(|input| input.key_pressed(Key::Enter))
                        && (response.has_focus() || response.lost_focus());
                    let clicked =
                        kit::add_small_button(ui, style, "Add", kit::ButtonKind::Plain).clicked();
                    submit = clicked || enter;
                });
            });
        });
    edit.popup = shown.response.rect;
    if submit {
        match cx.store.add_account(&edit.name) {
            Ok(_) => {}
            Err(error) => {
                cx.notices.push(Notice::error(add_error(&error)));
                edit.focused = false;
                state.add = Some(edit);
            }
        }
    } else {
        state.add = Some(edit);
    }
}

/// Draws the open `Set PLEX` popover: the PLEX and Date fields and Save. Enter saves. Escape
/// closes it without saving, and so does a click outside while nothing is typed.
fn plex_popover(
    ui: &mut Ui,
    cx: &mut Shared,
    style: &Style,
    state: &mut State,
    today: i64,
    now: i64,
) {
    let Some(mut edit) = state.plex.take() else {
        return;
    };
    let escape = ui.input(|input| input.key_pressed(Key::Escape));
    let outside = ui.input(|input| {
        input.pointer.primary_clicked()
            && input
                .pointer
                .interact_pos()
                .is_some_and(|at| !edit.anchor.contains(at) && !edit.popup.contains(at))
    });
    // A click elsewhere closes only an untouched popover: typed text goes on Save or Escape alone.
    if escape || (outside && !edit.typed()) {
        return;
    }
    let mut save = false;
    let mut typing = false;
    let shown = Area::new(Id::new(("characters set plex popover", edit.account)))
        .order(Order::Foreground)
        .fixed_pos(pos2(edit.anchor.left(), edit.anchor.bottom() + space::XS))
        .show(ui.ctx(), |ui| {
            kit::sheet_body(ui, style, vec2(space::S, space::S), |ui| {
                ui.set_width(width::POPOVER);
                ui.spacing_mut().item_spacing.y = space::S;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = space::S;
                    ui.label(RichText::new("PLEX").color(style.mute));
                    let count = kit::controls::text_input(
                        ui,
                        style,
                        &mut edit.count,
                        "PLEX",
                        PLEX_FIELD,
                        Align::Max,
                    );
                    typing |= count.has_focus() || count.lost_focus();
                });
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = space::S;
                    ui.label(RichText::new("Date").color(style.mute));
                    let date = kit::controls::text_input(
                        ui,
                        style,
                        &mut edit.date,
                        "Date",
                        DATE_FIELD,
                        Align::Min,
                    );
                    typing |= date.has_focus() || date.lost_focus();
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    save =
                        kit::add_small_button(ui, style, "Save", kit::ButtonKind::Plain).clicked();
                });
            });
        });
    edit.popup = shown.response.rect;
    let enter = typing && ui.input(|input| input.key_pressed(Key::Enter));
    if save || enter {
        match save_plex(cx, edit.account, &edit.count, &edit.date, today, now) {
            Ok(()) => {}
            Err(error) => {
                cx.notices.push(Notice::error(error));
                state.plex = Some(edit);
            }
        }
    } else {
        state.plex = Some(edit);
    }
}

/// One character's account cell in the Characters table: its pickable menu and its text.
pub(super) fn account_cell(
    ui: &mut Ui,
    style: &Style,
    accounts: Option<&[Account]>,
    state: &mut State,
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
            .truncate()
            .selectable(false)
            .sense(Sense::click()),
    );
    if response.clicked() {
        if state.menu.as_ref().is_some_and(|menu| menu.key == key) {
            state.menu = None;
        } else {
            state.menu = Some(AccountMenu {
                key,
                anchor: response.rect,
                popup: Rect::NOTHING,
            });
        }
    }
}

/// Draws the open Account menu of a character row, applies a pick and closes it on a click
/// outside or Escape.
pub(super) fn show_account_menu(
    ui: &mut Ui,
    cx: &mut Shared,
    style: &Style,
    state: &mut State,
    accounts: &[Account],
) {
    let Some(menu) = state.menu.as_ref() else {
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
        state.menu = None;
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
    if let Some(menu) = state.menu.as_mut() {
        menu.popup = shown.response.rect;
    }
    if let Some(account) = picked {
        state.menu = None;
        if let Err(error) = cx.store.set_account(key, account) {
            cx.notices.push(Notice::error(pick_error(&error)));
        }
    }
}

/// The account's characters by name, or `None` when it holds none. A character the session does
/// not know is shown by its id.
fn member_text(account: &Account, names: &[(u64, String)]) -> Option<String> {
    if account.characters.is_empty() {
        return None;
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
    Some(members.join(", "))
}

/// The newest stored PLEX count of an account.
enum Newest<'a> {
    Count { count: u64, at: i64 },
    None,
    Failed(&'a str),
}

fn newest_plex(counts: Option<&Result<Vec<(i64, u64)>, String>>) -> Newest<'_> {
    match counts {
        Some(Ok(counts)) => match counts.last() {
            Some(&(at, count)) => Newest::Count { count, at },
            None => Newest::None,
        },
        Some(Err(error)) => Newest::Failed(error.as_str()),
        None => Newest::None,
    }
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

/// The number of PLEX the player typed: plain digits, or groups of three behind one kind of
/// separator, a comma, a dot or a space, whatever the player's number style. Anything else, such
/// as `1,5`, is refused rather than guessed.
fn parse_plex(text: &str) -> Result<u64, String> {
    const REFUSED: &str = "Type a whole number of PLEX.";
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("Type the number of PLEX.".to_owned());
    }
    let separator = trimmed.chars().find(|c| !c.is_ascii_digit());
    let digits = match separator {
        None => trimmed.to_owned(),
        Some(mark @ (',' | '.' | ' ' | '\u{A0}' | '\u{202F}')) => {
            let mut groups = trimmed.split(mark);
            let first = groups.next().unwrap_or_default();
            if first.starts_with('0')
                || !(1..=3).contains(&first.len())
                || groups.any(|group| group.len() != 3)
            {
                return Err(REFUSED.to_owned());
            }
            trimmed.replace(mark, "")
        }
        Some(_) => return Err(REFUSED.to_owned()),
    };
    if !digits.bytes().all(|digit| digit.is_ascii_digit()) {
        return Err(REFUSED.to_owned());
    }
    // Only digits are left, so the one failure is a number too large to keep.
    match digits.parse::<u64>() {
        Ok(count) => Ok(count),
        Err(_) => Err(REFUSED.to_owned()),
    }
}

/// The count grouped with the player's separators.
pub fn plex_text(count: u64, sep: Separators) -> String {
    let digits = count.to_string();
    // The longest u64 has 20 digits and 6 separators.
    let mut text = String::with_capacity(26);
    for (at, digit) in digits.chars().enumerate() {
        if at > 0
            && digits
                .len()
                .checked_sub(at)
                .is_some_and(|left| left.is_multiple_of(3))
        {
            text.push(sep.group());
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
        let digit = byte.checked_sub(b'0')?;
        value = value.checked_mul(10)?.checked_add(i64::from(digit))?;
    }
    Some(value)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    let leap = year.checked_rem(4) == Some(0)
        && (year.checked_rem(100) != Some(0) || year.checked_rem(400) == Some(0));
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
    let shifted_month = month.checked_add(9)?.checked_rem(12)?;
    let day_of_year = shifted_month
        .checked_mul(153)?
        .checked_add(2)?
        .checked_div(5)?
        .checked_add(day)?
        .checked_sub(1)?;
    let day_of_era = year_of_era
        .checked_mul(365)?
        .checked_add(year_of_era.checked_div(4)?)?
        .checked_sub(year_of_era.checked_div(100)?)?
        .checked_add(day_of_year)?;
    era.checked_mul(146_097)?
        .checked_add(day_of_era)?
        .checked_sub(719_468)
}

/// The day number as `YYYY-MM-DD`, counted from 1970-01-01.
pub fn date_text(day: i64) -> String {
    date_text_checked(day).unwrap_or_else(|| MISSING.to_owned())
}

/// The day number as `YYYY-MM-DD`, or `None` when a sum overflows.
fn date_text_checked(day: i64) -> Option<String> {
    // Civil date from a day count, after Howard Hinnant's algorithm.
    let z = day.saturating_add(719_468);
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = doe
        .checked_sub(doe.checked_div(1460)?)?
        .checked_add(doe.checked_div(36_524)?)?
        .checked_sub(doe.checked_div(146_096)?)?
        .checked_div(365)?;
    let offset = yoe
        .checked_mul(365)?
        .checked_add(yoe.checked_div(4)?)?
        .checked_sub(yoe.checked_div(100)?)?;
    let doy = doe.checked_sub(offset)?;
    let mp = doy.checked_mul(5)?.checked_add(2)?.checked_div(153)?;
    let d = doy
        .checked_sub(mp.checked_mul(153)?.checked_add(2)?.checked_div(5)?)?
        .checked_add(1)?;
    let m = if mp < 10 {
        mp.checked_add(3)?
    } else {
        mp.checked_sub(9)?
    };
    let y = yoe
        .checked_add(era.checked_mul(400)?)?
        .checked_add(i64::from(m <= 2))?;
    Some(format!("{y:04}-{m:02}-{d:02}"))
}

/// The account holding the character, when the accounts are read and one of them holds it.
fn held_account(accounts: &[Account], character: u64) -> Option<&Account> {
    accounts
        .iter()
        .find(|account| account.characters.contains(&character))
}

/// What the Account cell shows and copies: the account's name, `None` when the character is in
/// no account, and a dash when the accounts could not be read.
pub(super) fn account_text(accounts: Option<&[Account]>, character: u64) -> String {
    let Some(accounts) = accounts else {
        return MISSING.to_owned();
    };
    held_account(accounts, character)
        .map_or_else(|| NO_ACCOUNT.to_owned(), |account| account.name.clone())
}

/// What an error from adding an account says to the player.
pub(super) fn add_error(error: &StoreError) -> String {
    if let StoreError::EmptyName = error {
        return "Type a name for the account.".to_owned();
    }
    if let StoreError::NameTaken(name) = error {
        return format!("An account called \"{name}\" already exists.");
    }
    format!("Could not add the account: {error}")
}

/// What an error from renaming an account says to the player.
pub(super) fn rename_error(error: &StoreError) -> String {
    if let StoreError::EmptyName = error {
        return "Type a name for the account.".to_owned();
    }
    if let StoreError::NameTaken(name) = error {
        return format!("An account called \"{name}\" already exists.");
    }
    format!("Could not rename the account: {error}")
}

/// What an error from putting a character in an account says to the player.
pub(super) fn pick_error(error: &StoreError) -> String {
    if let StoreError::TooLarge = error {
        return ACCOUNT_FULL.to_owned();
    }
    format!("Could not save the account: {error}")
}

/// The width of the Account column, also the least width of its menu.
const ACCOUNT_WIDTH: f32 = 130.0;

/// The width of the Name field in the `+ Account` popover.
const NAME_FIELD: f32 = 180.0;

/// The width of the PLEX field in the `Set PLEX` popover.
const PLEX_FIELD: f32 = 140.0;

/// The width of the Date field in the `Set PLEX` popover.
const DATE_FIELD: f32 = 140.0;

/// The seconds in a UTC day.
const SECONDS_PER_DAY: i64 = 86_400;

/// What a date the player typed must look like.
const DATE_ERROR: &str = "Type the date as year-month-day, like 2026-10-18.";

/// What an Account cell says when the character belongs to no account, and the menu's entry for
/// it.
const NO_ACCOUNT: &str = "None";

/// What the PLEX column says without a count.
const NOT_SET: &str = "Not set";

/// Why an account's menu entry is off: it holds three other characters already.
const ACCOUNT_FULL: &str = "This account already has 3 characters.";

/// The most characters one EVE account holds.
const ACCOUNT_SIZE: usize = 3;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plex_counts_with_the_player_separators() {
        assert_eq!(plex_text(0, Separators::CommaDot), "0");
        assert_eq!(plex_text(1_250, Separators::CommaDot), "1,250");
        assert_eq!(plex_text(1_250, Separators::DotComma), "1.250");
        assert_eq!(plex_text(1_250, Separators::SpaceComma), "1\u{202F}250");
    }

    #[test]
    fn dates_read_both_ways() {
        assert_eq!(parse_date("1970-01-10"), Some(9));
        assert_eq!(parse_date("1970-02-30"), None);
        assert_eq!(parse_date("10 Jan"), None);
        assert_eq!(date_text(11), "1970-01-12");
    }

    #[test]
    fn a_plex_count_reads_in_every_number_style_and_never_guesses() {
        for typed in ["1250", "1,250", "1.250", "1 250", "1\u{202F}250", " 1,250 "] {
            assert_eq!(parse_plex(typed), Ok(1_250), "{typed:?}");
        }
        assert_eq!(parse_plex("1.234.567"), Ok(1_234_567));
        assert_eq!(parse_plex("0"), Ok(0));
        for typed in [
            "0.500",
            "1,5",
            "1.5",
            "12,50",
            "1,2500",
            "1,250.5",
            "1,250.500",
            ",250",
            "1,250,",
            "-5",
            "12x",
            "1250,000",
            "99999999999999999999",
        ] {
            assert_eq!(
                parse_plex(typed),
                Err("Type a whole number of PLEX.".to_owned()),
                "{typed:?}"
            );
        }
        assert_eq!(parse_plex("  "), Err("Type the number of PLEX.".to_owned()));
    }
}
