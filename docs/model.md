# The model

Everything here is in `liqsim-core`; this page states it without the code.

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
