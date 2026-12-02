//! Replay perpetual-futures liquidations under the rules a venue could run while the underlying market
//! is shut.
//!
//! A perp on a stock keeps trading on weekends, when the stock does not. The venue's own book is then the
//! only price there is, and liquidations fire on it. This crate takes liquidations that actually
//! happened, replays each one on the perp's price path under a different rule, and scores the result:
//! did the position survive, what did the trader keep, and what extra loss did the venue absorb.
//!
//! [`venue`] goes further: it simulates the venue's whole liquidation waterfall (the book, the backstop,
//! auto-deleveraging) on a book of positions, and sizes the backstop a weekend shock needs.
//!
//! The crate has no dependencies and no I/O. Times are milliseconds since the Unix epoch, UTC.
//!
//! ```
//! use liqsim_core::{Liquidation, PriceSeries, Rule, Side, Window, replay, score};
//!
//! const MIN: i64 = 60_000;
//! // 15-minute candles. The perp closes at 101 when the stock shuts at t=0, dips to 99.5, then recovers.
//! let series = PriceSeries::new(15 * MIN, [(-15 * MIN, 101.0), (0, 101.0), (15 * MIN, 99.5), (30 * MIN, 101.0), (45 * MIN, 102.0)]);
//! // A long liquidated at its trigger of 100 at t=20min, during the dip.
//! let liq = Liquidation {
//!     market: "DEMO".into(), time: 20 * MIN, side: Side::Long, size: 10.0, notional: 1_000.0,
//!     trigger: 100.0, fill: 99.8,
//!     window: Window { shut: 0, resume: 60 * MIN, end: 60 * MIN }, verdict: None,
//! };
//! let path = series.grid_after(liq.time, liq.window.end);
//! let reference = series.at(liq.window.shut).unwrap();
//! // A 15-minute guard still liquidates: the price is under 100 at the next close.
//! let guard15 = replay(&liq, &path, reference, Rule::Guard { minutes: 15 }, series.step()).unwrap();
//! assert_eq!(guard15, Some((30 * MIN, 99.5)));
//! // A 30-minute guard does not: the dip lasted one candle. The position survives, marked at 102.
//! let guard30 = replay(&liq, &path, reference, Rule::Guard { minutes: 30 }, series.step()).unwrap();
//! assert_eq!(guard30, None);
//! let outcome = score(&liq, guard30, path.last().unwrap().1, 0.05);
//! assert!((outcome.trader - 10.0 * (102.0 - 99.8)).abs() < 1e-9);
//! ```

mod outcome;
mod price;
mod replay;
mod rule;
mod summary;
mod types;
pub mod venue;

pub use outcome::{Fate, Outcome, score};
pub use price::PriceSeries;
pub use replay::{Execution, ReplayError, replay};
pub use rule::{ParseRuleError, Rule};
pub use summary::{Scored, Summary, summarize};
pub use types::{Liquidation, Millis, Side, Verdict, Window};
