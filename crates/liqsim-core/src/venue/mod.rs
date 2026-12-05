//! A venue's liquidation engine: the order book, then the backstop, then auto-deleveraging.
//!
//! A book of isolated positions is stepped along a mark path. Each step, every position under maintenance
//! margin goes down the same steps, most distressed first:
//!
//! 1. **Book.** Closed into resting depth, in slices if it is large. Depth one liquidation takes is gone
//!    for the next in the same step. A fill never leaves a position bankrupt: a full close past the
//!    bankruptcy price goes ahead only if the backstop pays the shortfall, and otherwise the book takes as
//!    much as leaves the position solvent.
//! 2. **Backstop.** Below `backstop_trigger` × maintenance (Hyperliquid: two thirds), or when the book
//!    could not close it, the position is offered to the backstop, whose policy decides. See [`Backstop`]:
//!    a [`Vault`] takes positions over, an [`InsuranceFund`] only pays shortfalls, [`NoBackstop`] does
//!    neither, and a venue can write its own.
//! 3. **ADL.** A bankrupt position nothing else will take is closed against opposite traders, highest
//!    profit × leverage first, at its bankruptcy price. No counterparty is taken below zero equity.
//! 4. **Last resort.** Anything left goes to the backstop anyway. If that sinks it, the shortfall is bad
//!    debt.
//!
//! While the underlying is shut, a [`TriggerPolicy`] (a guard, a band) can delay the first step for a
//! position that still has margin. A bankrupt position is liquidated at once.
//!
//! Every transfer is between two parties (traders, the backstop, and the book's makers), so the sum of
//! their cash never changes and longs always equal shorts. The mark is an input: liquidations move fills,
//! not the mark, unless an [`Impact`] is set, in which case what they walk the book through also moves
//! the mark for the steps after.

mod backstop;
mod book;
mod engine;
mod params;
mod scenario;
mod summary;

use std::fmt;

pub use backstop::{Backstop, Holdings, InsuranceFund, NoBackstop, Offer, Unwind, Vault};
pub use book::{DepthProfile, Fill};
pub use engine::{Event, Party, PositionSpec, Stage, Tick, Trader, Venue, simulate};
pub use params::{Impact, Partial, TriggerPolicy, VenueParams};
pub use scenario::{BookSpec, Entries, Shock, min_backstop_capital, synthetic_book, weekend_path};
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
