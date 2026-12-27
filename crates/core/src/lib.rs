//! Core logic: game data, prices and calculations. No UI.
// Plain sums, decimal arithmetic, `as` and `/` are refused in this crate, so that a number that does
// not fit cannot become a wrong amount. Tests are left out, but a file may name these lints for its own.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::float_arithmetic,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

pub mod blueprint_offers;
pub mod buylist;
pub mod contracts;
pub mod decimal;
pub mod explore;
pub mod fees;
pub mod format;
pub mod freight;
pub mod industry;
pub mod invention;
pub mod invention_cost;
pub mod job_cost;
pub mod job_time;
pub mod ledger;
pub mod make_or_buy;
pub mod market_flags;
pub mod materials;
pub mod money;
pub mod net_worth;
pub mod paste;
pub mod plan;
pub mod plan_cost;
pub mod price_history;
pub mod price_step;
pub mod profit;
pub mod reserve;
pub mod restock;
pub mod route_warnings;
pub mod stock;
pub mod stockpile;
pub mod trade_route;
pub mod user_agent;
pub mod volume;
