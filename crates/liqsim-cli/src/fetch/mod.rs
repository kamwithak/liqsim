//! `liqsim fetch`: one Hyperliquid market's candles, mark path, maximum leverage or a whole scenario, from
//! Hyperliquid's public info API into liqsim's input files.

mod candles;
mod depth;
mod market;
mod scenario;
mod session;

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use chrono::DateTime;
use clap::{Parser, Subcommand};
use liqsim_core::Millis;
use serde_json::Value;

use liqsim_cli::input::parse_time;
use session::Session;

/// Hyperliquid's public info endpoint. It needs no key.
const ENDPOINT: &str = "https://api.hyperliquid.xyz/info";

#[derive(Parser)]
pub struct FetchArgs {
    #[command(subcommand)]
    what: What,
}

#[derive(Subcommand)]
enum What {
    /// Candles for one or more markets, as `market,interval,open_time,close` for `liqsim replay`.
    Candles(CandlesArgs),
    /// One market's mark path, as `time,mark,closed` for a scenario's `path`.
    Path(PathArgs),
    /// The maximum leverage of every listed market, as `market,max_leverage` for `liqsim replay`.
    Markets(MarketsArgs),
    /// A scenario for `liqsim venue` and `liqsim stress`, with the market's mark, leverage, open interest and
    /// measured depth.
    Scenario(ScenarioArgs),
}

/// A time range of candles, and their interval.
#[derive(Parser)]
struct Range {
    /// Candle interval: 1m, 3m, 5m, 15m, 30m, 1h, 2h, 4h, 8h, 12h, 1d or 3d. Hyperliquid keeps about the
    /// latest 5000 candles of each interval.
    #[arg(long)]
    interval: String,
    /// The first candle's open time (RFC 3339, or a date taken as midnight UTC).
    #[arg(long)]
    start: String,
    /// Only candles that open before this. Default: now. Candles that have not closed yet are left out.
    #[arg(long)]
    end: Option<String>,
}

#[derive(Parser)]
struct CandlesArgs {
    /// Market as Hyperliquid names it: BTC, or xyz:NVDA for a HIP-3 market. Repeatable.
    #[arg(long = "coin", required = true)]
    coins: Vec<String>,
    #[command(flatten)]
    range: Range,
    /// The CSV to write.
    #[arg(long)]
    out: PathBuf,
}

#[derive(Parser)]
struct PathArgs {
    /// Market as Hyperliquid names it: BTC, or xyz:NVDA for a HIP-3 market.
    #[arg(long)]
    coin: String,
    #[command(flatten)]
    range: Range,
    /// When the underlying is shut, which sets each row's `closed`. Exchange holidays are not modelled, so
    /// a holiday counts as open.
    #[arg(long, value_enum)]
    session: Session,
    /// The CSV to write. Each row is a candle's close, at its close time.
    #[arg(long)]
    out: PathBuf,
}

#[derive(Parser)]
struct MarketsArgs {
    /// A HIP-3 dex, such as xyz. Without it, Hyperliquid's main dex.
    #[arg(long)]
    dex: Option<String>,
    /// The CSV to write.
    #[arg(long)]
    out: PathBuf,
}

#[derive(Parser)]
struct ScenarioArgs {
    /// Market as Hyperliquid names it: BTC, or xyz:NVDA for a HIP-3 market.
    #[arg(long)]
    coin: String,
    /// Order-book snapshots to take the depth's median over.
    #[arg(long, default_value_t = 5)]
    samples: usize,
    /// Seconds between snapshots.
    #[arg(long, default_value_t = 2)]
    every_secs: u64,
    /// The TOML to write.
    #[arg(long)]
    out: PathBuf,
}

/// Hyperliquid's info endpoint: one JSON request, one JSON response. A trait so that everything built on
/// it can be tested on fixed responses.
pub trait Info {
    /// The response to `body`.
    ///
    /// # Errors
    /// If the request fails, the endpoint refuses it, or the response is not JSON.
    fn post(&self, body: &Value) -> Result<Value>;
}

/// The real endpoint, over HTTPS.
struct Http {
    agent: ureq::Agent,
    url: String,
}

impl Http {
    fn new(url: &str) -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .http_status_as_error(false)
            .build()
            .into();
        Self {
            agent,
            url: url.to_string(),
        }
    }
}

impl Info for Http {
    fn post(&self, body: &Value) -> Result<Value> {
        let request = || format!("POST {} {body}", self.url);
        // A rate-limited request is retried after 2, 4 and 8 seconds.
        let mut retries = 0;
        loop {
            let mut response = self
                .agent
                .post(&self.url)
                .header("Content-Type", "application/json")
                .send(body.to_string())
                .with_context(request)?;
            let status = response.status().as_u16();
            let text = response.body_mut().read_to_string().with_context(request)?;
            match status {
                200 => return serde_json::from_str(&text).with_context(request),
                429 if retries < 3 => {
                    retries += 1;
                    std::thread::sleep(Duration::from_secs(1 << retries));
                }
                500 if text.trim() == "null" => bail!(
                    "{}: Hyperliquid answered HTTP 500 with null, which it does for a coin, dex or setting \
                     it does not know (a HIP-3 market is named with its dex, e.g. xyz:NVDA)",
                    request()
                ),
                _ => bail!("{}: HTTP {status}: {}", request(), text.trim()),
            }
        }
    }
}

pub fn fetch(args: &FetchArgs) -> Result<()> {
    let info = Http::new(ENDPOINT);
    let now = now();
    match &args.what {
        What::Candles(a) => write_candles(&info, a, now),
        What::Path(a) => write_path(&info, a, now),
        What::Markets(a) => write_markets(&info, a),
        What::Scenario(a) => write_scenario(&info, a),
    }
}

fn now() -> Millis {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
}

/// `t` as `2026-11-14T22:00:00Z`, the form the CSV inputs take.
pub fn utc(t: Millis) -> String {
    DateTime::from_timestamp_millis(t).map_or_else(
        || t.to_string(),
        |d| d.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
    )
}

/// A number Hyperliquid sends as a string (`"149.97"`) or a JSON number.
pub fn number(v: &Value) -> Option<f64> {
    match v {
        Value::String(s) => s.parse().ok(),
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
    .filter(|x: &f64| x.is_finite())
}

impl Range {
    /// `[start, end)` and the interval, in milliseconds.
    fn millis(&self, now: Millis) -> Result<(Millis, Millis, Millis)> {
        let step = candles::step(&self.interval)?;
        let start = parse_time(&self.start).context("--start")?;
        let end = self
            .end
            .as_deref()
            .map(parse_time)
            .transpose()
            .context("--end")?
            .unwrap_or(now);
        if start >= end {
            bail!("--start must be before --end");
        }
        Ok((start, end, step))
    }

    /// `coin`'s candles in the range, with a note on stderr when they begin well after `--start`.
    fn candles(&self, info: &dyn Info, coin: &str, now: Millis) -> Result<Vec<candles::Candle>> {
        let (start, end, step) = self.millis(now)?;
        let series = candles::fetch(info, coin, &self.interval, start, end, now)?;
        let (Some(first), Some(last)) = (series.first(), series.last()) else {
            bail!(
                "Hyperliquid has no closed {} candles for {coin} from {} to {} (it keeps about the latest \
                 5000 of each interval)",
                self.interval,
                utc(start),
                utc(end)
            );
        };
        if first.open_time > start + step {
            eprintln!(
                "note: {coin}'s first {} candle opens at {}, after --start; Hyperliquid keeps about the latest \
                 5000 of each interval",
                self.interval,
                utc(first.open_time)
            );
        }
        println!(
            "{coin}: {} {} candles, opening {} to {}",
            series.len(),
            self.interval,
            utc(first.open_time),
            utc(last.open_time)
        );
        Ok(series)
    }
}

fn csv_writer(path: &Path) -> Result<csv::Writer<std::fs::File>> {
    csv::Writer::from_path(path).with_context(|| format!("creating {}", path.display()))
}

fn write_candles(info: &dyn Info, a: &CandlesArgs, now: Millis) -> Result<()> {
    let mut all = Vec::new();
    for coin in &a.coins {
        all.push((coin, a.range.candles(info, coin, now)?));
    }
    let write = || -> Result<()> {
        let mut w = csv_writer(&a.out)?;
        w.write_record(["market", "interval", "open_time", "close"])?;
        for (coin, series) in &all {
            for c in series {
                w.write_record([
                    coin.as_str(),
                    &a.range.interval,
                    &utc(c.open_time),
                    &c.close.to_string(),
                ])?;
            }
        }
        w.flush()?;
        Ok(())
    };
    write().with_context(|| format!("writing {}", a.out.display()))?;
    println!("wrote {}", a.out.display());
    Ok(())
}

fn write_path(info: &dyn Info, a: &PathArgs, now: Millis) -> Result<()> {
    let series = a.range.candles(info, &a.coin, now)?;
    let ticks = candles::path(&series, candles::step(&a.range.interval)?, a.session);
    let write = || -> Result<()> {
        let mut w = csv_writer(&a.out)?;
        w.write_record(["time", "mark", "closed"])?;
        for t in &ticks {
            w.write_record([utc(t.time), t.mark.to_string(), t.closed.to_string()])?;
        }
        w.flush()?;
        Ok(())
    };
    write().with_context(|| format!("writing {}", a.out.display()))?;
    let shut = ticks.iter().filter(|t| t.closed).count();
    println!(
        "wrote {}: {} marks, {shut} of them while the underlying is shut",
        a.out.display(),
        ticks.len()
    );
    Ok(())
}

fn write_markets(info: &dyn Info, a: &MarketsArgs) -> Result<()> {
    let markets = market::listed(info, a.dex.as_deref())?;
    if markets.is_empty() {
        bail!("Hyperliquid lists no markets on this dex");
    }
    let write = || -> Result<()> {
        let mut w = csv_writer(&a.out)?;
        w.write_record(["market", "max_leverage"])?;
        for (name, leverage) in &markets {
            w.write_record([name.clone(), leverage.to_string()])?;
        }
        w.flush()?;
        Ok(())
    };
    write().with_context(|| format!("writing {}", a.out.display()))?;
    println!("wrote {}: {} markets", a.out.display(), markets.len());
    Ok(())
}

fn write_scenario(info: &dyn Info, a: &ScenarioArgs) -> Result<()> {
    if a.samples == 0 {
        bail!("--samples must be at least 1");
    }
    let m = market::market(info, &a.coin)?;
    let every = Duration::from_secs(a.every_secs);
    let depth = depth::measure(info, &a.coin, a.samples, every)?;
    let text = scenario::render(&a.coin, &m, &depth, every, &a.out)?;
    std::fs::write(&a.out, &text).with_context(|| format!("writing {}", a.out.display()))?;
    let points: Vec<String> = depth
        .points
        .iter()
        .map(|(bps, usd)| format!("{bps:.0} bps {}", crate::report::usd(*usd)))
        .collect();
    println!(
        "wrote {}: {} at {}, {:.0}x, {} open interest a side; depth {}",
        a.out.display(),
        a.coin,
        m.mark,
        m.max_leverage,
        crate::report::usd(m.open_interest_usd_each_side()),
        points.join(", ")
    );
    Ok(())
}

/// The error for a response that is not the shape Hyperliquid documents.
pub fn unexpected(what: &str, v: &Value) -> anyhow::Error {
    let text = v.to_string();
    let mut short: String = text.chars().take(200).collect();
    if short.len() < text.len() {
        short.push_str("...");
    }
    anyhow!("expected {what}, got {short}")
}

#[cfg(test)]
pub mod fake {
    //! A stand-in for the endpoint that answers from a function and records every request.

    use std::cell::RefCell;

    use anyhow::Result;
    use serde_json::Value;

    use super::Info;

    pub struct Fake<F> {
        answer: F,
        pub seen: RefCell<Vec<Value>>,
    }

    impl<F: Fn(&Value) -> Value> Fake<F> {
        pub fn new(answer: F) -> Self {
            Self {
                answer,
                seen: RefCell::new(Vec::new()),
            }
        }
    }

    impl<F: Fn(&Value) -> Value> Info for Fake<F> {
        fn post(&self, body: &Value) -> Result<Value> {
            self.seen.borrow_mut().push(body.clone());
            Ok((self.answer)(body))
        }
    }
}
