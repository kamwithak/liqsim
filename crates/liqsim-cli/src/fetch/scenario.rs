//! A scenario for one Hyperliquid market: its mark, maximum leverage, open interest and measured depth,
//! and the example scenario's assumptions for everything the API does not give.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use super::depth::Measured;
use super::market::Market;
use super::session::Session;
use super::utc;
use liqsim_cli::scenario::Scenario;

/// The example scenario's leverage mix, `(leverage, share of accounts)`.
const LEVERAGE_MIX: [(f64, f64); 4] = [(2.0, 0.30), (5.0, 0.30), (10.0, 0.25), (20.0, 0.15)];

/// The example's leverage mix with any leverage above `max_leverage` brought down to it: a position above the
/// market's maximum would start under maintenance margin, and the book would be refused.
fn leverage_mix(max_leverage: f64) -> Vec<(f64, f64)> {
    let mut mix: Vec<(f64, f64)> = Vec::new();
    for (leverage, share) in LEVERAGE_MIX {
        let leverage = leverage.min(max_leverage);
        match mix.last_mut() {
            Some(last) if last.0 >= leverage => last.1 += share,
            _ => mix.push((leverage, share)),
        }
    }
    mix
}

/// `[[a, b], [c, d]]`.
fn pairs(points: &[(f64, f64)], second: impl Fn(f64) -> String) -> String {
    let inner: Vec<String> = points
        .iter()
        .map(|&(a, b)| format!("[{a}, {}]", second(b)))
        .collect();
    format!("[{}]", inner.join(", "))
}

/// The example scenario's liquidation rules, backstop and ADL.
const RULES: &str = r#"
[liquidation]
backstop_trigger = 0.6667  # the backstop takes over below two thirds of maintenance (Hyperliquid's documented rule)
max_slippage_bps = 100     # liquidation orders fill no further than this from the mark
fee_rate = 0.0             # liquidation fee on book fills, paid to the backstop
partial_above_usd = 100000 # positions above this go to the book in slices...
partial_fraction = 0.2     # ...of this share per step

[closed_hours]             # rules while the underlying is shut; a bankrupt position is liquidated regardless
guard_steps = 0            # steps under maintenance before a liquidation goes through
# band = 0.10              # maintenance tested at the mark clamped to ±10% of the close

[backstop]
# vault: takes positions over and unwinds them into the book (Hyperliquid's liquidator vault)
# insurance-fund: pays shortfalls past bankruptcy, never holds a position
# none: what the book cannot close goes to ADL
# --backstop on the command line swaps the design without editing this file.
kind = "vault"
capital_usd = 50000
unwind_participation = 0.25     # vault only: share of the depth within unwind_max_bps it takes per step
unwind_max_bps = 50
unwind_when_closed = false      # hold what it takes until the underlying reopens

[adl]
enabled = true
"#;

/// The example scenario's shock.
const SHOCK: &str = "
[shock]
move = -0.20               # close to reopen
during_closure = 0.5       # half of it while shut, half as the gap at the reopen
step_minutes = 5
hours_open_before = 1
hours_closed = 65.5        # Friday 4pm to Monday 9:30
hours_open_after = 1
";

/// The scenario TOML for `coin`, written to run as `--scenario out`. It is checked to load and build its
/// book before it is returned.
pub fn render(
    coin: &str,
    m: &Market,
    depth: &Measured,
    every: Duration,
    out: &Path,
) -> Result<String> {
    let open_interest = m.open_interest_usd_each_side().round();
    if open_interest < 1.0 {
        bail!("{coin} has no open interest to build a book from");
    }
    let when = utc(depth.time);
    // The session the measurement was taken in, the other one, and the curve that stands for the other.
    let (session, other_session, replace) = if Session::UsEquity.is_open(depth.time) {
        ("open", "shut", "closed")
    } else {
        ("shut", "open", "open")
    };
    let source = format!("{coin}, one side, measured {when}, US equity session {session}");
    let curve = pairs(&depth.points, |usd| format!("{usd:.0}"));
    let text = format!(
        "\
# {coin} on Hyperliquid, fetched {when} by `liqsim fetch scenario`.
#
#   liqsim venue  --scenario {file}
#   liqsim stress --scenario {file}
#
# The mark, maximum leverage, open interest and depth are Hyperliquid's. Every other number is an
# assumption to replace with the venue's own.

[market]
{mark:<31} # Hyperliquid's mark price
{max_leverage:<31} # maintenance margin is half the initial margin at this
{RULES}
[depth]
# One side of the book, cumulative USD within N bps of the mid: at each distance, the median over {samples}
# snapshots {secs}s apart of the mean of the bid and ask sides. One measurement is one session, so both
# curves are this one, taken while the US equity session was {session}. Measure again while it is
# {other_session} and replace \"{replace}\" with that curve.
source = {source}
open = {curve}
closed = {curve}

[book]
{open_interest:<31} # each side, at the mark: half of Hyperliquid's openInterest ({raw:.2}), which counts both sides
{long:<31} # assumption: the API gives no account counts; sizes fall off as 1/rank
{short:<31} # assumption, as above
{leverage:<31} # assumption: (leverage, share of accounts), capped at max_leverage
{spread:<31} # assumption: entries spread across ±1% of the mark
{SHOCK}",
        file = out.display(),
        mark = format!("mark = {}", m.mark),
        max_leverage = format!("max_leverage = {}", m.max_leverage),
        samples = depth.samples,
        secs = every.as_secs(),
        source = toml::Value::from(source.as_str()),
        open_interest = format!("open_interest_usd = {open_interest:.0}"),
        raw = m.open_interest,
        long = "long_accounts = 300",
        short = "short_accounts = 300",
        leverage = format!(
            "leverage = {}",
            pairs(&leverage_mix(m.max_leverage), |share| format!("{share:.2}"))
        ),
        spread = "entry_spread = 0.01",
    );
    check(&text).with_context(|| format!("the scenario fetched for {coin} does not run"))?;
    Ok(text)
}

/// Loads the scenario and builds its engine settings, book and shock, as `liqsim venue` would.
fn check(text: &str) -> Result<()> {
    let s: Scenario = toml::from_str(text)?;
    let params = s.params(None)?;
    s.positions(params.maintenance_rate)?;
    s.shock(None)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use liqsim_core::venue::simulate;

    use super::*;
    use liqsim_cli::input::parse_time;

    fn nvda() -> Market {
        Market {
            mark: 149.97,
            max_leverage: 10.0,
            open_interest: 2_584_895.144,
        }
    }

    fn measured(time: &str) -> Measured {
        Measured {
            points: vec![
                (10.0, 23_800.0),
                (25.0, 45_800.0),
                (50.0, 188_400.0),
                (100.0, 331_800.0),
            ],
            time: parse_time(time).unwrap(),
            samples: 5,
        }
    }

    fn render_at(time: &str) -> String {
        render(
            "xyz:NVDA",
            &nvda(),
            &measured(time),
            Duration::from_secs(2),
            Path::new("nvda.toml"),
        )
        .unwrap()
    }

    #[test]
    fn the_scenario_runs_through_the_engine() {
        // Saturday: the US equity session is shut.
        let text = render_at("2026-11-14T17:00:00Z");
        let s: Scenario = toml::from_str(&text).unwrap();
        let params = s.params(None).unwrap();
        assert!((params.maintenance_rate - 0.05).abs() < 1e-12);
        let book = s.positions(params.maintenance_rate).unwrap();
        assert_eq!(book.len(), 600);
        let long_usd: f64 = book
            .iter()
            .filter(|p| p.size > 0.0)
            .map(|p| p.size * 149.97)
            .sum();
        let half = 2_584_895.144 * 149.97 / 2.0;
        assert!((long_usd / half - 1.0).abs() < 1e-6, "{long_usd} vs {half}");
        simulate(&params, &book, &s.ticks(Some(-0.2)).unwrap()).unwrap();
    }

    #[test]
    fn the_depth_says_when_and_in_which_session_it_was_measured() {
        let shut = render_at("2026-11-14T17:00:00Z");
        assert!(shut.contains(
            "source = \"xyz:NVDA, one side, measured 2026-11-14T17:00:00Z, US equity session shut\""
        ));
        assert!(shut.contains("open = [[10, 23800], [25, 45800], [50, 188400], [100, 331800]]"));
        assert!(shut.contains("closed = [[10, 23800], [25, 45800], [50, 188400], [100, 331800]]"));
        assert!(shut.contains("replace \"open\""), "{shut}");
        // Monday 10:00 New York.
        let open = render_at("2026-11-16T15:00:00Z");
        assert!(open.contains("US equity session open\""));
        assert!(open.contains("replace \"closed\""), "{open}");
    }

    #[test]
    fn the_assumptions_are_marked_as_such() {
        let text = render_at("2026-11-14T17:00:00Z");
        for key in [
            "long_accounts",
            "short_accounts",
            "leverage =",
            "entry_spread",
        ] {
            let l = text.lines().find(|l| l.starts_with(key)).unwrap();
            assert!(l.contains("# assumption"), "{l}");
        }
        assert!(text.contains("leverage = [[2, 0.30], [5, 0.30], [10, 0.40]]"));
    }

    #[test]
    fn leverage_above_the_maximum_is_brought_down_to_it() {
        assert_eq!(leverage_mix(40.0), LEVERAGE_MIX.to_vec());
        let mix = leverage_mix(3.0);
        assert_eq!(mix.len(), 2);
        assert!((mix[1].0 - 3.0).abs() < 1e-12 && (mix[1].1 - 0.70).abs() < 1e-12);
        assert_eq!(leverage_mix(1.0).len(), 1);
    }

    #[test]
    fn no_open_interest_is_an_error() {
        let m = Market {
            open_interest: 0.0,
            ..nvda()
        };
        let err = render(
            "xyz:NVDA",
            &m,
            &measured("2026-11-14T17:00:00Z"),
            Duration::ZERO,
            Path::new("x.toml"),
        )
        .unwrap_err();
        assert!(err.to_string().contains("no open interest"));
    }
}
