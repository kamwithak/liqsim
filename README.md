# liqsim

Simulates how a perp venue liquidates positions while the underlying market is closed.

Stock perps trade all weekend. The stocks don't. Over the weekend the perp moves on its own thin order book,
and on Monday the real price arrives as a gap. liqsim answers two questions about that:

1. How much backstop does a venue need, and of what kind? `liqsim stress` runs weekend shocks through the
   venue's liquidation process and finds the smallest backstop that avoids auto-deleveraging, for a vault,
   an insurance fund or none.
2. Would a different rule have helped? `liqsim replay` re-runs liquidations that really happened under a
   rule the venue could use while the market is closed.

```sh
cargo run --release -- stress --scenario examples/backstop/scenario.toml
```

## Sizing a backstop

The example is a stock perp with $5M of open interest on each side, 20x maximum leverage, a $50k vault, and
the order-book depth of a typical Hyperliquid stock perp. Half of each move happens over the weekend and the
rest is Monday's gap.

| Weekend move | Accounts liquidated | Deficit | Backstop needed |
|---|---:|---:|---:|
| −5% | 45 | $1 | $1 |
| −10% | 120 | $3.0k | $3.0k |
| −15% | 120 | $46.7k | $46.7k |
| −20% | 210 | $16.0k | $16.0k |
| −30% | 210 | $106.9k | $106.9k |

The deficit is how far below zero positions were when they were liquidated. Someone has to cover it, so the
backstop needed is the same number.

A 15% move needs more backstop than a 20% one. At 20%, the weekend drift pushes the 10x positions past their
liquidation price while there is still margin to close them in the book. At 15%, the drift stops just short,
and Monday's gap takes 45 of them through bankruptcy at once.

At −30% the $50k vault runs out. Auto-deleveraging then closes 11 bankrupt accounts against 87 profitable
ones, which lose $57.8k between them.

Every input except the depth is an assumption. Put in your own in
[`scenario.toml`](examples/backstop/scenario.toml), or pass your real positions as a CSV. To see every
liquidation in one shock:

```sh
cargo run --release -- venue --scenario examples/backstop/scenario.toml --move=-0.3 --events events.csv
```

## Which backstop

`--backstop` runs the same scenario with another design:

| Design | −15% | −30% |
|---|---|---|
| Vault: takes positions over (Hyperliquid) | $46.7k avoids ADL | $106.9k avoids ADL |
| Insurance fund: pays shortfalls, holds nothing (Binance, Bybit) | 46 accounts deleveraged; no capital avoids it | 99; no capital avoids it |
| None | 120 accounts deleveraged | 120 |

An insurance fund can't stop the gap reaching ADL, however much money it has. Every bankrupt position still
has to close in the order book, and at Monday's gap the book can't take them all. A vault can, because it
takes positions off the book. What the insurance fund lacks is depth, not capital.

```sh
cargo run --release -- stress --scenario examples/backstop/scenario.toml --backstop insurance-fund
```

## How liquidation works

A position below maintenance margin goes through these steps in order:

1. Order book. The position is sold into the book, in slices if it is large. A fill never leaves a
   position bankrupt: a close past the bankruptcy price goes ahead only if the backstop pays the difference,
   and otherwise the book takes as much as leaves the position solvent.
2. Backstop. Below two thirds of maintenance margin (Hyperliquid's rule), or if the book can't take it, the
   position is offered to the backstop. Its policy decides whether to take it over.
3. Auto-deleveraging (ADL). A bankrupt position that nothing else takes is closed against the most profitable
   traders on the other side, at its bankruptcy price.
4. Forced. Anything left goes to the backstop anyway. If that puts it below zero, the shortfall is bad debt.

The tests check, across hundreds of thousands of random cases and every backstop design, that money is never
created or lost, no trader ends below zero, and the same inputs always give the same result.
[`docs/model.md`](docs/model.md) has the exact rules.

## Your own backstop

A backstop is a Rust trait with three decisions, each of which defaults to no:

- `take_over`: take this position, with whatever margin it has left?
- `covers`: pay this shortfall so the position can close in the book?
- `unwind`: how much inventory to sell into the book this step?

The engine keeps the backstop's cash and inventory and makes every transfer, so a policy only decides and
can't break the accounting. [`custom_backstop.rs`](crates/liqsim-core/examples/custom_backstop.rs) writes
one (it takes small positions over and insures the rest) and compares it with the built-in designs:

```sh
cargo run --release --example custom_backstop
```

## When liquidations move the price

By default the price path is the mark, whatever is sold into the book. With `[impact]` in the scenario,
liquidation orders and the backstop's unwind move the mark too: `permanent` is the share of the distance
they walk the book that stays in the price, and `half_life_minutes` is how fast that fades. In a thin book
one liquidation's fills can then push the next position under maintenance.

On the example with half of it staying and a one-hour half-life, a −15% weekend still needs $46.7k of
backstop to stay clear of ADL, but that vault now ends $3.5k short. The selling pushes the mark down against
the inventory it still holds.

## Fitting the book

A synthetic book needs a leverage mix, and venues don't publish one. `liqsim calibrate` fits it to
liquidations that happened. For each weekend it takes the real price path, the open interest when it began
and the notional liquidated along it. It tries every lookback and every pair of leverage mixes, one for the
longs and one for the shorts, and ranks them by how close the simulated liquidations come to what was
observed.

The books it tries are history books. Each position opens at the price of its time over the lookback, and
only those the price since hasn't liquidated are kept. That's what puts positions near their liquidation
price: a book opened along a falling price holds longs entered above the mark, some with little margin left.

On trade.xyz's NVDA perp, over the four weekends from September to November with the most liquidations,
the best history book is typically within 1.33x of what was liquidated, and still 1.33x when each weekend
is predicted by the fit to the other three. Books opened within a few percent of Friday's price do no better
than 3.8x with one mix for both sides, and 1.9x with one for each. Only one of those weekends went up, so
the fit can't tell 1x shorts from 1-2x, and `calibrate` says so when candidates tie.

The example is a made-up market whose liquidations come from a known book. `calibrate` finds it, and prints
it as a `[book]` to paste into a scenario:

```sh
cargo run --release -- calibrate --config examples/calibrate/calibrate.toml
```

## Replaying real liquidations

On Hyperliquid's US stock perps (trade.xyz, Paragon and Entropy) from September to November 2026, 48% of
the weekend liquidation dollars we could check happened at prices the stock never traded at between Friday's
close and 10:30 on Monday.

`liqsim replay` re-ran all 5,669 weekend liquidations ($50.1M) under two rules for when the market is closed:

- Guard: only liquidate if the price stays past the liquidation price for N minutes.
- Band: the price used for liquidations can't move more than a set percentage from Friday's close.

| Rule | Avoided, stock never reached the price | Avoided, stock did reach it | Extra loss for the venue |
|---|---:|---:|---:|
| Guard, 60 min | 51% | 4% | ~$0 |
| Band, 10% | 25% | 0% | $41 |
| Both | 76% | 5% | ~$0 |

The guard catches short spikes. The band catches slow drifts, like MSTR's perp following bitcoin on the
Nov 16 weekend while the stock stayed put. Both rules stop when the stock's premarket opens.

The data isn't included because the providers' terms don't allow it, but the engine reproduces these numbers
exactly. To try `replay` on a small made-up weekend:

```sh
cargo run --release -- replay --events examples/weekend/events.csv --candles examples/weekend/candles.csv \
  --markets examples/weekend/markets.csv --rule guard:30 --rule band:0.10 --rule guard:30+band:0.10
```

## Fetching Hyperliquid data

`liqsim fetch` pulls one Hyperliquid market from its public API, which needs no key. Markets are named as
Hyperliquid names them: `BTC`, or `xyz:NVDA` for a HIP-3 market.

```sh
cargo run --release -- fetch scenario --coin xyz:NVDA --out nvda.toml
cargo run --release -- stress --scenario nvda.toml
```

- `fetch scenario` writes the market's mark, maximum leverage and open interest, and its depth measured from
  five order-book snapshots. Hyperliquid's open interest counts both sides, so the scenario's is half of it.
  Accounts, leverage mix, backstop and shock are the example's, marked as assumptions. One measurement is one
  session: measure again in the other and replace that curve.
- `fetch path --session us-equity` writes a mark path for a scenario's `path`, shut outside 09:30–16:00 New
  York time on weekdays. Exchange holidays are not modelled. The same file serves as a history book's
  `history`.
- `fetch candles` and `fetch markets` write `candles.csv` and `markets.csv` for `replay`.

Hyperliquid keeps only about the latest 5000 candles of each interval: three and a half days of 1-minute
candles, 208 days of hourly ones.

## Assumptions

- Maintenance margin is half the initial margin at maximum leverage, as on Hyperliquid.
- Forced selling moves the price only with `[impact]`, and then by a fixed share of the depth it walks; the
  share is an assumption. Funding isn't modelled. Each position has its own margin; there is no
  cross-margining yet.
- Depth is the median of 130 Hyperliquid stock perps, recorded every minute on Dec 1–2, 2026. The closed-hours
  figures are from weeknights. Weekend books are probably thinner, which would push more onto the backstop.
- `replay` uses candle prices in place of the venue's mark price. They were 0.5–1.1% apart when
  liquidations happened.

## Inputs

`stress` and `venue` take one TOML file. [`examples/backstop/scenario.toml`](examples/backstop/scenario.toml)
explains every field. In place of a shock, `path = "path.csv"` runs a real price path, `time,mark,closed`. A
history book reads `history = "history.csv"`, `time,mark`. `calibrate` takes a file like
[`examples/calibrate/calibrate.toml`](examples/calibrate/calibrate.toml).

`replay` takes three CSV files, with times like `2026-11-14T22:12:21Z`:

- `events.csv`: `market,time,side,size,notional,trigger,fill,shut,resume,end,verdict`. `trigger` is the price
  that set off the liquidation. `shut`, `resume` and `end` are when the market closed, when it reopens, and
  when to stop. `verdict` is `reached`, `unreached` or empty.
- `candles.csv`: `market,interval,open_time,close`.
- `markets.csv`: `market,max_leverage`.

For a Hyperliquid market, [`liqsim fetch`](#fetching-hyperliquid-data) writes the scenario, a path or
history, `candles.csv` and `markets.csv`. Liquidation events have to come from elsewhere.

## Development

```sh
cargo test
cargo clippy --all-targets -- -D warnings
PROPTEST_CASES=100000 cargo test --release   # longer random testing
```

`liqsim-core` is the engine, with no dependencies: `venue` for the liquidation engine, `stress` and the
synthetic books, and `replay` for replays. `liqsim-cli` is the `liqsim` command, and a library that reads
its input files; `fetch` is the only part of it that uses the network.
[liqsim-agent](https://github.com/kamwithak/liqsim-agent) builds on both: it lets a script or a language
model propose closed-hours rules and backstop top-ups, and approves only those within the venue's limits.

## Next

- Cross-margining. One account's margin covers several markets, and stock perps gap together on Monday, so
  this needs several markets in one run.
- Fit the impact share, and enter positions in step with open interest rather than evenly over the lookback.

## License

MIT
