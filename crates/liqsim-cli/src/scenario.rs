//! A venue scenario in TOML: the market, its liquidation engine and backstop, its book of positions, and
//! a shock. `examples/backstop/scenario.toml` explains every field.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use liqsim_core::venue::{
    Backstop, BookSpec, DepthProfile, InsuranceFund, NoBackstop, Partial, PositionSpec, Shock,
    Tick, TriggerPolicy, Vault, VenueParams, synthetic_book, weekend_path,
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
    accounts_per_side: Option<usize>,
    leverage: Option<Vec<(f64, f64)>>,
    #[serde(default = "one_percent")]
    entry_spread: f64,
}

fn one_percent() -> f64 {
    0.01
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

impl Scenario {
    pub fn load(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let mut s: Scenario =
            toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        s.dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        Ok(s)
    }

    pub fn mark(&self) -> f64 {
        self.market.mark
    }

    pub fn depth_source(&self) -> Option<&str> {
        self.depth.source.as_deref()
    }

    /// The engine's settings, with the scenario's backstop or `kind` in its place.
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
        };
        p.validate()?;
        Ok(p)
    }

    /// The book: the positions file if given, otherwise the synthetic book the scenario describes.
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
        let (Some(open_interest_usd), Some(accounts_per_side), Some(leverage)) =
            (b.open_interest_usd, b.accounts_per_side, b.leverage.clone())
        else {
            bail!(
                "[book] needs positions = \"file.csv\", or open_interest_usd, accounts_per_side and leverage"
            );
        };
        let spec = BookSpec {
            open_interest_usd,
            accounts_per_side,
            leverage,
            entry_spread: b.entry_spread,
            mark: self.market.mark,
        };
        Ok(synthetic_book(&spec, maintenance_rate)?)
    }

    /// The scenario's shock with its move replaced by `total_move` if given. `None` when the scenario
    /// replays a path file instead and no move is given.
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
    pub fn ticks(&self, total_move: Option<f64>) -> Result<Vec<Tick>> {
        match (self.shock(total_move)?, &self.path) {
            (Some(shock), _) => Ok(weekend_path(self.market.mark, &shock)),
            (None, Some(file)) => read_csv::<PathRow>(&self.dir.join(file))?
                .into_iter()
                .map(|r| {
                    Ok(Tick {
                        time: parse_time(&r.time)?,
                        mark: r.mark,
                        closed: r.closed,
                    })
                })
                .collect(),
            (None, None) => bail!("the scenario needs a [shock] or a path file"),
        }
    }
}
