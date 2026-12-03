//! Test a perp venue's liquidation engine against the hours its underlying market is shut.
//!
//! A perp on a stock trades all weekend; the stock does not. The venue's own book is then the only price
//! there is, liquidations fire on it, and on Monday the real price arrives as a gap. This crate has two
//! parts:
//!
//! - [`venue`] simulates the venue's liquidation engine (the order book, a pluggable [`venue::Backstop`],
//!   then auto-deleveraging) on a book of positions along a price path, and finds the backstop capital a
//!   shock needs.
//! - [`replay`] takes liquidations that happened and replays each under a rule the venue could run while
//!   the market is shut, scoring what the trader keeps and what the venue loses.
//!
//! No dependencies, no I/O. Times are milliseconds since the Unix epoch, UTC.

pub mod replay;
pub mod venue;

/// Milliseconds since the Unix epoch, UTC.
pub type Millis = i64;
