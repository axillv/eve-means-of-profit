//! One Explore row priced from a source book and a hub book under the hub's price mode.
#![deny(
    clippy::arithmetic_side_effects,
    clippy::float_arithmetic,
    clippy::as_conversions,
    clippy::integer_division
)]

use crate::fees::BrokerFee;
use crate::freight::RateCard;
use crate::industry::TypeId;
use crate::money::{Money, Rate};
use crate::price_step::{one_step_over, one_step_under};
use crate::profit::SellMode;
use crate::trade_route::{Order, RouteError, RouteInput, RouteRow};
use crate::volume::Volume;

/// How the hub prices the item: instant sell into buy orders, or listed as a sell order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HubPrice {
    SellNow,
    List,
}

/// Where the source buys from: the sell orders, or one buy order of the player's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source<'a> {
    SellOrders(&'a [Order]),
    BuyOrder {
        best_bid: Money,
        units: u64,
        fee: BrokerFee,
    },
}

/// The books and settings of one Explore row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExploreInput<'a> {
    pub type_id: TypeId,
    pub source: Source<'a>,
    pub hub_buy_orders: &'a [Order],
    pub hub_best_ask: Option<Money>,
    pub unit_volume: Volume,
    pub cargo: Volume,
    pub budget: Option<Money>,
    pub hub_price: HubPrice,
    pub list_fee: BrokerFee,
    pub tax: Rate,
    pub min_margin: Rate,
    pub jumps: u32,
    pub freight: Option<&'a RateCard>,
}

/// Price one Explore row using the hub's price mode.
pub fn price(input: &ExploreInput<'_>) -> Result<RouteRow, RouteError> {
    let single;
    let (sell_orders, buy_fee): (&[Order], Option<BrokerFee>) = match input.source {
        Source::SellOrders(orders) => (orders, None),
        Source::BuyOrder {
            best_bid,
            units,
            fee,
        } => {
            if units == 0 {
                (&[], Some(fee))
            } else {
                let price = one_step_over(best_bid).ok_or(RouteError::OutOfRange)?;
                single = [Order { price, units }];
                (&single, Some(fee))
            }
        }
    };
    let route_input = RouteInput {
        type_id: input.type_id,
        sell_orders,
        buy_orders: &[],
        unit_volume: input.unit_volume,
        cargo: input.cargo,
        budget: input.budget,
        mode: SellMode::BuyOrders,
        tax: input.tax,
        buy_fee,
        min_margin: input.min_margin,
        jumps: input.jumps,
        freight: input.freight,
    };
    match input.hub_price {
        HubPrice::SellNow => crate::trade_route::route(&RouteInput {
            buy_orders: input.hub_buy_orders,
            mode: SellMode::BuyOrders,
            ..route_input
        }),
        HubPrice::List => {
            let Some(list_price) = input.hub_best_ask.and_then(one_step_under) else {
                return crate::trade_route::route(&RouteInput {
                    buy_orders: &[],
                    mode: SellMode::BuyOrders,
                    ..route_input
                });
            };
            let listed = [Order {
                price: list_price,
                units: u64::MAX,
            }];
            crate::trade_route::route(&RouteInput {
                buy_orders: &listed,
                mode: SellMode::SellOrder(input.list_fee),
                ..route_input
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ExploreInput, HubPrice, Source, price};
    use crate::fees::BrokerFee;
    use crate::money::{Money, Rate};
    use crate::trade_route::Order;
    use crate::volume::Volume;

    fn isk(text: &str) -> Money {
        Money::parse_isk(text).unwrap()
    }

    fn order(price: &str, units: u64) -> Order {
        Order {
            price: isk(price),
            units,
        }
    }

    fn input<'a>(
        source: Source<'a>,
        hub_buy_orders: &'a [Order],
        hub_price: HubPrice,
    ) -> ExploreInput<'a> {
        ExploreInput {
            type_id: 34,
            source,
            hub_buy_orders,
            hub_best_ask: Some(isk("6.50")),
            unit_volume: Volume::from_ten_thousandths(100),
            cargo: Volume::from_ten_thousandths(1_000_000),
            budget: None,
            hub_price,
            list_fee: BrokerFee::Npc(Rate::from_ppm(30_000)),
            tax: Rate::from_ppm(75_000),
            min_margin: Rate::from_ppm(0),
            jumps: 0,
            freight: None,
        }
    }

    #[test]
    fn list_mode_uses_one_step_under_ask_and_broker_fee() {
        let sell_orders = [order("4.00", 10_000)];
        let input = input(Source::SellOrders(&sell_orders), &[], HubPrice::List);
        let row = price(&input).unwrap();
        assert_eq!(row.avg_sell, isk("6.49"));
        assert_eq!(row.units, 10_000);
        assert_eq!(row.run_profit, isk("18,085.50"));
    }

    #[test]
    fn sell_now_walks_serving_buy_orders() {
        let sell_orders = [order("4.00", 10_000)];
        let hub_buy_orders = [order("6.00", 6_000), order("5.50", 4_000)];
        let input = input(
            Source::SellOrders(&sell_orders),
            &hub_buy_orders,
            HubPrice::SellNow,
        );
        let row = price(&input).unwrap();
        assert_eq!(row.units, 6_000 + 4_000);
        assert_eq!(row.avg_sell, isk("5.80"));
        assert_eq!(row.run_profit, isk("13,650.00"));
    }

    #[test]
    fn hub_mode_changes_profit() {
        let sell_orders = [order("4.00", 10_000)];
        let hub_buy_orders = [order("6.00", 6_000), order("5.50", 4_000)];
        let sell_now_input = input(
            Source::SellOrders(&sell_orders),
            &hub_buy_orders,
            HubPrice::SellNow,
        );
        let list_input = input(
            Source::SellOrders(&sell_orders),
            &hub_buy_orders,
            HubPrice::List,
        );
        assert_eq!(price(&sell_now_input).unwrap().run_profit, isk("13,650.00"));
        assert_eq!(price(&list_input).unwrap().run_profit, isk("18,085.50"));
    }

    #[test]
    fn both_buy_styles_calculate() {
        let sell_orders = [order("4.00", 10_000)];
        let hub_buy_orders = [order("6.00", 10_000)];
        let from_sell_orders = input(
            Source::SellOrders(&sell_orders),
            &hub_buy_orders,
            HubPrice::SellNow,
        );
        assert_eq!(
            price(&from_sell_orders).unwrap().run_profit,
            isk("15,500.00")
        );

        let from_buy_order = input(
            Source::BuyOrder {
                best_bid: isk("4.60"),
                units: 10_000,
                fee: BrokerFee::Npc(Rate::from_ppm(30_000)),
            },
            &hub_buy_orders,
            HubPrice::SellNow,
        );
        let row = price(&from_buy_order).unwrap();
        assert_eq!(row.run_profit, isk("8,017.00"));
        assert_eq!(row.buy_fees, isk("1,383.00"));
    }

    #[test]
    fn money_stays_integer_ten_thousandths() {
        let sell_orders = [order("4.00", 10_000)];
        let input = input(Source::SellOrders(&sell_orders), &[], HubPrice::List);
        let row = price(&input).unwrap();
        assert_eq!(row.run_profit.ten_thousandths(), 180_855_000);
        assert_eq!(row.net_per_unit.ten_thousandths(), 18_086);
        assert_eq!(row.profit_per_m3.ten_thousandths(), 1_808_550);
    }
}
