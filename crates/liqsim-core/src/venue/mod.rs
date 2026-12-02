//! A venue's liquidation waterfall: the book, then the backstop, then auto-deleveraging.
//!
//! [`crate::replay`] asks what a different rule would have done to liquidations that happened. This module
//! simulates the venue itself: a book of isolated positions, stepped along a mark path, each position
//! liquidated through the waterfall when it falls under maintenance margin:
//!
//! 1. **Book.** The position is closed into resting depth, in slices if it is large. Fills walk down the
//!    depth curve, and depth one liquidation takes is gone for the next in the same step. A fill past the
//!    trader's bankruptcy price is paid for by the backstop, acting as the insurance fund.
//! 2. **Backstop.** Once equity is below `backstop_trigger` × maintenance (Hyperliquid: two thirds), or the
//!    book could not fill, the backstop takes the position over with whatever equity is left, if that keeps
//!    it within its inventory cap and solvent.
//! 3. **ADL.** A bankrupt position the backstop cannot take is closed against opposite traders, highest
//!    profit × leverage first, at its bankruptcy price. No counterparty is taken below zero equity.
//! 4. **Last resort.** Whatever is left goes to the backstop anyway. If that sinks it, the shortfall is bad
//!    debt.
//!
//! While the underlying is shut, a [`TriggerPolicy`] can delay step 1 (a guard, a band). A bankrupt
//! position is liquidated at once whatever the policy says.
//!
//! Money is conserved: every transfer is between two parties (traders, the backstop, and the book's
//! makers), so the sum of their cash never changes and longs always equal shorts. The mark is an input;
//! liquidations move fills, not the mark.

mod book;
mod engine;
mod params;
mod scenario;
mod summary;

use std::fmt;

pub use book::{DepthProfile, Fill};
pub use engine::{Event, Party, PositionSpec, Stage, Tick, Trader, Venue, simulate};
pub use params::{BackstopParams, Partial, TriggerPolicy, VenueParams};
pub use scenario::{BookSpec, Shock, min_backstop_capital, synthetic_book, weekend_path};
pub use summary::VenueSummary;

/// What can go wrong setting a venue up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VenueError {
    /// A parameter is out of range.
    Params(String),
    /// A position has no size, or a non-positive entry or collateral.
    Position(String),
}

impl fmt::Display for VenueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VenueError::Params(why) => write!(f, "{why}"),
            VenueError::Position(account) => {
                write!(
                    f,
                    "position {account:?} needs a non-zero size and a positive entry and collateral"
                )
            }
        }
    }
}

impl std::error::Error for VenueError {}
