//! The Build page's popovers: a chip that opens a panel under it, and the rows a panel is made of.
//! One popover is open at a time.

use egui::{
    Area, CornerRadius, Id, Key, Order, Rect, Response, RichText, ScrollArea, Sense, TextWrapMode,
    Ui, WidgetInfo, WidgetText, WidgetType, pos2, vec2,
};

use crate::kit::controls::{self, ChipState};
use crate::theme::{Style, height, space, text};

/// The gap kept between a popover and the window's edge, in points.
const EDGE: f32 = space::XS;
/// The most of a row its grey detail takes; the rest of a longer one is cut.
const DETAIL_SHARE: f32 = 0.65;
/// The width of the gold bar beside the picked row, in points.
const PICK_BAR: f32 = 3.0;

/// The popovers of the Build page, and the one of the Jobs page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Which {
    Plans,
    Stage,
    Products,
    Prices,
    BuildAt,
    Stock,
    Skills,
    Blueprints,
    Freight,
    Stockpile,
    /// The plans the job with this id can be linked to, on the Jobs page.
    Job(i64),
}

/// Which popover is open, and where it was last drawn.
#[derive(Debug, Default)]
pub(crate) struct Open {
    which: Option<Which>,
    rect: Option<Rect>,
}

impl Open {
    pub(crate) fn is(&self, which: Which) -> bool {
        self.which == Some(which)
    }

    pub(crate) fn close(&mut self) {
        self.which = None;
        self.rect = None;
    }

    pub(crate) fn toggle(&mut self, which: Which) {
        let open = self.is(which);
        self.close();
        if !open {
            self.which = Some(which);
        }
    }
}

/// The look of the chip a popover hangs from.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Chip<'a> {
    pub(crate) label: &'a str,
    pub(crate) value: &'a str,
    /// Whether the value should change what the player does.
    pub(crate) warn: bool,
    /// Whether it is the small chip that sits beside a name.
    pub(crate) small: bool,
}

/// Draws a chip and, while it is open, its popover `width` points wide with `body` inside. Returns
/// the chip's response and what `body` returned. A click outside or Escape closes it.
pub(crate) fn chip<R>(
    ui: &mut Ui,
    style: &Style,
    open: &mut Open,
    which: Which,
    look: Chip<'_>,
    width: f32,
    body: impl FnOnce(&mut Ui) -> R,
) -> (Response, Option<R>) {
    let state = match (open.is(which), look.warn) {
        (true, _) => ChipState::Open,
        (false, true) => ChipState::Warn,
        (false, false) => ChipState::Plain,
    };
    let anchor = if look.small {
        controls::compact_chip(ui, style, look.label, look.value, state)
    } else {
        controls::chip(ui, style, look.label, look.value, state)
    };
    if anchor.clicked() {
        open.toggle(which);
    }
    let shown = popover(ui, style, open, which, &anchor, width, body);
    (anchor, shown)
}

/// Draws the popover of `which` under `anchor` while it is open.
pub(crate) fn popover<R>(
    ui: &mut Ui,
    style: &Style,
    open: &mut Open,
    which: Which,
    anchor: &Response,
    width: f32,
    body: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    if !open.is(which) {
        return None;
    }
    let drawn = open.rect.unwrap_or(Rect::NOTHING);
    // A right-click menu of a row floats over the popover; a click in it is not a click outside.
    let menu = egui::Popup::is_any_open(ui.ctx());
    let outside = ui.input(|input| {
        input.key_pressed(Key::Escape)
            || (input.pointer.primary_clicked()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|at| !drawn.contains(at) && !anchor.rect.contains(at)))
    });
    if outside && !menu {
        open.close();
        return None;
    }
    let screen = ui.ctx().content_rect();
    let outer = width + 2.0 * space::XS + 2.0;
    let left = anchor
        .rect
        .left()
        .min(screen.right() - EDGE - outer)
        .max(screen.left() + EDGE);
    let top = anchor.rect.bottom() + space::XS;
    let room = (screen.bottom() - EDGE - top - 2.0 * space::XS - 2.0).max(height::CONTROL);
    let area = Area::new(Id::new(("build popover", which)))
        .order(Order::Foreground)
        .constrain(false)
        .fixed_pos(pos2(left, top))
        .show(ui.ctx(), |ui| {
            crate::kit::sheet_body(ui, style, vec2(space::XS, space::XS), |ui| {
                ui.set_width(width);
                // An area offers its last size, so without this a list that grew would stay cut.
                ui.set_max_height(room);
                ui.spacing_mut().item_spacing.y = 0.0;
                ScrollArea::vertical()
                    .id_salt(("build popover", which))
                    .max_height(room)
                    .auto_shrink([false, true])
                    .show(ui, body)
                    .inner
            })
        });
    if open.rect != Some(area.response.rect) {
        open.rect = Some(area.response.rect);
        ui.ctx().request_repaint();
    }
    Some(area.inner)
}

/// One row of a popover that can be clicked: its name, and `detail` in grey at the right. The picked
/// row has a gold bar.
pub(crate) fn option_row(
    ui: &mut Ui,
    style: &Style,
    name: &str,
    detail: &str,
    picked: bool,
) -> Response {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height::CONTROL), Sense::click());
    if picked {
        ui.painter()
            .rect_filled(rect, CornerRadius::ZERO, style.sel);
        ui.painter().rect_filled(
            Rect::from_min_size(rect.min, vec2(PICK_BAR, rect.height())),
            CornerRadius::ZERO,
            style.accent,
        );
    } else if response.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::ZERO, style.row);
    }
    let font = text::LABEL.font();
    let right = rect.right() - space::S;
    let mut limit = right - rect.left() - space::S;
    let mut detail_cut = false;
    if !detail.is_empty() {
        let galley = WidgetText::from(RichText::new(detail).font(font.clone()).color(style.mute))
            .into_galley(
                ui,
                Some(TextWrapMode::Truncate),
                limit * DETAIL_SHARE,
                font.clone(),
            );
        detail_cut = galley.elided;
        let at = pos2(
            right - galley.size().x,
            rect.center().y - galley.size().y / 2.0,
        );
        limit -= galley.size().x + space::M;
        // The detail is read on its own; only the row takes the click.
        ui.interact(
            Rect::from_min_size(at, galley.size()),
            response.id.with("detail"),
            Sense::hover(),
        )
        .widget_info(|| WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), detail));
        ui.painter().galley(at, galley, style.mute);
    }
    let galley = WidgetText::from(RichText::new(name).font(font.clone()).color(style.text))
        .into_galley(ui, Some(TextWrapMode::Truncate), limit.max(0.0), font);
    let at = pos2(
        rect.left() + space::S,
        rect.center().y - galley.size().y / 2.0,
    );
    let elided = galley.elided;
    ui.painter().galley(at, galley, style.text);
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::SelectableLabel, ui.is_enabled(), picked, name)
    });
    match (elided, detail_cut) {
        (true, true) => response.on_hover_text(format!("{name}\n{detail}")),
        (true, false) => response.on_hover_text(name),
        (false, true) => response.on_hover_text(detail),
        (false, false) => response,
    }
}

/// The one point line between the groups of a popover.
pub(crate) fn separator(ui: &mut Ui, style: &Style) {
    ui.add_space(space::XS);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        egui::Stroke::new(1.0, style.line),
    );
    ui.add_space(space::XS);
}

/// A grey heading over the rows of a popover.
pub(crate) fn heading(ui: &mut Ui, style: &Style, words: &str) {
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), height::COMPACT), Sense::hover());
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(vec2(space::S, 0.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    row.label(
        RichText::new(words)
            .font(text::SMALL.font())
            .color(style.mute),
    );
}

/// A gold link in a popover's last row.
pub(crate) fn link(ui: &mut Ui, style: &Style, words: &str) -> Response {
    ui.add(
        egui::Label::new(
            RichText::new(words)
                .font(text::LABEL.font())
                .color(style.accent)
                .underline(),
        )
        .selectable(false)
        .sense(Sense::click()),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}
