//! Inputs a venue can stress before it has positions of its own: a synthetic book, a weekend shock, and
//! the smallest backstop that keeps a shock from reaching ADL.

use super::{PositionSpec, Tick, VenueError, VenueParams, simulate};
use crate::Millis;

/// A synthetic book of isolated positions. Longs and shorts carry the same open interest, spread over
/// as many accounts as each side has.
#[derive(Clone, Debug, PartialEq)]
pub struct BookSpec {
    /// Open interest on each side, USD at the mark.
    pub open_interest_usd: f64,
    /// Accounts holding the longs, and the shorts. Sizes fall off as 1 / rank, so a few accounts hold
    /// much of each side.
    pub long_accounts: usize,
    /// See `long_accounts`.
    pub short_accounts: usize,
    /// The longs' leverage mix as `(leverage, share of accounts)`. Shares are normalised.
    pub long_leverage: Vec<(f64, f64)>,
    /// The shorts' leverage mix, likewise. A side held by a few large accounts is often less levered
    /// than one held by many small ones.
    pub short_leverage: Vec<(f64, f64)>,
    /// Where and when the positions were entered.
    pub entries: Entries,
    /// The mark the book is built at.
    pub mark: f64,
}

/// Where a synthetic book's positions were entered.
#[derive(Clone, Debug, PartialEq)]
pub enum Entries {
    /// Entries spread evenly across `mark × (1 ± width)`: a book opened around the current price.
    Spread(f64),
    /// Each position was opened at the mark of its time, at times spread evenly over the `lookback`
    /// before `start`. A position the price since its entry would have taken under maintenance margin
    /// is gone: it was liquidated before the run starts. Open interest is shared among the rest.
    ///
    /// This is what puts positions near their liquidation price. A book opened along a falling price
    /// holds longs entered above the mark, some with little margin left.
    History {
        /// `(time, mark)`, in time order. It must cover `start − lookback` to `start`.
        history: Vec<(Millis, f64)>,
        /// When the book is taken. The book's own `mark` is the price at this time.
        start: Millis,
        /// How far back positions were opened.
        lookback: Millis,
    },
}

/// The irrational steps behind the low-discrepancy sequences that deal leverage and entry times. Two
/// different ones keep a position's leverage independent of when it was opened.
const GOLDEN: f64 = 0.618_033_988_749_895;
const PLASTIC: f64 = 0.754_877_666_246_692_7;

/// Deal leverage from `mix` to account `k`, so that every size rank gets the whole mix.
fn dealt(mix: &[(f64, f64)], k: usize) -> f64 {
    let total: f64 = mix.iter().map(|l| l.1).sum();
    let u = ((k as f64) * GOLDEN).fract();
    let mut acc = 0.0;
    for &(l, s) in mix {
        acc += s / total;
        if u < acc {
            return l;
        }
    }
    mix.last().map_or(1.0, |l| l.0)
}

fn check_mix(mix: &[(f64, f64)], side: &str) -> Result<(), VenueError> {
    let total: f64 = mix.iter().map(|l| l.1).sum();
    // Each test is false for NaN, so NaN is refused.
    let positive_total = total > 0.0;
    if mix.is_empty()
        || !positive_total
        || !mix
            .iter()
            .all(|&(l, s)| l >= 1.0 && l.is_finite() && s >= 0.0 && s.is_finite())
    {
        return Err(VenueError::Params(format!(
            "the {side} leverage needs (leverage >= 1, share >= 0) pairs with a positive total"
        )));
    }
    Ok(())
}

/// Build the book `spec` describes. Deterministic: the same spec gives the same book. Leverage is dealt
/// to accounts in each side's mix, interleaved so that every size rank gets the full mix.
///
/// # Errors
/// If a field is out of range; with [`Entries::Spread`], if a leverage would start a position under its
/// maintenance margin; with [`Entries::History`], if the history does not cover the lookback or the
/// price since would have liquidated every position on a side.
pub fn synthetic_book(
    spec: &BookSpec,
    maintenance_rate: f64,
) -> Result<Vec<PositionSpec>, VenueError> {
    let positive = |x: f64| x > 0.0;
    let unit = |x: f64| x > 0.0 && x < 1.0;
    if spec.long_accounts == 0
        || spec.short_accounts == 0
        || !positive(spec.open_interest_usd)
        || !(positive(spec.mark) && spec.mark.is_finite())
        || !unit(maintenance_rate)
    {
        return Err(VenueError::Params(
            "a book needs accounts on both sides, open interest, a mark, and a maintenance rate in (0, 1)"
                .into(),
        ));
    }
    check_mix(&spec.long_leverage, "long")?;
    check_mix(&spec.short_leverage, "short")?;
    let mut out = Vec::with_capacity(spec.long_accounts + spec.short_accounts);
    for (side, sign, n, mix) in [
        ("long", 1.0, spec.long_accounts, &spec.long_leverage),
        ("short", -1.0, spec.short_accounts, &spec.short_leverage),
    ] {
        // (rank, entry, leverage) of each position open at the start.
        let open: Vec<(usize, f64, f64)> = match &spec.entries {
            Entries::Spread(width) => spread_entries(spec, *width, sign, n, mix, maintenance_rate)?,
            Entries::History {
                history,
                start,
                lookback,
            } => {
                let open = history_entries(
                    spec.mark,
                    history,
                    *start,
                    *lookback,
                    sign,
                    n,
                    mix,
                    maintenance_rate,
                )?;
                if open.is_empty() {
                    return Err(VenueError::Params(format!(
                        "the price over the lookback would have liquidated every {side} position before the start"
                    )));
                }
                open
            }
        };
        let weights: f64 = open.iter().map(|&(k, ..)| 1.0 / (k + 1) as f64).sum();
        for (k, entry, lev) in open {
            let size = spec.open_interest_usd / spec.mark / ((k + 1) as f64 * weights);
            out.push(PositionSpec {
                account: format!("{side}-{k:05}"),
                size: sign * size,
                entry,
                collateral: size * entry / lev,
            });
        }
    }
    Ok(out)
}

fn spread_entries(
    spec: &BookSpec,
    width: f64,
    sign: f64,
    n: usize,
    mix: &[(f64, f64)],
    maintenance_rate: f64,
) -> Result<Vec<(usize, f64, f64)>, VenueError> {
    if !(0.0..0.5).contains(&width) {
        return Err(VenueError::Params(
            "the entry spread must be in [0, 0.5)".into(),
        ));
    }
    let mark = spec.mark;
    (0..n)
        .map(|k| {
            let offset = if n == 1 {
                0.0
            } else {
                -1.0 + 2.0 * k as f64 / (n - 1) as f64
            };
            let entry = mark * (1.0 + width * offset * sign);
            let lev = dealt(mix, k);
            // Per unit of size: margin, plus profit to the mark, against maintenance at the mark.
            if entry / lev + sign * (mark - entry) <= maintenance_rate * mark {
                return Err(VenueError::Params(format!(
                    "{lev}x with a {:.1}% entry spread starts some positions under maintenance margin",
                    width * 100.0
                )));
            }
            Ok((k, entry, lev))
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn history_entries(
    mark: f64,
    history: &[(Millis, f64)],
    start: Millis,
    lookback: Millis,
    sign: f64,
    n: usize,
    mix: &[(f64, f64)],
    maintenance_rate: f64,
) -> Result<Vec<(usize, f64, f64)>, VenueError> {
    let ordered = history.windows(2).all(|w| w[1].0 > w[0].0);
    let priced = history.iter().all(|p| p.1.is_finite() && p.1 > 0.0);
    if !(ordered && priced) || lookback <= 0 {
        return Err(VenueError::Params(
            "a history needs positive marks in time order, and the lookback must be positive"
                .into(),
        ));
    }
    let from = start - lookback;
    if history.first().is_none_or(|p| p.0 > from) {
        return Err(VenueError::Params(
            "the history must start at or before start − lookback".into(),
        ));
    }
    // The marks up to the start, then the start's own; and the lowest and highest from each on.
    let mut marks: Vec<(Millis, f64)> = history.iter().copied().filter(|p| p.0 < start).collect();
    marks.push((start, mark));
    let mut low = vec![0.0; marks.len()];
    let mut high = vec![0.0; marks.len()];
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for i in (0..marks.len()).rev() {
        lo = lo.min(marks[i].1);
        hi = hi.max(marks[i].1);
        low[i] = lo;
        high[i] = hi;
    }
    let mut open = Vec::with_capacity(n);
    for k in 0..n {
        let u = ((k + 1) as f64 * PLASTIC).fract();
        let when = start - (lookback as f64 * (1.0 - u)).round() as Millis;
        // The mark in force when it was opened: the last one at or before then.
        let at = (marks.partition_point(|p| p.0 <= when).max(1) - 1).min(marks.len() - 2);
        let entry = marks[at].1;
        let lev = dealt(mix, k);
        // Per unit, equity at price p is entry / lev + sign × (p − entry), and it stays at or above
        // maintenance (rate × p) at every mark after entry exactly when it does at the worst one.
        let worst = if sign > 0.0 {
            low[at + 1]
        } else {
            high[at + 1]
        };
        if entry / lev + sign * (worst - entry) >= maintenance_rate * worst {
            open.push((k, entry, lev));
        }
    }
    Ok(open)
}

/// A weekend: the underlying open, then shut while the perp drifts part of the way, then a gap the rest
/// of the way when it reopens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shock {
    /// The whole move, from the close to the reopen, as a fraction: -0.2 is down 20%.
    pub total_move: f64,
    /// Share of the move the perp makes while the underlying is shut; the rest is the gap at the reopen.
    pub during_closure: f64,
    /// Interval between ticks.
    pub step: Millis,
    /// Ticks before the close, while the closure lasts, and after the reopen.
    pub open_before: usize,
    /// See `open_before`.
    pub closed: usize,
    /// See `open_before`.
    pub open_after: usize,
}

/// The mark path for `shock`, starting at `mark` at time zero.
#[must_use]
pub fn weekend_path(mark: f64, shock: &Shock) -> Vec<Tick> {
    let drift_to = mark * (1.0 + shock.total_move * shock.during_closure);
    let end = mark * (1.0 + shock.total_move);
    let mut out = Vec::with_capacity(shock.open_before + shock.closed + shock.open_after);
    let mut time: Millis = 0;
    let mut push = |m: f64, closed: bool| {
        out.push(Tick {
            time,
            mark: m,
            closed,
        });
        time += shock.step;
    };
    for _ in 0..shock.open_before {
        push(mark, false);
    }
    for i in 0..shock.closed {
        let f = (i + 1) as f64 / shock.closed as f64;
        push(mark + (drift_to - mark) * f, true);
    }
    for _ in 0..shock.open_after {
        push(end, false);
    }
    out
}

/// The smallest backstop capital, between zero and `ceiling`, at which `path` sends nothing to ADL or to
/// a forced takeover, to within a dollar or 0.01% of the answer. `None` if even `ceiling` is not enough.
///
/// More capital lets the backstop absorb more, so the outcome falls with capital; the search is a
/// bisection on that. `params.backstop_capital` is ignored.
///
/// # Errors
/// As [`simulate`].
pub fn min_backstop_capital(
    params: &VenueParams,
    positions: &[PositionSpec],
    path: &[Tick],
    ceiling: f64,
) -> Result<Option<f64>, VenueError> {
    let clean = |capital: f64| -> Result<bool, VenueError> {
        let mut p = params.clone();
        p.backstop_capital = capital;
        let s = simulate(&p, positions, path)?.summary();
        Ok(s.adl_notional == 0.0 && s.forced == 0)
    };
    if clean(0.0)? {
        return Ok(Some(0.0));
    }
    if !clean(ceiling)? {
        return Ok(None);
    }
    let (mut lo, mut hi) = (0.0, ceiling);
    for _ in 0..80 {
        if hi - lo <= 1.0_f64.max(hi * 1e-4) {
            break;
        }
        let mid = f64::midpoint(lo, hi);
        if clean(mid)? { hi = mid } else { lo = mid }
    }
    Ok(Some(hi))
}
