# liqsim

Replay perp liquidations under the rules a venue could run while the underlying market is shut.

Stock perps trade all weekend; the stocks don't. From Friday's close to Monday's premarket the venue's own
book is the only price there is, and liquidations fire on it. On Hyperliquid's US stock perps between
Sep 1 and Nov 30 2026, **48% of the weekend liquidation dollars that could be tested hit at prices the
stock never traded at** between Friday's close and 10:30 Monday.

liqsim takes liquidations that happened, replays each one on the perp's price path under a different rule,
and scores it: did the position survive, what did the trader keep, and what extra loss did the venue
absorb past the position's bankruptcy price.

## The result

Every weekend and holiday liquidation on the US stock perps of trade.xyz, Paragon and Entropy (Hyperliquid
HIP-3), Sep 1 → Nov 30 2026: 5,669 liquidations, $50.1M of notional, replayed on hourly candles.
*Unreached* means the stock itself never traded at the liquidation's trigger, judged against its pre- and
post-market prices from Friday's close to 10:30 Monday ($21.6M); *reached* means it did ($23.3M). The other
$5.2M are index perps, which have no closed-hours index price to test against.

| Rule | Unreached spared | Reached spared | Traders keep | Extra venue loss |
|---|---:|---:|---:|---:|
| guard 60 min | 51% | 4% | $869k | ≈ $0 (worst single: $2) |
| band 10% | 25% | 0% | $435k | $41 (worst single: $29) |
| **guard 60 min + band 10%** | **76%** | **5%** | **$1.35M** | **≈ $0 (worst single: $29)** |

On 15-minute candles, which reach back to the Oct 19 weekend ($36.9M), a 30-minute guard with a 10% band
spares 72% of the unreached liquidations and none of the reached ones.

The data behind this table is not in the repository: the providers' terms bar redistributing it. The
engine reproduces it exactly from the same inputs.

### The two rules

Both apply only while the underlying is shut, and stop when it trades again (for US stocks, 4:00 New York
premarket). After that, every rule liquidates on the first price past the trigger.

- **Guard.** Liquidate only once the price has stayed past the trigger for N minutes. A wick that comes back
  inside the window liquidates no one.
- **Band.** The price that triggers liquidations cannot leave ±b of the perp's own price at the close. A
  liquidation whose trigger lies outside the band waits for the underlying to open.

They catch different failures, which is why the pair does better than either. The guard catches spikes on a
thin book. The band catches drift: on the Nov 16 weekend MSTR's perp sat past its longs' triggers for hours,
following bitcoin, while the stock never went there. No guard helps with that; a 10% band spares about $5M
of it.

### What it rests on

- **Maintenance margin** is taken as half the initial margin at the market's maximum leverage, Hyperliquid's
  rule for its own perps. A HIP-3 deployer can set its own. The venue's loss depends on it.
- **Candle closes stand in for the mark price.** At the moment of each liquidation they sat a median 1.1%
  from its trigger on hourly candles and 0.5% on 15-minute ones. A cross that reverses inside one candle is
  not seen.
- **A band holds positions that should go.** On the weekends with liquidations the median stock moved 3.4%
  from Friday's close to Monday's open, and 11% moved more than 10%. Three months without a blocked position
  meeting a big gap is why the venue loss above is near zero; it is not a guarantee. The `REAL` market in
  the example below shows what the band costs when the move is real.

## Quick start

```sh
cargo run --release -- replay \
  --events examples/weekend/events.csv \
  --candles examples/weekend/candles.csv \
  --markets examples/weekend/markets.csv \
  --rule baseline --rule guard:30 --rule band:0.10 --rule guard:30+band:0.10
```

```
15m candles: 4 liquidations, $981.5k (100% of the input's notional had a price path); unreached $548.0k, reached $433.5k
  candle price vs the trigger at the moment of liquidation: median 0.28% apart

  rule                       spared  unreached  reached    later   trader +  venue cost     worst
  baseline                       $0         0%       0%       $0         $0          $0        $0
  guard 30min               $193.6k        35%       0%       $0       $554        $141      $141
  band 10%                  $354.4k        65%       0%  $212.4k     $43.4k       $7.9k     $7.9k
  guard 30min + band 10%    $548.0k       100%       0%  $212.4k     $47.0k       $8.0k     $7.9k
```

The example is a made-up weekend with three perps, written by [`examples/weekend/generate.py`](examples/weekend/generate.py):

- `WICK` dips for one 15-minute candle. The guard spares its long; the band does not, since the trigger is
  inside it.
- `DRIFT` drifts 13% on Saturday and is back by Monday. The band spares its long; the guard does not.
- `REAL` falls on Friday-night news and the stock opens lower. Both longs still go. The band holds one of
  them until Monday's premarket, where it fills past bankruptcy: that is the band's $7.9k cost to the venue.

`--out outcomes.csv` writes every liquidation's fate under every rule. Without `--rule`, a standard set for
the candle interval runs.

## Bring your own data

Three CSV files. Times are RFC 3339 in UTC, such as `2026-11-14T22:12:21Z`.

**events.csv**: one row per liquidation.

| Column | Meaning |
|---|---|
| `market` | The perp, matching the other two files |
| `time` | When it was liquidated |
| `side` | `long` or `short` |
| `size` | Position size in base units |
| `notional` | Position notional in USD |
| `trigger` | The mark price that triggered it |
| `fill` | The average price it was closed at |
| `shut` | When the underlying closed: the band's reference |
| `resume` | When the underlying trades again and the rules stop |
| `end` | When the replay stops; a survivor is marked here |
| `verdict` | `reached`, `unreached`, or empty if untested |

**candles.csv**: `market,interval,open_time,close`, for example `xyz:NVDA,15m,2026-11-14T22:00:00Z,151.38`.
Hyperliquid's `candleSnapshot` info request serves the most recent 5,000 candles per interval without a key.

**markets.csv**: `market,max_leverage`. A missing market takes `--default-leverage`, 10 unless set.

[`docs/model.md`](docs/model.md) defines every step precisely.

## Layout

| Crate | What it is |
|---|---|
| [`liqsim-core`](crates/liqsim-core) | The engine. No dependencies, no I/O, deterministic. Property-tested: a longer guard never liquidates sooner, a survivor never sat past its trigger once the underlying traded, and a trader never loses past the maintenance margin. |
| [`liqsim-cli`](crates/liqsim-cli) | The `liqsim` binary: CSV in, a table and an outcomes CSV out. |

```sh
cargo test
cargo clippy --all-targets -- -D warnings
```

## Roadmap

- **Fetchers** for Hyperliquid candles and leverage, which are public, and for liquidations with your own
  data-provider key.
- **A calibrated position book.** Synthesize the open positions behind each closure from open interest,
  then tune their leverage until the engine reproduces the liquidations that actually happened. Margin rules
  can then be tested on positions, not only on recorded liquidations.
- **Backstop and auto-deleveraging**, with book depth recorded every minute overnight.
- **A risk agent with hard limits.** An agent that watches positions and proposes changes (a guard, a band,
  a weekend margin step-up), behind a policy layer in Rust that it cannot override: no liquidation delayed
  past bankruptcy, bounded margin changes, a rate limit. It is scored against the static rules over every
  closure.

## License

MIT
