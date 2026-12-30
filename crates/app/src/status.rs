//! The status line at the bottom of the window: activity, the front message, idle text, and the
//! message card over the page.
//!
//! The front message is the newest error, or the newest notice when there is no error; the others
//! follow newest first. An unread error opens the card with the newest one until Hide or Dismiss;
//! notices stay on the line and open every message on the card when asked. A notice marked
//! [`Notice::in_view`] is never covered by an error before it is read: it joins the error on the
//! card, and comes before read errors on the line. Equal neighbours fold into one message with a
//! `×<n>` tag when the later one arrives; two that were already shown apart stay apart.
//!
//! While a dialog is open, the card and the line's own message buttons stand above it, so a message
//! can still be read, hidden and dismissed. In a narrow window the line keeps one readable text:
//! the running work, or else the message without its buttons, which the card holds.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

pub mod library_log;
pub mod logfile;

mod card;

use std::sync::atomic::{AtomicU64, Ordering};

use egui::{
    Align, Area, Color32, Context, CornerRadius, FontId, Id, Label, Layout, Order, Panel, Rect,
    Response, RichText, Sense, Stroke, StrokeKind, Ui, UiBuilder, WidgetInfo, WidgetType, pos2,
    vec2,
};
use mop_esi::character_data::CharacterData;
use mop_esi::characters::Login;

use crate::build::prices::age_text;
use crate::kit;
use crate::session::Session;
use crate::theme::{Style, height, space, text};

pub const IDLE_TEXT: &str = "No market data yet";

/// The line's button height and the gap between buttons; the space between left and right parts.
pub(crate) const BUTTON_HEIGHT: f32 = 22.0;
pub(crate) const BTN_GAP: f32 = space::S;
const SECTION_GAP: f32 = 18.0;
const BUTTON_PAD: f32 = 10.0;
const BUTTON_HALF: f32 = BUTTON_HEIGHT * 0.5;
/// The message card's paddings, card top-row gap, tag height and line strip.
pub(crate) const PAD_Y: f32 = space::S;
pub(crate) const PAD_X: f32 = space::M;
pub(crate) const ROW_GAP: f32 = space::XS;
pub(crate) const TOP_ROW: f32 = BUTTON_HEIGHT;
pub(crate) const TAG_HEIGHT: f32 = height::TAG;
const TAG_PAD: f32 = 14.0;
pub(crate) const STRIP: f32 = 3.0;
/// The width kept for the level word on the line, so every message starts at the same place.
const LEVEL_WIDTH: f32 = 52.0;
const CUT_SLOP: f32 = 0.5;
/// The least width at which a cut text on the line still says something, about 18 letters.
const MIN_READABLE: f32 = 120.0;
/// Whether Hide was held down in the last frame.
const HIDE_HELD_ID: &str = "status hide held";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Notice,
    Error,
}

/// A button on the status line. A notice's own button also removes the notice; `Refresh all` does
/// not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Downloads and imports build `build` in the background.
    Update { build: u64 },
    /// Opens the newest release's notes.
    WhatsNew,
    /// Writes the restart flag, then closes the window so the installed version starts.
    RestartForUpdate,
    /// Refreshes every login character and The Forge prices.
    RefreshAll,
}

/// The number the next message gets.
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone)]
pub struct Notice {
    pub level: Level,
    pub text: String,
    pub action: Option<Action>,
    /// Whether an error may not cover this notice before the player has read it.
    in_view: bool,
    /// Tells this message from every other one, so a click stays with the message it began on.
    id: u64,
    times: u32,
    reading: Reading,
    stage: Stage,
}

/// Whether the player has put a message away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reading {
    Unread,
    /// Unread, and on screen when the mouse button went down on Hide.
    HidePressed,
    Read,
}

/// How far a message has come on its way to the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Pushed since the last frame.
    Arrived,
    /// Known to the line, but not yet painted as news on the card.
    Waiting,
    Painted,
}

impl PartialEq for Notice {
    fn eq(&self, other: &Self) -> bool {
        self.level == other.level && self.text == other.text && self.action == other.action
    }
}

impl Eq for Notice {}

impl Notice {
    pub fn info(text: impl Into<String>) -> Self {
        let text = text.into();
        logfile::write("notice", &text);
        Self {
            level: Level::Notice,
            text,
            action: None,
            in_view: false,
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            times: 1,
            reading: Reading::Unread,
            stage: Stage::Arrived,
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        let text = text.into();
        logfile::write("error", &text);
        Self {
            level: Level::Error,
            text,
            action: None,
            in_view: false,
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            times: 1,
            reading: Reading::Unread,
            stage: Stage::Arrived,
        }
    }

    pub fn with_action(mut self, action: Action) -> Self {
        self.action = Some(action);
        self
    }

    /// Keeps this notice in view beside any error until the player hides or dismisses it.
    pub fn in_view(mut self) -> Self {
        self.in_view = true;
        self
    }

    /// Whether an error may not cover this notice now.
    pub(crate) fn must_show(&self) -> bool {
        self.in_view && !self.is_read()
    }

    fn is_read(&self) -> bool {
        self.reading == Reading::Read
    }

    /// Whether this is an error the card has not painted yet.
    fn is_new_error(&self) -> bool {
        self.level == Level::Error && self.stage != Stage::Painted
    }

    /// How many times in a row this message came.
    pub fn times(&self) -> u32 {
        self.times
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CardView {
    None,
    Open,
    /// The newest unread error with the notices that must stay in view: how many are shown.
    Error(usize),
}

impl CardView {
    fn is_shown(self) -> bool {
        !matches!(self, Self::None)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Click {
    Refresh,
    Hide,
    Open,
    MessageAction { index: usize, action: Action },
    Dismiss { index: usize },
}

/// The text for a sales history run at its `day` of `total`, with `day` counting from one.
fn history_text(day: usize, total: usize) -> String {
    let unit = if total == 1 { "day" } else { "days" };
    format!("Market history: {day} of {total} {unit}")
}

/// The activity text to show: the caller's own first, else the sales history run's.
fn line_activity(activity: Option<&str>, ctx: &Context) -> Option<String> {
    match activity {
        Some(text) => Some(text.to_owned()),
        None => crate::markets::history_import::progress(ctx)
            .map(|(day, total)| history_text(day, total)),
    }
}

/// Draws the status line. Returns the action whose button was pressed, if any.
pub fn show(
    ui: &mut Ui,
    style: &Style,
    notices: &mut Vec<Notice>,
    activity: Option<&str>,
    idle: &str,
    characters: &str,
) -> Option<Action> {
    fold_neighbours(notices);
    let ctx = ui.ctx().clone();
    let activity = line_activity(activity, &ctx);
    let open_id = Id::new("status card open");
    let mut open = ui
        .data(|data| data.get_temp::<bool>(open_id))
        .unwrap_or(false);
    if notices.is_empty() && open {
        open = false;
        ui.data_mut(|data| data.insert_temp(open_id, false));
    }
    let unread_error = notices
        .iter()
        .rposition(|notice| notice.level == Level::Error && !notice.is_read());
    let on_error_card = error_card(notices, unread_error);
    let card_view = if open {
        CardView::Open
    } else if unread_error.is_some() {
        CardView::Error(on_error_card.len())
    } else {
        CardView::None
    };
    let front = front_index(notices);
    let order = display_order(notices);
    let has_fresh_error = notices.iter().any(Notice::is_new_error);
    // A dialog blocks every layer under it, the line's too.
    let above_dialog = ctx.memory(|memory| memory.top_modal_layer().is_some());
    let mut click = None;
    let bar = Panel::bottom("status")
        .exact_size(style.sizes.status_height)
        .resizable(false)
        .show_separator_line(false)
        .frame(bar_frame(style))
        .show(ui, |ui| {
            draw_line(
                ui,
                style,
                notices,
                front,
                card_view,
                LineContent {
                    activity: activity.as_deref(),
                    idle,
                    characters,
                    above_dialog,
                },
                &mut click,
            )
        });
    remember_hide_press(&ctx, notices, bar.inner, click);
    ui.painter().hline(
        bar.response.rect.x_range(),
        bar.response.rect.top(),
        Stroke::new(1.0, style.line),
    );
    if let CardView::None = card_view
        && let Some(index) = front
        && let Some(notice) = notices.get(index)
        && notice.level == Level::Error
    {
        let strip = Rect::from_min_max(
            pos2(bar.response.rect.left(), bar.response.rect.top()),
            pos2(bar.response.rect.left() + STRIP, bar.response.rect.bottom()),
        );
        ui.painter()
            .rect_filled(strip, CornerRadius::ZERO, style.neg);
    }
    if card_view.is_shown() {
        let indices = match card_view {
            CardView::Error(_) => on_error_card,
            CardView::Open => order,
            CardView::None => Vec::new(),
        };
        if !indices.is_empty() {
            let (layer, sizing) = card::show(
                &ctx,
                style,
                notices,
                &indices,
                card::Showing {
                    new_error: has_fresh_error,
                    above_dialog,
                },
                &mut click,
            );
            if has_fresh_error {
                ctx.move_to_top(layer);
                if !sizing {
                    for notice in notices.iter_mut() {
                        notice.stage = Stage::Painted;
                    }
                }
            }
        }
    }
    for notice in notices.iter_mut() {
        if notice.stage == Stage::Arrived {
            notice.stage = Stage::Waiting;
        }
    }
    apply_click(ui, notices, open_id, click)
}

/// Marks what is on screen when the mouse button goes down on Hide: only that is hidden when the
/// button comes up. An error of this very frame has not been painted yet, so it is left out.
fn remember_hide_press(
    ctx: &Context,
    notices: &mut [Notice],
    hide_down: bool,
    click: Option<Click>,
) {
    let id = Id::new(HIDE_HELD_ID);
    let clicked = click == Some(Click::Hide);
    let held = ctx.data(|data| data.get_temp::<bool>(id)).unwrap_or(false);
    if (hide_down || clicked) && !held {
        for notice in notices.iter_mut().filter(|notice| !notice.is_read()) {
            notice.reading = if notice.is_new_error() {
                Reading::Unread
            } else {
                Reading::HidePressed
            };
        }
    }
    ctx.data_mut(|data| data.insert_temp(id, hide_down && !clicked));
}

fn apply_click(
    ui: &Ui,
    notices: &mut Vec<Notice>,
    open_id: Id,
    click: Option<Click>,
) -> Option<Action> {
    let action = match click {
        Some(Click::Refresh) => Some(Action::RefreshAll),
        Some(Click::Hide) => {
            for notice in notices.iter_mut() {
                if notice.reading == Reading::HidePressed {
                    notice.reading = Reading::Read;
                }
            }
            ui.data_mut(|data| data.insert_temp(open_id, false));
            None
        }
        Some(Click::Open) => {
            ui.data_mut(|data| data.insert_temp(open_id, true));
            card::start_at_top(ui.ctx());
            None
        }
        Some(Click::MessageAction { index, action }) => {
            if index < notices.len() {
                notices.remove(index);
            }
            Some(action)
        }
        Some(Click::Dismiss { index }) => {
            if index < notices.len() {
                notices.remove(index);
            }
            None
        }
        None => None,
    };
    if notices.is_empty() {
        ui.data_mut(|data| data.insert_temp(open_id, false));
    }
    action
}

/// Folds a message that has just arrived into an equal one before it.
fn fold_neighbours(notices: &mut Vec<Notice>) {
    let mut index = 0_usize;
    while let Some(next) = index.checked_add(1)
        && next < notices.len()
    {
        let times = match (notices.get(index), notices.get(next)) {
            (Some(first), Some(second)) if first == second && second.stage == Stage::Arrived => {
                Some(first.times.checked_add(second.times).unwrap_or(first.times))
            }
            _ => None,
        };
        if let Some(times) = times {
            if let Some(first) = notices.get_mut(index) {
                first.times = times;
                first.reading = Reading::Unread;
                if first.stage == Stage::Painted {
                    first.stage = Stage::Waiting;
                }
            }
            notices.remove(next);
        } else {
            index = next;
        }
    }
}

/// The messages on the card an unread error opens: that error, then the notices it may not cover,
/// newest first.
fn error_card(notices: &[Notice], error: Option<usize>) -> Vec<usize> {
    let mut shown: Vec<usize> = error.into_iter().collect();
    shown.extend(
        (0..notices.len())
            .rev()
            .filter(|&index| Some(index) != error)
            .filter(|&index| notices.get(index).is_some_and(Notice::must_show)),
    );
    shown
}

fn front_index(notices: &[Notice]) -> Option<usize> {
    let error = notices
        .iter()
        .rposition(|notice| notice.level == Level::Error);
    // Only a read error gives way: a notice in view must not cover newer messages itself.
    let read_error = error
        .and_then(|index| notices.get(index))
        .is_some_and(Notice::is_read);
    let in_view = notices.iter().rposition(Notice::must_show);
    in_view
        .filter(|_| read_error)
        .or(error)
        .or_else(|| notices.len().checked_sub(1))
}

fn display_order(notices: &[Notice]) -> Vec<usize> {
    let Some(front) = front_index(notices) else {
        return Vec::new();
    };
    let mut order = Vec::with_capacity(notices.len());
    order.push(front);
    order.extend((0..notices.len()).rev().filter(|&index| index != front));
    order
}

fn level_label(level: Level) -> &'static str {
    match level {
        Level::Notice => "NOTICE",
        Level::Error => "ERROR",
    }
}

fn level_color(style: &Style, level: Level) -> Color32 {
    match level {
        Level::Notice => style.mute,
        Level::Error => style.neg,
    }
}

fn text_width(ui: &Ui, value: &str, font: FontId, color: Color32) -> f32 {
    ui.painter()
        .layout_no_wrap(value.to_owned(), font, color)
        .size()
        .x
}

fn button_width(ui: &Ui, style: &Style, label: &str) -> f32 {
    text_width(ui, label, text::LABEL.font(), style.text) + 2.0 * BUTTON_PAD
}

fn tag_width(ui: &Ui, style: &Style, label: &str) -> f32 {
    text_width(ui, label, text::SMALL.font(), style.mute) + TAG_PAD
}

fn run_width(widths: &[f32]) -> f32 {
    let mut total = 0.0;
    for (index, width) in widths.iter().enumerate() {
        if index > 0 {
            total += BTN_GAP;
        }
        total += *width;
    }
    total
}

fn split_widths(first: f32, second: f32, room: f32) -> (f32, f32) {
    if first + second <= room {
        return (first, second);
    }
    let half = room * 0.5;
    let first_shown = if first <= half {
        first
    } else if second <= half {
        (room - second).max(0.0)
    } else {
        half
    };
    let second_shown = (room - first_shown).min(second);
    (first_shown, second_shown)
}

fn set_click(click: &mut Option<Click>, value: Click) {
    if click.is_none() {
        *click = Some(value);
    }
}

/// What a button belongs to. Its id comes from this and not from its place, because egui gives a
/// click to whatever holds the pressed id when the mouse button is released.
#[derive(Debug, Clone, Copy, Hash)]
pub(crate) enum ButtonOf {
    Refresh,
    Hide,
    Open,
    Action(u64),
    Dismiss(u64),
}

fn button_at(ui: &mut Ui, style: &Style, rect: Rect, label: &str, of: ButtonOf) -> Response {
    let mut child = ui.new_child(
        UiBuilder::new()
            .id(Id::new(("status button", of)))
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    bar_button(&mut child, style, label)
}

/// One of the line's own message buttons. Above an open dialog it gets a layer of its own at the
/// same place, because the dialog covers the line.
fn line_button(
    ui: &mut Ui,
    style: &Style,
    rect: Rect,
    label: &str,
    of: ButtonOf,
    above_dialog: bool,
) -> Response {
    if !above_dialog {
        return button_at(ui, style, rect, label, of);
    }
    Area::new(Id::new(("status line button", of)))
        .order(Order::Tooltip)
        .fade_in(false)
        .constrain(false)
        .fixed_pos(rect.min)
        .show(ui.ctx(), |ui| {
            // The area takes the button's size, which keeps clicks off the dialog under it.
            ui.allocate_rect(rect, Sense::hover());
            ui.painter()
                .rect_filled(rect, CornerRadius::same(6), style.panel);
            button_at(ui, style, rect, label, of)
        })
        .inner
}

/// The bar's frame: the panel colour, 12 px at the sides, nothing above or below.
fn bar_frame(style: &Style) -> egui::Frame {
    egui::Frame::NONE
        .fill(style.panel)
        .inner_margin(egui::Margin {
            left: 12,
            right: 12,
            top: 0,
            bottom: 0,
        })
}

/// One bar button: 22 px tall, 10 px side padding, a 6 px radius, no fill, the line's outline and
/// the text colour. Drawn in a scope so the bar's spacing stays put.
fn bar_button(ui: &mut Ui, style: &Style, label: &str) -> Response {
    ui.scope(|ui| {
        let galley = ui
            .painter()
            .layout_no_wrap(label.to_owned(), text::LABEL.font(), style.text);
        let size = vec2(galley.size().x + 2.0 * BUTTON_PAD, BUTTON_HEIGHT);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        ui.painter().rect(
            rect,
            CornerRadius::same(6),
            Color32::TRANSPARENT,
            Stroke::new(1.0, style.line),
            StrokeKind::Inside,
        );
        ui.painter().galley(
            pos2(
                rect.center().x - galley.size().x * 0.5,
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            style.text,
        );
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), label));
        response
    })
    .inner
}

fn button_text(action: Action) -> &'static str {
    match action {
        Action::Update { .. } => "Update",
        Action::WhatsNew => "What's new",
        Action::RestartForUpdate => "Restart now",
        Action::RefreshAll => "Refresh all",
    }
}

fn plain_label(ui: &mut Ui, rect: Rect, value: &str, color: Color32) {
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    child.add(
        Label::new(RichText::new(value).font(text::LABEL.font()).color(color)).selectable(false),
    );
}

fn truncated_label(ui: &mut Ui, rect: Rect, value: &str, color: Color32) {
    if rect.width() <= 0.0 {
        return;
    }
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    child.add(Label::new(RichText::new(value).font(text::LABEL.font()).color(color)).truncate());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineButton {
    Refresh,
    Hide,
    More(usize),
    Messages(usize),
    OneMessage,
}

fn line_buttons(card_view: CardView, count: usize, one_message: bool) -> Vec<(LineButton, String)> {
    let mut buttons = vec![(LineButton::Refresh, "Refresh all".to_owned())];
    if card_view.is_shown() {
        buttons.push((LineButton::Hide, "Hide".to_owned()));
        if let CardView::Error(shown) = card_view
            && let Some(more) = count.checked_sub(shown).filter(|&more| more > 0)
        {
            buttons.push((LineButton::More(more), format!("{more} more")));
        }
    } else if count > 1 {
        buttons.push((LineButton::Messages(count), format!("{count} messages")));
    } else if count == 1 && one_message {
        buttons.push((LineButton::OneMessage, "1 message".to_owned()));
    }
    buttons
}

struct PlacedRight {
    button: LineButton,
    label: String,
    rect: Rect,
}

fn place_right(
    ui: &Ui,
    style: &Style,
    row: Rect,
    buttons: &[(LineButton, String)],
) -> (Vec<PlacedRight>, f32) {
    let widths: Vec<f32> = buttons
        .iter()
        .map(|(_, label)| button_width(ui, style, label))
        .collect();
    let total = run_width(&widths);
    let mut right = row.right();
    let y = row.center().y - BUTTON_HALF;
    let mut placed = Vec::with_capacity(buttons.len());
    for ((button, label), width) in buttons.iter().zip(widths) {
        let rect = Rect::from_min_size(pos2(right - width, y), vec2(width, BUTTON_HEIGHT));
        right -= width + BTN_GAP;
        placed.push(PlacedRight {
            button: *button,
            label: label.clone(),
            rect,
        });
    }
    (placed, row.right() - total)
}

/// Draws the buttons at the right. Returns whether the mouse button is down on Hide.
fn draw_right_buttons(
    ui: &mut Ui,
    style: &Style,
    placed: &[PlacedRight],
    above_dialog: bool,
    click: &mut Option<Click>,
) -> bool {
    let mut hide_down = false;
    for item in placed {
        let (of, value) = match item.button {
            LineButton::Refresh => (ButtonOf::Refresh, Click::Refresh),
            LineButton::Hide => (ButtonOf::Hide, Click::Hide),
            LineButton::More(_) | LineButton::Messages(_) | LineButton::OneMessage => {
                (ButtonOf::Open, Click::Open)
            }
        };
        // Refresh all is no message button: an open dialog keeps blocking it.
        let above = above_dialog && item.button != LineButton::Refresh;
        let response = line_button(ui, style, item.rect, &item.label, of, above);
        if item.button == LineButton::Hide {
            hide_down = response.is_pointer_button_down_on();
        }
        if response.clicked() {
            set_click(click, value);
        }
    }
    hide_down
}

struct MessagePlan {
    activity: Option<Rect>,
    level: Rect,
    text: Rect,
    cut: bool,
    /// Whether a text is cut so short that it says nothing.
    unreadable: bool,
    tag: Option<(String, Rect)>,
    action: Option<(Action, Rect)>,
    dismiss: Option<Rect>,
}

/// Whether `shown` of a text `natural` wide is too little to read.
fn is_unreadable(natural: f32, shown: f32) -> bool {
    shown + CUT_SLOP < natural.min(MIN_READABLE)
}

/// The message alone, for a line with no room for its count and buttons: the card has them.
fn plan_text_only(
    ui: &Ui,
    style: &Style,
    row: Rect,
    left_right: f32,
    notice: &Notice,
) -> MessagePlan {
    let level = Rect::from_min_size(row.left_top(), vec2(LEVEL_WIDTH, row.height()));
    let left = level.right() + space::M;
    let room = (left_right - left).max(0.0);
    let natural = text_width(ui, &notice.text, text::LABEL.font(), style.text);
    MessagePlan {
        activity: None,
        level,
        text: Rect::from_min_size(pos2(left, row.top()), vec2(room, row.height())),
        cut: natural > room + CUT_SLOP,
        unreadable: is_unreadable(natural, room),
        tag: None,
        action: None,
        dismiss: None,
    }
}

fn plan_message(
    ui: &Ui,
    style: &Style,
    row: Rect,
    left_right: f32,
    notice: &Notice,
    activity: Option<&str>,
) -> MessagePlan {
    let dismiss_width = button_width(ui, style, "Dismiss");
    let action_width = notice
        .action
        .map(|action| button_width(ui, style, button_text(action)))
        .unwrap_or(0.0);
    let tag_label = (notice.times > 1).then(|| format!("×{}", notice.times));
    let tag_pixel = tag_label
        .as_deref()
        .map(|tag| tag_width(ui, style, tag))
        .unwrap_or(0.0);
    let span = (left_right - row.left()).max(0.0);
    let mut fixed = LEVEL_WIDTH + space::M + BTN_GAP + dismiss_width;
    if notice.action.is_some() {
        fixed += BTN_GAP + action_width;
    }
    let show_tag = tag_pixel > 0.0 && span >= fixed + BTN_GAP + tag_pixel;
    let mut trail = dismiss_width;
    if notice.action.is_some() {
        trail += BTN_GAP + action_width;
    }
    if show_tag {
        trail += BTN_GAP + tag_pixel;
    }
    let trailing_left = left_right - trail;
    let text_right = trailing_left - BTN_GAP;
    let natural = text_width(ui, &notice.text, text::LABEL.font(), style.text);
    let mut activity_unreadable = false;
    let (activity_width, text_room) = match activity {
        Some(value) => {
            let activity_natural = text_width(ui, value, text::LABEL.font(), style.mute);
            let pool = (text_right - row.left() - SECTION_GAP - LEVEL_WIDTH - space::M).max(0.0);
            let (activity_shown, text_shown) = split_widths(activity_natural, natural, pool);
            activity_unreadable = is_unreadable(activity_natural, activity_shown);
            (activity_shown, text_shown)
        }
        None => {
            let room = (text_right - row.left() - LEVEL_WIDTH - space::M).max(0.0);
            (0.0, room)
        }
    };
    let mut x = row.left();
    let activity_rect = activity.map(|_| {
        let rect = Rect::from_min_size(pos2(x, row.top()), vec2(activity_width, row.height()));
        x += activity_width + SECTION_GAP;
        rect
    });
    let level_rect = Rect::from_min_size(pos2(x, row.top()), vec2(LEVEL_WIDTH, row.height()));
    x += LEVEL_WIDTH + space::M;
    let text_rect = Rect::from_min_size(pos2(x, row.top()), vec2(text_room, row.height()));
    let cut = natural > text_room + CUT_SLOP;
    let button_y = row.center().y - BUTTON_HALF;
    let mut tx = trailing_left;
    if show_tag {
        tx += tag_pixel + BTN_GAP;
    }
    let tag = tag_label.and_then(|value| {
        if !show_tag {
            return None;
        }
        let rect = Rect::from_min_size(
            pos2(
                x + natural.min(text_room) + BTN_GAP,
                row.center().y - TAG_HEIGHT * 0.5,
            ),
            vec2(tag_pixel, TAG_HEIGHT),
        );
        Some((value, rect))
    });
    let action = match notice.action {
        Some(action) => {
            let rect = Rect::from_min_size(pos2(tx, button_y), vec2(action_width, BUTTON_HEIGHT));
            tx += action_width + BTN_GAP;
            Some((action, rect))
        }
        None => None,
    };
    let dismiss = Rect::from_min_size(pos2(tx, button_y), vec2(dismiss_width, BUTTON_HEIGHT));
    MessagePlan {
        activity: activity_rect,
        level: level_rect,
        text: text_rect,
        cut,
        unreadable: activity_unreadable || is_unreadable(natural, text_room),
        tag,
        action,
        dismiss: Some(dismiss),
    }
}

fn draw_message_plan(
    ui: &mut Ui,
    style: &Style,
    notice: &Notice,
    front_index: usize,
    content: LineContent<'_>,
    plan: &MessagePlan,
    click: &mut Option<Click>,
) {
    if let (Some(value), Some(rect)) = (content.activity, plan.activity) {
        truncated_label(ui, rect, value, style.mute);
    }
    plain_label(
        ui,
        plan.level,
        level_label(notice.level),
        level_color(style, notice.level),
    );
    truncated_label(ui, plan.text, &notice.text, style.text);
    if let Some((label, rect)) = &plan.tag {
        let mut child = ui.new_child(UiBuilder::new().max_rect(*rect));
        kit::tag(&mut child, style, label, kit::Tone::Plain);
    }
    if let Some((action, rect)) = plan.action {
        let label = button_text(action);
        if button_at(ui, style, rect, label, ButtonOf::Action(notice.id)).clicked() {
            set_click(
                click,
                Click::MessageAction {
                    index: front_index,
                    action,
                },
            );
        }
    }
    if let Some(rect) = plan.dismiss
        && line_button(
            ui,
            style,
            rect,
            "Dismiss",
            ButtonOf::Dismiss(notice.id),
            content.above_dialog,
        )
        .clicked()
    {
        set_click(click, Click::Dismiss { index: front_index });
    }
}

fn draw_idle(ui: &mut Ui, style: &Style, rect: Rect, idle: &str, characters: &str) {
    if rect.width() <= 0.0 {
        return;
    }
    let dot = "·";
    let color = style.mute;
    let idle_width = text_width(ui, idle, text::LABEL.font(), color);
    if characters.is_empty() {
        truncated_label(ui, rect, idle, color);
        return;
    }
    let chars_width = text_width(ui, characters, text::LABEL.font(), color);
    let dot_width = text_width(ui, dot, text::LABEL.font(), color);
    let usable = (rect.width() - 2.0 * SECTION_GAP - dot_width).max(0.0);
    let (idle_shown, chars_shown) = split_widths(idle_width, chars_width, usable);
    let idle_rect = Rect::from_min_size(rect.left_top(), vec2(idle_shown, rect.height()));
    truncated_label(ui, idle_rect, idle, color);
    let dot_rect = Rect::from_min_size(
        pos2(rect.left() + idle_shown + SECTION_GAP, rect.top()),
        vec2(dot_width, rect.height()),
    );
    plain_label(ui, dot_rect, dot, color);
    let chars_rect = Rect::from_min_size(
        pos2(dot_rect.right() + SECTION_GAP, rect.top()),
        vec2(chars_shown, rect.height()),
    );
    truncated_label(ui, chars_rect, characters, color);
}

#[derive(Clone, Copy)]
struct LineContent<'a> {
    activity: Option<&'a str>,
    idle: &'a str,
    characters: &'a str,
    /// Whether a dialog is open, which the message buttons must stand above.
    above_dialog: bool,
}

/// Draws the line. Returns whether the mouse button is down on Hide.
fn draw_line(
    ui: &mut Ui,
    style: &Style,
    notices: &[Notice],
    front: Option<usize>,
    card_view: CardView,
    content: LineContent<'_>,
    click: &mut Option<Click>,
) -> bool {
    let row = ui.max_rect();
    let count = notices.len();
    let message = front
        .and_then(|index| Some((index, notices.get(index)?)))
        .filter(|_| !card_view.is_shown());
    let place = |one_message: bool| {
        let buttons = line_buttons(card_view, count, one_message);
        let (placed, left) = place_right(ui, style, row, &buttons);
        (placed, left - SECTION_GAP)
    };
    let (mut placed, mut left_right) = place(false);
    let mut plan = message
        .map(|(_, notice)| plan_message(ui, style, row, left_right, notice, content.activity));
    if count == 1
        && plan
            .as_ref()
            .is_some_and(|plan| plan.cut || plan.unreadable)
    {
        (placed, left_right) = place(true);
        plan = message
            .map(|(_, notice)| plan_message(ui, style, row, left_right, notice, content.activity));
    }
    // Two texts cut to nothing help nobody: the work that runs stays, and the message opens on
    // the card. Without running work the message stays and its buttons go.
    if plan.as_ref().is_some_and(|plan| plan.unreadable) {
        plan = message
            .filter(|_| content.activity.is_none())
            .map(|(_, notice)| plan_text_only(ui, style, row, left_right, notice));
    }
    let hide_down = draw_right_buttons(ui, style, &placed, content.above_dialog, click);
    let left_rect = Rect::from_min_max(pos2(row.left(), row.top()), pos2(left_right, row.bottom()));
    if let (Some((index, notice)), Some(plan)) = (message, plan.as_ref()) {
        draw_message_plan(ui, style, notice, index, content, plan, click);
    } else if let Some(value) = content.activity {
        truncated_label(ui, left_rect, value, style.mute);
    } else {
        draw_idle(ui, style, left_rect, content.idle, content.characters);
    }
    hide_down
}

/// The login characters' line: `<name>: login expired` for an expired login, otherwise
/// `<name>: <age>` when its data holds any kind. Empty when there is nothing to say.
pub(crate) fn characters_text(session: &Session, now: i64) -> String {
    session
        .characters()
        .iter()
        .filter_map(|character| match character.login {
            Login::Expired => Some(format!("{}: login expired", character.name)),
            Login::Ok => session
                .character_data(character.id)
                .and_then(oldest_of)
                .map(|fetched_at| {
                    format!(
                        "{}: {}",
                        character.name,
                        age_text(now.saturating_sub(fetched_at))
                    )
                }),
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

/// The oldest fetch time among one character's kinds of data.
fn oldest_of(held: &CharacterData) -> Option<i64> {
    let assets = held.assets.as_ref().map(|fetched| fetched.fetched_at);
    let orders = held.orders.as_ref().map(|fetched| fetched.fetched_at);
    let jobs = held.jobs.as_ref().map(|fetched| fetched.fetched_at);
    let wallet = held.wallet.as_ref().map(|fetched| fetched.fetched_at);
    [assets, orders, jobs, wallet].into_iter().flatten().min()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use mop_core::money::Money;
    use mop_esi::character_data::{CharacterData, Fetched};
    use mop_esi::characters::{Character, Login};
    use mop_esi::places::StructureNames;

    use egui::{Id, Margin, Rect, pos2, vec2};
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::{
        Action, IDLE_TEXT, Notice, Stage, bar_frame, button_text, card, characters_text, show,
    };
    use crate::session::eve::NoEve;
    use crate::session::{Saved, Session};
    use crate::theme::Style;

    const NOW: i64 = 1_000_000;
    const WIDTH: f32 = 1024.0;
    const HEIGHT: f32 = 640.0;
    /// One frame at 60 a second, so a scroll takes several frames as it does on screen.
    const FRAME: f32 = 1.0 / 60.0;

    fn character(id: u64, name: &str, login: Login) -> Character {
        Character {
            id,
            name: name.to_owned(),
            scopes: BTreeSet::new(),
            added_at: 0,
            login,
        }
    }

    fn fetched<T>(data: T, fetched_at: i64) -> Fetched<T> {
        Fetched {
            data,
            fetched_at,
            last_modified: None,
            expires: None,
        }
    }

    fn wallet_data(character_id: u64, fetched_at: i64) -> CharacterData {
        let mut data = CharacterData::new(character_id);
        data.wallet = Some(fetched(Money::ZERO, fetched_at));
        data
    }

    fn session(characters: Vec<Character>, data: Vec<CharacterData>) -> Session {
        let mut session = Session::new(Box::new(NoEve));
        session.set_saved(Saved {
            characters,
            data,
            structures: StructureNames::new(),
        });
        session
    }

    #[test]
    fn an_ok_login_shows_its_age_and_an_expired_one_says_so() {
        let session = session(
            vec![
                character(1, "Main", Login::Ok),
                character(2, "Alt", Login::Expired),
            ],
            vec![wallet_data(1, NOW - 7_200)],
        );
        assert_eq!(
            characters_text(&session, NOW),
            "Main: 2h · Alt: login expired"
        );
    }

    #[test]
    fn the_oldest_kind_decides_the_age() {
        let mut data = wallet_data(1, NOW - 10_800);
        data.orders = Some(fetched(Vec::new(), NOW - 3_600));
        let session = session(vec![character(1, "Main", Login::Ok)], vec![data]);
        assert_eq!(characters_text(&session, NOW), "Main: 3h");
    }

    #[test]
    fn an_expired_login_without_data_says_so_and_an_ok_one_without_data_is_left_out() {
        let session = session(
            vec![
                character(1, "Alt", Login::Expired),
                character(2, "Third", Login::Ok),
            ],
            Vec::new(),
        );
        assert_eq!(characters_text(&session, NOW), "Alt: login expired");
    }

    #[test]
    fn no_characters_says_nothing_and_a_future_fetch_is_zero() {
        assert_eq!(characters_text(&session(Vec::new(), Vec::new()), NOW), "");
        let session = session(
            vec![character(1, "Main", Login::Ok)],
            vec![wallet_data(1, NOW + 60)],
        );
        assert_eq!(characters_text(&session, NOW), "Main: 0s");
    }

    /// The bar's state: its notices and the action the last frame returned.
    struct Bar {
        notices: Vec<Notice>,
        action: Option<Action>,
        bottom: f32,
        activity: Option<String>,
        idle: String,
        characters: String,
        /// Whether a dialog is open over the page.
        dialog: bool,
    }

    fn bar_with(
        notices: Vec<Notice>,
        activity: Option<&str>,
        idle: &str,
        characters: &str,
    ) -> Harness<'static, Bar> {
        let style = Style::eve_dense();
        let state = Bar {
            notices,
            action: None,
            bottom: 0.0,
            activity: activity.map(str::to_owned),
            idle: idle.to_owned(),
            characters: characters.to_owned(),
            dialog: false,
        };
        Harness::builder()
            .with_size(vec2(WIDTH, HEIGHT))
            .with_max_steps(16)
            .with_step_dt(FRAME)
            .build_ui_state(
                move |ui, bar: &mut Bar| {
                    style.apply(ui.ctx());
                    bar.bottom = ui.max_rect().bottom();
                    let Bar {
                        notices,
                        action,
                        activity,
                        idle,
                        characters,
                        ..
                    } = bar;
                    if let Some(next) =
                        show(ui, &style, notices, activity.as_deref(), idle, characters)
                    {
                        *action = Some(next);
                    }
                    if bar.dialog {
                        egui::Modal::new(Id::new("test dialog")).show(ui.ctx(), |ui| {
                            ui.set_min_size(vec2(600.0, 400.0));
                            ui.label("A dialog");
                        });
                    }
                },
                state,
            )
    }

    fn bar(notices: Vec<Notice>) -> Harness<'static, Bar> {
        bar_with(notices, None, IDLE_TEXT, "")
    }

    fn settle(harness: &mut Harness<'_, Bar>) {
        harness.run_steps(5);
    }

    fn click(harness: &mut Harness<'_, Bar>, label: &str) {
        harness.get_by_label(label).click();
        settle(harness);
    }

    fn click_nth(harness: &mut Harness<'_, Bar>, label: &str, index: usize) {
        harness
            .get_all_by_label(label)
            .nth(index)
            .expect("the button")
            .click();
        settle(harness);
    }

    fn shown(harness: &Harness<'_, Bar>, text: &str) -> bool {
        harness.query_all_by_label(text).next().is_some()
    }

    fn card_rect(harness: &Harness<'_, Bar>) -> Option<Rect> {
        harness
            .ctx
            .memory(|memory| memory.area_rect(Id::new(card::CARD_ID)))
    }

    /// The card's place when it was drawn in the last frame.
    fn card_rect_shown(harness: &Harness<'_, Bar>) -> Option<Rect> {
        let drawn = harness.ctx.memory(|memory| {
            memory
                .areas()
                .visible_layer_ids()
                .iter()
                .any(|layer| layer.id == Id::new(card::CARD_ID))
        });
        drawn.then(|| card_rect(harness)).flatten()
    }

    fn overlaps(a: Rect, b: Rect) -> bool {
        a.left() < b.right() - 0.5
            && b.left() < a.right() - 0.5
            && a.top() < b.bottom() - 0.5
            && b.top() < a.bottom() - 0.5
    }

    fn window() -> Rect {
        Rect::from_min_max(pos2(0.0, 0.0), pos2(WIDTH, HEIGHT))
    }

    fn texts(harness: &Harness<'_, Bar>) -> Vec<String> {
        harness
            .state()
            .notices
            .iter()
            .map(|notice| notice.text.clone())
            .collect()
    }

    #[test]
    fn the_bar_frame_is_the_panel_with_12_px_sides() {
        let style = Style::eve_dense();
        let frame = bar_frame(&style);
        assert_eq!(frame.fill, style.panel);
        assert_eq!(
            frame.inner_margin,
            Margin {
                left: 12,
                right: 12,
                top: 0,
                bottom: 0,
            }
        );
    }

    #[test]
    fn the_refresh_button_is_compact_inside_the_bar_and_refreshes() {
        let size = Style::eve_dense().sizes.status_height;
        let mut harness = bar(Vec::new());
        settle(&mut harness);
        let rect = harness.get_by_label("Refresh all").rect();
        assert_eq!(rect.height(), 22.0);
        let bottom = harness.state().bottom;
        assert!(rect.top() >= bottom - size, "{rect:?} below {bottom}");
        assert!(rect.bottom() <= bottom, "{rect:?} below {bottom}");
        click(&mut harness, "Refresh all");
        assert_eq!(harness.state().action, Some(Action::RefreshAll));
    }

    #[test]
    fn the_sales_history_progress_shows_on_the_line_with_its_day_count() {
        use crate::markets::history_import::set_progress_for_test;

        let mut harness = bar(Vec::new());
        set_progress_for_test(&harness.ctx, 11, 30);
        settle(&mut harness);
        assert!(shown(&harness, "Market history: 12 of 30 days"));
        assert!(!shown(&harness, "No market data yet"));

        let mut harness = bar(Vec::new());
        set_progress_for_test(&harness.ctx, 0, 1);
        settle(&mut harness);
        assert!(shown(&harness, "Market history: 1 of 1 day"));
    }

    #[test]
    fn a_callers_activity_goes_before_the_sales_history_progress() {
        use crate::markets::history_import::set_progress_for_test;

        let mut harness = bar_with(Vec::new(), Some("Downloading version 0.2.0"), IDLE_TEXT, "");
        set_progress_for_test(&harness.ctx, 11, 30);
        settle(&mut harness);
        assert!(shown(&harness, "Downloading version 0.2.0"));
        assert!(!shown(&harness, "Market history: 12 of 30 days"));
    }

    #[test]
    fn an_error_shows_its_level_and_text_and_dismiss_removes_it() {
        let mut harness = bar(vec![Notice::error("Prices could not be read")]);
        settle(&mut harness);
        assert!(harness.query_by_label("ERROR").is_some());
        assert!(harness.query_by_label("Prices could not be read").is_some());
        click(&mut harness, "Dismiss");
        assert!(harness.state().notices.is_empty());
    }

    #[test]
    fn the_update_buttons_say_what_they_do() {
        assert_eq!(button_text(Action::WhatsNew), "What's new");
        assert_eq!(button_text(Action::RestartForUpdate), "Restart now");
    }

    fn long_error() -> String {
        format!(
            "Could not log in: EVE's login server answered 400: {}",
            "The authorization code is expired, was already used, or was issued to another application. "
                .repeat(2)
        )
    }

    #[test]
    fn a_new_long_error_over_two_older_notices_shows_on_the_card_at_once() {
        let error = long_error();
        let mut harness = bar(vec![
            Notice::info("First old notice"),
            Notice::info("Second old notice"),
            Notice::error(error.clone()),
        ]);
        settle(&mut harness);
        assert!(shown(&harness, &error));
        assert!(shown(&harness, "ERROR"));
        assert!(shown(&harness, "2 more"));
        assert!(shown(&harness, "Hide"));
        assert!(!shown(&harness, "First old notice"));
        assert!(!shown(&harness, "Second old notice"));
    }

    #[test]
    fn the_whole_error_text_is_inside_the_card_and_window_and_not_cut() {
        let spaced = long_error();
        let unspaced = "x".repeat(400);
        for text in [spaced, unspaced] {
            let mut harness = bar(vec![Notice::error(text.clone())]);
            settle(&mut harness);
            let card = card_rect(&harness).expect("the card has a rect");
            assert!(card.left() >= 12.0 - 0.5, "{card:?}");
            assert!((card.right() - (WIDTH - 12.0)).abs() < 0.6, "{card:?}");
            assert!(
                (card.bottom() - (HEIGHT - 28.0 - 12.0)).abs() < 0.6,
                "{card:?}"
            );
            assert!((card.width() - 480.0).abs() < 0.6, "{card:?}");
            let rect = harness.get_by_label(&text).rect();
            assert!(rect.height() > 30.0, "not several lines: {rect:?}");
            assert!(rect.left() >= card.left(), "{rect:?} in {card:?}");
            assert!(rect.right() <= card.right(), "{rect:?} in {card:?}");
            assert!(rect.top() >= card.top(), "{rect:?} in {card:?}");
            assert!(rect.bottom() <= card.bottom(), "{rect:?} in {card:?}");
            let window = window();
            assert!(rect.left() >= window.left() && rect.right() <= window.right());
            assert!(rect.top() >= window.top() && rect.bottom() <= window.bottom());
        }
    }

    #[test]
    fn a_later_notice_does_not_take_the_front_from_an_error() {
        let mut harness = bar(vec![
            Notice::error("Old error"),
            Notice::info("Later notice"),
        ]);
        settle(&mut harness);
        assert!(shown(&harness, "Old error"));
        assert!(!shown(&harness, "Later notice"));
        assert!(shown(&harness, "1 more"));
        click(&mut harness, "Hide");
        assert!(shown(&harness, "Old error"));
        assert!(!shown(&harness, "Later notice"));
        assert!(shown(&harness, "ERROR"));
    }

    #[test]
    fn a_notice_kept_in_view_shows_beside_a_newer_error_until_it_is_hidden() {
        let mut harness = bar(vec![
            Notice::info("Older notice"),
            Notice::info("The app went back").in_view(),
        ]);
        settle(&mut harness);
        assert!(card_rect(&harness).is_none(), "no card without an error");
        assert!(shown(&harness, "The app went back"));

        harness
            .state_mut()
            .notices
            .push(Notice::error("First error"));
        harness
            .state_mut()
            .notices
            .push(Notice::error("Later error"));
        settle(&mut harness);
        assert!(shown(&harness, "Later error"));
        assert!(shown(&harness, "The app went back"));
        assert!(!shown(&harness, "First error"));
        assert!(!shown(&harness, "Older notice"));
        assert!(shown(&harness, "2 more"));

        click(&mut harness, "Hide");
        assert!(shown(&harness, "Later error"));
        assert!(!shown(&harness, "The app went back"));
        assert_eq!(harness.state().notices.len(), 4);
    }

    #[test]
    fn a_notice_kept_in_view_does_not_cover_newer_messages() {
        let mut harness = bar(vec![
            Notice::info("The app went back").in_view(),
            Notice::info("Newer notice"),
        ]);
        settle(&mut harness);
        assert!(shown(&harness, "Newer notice"));
        assert!(!shown(&harness, "The app went back"));

        click(&mut harness, "2 messages");
        harness.state_mut().notices.push(Notice::error("New error"));
        settle(&mut harness);
        let error = harness.get_by_label("New error").rect();
        let kept = harness.get_by_label("The app went back").rect();
        assert!(error.bottom() < kept.top(), "{error:?} {kept:?}");
    }

    #[test]
    fn a_notice_kept_in_view_comes_before_a_read_error_and_can_be_dismissed() {
        let mut harness = bar(vec![Notice::error("Old error")]);
        settle(&mut harness);
        click(&mut harness, "Hide");
        harness
            .state_mut()
            .notices
            .push(Notice::info("The app went back").in_view());
        settle(&mut harness);
        assert!(shown(&harness, "The app went back"));
        assert!(!shown(&harness, "Old error"));

        harness.state_mut().notices.push(Notice::error("New error"));
        settle(&mut harness);
        assert!(shown(&harness, "New error"));
        assert!(shown(&harness, "The app went back"));
        assert!(shown(&harness, "1 more"));
        click_nth(&mut harness, "Dismiss", 1);
        assert_eq!(
            texts(&harness),
            vec!["Old error".to_owned(), "New error".to_owned()]
        );
    }

    #[test]
    fn two_unread_errors_show_the_newest_and_dismiss_brings_the_other() {
        let mut harness = bar(vec![
            Notice::error("First error"),
            Notice::error("Second error"),
        ]);
        settle(&mut harness);
        assert!(shown(&harness, "Second error"));
        assert!(!shown(&harness, "First error"));
        assert!(shown(&harness, "1 more"));
        click(&mut harness, "Dismiss");
        assert!(shown(&harness, "First error"));
        assert!(!shown(&harness, "Second error"));
        assert_eq!(texts(&harness), vec!["First error".to_owned()]);
    }

    #[test]
    fn dismiss_on_the_second_of_three_open_messages_removes_only_that_one() {
        let mut harness = bar(vec![
            Notice::info("Alpha"),
            Notice::info("Beta"),
            Notice::info("Gamma"),
        ]);
        settle(&mut harness);
        click(&mut harness, "3 messages");
        assert_eq!(harness.get_all_by_label("Dismiss").count(), 3);
        click_nth(&mut harness, "Dismiss", 1);
        assert_eq!(
            texts(&harness),
            vec!["Alpha".to_owned(), "Gamma".to_owned()]
        );
        assert!(shown(&harness, "Alpha"));
        assert!(shown(&harness, "Gamma"));
        assert!(!shown(&harness, "Beta"));
    }

    #[test]
    fn the_action_button_of_one_message_among_three_returns_its_own_action() {
        let mut harness = bar(vec![
            Notice::info("Alpha").with_action(Action::Update { build: 1 }),
            Notice::info("Beta").with_action(Action::WhatsNew),
            Notice::info("Gamma").with_action(Action::Update { build: 3 }),
        ]);
        settle(&mut harness);
        click(&mut harness, "3 messages");
        click(&mut harness, "What's new");
        assert_eq!(harness.state().action, Some(Action::WhatsNew));
        assert_eq!(
            texts(&harness),
            vec!["Alpha".to_owned(), "Gamma".to_owned()]
        );
        assert!(!shown(&harness, "Beta"));
    }

    #[test]
    fn the_same_error_twice_folds_and_hide_then_a_third_push_opens_it_again() {
        let mut harness = bar(vec![
            Notice::error("Same error"),
            Notice::error("Same error"),
        ]);
        settle(&mut harness);
        assert_eq!(texts(&harness), vec!["Same error".to_owned()]);
        assert_eq!(harness.state().notices.len(), 1);
        assert_eq!(harness.state().notices[0].times, 2);
        assert!(shown(&harness, "×2"));
        click(&mut harness, "Hide");
        assert!(shown(&harness, "Same error"));
        assert!(shown(&harness, "ERROR"));
        assert!(shown(&harness, "×2"));
        assert!(!shown(&harness, "Hide"));
        assert_eq!(harness.state().notices.len(), 1);
        harness
            .state_mut()
            .notices
            .push(Notice::error("Same error"));
        settle(&mut harness);
        assert_eq!(harness.state().notices.len(), 1);
        assert_eq!(harness.state().notices[0].times, 3);
        assert!(shown(&harness, "×3"));
        assert!(shown(&harness, "Hide"));
        harness.state_mut().notices = vec![Notice::info("A"), Notice::info("B"), Notice::info("A")];
        settle(&mut harness);
        assert_eq!(
            texts(&harness),
            vec!["A".to_owned(), "B".to_owned(), "A".to_owned()]
        );
        assert!(!shown(&harness, "×2"));
    }

    #[test]
    fn hide_keeps_every_message_and_opens_all_again_and_refresh_all_keeps_them() {
        let mut harness = bar(vec![
            Notice::info("Alpha"),
            Notice::info("Beta"),
            Notice::info("Gamma"),
        ]);
        settle(&mut harness);
        assert!(shown(&harness, "Gamma"));
        assert!(shown(&harness, "3 messages"));
        click(&mut harness, "3 messages");
        assert!(shown(&harness, "Alpha"));
        assert!(shown(&harness, "Beta"));
        assert!(shown(&harness, "Gamma"));
        assert!(shown(&harness, "Hide"));
        click(&mut harness, "Hide");
        assert_eq!(harness.state().notices.len(), 3);
        assert!(shown(&harness, "Gamma"));
        assert!(shown(&harness, "3 messages"));
        assert!(!shown(&harness, "Hide"));
        assert!(!shown(&harness, "Alpha"));
        assert!(!shown(&harness, "Beta"));
        click(&mut harness, "3 messages");
        assert!(shown(&harness, "Alpha"));
        assert!(shown(&harness, "Beta"));
        assert!(shown(&harness, "Gamma"));
        click(&mut harness, "Refresh all");
        assert_eq!(harness.state().action, Some(Action::RefreshAll));
        assert_eq!(harness.state().notices.len(), 3);
        assert!(shown(&harness, "Alpha"));
        assert!(shown(&harness, "Beta"));
        assert!(shown(&harness, "Gamma"));
    }

    #[test]
    fn a_short_notice_has_no_message_button_and_a_long_one_opens_its_full_text() {
        let mut harness = bar(vec![Notice::info("Short notice")]);
        settle(&mut harness);
        assert!(shown(&harness, "Short notice"));
        assert!(!shown(&harness, "1 message"));
        assert!(shown(&harness, "Dismiss"));
        assert!(shown(&harness, "Refresh all"));
        let long = "A very long message that will not fit on the status line ".repeat(8);
        let mut harness = bar(vec![Notice::info(long.clone())]);
        settle(&mut harness);
        assert!(shown(&harness, "1 message"));
        let line_rect = harness.get_by_label(&long).rect();
        assert!(line_rect.height() < 40.0, "{line_rect:?}");
        click(&mut harness, "1 message");
        let rect = harness.get_by_label(&long).rect();
        assert!(rect.height() > 40.0, "{rect:?}");
        let card = card_rect(&harness).expect("the card has a rect");
        assert!(rect.left() >= card.left() && rect.right() <= card.right());
        assert_eq!(harness.state().notices.len(), 1);
        assert!(shown(&harness, "Hide"));
    }

    #[test]
    fn activity_and_a_message_show_together_and_an_error_card_shows_during_activity() {
        let mut harness = bar_with(
            vec![Notice::info("Short notice")],
            Some("Refreshing the prices"),
            IDLE_TEXT,
            "",
        );
        settle(&mut harness);
        assert!(shown(&harness, "Refreshing the prices"));
        assert!(shown(&harness, "Short notice"));
        let mut harness = bar_with(
            vec![Notice::error("Something failed")],
            Some("Checking for updates"),
            IDLE_TEXT,
            "",
        );
        settle(&mut harness);
        assert!(shown(&harness, "Checking for updates"));
        assert!(shown(&harness, "Something failed"));
        assert!(shown(&harness, "ERROR"));
        assert!(shown(&harness, "Hide"));
        let card = card_rect(&harness).expect("the card has a rect");
        let activity = harness.get_by_label("Checking for updates").rect();
        assert!(activity.top() >= card.bottom(), "{activity:?} {card:?}");
    }

    #[test]
    fn an_open_card_stays_in_place_in_the_very_frame_a_message_comes_or_goes() {
        let mut harness = bar(vec![Notice::info("Alpha"), Notice::info("Beta")]);
        settle(&mut harness);
        click(&mut harness, "2 messages");
        let before = card_rect(&harness).expect("the card has a rect");
        harness
            .state_mut()
            .notices
            .push(Notice::error(long_error()));
        harness.step();
        let after = card_rect(&harness).expect("the card has a rect");
        assert!(after.height() > before.height() + 40.0, "{after:?}");
        assert!((after.bottom() - before.bottom()).abs() < 0.6, "{after:?}");
        assert!(shown(&harness, &long_error()));
        assert_eq!(harness.get_all_by_label("Dismiss").count(), 3);
    }

    #[test]
    fn a_drawn_card_leaves_no_error_marked_as_new() {
        let mut harness = bar(vec![Notice::error("First"), Notice::error("Second")]);
        settle(&mut harness);
        assert!(
            harness
                .state()
                .notices
                .iter()
                .all(|notice| notice.stage == Stage::Painted)
        );
        assert!(
            harness
                .state()
                .notices
                .iter()
                .all(|notice| !notice.is_read())
        );
    }

    #[test]
    fn the_card_breaks_its_text_between_words() {
        let style = Style::eve_dense();
        let harness = bar(Vec::new());
        let galley = card::wrapped_galley(&harness.ctx, &style, &long_error(), 454.0);
        assert!(galley.rows.len() > 1);
        for row in galley.rows.iter().take(galley.rows.len() - 1) {
            assert!(row.text().ends_with(' '), "{:?}", row.text());
        }
    }

    /// Presses the mouse on `label`, lets `change` happen while it is down, then releases it.
    fn press_change_release(
        harness: &mut Harness<'_, Bar>,
        label: &str,
        change: impl FnOnce(&mut Bar),
    ) {
        let pos = harness.get_by_label(label).rect().center();
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        harness.event(egui::Event::PointerMoved(pos));
        harness.event(button(true));
        harness.step();
        change(harness.state_mut());
        harness.step();
        harness.event(button(false));
        settle(harness);
    }

    #[test]
    fn a_click_never_lands_on_a_message_that_arrives_while_the_button_is_down() {
        let mut harness = bar(vec![Notice::error("Error A")]);
        settle(&mut harness);
        press_change_release(&mut harness, "Dismiss", |bar| {
            bar.notices.push(Notice::error("Error B"));
        });
        assert!(texts(&harness).contains(&"Error B".to_owned()));
        assert!(shown(&harness, "Error B"));

        let mut harness = bar_with(
            vec![Notice::info("Short notice")],
            Some("Downloading version 0.2.0"),
            IDLE_TEXT,
            "",
        );
        settle(&mut harness);
        press_change_release(&mut harness, "Dismiss", |bar| {
            bar.activity = None;
            bar.notices
                .push(Notice::info("Version 0.2.0 is ready").with_action(Action::RestartForUpdate));
        });
        assert_eq!(harness.state().action, None);
        assert!(texts(&harness).contains(&"Version 0.2.0 is ready".to_owned()));
    }

    #[test]
    fn a_new_error_scrolls_an_open_card_to_its_top() {
        let notices = (1..=40)
            .map(|index| Notice::info(format!("Message number {index}")))
            .collect();
        let mut harness = bar(notices);
        settle(&mut harness);
        click(&mut harness, "40 messages");
        let card = card_rect(&harness).expect("the card has a rect");
        harness.event(egui::Event::PointerMoved(card.center()));
        harness.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, -900.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        });
        harness.run_steps(30);
        let newest = harness.get_by_label("Message number 40").rect();
        assert!(newest.bottom() < card.top(), "scrolled away: {newest:?}");

        harness.state_mut().notices.push(Notice::error("New error"));
        settle(&mut harness);
        let error = harness.get_by_label("New error").rect();
        assert!(card.contains_rect(error), "{error:?} in {card:?}");
        harness.run_steps(30);
        harness.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, -900.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        });
        harness.run_steps(30);
        assert!(harness.get_by_label("New error").rect().bottom() < card.top());
        click(&mut harness, "Hide");
        click(&mut harness, "41 messages");
        let error = harness.get_by_label("New error").rect();
        assert!(card.contains_rect(error), "{error:?} in {card:?}");
    }

    #[test]
    fn forty_messages_open_and_the_card_stays_inside_the_window() {
        let notices: Vec<Notice> = (1..=40)
            .map(|index| Notice::info(format!("Message number {index} with some words")))
            .collect();
        let mut harness = bar(notices);
        settle(&mut harness);
        assert!(shown(&harness, "40 messages"));
        click(&mut harness, "40 messages");
        let card = card_rect(&harness).expect("the card has a rect");
        assert!(card.left() >= 12.0 - 0.5, "{card:?}");
        assert!(card.right() <= WIDTH - 12.0 + 0.5, "{card:?}");
        assert!(card.top() >= 12.0 - 0.5, "{card:?}");
        assert!(card.bottom() <= HEIGHT - 28.0 - 12.0 + 0.5, "{card:?}");
        assert!(card.height() <= HEIGHT - 28.0 - 24.0 + 1.0, "{card:?}");
    }

    #[test]
    fn no_button_on_the_line_overlaps_another_or_leaves_the_window() {
        let activity = format!("Refreshing: {}", "Kessa Dorn and Tamo Rhul ".repeat(30));
        let message = format!("Something long happened: {}", "word ".repeat(200));
        let mut harness = bar_with(
            vec![Notice::info(message.clone()).with_action(Action::Update { build: 42 })],
            Some(&activity),
            IDLE_TEXT,
            "",
        );
        settle(&mut harness);
        let mut buttons = Vec::new();
        for label in ["Update", "Dismiss", "Refresh all", "1 message"] {
            if let Some(node) = harness.query_by_label(label) {
                buttons.push((label, node.rect()));
            }
        }
        assert!(buttons.len() >= 3, "{buttons:?}");
        let window = window();
        for (label, rect) in &buttons {
            assert!(rect.left() >= window.left() - 0.5, "{label}: {rect:?}");
            assert!(rect.right() <= window.right() + 0.5, "{label}: {rect:?}");
            assert!(rect.top() >= window.top() - 0.5, "{label}: {rect:?}");
            assert!(rect.bottom() <= window.bottom() + 0.5, "{label}: {rect:?}");
        }
        for (first, (first_label, first_rect)) in buttons.iter().enumerate() {
            for (second_label, second_rect) in buttons.iter().skip(first + 1) {
                assert!(
                    !overlaps(*first_rect, *second_rect),
                    "{first_label} overlaps {second_label}"
                );
            }
        }
        let text_rect = harness.get_by_label(&message).rect();
        let activity_rect = harness.get_by_label(&activity).rect();
        for (label, rect) in &buttons {
            assert!(!overlaps(text_rect, *rect), "message overlaps {label}");
            assert!(!overlaps(activity_rect, *rect), "activity overlaps {label}");
        }
    }

    /// A bar under an open dialog, clicked once so that the dialog is in front.
    fn under_a_dialog(notices: Vec<Notice>) -> Harness<'static, Bar> {
        let mut harness = bar(Vec::new());
        harness.state_mut().dialog = true;
        settle(&mut harness);
        harness.state_mut().notices = notices;
        settle(&mut harness);
        click(&mut harness, "A dialog");
        harness
    }

    #[test]
    fn an_error_can_be_hidden_opened_and_dismissed_while_a_dialog_is_open() {
        let mut harness = under_a_dialog(vec![
            Notice::info("Older notice"),
            Notice::error("Something failed"),
        ]);
        click(&mut harness, "1 more");
        assert!(shown(&harness, "Older notice"), "1 more opens the rest");
        click(&mut harness, "Hide");
        assert!(card_rect_shown(&harness).is_none(), "Hide closes the card");
        assert_eq!(harness.state().notices.len(), 2);
        click(&mut harness, "2 messages");
        assert_eq!(harness.get_all_by_label("Dismiss").count(), 2);
        click_nth(&mut harness, "Dismiss", 0);
        assert_eq!(texts(&harness), vec!["Older notice".to_owned()]);
        assert!(shown(&harness, "A dialog"), "the dialog stays open");
    }

    #[test]
    fn dismiss_on_the_card_and_on_the_line_work_after_a_click_on_the_dialog() {
        let mut harness = under_a_dialog(vec![Notice::error("Something failed")]);
        click(&mut harness, "Dismiss");
        assert!(harness.state().notices.is_empty());

        let mut harness = under_a_dialog(vec![Notice::error("Something failed")]);
        click(&mut harness, "Hide");
        click(&mut harness, "Dismiss");
        assert!(harness.state().notices.is_empty());
    }

    #[test]
    fn a_dialog_still_keeps_clicks_off_refresh_all() {
        let mut harness = under_a_dialog(vec![Notice::error("Something failed")]);
        click(&mut harness, "Refresh all");
        assert_eq!(harness.state().action, None);
        assert_eq!(harness.state().notices.len(), 1);
    }

    #[test]
    fn a_messages_own_action_waits_until_the_dialog_is_closed() {
        let mut harness = under_a_dialog(vec![
            Notice::info("Version 0.2.0 is installed. Restart to use it.")
                .with_action(Action::RestartForUpdate),
            Notice::error("Something failed"),
        ]);
        click(&mut harness, "1 more");
        click(&mut harness, "Restart now");
        assert_eq!(harness.state().action, None);
        assert_eq!(harness.state().notices.len(), 2);
        harness.state_mut().dialog = false;
        settle(&mut harness);
        click(&mut harness, "Restart now");
        assert_eq!(harness.state().action, Some(Action::RestartForUpdate));
    }

    /// The smallest window at 200% interface size.
    fn narrow(notices: Vec<Notice>, activity: Option<&str>) -> Harness<'static, Bar> {
        let mut harness = bar_with(notices, activity, IDLE_TEXT, "");
        harness.set_size(vec2(WIDTH * 0.5, HEIGHT * 0.5));
        settle(&mut harness);
        harness
    }

    #[test]
    fn in_a_narrow_window_the_download_is_whole_and_the_message_opens_on_the_card() {
        const DOWNLOAD: &str = "Downloading version 0.2.0: 45%";
        const READY: &str = "Game data build 3142455 is available.";
        let mut harness = narrow(
            vec![Notice::info(READY).with_action(Action::Update { build: 3_142_455 })],
            Some(DOWNLOAD),
        );
        let rect = harness.get_by_label(DOWNLOAD).rect();
        assert!(rect.width() > 150.0, "the download is cut: {rect:?}");
        click(&mut harness, "1 message");
        assert!(shown(&harness, DOWNLOAD));
        let card = card_rect(&harness).expect("the card has a rect");
        let text = harness.get_by_label(READY).rect();
        assert!(card.contains_rect(text), "{text:?} in {card:?}");
        click(&mut harness, "Update");
        assert_eq!(
            harness.state().action,
            Some(Action::Update { build: 3_142_455 })
        );
    }

    #[test]
    fn in_a_narrow_window_nothing_on_the_line_overlaps() {
        const READY: &str = "Version 0.2.0 is installed. Restart to use it.";
        const PRICES: &str = "Refreshing the prices";
        let mut found = Vec::new();
        for activity in [Some(PRICES), None] {
            for (older, times) in [(0, 2), (0, 12), (0, 100), (1, 2), (1, 12), (9, 2), (9, 100)] {
                let mut notices: Vec<Notice> = (0..older)
                    .map(|index| Notice::info(format!("Older notice {index}")))
                    .collect();
                notices.extend(
                    (0..times).map(|_| Notice::info(READY).with_action(Action::RestartForUpdate)),
                );
                let harness = narrow(notices, activity);
                let labels = [
                    READY.to_owned(),
                    PRICES.to_owned(),
                    format!("\u{d7}{times}"),
                    "Restart now".to_owned(),
                    "Dismiss".to_owned(),
                    "1 message".to_owned(),
                    format!("{} messages", older + 1),
                    "Refresh all".to_owned(),
                ];
                let rects: Vec<(&String, Rect)> = labels
                    .iter()
                    .filter_map(|label| Some((label, harness.query_by_label(label)?.rect())))
                    .collect();
                for (at, (first_label, first)) in rects.iter().enumerate() {
                    for (second_label, second) in rects.iter().skip(at + 1) {
                        if overlaps(*first, *second) {
                            found.push(format!(
                                "{activity:?}, {older} older, x{times}: {first_label} {first:?} \
                                 overlaps {second_label} {second:?}"
                            ));
                        }
                    }
                }
            }
        }
        assert!(found.is_empty(), "{found:#?}");
    }

    #[test]
    fn in_a_narrow_window_a_message_with_a_button_is_readable() {
        const READY: &str = "Version 0.2.0 is installed. Restart to use it.";
        let mut harness = narrow(
            vec![Notice::info(READY).with_action(Action::RestartForUpdate)],
            None,
        );
        let rect = harness.get_by_label(READY).rect();
        assert!(rect.width() > 110.0, "the message is cut: {rect:?}");
        click(&mut harness, "1 message");
        click(&mut harness, "Restart now");
        assert_eq!(harness.state().action, Some(Action::RestartForUpdate));
    }

    #[test]
    fn an_error_that_arrives_while_hide_is_held_down_is_not_hidden() {
        for arriving in ["New error", "Old error"] {
            let mut harness = bar(vec![Notice::error("Old error")]);
            settle(&mut harness);
            press_change_release(&mut harness, "Hide", |bar| {
                bar.notices.push(Notice::error(arriving));
            });
            assert!(
                card_rect_shown(&harness).is_some(),
                "{arriving} was hidden unread"
            );
            assert!(shown(&harness, arriving));
            click(&mut harness, "Hide");
            assert!(card_rect_shown(&harness).is_none());
        }
    }

    #[test]
    fn a_new_error_stays_in_view_when_it_arrives_during_a_scroll() {
        let notices = (1..=40)
            .map(|index| Notice::info(format!("Message number {index}")))
            .collect();
        let mut harness = bar(notices);
        settle(&mut harness);
        click(&mut harness, "40 messages");
        let card = card_rect(&harness).expect("the card has a rect");
        let wheel = |harness: &mut Harness<'_, Bar>| {
            harness.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, -900.0),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
            });
        };
        harness.event(egui::Event::PointerMoved(card.center()));
        wheel(&mut harness);
        harness.run_steps(3);
        harness.state_mut().notices.push(Notice::error("New error"));
        harness.run_steps(60);
        let error = harness.get_by_label("New error").rect();
        assert!(card.contains_rect(error), "{error:?} in {card:?}");
        wheel(&mut harness);
        harness.run_steps(60);
        let error = harness.get_by_label("New error").rect();
        assert!(
            error.bottom() < card.top(),
            "a later scroll works: {error:?}"
        );
    }

    #[test]
    fn dismissing_the_message_between_two_equal_errors_keeps_both_and_the_scroll() {
        let mut notices = vec![
            Notice::error("Same error"),
            Notice::info("Between"),
            Notice::error("Same error"),
        ];
        notices.extend((1..=40).map(|index| Notice::info(format!("Message number {index}"))));
        let mut harness = bar(notices);
        settle(&mut harness);
        click(&mut harness, "42 more");
        let card = card_rect(&harness).expect("the card has a rect");
        harness.event(egui::Event::PointerMoved(card.center()));
        harness.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, -9000.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        });
        harness.run_steps(90);
        let between = harness.get_by_label("Between").rect();
        assert!(card.contains_rect(between), "scrolled to it: {between:?}");
        let last = harness.get_all_by_label("Dismiss").count() - 2;
        click_nth(&mut harness, "Dismiss", last);
        assert!(!shown(&harness, "Between"));
        assert_eq!(harness.state().notices.len(), 42, "the errors stay apart");
        let oldest = harness
            .get_all_by_label("Same error")
            .last()
            .expect("the older error")
            .rect();
        assert!(card.contains_rect(oldest), "the list jumped: {oldest:?}");
    }
}
