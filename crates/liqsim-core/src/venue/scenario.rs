//! Inputs a venue can stress before it has positions of its own: a synthetic book, a weekend shock, and
//! the smallest backstop that keeps a shock from reaching ADL.

use super::{PositionSpec, Tick, VenueError, VenueParams, simulate};
use crate::Millis;

/// A synthetic book of isolated positions, balanced between longs and shorts.
#[derive(Clone, Debug, PartialEq)]
pub struct BookSpec {
    /// Open interest on each side, USD at the mark.
    pub open_interest_usd: f64,
    /// Accounts on each side. Sizes fall off as 1 / rank, so a few accounts hold much of the book.
    pub accounts_per_side: usize,
    /// Leverage mix as `(leverage, share of accounts)`. Shares are normalised.
    pub leverage: Vec<(f64, f64)>,
    /// Entries are spread evenly across `mark × (1 ± entry_spread)`.
    pub entry_spread: f64,
    /// The mark the book is built at.
    pub mark: f64,
}

/// Build the book `spec` describes. Deterministic: the same spec gives the same book. Leverage is dealt
/// to accounts in the mix's proportions, interleaved so that every size rank gets the full mix.
///
/// # Errors
/// If a field is out of range, or a leverage would start a position under its maintenance margin.
pub fn synthetic_book(
    spec: &BookSpec,
    maintenance_rate: f64,
) -> Result<Vec<PositionSpec>, VenueError> {
    let n = spec.accounts_per_side;
    let total_share: f64 = spec.leverage.iter().map(|l| l.1).sum();
    let positive = |x: f64| x > 0.0;
    if n == 0
        || !positive(spec.open_interest_usd)
        || !positive(spec.mark)
        || !(0.0..0.5).contains(&spec.entry_spread)
    {
        return Err(VenueError::Params(
            "a book needs accounts, open interest, a mark, and entry_spread in [0, 0.5)".into(),
        ));
    }
    if spec.leverage.is_empty()
        || !positive(total_share)
        || !spec.leverage.iter().all(|&(l, s)| l >= 1.0 && s >= 0.0)
    {
        return Err(VenueError::Params(
            "leverage needs (leverage >= 1, share >= 0) pairs with a positive total".into(),
        ));
    }
    // Interleave leverages so each rank band sees the whole mix: account k takes the leverage whose
    // cumulative share first exceeds the k-th point of a low-discrepancy sequence.
    let pick = |k: usize| {
        let u = ((k as f64) * 0.618_033_988_749_895).fract();
        let mut acc = 0.0;
        for &(l, s) in &spec.leverage {
            acc += s / total_share;
            if u < acc {
                return l;
            }
        }
        spec.leverage.last().map_or(1.0, |l| l.0)
    };
    let weights: f64 = (1..=n).map(|r| 1.0 / r as f64).sum();
    let mut out = Vec::with_capacity(2 * n);
    for (side, sign) in [("long", 1.0), ("short", -1.0)] {
        for k in 0..n {
            let usd = spec.open_interest_usd * (1.0 / (k + 1) as f64) / weights;
            let offset = if n == 1 {
                0.0
            } else {
                -1.0 + 2.0 * k as f64 / (n - 1) as f64
            };
            let entry = spec.mark * (1.0 + spec.entry_spread * offset * sign);
            let lev = pick(k);
            let size = usd / spec.mark;
            let collateral = size * entry / lev;
            let equity = collateral + sign * size * (spec.mark - entry);
            if equity <= maintenance_rate * size * spec.mark {
                return Err(VenueError::Params(format!(
                    "{lev}x with a {:.1}% entry spread starts some positions under maintenance margin",
                    spec.entry_spread * 100.0
                )));
            }
            out.push(PositionSpec {
                account: format!("{side}-{k:04}"),
                size: sign * size,
                entry,
                collateral,
            });
        }
    }
    Ok(out)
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
/// bisection on that. `params.backstop.capital` is ignored.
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
        p.backstop.capital = capital;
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
