use crate::Millis;

/// One market's price history at a fixed interval, from candle closes.
///
/// A candle that opens at `t` closes at `t + step`; its close is the price from then on, until the next
/// close. Intervals with no trade have no candle, so the last close carries forward.
#[derive(Clone, Debug, PartialEq)]
pub struct PriceSeries {
    step: Millis,
    /// (close time, close), sorted by time, one per close time.
    closes: Vec<(Millis, f64)>,
}

impl PriceSeries {
    /// Build a series from `(open time, close)` candles of length `step`, in any order. A repeated open
    /// time keeps the last one given; a non-finite close is dropped.
    ///
    /// # Panics
    /// If `step` is not positive.
    pub fn new(step: Millis, candles: impl IntoIterator<Item = (Millis, f64)>) -> Self {
        assert!(step > 0, "the candle interval must be positive");
        let mut closes: Vec<(Millis, f64)> = candles
            .into_iter()
            .filter(|(_, c)| c.is_finite())
            .map(|(t, c)| (t + step, c))
            .collect();
        closes.sort_by_key(|&(t, _)| t);
        closes.reverse();
        closes.dedup_by_key(|&mut (t, _)| t);
        closes.reverse();
        Self { step, closes }
    }

    /// The candle interval.
    #[must_use]
    pub fn step(&self) -> Millis {
        self.step
    }

    /// The price at `t`: the last close at or before it, or `None` before the first.
    #[must_use]
    pub fn at(&self, t: Millis) -> Option<f64> {
        let i = self.closes.partition_point(|&(ct, _)| ct <= t);
        i.checked_sub(1).map(|i| self.closes[i].1)
    }

    /// The price at every multiple of the interval strictly after `after` and at or before `until`, with
    /// the last close carried forward. Points before the first close are left out.
    #[must_use]
    pub fn grid_after(&self, after: Millis, until: Millis) -> Vec<(Millis, f64)> {
        let first = (after.div_euclid(self.step) + 1) * self.step;
        let mut out = Vec::new();
        let mut i = self.closes.partition_point(|&(ct, _)| ct <= first);
        let mut last = i.checked_sub(1).map(|i| self.closes[i].1);
        let mut t = first;
        while t <= until {
            while i < self.closes.len() && self.closes[i].0 <= t {
                last = Some(self.closes[i].1);
                i += 1;
            }
            if let Some(p) = last {
                out.push((t, p));
            }
            t += self.step;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Millis = 900_000;

    #[test]
    fn at_carries_the_last_close_forward() {
        let s = PriceSeries::new(S, [(0, 10.0), (2 * S, 12.0)]);
        assert_eq!(s.at(S - 1), None);
        assert_eq!(s.at(S), Some(10.0));
        assert_eq!(s.at(2 * S), Some(10.0), "the gap candle has no trade");
        assert_eq!(s.at(3 * S), Some(12.0));
    }

    #[test]
    fn grid_starts_after_the_given_time_and_fills_gaps() {
        let s = PriceSeries::new(S, [(0, 10.0), (2 * S, 12.0)]);
        assert_eq!(
            s.grid_after(S, 4 * S),
            vec![(2 * S, 10.0), (3 * S, 12.0), (4 * S, 12.0)]
        );
        assert_eq!(
            s.grid_after(S + 1, 3 * S),
            vec![(2 * S, 10.0), (3 * S, 12.0)]
        );
        assert!(
            s.grid_after(-5 * S, -S).is_empty(),
            "nothing before the first close"
        );
    }

    #[test]
    fn duplicate_candles_keep_the_last() {
        let s = PriceSeries::new(S, [(0, 10.0), (0, 11.0), (S, f64::NAN)]);
        assert_eq!(s.at(5 * S), Some(11.0));
    }
}
