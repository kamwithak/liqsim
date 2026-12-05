//! One side of a market's order book, measured from `l2Book` snapshots.
//!
//! A snapshot holds at most 20 levels a side. At full precision they rarely reach 100 bps from the mid, so
//! the book is also asked for at 5, 4, 3 and 2 significant figures, which merge prices into wider buckets.
//! Each distance is measured on the finest of these that reaches it.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use liqsim_core::Millis;
use serde_json::{Value, json};

use super::{Info, number, unexpected};

/// Distances from the mid the depth is measured at, in bps.
pub const THRESHOLDS: [f64; 4] = [10.0, 25.0, 50.0, 100.0];

/// Aggregations to ask for, finest first: full precision, then 5 down to 2 significant figures.
const SIG_FIGS: [Option<u32>; 5] = [None, Some(5), Some(4), Some(3), Some(2)];

/// A level within this many bps of a threshold counts as at it, against rounding.
const TOLERANCE_BPS: f64 = 1e-9;

/// A measured depth profile.
#[derive(Debug, PartialEq)]
pub struct Measured {
    /// `(bps, USD)` points, strictly increasing in both, USD in whole dollars: what `DepthProfile::new`
    /// takes.
    pub points: Vec<(f64, f64)>,
    /// When the first snapshot was taken, by Hyperliquid's clock.
    pub time: Millis,
    /// Snapshots the median was taken over.
    pub samples: usize,
}

/// `coin`'s depth on one side: at each threshold, the median over `samples` snapshots `every` apart of the
/// mean of the bid and ask sides. Points that do not increase on the one before are dropped.
pub fn measure(info: &dyn Info, coin: &str, samples: usize, every: Duration) -> Result<Measured> {
    let mut at: Vec<Vec<f64>> = vec![Vec::new(); THRESHOLDS.len()];
    let mut time = None;
    for i in 0..samples {
        if i > 0 {
            std::thread::sleep(every);
        }
        let (t, one_side) = snapshot(info, coin)?;
        time.get_or_insert(t);
        for (values, v) in at.iter_mut().zip(one_side) {
            values.push(v);
        }
    }
    let Some(time) = time else {
        bail!("measuring depth needs at least one snapshot");
    };
    let mut points: Vec<(f64, f64)> = Vec::new();
    for (bps, values) in THRESHOLDS.into_iter().zip(&mut at) {
        let usd = median(values).round();
        if usd > points.last().map_or(0.0, |p| p.1) {
            points.push((bps, usd));
        }
    }
    if points.is_empty() {
        bail!(
            "{coin}'s book had no depth within {} bps of the mid in {samples} snapshots",
            THRESHOLDS[THRESHOLDS.len() - 1]
        );
    }
    Ok(Measured {
        points,
        time,
        samples,
    })
}

/// One snapshot: its time, and the mean of the bid and ask depth at each threshold. Coarser books are only
/// asked for until one reaches the last threshold on both sides.
fn snapshot(info: &dyn Info, coin: &str) -> Result<(Millis, [f64; 4])> {
    let deepest = THRESHOLDS[THRESHOLDS.len() - 1];
    let mut books: Vec<Book> = Vec::new();
    // From the finest book.
    let mut mid: Option<f64> = None;
    for sig in SIG_FIGS {
        let body = json!({"type": "l2Book", "coin": coin, "nSigFigs": sig});
        let book =
            Book::parse(&info.post(&body)?).with_context(|| format!("the book in {body}"))?;
        let m = if let Some(m) = mid {
            m
        } else {
            *mid.insert(book.mid().with_context(|| format!("{coin}'s book"))?)
        };
        let reaches = book.reach(Side::Bid, m) >= deepest && book.reach(Side::Ask, m) >= deepest;
        books.push(book);
        if reaches {
            break;
        }
    }
    let (Some(mid), Some(finest)) = (mid, books.first()) else {
        bail!("no book for {coin}");
    };
    let mut out = [0.0; 4];
    for (o, bps) in out.iter_mut().zip(THRESHOLDS) {
        *o = f64::midpoint(
            within(&books, Side::Bid, mid, bps),
            within(&books, Side::Ask, mid, bps),
        );
    }
    Ok((finest.time, out))
}

#[derive(Clone, Copy)]
enum Side {
    Bid,
    Ask,
}

/// One `l2Book` response: `(price, size)` levels, best first.
struct Book {
    time: Millis,
    bids: Vec<(f64, f64)>,
    asks: Vec<(f64, f64)>,
}

impl Book {
    /// `{"coin": .., "time": ms, "levels": [bids, asks]}`, each level `{"px": "..", "sz": "..", "n": ..}`.
    fn parse(v: &Value) -> Result<Book> {
        let time = v["time"]
            .as_i64()
            .ok_or_else(|| unexpected("a book with a time", v))?;
        let levels = v["levels"]
            .as_array()
            .filter(|l| l.len() == 2)
            .ok_or_else(|| unexpected("levels: [bids, asks]", v))?;
        let side = |s: &Value| -> Result<Vec<(f64, f64)>> {
            s.as_array()
                .ok_or_else(|| unexpected("a list of levels", s))?
                .iter()
                .map(|l| match (number(&l["px"]), number(&l["sz"])) {
                    (Some(px), Some(sz)) if px > 0.0 && sz >= 0.0 => Ok((px, sz)),
                    _ => Err(unexpected("a level with a positive px and a size sz", l)),
                })
                .collect()
        };
        Ok(Book {
            time,
            bids: side(&levels[0])?,
            asks: side(&levels[1])?,
        })
    }

    fn levels(&self, side: Side) -> &[(f64, f64)] {
        match side {
            Side::Bid => &self.bids,
            Side::Ask => &self.asks,
        }
    }

    /// Halfway between the best bid and the best ask.
    fn mid(&self) -> Result<f64> {
        match (self.bids.first(), self.asks.first()) {
            (Some(bid), Some(ask)) => Ok(f64::midpoint(bid.0, ask.0)),
            _ => bail!("needs a bid and an ask to find the mid"),
        }
    }

    /// How far from `mid` the deepest level on `side` is, in bps.
    fn reach(&self, side: Side, mid: f64) -> f64 {
        self.levels(side)
            .last()
            .map_or(0.0, |&(px, _)| distance(side, mid, px))
    }
}

fn distance(side: Side, mid: f64, px: f64) -> f64 {
    match side {
        Side::Bid => (mid - px) / mid * 1e4,
        Side::Ask => (px - mid) / mid * 1e4,
    }
}

/// USD on `side` within `bps` of `mid`, from the finest book whose deepest level on that side is at least
/// that far out, or the coarsest if none is. An aggregated level is priced at the far edge of its bucket
/// (bids round down, asks up), so this counts only what is surely within `bps`.
fn within(books: &[Book], side: Side, mid: f64, bps: f64) -> f64 {
    let book = books
        .iter()
        .find(|b| b.reach(side, mid) >= bps)
        .or(books.last());
    book.map_or(0.0, |b| {
        b.levels(side)
            .iter()
            .filter(|&&(px, _)| distance(side, mid, px) <= bps + TOLERANCE_BPS)
            .map(|&(px, sz)| px * sz)
            .sum()
    })
}

/// The middle value, or the mean of the two middle values.
fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    let n = values.len();
    match n {
        0 => 0.0,
        _ if n % 2 == 1 => values[n / 2],
        _ => f64::midpoint(values[n / 2 - 1], values[n / 2]),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::super::fake::Fake;
    use super::*;

    /// An `l2Book` response in Hyperliquid's shape, from `(px, sz)` levels.
    fn book(time: Millis, bids: &[(f64, f64)], asks: &[(f64, f64)]) -> Value {
        let side = |levels: &[(f64, f64)]| -> Vec<Value> {
            levels
                .iter()
                .map(|(px, sz)| json!({"px": px.to_string(), "sz": sz.to_string(), "n": 3}))
                .collect()
        };
        json!({"coin": "xyz:NVDA", "time": time, "levels": [side(bids), side(asks)]})
    }

    /// A market at a mid of 100: at full precision, levels 5 bps apart out to 20 bps; at 4 significant
    /// figures, 0.1-wide buckets out to 200 bps. 5 figures adds nothing, as for a 2-decimal stock.
    fn market(body: &Value) -> Value {
        type Levels = Vec<(f64, f64)>;
        let ladder = |step: f64, n: usize, size: f64| -> (Levels, Levels) {
            let bids = (0..n)
                .map(|k| (100.0 - step * (k + 1) as f64, size))
                .collect();
            let asks = (0..n)
                .map(|k| (100.0 + step * (k + 1) as f64, size))
                .collect();
            (bids, asks)
        };
        let (bids, asks) = match body["nSigFigs"].as_u64() {
            None | Some(5) => ladder(0.05, 4, 10.0),
            Some(_) => ladder(0.1, 20, 30.0),
        };
        book(1_796_340_000_000, &bids, &asks)
    }

    #[test]
    fn each_threshold_uses_the_finest_book_that_reaches_it() {
        let info = Fake::new(market);
        let m = measure(&info, "xyz:NVDA", 1, Duration::ZERO).unwrap();
        // 10 bps: full precision, levels at 5 and 10 bps, about 10 units each at ~100.
        let ten = (99.95 * 10.0 + 100.05 * 10.0 + 99.9 * 10.0 + 100.1 * 10.0) / 2.0;
        // 25 bps and up: 4 figures, 0.1 apart, so 2, 5 and 10 levels of 30.
        let at4 = |n: usize| -> f64 {
            (1..=n)
                .map(|k| ((100.0 - 0.1 * k as f64) + (100.0 + 0.1 * k as f64)) * 30.0)
                .sum::<f64>()
                / 2.0
        };
        let expect = [ten, at4(2), at4(5), at4(10)];
        assert_eq!(m.points.len(), 4);
        for ((bps, usd), (t, want)) in m.points.iter().zip(THRESHOLDS.iter().zip(expect)) {
            assert!((bps - t).abs() < 1e-12);
            assert!(
                (usd - want.round()).abs() < 1e-9,
                "{bps} bps: {usd} vs {want}"
            );
        }
        assert_eq!(m.time, 1_796_340_000_000);
    }

    #[test]
    fn coarser_books_are_asked_for_only_until_one_reaches_100_bps() {
        let info = Fake::new(market);
        measure(&info, "xyz:NVDA", 2, Duration::ZERO).unwrap();
        let seen = info.seen.borrow();
        let figs: Vec<Value> = seen.iter().map(|b| b["nSigFigs"].clone()).collect();
        // The field is nSigFigs; Hyperliquid ignores any other spelling and sends the full book.
        assert_eq!(
            figs,
            [
                Value::Null,
                json!(5),
                json!(4),
                Value::Null,
                json!(5),
                json!(4)
            ]
        );
        assert!(
            seen.iter()
                .all(|b| b["type"] == "l2Book" && b["coin"] == "xyz:NVDA")
        );
    }

    #[test]
    fn a_book_that_never_reaches_a_threshold_is_read_at_its_coarsest() {
        // Full precision reaches 20 bps and every aggregation 30, so 50 and 100 bps read the 2-figure
        // book. 100 bps adds nothing to 50 and is dropped as not increasing.
        let info = Fake::new(|body: &Value| match body["nSigFigs"].as_u64() {
            None => book(
                5,
                &[(99.9, 1.0), (99.8, 1.0)],
                &[(100.1, 1.0), (100.2, 1.0)],
            ),
            Some(2) => book(
                5,
                &[(99.9, 3.0), (99.7, 3.0)],
                &[(100.1, 3.0), (100.3, 3.0)],
            ),
            Some(_) => book(
                5,
                &[(99.9, 2.0), (99.7, 2.0)],
                &[(100.1, 2.0), (100.3, 2.0)],
            ),
        });
        let m = measure(&info, "BTC", 1, Duration::ZERO).unwrap();
        assert_eq!(info.seen.borrow().len(), 5, "all five aggregations");
        // 10 bps: one unit at ~100 a side. 25: two units, from 5 figures. 50: both levels of three units.
        assert_eq!(m.points, vec![(10.0, 100.0), (25.0, 200.0), (50.0, 600.0)]);
    }

    #[test]
    fn the_median_is_over_snapshots_of_the_mean_of_both_sides() {
        let calls = Cell::new(0);
        let sizes = [1.0, 9.0, 3.0];
        let info = Fake::new(|_: &Value| {
            // One snapshot per call, every aggregation the same and reaching 100 bps at once.
            let s = sizes[calls.get()];
            calls.set(calls.get() + 1);
            book(7, &[(99.0, s)], &[(101.0, 3.0 * s)])
        });
        let m = measure(&info, "BTC", 3, Duration::ZERO).unwrap();
        // At 100 bps the mean of the sides is (99 s + 303 s) / 2 = 201 s, and the median s is 3.
        assert_eq!(m.points, vec![(100.0, (201.0_f64 * 3.0).round())]);
        assert_eq!(m.samples, 3);
    }

    #[test]
    fn an_empty_side_or_a_bookless_coin_is_an_error() {
        let one_sided = Fake::new(|_: &Value| book(1, &[(99.0, 1.0)], &[]));
        let err = measure(&one_sided, "BTC", 1, Duration::ZERO).unwrap_err();
        assert!(format!("{err:#}").contains("a bid and an ask"), "{err:#}");
        let null = Fake::new(|_: &Value| Value::Null);
        let err = measure(&null, "BTC", 1, Duration::ZERO).unwrap_err();
        assert!(
            format!("{err:#}").contains("l2Book"),
            "the request is named: {err:#}"
        );
    }

    #[test]
    fn nothing_within_100_bps_is_an_error() {
        let far = Fake::new(|_: &Value| book(1, &[(50.0, 1.0)], &[(150.0, 1.0)]));
        let err = measure(&far, "BTC", 1, Duration::ZERO).unwrap_err();
        assert!(
            format!("{err}").contains("no depth within 100 bps"),
            "{err}"
        );
    }

    #[test]
    fn medians() {
        assert!((median(&mut [3.0, 1.0, 2.0]) - 2.0).abs() < 1e-12);
        assert!((median(&mut [4.0, 1.0, 3.0, 2.0]) - 2.5).abs() < 1e-12);
    }
}
