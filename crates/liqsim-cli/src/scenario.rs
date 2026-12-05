//! A venue scenario in TOML: the market, its liquidation engine and backstop, its book of positions, and
//! a shock. `examples/backstop/scenario.toml` explains every field.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use liqsim_core::Millis;
use liqsim_core::venue::{
    Backstop, BookSpec, DepthProfile, Entries, Impact, InsuranceFund, NoBackstop, Partial,
    PositionSpec, Shock, Tick, TriggerPolicy, Vault, VenueParams, synthetic_book, weekend_path,
};
use serde::Deserialize;

use crate::input::{parse_time, read_csv};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    market: Market,
    #[serde(default)]
    liquidation: Liquidation,
    #[serde(default)]
    closed_hours: ClosedHours,
    backstop: BackstopConfig,
    #[serde(default)]
    adl: Adl,
    depth: Depth,
    impact: Option<ImpactConfig>,
    book: Book,
    shock: Option<ShockConfig>,
    path: Option<PathBuf>,
    #[serde(skip)]
    dir: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Market {
    mark: f64,
    max_leverage: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Liquidation {
    backstop_trigger: f64,
    max_slippage_bps: f64,
    fee_rate: f64,
    partial_above_usd: Option<f64>,
    partial_fraction: Option<f64>,
}

impl Default for Liquidation {
    fn default() -> Self {
        Self {
            backstop_trigger: 2.0 / 3.0,
            max_slippage_bps: 100.0,
            fee_rate: 0.0,
            partial_above_usd: None,
            partial_fraction: None,
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
struct ClosedHours {
    guard_steps: u32,
    band: Option<f64>,
}

/// The backstop designs the CLI knows. A venue with another design implements
/// `liqsim_core::venue::Backstop` in Rust.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// Takes positions over and unwinds them into the book (Hyperliquid's liquidator vault).
    Vault,
    /// Pays shortfalls past bankruptcy, never holds a position (Binance, Bybit).
    InsuranceFund,
    /// Nothing: what the book cannot close goes to ADL.
    None,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BackstopConfig {
    kind: Kind,
    #[serde(default)]
    capital_usd: f64,
    // Vault only.
    max_inventory_usd: Option<f64>,
    unwind_participation: Option<f64>,
    unwind_max_bps: Option<f64>,
    unwind_when_closed: Option<bool>,
}

impl BackstopConfig {
    /// The policy for `kind`. The vault's settings apply only to a vault; another kind given on the
    /// command line drops them.
    fn policy(&self, kind: Kind) -> Result<Arc<dyn Backstop>> {
        let vault_settings = self.max_inventory_usd.is_some()
            || self.unwind_participation.is_some()
            || self.unwind_max_bps.is_some()
            || self.unwind_when_closed.is_some();
        if self.kind != Kind::Vault && vault_settings {
            bail!(
                "[backstop] max_inventory_usd and the unwind settings apply only to kind = \"vault\""
            );
        }
        Ok(match kind {
            Kind::Vault => {
                let d = Vault::default();
                Arc::new(Vault {
                    max_inventory_usd: self.max_inventory_usd.unwrap_or(d.max_inventory_usd),
                    unwind_participation: self
                        .unwind_participation
                        .unwrap_or(d.unwind_participation),
                    unwind_max_bps: self.unwind_max_bps.unwrap_or(d.unwind_max_bps),
                    unwind_when_closed: self.unwind_when_closed.unwrap_or(d.unwind_when_closed),
                })
            }
            Kind::InsuranceFund => Arc::new(InsuranceFund),
            Kind::None => Arc::new(NoBackstop),
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Adl {
    enabled: bool,
}

impl Default for Adl {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
struct ImpactConfig {
    permanent: f64,
    half_life_minutes: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Depth {
    open: Vec<(f64, f64)>,
    closed: Vec<(f64, f64)>,
    source: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Book {
    positions: Option<PathBuf>,
    open_interest_usd: Option<f64>,
    long_accounts: Option<usize>,
    short_accounts: Option<usize>,
    leverage: Option<Vec<(f64, f64)>>,
    long_leverage: Option<Vec<(f64, f64)>>,
    short_leverage: Option<Vec<(f64, f64)>>,
    entry_spread: Option<f64>,
    history: Option<PathBuf>,
    lookback_days: Option<f64>,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
struct ShockConfig {
    #[serde(rename = "move")]
    total_move: f64,
    during_closure: f64,
    step_minutes: f64,
    hours_open_before: f64,
    hours_closed: f64,
    hours_open_after: f64,
}

impl ShockConfig {
    fn build(self) -> Result<Shock> {
        // Each test is false for NaN, so NaN is refused.
        let hours = [
            self.hours_open_before,
            self.hours_closed,
            self.hours_open_after,
        ];
        let positive = |x: f64| x > 0.0;
        let non_negative = |x: f64| x >= 0.0;
        if !positive(self.step_minutes) || !hours.into_iter().all(non_negative) {
            bail!("[shock] needs a positive step_minutes and non-negative hours");
        }
        if !positive(self.total_move + 1.0) || !(0.0..=1.0).contains(&self.during_closure) {
            bail!("[shock] needs move above -1 and during_closure in [0, 1]");
        }
        let steps = |h: f64| (h * 60.0 / self.step_minutes).round() as usize;
        Ok(Shock {
            total_move: self.total_move,
            during_closure: self.during_closure,
            step: (self.step_minutes * 60_000.0).round() as i64,
            open_before: steps(self.hours_open_before).max(1),
            closed: steps(self.hours_closed),
            open_after: steps(self.hours_open_after).max(1),
        })
    }
}

#[derive(Deserialize)]
struct PositionRow {
    account: String,
    size: f64,
    entry: f64,
    collateral: f64,
}

#[derive(Deserialize)]
struct PathRow {
    time: String,
    mark: f64,
    closed: bool,
}

#[derive(Deserialize)]
struct HistoryRow {
    time: String,
    mark: f64,
}

/// A mark path, `time,mark,closed`.
///
/// # Errors
/// If the file cannot be read, a row does not parse, or it has no rows.
pub fn read_path(file: &Path) -> Result<Vec<Tick>> {
    let ticks = read_csv::<PathRow>(file)?
        .into_iter()
        .enumerate()
        .map(|(i, r)| {
            Ok(Tick {
                time: parse_time(&r.time)
                    .with_context(|| format!("{}:{}", file.display(), i + 2))?,
                mark: r.mark,
                closed: r.closed,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    if ticks.is_empty() {
        bail!("{} has no rows", file.display());
    }
    Ok(ticks)
}

/// A price history, `time,mark` (any other column, such as a path's `closed`, is ignored), in time order.
///
/// # Errors
/// If the file cannot be read or a row does not parse.
pub fn read_history(file: &Path) -> Result<Vec<(Millis, f64)>> {
    let mut points = read_csv::<HistoryRow>(file)?
        .into_iter()
        .enumerate()
        .map(|(i, r)| {
            Ok((
                parse_time(&r.time).with_context(|| format!("{}:{}", file.display(), i + 2))?,
                r.mark,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    points.sort_by_key(|p| p.0);
    points.dedup_by_key(|p| p.0);
    Ok(points)
}

/// A lookback in days, as milliseconds.
///
/// # Errors
/// If it is not positive and finite.
pub fn days(lookback_days: f64) -> Result<Millis> {
    if !(lookback_days > 0.0 && lookback_days.is_finite()) {
        bail!("lookback_days must be positive");
    }
    Ok((lookback_days * 86_400_000.0).round() as Millis)
}

impl Scenario {
    /// Read a scenario file. Files it names are found next to it.
    ///
    /// # Errors
    /// If the file cannot be read or is not a valid scenario.
    pub fn load(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let mut s: Scenario =
            toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        s.dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        Ok(s)
    }

    /// The market's mark at the start.
    #[must_use]
    pub fn mark(&self) -> f64 {
        self.market.mark
    }

    /// Where the depth curve came from, if the scenario says.
    #[must_use]
    pub fn depth_source(&self) -> Option<&str> {
        self.depth.source.as_deref()
    }

    /// The engine's settings, with the scenario's backstop or `kind` in its place.
    ///
    /// # Errors
    /// If a setting is out of range.
    pub fn params(&self, kind: Option<Kind>) -> Result<VenueParams> {
        let l = &self.liquidation;
        let partial = match (l.partial_above_usd, l.partial_fraction) {
            (Some(above_usd), Some(fraction)) => Some(Partial {
                above_usd,
                fraction,
            }),
            (None, None) => None,
            _ => bail!("[liquidation] partial_above_usd and partial_fraction go together"),
        };
        let p = VenueParams {
            maintenance_rate: 1.0 / (2.0 * self.market.max_leverage),
            backstop_trigger: l.backstop_trigger,
            partial,
            max_slippage_bps: l.max_slippage_bps,
            liquidation_fee_rate: l.fee_rate,
            trigger: TriggerPolicy {
                guard_steps: self.closed_hours.guard_steps,
                band: self.closed_hours.band,
            },
            backstop: self.backstop.policy(kind.unwrap_or(self.backstop.kind))?,
            backstop_capital: self.backstop.capital_usd,
            adl: self.adl.enabled,
            book_open: DepthProfile::new(self.depth.open.iter().copied())
                .context("[depth] open")?,
            book_closed: DepthProfile::new(self.depth.closed.iter().copied())
                .context("[depth] closed")?,
            impact: self.impact.map(|i| Impact {
                permanent: i.permanent,
                half_life: i
                    .half_life_minutes
                    .map(|m| (m * 60_000.0).round() as Millis),
            }),
        };
        p.validate()?;
        Ok(p)
    }

    /// The book: the positions file if given, otherwise the synthetic book the scenario describes. A
    /// history book is taken at the start of the path file, or at the end of the history if there is
    /// none.
    ///
    /// # Errors
    /// If the positions or history file cannot be read, or the book cannot be built.
    pub fn positions(&self, maintenance_rate: f64) -> Result<Vec<PositionSpec>> {
        let b = &self.book;
        if let Some(file) = &b.positions {
            let rows: Vec<PositionRow> = read_csv(&self.dir.join(file))?;
            return Ok(rows
                .into_iter()
                .map(|r| PositionSpec {
                    account: r.account,
                    size: r.size,
                    entry: r.entry,
                    collateral: r.collateral,
                })
                .collect());
        }
        let long_leverage = b.long_leverage.as_ref().or(b.leverage.as_ref());
        let short_leverage = b.short_leverage.as_ref().or(b.leverage.as_ref());
        let (
            Some(open_interest_usd),
            Some(long_accounts),
            Some(short_accounts),
            Some(long_leverage),
            Some(short_leverage),
        ) = (
            b.open_interest_usd,
            b.long_accounts,
            b.short_accounts,
            long_leverage,
            short_leverage,
        )
        else {
            bail!(
                "[book] needs positions = \"file.csv\", or open_interest_usd, long_accounts, short_accounts and \
                 leverage (or long_leverage and short_leverage)"
            );
        };
        let entries = match (&b.history, b.entry_spread) {
            (Some(_), Some(_)) => bail!("[book] takes entry_spread or history, not both"),
            (None, spread) => Entries::Spread(spread.unwrap_or(0.01)),
            (Some(file), None) => {
                let Some(lookback_days) = b.lookback_days else {
                    bail!("[book] history needs lookback_days");
                };
                let history = read_history(&self.dir.join(file))?;
                let start = match &self.path {
                    Some(path) => read_path(&self.dir.join(path))?[0].time,
                    None => history
                        .last()
                        .map(|p| p.0)
                        .with_context(|| format!("{} has no rows", file.display()))?,
                };
                Entries::History {
                    history,
                    start,
                    lookback: days(lookback_days).context("[book]")?,
                }
            }
        };
        let spec = BookSpec {
            open_interest_usd,
            long_accounts,
            short_accounts,
            long_leverage: long_leverage.clone(),
            short_leverage: short_leverage.clone(),
            entries,
            mark: self.market.mark,
        };
        Ok(synthetic_book(&spec, maintenance_rate)?)
    }

    /// The scenario's shock with its move replaced by `total_move` if given. `None` when the scenario
    /// replays a path file instead and no move is given.
    ///
    /// # Errors
    /// If there is neither a `[shock]` nor a path file, or the shock is out of range.
    pub fn shock(&self, total_move: Option<f64>) -> Result<Option<Shock>> {
        if total_move.is_none() && self.path.is_some() {
            return Ok(None);
        }
        let Some(mut config) = self.shock else {
            bail!("the scenario needs a [shock] or a path file")
        };
        if let Some(m) = total_move {
            config.total_move = m;
        }
        config.build().map(Some)
    }

    /// The mark path: the shock's, or the path file's.
    ///
    /// # Errors
    /// If there is neither a `[shock]` nor a path file, or the path file cannot be read.
    pub fn ticks(&self, total_move: Option<f64>) -> Result<Vec<Tick>> {
        match (self.shock(total_move)?, &self.path) {
            (Some(shock), _) => Ok(weekend_path(self.market.mark, &shock)),
            (None, Some(file)) => read_path(&self.dir.join(file)),
            (None, None) => bail!("the scenario needs a [shock] or a path file"),
        }
    }
}

/// A scenario loaded and made ready to run: its settings and its book of positions.
pub struct Setup {
    /// The scenario as read.
    pub scenario: Scenario,
    /// The engine's settings.
    pub params: VenueParams,
    /// The book.
    pub positions: Vec<PositionSpec>,
}

/// Load the scenario at `path`, with `kind` in place of its backstop design and `capital` in place of the
/// backstop's capital when given, and ADL off if `no_adl`.
///
/// # Errors
/// If the file cannot be read or parsed, a setting is out of range, or the book cannot be built.
pub fn setup(path: &Path, kind: Option<Kind>, capital: Option<f64>, no_adl: bool) -> Result<Setup> {
    let scenario = Scenario::load(path)?;
    let mut params = scenario.params(kind)?;
    if let Some(c) = capital {
        params.backstop_capital = c;
    }
    params.adl &= !no_adl;
    let positions = scenario.positions(params.maintenance_rate)?;
    Ok(Setup {
        scenario,
        params,
        positions,
    })
}

/// One side's open interest, USD at `mark`.
#[must_use]
pub fn open_interest(positions: &[PositionSpec], mark: f64) -> f64 {
    positions
        .iter()
        .filter(|p| p.size > 0.0)
        .map(|p| p.size * mark)
        .sum()
}
