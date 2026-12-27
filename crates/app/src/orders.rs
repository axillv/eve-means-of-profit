//! The Orders page: every login character's open market orders, how each stands against its
//! market, and the market's fee bill over the Wallet journal.

pub mod books;
pub mod compare;
pub mod fee_bill;
pub mod kept;
pub mod page;
pub(crate) mod rows;
pub mod view;

pub use page::OrdersPage;
