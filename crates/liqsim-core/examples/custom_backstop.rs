//! A venue plugs in its own backstop and compares it with the built-in designs on one weekend.
//!
//!     cargo run --release --example custom_backstop
//!
//! The custom design takes small positions over, like a vault, and only pays shortfalls on large ones,
//! like an insurance fund, so a gap never leaves it holding a large position.

use std::sync::Arc;

use liqsim_core::venue::{
    Backstop, BookSpec, DepthProfile, Entries, Holdings, InsuranceFund, NoBackstop, Offer, Shock,
    Vault, VenueParams, min_backstop_capital, simulate, synthetic_book, weekend_path,
};

/// Takes positions over up to `max_position_usd` each; pays shortfalls on the rest.
#[derive(Debug)]
struct SmallTakeovers {
    max_position_usd: f64,
}

impl Backstop for SmallTakeovers {
    fn describe(&self) -> String {
        format!(
            "takes positions up to ${:.0}k, insures the rest",
            self.max_position_usd / 1e3
        )
    }

    fn take_over(&self, offer: &Offer, holdings: &Holdings) -> bool {
        offer.size.abs() * offer.mark <= self.max_position_usd
            && holdings.equity() + offer.equity >= 0.0
    }

    fn covers(&self, shortfall: f64, holdings: &Holdings) -> bool {
        holdings.equity() >= shortfall
    }

    fn unwind(
        &self,
        holdings: &Holdings,
        closed: bool,
        book: &DepthProfile,
    ) -> Option<liqsim_core::venue::Unwind> {
        Vault::default().unwind(holdings, closed, book)
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The example scenario's market: 20x, $5M a side, the median Hyperliquid stock perp's depth.
    let open = DepthProfile::new([
        (10.0, 23_800.0),
        (25.0, 45_800.0),
        (50.0, 188_400.0),
        (100.0, 331_800.0),
    ])?;
    let closed = DepthProfile::new([
        (10.0, 14_300.0),
        (25.0, 28_200.0),
        (50.0, 96_900.0),
        (100.0, 204_100.0),
    ])?;
    let base = VenueParams::with_defaults(20.0, 50_000.0, open, closed);
    let mix = vec![(2.0, 0.30), (5.0, 0.30), (10.0, 0.25), (20.0, 0.15)];
    let book = BookSpec {
        open_interest_usd: 5e6,
        long_accounts: 300,
        short_accounts: 300,
        long_leverage: mix.clone(),
        short_leverage: mix,
        entries: Entries::Spread(0.01),
        mark: 100.0,
    };
    let positions = synthetic_book(&book, base.maintenance_rate)?;
    let shock = Shock {
        total_move: -0.3,
        during_closure: 0.5,
        step: 300_000,
        open_before: 12,
        closed: 786,
        open_after: 12,
    };
    let path = weekend_path(100.0, &shock);

    let designs: [Arc<dyn Backstop>; 4] = [
        Arc::new(Vault::default()),
        Arc::new(InsuranceFund),
        Arc::new(SmallTakeovers {
            max_position_usd: 25_000.0,
        }),
        Arc::new(NoBackstop),
    ];
    println!("A -30% weekend, $50k of backstop capital.\n");
    println!(
        "  {:<45} {:>9} {:>12} {:>16}",
        "backstop", "ADL", "ADL haircut", "capital needed"
    );
    for design in designs {
        let params = VenueParams {
            backstop: design,
            ..base.clone()
        };
        let s = simulate(&params, &positions, &path)?.summary();
        let needed = min_backstop_capital(&params, &positions, &path, 1e7)?.map_or_else(
            || "none up to $10M".to_string(),
            |c| format!("${:.1}k", c / 1e3),
        );
        println!(
            "  {:<45} {:>8.0}k {:>11.1}k {:>16}",
            params.backstop.describe(),
            s.adl_notional / 1e3,
            s.adl_haircut / 1e3,
            needed
        );
    }
    Ok(())
}
