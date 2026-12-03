//! Properties every rule must keep, on random price paths.
#![allow(clippy::cast_possible_wrap)] // candle counts here are tiny

use liqsim_core::Millis;
use liqsim_core::replay::{Fate, Liquidation, Rule, Side, Window, replay, score};
use proptest::prelude::*;

const STEP: Millis = 15 * 60_000;

fn liquidation(side: Side, trigger: f64, n: usize, resume_at: usize) -> Liquidation {
    Liquidation {
        market: "P".into(),
        time: 0,
        side,
        size: 1.0,
        notional: trigger,
        trigger,
        fill: trigger,
        window: Window {
            shut: 0,
            resume: resume_at as Millis * STEP,
            end: n as Millis * STEP,
        },
        verdict: None,
    }
}

fn path(prices: &[f64]) -> Vec<(Millis, f64)> {
    prices
        .iter()
        .enumerate()
        .map(|(i, &p)| ((i as Millis + 1) * STEP, p))
        .collect()
}

fn side() -> impl Strategy<Value = Side> {
    prop_oneof![Just(Side::Long), Just(Side::Short)]
}

proptest! {
    #[test]
    fn baseline_is_what_happened(prices in prop::collection::vec(50.0..150.0f64, 1..60), s in side()) {
        let liq = liquidation(s, 100.0, prices.len(), prices.len() / 2);
        let exec = replay(&liq, &path(&prices), 100.0, Rule::Baseline, STEP).unwrap();
        prop_assert_eq!(exec, Some((liq.time, liq.fill)));
        let o = score(&liq, exec, *prices.last().unwrap(), 0.05);
        prop_assert_eq!((o.trader, o.venue), (0.0, 0.0));
    }

    #[test]
    fn a_longer_guard_never_liquidates_sooner(
        prices in prop::collection::vec(80.0..120.0f64, 1..80), s in side(), k in 1u32..4, extra in 1u32..4, resume in 0usize..80,
    ) {
        let liq = liquidation(s, 100.0, prices.len(), resume.min(prices.len()));
        let p = path(&prices);
        let when = |m| replay(&liq, &p, 100.0, Rule::Guard { minutes: m }, STEP).unwrap().map_or(Millis::MAX, |(t, _)| t);
        prop_assert!(when(15 * (k + extra)) >= when(15 * k));
    }

    #[test]
    fn a_survivor_never_sat_past_its_trigger_after_resume(
        prices in prop::collection::vec(80.0..120.0f64, 1..80), s in side(), resume in 0usize..80, width in 0.01..0.3f64,
    ) {
        let liq = liquidation(s, 100.0, prices.len(), resume.min(prices.len()));
        let p = path(&prices);
        for rule in [Rule::Guard { minutes: 30 }, Rule::Band { width }, Rule::GuardAndBand { minutes: 30, width }] {
            if replay(&liq, &p, 100.0, rule, STEP).unwrap().is_none() {
                for &(t, q) in &p {
                    prop_assert!(t < liq.window.resume || !s.is_past(q, liq.trigger), "{rule} kept a position past its trigger");
                }
            }
        }
    }

    #[test]
    fn the_trader_never_loses_past_bankruptcy(
        prices in prop::collection::vec(50.0..150.0f64, 1..60), s in side(), maint in 0.005..0.2f64,
    ) {
        let liq = liquidation(s, 100.0, prices.len(), prices.len() / 2);
        let p = path(&prices);
        for rule in [Rule::Guard { minutes: 15 }, Rule::Band { width: 0.1 }] {
            let exec = replay(&liq, &p, 100.0, rule, STEP).unwrap();
            let o = score(&liq, exec, *prices.last().unwrap(), maint);
            if o.fate != Fate::Survived {
                prop_assert!(o.trader >= -liq.size * 100.0 * maint - 1e-9, "a trader lost more than the maintenance margin");
                prop_assert!(o.venue >= 0.0);
            }
        }
    }
}

#[test]
fn a_guard_finer_than_the_candles_is_refused() {
    let liq = liquidation(Side::Long, 100.0, 4, 2);
    let err = replay(
        &liq,
        &path(&[99.0; 4]),
        100.0,
        Rule::Guard { minutes: 10 },
        STEP,
    )
    .unwrap_err();
    assert!(err.to_string().contains("10-minute guard"));
}
