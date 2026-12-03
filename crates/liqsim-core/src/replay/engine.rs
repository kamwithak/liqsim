use std::fmt;

use super::{Liquidation, Rule, Side};
use crate::Millis;

/// When and at what price a liquidation is executed under a rule, or `None` if the position survives to
/// the end of the window.
pub type Execution = Option<(Millis, f64)>;

/// A rule that cannot be replayed at the path's resolution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplayError {
    /// A guard must be a whole number of candle intervals, at least one.
    GuardResolution {
        /// The guard asked for.
        minutes: u32,
        /// The candle interval, in minutes.
        step_minutes: i64,
    },
}

impl fmt::Display for ReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReplayError::GuardResolution {
                minutes,
                step_minutes,
            } => write!(
                f,
                "a {minutes}-minute guard cannot be tested on {step_minutes}-minute candles: it must be a whole number of them"
            ),
        }
    }
}

impl std::error::Error for ReplayError {}

/// Replay one liquidation under `rule`.
///
/// `path` is the perp's price at each candle close after the liquidation, up to the window's end, as
/// [`PriceSeries::grid_after`](super::PriceSeries::grid_after) gives it. `reference` is the perp's price
/// when the underlying closed. `step` is the candle interval in milliseconds.
///
/// The trigger is checked on candle closes, so a cross that reverses inside one candle is not seen: a
/// guard of one interval is "still past the trigger at the next close".
///
/// # Errors
/// If a guard is not a whole number of candle intervals.
pub fn replay(
    liq: &Liquidation,
    path: &[(Millis, f64)],
    reference: f64,
    rule: Rule,
    step: Millis,
) -> Result<Execution, ReplayError> {
    let closed = |t: Millis| t < liq.window.resume;
    let as_happened = Ok(Some((liq.time, liq.fill)));
    match rule {
        Rule::Baseline => as_happened,
        Rule::Guard { minutes } => {
            let n = candles(minutes, step)?;
            Ok(first_hold(
                liq,
                path,
                |t| if closed(t) { n } else { 1 },
                |_, p| p,
            ))
        }
        Rule::Band { width } => {
            let (lo, hi) = (reference * (1.0 - width), reference * (1.0 + width));
            // The banded price can still reach a trigger inside the band, so that liquidation stands.
            let reachable = match liq.side {
                Side::Long => liq.trigger >= lo,
                Side::Short => liq.trigger <= hi,
            };
            if reachable {
                return as_happened;
            }
            Ok(first_hold(
                liq,
                path,
                |_| 1,
                |t, p| if closed(t) { p.clamp(lo, hi) } else { p },
            ))
        }
        Rule::GuardAndBand { minutes, width } => {
            let n = candles(minutes, step)?;
            let (lo, hi) = (reference * (1.0 - width), reference * (1.0 + width));
            Ok(first_hold(
                liq,
                path,
                |t| if closed(t) { n } else { 1 },
                |t, p| if closed(t) { p.clamp(lo, hi) } else { p },
            ))
        }
    }
}

fn candles(minutes: u32, step: Millis) -> Result<usize, ReplayError> {
    let m = i64::from(minutes) * 60_000;
    if m < step || m % step != 0 {
        return Err(ReplayError::GuardResolution {
            minutes,
            step_minutes: step / 60_000,
        });
    }
    Ok((m / step) as usize)
}

/// The first point where the trigger price has been past the trigger for `need(t)` consecutive closes;
/// the liquidation executes there at the market price.
fn first_hold(
    liq: &Liquidation,
    path: &[(Millis, f64)],
    need: impl Fn(Millis) -> usize,
    trigger_price: impl Fn(Millis, f64) -> f64,
) -> Execution {
    let mut run = 0usize;
    for &(t, p) in path {
        run = if liq.side.is_past(trigger_price(t, p), liq.trigger) {
            run + 1
        } else {
            0
        };
        if run >= need(t) {
            return Some((t, p));
        }
    }
    None
}
