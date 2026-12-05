//! Candles from `candleSnapshot`, and the mark path built from them.

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};
use liqsim_core::Millis;
use liqsim_core::venue::Tick;
use serde_json::{Value, json};

use super::session::Session;
use super::{Info, number, unexpected};
use liqsim_cli::input::interval_millis;

/// Hyperliquid's intervals that liqsim can read back, since it names intervals in minutes, hours or days.
const INTERVALS: [&str; 12] = [
    "1m", "3m", "5m", "15m", "30m", "1h", "2h", "4h", "8h", "12h", "1d", "3d",
];

/// The most candles one response holds.
const PAGE: usize = 5000;

/// The most requests one fetch makes. Hyperliquid keeps about one page of each interval, so a fetch that
/// needs more is not getting what it asks for.
const MAX_REQUESTS: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Candle {
    pub open_time: Millis,
    pub close: f64,
}

/// The length of `interval`, if Hyperliquid serves it.
pub fn step(interval: &str) -> Result<Millis> {
    if !INTERVALS.contains(&interval) {
        bail!(
            "interval {interval:?} must be one of {}",
            INTERVALS.join(", ")
        );
    }
    interval_millis(interval)
}

/// `coin`'s candles that open in `[start, end)` and closed by `now`, oldest first.
pub fn fetch(
    info: &dyn Info,
    coin: &str,
    interval: &str,
    start: Millis,
    end: Millis,
    now: Millis,
) -> Result<Vec<Candle>> {
    paged(info, coin, interval, (start, end), now, PAGE)
}

/// [`fetch`] with the page size as a parameter. A full page is followed by requests for the parts of its
/// range it left out, before and after: Hyperliquid answers an over-long range with its latest candles.
fn paged(
    info: &dyn Info,
    coin: &str,
    interval: &str,
    (start, end): (Millis, Millis),
    now: Millis,
    page: usize,
) -> Result<Vec<Candle>> {
    let step = step(interval)?;
    // Open times wanted are below this: before `end`, and early enough to have closed by `now`.
    let limit = end.min(now - step + 1);
    let mut closes = BTreeMap::new();
    let mut ranges = vec![(start, end)];
    let mut requests = 0;
    while let Some((from, to)) = ranges.pop() {
        requests += 1;
        if requests > MAX_REQUESTS {
            bail!(
                "{coin}: more than {MAX_REQUESTS} requests for {interval} candles; try a shorter range"
            );
        }
        let body = json!({
            "type": "candleSnapshot",
            "req": {"coin": coin, "interval": interval, "startTime": from, "endTime": to},
        });
        let candles = parse(&info.post(&body)?).with_context(|| format!("candles in {body}"))?;
        let first = candles.iter().map(|c| c.open_time).min();
        let last = candles.iter().map(|c| c.open_time).max();
        if let (Some(first), Some(last)) = (first, last)
            && candles.len() >= page
        {
            // Each new range lies strictly inside this one, so the paging ends.
            if from < first && first <= to {
                ranges.push((from, first - 1));
            }
            if from <= last && last + step <= to && last + step < limit {
                ranges.push((last + step, to));
            }
        }
        closes.extend(candles.into_iter().map(|c| (c.open_time, c.close)));
    }
    Ok(closes
        .into_iter()
        .filter(|&(t, _)| start <= t && t < limit)
        .map(|(open_time, close)| Candle { open_time, close })
        .collect())
}

/// A `candleSnapshot` response: `[{"t": open ms, "c": "close", ...}, ...]`.
fn parse(v: &Value) -> Result<Vec<Candle>> {
    let rows = v
        .as_array()
        .ok_or_else(|| unexpected("a list of candles", v))?;
    rows.iter()
        .map(|r| {
            let open_time = r["t"]
                .as_i64()
                .ok_or_else(|| unexpected("a candle with an open time t", r))?;
            let close = number(&r["c"])
                .filter(|c| *c > 0.0)
                .ok_or_else(|| unexpected("a candle with a positive close c", r))?;
            Ok(Candle { open_time, close })
        })
        .collect()
}

/// The mark path: each candle's close at its close time, shut or not as `session` says.
pub fn path(candles: &[Candle], step: Millis, session: Session) -> Vec<Tick> {
    candles
        .iter()
        .map(|c| {
            let time = c.open_time + step;
            Tick {
                time,
                mark: c.close,
                closed: !session.is_open(time),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::fake::Fake;
    use super::*;
    use liqsim_cli::input::parse_time;

    const HOUR: Millis = 3_600_000;

    fn candle(t: Millis, close: f64) -> Value {
        // The shape Hyperliquid sends: prices as strings, T the last millisecond of the candle.
        json!({
            "t": t, "T": t + HOUR - 1, "s": "BTC", "i": "1h",
            "o": "100.0", "c": close.to_string(), "h": "101.0", "l": "99.0", "v": "12.5", "n": 40
        })
    }

    /// Answers like Hyperliquid: the latest `page` candles of `held` that open within the request's range.
    fn server(held: Vec<Millis>, page: usize) -> impl Fn(&Value) -> Value {
        move |body| {
            assert_eq!(body["type"], "candleSnapshot");
            let from = body["req"]["startTime"].as_i64().unwrap();
            let to = body["req"]["endTime"].as_i64().unwrap();
            let inside: Vec<Millis> = held
                .iter()
                .copied()
                .filter(|t| from <= *t && *t <= to)
                .collect();
            let latest = &inside[inside.len().saturating_sub(page)..];
            Value::Array(
                latest
                    .iter()
                    .map(|&t| candle(t, t as f64 / HOUR as f64))
                    .collect(),
            )
        }
    }

    #[test]
    fn a_full_page_is_followed_by_the_range_it_left_out() {
        let t0 = parse_time("2026-11-14T00:00:00Z").unwrap();
        let held: Vec<Millis> = (0..10).map(|k| t0 + k * HOUR).collect();
        let info = Fake::new(server(held.clone(), 4));
        let now = t0 + 10 * HOUR;
        let got = paged(&info, "BTC", "1h", (t0, now), now, 4).unwrap();
        assert_eq!(
            got.iter().map(|c| c.open_time).collect::<Vec<_>>(),
            held,
            "every candle, once, oldest first"
        );
        assert!((got[3].close - got[3].open_time as f64 / HOUR as f64).abs() < 1e-9);
        // Pages of 4, 4 and 2, and nothing more once a page comes back short.
        assert_eq!(info.seen.borrow().len(), 3);
    }

    #[test]
    fn a_server_that_answers_with_the_earliest_candles_is_paged_forwards() {
        let t0 = parse_time("2026-11-14T00:00:00Z").unwrap();
        let held: Vec<Millis> = (0..7).map(|k| t0 + k * HOUR).collect();
        let earliest = move |body: &Value| {
            let from = body["req"]["startTime"].as_i64().unwrap();
            let to = body["req"]["endTime"].as_i64().unwrap();
            Value::Array(
                held.iter()
                    .filter(|t| from <= **t && **t <= to)
                    .take(3)
                    .map(|&t| candle(t, 50.0))
                    .collect(),
            )
        };
        let info = Fake::new(earliest);
        let now = t0 + 7 * HOUR;
        let got = paged(&info, "BTC", "1h", (t0, now), now, 3).unwrap();
        assert_eq!(got.len(), 7);
    }

    #[test]
    fn candles_outside_the_range_or_still_open_are_left_out() {
        let t0 = parse_time("2026-11-14T00:00:00Z").unwrap();
        // Hyperliquid also returns the candle the start falls in, and the one still forming.
        let held: Vec<Millis> = (-1..6).map(|k| t0 + k * HOUR).collect();
        let info = Fake::new(server(held, 5000));
        let now = t0 + 5 * HOUR + 600_000;
        let got = fetch(&info, "BTC", "1h", t0, t0 + 10 * HOUR, now).unwrap();
        assert_eq!(got.first().unwrap().open_time, t0);
        assert_eq!(
            got.last().unwrap().open_time,
            t0 + 4 * HOUR,
            "the 05:00 candle has not closed"
        );
        let got = fetch(&info, "BTC", "1h", t0, t0 + 2 * HOUR, now).unwrap();
        assert_eq!(got.len(), 2, "end is exclusive");
    }

    #[test]
    fn intervals_liqsim_cannot_read_back_are_refused() {
        assert_eq!(step("15m").unwrap(), 900_000);
        assert_eq!(step("3d").unwrap(), 3 * 86_400_000);
        for bad in ["1w", "1M", "7m", "h"] {
            assert!(step(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_response_that_is_not_candles_names_the_request() {
        let info = Fake::new(|_: &Value| Value::Null);
        let err = fetch(&info, "BTC", "1h", 0, HOUR, HOUR).unwrap_err();
        let text = format!("{err:#}");
        assert!(
            text.contains("candleSnapshot") && text.contains("a list of candles"),
            "{text}"
        );
    }

    #[test]
    fn the_path_marks_each_close_at_its_close_time() {
        // Friday 2026-11-13: the 20:00 UTC candle closes at 21:00 UTC, 16:00 in New York.
        let t = parse_time("2026-11-13T19:00:00Z").unwrap();
        let candles = [
            Candle {
                open_time: t,
                close: 10.0,
            },
            Candle {
                open_time: t + HOUR,
                close: 11.0,
            },
        ];
        let ticks = path(&candles, HOUR, Session::UsEquity);
        assert_eq!(ticks[0].time, t + HOUR);
        assert!((ticks[0].mark - 10.0).abs() < 1e-12);
        assert!(!ticks[0].closed, "15:00 New York");
        assert!(ticks[1].closed, "16:00 New York");
        assert!(
            path(&candles, HOUR, Session::AlwaysOpen)
                .iter()
                .all(|t| !t.closed)
        );
    }
}
