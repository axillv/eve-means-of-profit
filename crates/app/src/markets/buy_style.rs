//! Whether the cargo is bought from the source's sell orders or with the player's own buy order,
//! and the two numbers such a buy order needs: how many days its fill may take, and where it is
//! placed.
//!
//! Each value is its own setting, so an absent one falls back to today's numbers: the sell orders,
//! no fill limit and the NPC station's broker fee. The three are read once per run and kept like
//! the pins and hides.

use egui::{Context, Id};
use mop_core::fees::BrokerFee;
use mop_core::money::{Money, Rate};
use mop_core::price_step::one_step_over;
use mop_core::trade_route::Order;
use mop_store::FeeSettings;

use super::books::{self, Book};
use crate::Shared;
use crate::status::Notice;

/// `sell_orders` or `buy_order`.
pub const STYLE_KEY: &str = "trade_routes.buy_style";
/// A whole number of days, 1 to 365; absent or empty means no limit.
pub const FILL_DAYS_KEY: &str = "trade_routes.fill_days";
/// The player structure's broker rate in parts per million; absent means the NPC station.
pub const STRUCTURE_FEE_KEY: &str = "trade_routes.buy_structure_fee";

const MAX_FILL_DAYS: u32 = 365;
const MAX_STRUCTURE_PPM: u32 = 500_000;

/// How the source's cargo is bought.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Style {
    /// Buy from the sell orders at the asking price, with no broker fee.
    #[default]
    SellOrders,
    /// Place a buy order one step over the best bid and wait.
    BuyOrder,
}

/// The buy-order side of the setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Buy {
    pub style: Style,
    /// How many days of the source's sales a run may count on; `None` is no limit.
    pub fill_days: Option<u32>,
    /// A player structure's broker rate; `None` places the order at the NPC station.
    pub structure_fee: Option<Rate>,
}

fn cache_key() -> Id {
    Id::new("markets buy style")
}

/// Drops the kept values, so the next load reads the store again.
pub fn reload(ctx: &Context) {
    ctx.data_mut(|data| data.remove_temp::<Buy>(cache_key()));
}

/// The saved buy settings, read once per run. A broken value is one error and counts as absent.
pub fn load(cx: &mut Shared, ctx: &Context) -> Buy {
    if let Some(kept) = ctx.data(|data| data.get_temp::<Buy>(cache_key())) {
        return kept;
    }
    let buy = Buy {
        style: read_style(cx),
        fill_days: read_fill_days(cx),
        structure_fee: read_structure_fee(cx),
    };
    ctx.data_mut(|data| data.insert_temp(cache_key(), buy));
    buy
}

fn read_style(cx: &mut Shared) -> Style {
    match cx.store.setting(STYLE_KEY) {
        Ok(Some(text)) if text == "buy_order" => Style::BuyOrder,
        Ok(Some(text)) if text.is_empty() || text == "sell_orders" => Style::SellOrders,
        Ok(Some(_)) => {
            cx.notices.push(Notice::error(
                "Could not read the saved buy style; it was left on the sell orders.",
            ));
            Style::SellOrders
        }
        Ok(None) => Style::SellOrders,
        Err(error) => {
            cx.notices.push(Notice::error(format!(
                "Could not read the saved buy style: {error}"
            )));
            Style::SellOrders
        }
    }
}

fn read_fill_days(cx: &mut Shared) -> Option<u32> {
    match cx.store.setting(FILL_DAYS_KEY) {
        Ok(Some(text)) if text.is_empty() => None,
        Ok(Some(text)) => match text.parse::<u32>() {
            Ok(days) if (1..=MAX_FILL_DAYS).contains(&days) => Some(days),
            Ok(_) | Err(_) => {
                cx.notices.push(Notice::error(
                    "Could not read the saved fill limit; it was left empty.",
                ));
                None
            }
        },
        Ok(None) => None,
        Err(error) => {
            cx.notices.push(Notice::error(format!(
                "Could not read the saved fill limit: {error}"
            )));
            None
        }
    }
}

fn read_structure_fee(cx: &mut Shared) -> Option<Rate> {
    match cx.store.setting(STRUCTURE_FEE_KEY) {
        Ok(Some(text)) if !text.is_empty() => match text.parse::<u32>() {
            Ok(ppm) if ppm <= MAX_STRUCTURE_PPM => Some(Rate::from_ppm(ppm)),
            Ok(_) | Err(_) => {
                cx.notices.push(Notice::error(
                    "Could not read the saved structure fee; it was left at the station.",
                ));
                None
            }
        },
        Ok(Some(_) | None) => None,
        Err(error) => {
            cx.notices.push(Notice::error(format!(
                "Could not read the saved structure fee: {error}"
            )));
            None
        }
    }
}

fn keep(ctx: &Context, buy: Buy) {
    ctx.data_mut(|data| data.insert_temp(cache_key(), buy));
    books::clear_cache(ctx);
    ctx.request_repaint();
}

/// Saves the style at once. The first buy-order choice writes 1 day when no fill limit was ever
/// saved; an empty one already means no limit and stays that way.
pub fn set_style(cx: &mut Shared, ctx: &Context, style: Style) -> bool {
    let mut buy = load(cx, ctx);
    if buy.style == style {
        return true;
    }
    let code = match style {
        Style::SellOrders => "sell_orders",
        Style::BuyOrder => "buy_order",
    };
    if let Err(error) = cx.store.set_setting(STYLE_KEY, code) {
        cx.notices.push(Notice::error(format!(
            "Could not save the buy style: {error}"
        )));
        return false;
    }
    buy.style = style;
    if style == Style::BuyOrder && buy.fill_days.is_none() {
        match cx.store.setting(FILL_DAYS_KEY) {
            Ok(None) => match cx.store.set_setting(FILL_DAYS_KEY, "1") {
                Ok(()) => buy.fill_days = Some(1),
                Err(error) => cx.notices.push(Notice::error(format!(
                    "Could not save the fill limit: {error}"
                ))),
            },
            Ok(Some(_)) => {}
            Err(error) => cx.notices.push(Notice::error(format!(
                "Could not read the saved fill limit: {error}"
            ))),
        }
    }
    keep(ctx, buy);
    true
}

/// Saves the fill limit. `None` writes an empty value, which stays as no limit rather than absence.
pub fn set_fill_days(cx: &mut Shared, ctx: &Context, days: Option<u32>) -> bool {
    let mut buy = load(cx, ctx);
    if days.is_some_and(|days| !(1..=MAX_FILL_DAYS).contains(&days)) {
        return false;
    }
    let text = days.map_or_else(String::new, |days| days.to_string());
    if let Err(error) = cx.store.set_setting(FILL_DAYS_KEY, &text) {
        cx.notices.push(Notice::error(format!(
            "Could not save the fill limit: {error}"
        )));
        return false;
    }
    buy.fill_days = days;
    keep(ctx, buy);
    true
}

/// Saves the structure's broker rate; `None` removes the setting, placing the order at the station.
pub fn set_structure_fee(cx: &mut Shared, ctx: &Context, fee: Option<Rate>) -> bool {
    let mut buy = load(cx, ctx);
    if fee.is_some_and(|rate| rate.ppm() > MAX_STRUCTURE_PPM) {
        return false;
    }
    let saved = match fee {
        Some(rate) => cx
            .store
            .set_setting(STRUCTURE_FEE_KEY, &rate.ppm().to_string()),
        None => cx.store.clear_setting(STRUCTURE_FEE_KEY),
    };
    if let Err(error) = saved {
        cx.notices.push(Notice::error(format!(
            "Could not save the structure fee: {error}"
        )));
        return false;
    }
    buy.structure_fee = fee;
    keep(ctx, buy);
    true
}

impl Buy {
    /// The broker fee of a buy order, or `None` when the cargo is bought from the sell orders.
    pub fn fee(&self, fees: &FeeSettings) -> Option<BrokerFee> {
        match self.style {
            Style::SellOrders => None,
            Style::BuyOrder => Some(match self.structure_fee {
                Some(rate) => BrokerFee::structure(rate),
                None => BrokerFee::Npc(books::broker_rate(fees)),
            }),
        }
    }
}

/// The bid to place: one price step over the best buy order at the source.
pub fn bid(book: &Book) -> Option<Money> {
    book.best_bid.and_then(one_step_over)
}

/// The source orders a buy-order book walks: one order at the bid, and no more units than the
/// source sells in the chosen days. `None` when there is no bid, or a limit with no history.
pub fn prepared_sell(book: &Book, buy: &Buy) -> Option<Vec<Order>> {
    let price = bid(book)?;
    let units = match buy.fill_days {
        None => u64::MAX,
        Some(days) => {
            let sold = book.source_sold_a_day?;
            let units = sold.checked_mul(u64::from(days))?;
            if units == 0 {
                return None;
            }
            units
        }
    };
    Some(vec![Order { price, units }])
}

/// A rate as the chip and the menu write it: two decimals, `1.00` and `3.50`.
pub fn percent_two(rate: Rate) -> String {
    let ppm = u64::from(rate.ppm());
    let whole = ppm.checked_div(10_000).unwrap_or(0);
    let hundredths = ppm
        .checked_rem(10_000)
        .and_then(|rest| rest.checked_div(100))
        .unwrap_or(0);
    format!("{whole}.{hundredths:02}")
}

#[cfg(test)]
mod tests {
    use mop_core::money::Rate;
    use mop_core::price_step::one_step_over;

    use super::{Buy, MAX_FILL_DAYS, MAX_STRUCTURE_PPM, Style, percent_two, prepared_sell};
    use crate::markets::books::Book;
    use mop_core::money::Money;
    use mop_core::trade_route::Order;
    use mop_core::volume::Volume;

    fn book(best_bid: Option<&str>, sold: Option<u64>) -> Book {
        Book {
            type_id: 34,
            fetched_at: 0,
            unit_volume: Volume::parse_decimal("0.01").expect("a volume"),
            sold_a_day: None,
            source_sold_a_day: sold,
            best_bid: best_bid.map(|price| Money::parse_isk(price).expect("a bid")),
            history_at: None,
            middle: None,
            out_of_reach: None,
            sell: Vec::new(),
            buy: Vec::new(),
            best_ask: None,
        }
    }

    #[test]
    fn the_bid_is_one_step_over_the_best_buy_order() {
        assert_eq!(
            super::bid(&book(Some("51,010.00"), None)),
            Some(Money::parse_isk("51,020.00").expect("the bid"))
        );
        assert_eq!(super::bid(&book(None, None)), None);
        assert_eq!(
            one_step_over(Money::parse_isk("51,010.00").expect("a price")),
            Some(Money::parse_isk("51,020.00").expect("the bid"))
        );
    }

    #[test]
    fn a_fill_limit_caps_the_order_at_the_source_sales() {
        let buy = Buy {
            style: Style::BuyOrder,
            fill_days: Some(1),
            structure_fee: None,
        };
        let capped = prepared_sell(&book(Some("51,010.00"), Some(1_840)), &buy).expect("an order");
        assert_eq!(
            capped,
            vec![Order {
                price: Money::parse_isk("51,020.00").expect("the bid"),
                units: 1_840,
            }]
        );
        let unlimited = prepared_sell(
            &book(Some("51,010.00"), None),
            &Buy {
                fill_days: None,
                ..buy
            },
        )
        .expect("no limit");
        assert_eq!(unlimited[0].units, u64::MAX);
        assert_eq!(prepared_sell(&book(Some("51,010.00"), None), &buy), None);
        assert_eq!(prepared_sell(&book(None, Some(1_840)), &buy), None);
        assert_eq!(prepared_sell(&book(Some("51,010.00"), Some(0)), &buy), None);
    }

    #[test]
    fn a_saved_percent_reads_with_two_decimals() {
        assert_eq!(percent_two(Rate::from_ppm(10_000)), "1.00");
        assert_eq!(percent_two(Rate::from_ppm(15_000)), "1.50");
        assert_eq!(percent_two(Rate::from_ppm(30_000)), "3.00");
        assert_eq!(percent_two(Rate::from_ppm(0)), "0.00");
        assert_eq!(MAX_FILL_DAYS, 365);
        assert_eq!(MAX_STRUCTURE_PPM, 500_000);
    }
}
