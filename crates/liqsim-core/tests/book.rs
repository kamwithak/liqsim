//! Synthetic books: entries spread around the mark, and entries along a price history with only the
//! survivors kept.
#![allow(clippy::float_cmp)] // a history book's entries are the history's own prices, copied exactly

use liqsim_core::Millis;
use liqsim_core::venue::{BookSpec, Entries, PositionSpec, synthetic_book};
use proptest::prelude::*;

const HOUR: Millis = 3_600_000;
const DAY: Millis = 24 * HOUR;
/// Maintenance at 10x maximum leverage.
const MMR: f64 = 0.05;

fn spec(entries: Entries, long: &[(f64, f64)], short: &[(f64, f64)]) -> BookSpec {
    BookSpec {
        open_interest_usd: 1e6,
        long_accounts: 50,
        short_accounts: 20,
        long_leverage: long.to_vec(),
        short_leverage: short.to_vec(),
        entries,
        mark: 100.0,
    }
}

fn side(book: &[PositionSpec], long: bool) -> impl Iterator<Item = &PositionSpec> {
    book.iter().filter(move |p| (p.size > 0.0) == long)
}

fn open_interest(book: &[PositionSpec], long: bool, mark: f64) -> f64 {
    side(book, long).map(|p| p.size.abs() * mark).sum()
}

fn close_to(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * (1.0 + b.abs())
}

/// Hourly marks from `prices`, the last at time zero.
fn hourly(prices: &[f64]) -> Vec<(Millis, f64)> {
    let n = Millis::try_from(prices.len()).unwrap();
    prices
        .iter()
        .enumerate()
        .map(|(i, &p)| ((Millis::try_from(i).unwrap() - n + 1) * HOUR, p))
        .collect()
}

#[test]
fn a_spread_book_has_the_open_interest_and_the_accounts_on_each_side() {
    let book = synthetic_book(
        &spec(Entries::Spread(0.01), &[(5.0, 1.0)], &[(5.0, 1.0)]),
        MMR,
    )
    .unwrap();
    assert_eq!(side(&book, true).count(), 50);
    assert_eq!(side(&book, false).count(), 20);
    assert!(close_to(open_interest(&book, true, 100.0), 1e6));
    assert!(close_to(open_interest(&book, false, 100.0), 1e6));
}

#[test]
fn each_side_gets_its_own_leverage() {
    let book = synthetic_book(
        &spec(Entries::Spread(0.01), &[(10.0, 1.0)], &[(2.0, 1.0)]),
        MMR,
    )
    .unwrap();
    for p in &book {
        let leverage = p.size.abs() * p.entry / p.collateral;
        let want = if p.size > 0.0 { 10.0 } else { 2.0 };
        assert!(close_to(leverage, want), "{p:?}");
    }
}

#[test]
fn history_entries_are_prices_from_the_lookback() {
    // Rising from 50 to 149 over 100 hours; a 24-hour lookback sees only 126 to 149.
    let prices: Vec<f64> = (0..100).map(|i| 50.0 + f64::from(i)).collect();
    let history = hourly(&prices);
    let mut s = spec(
        Entries::History {
            history,
            start: 0,
            lookback: DAY,
        },
        &[(2.0, 1.0)],
        &[(2.0, 1.0)],
    );
    s.mark = 149.0;
    let book = synthetic_book(&s, MMR).unwrap();
    assert!(
        book.iter().all(|p| (125.0..=149.0).contains(&p.entry)),
        "every entry comes from the last day"
    );
}

#[test]
fn a_position_the_price_has_liquidated_since_is_gone() {
    // 100 for two days, one hour at 80, then 101 until the start. A 10x long entered at 100 was
    // liquidated in the dip; one entered at 80 or 101 is still open. Shorts at 2x survive all of it.
    let mut prices = vec![100.0; 48];
    prices.push(80.0);
    prices.extend([101.0; 24]);
    let mut s = spec(
        Entries::History {
            history: hourly(&prices),
            start: 0,
            lookback: 3 * DAY,
        },
        &[(10.0, 1.0)],
        &[(2.0, 1.0)],
    );
    s.mark = 101.0;
    let book = synthetic_book(&s, MMR).unwrap();
    let longs: Vec<_> = side(&book, true).collect();
    assert!(!longs.is_empty() && longs.len() < 50);
    assert!(longs.iter().all(|p| p.entry == 80.0 || p.entry == 101.0));
    assert_eq!(side(&book, false).count(), 20, "no short was liquidated");
    assert!(
        side(&book, false).any(|p| p.entry == 100.0),
        "shorts from before the dip are still there"
    );
    // The survivors carry the whole open interest.
    assert!(close_to(open_interest(&book, true, 101.0), 1e6));
}

#[test]
fn a_history_book_is_refused_when_it_cannot_be_built() {
    let flat = hourly(&[100.0; 24]);
    let short_history = spec(
        Entries::History {
            history: flat.clone(),
            start: 0,
            lookback: 2 * DAY,
        },
        &[(2.0, 1.0)],
        &[(2.0, 1.0)],
    );
    assert!(
        synthetic_book(&short_history, MMR).is_err(),
        "the history does not reach back over the lookback"
    );
    // Every 10x long was opened near 100, and the mark at the start is 80.
    let mut crash = spec(
        Entries::History {
            history: flat,
            start: 0,
            lookback: 20 * HOUR,
        },
        &[(10.0, 1.0)],
        &[(2.0, 1.0)],
    );
    crash.mark = 80.0;
    let err = synthetic_book(&crash, MMR).unwrap_err().to_string();
    assert!(err.contains("every long"), "{err}");
}

prop_compose! {
    fn walk()(steps in prop::collection::vec(-0.03f64..0.03, 48..200)) -> Vec<f64> {
        let mut p = 100.0;
        steps.iter().map(|s| { p *= 1.0 + s; p }).collect()
    }
}

fn mix() -> impl Strategy<Value = Vec<(f64, f64)>> {
    prop::collection::vec((1.0f64..10.0, 0.01f64..1.0), 1..4)
}

proptest! {
    /// Every position in a history book starts at or above maintenance, and each side holds exactly the
    /// open interest asked for.
    #[test]
    fn a_history_book_starts_solvent_and_full(
        prices in walk(),
        long in mix(),
        short in mix(),
        lookback_hours in 1i64..48,
    ) {
        let mark = *prices.last().unwrap();
        let mut s = spec(
            Entries::History { history: hourly(&prices), start: 0, lookback: lookback_hours * HOUR },
            &long,
            &short,
        );
        s.mark = mark;
        if let Ok(book) = synthetic_book(&s, MMR) {
            for p in &book {
                let equity = p.collateral + p.size * (mark - p.entry);
                prop_assert!(equity >= MMR * p.size.abs() * mark * (1.0 - 1e-12), "{p:?}");
            }
            prop_assert!(close_to(open_interest(&book, true, mark), 1e6));
            prop_assert!(close_to(open_interest(&book, false, mark), 1e6));
        }
    }
}
