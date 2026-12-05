//! What a venue's liquidation engine is configured with.

use std::sync::Arc;

use super::{Backstop, DepthProfile, Vault, VenueError};
use crate::Millis;

/// Large positions go to the book in slices: `fraction` of the position per step, when its notional is
/// above `above_usd`. Hyperliquid documents 20% slices for large positions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Partial {
    /// Notional above which a position is sliced, USD.
    pub above_usd: f64,
    /// Share of the position sent to the book per step.
    pub fraction: f64,
}

/// Rules that change *when* a position counts as due while the underlying is shut. A bankrupt position
/// (equity at or below zero at the mark) is due at once whatever these say.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TriggerPolicy {
    /// Steps a position must stay under maintenance margin, consecutively, before it is liquidated. Zero
    /// liquidates on the first.
    pub guard_steps: u32,
    /// Maintenance is tested at the mark clamped to `reference × (1 ± band)`, where the reference is the
    /// mark at the last step before the underlying shut.
    pub band: Option<f64>,
}

/// Liquidation orders move the price. Each step, the book is walked some distance from the mid by the
/// liquidations and the backstop's unwind; `permanent` of that distance stays in the mark for the steps
/// after, on top of the path, and fades back toward the path with `half_life`.
///
/// Without it the path is the mark whatever is sold into the book, which understates a cascade: in a thin
/// book one liquidation's fills push the next position under maintenance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Impact {
    /// Share of the distance walked that stays in the mark, from 0 (none) to 1 (all of it).
    pub permanent: f64,
    /// Time for half of the push to fade; `None` keeps it for the rest of the run.
    pub half_life: Option<Millis>,
}

/// One market's liquidation engine.
#[derive(Clone, Debug)]
pub struct VenueParams {
    /// Maintenance margin as a fraction of notional. Hyperliquid: half the initial margin at maximum
    /// leverage, `1 / (2 × max leverage)`.
    pub maintenance_rate: f64,
    /// Equity, as a fraction of maintenance margin, below which a position goes to the backstop instead of
    /// the book. Hyperliquid documents two thirds.
    pub backstop_trigger: f64,
    /// Slicing of large positions; `None` sends every position whole.
    pub partial: Option<Partial>,
    /// How far from the mark a liquidation order may fill, bps.
    pub max_slippage_bps: f64,
    /// Fee on liquidation fills through the book, as a fraction of notional, paid to the backstop.
    pub liquidation_fee_rate: f64,
    /// When positions count as due while the underlying is shut.
    pub trigger: TriggerPolicy,
    /// The backstop's policy.
    pub backstop: Arc<dyn Backstop>,
    /// The backstop's starting cash, USD.
    pub backstop_capital: f64,
    /// Whether bankrupt positions nothing else can take are closed against opposite traders.
    pub adl: bool,
    /// Depth while the underlying trades.
    pub book_open: DepthProfile,
    /// Depth while it is shut.
    pub book_closed: DepthProfile,
    /// Whether liquidation orders move the mark; `None` leaves the path as it is.
    pub impact: Option<Impact>,
}

impl VenueParams {
    /// Hyperliquid's documented rules around a market's maximum leverage and two depth profiles: a
    /// [`Vault`] backstop with `capital`, taking over below two thirds of maintenance, no slicing, a 100 bps
    /// slippage cap, no fee, and ADL on.
    #[must_use]
    pub fn with_defaults(
        max_leverage: f64,
        capital: f64,
        book_open: DepthProfile,
        book_closed: DepthProfile,
    ) -> Self {
        Self {
            maintenance_rate: 1.0 / (2.0 * max_leverage),
            backstop_trigger: 2.0 / 3.0,
            partial: None,
            max_slippage_bps: 100.0,
            liquidation_fee_rate: 0.0,
            trigger: TriggerPolicy::default(),
            backstop: Arc::new(Vault::default()),
            backstop_capital: capital,
            adl: true,
            book_open,
            book_closed,
            impact: None,
        }
    }

    /// Check every setting is in range, the backstop's included.
    ///
    /// # Errors
    /// Naming the first setting out of range.
    pub fn validate(&self) -> Result<(), VenueError> {
        let bad = |what: &str| Err(VenueError::Params(what.into()));
        // Each test is false for NaN, so NaN is refused.
        let unit = |x: f64| x > 0.0 && x < 1.0;
        let positive = |x: f64| x > 0.0;
        let non_negative = |x: f64| x >= 0.0;
        if !unit(self.maintenance_rate) {
            return bad("maintenance_rate must be between 0 and 1");
        }
        if !(self.backstop_trigger > 0.0 && self.backstop_trigger <= 1.0) {
            return bad("backstop_trigger must be in (0, 1]");
        }
        if let Some(p) = self.partial
            && !(p.above_usd >= 0.0 && p.fraction > 0.0 && p.fraction <= 1.0)
        {
            return bad("partial needs above_usd >= 0 and fraction in (0, 1]");
        }
        if !positive(self.max_slippage_bps) {
            return bad("max_slippage_bps must be positive");
        }
        if !(self.liquidation_fee_rate >= 0.0 && self.liquidation_fee_rate < 1.0) {
            return bad("liquidation_fee_rate must be in [0, 1)");
        }
        if let Some(band) = self.trigger.band
            && !unit(band)
        {
            return bad("band must be between 0 and 1");
        }
        if !non_negative(self.backstop_capital) {
            return bad("backstop_capital must be at least 0");
        }
        if let Some(i) = self.impact
            && !((0.0..=1.0).contains(&i.permanent) && i.half_life.is_none_or(|h| h > 0))
        {
            return bad("impact needs permanent in [0, 1] and a positive half-life");
        }
        self.backstop.validate()
    }
}
