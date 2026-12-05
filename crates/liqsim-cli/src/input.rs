//! Reading the CSV inputs: liquidations, candles, markets, and any CSV with a header.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime};
use liqsim_core::Millis;
use liqsim_core::replay::{Liquidation, PriceSeries, Side, Verdict, Window};
use serde::Deserialize;
use serde::de::DeserializeOwned;

/// "15m" → 900 000.
///
/// # Errors
/// If it is not a positive whole number followed by m, h or d.
pub fn interval_millis(s: &str) -> Result<Millis> {
    let (n, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    let n: i64 = n
        .parse()
        .map_err(|_| anyhow!("interval {s:?} must look like 15m, 1h or 1d"))?;
    let unit = match unit {
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => bail!("interval {s:?} must end in m, h or d"),
    };
    if n <= 0 {
        bail!("interval {s:?} must be positive");
    }
    Ok(n * unit)
}

/// RFC 3339 (`2026-11-14T22:12:21Z`), the same with a space, or a bare date taken as midnight UTC.
///
/// # Errors
/// If it is none of those.
pub fn parse_time(s: &str) -> Result<Millis> {
    let s = s.trim();
    if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        return Ok(t.timestamp_millis());
    }
    if let Ok(t) = DateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f%:z") {
        return Ok(t.timestamp_millis());
    }
    if let Ok(t) = NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S") {
        return Ok(t.and_utc().timestamp_millis());
    }
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return Ok(d.and_time(NaiveTime::MIN).and_utc().timestamp_millis());
    }
    bail!("unreadable time {s:?}: use RFC 3339, e.g. 2026-11-14T22:12:21Z")
}

#[derive(Deserialize)]
struct EventRow {
    market: String,
    time: String,
    side: String,
    size: f64,
    notional: f64,
    trigger: f64,
    fill: f64,
    shut: String,
    resume: String,
    end: String,
    #[serde(default)]
    verdict: Option<String>,
}

/// The liquidations in an events CSV.
///
/// # Errors
/// If the file cannot be read, or a row does not parse, naming the row.
pub fn events(path: &Path) -> Result<Vec<Liquidation>> {
    let mut out = Vec::new();
    for (i, r) in read_csv::<EventRow>(path)?.into_iter().enumerate() {
        let line = i + 2;
        let side = match r.side.trim().to_ascii_lowercase().as_str() {
            "long" | "1" => Side::Long,
            "short" | "-1" => Side::Short,
            other => bail!(
                "{}:{line}: side {other:?} must be long or short",
                path.display()
            ),
        };
        let verdict = match r.verdict.as_deref().map_or("", str::trim) {
            "" => None,
            "reached" => Some(Verdict::Reached),
            "unreached" => Some(Verdict::Unreached),
            other => bail!(
                "{}:{line}: verdict {other:?} must be reached, unreached or empty",
                path.display()
            ),
        };
        let t = |s: &str, what: &str| {
            parse_time(s).with_context(|| format!("{}:{line}: {what}", path.display()))
        };
        let window = Window {
            shut: t(&r.shut, "shut")?,
            resume: t(&r.resume, "resume")?,
            end: t(&r.end, "end")?,
        };
        let time = t(&r.time, "time")?;
        if !(window.shut <= time && time <= window.end && window.resume <= window.end) {
            bail!(
                "{}:{line}: needs shut <= time <= end and resume <= end",
                path.display()
            );
        }
        if [r.size, r.notional, r.trigger, r.fill]
            .iter()
            .any(|v| !v.is_finite() || *v <= 0.0)
        {
            bail!(
                "{}:{line}: size, notional, trigger and fill must be positive numbers",
                path.display()
            );
        }
        out.push(Liquidation {
            market: r.market,
            time,
            side,
            size: r.size,
            notional: r.notional,
            trigger: r.trigger,
            fill: r.fill,
            window,
            verdict,
        });
    }
    Ok(out)
}

#[derive(Deserialize)]
struct CandleRow {
    market: String,
    interval: String,
    open_time: String,
    close: f64,
}

/// Each market's closes at `interval` from a candles CSV, on a grid of `step`.
///
/// # Errors
/// If the file cannot be read, a row does not parse, or it has no candles at `interval`.
pub fn candles(path: &Path, interval: &str, step: Millis) -> Result<HashMap<String, PriceSeries>> {
    let mut by_market: HashMap<String, Vec<(Millis, f64)>> = HashMap::new();
    for (i, r) in read_csv::<CandleRow>(path)?.into_iter().enumerate() {
        if r.interval == interval {
            let t = parse_time(&r.open_time)
                .with_context(|| format!("{}:{}", path.display(), i + 2))?;
            by_market.entry(r.market).or_default().push((t, r.close));
        }
    }
    if by_market.is_empty() {
        bail!("no {interval} candles in {}", path.display());
    }
    Ok(by_market
        .into_iter()
        .map(|(m, c)| (m, PriceSeries::new(step, c)))
        .collect())
}

#[derive(Deserialize)]
struct MarketRow {
    market: String,
    max_leverage: f64,
}

/// Each market's maximum leverage from a markets CSV.
///
/// # Errors
/// If the file cannot be read, a row does not parse, or a leverage is below 1.
pub fn markets(path: &Path) -> Result<HashMap<String, f64>> {
    let mut out = HashMap::new();
    for (i, r) in read_csv::<MarketRow>(path)?.into_iter().enumerate() {
        if r.max_leverage.is_nan() || r.max_leverage < 1.0 {
            bail!(
                "{}:{}: max_leverage must be at least 1",
                path.display(),
                i + 2
            );
        }
        out.insert(r.market, r.max_leverage);
    }
    Ok(out)
}

/// Every row of a CSV with a header, trimmed. A row that does not parse names its file and line.
///
/// # Errors
/// If the file cannot be opened or a row does not parse.
pub fn read_csv<T: DeserializeOwned>(path: &Path) -> Result<Vec<T>> {
    let mut reader = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .from_path(path)
        .with_context(|| format!("opening {}", path.display()))?;
    reader
        .deserialize()
        .enumerate()
        .map(|(i, row)| row.with_context(|| format!("{}:{}", path.display(), i + 2)))
        .collect()
}
