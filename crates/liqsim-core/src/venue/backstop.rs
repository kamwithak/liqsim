//! What a venue does with a position its order book could not liquidate.
//!
//! This is where venues differ most, so it is a trait. Three designs come with the crate:
//!
//! - [`Vault`] takes positions over with whatever margin is left and works them out of the book later,
//!   as Hyperliquid's liquidator vault does.
//! - [`InsuranceFund`] never holds a position. It pays the gap when a position closes in the book past
//!   its bankruptcy price, as Binance's and Bybit's funds do, for as long as it has the money.
//! - [`NoBackstop`] does neither: everything the book cannot close goes to auto-deleveraging.
//!
//! A venue with another design implements [`Backstop`]. The engine keeps the backstop's cash and
//! inventory and does every transfer, so a policy only decides and cannot break the accounting.

use std::fmt;

use super::{DepthProfile, VenueError};

/// The backstop's position and cash, as the engine keeps them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Holdings {
    /// Signed inventory in base units.
    pub size: f64,
    /// Cash: starting capital plus everything it has taken in or paid out.
    pub cash: f64,
    /// The current mark.
    pub mark: f64,
}

impl Holdings {
    /// Equity at the mark.
    #[must_use]
    pub fn equity(&self) -> f64 {
        self.cash + self.size * self.mark
    }

    /// Inventory in USD at the mark.
    #[must_use]
    pub fn inventory_usd(&self) -> f64 {
        self.size.abs() * self.mark
    }
}

/// A position offered to the backstop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Offer {
    /// Signed size in base units.
    pub size: f64,
    /// Its equity at the mark, which comes with it. Negative when the position is past bankruptcy.
    pub equity: f64,
    /// The current mark.
    pub mark: f64,
}

/// An order to reduce the backstop's inventory.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Unwind {
    /// How much to close, USD at the mark.
    pub usd: f64,
    /// How far from the mark it may fill, bps.
    pub max_bps: f64,
}

/// A venue's backstop policy. Every method has a default that declines, so a design implements only
/// what it does.
pub trait Backstop: fmt::Debug + Send + Sync {
    /// A short description for reports.
    fn describe(&self) -> String;

    /// Take over a position the book could not liquidate, together with its equity?
    fn take_over(&self, _offer: &Offer, _holdings: &Holdings) -> bool {
        false
    }

    /// Pay `shortfall` so a position can close in the book past its bankruptcy price? If not, the
    /// position goes to auto-deleveraging instead.
    fn covers(&self, _shortfall: f64, _holdings: &Holdings) -> bool {
        false
    }

    /// An order to reduce the inventory this step. `book` is the depth while `closed` is as given.
    fn unwind(&self, _holdings: &Holdings, _closed: bool, _book: &DepthProfile) -> Option<Unwind> {
        None
    }

    /// Check the policy's own settings.
    ///
    /// # Errors
    /// Naming the setting out of range.
    fn validate(&self) -> Result<(), VenueError> {
        Ok(())
    }
}

/// Takes positions over and unwinds them into the book, like Hyperliquid's liquidator vault. It takes a
/// position only while that keeps it within its inventory cap and its equity at or above zero, and pays
/// shortfalls past bankruptcy out of its equity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vault {
    /// The most inventory it will hold, USD at the mark.
    pub max_inventory_usd: f64,
    /// Share of the depth within `unwind_max_bps` it takes per step when unwinding.
    pub unwind_participation: f64,
    /// How far from the mark its unwind orders may fill, bps.
    pub unwind_max_bps: f64,
    /// Whether it unwinds while the underlying is shut, or holds until it reopens.
    pub unwind_when_closed: bool,
}

impl Default for Vault {
    /// No inventory cap; unwinds a quarter of the depth within 50 bps per step, once the underlying opens.
    fn default() -> Self {
        Self {
            max_inventory_usd: f64::INFINITY,
            unwind_participation: 0.25,
            unwind_max_bps: 50.0,
            unwind_when_closed: false,
        }
    }
}

impl Backstop for Vault {
    fn describe(&self) -> String {
        "vault".into()
    }

    fn take_over(&self, offer: &Offer, h: &Holdings) -> bool {
        (h.size + offer.size).abs() * offer.mark <= self.max_inventory_usd * (1.0 + 1e-12)
            && h.equity() + offer.equity >= 0.0
    }

    fn covers(&self, shortfall: f64, h: &Holdings) -> bool {
        h.equity() >= shortfall
    }

    fn unwind(&self, h: &Holdings, closed: bool, book: &DepthProfile) -> Option<Unwind> {
        (h.size != 0.0 && (!closed || self.unwind_when_closed)).then(|| Unwind {
            usd: h
                .inventory_usd()
                .min(self.unwind_participation * book.depth_within(self.unwind_max_bps)),
            max_bps: self.unwind_max_bps,
        })
    }

    fn validate(&self) -> Result<(), VenueError> {
        let ok = self.max_inventory_usd >= 0.0
            && self.unwind_participation > 0.0
            && self.unwind_participation <= 1.0
            && self.unwind_max_bps > 0.0;
        if ok {
            Ok(())
        } else {
            Err(VenueError::Params(
                "a vault needs max_inventory_usd >= 0, unwind_participation in (0, 1] and unwind_max_bps > 0".into(),
            ))
        }
    }
}

/// Never holds a position; pays shortfalls past bankruptcy while its equity lasts, like Binance's and
/// Bybit's insurance funds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InsuranceFund;

impl Backstop for InsuranceFund {
    fn describe(&self) -> String {
        "insurance fund".into()
    }

    fn covers(&self, shortfall: f64, h: &Holdings) -> bool {
        h.equity() >= shortfall
    }
}

/// No backstop: what the book cannot close goes to auto-deleveraging.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NoBackstop;

impl Backstop for NoBackstop {
    fn describe(&self) -> String {
        "none".into()
    }
}
