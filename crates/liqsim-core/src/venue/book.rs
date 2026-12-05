//! Resting depth as a cumulative curve, and market orders filled against it.

use super::VenueError;

/// Cumulative resting depth on one side of the book, in USD at the mid, against distance from the mid in
/// basis points: `(10.0, 50_000.0)` means $50k rests within 10 bps. Linear between points, from zero depth
/// at zero bps, and nothing past the last point. The same curve stands for both sides.
#[derive(Clone, Debug, PartialEq)]
pub struct DepthProfile {
    points: Vec<(f64, f64)>,
}

/// What a market order got.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Fill {
    /// USD filled, at the mid.
    pub usd: f64,
    /// Average distance from the mid of what was filled, in bps.
    pub avg_bps: f64,
}

impl DepthProfile {
    /// A profile from `(bps, cumulative USD)` points, both strictly increasing and positive.
    ///
    /// # Errors
    /// If the points are empty, not finite, not positive, or not strictly increasing in both.
    pub fn new(points: impl IntoIterator<Item = (f64, f64)>) -> Result<Self, VenueError> {
        let points: Vec<(f64, f64)> = points.into_iter().collect();
        let increasing = points
            .windows(2)
            .all(|w| w[1].0 > w[0].0 && w[1].1 > w[0].1);
        let positive = points
            .iter()
            .all(|&(b, d)| b.is_finite() && d.is_finite() && b > 0.0 && d > 0.0);
        if points.is_empty() || !increasing || !positive {
            return Err(VenueError::Params(
                "a depth profile needs positive (bps, USD) points increasing in both".into(),
            ));
        }
        Ok(Self { points })
    }

    /// The same profile with every depth multiplied by `factor`.
    #[must_use]
    pub fn scaled(&self, factor: f64) -> Self {
        Self {
            points: self.points.iter().map(|&(b, d)| (b, d * factor)).collect(),
        }
    }

    fn segments(&self) -> impl Iterator<Item = ((f64, f64), (f64, f64))> + '_ {
        std::iter::once((0.0, 0.0))
            .chain(self.points.iter().copied())
            .zip(self.points.iter().copied())
    }

    /// USD resting within `bps` of the mid.
    #[must_use]
    pub fn depth_within(&self, bps: f64) -> f64 {
        for ((b0, d0), (b1, d1)) in self.segments() {
            if bps <= b1 {
                return d0 + (d1 - d0) * ((bps - b0) / (b1 - b0)).max(0.0);
            }
        }
        self.points.last().map_or(0.0, |p| p.1)
    }

    /// Distance from the mid, in bps, at which cumulative depth reaches `usd`: how far a market order for
    /// `usd` walks the book. Past the last point, the last point's distance.
    #[must_use]
    pub fn bps_at(&self, usd: f64) -> f64 {
        for ((b0, d0), (b1, d1)) in self.segments() {
            if usd <= d1 {
                return b0 + (b1 - b0) * (usd - d0) / (d1 - d0);
            }
        }
        self.points.last().map_or(0.0, |p| p.0)
    }

    /// Fill a market order for `request` USD when `used` USD of this side has already been taken, going no
    /// further than `max_bps` from the mid.
    #[must_use]
    pub fn fill(&self, used: f64, request: f64, max_bps: f64) -> Fill {
        let cap = self.depth_within(max_bps);
        let (start, end) = (
            used.max(0.0).min(cap),
            (used.max(0.0) + request.max(0.0)).min(cap),
        );
        if end <= start {
            return Fill::default();
        }
        // bps is linear in depth within each segment, so each piece averages its two ends.
        let mut cuts: Vec<f64> = vec![start];
        cuts.extend(
            self.points
                .iter()
                .map(|p| p.1)
                .filter(|&d| d > start && d < end),
        );
        cuts.push(end);
        let area: f64 = cuts
            .windows(2)
            .map(|w| (w[1] - w[0]) * (self.bps_at(w[0]) + self.bps_at(w[1])) / 2.0)
            .sum();
        Fill {
            usd: end - start,
            avg_bps: area / (end - start),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> DepthProfile {
        DepthProfile::new([(10.0, 100.0), (30.0, 300.0)]).unwrap()
    }

    #[test]
    fn depth_is_linear_and_stops_at_the_last_point() {
        let p = profile();
        assert!((p.depth_within(5.0) - 50.0).abs() < 1e-9);
        assert!((p.depth_within(20.0) - 200.0).abs() < 1e-9);
        assert!((p.depth_within(99.0) - 300.0).abs() < 1e-9);
    }

    #[test]
    fn fills_average_the_depth_they_walk_through() {
        let p = profile();
        let f = p.fill(0.0, 100.0, 1_000.0);
        assert!((f.usd - 100.0).abs() < 1e-9 && (f.avg_bps - 5.0).abs() < 1e-9);
        // 0..300 USD: 0..10 bps over the first 100, 10..30 over the next 200.
        let f = p.fill(0.0, 300.0, 1_000.0);
        assert!((f.avg_bps - (100.0 * 5.0 + 200.0 * 20.0) / 300.0).abs() < 1e-9);
    }

    #[test]
    fn depth_already_used_and_the_slippage_cap_both_bind() {
        let p = profile();
        let f = p.fill(100.0, 1_000.0, 20.0);
        assert!(
            (f.usd - 100.0).abs() < 1e-9,
            "only 100..200 USD lies within 20 bps"
        );
        assert!((f.avg_bps - 15.0).abs() < 1e-9);
        assert_eq!(
            p.fill(300.0, 50.0, 1_000.0),
            Fill::default(),
            "nothing left"
        );
    }

    #[test]
    fn bad_profiles_are_refused() {
        assert!(DepthProfile::new([]).is_err());
        assert!(DepthProfile::new([(10.0, 100.0), (5.0, 200.0)]).is_err());
        assert!(DepthProfile::new([(10.0, 100.0), (20.0, 100.0)]).is_err());
        assert!(DepthProfile::new([(0.0, 100.0)]).is_err());
    }
}
