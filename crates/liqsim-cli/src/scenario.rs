//! A venue scenario in TOML: the market, its liquidation engine, its book of positions and a shock.
//! `examples/backstop/scenario.toml` documents every key.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use liqsim_core::venue::{
    BackstopParams, BookSpec, DepthProfile, Partial, PositionSpec, Shock, Tick, TriggerPolicy,
    VenueParams, synthetic_book, weekend_path,
};
use serde::Deserialize;

use crate::input::parse_time;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub market: Market,
    #[serde(default)]
    pub liquidation: Liquidation,
    #[serde(default)]
    pub closed_hours: ClosedHours,
    pub backstop: Backstop,
    #[serde(default)]
    pub adl: Adl,
    pub depth: Depth,
    pub book: Book,
    pub shock: Option<ShockSpec>,
    pub path: Option<PathBuf>,
    #[serde(skip)]
    dir: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Market {
    pub mark: f64,
    pub max_leverage: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Liquidation {
    pub backstop_trigger: f64,
    pub max_slippage_bps: f64,
    pub fee_rate: f64,
    pub partial_above_usd: Option<f64>,
    pub partial_fraction: Option<f64>,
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
pub struct ClosedHours {
    pub guard_steps: u32,
    pub band: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Backstop {
    pub capital_usd: f64,
    #[serde(default = "yes")]
    pub enabled: bool,
    pub max_inventory_usd: Option<f64>,
    #[serde(default = "quarter")]
    pub unwind_participation: f64,
    #[serde(default = "fifty")]
    pub unwind_max_bps: f64,
    #[serde(default)]
    pub unwind_when_closed: bool,
}

fn yes() -> bool {
    true
}
fn quarter() -> f64 {
    0.25
}
fn fifty() -> f64 {
    50.0
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Adl {
    pub enabled: bool,
}

impl Default for Adl {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Depth {
    pub open: Vec<(f64, f64)>,
    pub closed: Vec<(f64, f64)>,
    pub source: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Book {
    pub positions: Option<PathBuf>,
    pub open_interest_usd: Option<f64>,
    pub accounts_per_side: Option<usize>,
    pub leverage: Option<Vec<(f64, f64)>>,
    #[serde(default = "one_pct")]
    pub entry_spread: f64,
}

fn one_pct() -> f64 {
    0.01
}

#[derive(Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct ShockSpec {
    #[serde(rename = "move")]
    pub total_move: f64,
    pub during_closure: f64,
    pub step_minutes: f64,
    pub hours_open_before: f64,
    pub hours_closed: f64,
    pub hours_open_after: f64,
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

    pub fn params(&self) -> Result<VenueParams> {
        let l = &self.liquidation;
        let partial = match (l.partial_above_usd, l.partial_fraction) {
            (Some(above_usd), Some(fraction)) => Some(Partial {
                above_usd,
                fraction,
            }),
            (None, None) => None,
            _ => bail!("set partial_above_usd and partial_fraction together"),
        };
        let b = &self.backstop;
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
            backstop: BackstopParams {
                enabled: b.enabled,
                capital: b.capital_usd,
                max_inventory_usd: b.max_inventory_usd.unwrap_or(f64::INFINITY),
                unwind_participation: b.unwind_participation,
                unwind_max_bps: b.unwind_max_bps,
                unwind_when_closed: b.unwind_when_closed,
            },
            adl: self.adl.enabled,
            book_open: DepthProfile::new(self.depth.open.iter().copied()).context("depth.open")?,
            book_closed: DepthProfile::new(self.depth.closed.iter().copied())
                .context("depth.closed")?,
        };
        p.validate()?;
        Ok(p)
    }

    pub fn positions(&self, maintenance_rate: f64) -> Result<Vec<PositionSpec>> {
        let b = &self.book;
        if let Some(file) = &b.positions {
            return read_positions(&self.dir.join(file));
        }
        let (Some(open_interest_usd), Some(accounts_per_side), Some(leverage)) =
            (b.open_interest_usd, b.accounts_per_side, b.leverage.clone())
        else {
            bail!(
                "[book] needs either positions = \"file.csv\" or open_interest_usd, accounts_per_side and leverage"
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

    /// The mark path: the `path` file if given, otherwise the shock, with its move replaced if `total_move` is set.
    pub fn ticks(&self, total_move: Option<f64>) -> Result<Vec<Tick>> {
        if total_move.is_none()
            && let Some(file) = &self.path
        {
            return read_path(&self.dir.join(file));
        }
        let Some(mut s) = self.shock else {
            bail!("the scenario needs a [shock] or a path file")
        };
        if let Some(m) = total_move {
            s.total_move = m;
        }
        Ok(weekend_path(self.market.mark, &shock(&s)?))
    }

    pub fn shock_spec(&self) -> Option<ShockSpec> {
        self.shock
    }

    pub fn depth_source(&self) -> Option<&str> {
        self.depth.source.as_deref()
    }
}

pub fn shock(s: &ShockSpec) -> Result<Shock> {
    let hours = [s.hours_open_before, s.hours_closed, s.hours_open_after];
    if s.step_minutes.is_nan()
        || s.step_minutes <= 0.0
        || hours.iter().any(|h| h.is_nan() || *h < 0.0)
    {
        bail!("[shock] needs a positive step and non-negative hours");
    }
    if s.total_move.is_nan() || s.total_move <= -1.0 || !(0.0..=1.0).contains(&s.during_closure) {
        bail!("[shock] move must be above -100% and during_closure in [0, 1]");
    }
    let n = |h: f64| (h * 60.0 / s.step_minutes).round() as usize;
    Ok(Shock {
        total_move: s.total_move,
        during_closure: s.during_closure,
        step: (s.step_minutes * 60_000.0).round() as i64,
        open_before: n(s.hours_open_before).max(1),
        closed: n(s.hours_closed),
        open_after: n(s.hours_open_after).max(1),
    })
}

#[derive(Deserialize)]
struct PositionRow {
    account: String,
    size: f64,
    entry: f64,
    collateral: f64,
}

fn read_positions(path: &Path) -> Result<Vec<PositionSpec>> {
    let mut out = Vec::new();
    let mut r = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .from_path(path)
        .with_context(|| format!("opening {}", path.display()))?;
    for (i, row) in r.deserialize::<PositionRow>().enumerate() {
        let p = row.with_context(|| format!("{}:{}", path.display(), i + 2))?;
        out.push(PositionSpec {
            account: p.account,
            size: p.size,
            entry: p.entry,
            collateral: p.collateral,
        });
    }
    Ok(out)
}

#[derive(Deserialize)]
struct PathRow {
    time: String,
    mark: f64,
    closed: bool,
}

fn read_path(path: &Path) -> Result<Vec<Tick>> {
    let mut out = Vec::new();
    let mut r = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .from_path(path)
        .with_context(|| format!("opening {}", path.display()))?;
    for (i, row) in r.deserialize::<PathRow>().enumerate() {
        let p = row.with_context(|| format!("{}:{}", path.display(), i + 2))?;
        out.push(Tick {
            time: parse_time(&p.time)?,
            mark: p.mark,
            closed: p.closed,
        });
    }
    Ok(out)
}
