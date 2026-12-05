//! The waterfall, one stage at a time, on books small enough to check by hand.
//!
//! The standard pair: a 10x long and a 10x short of 100 units each, entered at 100 with $1,000 of
//! margin. Maintenance is 5%. The long falls under maintenance below 94.74, under two thirds of it below
//! about 92.93 (the backstop line), and is bankrupt below 90.
#![allow(clippy::float_cmp)] // the engine sets closed positions to exactly zero, and these check that

use std::sync::Arc;

use liqsim_core::venue::{
    Backstop, DepthProfile, Event, Holdings, Impact, InsuranceFund, NoBackstop, Offer, Partial,
    PositionSpec, Stage, Tick, TriggerPolicy, Vault, Venue, VenueParams, simulate,
};

fn deep() -> DepthProfile {
    DepthProfile::new([(10.0, 1e7), (100.0, 1e8)]).unwrap()
}

fn params(capital: f64) -> VenueParams {
    VenueParams::with_defaults(10.0, capital, deep(), deep())
}

fn pair() -> Vec<PositionSpec> {
    vec![
        PositionSpec {
            account: "long".into(),
            size: 100.0,
            entry: 100.0,
            collateral: 1_000.0,
        },
        PositionSpec {
            account: "short".into(),
            size: -100.0,
            entry: 100.0,
            collateral: 1_000.0,
        },
    ]
}

fn open(time: i64, mark: f64) -> Tick {
    Tick {
        time,
        mark,
        closed: false,
    }
}

fn shut(time: i64, mark: f64) -> Tick {
    Tick {
        time,
        mark,
        closed: true,
    }
}

fn close_to(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-6 * (1.0 + b.abs())
}

#[test]
fn a_mild_breach_goes_to_the_book() {
    let v = simulate(&params(0.0), &pair(), &[open(0, 100.0), open(1, 94.5)]).unwrap();
    let s = v.summary();
    assert_eq!(v.traders()[0].stage, Some(Stage::Book));
    assert_eq!(v.traders()[0].size, 0.0);
    assert_eq!(s.liquidated, [1, 0, 0, 0]);
    assert!(close_to(s.book_notional, 100.0 * 94.5));
    // The book is deep, so the trader keeps most of what was left: 450 at the mark, less a sliver of slippage.
    assert!(v.traders()[0].cash > 449.0 && v.traders()[0].cash < 450.0);
    assert!(s.conservation_error.abs() < 1e-6);
}

#[test]
fn a_gap_past_bankruptcy_with_no_backstop_capital_is_deleveraged_at_the_bankruptcy_price() {
    let v = simulate(&params(0.0), &pair(), &[open(0, 100.0), open(1, 85.0)]).unwrap();
    let s = v.summary();
    assert_eq!(v.traders()[0].stage, Some(Stage::Adl));
    let adl: Vec<_> = v
        .events()
        .iter()
        .filter(|e| matches!(e, Event::Adl { .. }))
        .collect();
    assert_eq!(adl.len(), 1);
    if let Event::Adl {
        counterparty,
        size,
        price,
        ..
    } = adl[0]
    {
        assert_eq!((*counterparty, *size), (1, 100.0));
        assert!(close_to(*price, 90.0), "the long's bankruptcy price");
    }
    // The long ends at exactly zero; the short closes at 90 instead of 85 and pays the 500 deficit.
    assert!(close_to(v.traders()[0].equity(85.0), 0.0));
    assert!(close_to(v.traders()[1].equity(85.0), 2_000.0));
    assert!(close_to(s.deficit, 500.0) && close_to(s.adl_haircut, 500.0));
    assert_eq!((s.forced, s.bad_debt), (0, 0.0));
}

#[test]
fn a_backstop_with_capital_takes_the_gap_instead() {
    // Shut, so the backstop holds what it took rather than unwinding into the book the same minute.
    let v = simulate(&params(1_000.0), &pair(), &[open(0, 100.0), shut(1, 85.0)]).unwrap();
    let s = v.summary();
    assert_eq!(v.traders()[0].stage, Some(Stage::Backstop));
    assert_eq!((s.takeovers, s.adl_notional), (1, 0.0));
    assert!(
        close_to(s.backstop_min_equity, 500.0),
        "it inherited -500 of equity"
    );
    assert!(
        close_to(v.traders()[1].equity(85.0), 2_500.0),
        "the short keeps all of its profit"
    );
}

#[test]
fn without_adl_the_backstop_is_forced_and_the_shortfall_is_bad_debt() {
    let mut p = params(0.0);
    p.adl = false;
    let v = simulate(&p, &pair(), &[open(0, 100.0), shut(1, 85.0)]).unwrap();
    let s = v.summary();
    assert_eq!(v.traders()[0].stage, Some(Stage::Forced));
    assert_eq!(s.forced, 1);
    assert!(
        close_to(s.bad_debt, 500.0),
        "the backstop holds the position shut, so nothing moves but the deficit"
    );
}

#[test]
fn a_vault_at_its_inventory_cap_pays_the_gap_instead_of_holding_it() {
    // The cap limits what the vault holds, not what it pays: the position closes in the book, insured.
    let mut p = params(1e9);
    p.backstop = Arc::new(Vault {
        max_inventory_usd: 1_000.0,
        ..Vault::default()
    });
    let v = simulate(&p, &pair(), &[open(0, 100.0), open(1, 85.0)]).unwrap();
    assert_eq!(v.traders()[0].stage, Some(Stage::Book));
    assert!((500.0..501.0).contains(&paid(&v)), "paid {}", paid(&v));
    // With nothing to pay from, the same position goes to ADL.
    p.backstop_capital = 0.0;
    let v = simulate(&p, &pair(), &[open(0, 100.0), open(1, 85.0)]).unwrap();
    assert_eq!(v.traders()[0].stage, Some(Stage::Adl));
}

#[test]
fn a_guard_rides_out_a_short_dip_while_shut() {
    let path = [open(0, 100.0), shut(1, 94.0), shut(2, 99.0), shut(3, 99.0)];
    let mut p = params(0.0);
    assert_eq!(
        simulate(&p, &pair(), &path).unwrap().traders()[0].stage,
        Some(Stage::Book)
    );
    p.trigger = TriggerPolicy {
        guard_steps: 2,
        band: None,
    };
    let v = simulate(&p, &pair(), &path).unwrap();
    assert_eq!(
        v.traders()[0].stage,
        None,
        "one step under maintenance is not two"
    );
    assert_eq!(v.traders()[0].size, 100.0);
}

#[test]
fn a_band_holds_off_a_drift_and_the_reopen_decides() {
    let mut p = params(0.0);
    p.trigger = TriggerPolicy {
        guard_steps: 0,
        band: Some(0.05),
    };
    // Shut at 100; the perp drifts to 94 (outside the 95..105 band) and recovers before the reopen.
    let v = simulate(
        &p,
        &pair(),
        &[open(0, 100.0), shut(1, 94.0), shut(2, 94.0), open(3, 98.0)],
    )
    .unwrap();
    assert_eq!(v.traders()[0].stage, None);
    // The same drift that is still there at the reopen is liquidated then.
    let v = simulate(&p, &pair(), &[open(0, 100.0), shut(1, 94.0), open(2, 94.0)]).unwrap();
    assert_eq!(v.traders()[0].stage, Some(Stage::Book));
}

#[test]
fn no_rule_holds_a_bankrupt_position() {
    let mut p = params(0.0);
    p.trigger = TriggerPolicy {
        guard_steps: 50,
        band: Some(0.05),
    };
    let v = simulate(&p, &pair(), &[open(0, 100.0), shut(1, 85.0)]).unwrap();
    assert_eq!(v.traders()[0].stage, Some(Stage::Adl));
}

#[test]
fn liquidations_in_one_step_share_the_book() {
    let thin = DepthProfile::new([(10.0, 5_000.0), (200.0, 50_000.0)]).unwrap();
    let p = VenueParams::with_defaults(10.0, 0.0, thin.clone(), thin);
    let mut book = pair();
    book.insert(
        1,
        PositionSpec {
            account: "long-2".into(),
            size: 100.0,
            entry: 100.0,
            collateral: 1_000.0,
        },
    );
    book.push(PositionSpec {
        account: "short-2".into(),
        size: -100.0,
        entry: 100.0,
        collateral: 1_000.0,
    });
    let v = simulate(&p, &book, &[open(0, 100.0), open(1, 94.5)]).unwrap();
    let fills: Vec<f64> = v
        .events()
        .iter()
        .filter_map(|e| {
            if let Event::Book { price, .. } = e {
                Some(*price)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(fills.len(), 2);
    assert!(
        fills[1] < fills[0],
        "the second long sells into what the first left: {fills:?}"
    );
}

#[test]
fn large_positions_go_in_slices() {
    let mut p = params(0.0);
    p.partial = Some(Partial {
        above_usd: 5_000.0,
        fraction: 0.2,
    });
    let v = simulate(&p, &pair(), &[open(0, 100.0), open(1, 94.5)]).unwrap();
    let t = &v.traders()[0];
    assert!(
        close_to(t.size, 80.0),
        "one 20% slice per step, then healthy again: {}",
        t.size
    );
}

#[test]
fn a_fill_past_bankruptcy_is_paid_by_the_backstop() {
    let steep = DepthProfile::new([(500.0, 1_000.0), (2_000.0, 20_000.0)]).unwrap();
    let mut p = VenueParams::with_defaults(10.0, 10_000.0, steep.clone(), steep);
    p.max_slippage_bps = 2_000.0;
    let v = simulate(&p, &pair(), &[open(0, 100.0), open(1, 94.5)]).unwrap();
    let paid: f64 = v
        .events()
        .iter()
        .filter_map(|e| {
            if let Event::Insurance { usd, .. } = e {
                Some(*usd)
            } else {
                None
            }
        })
        .sum();
    assert!(paid > 0.0, "the fill went below 90");
    assert_eq!(
        v.traders()[0].cash,
        0.0,
        "the trader loses the margin, not more"
    );
    assert!(v.summary().conservation_error.abs() < 1e-6);
}

#[test]
fn the_backstop_holds_while_shut_and_unwinds_at_the_open() {
    let v = simulate(
        &params(1_000.0),
        &pair(),
        &[open(0, 100.0), shut(1, 85.0), shut(2, 85.0)],
    )
    .unwrap();
    assert!(
        close_to(v.backstop().size, 100.0),
        "held through the closure"
    );
    let v = simulate(
        &params(1_000.0),
        &pair(),
        &[open(0, 100.0), shut(1, 85.0), open(2, 86.0)],
    )
    .unwrap();
    assert!(v.backstop().size < 100.0, "unwinding once open");
    assert!(v.events().iter().any(|e| matches!(e, Event::Unwind { .. })));
}

#[test]
fn bad_inputs_are_refused() {
    let mut p = params(0.0);
    p.maintenance_rate = 0.0;
    assert!(Venue::new(p, &pair(), 100.0).is_err());
    let bad = vec![PositionSpec {
        account: "x".into(),
        size: 0.0,
        entry: 100.0,
        collateral: 1.0,
    }];
    assert!(Venue::new(params(0.0), &bad, 100.0).is_err());
    assert!(simulate(&params(0.0), &pair(), &[]).is_err());
}

/// A book so steep that closing the whole long at 94.5 fills below its bankruptcy price of 90.
fn steep() -> DepthProfile {
    DepthProfile::new([(500.0, 1_000.0), (2_000.0, 20_000.0)]).unwrap()
}

fn with_backstop(capital: f64, backstop: Arc<dyn Backstop>, book: &DepthProfile) -> VenueParams {
    let mut p = VenueParams::with_defaults(10.0, capital, book.clone(), book.clone());
    p.backstop = backstop;
    p.max_slippage_bps = 2_000.0;
    p
}

fn paid(v: &Venue) -> f64 {
    v.events()
        .iter()
        .filter_map(|e| {
            if let Event::Insurance { usd, .. } = e {
                Some(*usd)
            } else {
                None
            }
        })
        .sum()
}

#[test]
fn an_insurance_fund_pays_for_a_close_past_bankruptcy_and_holds_nothing() {
    let v = simulate(
        &with_backstop(1_000.0, Arc::new(InsuranceFund), &deep()),
        &pair(),
        &[open(0, 100.0), open(1, 85.0)],
    )
    .unwrap();
    assert_eq!(
        v.traders()[0].stage,
        Some(Stage::Book),
        "closed in the book, not taken over"
    );
    assert!(
        (500.0..501.0).contains(&paid(&v)),
        "the fund paid the 500 past bankruptcy, plus slippage: {}",
        paid(&v)
    );
    assert_eq!(v.backstop().size, 0.0);
    assert!(
        close_to(v.traders()[1].equity(85.0), 2_500.0),
        "the short keeps its whole profit"
    );
}

#[test]
fn an_insurance_fund_that_cannot_pay_passes_to_adl() {
    let v = simulate(
        &with_backstop(100.0, Arc::new(InsuranceFund), &deep()),
        &pair(),
        &[open(0, 100.0), open(1, 85.0)],
    )
    .unwrap();
    assert_eq!(v.traders()[0].stage, Some(Stage::Adl));
    assert_eq!(paid(&v), 0.0);
}

#[test]
fn with_no_backstop_a_gap_goes_to_adl_whatever_the_capital() {
    let v = simulate(
        &with_backstop(1e9, Arc::new(NoBackstop), &deep()),
        &pair(),
        &[open(0, 100.0), open(1, 85.0)],
    )
    .unwrap();
    assert_eq!(v.traders()[0].stage, Some(Stage::Adl));
}

#[test]
fn the_book_takes_only_what_leaves_a_position_solvent() {
    // Closing it all would fill past bankruptcy, and nobody covers the gap: the book takes part, and the
    // rest waits with its margin intact.
    let v = simulate(
        &with_backstop(0.0, Arc::new(NoBackstop), &steep()),
        &pair(),
        &[open(0, 100.0), open(1, 94.5)],
    )
    .unwrap();
    let t = &v.traders()[0];
    assert!(t.size > 0.0 && t.size < 100.0, "part filled: {}", t.size);
    assert!(t.equity(94.5) >= 0.0);
    assert_eq!((paid(&v), v.summary().adl_notional), (0.0, 0.0));
}

#[test]
fn a_venue_can_plug_in_its_own_backstop() {
    /// Takes positions over only up to a size, and never pays shortfalls.
    #[derive(Debug)]
    struct SmallOnly(f64);
    impl Backstop for SmallOnly {
        fn describe(&self) -> String {
            format!("takes positions up to ${}", self.0)
        }
        fn take_over(&self, offer: &Offer, h: &Holdings) -> bool {
            offer.size.abs() * offer.mark <= self.0 && h.equity() + offer.equity >= 0.0
        }
    }
    let gap = [open(0, 100.0), shut(1, 85.0)];
    let small = simulate(
        &with_backstop(1_000.0, Arc::new(SmallOnly(10_000.0)), &deep()),
        &pair(),
        &gap,
    )
    .unwrap();
    assert_eq!(
        small.traders()[0].stage,
        Some(Stage::Backstop),
        "8,500 of notional is under its limit"
    );
    let big = simulate(
        &with_backstop(1_000.0, Arc::new(SmallOnly(5_000.0)), &deep()),
        &pair(),
        &gap,
    )
    .unwrap();
    assert_eq!(
        big.traders()[0].stage,
        Some(Stage::Adl),
        "over its limit, and it pays no shortfalls"
    );
}

/// Two 10x longs of 100 units at 100: `a` with $1,000 of margin, under maintenance below 94.74; `b` with
/// $1,100, under it below 93.68. A thin book and a 300 bps slippage cap, so closing `a` (about $9,450)
/// walks the bids about 156 bps.
fn cascade(impact: Option<Impact>) -> Venue {
    let thin = DepthProfile::new([(10.0, 1_000.0), (200.0, 12_000.0)]).unwrap();
    let mut p = VenueParams::with_defaults(10.0, 1e6, thin.clone(), thin);
    p.max_slippage_bps = 300.0;
    p.impact = impact;
    let long = |account: &str, collateral: f64| PositionSpec {
        account: account.into(),
        size: 100.0,
        entry: 100.0,
        collateral,
    };
    let path = [open(0, 94.5), open(1, 94.5), open(2, 94.5)];
    simulate(&p, &[long("a", 1_000.0), long("b", 1_100.0)], &path).unwrap()
}

#[test]
fn a_liquidation_pushes_the_mark_by_the_distance_it_walked() {
    let thin = DepthProfile::new([(10.0, 1_000.0), (200.0, 12_000.0)]).unwrap();
    let mut p = VenueParams::with_defaults(10.0, 1e6, thin.clone(), thin.clone());
    p.max_slippage_bps = 300.0;
    p.impact = Some(Impact {
        permanent: 0.5,
        half_life: None,
    });
    let a = PositionSpec {
        account: "a".into(),
        size: 100.0,
        entry: 100.0,
        collateral: 1_000.0,
    };
    let mut v = Venue::new(p, &[a], 94.5).unwrap();
    v.step(open(0, 94.5));
    assert!(
        close_to(v.mark(), 94.5),
        "the first step runs at the path's price"
    );
    assert_eq!(v.traders()[0].size, 0.0, "a closed in full");
    // Half of the distance the close walked the bids stays in the mark.
    let walked = thin.bps_at(100.0 * 94.5) / 1e4;
    assert!(close_to(v.push(), 1.0 - 0.5 * walked));
    v.step(open(1, 94.5));
    assert!(close_to(v.mark(), 94.5 * (1.0 - 0.5 * walked)));
    assert!(close_to(v.summary().max_impact, 0.5 * walked));
}

#[test]
fn without_impact_one_liquidation_stays_one_and_with_it_the_next_follows() {
    let fixed = cascade(None);
    assert_eq!(fixed.traders()[0].stage, Some(Stage::Book));
    assert_eq!(fixed.traders()[1].stage, None, "94.5 is above b's 93.68");
    assert!(close_to(fixed.push(), 1.0));

    let pushed = cascade(Some(Impact {
        permanent: 1.0,
        half_life: None,
    }));
    assert_eq!(pushed.traders()[0].stage, Some(Stage::Book));
    assert!(
        pushed.traders()[1].stage.is_some(),
        "a's fills push the mark under b's maintenance line"
    );
}

#[test]
fn a_push_fades_by_half_each_half_life() {
    let thin = DepthProfile::new([(10.0, 1_000.0), (200.0, 12_000.0)]).unwrap();
    let mut p = VenueParams::with_defaults(10.0, 1e6, thin.clone(), thin);
    p.max_slippage_bps = 300.0;
    p.impact = Some(Impact {
        permanent: 1.0,
        half_life: Some(10),
    });
    let a = PositionSpec {
        account: "a".into(),
        size: 100.0,
        entry: 100.0,
        collateral: 1_000.0,
    };
    let mut v = Venue::new(p, &[a], 94.5).unwrap();
    v.step(open(0, 94.5));
    let after = v.push();
    assert!(after < 1.0, "the close pushed the mark down");
    // Nothing is left to liquidate, so ten milliseconds later only the fade moves it.
    v.step(open(10, 94.5));
    assert!(close_to(v.push().ln(), after.ln() / 2.0));
    v.step(open(30, 94.5));
    assert!(close_to(v.push().ln(), after.ln() / 8.0));
}
