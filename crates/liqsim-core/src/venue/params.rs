//! What a venue's liquidation engine is configured with.

use super::{DepthProfile, VenueError};

/// Large positions go to the book in slices: `fraction` of the position per step, when its notional is
/// above `above_usd`. Hyperliquid documents 20% slices for large positions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Partial {
    /// Notional above which a position is sliced, USD.
    pub above_usd: f64,
    /// Share of the position sent to the book per step.
    pub fraction: f64,
}

/// Rules that change *when* a position counts as liquidatable while the underlying is shut. A bankrupt
/// position (equity at or below zero at the mark) is liquidated at once whatever these say.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TriggerPolicy {
    /// Steps a position must stay under maintenance margin, consecutively, before it is liquidated. Zero
    /// liquidates on the first.
    pub guard_steps: u32,
    /// Maintenance is tested at the mark clamped to `reference × (1 ± band)`, where the reference is the
    /// mark at the last step before the underlying shut.
    pub band: Option<f64>,
}

/// The backstop: the venue's own vault, which takes over positions the book cannot absorb and doubles
/// as the insurance fund that covers fills past bankruptcy.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BackstopParams {
    /// Whether it takes positions over at all.
    pub enabled: bool,
    /// Its starting equity, USD.
    pub capital: f64,
    /// The most inventory it will hold, in USD at the mark.
    pub max_inventory_usd: f64,
    /// Share of the book's depth within `unwind_max_bps` it takes per step when unwinding.
    pub unwind_participation: f64,
    /// How far from the mark its unwind orders may fill, bps.
    pub unwind_max_bps: f64,
    /// Whether it unwinds while the underlying is shut, or holds until it opens.
    pub unwind_when_closed: bool,
}

/// One market's liquidation engine.
#[derive(Clone, Debug, PartialEq)]
pub struct VenueParams {
    /// Maintenance margin as a fraction of notional. Hyperliquid: half the initial margin at maximum
    /// leverage, `1 / (2 × max leverage)`.
    pub maintenance_rate: f64,
    /// Equity, as a fraction of maintenance margin, below which the backstop takes over instead of the
    /// book. Hyperliquid documents two thirds.
    pub backstop_trigger: f64,
    /// Slicing of large positions; `None` sends every position whole.
    pub partial: Option<Partial>,
    /// How far from the mark a liquidation order may fill, bps.
    pub max_slippage_bps: f64,
    /// Fee on liquidation fills through the book, as a fraction of notional, paid to the backstop.
    pub liquidation_fee_rate: f64,
    /// When positions count as liquidatable while the underlying is shut.
    pub trigger: TriggerPolicy,
    /// The backstop.
    pub backstop: BackstopParams,
    /// Whether bankrupt positions the backstop cannot take are auto-deleveraged against opposite traders.
    pub adl: bool,
    /// Depth while the underlying trades.
    pub book_open: DepthProfile,
    /// Depth while it is shut.
    pub book_closed: DepthProfile,
}

impl VenueParams {
    /// Hyperliquid's documented defaults around a market's maximum leverage and two depth profiles: no
    /// slicing, 100 bps slippage cap, no fee, a backstop with `capital` and a 25% unwind participation
    /// within 50 bps that waits for the open, and ADL on.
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
            backstop: BackstopParams {
                enabled: true,
                capital,
                max_inventory_usd: f64::INFINITY,
                unwind_participation: 0.25,
                unwind_max_bps: 50.0,
                unwind_when_closed: false,
            },
            adl: true,
            book_open,
            book_closed,
        }
    }

    /// Check every parameter is in range.
    ///
    /// # Errors
    /// Naming the first parameter out of range.
    pub fn validate(&self) -> Result<(), VenueError> {
        let bad = |what: &str| Err(VenueError::Params(what.into()));
        // Each test is written so that NaN fails it.
        let open_unit = |x: f64| x > 0.0 && x < 1.0;
        let positive = |x: f64| x > 0.0;
        let non_negative = |x: f64| x >= 0.0;
        if !open_unit(self.maintenance_rate) {
            return bad("maintenance_rate must be between 0 and 1");
        }
        if !positive(self.backstop_trigger) || self.backstop_trigger > 1.0 {
            return bad("backstop_trigger must be in (0, 1]");
        }
        if let Some(p) = self.partial
            && !(non_negative(p.above_usd) && positive(p.fraction) && p.fraction <= 1.0)
        {
            return bad("partial needs above_usd >= 0 and fraction in (0, 1]");
        }
        if !positive(self.max_slippage_bps)
            || !non_negative(self.liquidation_fee_rate)
            || self.liquidation_fee_rate >= 1.0
        {
            return bad("max_slippage_bps must be positive and liquidation_fee_rate in [0, 1)");
        }
        if let Some(band) = self.trigger.band
            && !open_unit(band)
        {
            return bad("band must be between 0 and 1");
        }
        let b = &self.backstop;
        let backstop_ok = non_negative(b.capital)
            && non_negative(b.max_inventory_usd)
            && positive(b.unwind_max_bps)
            && positive(b.unwind_participation)
            && b.unwind_participation <= 1.0;
        if !backstop_ok {
            return bad(
                "backstop needs capital and max_inventory_usd >= 0, unwind_max_bps > 0, unwind_participation in (0, 1]",
            );
        }
        Ok(())
    }
}
