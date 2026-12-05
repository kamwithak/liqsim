//! What a run comes to.

use std::collections::HashSet;

use super::{Event, Stage, Venue};

/// A run's results, valued at the last mark. USD throughout; notional is size × mark at the event.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VenueSummary {
    /// Traders at the start.
    pub traders: usize,
    /// Traders liquidated, by the deepest stage each reached: book, backstop, ADL, forced.
    pub liquidated: [usize; 4],
    /// Notional closed into the book.
    pub book_notional: f64,
    /// Notional the backstop took within its limits.
    pub backstop_notional: f64,
    /// Notional closed by ADL.
    pub adl_notional: f64,
    /// Notional pushed onto the backstop past its limits.
    pub forced_notional: f64,
    /// Equity the liquidated traders lost to liquidation itself (slippage, fees, margin handed to the
    /// backstop), not to the price move before it.
    pub trader_cost: f64,
    /// Negative equity the waterfall had to absorb: positions already past bankruptcy when liquidated.
    pub deficit: f64,
    /// Distinct traders deleveraged, and what ADL cost them against closing at the mark.
    pub adl_accounts: usize,
    /// See `adl_accounts`.
    pub adl_haircut: f64,
    /// Backstop takeovers within limits, and forced ones.
    pub takeovers: usize,
    /// See `takeovers`.
    pub forced: usize,
    /// What the backstop paid for fills past bankruptcy.
    pub insurance_paid: f64,
    /// The backstop's equity at the end, less its starting capital.
    pub backstop_pnl: f64,
    /// The lowest the backstop's equity went.
    pub backstop_min_equity: f64,
    /// The most inventory it held, and what it still holds at the end.
    pub backstop_max_inventory: f64,
    /// See `backstop_max_inventory`.
    pub backstop_end_inventory: f64,
    /// What the backstop cannot pay at the end.
    pub bad_debt: f64,
    /// The furthest liquidations pushed the mark from the path, as a fraction of the path's price. Zero
    /// without an [`Impact`](super::Impact).
    pub max_impact: f64,
    /// Change in the sum of every party's cash: zero, up to rounding.
    pub conservation_error: f64,
}

impl Venue {
    /// Sum up the run so far, valued at the last mark.
    #[must_use]
    pub fn summary(&self) -> VenueSummary {
        let mark = self.last_mark;
        let mut s = VenueSummary {
            traders: self.traders.len(),
            ..VenueSummary::default()
        };
        for t in &self.traders {
            match t.stage {
                Some(Stage::Book) => s.liquidated[0] += 1,
                Some(Stage::Backstop) => s.liquidated[1] += 1,
                Some(Stage::Adl) => s.liquidated[2] += 1,
                Some(Stage::Forced) => s.liquidated[3] += 1,
                None => {}
            }
        }
        let mut hit = HashSet::new();
        for e in &self.events {
            match *e {
                Event::Book { size, mark, .. } => s.book_notional += size * mark,
                Event::Insurance { usd, .. } => s.insurance_paid += usd,
                Event::Takeover {
                    size, mark, forced, ..
                } => {
                    if forced {
                        s.forced += 1;
                        s.forced_notional += size * mark;
                    } else {
                        s.takeovers += 1;
                        s.backstop_notional += size * mark;
                    }
                }
                Event::Adl {
                    counterparty,
                    size,
                    mark,
                    ..
                } => {
                    hit.insert(counterparty);
                    s.adl_notional += size * mark;
                }
                Event::Unwind { .. } => {}
            }
        }
        s.adl_accounts = hit.len();
        s.adl_haircut = self.tally.adl_haircut;
        s.trader_cost = self.tally.trader_cost;
        s.deficit = self.tally.deficit;
        let equity = self.backstop.equity(mark);
        s.backstop_pnl = equity - self.params.backstop_capital;
        s.backstop_min_equity = self.tally.backstop_min_equity;
        s.backstop_max_inventory = self.tally.backstop_max_inventory;
        s.backstop_end_inventory = self.backstop.size.abs() * mark;
        s.bad_debt = (-equity).max(0.0);
        s.max_impact = self.tally.max_impact;
        s.conservation_error = self.total_cash() - self.tally.cash_at_start;
        s
    }
}
