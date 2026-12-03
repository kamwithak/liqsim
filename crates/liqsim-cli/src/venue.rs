//! `liqsim venue` runs one shock through a venue's liquidation engine. `liqsim stress` runs several and
//! finds, for each, the backstop capital that keeps it from reaching ADL.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Parser;
use liqsim_core::venue::{
    Event, PositionSpec, Shock, VenueParams, VenueSummary, min_backstop_capital, simulate,
    weekend_path,
};

use crate::report::usd;
use crate::scenario::{Kind, Scenario};

#[derive(Parser)]
pub struct VenueArgs {
    /// The scenario file (see examples/backstop/scenario.toml).
    #[arg(long)]
    scenario: PathBuf,
    /// Replace the shock's move, as a fraction: -0.2 is down 20%.
    #[arg(long, allow_hyphen_values = true)]
    r#move: Option<f64>,
    /// Use this backstop design instead of the scenario's.
    #[arg(long, value_enum)]
    backstop: Option<Kind>,
    /// Replace the backstop's capital, USD.
    #[arg(long)]
    capital: Option<f64>,
    /// Turn ADL off: bankrupt positions nothing else takes are forced onto the backstop.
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
    /// Moves to run, comma-separated fractions.
    #[arg(
        long,
        value_delimiter = ',',
        allow_hyphen_values = true,
        default_value = "-0.05,-0.1,-0.15,-0.2,-0.3"
    )]
    moves: Vec<f64>,
    /// Use this backstop design instead of the scenario's.
    #[arg(long, value_enum)]
    backstop: Option<Kind>,
    /// The most capital the search tries, as a multiple of one side's open interest.
    #[arg(long, default_value_t = 2.0)]
    ceiling: f64,
}

struct Setup {
    scenario: Scenario,
    params: VenueParams,
    positions: Vec<PositionSpec>,
}

fn setup(path: &Path, kind: Option<Kind>, capital: Option<f64>, no_adl: bool) -> Result<Setup> {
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

fn open_interest(positions: &[PositionSpec]) -> f64 {
    positions
        .iter()
        .filter(|p| p.size > 0.0)
        .map(|p| p.size * p.entry)
        .sum()
}

/// Two lines on what was run: the book, the shock, the backstop and the depth.
fn header(s: &Setup, shock: Option<&Shock>) -> String {
    let p = &s.params;
    let mut out = format!(
        "{} accounts, {} open interest a side, {:.0}x max leverage.",
        s.positions.len(),
        usd(open_interest(&s.positions)),
        1.0 / (2.0 * p.maintenance_rate)
    );
    if let Some(shock) = shock {
        let hours = shock.closed as f64 * shock.step as f64 / 3.6e6;
        let _ = write!(
            out,
            " Shut for {hours:.1}h; {:.0}% of the move happens while shut, the rest at the reopen.",
            100.0 * shock.during_closure
        );
    }
    let _ = write!(
        out,
        "\nBackstop: {}, {} capital. ADL {}.",
        p.backstop.describe(),
        usd(p.backstop_capital),
        if p.adl { "on" } else { "off" }
    );
    if let Some(source) = s.scenario.depth_source() {
        let _ = write!(out, " Depth: {source}.");
    }
    out.push('\n');
    out
}

pub fn venue(args: &VenueArgs) -> Result<()> {
    let s = setup(&args.scenario, args.backstop, args.capital, args.no_adl)?;
    let shock = s.scenario.shock(args.r#move)?;
    let run = simulate(&s.params, &s.positions, &s.scenario.ticks(args.r#move)?)?;
    let mut out = String::new();
    if let Some(shock) = &shock {
        let _ = writeln!(
            out,
            "A {:+.0}% weekend, from the close to the reopen.",
            100.0 * shock.total_move
        );
    }
    out.push_str(&header(&s, shock.as_ref()));
    out.push('\n');
    out.push_str(&summary(&run.summary()));
    print!("{out}");
    if let Some(path) = &args.events {
        let accounts: Vec<&str> = run.traders().iter().map(|t| t.account.as_str()).collect();
        write_events(path, run.events(), &accounts)?;
    }
    Ok(())
}

fn summary(s: &VenueSummary) -> String {
    let mut out = format!(
        "  {:<22} {:>9} {:>11}\n",
        "liquidated through", "accounts", "notional"
    );
    for (stage, accounts, notional) in [
        ("book", s.liquidated[0], s.book_notional),
        ("backstop", s.liquidated[1], s.backstop_notional),
        ("ADL", s.liquidated[2], s.adl_notional),
        ("forced onto backstop", s.liquidated[3], s.forced_notional),
    ] {
        let _ = writeln!(out, "  {stage:<22} {accounts:>9} {:>11}", usd(notional));
    }
    let lines = [
        (
            "traders' cost",
            s.trader_cost,
            "slippage, fees, and margin handed to the backstop".to_string(),
        ),
        (
            "deficit",
            s.deficit,
            "equity already below zero when liquidated".into(),
        ),
        (
            "ADL haircut",
            s.adl_haircut,
            format!(
                "taken from {} profitable accounts, against closing at the mark",
                s.adl_accounts
            ),
        ),
        (
            "insurance paid",
            s.insurance_paid,
            "shortfalls past bankruptcy the backstop covered".into(),
        ),
        (
            "backstop PnL",
            s.backstop_pnl,
            format!(
                "{} takeovers, {} forced; lowest equity {}",
                s.takeovers,
                s.forced,
                usd(s.backstop_min_equity)
            ),
        ),
        (
            "backstop inventory",
            s.backstop_max_inventory,
            format!(
                "at its peak; {} still held at the end",
                usd(s.backstop_end_inventory)
            ),
        ),
        (
            "bad debt",
            s.bad_debt,
            "what the backstop cannot pay".into(),
        ),
    ];
    out.push('\n');
    for (name, value, note) in lines {
        let _ = writeln!(out, "  {name:<20} {:>10}   {note}", usd(value));
    }
    out
}

pub fn stress(args: &StressArgs) -> Result<()> {
    let s = setup(&args.scenario, args.backstop, None, false)?;
    let Some(base) = s.scenario.shock(Some(0.0))? else {
        bail!("stress needs a [shock] in the scenario")
    };
    let oi = open_interest(&s.positions);
    let mut out = format!(
        "Weekend moves through the liquidation engine, and the backstop each needs to stay clear of ADL.\n{}",
        header(&s, Some(&base))
    );
    let columns = [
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
        "backstop needed",
    ];
    let widths = [6, 9, 11, 6, 9, 6, 7, 9, 12, 12, 9, 20];
    let row = |cells: &[String]| -> String {
        cells
            .iter()
            .zip(widths)
            .map(|(c, w)| format!("{c:>w$}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let _ = writeln!(out, "\n  {}", row(&columns.map(String::from)));
    for &m in &args.moves {
        let path = weekend_path(
            s.scenario.mark(),
            &Shock {
                total_move: m,
                ..base
            },
        );
        let r = simulate(&s.params, &s.positions, &path)?.summary();
        let total = r.book_notional + r.backstop_notional + r.adl_notional + r.forced_notional;
        let share = |x: f64| {
            if total > 0.0 {
                format!("{:.0}%", 100.0 * x / total)
            } else {
                "-".into()
            }
        };
        let needed = match min_backstop_capital(&s.params, &s.positions, &path, args.ceiling * oi)
            .with_context(|| format!("searching the backstop for a {m} move"))?
        {
            Some(c) => format!("{} ({:.1}% of OI)", usd(c), 100.0 * c / oi),
            None => format!("none up to {}x OI", args.ceiling),
        };
        let cells = [
            format!("{:.0}%", 100.0 * m),
            r.liquidated.iter().sum::<usize>().to_string(),
            usd(total),
            share(r.book_notional),
            share(r.backstop_notional),
            share(r.adl_notional),
            share(r.forced_notional),
            usd(r.deficit),
            r.adl_accounts.to_string(),
            usd(r.adl_haircut),
            usd(r.bad_debt),
            needed,
        ];
        let _ = writeln!(out, "  {}", row(&cells));
    }
    out.push_str(concat!(
        "\n  accounts: liquidated at any step. liquidated: notional, split by where it went. deficit: equity\n",
        "  already below zero when liquidated, which someone has to cover. deleveraged: profitable accounts ADL\n",
        "  closed against, and their haircut against the mark. backstop needed: the least capital that sends\n",
        "  nothing to ADL or a forced takeover on that move; \"none\" means capital is not what is missing, the\n",
        "  design or the depth is.\n",
    ));
    print!("{out}");
    Ok(())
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
    for e in events {
        w.write_record(event_row(e, accounts))?;
    }
    w.flush()?;
    Ok(())
}

/// One event as `time_ms,event,account,counterparty,size,price,mark,usd`, blank where it does not apply.
fn event_row(e: &Event, accounts: &[&str]) -> [String; 8] {
    let who = |i: usize| {
        accounts
            .get(i)
            .map_or_else(String::new, |a| (*a).to_string())
    };
    let num = |x: f64| format!("{x:.6}");
    let blank = String::new;
    match *e {
        Event::Book {
            time,
            trader,
            size,
            price,
            mark,
            fee,
        } => [
            time.to_string(),
            "book".into(),
            who(trader),
            blank(),
            num(size),
            num(price),
            num(mark),
            num(fee),
        ],
        Event::Insurance { time, trader, usd } => [
            time.to_string(),
            "insurance".into(),
            who(trader),
            blank(),
            blank(),
            blank(),
            blank(),
            num(usd),
        ],
        Event::Takeover {
            time,
            trader,
            size,
            mark,
            equity,
            forced,
        } => {
            let kind = if forced {
                "forced takeover"
            } else {
                "takeover"
            };
            [
                time.to_string(),
                kind.into(),
                who(trader),
                blank(),
                num(size),
                blank(),
                num(mark),
                num(equity),
            ]
        }
        Event::Adl {
            time,
            trader,
            counterparty,
            size,
            price,
            mark,
        } => [
            time.to_string(),
            "adl".into(),
            who(trader),
            who(counterparty),
            num(size),
            num(price),
            num(mark),
            blank(),
        ],
        Event::Unwind {
            time,
            size,
            price,
            mark,
        } => [
            time.to_string(),
            "unwind".into(),
            blank(),
            blank(),
            num(size),
            num(price),
            num(mark),
            blank(),
        ],
    }
}
