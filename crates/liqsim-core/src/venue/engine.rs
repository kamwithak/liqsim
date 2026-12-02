//! The liquidation waterfall, one step at a time.

use super::{VenueError, VenueParams};
use crate::Millis;

/// A trader's position as the run starts.
#[derive(Clone, Debug, PartialEq)]
pub struct PositionSpec {
    /// Account name, for reports.
    pub account: String,
    /// Signed size in base units: positive long, negative short.
    pub size: f64,
    /// Average entry price.
    pub entry: f64,
    /// Isolated margin posted, USD.
    pub collateral: f64,
}

/// One point of the mark path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tick {
    /// When.
    pub time: Millis,
    /// The mark price: what margin is tested against, and the mid that liquidation orders fill around.
    pub mark: f64,
    /// Whether the underlying market is shut.
    pub closed: bool,
}

/// How far down the waterfall a liquidation went.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Stage {
    /// Sold (or bought back) into the book.
    Book,
    /// Taken over by the backstop within its limits.
    Backstop,
    /// Closed against opposite traders at its bankruptcy price.
    Adl,
    /// Pushed onto the backstop past its limits, because nothing else could take it.
    Forced,
}

/// Everything the engine did, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Part or all of a position closed into the book.
    Book {
        /// When.
        time: Millis,
        /// Index of the trader.
        trader: usize,
        /// Base units closed.
        size: f64,
        /// Average fill.
        price: f64,
        /// Mark at the time.
        mark: f64,
        /// Liquidation fee paid to the backstop, USD.
        fee: f64,
    },
    /// The backstop paid for a book fill past the trader's bankruptcy price.
    Insurance {
        /// When.
        time: Millis,
        /// Index of the trader.
        trader: usize,
        /// USD paid.
        usd: f64,
    },
    /// The backstop took a position over, with whatever equity was left in it.
    Takeover {
        /// When.
        time: Millis,
        /// Index of the trader.
        trader: usize,
        /// Base units taken.
        size: f64,
        /// Mark at the time.
        mark: f64,
        /// The position's equity at the mark, which the backstop inherits; negative is a loss to it.
        equity: f64,
        /// True when it was past the backstop's limits and nothing else could take it.
        forced: bool,
    },
    /// Part of a bankrupt position closed against an opposite trader at the bankruptcy price.
    Adl {
        /// When.
        time: Millis,
        /// Index of the bankrupt trader.
        trader: usize,
        /// Index of the trader deleveraged.
        counterparty: usize,
        /// Base units closed.
        size: f64,
        /// The bankruptcy price both sides closed at.
        price: f64,
        /// Mark at the time.
        mark: f64,
    },
    /// The backstop sold (or bought back) inventory into the book.
    Unwind {
        /// When.
        time: Millis,
        /// Base units closed.
        size: f64,
        /// Average fill.
        price: f64,
        /// Mark at the time.
        mark: f64,
    },
}

/// A trader's isolated position.
#[derive(Clone, Debug, PartialEq)]
pub struct Trader {
    /// Account name.
    pub account: String,
    /// Signed size in base units.
    pub size: f64,
    /// Average entry price. Positions only shrink in a run, so it never changes.
    pub entry: f64,
    /// Cash: collateral plus realised profit and loss, less the entry cost of the open position. Equity is
    /// `cash + size × mark`.
    pub cash: f64,
    /// Collateral posted at the start.
    pub collateral: f64,
    /// The deepest stage this trader was liquidated at, if any.
    pub stage: Option<Stage>,
    breach_steps: u32,
}

impl Trader {
    /// Equity at `mark`.
    #[must_use]
    pub fn equity(&self, mark: f64) -> f64 {
        self.cash + self.size * mark
    }
}

/// A position and its cash, for the backstop and for the book's makers.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Party {
    /// Signed size in base units.
    pub size: f64,
    /// Cash.
    pub cash: f64,
}

impl Party {
    /// Equity at `mark`.
    #[must_use]
    pub fn equity(&self, mark: f64) -> f64 {
        self.cash + self.size * mark
    }
}

/// Running totals the summary needs and the event list cannot give cheaply.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Tally {
    pub trader_cost: f64,
    pub deficit: f64,
    pub adl_haircut: f64,
    pub backstop_min_equity: f64,
    pub backstop_max_inventory: f64,
    pub cash_at_start: f64,
}

/// One market's traders, backstop and book, stepped along a mark path.
#[derive(Clone, Debug)]
pub struct Venue {
    pub(super) params: VenueParams,
    pub(super) traders: Vec<Trader>,
    pub(super) backstop: Party,
    pub(super) makers: Party,
    pub(super) events: Vec<Event>,
    pub(super) tally: Tally,
    pub(super) last_mark: f64,
    last_open_mark: Option<f64>,
    reference: Option<f64>,
    /// USD of depth taken this step: (bids, asks).
    used: (f64, f64),
}

/// Changes `size` by `delta` at `price`, paying for it from `cash`.
fn trade(size: &mut f64, cash: &mut f64, delta: f64, price: f64) {
    *size += delta;
    *cash -= delta * price;
}

impl Venue {
    /// A venue at `mark` holding `positions`. The book's makers hold the other side of any imbalance
    /// between longs and shorts, entered at `mark`.
    ///
    /// # Errors
    /// If the parameters are out of range, the mark is not positive, or a position has no size, a
    /// non-positive entry or collateral.
    pub fn new(
        params: VenueParams,
        positions: &[PositionSpec],
        mark: f64,
    ) -> Result<Self, VenueError> {
        params.validate()?;
        if !(mark.is_finite() && mark > 0.0) {
            return Err(VenueError::Params(
                "the starting mark must be positive".into(),
            ));
        }
        let mut traders = Vec::with_capacity(positions.len());
        for p in positions {
            if !(p.size.is_finite()
                && p.size != 0.0
                && p.entry > 0.0
                && p.collateral > 0.0
                && p.entry.is_finite()
                && p.collateral.is_finite())
            {
                return Err(VenueError::Position(p.account.clone()));
            }
            traders.push(Trader {
                account: p.account.clone(),
                size: p.size,
                entry: p.entry,
                cash: p.collateral - p.size * p.entry,
                collateral: p.collateral,
                stage: None,
                breach_steps: 0,
            });
        }
        let net: f64 = traders.iter().map(|t| t.size).sum();
        let makers = Party {
            size: -net,
            cash: net * mark,
        };
        let backstop = Party {
            size: 0.0,
            cash: params.backstop.capital,
        };
        let cash_at_start =
            traders.iter().map(|t| t.cash).sum::<f64>() + backstop.cash + makers.cash;
        Ok(Self {
            tally: Tally {
                backstop_min_equity: backstop.cash,
                cash_at_start,
                ..Tally::default()
            },
            params,
            traders,
            backstop,
            makers,
            events: Vec::new(),
            last_mark: mark,
            last_open_mark: None,
            reference: None,
            used: (0.0, 0.0),
        })
    }

    /// The traders.
    #[must_use]
    pub fn traders(&self) -> &[Trader] {
        &self.traders
    }

    /// The backstop.
    #[must_use]
    pub fn backstop(&self) -> Party {
        self.backstop
    }

    /// The book's makers: everyone outside the modelled traders who took the other side of a fill.
    #[must_use]
    pub fn makers(&self) -> Party {
        self.makers
    }

    /// Everything the engine did, in order.
    #[must_use]
    pub fn events(&self) -> &[Event] {
        &self.events
    }

    /// The parameters.
    #[must_use]
    pub fn params(&self) -> &VenueParams {
        &self.params
    }

    /// Sum of every party's cash. Every transfer is between two parties, so this never changes; with
    /// longs and shorts balanced it is also the sum of their equity at any mark.
    #[must_use]
    pub fn total_cash(&self) -> f64 {
        self.traders.iter().map(|t| t.cash).sum::<f64>() + self.backstop.cash + self.makers.cash
    }

    /// Net position across every party, which is zero.
    #[must_use]
    pub fn net_size(&self) -> f64 {
        self.traders.iter().map(|t| t.size).sum::<f64>() + self.backstop.size + self.makers.size
    }

    /// Advance one step: liquidate every position that is due, most distressed first, then let the
    /// backstop unwind. Depth taken by one liquidation is gone for the next within the same step; the
    /// book refills by the next step.
    pub fn step(&mut self, tick: Tick) {
        let Tick { time, mark, closed } = tick;
        if closed {
            if self.reference.is_none() {
                self.reference = Some(self.last_open_mark.unwrap_or(mark));
            }
        } else {
            self.reference = None;
            self.last_open_mark = Some(mark);
        }
        self.last_mark = mark;
        self.used = (0.0, 0.0);

        let rate = self.params.maintenance_rate;
        let ratio = |t: &Trader| t.equity(mark) / (rate * t.size.abs() * mark);
        let mut order: Vec<usize> = (0..self.traders.len())
            .filter(|&i| self.traders[i].size != 0.0)
            .collect();
        order.sort_by(|&a, &b| {
            ratio(&self.traders[a])
                .total_cmp(&ratio(&self.traders[b]))
                .then(a.cmp(&b))
        });
        for i in order {
            if self.traders[i].size != 0.0 {
                self.liquidate_if_due(i, time, mark, closed);
            }
        }
        self.unwind(time, mark, closed);

        self.tally.backstop_min_equity = self
            .tally
            .backstop_min_equity
            .min(self.backstop.equity(mark));
        self.tally.backstop_max_inventory = self
            .tally
            .backstop_max_inventory
            .max(self.backstop.size.abs() * mark);
    }

    fn liquidate_if_due(&mut self, i: usize, time: Millis, mark: f64, closed: bool) {
        let params = &self.params;
        let rate = params.maintenance_rate;
        let trader = &self.traders[i];
        let equity = trader.equity(mark);
        let bankrupt = equity <= 0.0;
        let test = match (closed, params.trigger.band, self.reference) {
            (true, Some(width), Some(reference)) => {
                mark.clamp(reference * (1.0 - width), reference * (1.0 + width))
            }
            _ => mark,
        };
        let breach = trader.equity(test) < rate * trader.size.abs() * test;
        let need = if closed {
            params.trigger.guard_steps.max(1)
        } else {
            1
        };
        let steps = if breach { trader.breach_steps + 1 } else { 0 };
        self.traders[i].breach_steps = steps;
        // A bankrupt position goes at once, whatever the closed-hours rules say.
        if !bankrupt && steps < need {
            return;
        }

        let before = equity;
        self.waterfall(i, time, mark, closed);
        let after = self.traders[i].equity(mark);
        self.tally.trader_cost += (before.max(0.0) - after).max(0.0);
        self.tally.deficit += (-before).max(0.0);
    }

    fn waterfall(&mut self, i: usize, time: Millis, mark: f64, closed: bool) {
        let (rate, trigger) = (self.params.maintenance_rate, self.params.backstop_trigger);
        let health = |t: &Trader| (t.equity(mark), rate * t.size.abs() * mark);

        // 1. The book, while the position is still above the backstop line.
        let (equity, mm) = health(&self.traders[i]);
        if equity > 0.0 && equity >= trigger * mm {
            let filled = self.book(i, time, mark, closed, true);
            if self.traders[i].size == 0.0 {
                return;
            }
            let (equity, mm) = health(&self.traders[i]);
            if filled > 0.0 && equity > 0.0 && equity >= trigger * mm {
                return; // the rest goes on the next step
            }
        }
        // 2. The backstop, within its limits.
        if self.backstop_can_take(i, mark) {
            self.takeover(i, time, mark, false);
            return;
        }
        // 3. A bankrupt position the backstop cannot take: ADL, then the backstop as last resort.
        if self.traders[i].equity(mark) <= 0.0 {
            self.resolve_bankrupt(i, time, mark);
            return;
        }
        // Solvent, but the backstop will not take it: the book takes what it can, unsliced, and the rest
        // waits for the next step, unless the fill itself went past bankruptcy.
        self.book(i, time, mark, closed, false);
        if self.traders[i].size != 0.0 && self.traders[i].equity(mark) <= 0.0 {
            self.resolve_bankrupt(i, time, mark);
        }
    }

    fn resolve_bankrupt(&mut self, i: usize, time: Millis, mark: f64) {
        if self.params.adl {
            self.adl(i, time, mark);
        }
        if self.traders[i].size != 0.0 {
            self.takeover(i, time, mark, true);
        }
    }

    /// Close part (or all) of trader `i` into the book. Returns the base units closed.
    fn book(&mut self, i: usize, time: Millis, mark: f64, closed: bool, sliced: bool) -> f64 {
        let p = &self.params;
        let t = &self.traders[i];
        let (sign, held) = (t.size.signum(), t.size.abs());
        let want = match p.partial {
            Some(part) if sliced && held * mark > part.above_usd => held * part.fraction,
            _ => held,
        };
        let profile = if closed { &p.book_closed } else { &p.book_open };
        let used = if sign > 0.0 { self.used.0 } else { self.used.1 };
        let fill = profile.fill(used, want * mark, p.max_slippage_bps);
        if fill.usd <= 0.0 {
            return 0.0;
        }
        if sign > 0.0 {
            self.used.0 += fill.usd;
        } else {
            self.used.1 += fill.usd;
        }
        let size = if fill.usd >= want * mark * (1.0 - 1e-12) {
            want
        } else {
            fill.usd / mark
        };
        let price = mark * (1.0 - sign * fill.avg_bps / 1e4);
        let fee = p.liquidation_fee_rate * size * mark;

        let t = &mut self.traders[i];
        trade(&mut t.size, &mut t.cash, -sign * size, price);
        if t.size.abs() <= held * 1e-12 {
            t.size = 0.0;
        }
        t.cash -= fee;
        t.stage = t.stage.max(Some(Stage::Book));
        trade(
            &mut self.makers.size,
            &mut self.makers.cash,
            sign * size,
            price,
        );
        self.backstop.cash += fee;
        self.events.push(Event::Book {
            time,
            trader: i,
            size,
            price,
            mark,
            fee,
        });

        let t = &mut self.traders[i];
        if t.size == 0.0 && t.cash < 0.0 {
            let paid = -t.cash;
            t.cash = 0.0;
            self.backstop.cash -= paid;
            self.events.push(Event::Insurance {
                time,
                trader: i,
                usd: paid,
            });
        }
        size
    }

    fn backstop_can_take(&self, i: usize, mark: f64) -> bool {
        let b = &self.params.backstop;
        let t = &self.traders[i];
        b.enabled
            && (self.backstop.size + t.size).abs() * mark <= b.max_inventory_usd * (1.0 + 1e-12)
            && self.backstop.equity(mark) + t.equity(mark) >= 0.0
    }

    fn takeover(&mut self, i: usize, time: Millis, mark: f64, forced: bool) {
        let t = &mut self.traders[i];
        let (size, equity) = (t.size, t.equity(mark));
        self.backstop.size += t.size;
        self.backstop.cash += t.cash;
        t.size = 0.0;
        t.cash = 0.0;
        t.stage = t.stage.max(Some(if forced {
            Stage::Forced
        } else {
            Stage::Backstop
        }));
        self.events.push(Event::Takeover {
            time,
            trader: i,
            size: size.abs(),
            mark,
            equity,
            forced,
        });
    }

    /// Close bankrupt trader `i` against opposite traders, best-ranked first, at its bankruptcy price.
    /// No counterparty is taken below zero equity; what none can take stays with `i`.
    fn adl(&mut self, i: usize, time: Millis, mark: f64) {
        let sign = self.traders[i].size.signum();
        let price = -self.traders[i].cash / self.traders[i].size;
        // What each unit costs a counterparty, against closing it at the mark.
        let per_unit = (sign * (price - mark)).max(0.0);
        let mut queue: Vec<(usize, f64)> = self
            .traders
            .iter()
            .enumerate()
            .filter(|&(j, t)| j != i && t.size * sign < 0.0 && t.equity(mark) > 0.0)
            .map(|(j, t)| (j, adl_rank(t, mark)))
            .collect();
        queue.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        for (j, _) in queue {
            let left = self.traders[i].size.abs();
            if left == 0.0 {
                break;
            }
            let cp = &self.traders[j];
            let mut size = left.min(cp.size.abs());
            if per_unit > 0.0 {
                size = size.min(cp.equity(mark) / per_unit);
            }
            if size <= 0.0 {
                continue;
            }
            let t = &mut self.traders[i];
            trade(&mut t.size, &mut t.cash, -sign * size, price);
            if t.size.abs() <= left * 1e-12 {
                t.size = 0.0;
            }
            t.stage = t.stage.max(Some(Stage::Adl));
            let c = &mut self.traders[j];
            let held = c.size.abs();
            trade(&mut c.size, &mut c.cash, sign * size, price);
            if c.size.abs() <= held * 1e-12 {
                c.size = 0.0;
            }
            self.tally.adl_haircut += size * per_unit;
            self.events.push(Event::Adl {
                time,
                trader: i,
                counterparty: j,
                size,
                price,
                mark,
            });
        }
    }

    fn unwind(&mut self, time: Millis, mark: f64, closed: bool) {
        let b = self.params.backstop;
        if self.backstop.size == 0.0 || (closed && !b.unwind_when_closed) {
            return;
        }
        let profile = if closed {
            &self.params.book_closed
        } else {
            &self.params.book_open
        };
        let (sign, held) = (self.backstop.size.signum(), self.backstop.size.abs());
        let budget = b.unwind_participation * profile.depth_within(b.unwind_max_bps);
        let used = if sign > 0.0 { self.used.0 } else { self.used.1 };
        let want = (held * mark).min(budget);
        let fill = profile.fill(used, want, b.unwind_max_bps);
        if fill.usd <= 0.0 {
            return;
        }
        if sign > 0.0 {
            self.used.0 += fill.usd;
        } else {
            self.used.1 += fill.usd;
        }
        let size = if fill.usd >= held * mark * (1.0 - 1e-12) {
            held
        } else {
            fill.usd / mark
        };
        let price = mark * (1.0 - sign * fill.avg_bps / 1e4);
        trade(
            &mut self.backstop.size,
            &mut self.backstop.cash,
            -sign * size,
            price,
        );
        if self.backstop.size.abs() <= held * 1e-12 {
            self.backstop.size = 0.0;
        }
        trade(
            &mut self.makers.size,
            &mut self.makers.cash,
            sign * size,
            price,
        );
        self.events.push(Event::Unwind {
            time,
            size,
            price,
            mark,
        });
    }
}

/// The ADL queue's order, as Binance and Bybit publish it: profit ratio × effective leverage for a
/// profitable position, profit ratio ÷ effective leverage for a losing one; highest goes first.
fn adl_rank(t: &Trader, mark: f64) -> f64 {
    let profit = t.size * (mark - t.entry) / (t.size.abs() * t.entry);
    let leverage = t.size.abs() * mark / t.equity(mark);
    if profit >= 0.0 {
        profit * leverage
    } else {
        profit / leverage
    }
}

/// Run `positions` along `path`, starting at the first tick's mark.
///
/// # Errors
/// As [`Venue::new`], or if the path is empty or has a non-positive mark.
pub fn simulate(
    params: &VenueParams,
    positions: &[PositionSpec],
    path: &[Tick],
) -> Result<Venue, VenueError> {
    let first = path
        .first()
        .ok_or_else(|| VenueError::Params("the mark path is empty".into()))?;
    if path.iter().any(|t| !(t.mark.is_finite() && t.mark > 0.0)) {
        return Err(VenueError::Params("every mark must be positive".into()));
    }
    let mut v = Venue::new(params.clone(), positions, first.mark)?;
    for &tick in path {
        v.step(tick);
    }
    Ok(v)
}
