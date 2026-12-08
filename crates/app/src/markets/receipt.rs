//! The hover receipt of one trade route row: its orders, fees, freight and the stop that ended it.
//!
//! The receipt never works anything out beyond what the route already did: the numbers come from
//! the core walk, and this module only lays them out.

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Align2, Area, Color32, CornerRadius, FontFamily, FontId, Frame, Label, Layout, Margin,
    Order, Pos2, RichText, Sense, Stroke, Ui, UiBuilder, vec2,
};
use mop_core::money::Money;
use mop_core::profit::SellMode;
use mop_core::trade_route::{Order as RouteOrder, Receipt, RouteError, RouteInput, Stop};
use mop_store::FeeSettings;

use super::books::{self, Book};
use super::header_age;
use crate::orders::rows::{civil_from_days, grouped};
use crate::theme::Style;

/// The panel's width, in points.
const WIDTH: f32 = 620.0;
/// The gap between the two order columns.
const COLUMN_GAP: f32 = 24.0;
/// The width of one order line's units part.
const UNITS_WIDTH: f32 = 70.0;
/// The height of one text line.
const LINE: f32 = 19.0;
/// The size of the receipt's body text.
const TEXT: f32 = 12.5;

/// One drawn order line: an order, or the orders past the third, summed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OrderLine {
    units: u64,
    price: Option<Money>,
    total: Money,
    /// How many orders the line stands for, when it is the "N more orders" line.
    more: Option<usize>,
}

/// The lines a side shows: four at most; past four, the first three and the rest summed.
fn order_lines(orders: &[RouteOrder]) -> Result<Vec<OrderLine>, RouteError> {
    let shown = if orders.len() > 4 { 3 } else { orders.len() };
    let mut lines = Vec::with_capacity(shown.min(4).saturating_add(1));
    for order in orders.iter().take(shown) {
        lines.push(OrderLine {
            units: order.units,
            price: Some(order.price),
            total: order
                .price
                .checked_mul_qty(order.units)
                .ok_or(RouteError::OutOfRange)?,
            more: None,
        });
    }
    if let Some(rest) = orders.get(shown..)
        && !rest.is_empty()
    {
        let mut units = 0_u64;
        let mut total = Money::ZERO;
        for order in rest {
            units = units
                .checked_add(order.units)
                .ok_or(RouteError::OutOfRange)?;
            let line = order
                .price
                .checked_mul_qty(order.units)
                .ok_or(RouteError::OutOfRange)?;
            total = total.checked_add(line).ok_or(RouteError::OutOfRange)?;
        }
        lines.push(OrderLine {
            units,
            price: None,
            total,
            more: Some(rest.len()),
        });
    }
    Ok(lines)
}

/// A day count as the sales history writes it, such as `6 Dec`.
fn day_label(days: i64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let (_, month, day) = civil_from_days(days);
    let name = usize::try_from(month)
        .ok()
        .and_then(|month| month.checked_sub(1))
        .and_then(|index| MONTHS.get(index))
        .copied()
        .unwrap_or("");
    format!("{day} {name}")
}

/// Draws the receipt in a foreground panel whose top-right corner is `at`.
#[expect(
    clippy::too_many_arguments,
    reason = "the panel needs the receipt, its row and book, the fees, names and its place"
)]
pub(crate) fn show(
    ui: &mut Ui,
    style: &Style,
    receipt: &Receipt,
    input: &RouteInput<'_>,
    book: &Book,
    name: &str,
    fees: &FeeSettings,
    freight_name: Option<&str>,
    now: i64,
    from: &str,
    to: &str,
    at: Pos2,
) {
    let frame = Frame::new()
        .fill(Color32::from_rgb(0x0f, 0x10, 0x12))
        .stroke(Stroke::new(1.0, style.tick))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(12, 10));
    let drawn: Result<(), RouteError> = Area::new(ui.id().with("receipt"))
        .order(Order::Foreground)
        .interactable(false)
        .pivot(Align2::RIGHT_TOP)
        .constrain_to(ui.ctx().content_rect())
        .fixed_pos(at)
        .show(ui.ctx(), |ui| {
            frame
                .show(ui, |ui| {
                    ui.set_width(WIDTH - 24.0);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    header(ui, style, receipt, name);
                    ui.add_space(6.0);
                    columns(ui, style, receipt, from, to)?;
                    ui.add_space(8.0);
                    fee_line(
                        ui,
                        style,
                        &format!("Sales tax {}%", books::sales_rate(fees).to_percent_string()),
                        &deduction(receipt.sales_tax),
                    );
                    fee_line(
                        ui,
                        style,
                        &broker_label(input, fees),
                        &deduction(receipt.broker),
                    );
                    fee_line(
                        ui,
                        style,
                        &freight_label(freight_name),
                        &deduction(receipt.freight),
                    );
                    ui.add_space(6.0);
                    rule(ui, style.tick);
                    ui.add_space(6.0);
                    profit(ui, style, receipt.row.run_profit);
                    muted(
                        ui,
                        style,
                        &format!(
                            "{} a unit · {} a m³ ({} m³ a unit)",
                            receipt.row.net_per_unit.format_isk(),
                            receipt.row.profit_per_m3.format_isk(),
                            input.unit_volume.to_plain()
                        ),
                    );
                    ui.add_space(6.0);
                    rule(ui, style.line);
                    ui.add_space(6.0);
                    muted(
                        ui,
                        style,
                        &format!(
                            "Stops at {} units: {}",
                            grouped(receipt.row.units),
                            stop_text(&receipt.stop, from, to)
                        ),
                    );
                    ui.add_space(2.0);
                    muted(ui, style, &age_line(book, now));
                    Ok(())
                })
                .inner
        })
        .inner;
    // The receipt the walk accepted cannot overflow its own lines; if it somehow did, show none.
    let Ok(()) = drawn else {
        return;
    };
}

/// The item and the units of the run.
fn header(ui: &mut Ui, style: &Style, receipt: &Receipt, name: &str) {
    let mut job = LayoutJob::default();
    job.append(
        name,
        0.0,
        TextFormat {
            font_id: FontId::new(14.0, FontFamily::Name(crate::theme::SEMIBOLD.into())),
            color: style.text,
            ..TextFormat::default()
        },
    );
    job.append(
        &format!(" · {} units", grouped(receipt.row.units)),
        0.0,
        TextFormat {
            font_id: FontId::proportional(13.0),
            color: style.mute,
            ..TextFormat::default()
        },
    );
    ui.add(Label::new(job).selectable(false));
}

/// The two order columns and their sums.
fn columns(
    ui: &mut Ui,
    style: &Style,
    receipt: &Receipt,
    from: &str,
    to: &str,
) -> Result<(), RouteError> {
    let width = ui.available_width();
    let column = (width - COLUMN_GAP) / 2.0;
    let (buy, sell) = ui
        .horizontal_top(|ui| {
            let buy = ui.vertical(|ui| {
                ui.set_width(column);
                side(
                    ui,
                    style,
                    &format!("Buy at {from} · cheapest first"),
                    &receipt.bought,
                    "Paid",
                    receipt.paid,
                )
            });
            ui.add_space(COLUMN_GAP);
            let sell = ui.vertical(|ui| {
                ui.set_width(column);
                side(
                    ui,
                    style,
                    &format!("Sell at {to} · highest bid first"),
                    &receipt.sold,
                    "Received",
                    receipt.received,
                )
            });
            (buy.inner, sell.inner)
        })
        .inner;
    buy?;
    sell?;
    Ok(())
}

/// One order column: its title, lines and sum.
fn side(
    ui: &mut Ui,
    style: &Style,
    title: &str,
    orders: &[RouteOrder],
    sum: &str,
    total: Money,
) -> Result<(), RouteError> {
    muted(ui, style, title);
    for line in order_lines(orders)? {
        order_line(ui, style, line);
    }
    ui.add_space(4.0);
    rule(ui, style.line);
    sum_line(ui, style, sum, total);
    Ok(())
}

/// One order line: its units, its price (or the count of the rest), and its total.
fn order_line(ui: &mut Ui, style: &Style, line: OrderLine) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), LINE), Sense::hover());
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = 6.0;
    row.allocate_ui_with_layout(
        vec2(UNITS_WIDTH, LINE),
        Layout::right_to_left(Align::Center),
        |ui| {
            muted(ui, style, &format!("{} ×", grouped(line.units)));
        },
    );
    match line.more {
        Some(more) => muted(&mut row, style, &format!("{more} more orders")),
        None => text(
            &mut row,
            style,
            &line
                .price
                .map_or_else(String::new, |price| price.format_isk()),
        ),
    }
    row.with_layout(Layout::right_to_left(Align::Center), |ui| {
        text(ui, style, &line.total.format_isk());
    });
}

/// A column's sum, its label on the left and its amount at the right.
fn sum_line(ui: &mut Ui, style: &Style, label: &str, amount: Money) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), LINE), Sense::hover());
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    muted(&mut row, style, label);
    row.with_layout(Layout::right_to_left(Align::Center), |ui| {
        text(ui, style, &amount.format_isk());
    });
}

/// A full-width deduction line: its label on the left, its amount at the right.
fn fee_line(ui: &mut Ui, style: &Style, label: &str, amount: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), LINE), Sense::hover());
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    text(&mut row, style, label);
    row.with_layout(Layout::right_to_left(Align::Center), |ui| {
        text(ui, style, amount);
    });
}

/// The profit line: the word in semibold, the amount in the green of a gain.
fn profit(ui: &mut Ui, style: &Style, amount: Money) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 21.0), Sense::hover());
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    semibold(&mut row, "Profit", 13.5, style.text);
    let color = if amount < Money::ZERO {
        style.neg
    } else {
        style.pos
    };
    let shown = amount.format_isk();
    row.with_layout(Layout::right_to_left(Align::Center), |ui| {
        semibold(ui, &shown, 13.5, color);
    });
}

/// A one-point rule across the panel.
fn rule(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::ZERO, color);
}

/// A deduction is drawn with a minus; zero is just `0.00`.
fn deduction(amount: Money) -> String {
    if amount > Money::ZERO {
        format!("-{}", amount.format_isk())
    } else {
        amount.format_isk()
    }
}

/// The broker line's label: an instant sell pays none, a listed order pays the saved rate.
fn broker_label(input: &RouteInput<'_>, fees: &FeeSettings) -> String {
    match input.mode {
        SellMode::BuyOrders => "Broker fee · none when you sell into buy orders".to_owned(),
        SellMode::SellOrder(_) => format!(
            "Broker fee {}%",
            books::broker_rate(fees).to_percent_string()
        ),
    }
}

/// The freight line's label: the chosen service, or the player flying it.
fn freight_label(name: Option<&str>) -> String {
    name.map_or_else(
        || "Freight · I fly it myself".to_owned(),
        |name| format!("Freight · {name}"),
    )
}

/// The sentence after `Stops at N units:`.
fn stop_text(stop: &Stop, from: &str, to: &str) -> String {
    match stop {
        Stop::Margin {
            units,
            price,
            per_unit,
        } => {
            let units = grouped(*units);
            let price = price.format_isk();
            if *per_unit < Money::ZERO {
                let lost = Money::from_ten_thousandths(
                    per_unit.ten_thousandths().checked_abs().unwrap_or(i64::MAX),
                );
                format!(
                    "the next {units} at {from} cost {price} and would lose {} each.",
                    lost.format_isk()
                )
            } else {
                format!(
                    "the next {units} at {from} cost {price} and would make {} each, under your margin.",
                    per_unit.format_isk()
                )
            }
        }
        Stop::Cargo => "the hold is full.".to_owned(),
        Stop::Budget => "the budget is spent.".to_owned(),
        Stop::SourceEmpty => format!("{from} has no more for sale."),
        Stop::DestinationEmpty => format!("{to} has no more buy orders."),
    }
}

/// The age of the order books, and the newest sales-history day when one is held.
fn age_line(book: &Book, now: i64) -> String {
    let (age, _) = header_age(now.saturating_sub(book.fetched_at), 0);
    match book.history_at {
        Some(days) => format!("Order books {age} · sales history to {}.", day_label(days)),
        None => format!("Order books {age}."),
    }
}

/// A body-sized label in the text colour.
fn text(ui: &mut Ui, style: &Style, value: &str) {
    label(ui, value, TEXT, style.text);
}

/// A body-sized label in the mute colour.
fn muted(ui: &mut Ui, style: &Style, value: &str) {
    label(ui, value, TEXT, style.mute);
}

/// A regular label at `size`.
fn label(ui: &mut Ui, value: &str, size: f32, color: Color32) {
    ui.add(
        Label::new(
            RichText::new(value)
                .font(FontId::proportional(size))
                .color(color),
        )
        .selectable(false),
    );
}

/// A semibold label at `size`.
fn semibold(ui: &mut Ui, value: &str, size: f32, color: Color32) {
    let font = FontId::new(size, FontFamily::Name(crate::theme::SEMIBOLD.into()));
    ui.add(Label::new(RichText::new(value).font(font).color(color)).selectable(false));
}

#[cfg(test)]
mod tests {
    use mop_core::money::Money;
    use mop_core::trade_route::Order;

    use super::{day_label, order_lines};

    fn order(price: &str, units: u64) -> Order {
        Order {
            price: Money::parse_isk(price).expect("a price"),
            units,
        }
    }

    #[test]
    fn six_orders_show_three_and_three_more() {
        let orders = [
            order("10.00", 100),
            order("12.00", 200),
            order("14.00", 300),
            order("16.00", 400),
            order("18.00", 500),
            order("20.00", 600),
        ];
        let lines = order_lines(&orders).expect("the six orders fit");
        assert_eq!(lines.len(), 4, "three orders and one more line");
        assert_eq!(lines.iter().filter(|line| line.more.is_none()).count(), 3);
        assert_eq!(lines[3].more, Some(3));
        assert_eq!(lines[3].units, 1_500, "the rest's units are summed");
        let total = lines.iter().fold(Money::ZERO, |sum, line| {
            sum.checked_add(line.total).expect("fits")
        });
        assert_eq!(
            total,
            Money::parse_isk("35,000.00").expect("the six orders' sums"),
            "the rest keeps the side's sum exact"
        );
    }

    #[test]
    fn a_day_reads_as_the_day_and_its_month() {
        assert_eq!(day_label(0), "1 Jan");
        assert_eq!(day_label(-26), "6 Dec");
    }
}
