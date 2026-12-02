# liqsim

A liquidation-engine simulator for perp venues whose underlying market closes.

Stock perps trade all weekend; the stocks don't. From Friday's close to Monday's premarket the venue's own
book is the only price there is, liquidations fire on it, and on Monday the real price arrives as a gap.
liqsim does two things with that:

- **`stress` and `venue`** run a venue's whole liquidation waterfall (the book, then the backstop, then
  auto-deleveraging) through a weekend shock, and find the backstop capital each shock needs before it
  reaches ADL. This is for a venue sizing its backstop before launch.
- **`replay`** takes liquidations that actually happened and replays each one under a rule the venue could
  have run while the stock was shut. On Hyperliquid's US stock perps it found that two simple rules would
  have spared three quarters of the weekend liquidations at prices the stock never traded at.

## Before launch: how big a backstop?

`liqsim stress` on the example scenario: a stock perp with $5M of open interest a side and 20x maximum
leverage, 600 accounts, the depth of the median Hyperliquid stock perp, a $50k backstop, and a weekend that
moves the price half the way while the stock is shut and gaps the rest at the reopen.

```
    move  accounts  liquidated   book  backstop    ADL  forced   deficit  deleveraged  ADL haircut  bad debt      backstop needed
     -5%        45     $626.4k    12%       88%     0%      0%        $1            0           $0        $0      $1 (0.0% of OI)
    -10%       120      $1.70M    32%       68%     0%      0%     $3.0k            0           $0        $0   $3.0k (0.1% of OI)
    -15%       120      $1.65M    44%       56%     0%      0%    $46.7k            0           $0        $0  $46.7k (0.9% of OI)
    -20%       210      $2.60M    59%       41%     0%      0%    $16.0k            0           $0        $0  $16.0k (0.3% of OI)
    -30%       210      $2.50M    69%       14%    17%      0%   $106.9k           87       $57.8k        $0 $106.9k (2.2% of OI)
```

The *deficit* is equity already below zero when a position is liquidated: someone has to absorb it, and the
backstop needed is the least capital that absorbs it without passing any to ADL. Two things stand out:

- **The worst weekend is not the biggest one.** A 15% move needs nearly three times the backstop of a 20%
  move. At 20%, the weekend drift alone takes the 10x positions past their liquidation price while the book
  can still close them. At 15%, the drift ends just short of it, and Monday's gap takes all 45 of them
  straight through bankruptcy at once. Where leverage sits at the reopen matters more than how far the price
  moves.
- **Past the backstop, profitable traders pay.** At 30% the $50k backstop runs dry and ADL closes 11
  bankrupt accounts against 87 profitable ones, at the bankrupt accounts' bankruptcy price: $57.8k taken from
  traders who did nothing wrong. $107k of backstop would have kept them whole.

Every number in the scenario except the depth is an assumption. Replace them with the venue's own: leverage
limits, the leverage mix of its book (or its actual positions as a CSV), its depth, its backstop rules.

```sh
cargo run --release -- stress --scenario examples/backstop/scenario.toml
cargo run --release -- venue  --scenario examples/backstop/scenario.toml --move=-0.3 --events events.csv
```

### The waterfall

Each step, every position under maintenance margin is liquidated, most distressed first:

1. **Book.** The position is closed into resting depth, in slices if it is large. Fills walk down the depth
   curve, and depth one liquidation takes is gone for the next in the same step. A fill past the trader's
   bankruptcy price is paid by the backstop, acting as the insurance fund.
2. **Backstop.** Once equity is below two thirds of maintenance margin (Hyperliquid's documented rule), or the
   book could not fill, the backstop takes the position over with whatever equity is left, if that keeps it
   within its inventory cap and solvent. It unwinds into the book, at the open or straight away.
3. **ADL.** A bankrupt position the backstop cannot take is closed against opposite traders at its bankruptcy
   price, ranked by profit × leverage (the ranking Binance and Bybit publish). No counterparty is taken below
   zero equity.
4. **Last resort.** What is left goes to the backstop anyway. If that sinks it, the shortfall is bad debt.

While the underlying is shut a guard or a band (below) can delay step 1. A position whose equity is gone is
liquidated at once whatever they say: the delay only ever covers the margin a trader still has.

What always holds, checked on hundreds of thousands of random books, paths and settings: money is neither
created nor destroyed, longs always equal shorts, no trader ends a step below zero, ADL never makes a
counterparty insolvent, the same inputs give the same run, and a backstop big enough to keep a shock from ADL
stays big enough with more capital.

## What happened on Hyperliquid: `replay`

On Hyperliquid's US stock perps between Sep 1 and Nov 30 2026, **48% of the weekend liquidation dollars that
could be tested hit at prices the stock never traded at** between Friday's close and 10:30 Monday.

Every weekend and holiday liquidation on the US stock perps of trade.xyz, Paragon and Entropy (Hyperliquid
HIP-3) was replayed on hourly candles: 5,669 liquidations, $50.1M of notional. *Unreached* means the stock
itself never traded at the liquidation's trigger, judged against its pre- and post-market prices from
Friday's close to 10:30 Monday ($21.6M); *reached* means it did ($23.3M). The other $5.2M are index perps,
which have no closed-hours index price to test against.

| Rule | Unreached spared | Reached spared | Traders keep | Extra venue loss |
|---|---:|---:|---:|---:|
| guard 60 min | 51% | 4% | $869k | ≈ $0 (worst single: $2) |
| band 10% | 25% | 0% | $435k | $41 (worst single: $29) |
| **guard 60 min + band 10%** | **76%** | **5%** | **$1.35M** | **≈ $0 (worst single: $29)** |

On 15-minute candles, which reach back to the Oct 19 weekend ($36.9M), a 30-minute guard with a 10% band
spares 72% of the unreached liquidations and none of the reached ones. The data behind this table is not in
the repository, since the providers' terms bar redistributing it; the engine reproduces it exactly from the
same inputs.

### The two rules

Both apply only while the underlying is shut, and stop when it trades again (for US stocks, 4:00 New York
premarket).

- **Guard.** Liquidate only once the price has stayed past the trigger for N minutes. A wick that comes back
  inside the window liquidates no one.
- **Band.** The price that triggers liquidations cannot leave ±b of the perp's own price at the close. A
  liquidation whose trigger lies outside the band waits for the underlying to open.

They catch different failures. The guard catches spikes on a thin book. The band catches drift: on the Nov 16
weekend MSTR's perp sat past its longs' triggers for hours, following bitcoin, while the stock never went
there. No guard helps with that; a 10% band spares about $5M of it.

```sh
cargo run --release -- replay \
  --events examples/weekend/events.csv \
  --candles examples/weekend/candles.csv \
  --markets examples/weekend/markets.csv \
  --rule baseline --rule guard:30 --rule band:0.10 --rule guard:30+band:0.10
```

The example is a made-up weekend with three perps, written by
[`examples/weekend/generate.py`](examples/weekend/generate.py): `WICK` dips for one candle (the guard spares
it), `DRIFT` drifts 13% and comes back (the band spares it), and `REAL` falls on news and opens lower (both
still liquidate it, and the band's delay costs the venue $7.9k).

## What it rests on

- **Maintenance margin** is half the initial margin at the market's maximum leverage, Hyperliquid's rule for
  its own perps. A venue can set its own; the deficit depends on it.
- **The mark is an input.** Liquidations move fills, not the mark: there is no feedback from forced selling
  to the price in this version, so a cascade's effect on the mark is not modelled. Funding is not modelled.
- **Margin is isolated.** Each position stands alone; cross-margined accounts are not modelled yet.
- **Depth.** The example's depth is the median of 130 Hyperliquid US stock perps, one side, recorded every
  minute on Dec 1–2 2026. Its closed-hours profile is weeknight hours; weekend books are likely thinner, which
  would push more to the backstop.
- **The synthetic book** spreads open interest over accounts by 1/rank and deals the leverage mix across
  them. A venue's real positions are better: pass them as `positions.csv` (`account,size,entry,collateral`).
- **Replay** checks the trigger on candle closes, so a cross that reverses inside one candle is not seen, and
  uses candle prices where the venue would use its mark (a median 0.5–1.1% apart at the moment of each
  liquidation). A band holds positions that should go: on the weekends with liquidations the median stock
  moved 3.4%, and 11% moved more than 10%.

[`docs/model.md`](docs/model.md) defines every step precisely.

## Inputs

**A venue scenario** is one TOML file; [`examples/backstop/scenario.toml`](examples/backstop/scenario.toml)
documents every key. It sets the market (mark, maximum leverage), the liquidation engine (backstop trigger,
slippage cap, fee, slicing), closed-hours rules (guard, band), the backstop (capital, inventory cap, unwind),
ADL on or off, depth while open and shut, the book (a positions CSV, or open interest, accounts and a leverage
mix), and the shock (size, the share of it while shut, the length of the closure) or a mark path CSV
(`time,mark,closed`).

**Replay** takes three CSVs, times in RFC 3339 UTC:

| File | Columns |
|---|---|
| `events.csv` | `market,time,side,size,notional,trigger,fill,shut,resume,end,verdict`: one row per liquidation; `trigger` is the mark that fired it, `shut`/`resume`/`end` the closure, `verdict` `reached`, `unreached` or empty |
| `candles.csv` | `market,interval,open_time,close`; Hyperliquid's `candleSnapshot` serves the last 5,000 per interval without a key |
| `markets.csv` | `market,max_leverage`; a missing market takes `--default-leverage` (10) |

## Layout

| Crate | What it is |
|---|---|
| [`liqsim-core`](crates/liqsim-core) | The engine, with no dependencies and no I/O. `venue` is the waterfall and the stress tools; the crate root is the replay. |
| [`liqsim-cli`](crates/liqsim-cli) | The `liqsim` binary: `stress`, `venue` and `replay`. |

```sh
cargo test                                   # unit, scenario, end-to-end and property tests
PROPTEST_CASES=100000 cargo test --release   # a longer property search
cargo clippy --all-targets -- -D warnings
```

## Roadmap

- **Calibration.** Fit the book's leverage mix to a venue's real open interest and its recorded liquidations,
  so a stress run starts from the book the venue actually has.
- **Price impact and cross margin.** Let forced selling move the mark, and margin accounts across markets.
- **Fetchers** for Hyperliquid candles, leverage and open interest, which are public, and for liquidations
  with your own data-provider key.
- **A risk agent with hard limits.** An agent that watches positions and proposes changes (a guard, a band, a
  weekend margin step-up, a backstop top-up), behind a policy layer in Rust it cannot override: no
  liquidation delayed past bankruptcy, bounded margin changes, a rate limit. Scored against the static rules
  on every closure.

## License

MIT
