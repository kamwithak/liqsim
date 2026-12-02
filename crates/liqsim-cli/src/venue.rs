//! `liqsim venue` and `liqsim stress`: the waterfall on one shock, and the backstop a venue needs across
//! shocks.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::Parser;
use liqsim_core::venue::{
    Event, PositionSpec, Shock, Tick, VenueParams, VenueSummary, min_backstop_capital, simulate,
};

use crate::report::usd;
use crate::scenario::{Scenario, shock};

#[derive(Parser)]
pub struct VenueArgs {
    /// The scenario file (see examples/backstop/scenario.toml).
    #[arg(long)]
    scenario: PathBuf,
    /// Replace the shock's move, as a fraction: -0.2 is down 20%.
    #[arg(long, allow_hyphen_values = true)]
    r#move: Option<f64>,
    /// Replace the backstop's capital, USD.
    #[arg(long)]
    capital: Option<f64>,
    /// Turn auto-deleveraging off: bankrupt positions the backstop cannot take are forced onto it.
    #[arg(long)]
    no_adl: bool,
    /// Write every event to this CSV.
    #[arg(long)]
    events: Option<PathBuf>,
}

#[derive(Parser)]
pub struct StressArgs {
    /// The scenario file (see examples/backstop/scenario.toml).
    #[arg(long)]
    scenario: PathBuf,
    /// Shock sizes to run, comma-separated fractions: -0.05,-0.1,-0.2.
    #[arg(
        long,
        value_delimiter = ',',
        allow_hyphen_values = true,
        default_value = "-0.05,-0.1,-0.15,-0.2,-0.3"
    )]
    moves: Vec<f64>,
    /// The most backstop capital the search will try, as a multiple of one side's open interest.
    #[arg(long, default_value_t = 2.0)]
    ceiling: f64,
}

fn setup(
    path: &Path,
    capital: Option<f64>,
    no_adl: bool,
) -> Result<(Scenario, VenueParams, Vec<PositionSpec>)> {
    let sc = Scenario::load(path)?;
    let mut params = sc.params()?;
    if let Some(c) = capital {
        params.backstop.capital = c;
    }
    if no_adl {
        params.adl = false;
    }
    let positions = sc.positions(params.maintenance_rate)?;
    Ok((sc, params, positions))
}

fn open_interest(positions: &[PositionSpec]) -> f64 {
    positions
        .iter()
        .filter(|p| p.size > 0.0)
        .map(|p| p.size * p.entry)
        .sum()
}

fn describe(
    sc: &Scenario,
    params: &VenueParams,
    positions: &[PositionSpec],
    s: Option<&Shock>,
) -> String {
    let mut out = String::new();
    let lev = 1.0 / (2.0 * params.maintenance_rate);
    let _ = write!(
        out,
        "{} accounts, {} open interest a side, {lev:.0}x max leverage",
        positions.len(),
        usd(open_interest(positions))
    );
    if let Some(s) = s {
        let hours = s.closed as f64 * s.step as f64 / 3.6e6;
        let _ = write!(
            out,
            ". Shut {hours:.1}h; the perp makes {:.0}% of the move while shut and gaps the rest at the reopen",
            100.0 * s.during_closure
        );
    }
    let _ = write!(
        out,
        ".\nBackstop {}, ADL {}",
        usd(params.backstop.capital),
        if params.adl { "on" } else { "off" }
    );
    if let Some(src) = sc.depth_source() {
        let _ = write!(out, ". Depth: {src}");
    }
    out.push_str(".\n");
    out
}

pub fn venue(args: &VenueArgs) -> Result<()> {
    let (sc, params, positions) = setup(&args.scenario, args.capital, args.no_adl)?;
    let ticks = sc.ticks(args.r#move)?;
    let v = simulate(&params, &positions, &ticks)?;
    let s = v.summary();
    // A path file replays as given; otherwise the shock, with --move applied, describes the run.
    let shock_used = if args.r#move.is_none() && sc.path.is_some() {
        None
    } else {
        match sc.shock_spec() {
            Some(mut spec) => {
                if let Some(m) = args.r#move {
                    spec.total_move = m;
                }
                Some((spec.total_move, shock(&spec)?))
            }
            None => None,
        }
    };
    let mut out = String::new();
    if let Some((m, sh)) = &shock_used {
        let _ = writeln!(
            out,
            "Weekend shock: {:+.0}% from the close to the reopen.",
            100.0 * m
        );
        out.push_str(&describe(&sc, &params, &positions, Some(sh)));
    } else {
        out.push_str(&describe(&sc, &params, &positions, None));
    }
    out.push('\n');
    out.push_str(&waterfall(&s));
    print!("{out}");
    if let Some(p) = &args.events {
        write_events(
            p,
            v.events(),
            v.traders()
                .iter()
                .map(|t| t.account.as_str())
                .collect::<Vec<_>>()
                .as_slice(),
        )?;
    }
    Ok(())
}

fn waterfall(s: &VenueSummary) -> String {
    let mut out = String::new();
    let rows = [
        ("book", s.liquidated[0], s.book_notional),
        ("backstop", s.liquidated[1], s.backstop_notional),
        ("ADL", s.liquidated[2], s.adl_notional),
        ("forced onto backstop", s.liquidated[3], s.forced_notional),
    ];
    let _ = writeln!(
        out,
        "  {:<22} {:>9} {:>11}",
        "liquidated through", "accounts", "notional"
    );
    for (name, n, usd_) in rows {
        let _ = writeln!(out, "  {name:<22} {n:>9} {:>11}", usd(usd_));
    }
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "  traders' cost of liquidation   {:>10}   slippage, fees, and margin handed to the backstop",
        usd(s.trader_cost)
    );
    let _ = writeln!(
        out,
        "  deficit absorbed               {:>10}   equity already below zero when liquidated",
        usd(s.deficit)
    );
    let _ = writeln!(
        out,
        "  ADL                            {:>10}   taken from {} profitable accounts, against closing at the mark",
        usd(s.adl_haircut),
        s.adl_accounts
    );
    let _ = writeln!(
        out,
        "  backstop                       {:>10}   PnL; {} takeovers, {} forced, insurance paid {}, lowest equity {}, peak inventory {}, still holding {}",
        usd(s.backstop_pnl),
        s.takeovers,
        s.forced,
        usd(s.insurance_paid),
        usd(s.backstop_min_equity),
        usd(s.backstop_max_inventory),
        usd(s.backstop_end_inventory)
    );
    let _ = writeln!(
        out,
        "  bad debt                       {:>10}",
        usd(s.bad_debt)
    );
    out
}

pub fn stress(args: &StressArgs) -> Result<()> {
    let (sc, params, positions) = setup(&args.scenario, None, false)?;
    let Some(base) = sc.shock_spec() else {
        anyhow::bail!("stress needs a [shock] in the scenario")
    };
    let oi = open_interest(&positions);
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Weekend stress: how much of each shock reaches ADL, and the backstop that keeps it from doing so."
    );
    out.push_str(&describe(&sc, &params, &positions, Some(&shock(&base)?)));
    let _ = writeln!(
        out,
        "\n  {:>6} {:>9} {:>11} {:>6} {:>9} {:>6} {:>7} {:>9} {:>12} {:>12} {:>9} {:>20}",
        "move",
        "accounts",
        "liquidated",
        "book",
        "backstop",
        "ADL",
        "forced",
        "deficit",
        "deleveraged",
        "ADL haircut",
        "bad debt",
        "backstop needed"
    );
    for &m in &args.moves {
        let mut spec = base;
        spec.total_move = m;
        let path: Vec<Tick> = liqsim_core::venue::weekend_path(sc.market.mark, &shock(&spec)?);
        let s = simulate(&params, &positions, &path)?.summary();
        let total = s.book_notional + s.backstop_notional + s.adl_notional + s.forced_notional;
        let pct = |x: f64| {
            if total > 0.0 {
                format!("{:.0}%", 100.0 * x / total)
            } else {
                "-".into()
            }
        };
        let needed = min_backstop_capital(&params, &positions, &path, args.ceiling * oi)
            .with_context(|| format!("searching the backstop for a {m} move"))?;
        let needed = match needed {
            Some(c) => format!("{} ({:.1}% of OI)", usd(c), 100.0 * c / oi),
            None => format!("> {}", usd(args.ceiling * oi)),
        };
        let _ = writeln!(
            out,
            "  {:>5.0}% {:>9} {:>11} {:>6} {:>9} {:>6} {:>7} {:>9} {:>12} {:>12} {:>9} {:>20}",
            100.0 * m,
            s.liquidated.iter().sum::<usize>(),
            usd(total),
            pct(s.book_notional),
            pct(s.backstop_notional),
            pct(s.adl_notional),
            pct(s.forced_notional),
            usd(s.deficit),
            s.adl_accounts,
            usd(s.adl_haircut),
            usd(s.bad_debt),
            needed
        );
    }
    out.push_str(concat!(
        "\n  accounts: liquidated at any stage. liquidated: notional, split by how far down the waterfall it went.\n",
        "  deficit: equity already below zero when liquidated, which someone has to absorb. deleveraged: profitable\n",
        "  accounts ADL closed against. ADL haircut: what they lost against closing at the mark. backstop needed: the\n",
        "  least capital that sends nothing to ADL or a forced takeover on that shock, found by bisection.\n",
    ));
    print!("{out}");
    Ok(())
}

/// One event as a CSV row.
struct Row {
    time: i64,
    kind: &'static str,
    account: Option<usize>,
    counterparty: Option<usize>,
    size: Option<f64>,
    price: Option<f64>,
    mark: Option<f64>,
    usd: Option<f64>,
}

fn row(e: &Event) -> Row {
    let blank = |time, kind| Row {
        time,
        kind,
        account: None,
        counterparty: None,
        size: None,
        price: None,
        mark: None,
        usd: None,
    };
    match *e {
        Event::Book {
            time,
            trader,
            size,
            price,
            mark,
            fee,
        } => Row {
            account: Some(trader),
            size: Some(size),
            price: Some(price),
            mark: Some(mark),
            usd: Some(fee),
            ..blank(time, "book")
        },
        Event::Insurance { time, trader, usd } => Row {
            account: Some(trader),
            usd: Some(usd),
            ..blank(time, "insurance")
        },
        Event::Takeover {
            time,
            trader,
            size,
            mark,
            equity,
            forced,
        } => Row {
            account: Some(trader),
            size: Some(size),
            mark: Some(mark),
            usd: Some(equity),
            ..blank(
                time,
                if forced {
                    "forced takeover"
                } else {
                    "takeover"
                },
            )
        },
        Event::Adl {
            time,
            trader,
            counterparty,
            size,
            price,
            mark,
        } => Row {
            account: Some(trader),
            counterparty: Some(counterparty),
            size: Some(size),
            price: Some(price),
            mark: Some(mark),
            ..blank(time, "adl")
        },
        Event::Unwind {
            time,
            size,
            price,
            mark,
        } => Row {
            size: Some(size),
            price: Some(price),
            mark: Some(mark),
            ..blank(time, "unwind")
        },
    }
}

fn write_events(path: &Path, events: &[Event], accounts: &[&str]) -> Result<()> {
    let mut w =
        csv::Writer::from_path(path).with_context(|| format!("creating {}", path.display()))?;
    w.write_record([
        "time_ms",
        "event",
        "account",
        "counterparty",
        "size",
        "price",
        "mark",
        "usd",
    ])?;
    let who = |i: Option<usize>| {
        i.and_then(|i| accounts.get(i))
            .map_or_else(String::new, |a| (*a).to_string())
    };
    let num = |x: Option<f64>| x.map_or_else(String::new, |v| format!("{v:.6}"));
    for r in events.iter().map(row) {
        let fields = [
            r.time.to_string(),
            r.kind.to_string(),
            who(r.account),
            who(r.counterparty),
        ];
        let values = [num(r.size), num(r.price), num(r.mark), num(r.usd)];
        w.write_record(fields.iter().chain(values.iter()))?;
    }
    w.flush()?;
    Ok(())
}
