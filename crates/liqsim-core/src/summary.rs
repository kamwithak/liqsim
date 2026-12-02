use crate::{Fate, Liquidation, Outcome, Verdict};

/// One liquidation with its outcome under a rule.
#[derive(Clone, Copy, Debug)]
pub struct Scored<'a> {
    /// The liquidation.
    pub liq: &'a Liquidation,
    /// What the rule made of it.
    pub outcome: Outcome,
}

/// A rule's results over many liquidations. Dollar amounts are USD of position notional unless noted.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Summary {
    /// Liquidations replayed.
    pub count: usize,
    /// Their notional.
    pub notional: f64,
    /// Notional the underlying never traded at, and that it did reach.
    pub unreached: f64,
    /// See `unreached`.
    pub reached: f64,
    /// Notional never liquidated before the window's end.
    pub spared: f64,
    /// Of which the underlying never reached the trigger.
    pub spared_unreached: f64,
    /// Of which the underlying did reach it.
    pub spared_reached: f64,
    /// Notional liquidated once the underlying traded again, instead of during the closure.
    pub after_resume: f64,
    /// USD the traders keep against what happened.
    pub trader: f64,
    /// Extra USD the venue absorbs past bankruptcy, in total and in the worst single liquidation.
    pub venue: f64,
    /// See `venue`.
    pub venue_worst: f64,
}

impl Summary {
    /// Share of the unreached notional the rule spared.
    #[must_use]
    pub fn unreached_share(&self) -> f64 {
        share(self.spared_unreached, self.unreached)
    }

    /// Share of the reached notional the rule spared.
    #[must_use]
    pub fn reached_share(&self) -> f64 {
        share(self.spared_reached, self.reached)
    }
}

fn share(part: f64, whole: f64) -> f64 {
    if whole > 0.0 { part / whole } else { 0.0 }
}

/// Add up a rule's outcomes.
#[must_use]
pub fn summarize<'a>(scored: impl IntoIterator<Item = Scored<'a>>) -> Summary {
    let mut s = Summary::default();
    for Scored { liq, outcome } in scored {
        let n = liq.notional;
        s.count += 1;
        s.notional += n;
        let spared = outcome.fate == Fate::Survived;
        match liq.verdict {
            Some(Verdict::Unreached) => {
                s.unreached += n;
                if spared {
                    s.spared_unreached += n;
                }
            }
            Some(Verdict::Reached) => {
                s.reached += n;
                if spared {
                    s.spared_reached += n;
                }
            }
            None => {}
        }
        if spared {
            s.spared += n;
        }
        if outcome.fate == Fate::AfterResume {
            s.after_resume += n;
        }
        s.trader += outcome.trader;
        s.venue += outcome.venue;
        s.venue_worst = s.venue_worst.max(outcome.venue);
    }
    s
}
