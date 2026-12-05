# The model

Everything here is in `liqsim-core`; this page states it without the code. The first half is `replay`;
the second, from [The venue](#the-venue), is `venue` and `stress`, then [the book](#the-book) and
[calibration](#calibration).

## Inputs

A **liquidation** has a side, a size in base units, a notional in USD, a **trigger** (the mark price that
fired it, taken as the position's liquidation price) and a **fill** (the average price it closed at). It
belongs to a **window**: `shut`, when the underlying closed; `resume`, when it trades again; and `end`,
when the replay stops.

A **price series** is a market's candle closes at a fixed interval. A candle that opens at `t` closes at
`t + interval`, and its close is the price from then until the next close. An interval with no trade has no
candle, so the last close carries forward.

The **path** of a liquidation is the price at every multiple of the interval strictly after the liquidation
and at or before `end`. The **reference** is the price at `shut`. A liquidation with no reference (its
market had no candle before the close) or an empty path is not replayed, and the table reports the share of
notional that was.

## Rules

A rule decides when, on the path, the liquidation executes. It executes at the path's price at that point,
which is the market price, not the banded one. While a point is before `resume` the rule applies; from
`resume` on, every rule executes on the first point past the trigger. *Past* means at or below the trigger
for a long, at or above for a short.

| Rule | Before `resume`, executes at the first point where |
|---|---|
| `baseline` | — it executes as it happened, at its own time and fill |
| `guard:N` | the price has been past the trigger at N/interval consecutive points |
| `band:b` | the price clamped to `reference × (1 ± b)` is past the trigger |
| `guard:N+band:b` | the clamped price has been past the trigger at N/interval consecutive points |

Under `band:b` alone, a liquidation whose trigger the clamped price can still reach (for a long, a trigger at
or above `reference × (1 − b)`; for a short, at or below `reference × (1 + b)`) stands as it happened. A
guard must be a whole number of candle intervals; one interval means *still past the trigger at the next
close*.

If no point qualifies, the position **survives** and is marked at the path's last price.

## Scoring

With `s` = +1 for a long and −1 for a short, and maintenance margin `m` = 1 / (2 × max leverage):

- **bankruptcy** = trigger × (1 − s·m): where the position's equity runs out.
- **trader exit** = the execution price, floored at bankruptcy for a long and capped for a short; for a
  survivor, the last price on the path.
- **venue shortfall** at a price `q` = size × max(0, s·(bankruptcy − q)): the loss past bankruptcy.

Each is computed for what happened (at the fill) and for the rule:

- **trader +** = size × s × (exit under the rule − exit as it happened)
- **venue cost** = shortfall under the rule − shortfall as it happened

and the **fate** is *during closure* (executed before `resume`), *after resume*, or *survived*.

## The table

Per rule: notional **spared** (survived); the share of the unreached and of the reached notional spared;
notional executed **later**, after `resume`; and the sums of trader + and venue cost, with the largest single
venue cost.

## The venue

### Parties and accounting

Every party holds a signed size `q` (positive long) and cash `C`, and its equity at mark `m` is `C + q·m`.
A trader starts with `C = collateral − q·entry`. The backstop starts with `C = capital` and no position. The
book's **makers** stand for everyone outside the modelled traders: they start holding the other side of any
imbalance between the traders' longs and shorts, entered at the starting mark, and take the other side of
every book fill.

A trade of `Δ` units at price `p` changes one party's `(q, C)` by `(+Δ, −Δ·p)` and the other's by
`(−Δ, +Δ·p)`. Every transfer is one of these, or a takeover (a trader's whole `(q, C)` moves to the backstop),
or a fee or insurance payment (cash moves between two parties). So the sum of cash never changes, net size is
always zero, and the sum of equity at any mark is constant.

### Margin

With maximum leverage `L`, maintenance margin is `mmr · |q| · m` with `mmr = 1 / (2L)`. A position is **under
maintenance** when its equity is below that, and **bankrupt** when its equity is at or below zero. Its
**bankruptcy price** is where equity is zero: `−C / q`.

### A step

At each tick `(time, mark, closed)`:

1. While `closed`, the band's reference is the mark at the last open tick. Each step starts with fresh depth:
   `book_closed` while shut, `book_open` otherwise.
2. Positions are taken most distressed first (lowest equity ÷ maintenance), ties by order. A position is
   **due** when it has been under maintenance, tested at the mark (clamped to `reference × (1 ± band)` while
   shut, if a band is set), for `guard_steps` consecutive closed steps, or for one step while open. A
   bankrupt position is always due.
3. A due position goes down the waterfall:
   - **Book**, if its equity is positive and at least `backstop_trigger` × maintenance. It sells (a long) or
     buys (a short) `fraction` of the position if its notional is above `above_usd`, otherwise all of it,
     into the side of the book it hits, starting after the depth already taken this step and going no further
     than `max_slippage_bps`. The fill is at `m · (1 ∓ avg_bps / 10⁴)`. A fee of `fee_rate` × notional goes to
     the backstop. A fill may never leave a position bankrupt: a full close that ends with negative cash goes
     ahead only if the backstop's policy `covers` the shortfall (it pays it, and the trader ends at zero);
     otherwise the book takes the largest part that leaves the position solvent, found by bisection, since
     slippage only grows with size. If what is left is still above the backstop line, the rest waits for the
     next step.
   - **Backstop**, if its policy's `take_over` accepts the position, given the position (size, equity, mark)
     and the backstop's holdings. The position and its cash move to the backstop.
   - **Book again**, whole, by the same rule. This is where an insurance fund pays for a bankrupt position: the
     position closes in the book and the fund covers the shortfall, if its policy agrees.
   - **ADL**, if the position is still open and bankrupt, and ADL is on. Opposite-side traders with positive
     equity are ranked by `r × ℓ` if profitable and `r ÷ ℓ` if not, where `r = q(m − entry) / (|q|·entry)`
     and `ℓ = |q|·m / equity`; highest first. Each closes against the bankrupt position at its bankruptcy
     price, as much as both hold, but no more than leaves the counterparty at zero equity.
   - **Forced**, for anything a bankrupt position still holds: it moves to the backstop whatever its policy
     says.
   - A solvent remainder waits for the next step.
4. The backstop unwinds as its policy's `unwind` orders: up to a USD amount, no further than a distance
   from the mark, after the depth liquidations took this step.
5. With an **impact** `(permanent, half_life)`, the depth taken this step moves the mark. If sells took
   `b` USD of bids and buys `a` USD of asks, the book was walked `d_b` and `d_a` bps, the distances at which
   the profile's depth reaches `b` and `a`. The **push** `π` (1 at the start) becomes
   `π × (1 + permanent × (d_a − d_b) / 10⁴)`, and every later step runs at the tick's mark × `π`. Between
   steps `t` apart, `π` fades to `π^(0.5^(t / half_life))`: half of it, in log terms, per half-life.
   Without an impact `π` stays 1.

### Backstop policies

A policy answers three questions and the engine does the rest: `take_over(offer, holdings)`,
`covers(shortfall, holdings)` and `unwind(holdings, closed, book)`. The built-in designs:

| Design | take_over | covers | unwind |
|---|---|---|---|
| `Vault` | if its inventory stays within `max_inventory_usd` and its equity plus the position's stays at or above zero | if its equity covers the shortfall | `unwind_participation` of the depth within `unwind_max_bps`, while open (or also while shut) |
| `InsuranceFund` | never | if its equity covers the shortfall | never holds anything |
| `NoBackstop` | never | never | never holds anything |

A policy cannot move money itself. Transfers, the takeover and the forced last resort are the engine's, so
conservation holds whatever a policy decides.

### Results

Per run: traders liquidated by the deepest stage each reached, and notional at each stage (size × mark at the
event); the **traders' cost of liquidation**, each liquidated trader's equity before the step's waterfall
(floored at zero) less what they kept; the **deficit**, negative equity at the start of a liquidation; the
accounts ADL closed against and their **haircut**, `size · |bankruptcy price − mark|`; the backstop's takeovers,
forced takeovers, insurance paid, PnL, lowest equity, peak and final inventory; **bad debt**, the
backstop's negative equity at the end; and, with an impact, the furthest the push took the mark from the
path, `max |π − 1|`.

### The book

A synthetic book has `n_long` and `n_short` accounts. Account `k` on a side (from 0) holds a share of that
side's open interest proportional to `1 / (k + 1)`, valued at the mark. Its leverage `ℓ` is dealt from its
side's mix: the first mix entry whose cumulative share exceeds `frac(k × 0.618…)`. Collateral is
`size × entry / ℓ`.

- **Spread** entries are evenly spaced across `mark × (1 ± w)`, longs from low to high and shorts from high
  to low by rank. A leverage that would start a position under maintenance is refused.
- **History** entries come from a price history `(tᵢ, pᵢ)` and a lookback `L` before the start `T`. Account
  `k` opened at `T − L × (1 − frac((k + 1) × 0.7548…))`, at the last history price at or before then. It
  is **open** at the start only if, at every history price after its entry and at the starting mark, its
  equity `entry / ℓ + s·(p − entry)` per unit is at least maintenance `m·p`; for a long the lowest such
  price decides, for a short the highest. Positions not open are dropped, and the side's open interest is
  shared among the rest by the same `1 / (k + 1)` weights. A side with nothing open is refused.

The two irrational steps keep an account's leverage independent of its size rank and of when it opened.

### Calibration

A **window** is a mark path (its first tick is the start), the open interest each side then, and the
notional observed liquidated along it. A **candidate** is a lookback and a mix for each side. For each
candidate and window, a history book is built and run through the path; its **liquidated notional** is the
book, backstop, ADL and forced notional together. A candidate whose book cannot be built on a window is not
ranked.

The **error** on a window is `|ln((simulated + 1) / (observed + 1))|`, and a candidate's is the mean over
windows, reported as the factor `exp(mean)`. **Leave one out** predicts each window with the candidate that
has the least error on the others, and reports the factor of those predictions' mean error.

### Stress

`stress` runs the scenario's shock at each size, on the path [`weekend_path`] builds: the mark flat while
open, a straight line through `during_closure` of the move while shut, then the rest of the move at the reopen
and flat after. For each, `min_backstop_capital` bisects on the backstop's capital for the least that sends
nothing to ADL or a forced takeover. ADL notional is not monotone in capital (a bigger backstop can spend
itself on an early deficit and leave a later position to ADL), but a capital that is clean stays clean with
more, which is what the bisection needs; the property tests check it.

[`weekend_path`]: ../crates/liqsim-core/src/venue/scenario.rs
