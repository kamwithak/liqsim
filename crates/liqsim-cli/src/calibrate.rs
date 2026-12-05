//! `liqsim calibrate` fits a history book to liquidations that happened. It tries every lookback and every
//! pair of leverage mixes (one for the longs, one for the shorts) on each window's real mark path, and ranks
//! them by how close the liquidated notional comes to what was observed.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Parser;
use liqsim_core::Millis;
use liqsim_core::venue::{BookSpec, Entries, Tick, VenueParams, simulate, synthetic_book};
use serde::Deserialize;

use crate::report::usd;
use liqsim_cli::scenario::{Scenario, days, read_history, read_path};

#[derive(Parser)]
pub struct CalibrateArgs {
    /// The calibration file (see examples/calibrate/calibrate.toml).
    #[arg(long)]
    config: PathBuf,
    /// How many of the best fits to list.
    #[arg(long, default_value_t = 5)]
    top: usize,
    /// Write every candidate's result on every window to this CSV.
    #[arg(long)]
    out: Option<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    /// The market, liquidation engine, backstop and depth. Its `[book]` is not used.
    scenario: PathBuf,
    /// `time,mark`: the price before and through every window.
    history: PathBuf,
    lookback_days: Vec<f64>,
    long_accounts: Option<usize>,
    short_accounts: Option<usize>,
    mix: Vec<Mix>,
    window: Vec<WindowConfig>,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Mix {
    name: String,
    leverage: Vec<(f64, f64)>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WindowConfig {
    name: Option<String>,
    path: PathBuf,
    open_interest_usd: f64,
    observed_usd: f64,
    long_accounts: Option<usize>,
    short_accounts: Option<usize>,
}

/// One window: a real mark path and what was liquidated along it.
struct Window {
    name: String,
    ticks: Vec<Tick>,
    open_interest_usd: f64,
    observed_usd: f64,
    long_accounts: usize,
    short_accounts: usize,
}

/// A book to try: a lookback, and a mix for each side, as indices into the config's lists.
#[derive(Clone, Copy)]
struct Candidate {
    lookback: usize,
    long: usize,
    short: usize,
}

/// A candidate's simulated liquidated notional on each window; `None` where the book could not be built
/// (the price would have liquidated a whole side before the window).
struct Fit {
    candidate: Candidate,
    simulated: Vec<Option<f64>>,
}

/// How far apart two amounts are, as the absolute log of their ratio. A dollar is added to each so that
/// nothing against nothing is a perfect fit and not a division by zero.
fn log_error(simulated: f64, observed: f64) -> f64 {
    ((simulated + 1.0) / (observed + 1.0)).ln().abs()
}

/// The typical factor between simulated and observed over `windows`: the exponential of the mean log
/// error. `None` if any of them has no simulation.
fn factor(fit: &Fit, windows: &[Window], which: impl Iterator<Item = usize>) -> Option<f64> {
    let mut sum = 0.0;
    let mut n = 0;
    for w in which {
        sum += log_error(fit.simulated[w]?, windows[w].observed_usd);
        n += 1;
    }
    (n > 0).then(|| (sum / f64::from(n)).exp())
}

pub fn calibrate(args: &CalibrateArgs) -> Result<()> {
    let text = std::fs::read_to_string(&args.config)
        .with_context(|| format!("reading {}", args.config.display()))?;
    let config: Config =
        toml::from_str(&text).with_context(|| format!("parsing {}", args.config.display()))?;
    let dir = args.config.parent().unwrap_or(Path::new("."));
    let scenario = Scenario::load(&dir.join(&config.scenario))?;
    let params = scenario.params(None)?;
    let history = read_history(&dir.join(&config.history))?;
    let lookbacks: Vec<Millis> = config
        .lookback_days
        .iter()
        .map(|&d| days(d))
        .collect::<Result<_>>()?;
    if lookbacks.is_empty() || config.mix.is_empty() || config.window.is_empty() {
        bail!("the config needs lookback_days, at least one [[mix]] and at least one [[window]]");
    }
    let windows = config
        .window
        .iter()
        .map(|w| load_window(w, &config, dir))
        .collect::<Result<Vec<_>>>()?;

    let mut candidates = Vec::new();
    for lookback in 0..lookbacks.len() {
        for long in 0..config.mix.len() {
            for short in 0..config.mix.len() {
                candidates.push(Candidate {
                    lookback,
                    long,
                    short,
                });
            }
        }
    }
    let fits = run_all(
        &candidates,
        &windows,
        &params,
        &history,
        &lookbacks,
        &config.mix,
    )?;

    let all = || 0..windows.len();
    let mut ranked: Vec<(f64, &Fit)> = fits
        .iter()
        .filter_map(|f| factor(f, &windows, all()).map(|e| (e, f)))
        .collect();
    ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
    let Some(&(_, best)) = ranked.first() else {
        bail!(
            "no candidate book could be built on every window; try shorter lookbacks or lower leverage"
        );
    };

    let name = |c: Candidate| {
        (
            config.mix[c.long].name.as_str(),
            config.mix[c.short].name.as_str(),
            format!("{}d", config.lookback_days[c.lookback]),
        )
    };
    let mut out = format!(
        "A history book fitted to {} windows: {} lookbacks x {} mixes a side = {} candidates.\n\
         Error is the typical factor between simulated and observed liquidated notional; 1.00x is exact.\n\n",
        windows.len(),
        lookbacks.len(),
        config.mix.len(),
        candidates.len(),
    );
    out.push_str(&ranking(&ranked, &windows, args.top, &name));
    let ties = ranked
        .iter()
        .filter(|(e, f)| (e - ranked[0].0).abs() <= 1e-12 && f.simulated == best.simulated)
        .count();
    if ties > 1 {
        let _ = writeln!(
            out,
            "  {ties} candidates give exactly the best fit's numbers on every window: these windows cannot tell them apart."
        );
    }

    if windows.len() >= 3 {
        out.push_str(&leave_one_out(&fits, &windows, &name));
    }

    let (long, short) = (
        &config.mix[best.candidate.long],
        &config.mix[best.candidate.short],
    );
    let _ = write!(
        out,
        "\nThe best fit, as a scenario's [book]:\n\n  history = {:?}\n  lookback_days = {}\n  long_leverage = {}\n  short_leverage = {}\n",
        config.history.display().to_string(),
        config.lookback_days[best.candidate.lookback],
        toml_pairs(&long.leverage),
        toml_pairs(&short.leverage),
    );
    print!("{out}");

    if let Some(path) = &args.out {
        write_fits(path, &fits, &windows, &name)?;
    }
    Ok(())
}

/// The `top` best fits, with each window's simulated and observed notional.
fn ranking<'a>(
    ranked: &[(f64, &Fit)],
    windows: &[Window],
    top: usize,
    name: &impl Fn(Candidate) -> (&'a str, &'a str, String),
) -> String {
    let mut out = format!(
        "  {:<16} {:<16} {:>8} {:>7}",
        "longs", "shorts", "lookback", "error"
    );
    for w in windows {
        let _ = write!(out, " {:>20}", w.name);
    }
    out.push('\n');
    for &(error, fit) in ranked.iter().take(top) {
        let (long, short, lookback) = name(fit.candidate);
        let _ = write!(out, "  {long:<16} {short:<16} {lookback:>8} {error:>6.2}x");
        for (w, window) in windows.iter().enumerate() {
            let cell = format!(
                "{} / {}",
                usd(fit.simulated[w].unwrap_or(f64::NAN)),
                usd(window.observed_usd)
            );
            let _ = write!(out, " {cell:>20}");
        }
        out.push('\n');
    }
    out.push_str("  each window: simulated / observed\n");
    out
}

fn load_window(w: &WindowConfig, config: &Config, dir: &Path) -> Result<Window> {
    let ticks = read_path(&dir.join(&w.path))?;
    let name = w.name.clone().unwrap_or_else(|| {
        w.path
            .file_stem()
            .map_or_else(String::new, |s| s.to_string_lossy().into_owned())
    });
    let (Some(long_accounts), Some(short_accounts)) = (
        w.long_accounts.or(config.long_accounts),
        w.short_accounts.or(config.short_accounts),
    ) else {
        bail!("window {name:?} needs long_accounts and short_accounts, in it or at the top");
    };
    if !(w.open_interest_usd > 0.0 && w.observed_usd >= 0.0) {
        bail!("window {name:?} needs a positive open_interest_usd and observed_usd of at least 0");
    }
    Ok(Window {
        name,
        ticks,
        open_interest_usd: w.open_interest_usd,
        observed_usd: w.observed_usd,
        long_accounts,
        short_accounts,
    })
}

/// Every candidate on every window, spread over the machine's cores. Results come back in candidate
/// order, so the output does not depend on the number of threads.
fn run_all(
    candidates: &[Candidate],
    windows: &[Window],
    params: &VenueParams,
    history: &[(Millis, f64)],
    lookbacks: &[Millis],
    mixes: &[Mix],
) -> Result<Vec<Fit>> {
    let threads = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    let chunk = candidates.len().div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        let handles: Vec<_> = candidates
            .chunks(chunk)
            .map(|part| {
                scope.spawn(move || {
                    part.iter()
                        .map(|&c| run_one(c, windows, params, history, lookbacks, mixes))
                        .collect::<Result<Vec<Fit>>>()
                })
            })
            .collect();
        let mut fits = Vec::with_capacity(candidates.len());
        for h in handles {
            fits.extend(h.join().expect("a calibration thread panicked")?);
        }
        Ok(fits)
    })
}

fn run_one(
    candidate: Candidate,
    windows: &[Window],
    params: &VenueParams,
    history: &[(Millis, f64)],
    lookbacks: &[Millis],
    mixes: &[Mix],
) -> Result<Fit> {
    let mut simulated = Vec::with_capacity(windows.len());
    for w in windows {
        let first = w.ticks[0];
        let spec = BookSpec {
            open_interest_usd: w.open_interest_usd,
            long_accounts: w.long_accounts,
            short_accounts: w.short_accounts,
            long_leverage: mixes[candidate.long].leverage.clone(),
            short_leverage: mixes[candidate.short].leverage.clone(),
            entries: Entries::History {
                history: history.to_vec(),
                start: first.time,
                lookback: lookbacks[candidate.lookback],
            },
            mark: first.mark,
        };
        // A book the price would have emptied on one side is not a candidate for this window.
        let Ok(positions) = synthetic_book(&spec, params.maintenance_rate) else {
            simulated.push(None);
            continue;
        };
        let s = simulate(params, &positions, &w.ticks)
            .with_context(|| format!("window {:?}", w.name))?
            .summary();
        simulated.push(Some(
            s.book_notional + s.backstop_notional + s.adl_notional + s.forced_notional,
        ));
    }
    Ok(Fit {
        candidate,
        simulated,
    })
}

/// Each window predicted by the candidate that fits the other windows best: an honest error, since no
/// window helps choose the book it is scored on.
fn leave_one_out<'a>(
    fits: &[Fit],
    windows: &[Window],
    name: &impl Fn(Candidate) -> (&'a str, &'a str, String),
) -> String {
    let mut out =
        String::from("\nLeave one out: each window predicted by the best fit to the others.\n\n");
    let _ = writeln!(
        out,
        "  {:<20} {:<16} {:<16} {:>8} {:>10} {:>10} {:>7}",
        "window", "longs", "shorts", "lookback", "simulated", "observed", "error"
    );
    let mut sum = 0.0;
    let mut n = 0;
    for (held, window) in windows.iter().enumerate() {
        let others = || (0..windows.len()).filter(move |&w| w != held);
        let pick = fits
            .iter()
            .filter(|f| f.simulated[held].is_some())
            .filter_map(|f| factor(f, windows, others()).map(|e| (e, f)))
            .min_by(|a, b| a.0.total_cmp(&b.0));
        let Some((_, fit)) = pick else {
            let _ = writeln!(out, "  {:<20} no candidate fits the others", window.name);
            continue;
        };
        let simulated = fit.simulated[held].unwrap_or(f64::NAN);
        let error = log_error(simulated, window.observed_usd);
        sum += error;
        n += 1;
        let (long, short, lookback) = name(fit.candidate);
        let _ = writeln!(
            out,
            "  {:<20} {long:<16} {short:<16} {lookback:>8} {:>10} {:>10} {:>6.2}x",
            window.name,
            usd(simulated),
            usd(window.observed_usd),
            error.exp()
        );
    }
    if n > 0 {
        let _ = writeln!(
            out,
            "\n  out of sample: {:.2}x, against {:.2}x for the best fit to all of them",
            (sum / f64::from(n)).exp(),
            fits.iter()
                .filter_map(|f| factor(f, windows, 0..windows.len()))
                .fold(f64::INFINITY, f64::min)
        );
    }
    out
}

fn toml_pairs(pairs: &[(f64, f64)]) -> String {
    let inner: Vec<String> = pairs.iter().map(|(l, s)| format!("[{l}, {s}]")).collect();
    format!("[{}]", inner.join(", "))
}

fn write_fits<'a>(
    path: &Path,
    fits: &[Fit],
    windows: &[Window],
    name: &impl Fn(Candidate) -> (&'a str, &'a str, String),
) -> Result<()> {
    let mut w =
        csv::Writer::from_path(path).with_context(|| format!("creating {}", path.display()))?;
    w.write_record([
        "longs",
        "shorts",
        "lookback",
        "window",
        "simulated_usd",
        "observed_usd",
    ])?;
    for f in fits {
        let (long, short, lookback) = name(f.candidate);
        for (i, window) in windows.iter().enumerate() {
            w.write_record([
                long,
                short,
                &lookback,
                &window.name,
                &f.simulated[i].map_or_else(String::new, |s| format!("{s:.2}")),
                &format!("{:.2}", window.observed_usd),
            ])?;
        }
    }
    w.flush()?;
    Ok(())
}
