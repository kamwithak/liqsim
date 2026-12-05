//! `liqsim`: replay recorded perp liquidations under closed-market rules and print what each rule would
//! have spared, and at what cost to the venue. See the repository README for the input formats.

mod calibrate;
mod fetch;
mod report;
mod venue;

use std::collections::HashMap;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use liqsim_cli::input;
use liqsim_core::replay::{Liquidation, Rule, Scored, replay, score, summarize};

#[derive(Parser)]
#[command(version, about, long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Replay liquidations under one or more rules and summarise each.
    Replay(ReplayArgs),
    /// Run a venue's liquidation waterfall (book, backstop, ADL) through one shock.
    Venue(venue::VenueArgs),
    /// Run several shocks and find, for each, the backstop that keeps it from reaching ADL.
    Stress(venue::StressArgs),
    /// Fit a book's leverage and entry history to liquidations that happened.
    Calibrate(calibrate::CalibrateArgs),
    /// Pull a Hyperliquid market's candles, mark path, leverage or a ready-to-run scenario from its public API.
    Fetch(fetch::FetchArgs),
}

#[derive(Parser)]
struct ReplayArgs {
    /// Liquidations CSV: `market,time,side,size,notional,trigger,fill,shut,resume,end,verdict`
    #[arg(long)]
    events: PathBuf,
    /// Candles CSV: `market,interval,open_time,close`
    #[arg(long)]
    candles: PathBuf,
    /// Markets CSV: `market,max_leverage`. Maintenance margin is taken as half the initial margin at max leverage.
    #[arg(long)]
    markets: Option<PathBuf>,
    /// Candle interval to replay on, as named in the candles file: 1m, 5m, 15m, 1h ...
    #[arg(long, default_value = "15m")]
    interval: String,
    /// Only closures that began at or after this time (RFC 3339, or a date).
    #[arg(long)]
    since: Option<String>,
    /// Max leverage assumed for a market missing from --markets.
    #[arg(long, default_value_t = 10.0)]
    default_leverage: f64,
    /// A rule: `baseline`, `guard:<minutes>`, `band:<fraction>`, `guard:<minutes>+band:<fraction>`. Repeatable.
    /// Without any, a standard set for the interval.
    #[arg(long = "rule")]
    rules: Vec<Rule>,
    /// Write every liquidation's outcome under every rule to this CSV.
    #[arg(long)]
    out: Option<PathBuf>,
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Replay(args) => run(&args),
        Command::Venue(args) => venue::venue(&args),
        Command::Stress(args) => venue::stress(&args),
        Command::Calibrate(args) => calibrate::calibrate(&args),
        Command::Fetch(args) => fetch::fetch(&args),
    }
}

fn run(args: &ReplayArgs) -> Result<()> {
    let step = input::interval_millis(&args.interval)?;
    let since = args
        .since
        .as_deref()
        .map(input::parse_time)
        .transpose()
        .context("--since")?;
    let events: Vec<Liquidation> = input::events(&args.events)?
        .into_iter()
        .filter(|l| since.is_none_or(|s| l.window.shut >= s))
        .collect();
    if events.is_empty() {
        bail!("no liquidations to replay in {}", args.events.display());
    }
    let series = input::candles(&args.candles, &args.interval, step)?;
    let leverage = match &args.markets {
        Some(p) => input::markets(p)?,
        None => HashMap::new(),
    };
    let rules = if args.rules.is_empty() {
        default_rules(step)
    } else {
        args.rules.clone()
    };

    // Each liquidation's path and reference; those with no price at the close are reported, not replayed.
    let mut ready = Vec::new();
    for liq in &events {
        let Some(s) = series.get(&liq.market) else {
            continue;
        };
        let Some(reference) = s.at(liq.window.shut) else {
            continue;
        };
        let path = s.grid_after(liq.time, liq.window.end);
        if let Some(&(_, end_price)) = path.last() {
            let maintenance = 1.0
                / (2.0
                    * leverage
                        .get(&liq.market)
                        .copied()
                        .unwrap_or(args.default_leverage));
            ready.push((liq, s, path, reference, end_price, maintenance));
        }
    }
    let gaps: Vec<f64> = ready
        .iter()
        .filter_map(|(l, s, ..)| s.at(l.time).map(|p| (l.trigger / p - 1.0).abs()))
        .collect();

    let mut rows = Vec::new();
    let mut outcomes = Vec::new();
    for &rule in &rules {
        let mut scored = Vec::with_capacity(ready.len());
        for (liq, s, path, reference, end_price, maintenance) in &ready {
            let exec = replay(liq, path, *reference, rule, s.step())
                .with_context(|| format!("rule {rule}"))?;
            let outcome = score(liq, exec, *end_price, *maintenance);
            scored.push(Scored { liq, outcome });
            if args.out.is_some() {
                outcomes.push((rule, *liq, outcome));
            }
        }
        rows.push((rule, summarize(scored)));
    }

    let total: f64 = events.iter().map(|l| l.notional).sum();
    print!("{}", report::table(&args.interval, &rows, total, &gaps));
    if let Some(p) = &args.out {
        report::write_outcomes(p, &outcomes)?;
    }
    Ok(())
}

/// Guards of one, two and four candles, bands of 3–10%, and the pairing of a two-candle guard with a 10% band.
fn default_rules(step: i64) -> Vec<Rule> {
    let m = (step / 60_000) as u32;
    let mut rules: Vec<Rule> = [1, 2, 4]
        .iter()
        .map(|k| Rule::Guard { minutes: k * m })
        .collect();
    rules.extend([0.03, 0.05, 0.08, 0.10].map(|width| Rule::Band { width }));
    rules.push(Rule::GuardAndBand {
        minutes: 2 * m,
        width: 0.10,
    });
    rules
}
