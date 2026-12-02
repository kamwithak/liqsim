/// Milliseconds since the Unix epoch, UTC.
pub type Millis = i64;

/// Which side of the market the liquidated position was on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    /// A long: liquidated when the price falls to the trigger.
    Long,
    /// A short: liquidated when the price rises to the trigger.
    Short,
}

impl Side {
    /// +1 for a long, -1 for a short: the sign of the position's exposure to the price.
    #[must_use]
    pub fn sign(self) -> f64 {
        match self {
            Side::Long => 1.0,
            Side::Short => -1.0,
        }
    }

    /// True when `price` is at or past `trigger` in the direction that liquidates this side.
    #[must_use]
    pub fn is_past(self, price: f64, trigger: f64) -> bool {
        self.sign() * (price - trigger) <= 0.0
    }
}

/// The closure a liquidation happened in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    /// When the underlying market closed: the reference for the band.
    pub shut: Millis,
    /// When the rules stop, because the underlying trades again (for US stocks, 4:00 New York premarket).
    /// From here on a position is liquidated on the first price past its trigger.
    pub resume: Millis,
    /// When the replay stops. A position never liquidated by then is marked at the price at `end`.
    pub end: Millis,
}

/// Whether the underlying itself traded at the liquidation's trigger, judged outside this crate (for
/// example against the stock's range from the close to the next morning).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Verdict {
    /// The underlying reached the trigger: the liquidation was the market's doing.
    Reached,
    /// The underlying never traded at the trigger: only the perp went there.
    Unreached,
}

/// One liquidation that happened.
#[derive(Clone, Debug, PartialEq)]
pub struct Liquidation {
    /// The perp, for example `xyz:NVDA`.
    pub market: String,
    /// When it was liquidated.
    pub time: Millis,
    /// The side of the liquidated position.
    pub side: Side,
    /// Position size in base units.
    pub size: f64,
    /// Position notional in USD.
    pub notional: f64,
    /// The mark price that triggered it, taken as the position's liquidation price.
    pub trigger: f64,
    /// The average price it was closed at.
    pub fill: f64,
    /// The closure it happened in.
    pub window: Window,
    /// Whether the underlying reached the trigger, if that was tested.
    pub verdict: Option<Verdict>,
}
