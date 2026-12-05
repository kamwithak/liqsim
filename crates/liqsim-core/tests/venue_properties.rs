//! What must hold after every step, on random books, paths and engine settings.
#![allow(clippy::cast_possible_wrap)] // tick indices here are tiny

use std::sync::Arc;

use liqsim_core::venue::{
    Backstop, DepthProfile, Impact, InsuranceFund, NoBackstop, Partial, PositionSpec, Tick,
    TriggerPolicy, Vault, Venue, VenueParams,
};
use proptest::prelude::*;

fn book() -> impl Strategy<Value = Vec<PositionSpec>> {
    prop::collection::vec(
        (1.0..200.0f64, any::<bool>(), 80.0..120.0f64, 1.0..25.0f64),
        1..24,
    )
    .prop_map(|v| {
        v.into_iter()
            .enumerate()
            .map(|(i, (size, long, entry, lev))| PositionSpec {
                account: format!("t{i}"),
                size: if long { size } else { -size },
                entry,
                collateral: size * entry / lev,
            })
            .collect()
    })
}

fn path() -> impl Strategy<Value = Vec<Tick>> {
    prop::collection::vec((60.0..140.0f64, any::<bool>()), 1..40).prop_map(|v| {
        v.into_iter()
            .enumerate()
            .map(|(i, (mark, closed))| Tick {
                time: i as i64,
                mark,
                closed,
            })
            .collect()
    })
}

fn backstop() -> impl Strategy<Value = Arc<dyn Backstop>> {
    prop_oneof![
        (prop_oneof![Just(f64::INFINITY), 0.0..20_000.0f64], 0.05..1.0f64, 5.0..200.0f64, any::<bool>()).prop_map(
            |(max_inventory_usd, unwind_participation, unwind_max_bps, unwind_when_closed)| -> Arc<dyn Backstop> {
                Arc::new(Vault { max_inventory_usd, unwind_participation, unwind_max_bps, unwind_when_closed })
            }
        ),
        Just(Arc::new(InsuranceFund) as Arc<dyn Backstop>),
        Just(Arc::new(NoBackstop) as Arc<dyn Backstop>),
    ]
}

prop_compose! {
    fn params()(
        max_lev in 2.0..30.0f64,
        capital in prop_oneof![Just(0.0), 0.0..50_000.0f64],
        backstop in backstop(),
        adl in any::<bool>(),
        guard in 0u32..4,
        band in prop::option::of(0.02..0.3f64),
        partial in prop::option::of((0.0..5_000.0f64, 0.05..1.0f64)),
        fee in 0.0..0.01f64,
        depth in 100.0..1e6f64,
        impact in impact(),
    ) -> VenueParams {
        let open = DepthProfile::new([(10.0, depth), (100.0, depth * 5.0)]).unwrap();
        let mut p = VenueParams::with_defaults(max_lev, capital, open.clone(), open.scaled(0.3));
        p.backstop = backstop;
        p.adl = adl;
        p.trigger = TriggerPolicy { guard_steps: guard, band };
        p.partial = partial.map(|(above_usd, fraction)| Partial { above_usd, fraction });
        p.liquidation_fee_rate = fee;
        p.impact = impact;
        p
    }
}

fn impact() -> impl Strategy<Value = Option<Impact>> {
    prop::option::of((0.0..=1.0f64, prop::option::of(1i64..20)).prop_map(
        |(permanent, half_life)| Impact {
            permanent,
            half_life,
        },
    ))
}

proptest! {
    // 512 cases by default; PROPTEST_CASES raises it for a longer search.
    #![proptest_config(ProptestConfig::with_cases(std::env::var("PROPTEST_CASES").ok().and_then(|c| c.parse().ok()).unwrap_or(512)))]

    #[test]
    fn money_is_conserved_and_no_trader_ends_a_step_below_zero(p in params(), positions in book(), ticks in path()) {
        let mut v = Venue::new(p, &positions, ticks[0].mark).unwrap();
        let start = v.total_cash();
        let scale = 1.0 + positions.iter().map(|q| q.size.abs() * q.entry).sum::<f64>();
        for &t in &ticks {
            v.step(t);
            prop_assert!((v.total_cash() - start).abs() <= 1e-9 * scale, "cash created or destroyed");
            prop_assert!(v.net_size().abs() <= 1e-9 * scale, "longs and shorts out of balance");
            let mark = v.mark();
            for tr in v.traders() {
                prop_assert!(tr.equity(mark) >= -1e-9 * scale, "{} left at {} equity", tr.account, tr.equity(mark));
            }
        }
    }

    #[test]
    fn the_same_inputs_give_the_same_run(p in params(), positions in book(), ticks in path()) {
        let run = || {
            let mut v = Venue::new(p.clone(), &positions, ticks[0].mark).unwrap();
            for &t in &ticks { v.step(t); }
            (v.summary(), v.events().to_vec())
        };
        prop_assert_eq!(run(), run());
    }

    /// ADL itself is not monotone in capital: a bigger backstop can spend itself on an early deficit and
    /// leave a later, larger position to ADL. What [`min_backstop_capital`] needs is weaker, and is this: a
    /// capital that sends nothing to ADL or a forced takeover stays clean with more.
    #[test]
    fn a_clean_backstop_stays_clean_with_more_capital(
        positions in book(), ticks in path(), policy in backstop(), capital in 0.0..20_000.0f64, extra in 0.0..20_000.0f64,
        impact in impact(),
    ) {
        let open = DepthProfile::new([(10.0, 1e5), (100.0, 5e5)]).unwrap();
        let clean = |c: f64| {
            let mut p = VenueParams::with_defaults(10.0, c, open.clone(), open.scaled(0.3));
            p.backstop = policy.clone();
            p.impact = impact;
            let mut v = Venue::new(p, &positions, ticks[0].mark).unwrap();
            for &t in &ticks { v.step(t); }
            let s = v.summary();
            s.adl_notional == 0.0 && s.forced == 0
        };
        prop_assert!(!clean(capital) || clean(capital + extra));
    }
}
