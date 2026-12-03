//! The printed table and the per-liquidation CSV.

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result};
use liqsim_core::replay::{Fate, Liquidation, Outcome, Rule, Summary};

/// USD, in millions or thousands so that a small venue cost still shows.
pub fn usd(v: f64) -> String {
    let sign = if v < 0.0 { "-" } else { "" };
    let a = v.abs();
    if a >= 1e6 {
        format!("{sign}${:.2}M", a / 1e6)
    } else if a >= 1e3 {
        format!("{sign}${:.1}k", a / 1e3)
    } else {
        format!("{sign}${a:.0}")
    }
}

pub fn table(
    interval: &str,
    rows: &[(Rule, Summary)],
    input_notional: f64,
    gaps: &[f64],
) -> String {
    let Some((_, first)) = rows.first() else {
        return String::new();
    };
    let mut gaps = gaps.to_vec();
    gaps.sort_by(f64::total_cmp);
    let median_gap = gaps.get(gaps.len() / 2).copied().unwrap_or(f64::NAN);
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{interval} candles: {} liquidations, {} ({:.0}% of the input's notional had a price path); unreached {}, reached {}",
        first.count,
        usd(first.notional),
        100.0 * first.notional / input_notional,
        usd(first.unreached),
        usd(first.reached),
    );
    let _ = writeln!(
        out,
        "  candle price vs the trigger at the moment of liquidation: median {:.2}% apart\n",
        100.0 * median_gap
    );
    let _ = writeln!(
        out,
        "  {:<24} {:>8} {:>10} {:>8} {:>8} {:>10} {:>11} {:>9}",
        "rule", "spared", "unreached", "reached", "later", "trader +", "venue cost", "worst"
    );
    for (rule, s) in rows {
        let _ = writeln!(
            out,
            "  {:<24} {:>8} {:>9.0}% {:>7.0}% {:>8} {:>10} {:>11} {:>9}",
            rule.to_string(),
            usd(s.spared),
            100.0 * s.unreached_share(),
            100.0 * s.reached_share(),
            usd(s.after_resume),
            usd(s.trader),
            usd(s.venue),
            usd(s.venue_worst),
        );
    }
    out.push_str(concat!(
        "\n  spared: notional never liquidated before the window's end. unreached / reached: the share of\n",
        "  each group spared. later: liquidated once the underlying traded again instead. trader +: what the\n",
        "  liquidated traders keep against what happened. venue cost: extra loss past bankruptcy, in total\n",
        "  and the worst single one.\n",
    ));
    out
}

pub fn write_outcomes(path: &Path, outcomes: &[(Rule, &Liquidation, Outcome)]) -> Result<()> {
    let mut w =
        csv::Writer::from_path(path).with_context(|| format!("creating {}", path.display()))?;
    w.write_record([
        "rule", "market", "time_ms", "side", "notional", "fate", "trader", "venue",
    ])?;
    for (rule, liq, o) in outcomes {
        let fate = match o.fate {
            Fate::DuringClosure => "during closure",
            Fate::AfterResume => "after resume",
            Fate::Survived => "survived",
        };
        let side = if liq.side.sign() > 0.0 {
            "long"
        } else {
            "short"
        };
        w.write_record([
            rule.to_string(),
            liq.market.clone(),
            liq.time.to_string(),
            side.to_string(),
            format!("{:.2}", liq.notional),
            fate.to_string(),
            format!("{:.2}", o.trader),
            format!("{:.2}", o.venue),
        ])?;
    }
    w.flush()?;
    Ok(())
}
