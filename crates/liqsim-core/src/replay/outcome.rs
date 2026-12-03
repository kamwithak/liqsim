use super::{Execution, Liquidation};

/// What became of a liquidated position under a rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Fate {
    /// Liquidated while the underlying was still shut (as it happened, or after a guard held).
    DuringClosure,
    /// Held through the closure, then liquidated once the underlying traded again.
    AfterResume,
    /// Never liquidated before the window's end.
    Survived,
}

/// A rule's result for one liquidation, against what actually happened.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Outcome {
    /// What became of the position.
    pub fate: Fate,
    /// USD the trader keeps against what happened: positive when the rule left them better off.
    pub trader: f64,
    /// Extra USD loss the venue absorbs past the position's bankruptcy price: positive is a cost.
    pub venue: f64,
}

/// Score an execution against what happened.
///
/// The trader cannot lose past the bankruptcy price, the trigger moved by the maintenance margin
/// (`maintenance`, a fraction of notional): anything past it is the venue's loss. A survivor is marked
/// at `end_price`, the perp's price at the window's end.
#[must_use]
pub fn score(liq: &Liquidation, exec: Execution, end_price: f64, maintenance: f64) -> Outcome {
    let s = liq.side.sign();
    let bankrupt = liq.trigger * (1.0 - s * maintenance);
    // The trader's exit price, floored (for a long) or capped (for a short) at bankruptcy.
    let capped = |q: f64| {
        if s > 0.0 {
            q.max(bankrupt)
        } else {
            q.min(bankrupt)
        }
    };
    let shortfall = |q: f64| liq.size * (s * (bankrupt - q)).max(0.0);
    let (base_exit, base_venue) = (capped(liq.fill), shortfall(liq.fill));
    let (fate, exit, venue) = match exec {
        None => (Fate::Survived, end_price, 0.0),
        Some((t, q)) => {
            let fate = if t < liq.window.resume {
                Fate::DuringClosure
            } else {
                Fate::AfterResume
            };
            (fate, capped(q), shortfall(q))
        }
    };
    Outcome {
        fate,
        trader: liq.size * s * (exit - base_exit),
        venue: venue - base_venue,
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Side, Window};
    use super::*;

    fn liq(side: Side) -> Liquidation {
        Liquidation {
            market: "T".into(),
            time: 0,
            side,
            size: 2.0,
            notional: 200.0,
            trigger: 100.0,
            fill: 99.0,
            window: Window {
                shut: 0,
                resume: 100,
                end: 200,
            },
            verdict: None,
        }
    }

    #[test]
    fn as_it_happened_changes_nothing() {
        let o = score(&liq(Side::Long), Some((0, 99.0)), 120.0, 0.05);
        assert_eq!((o.fate, o.trader, o.venue), (Fate::DuringClosure, 0.0, 0.0));
    }

    #[test]
    fn a_survivor_is_marked_at_the_end() {
        let o = score(&liq(Side::Long), None, 104.0, 0.05);
        assert_eq!(o.fate, Fate::Survived);
        assert!((o.trader - 2.0 * (104.0 - 99.0)).abs() < 1e-9);
    }

    #[test]
    fn the_venue_takes_what_is_past_bankruptcy() {
        // Bankruptcy for a long at trigger 100 with 5% maintenance is 95. Executed at 90 after the closure.
        let o = score(&liq(Side::Long), Some((150, 90.0)), 90.0, 0.05);
        assert_eq!(o.fate, Fate::AfterResume);
        assert!(
            (o.venue - 2.0 * 5.0).abs() < 1e-9,
            "venue pays 95 - 90 per unit"
        );
        assert!(
            (o.trader - 2.0 * (95.0 - 99.0)).abs() < 1e-9,
            "trader only loses down to bankruptcy"
        );
    }

    #[test]
    fn shorts_mirror_longs() {
        let mut l = liq(Side::Short);
        l.fill = 101.0;
        let o = score(&l, Some((150, 110.0)), 110.0, 0.05);
        assert!(
            (o.venue - 2.0 * 5.0).abs() < 1e-9,
            "bankruptcy at 105, executed at 110"
        );
        let o = score(&l, None, 96.0, 0.05);
        assert!((o.trader - 2.0 * (101.0 - 96.0)).abs() < 1e-9);
    }
}
