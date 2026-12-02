"""Write the made-up weekend in this folder: three perps, one Friday-to-Monday closure, 15-minute and
1-hour candles, and the liquidations that happened on them. Deterministic; standard library only.

    python3 generate.py

WICK   flat at 100; one 15-minute candle on Saturday closes at 96.5. A long with a trigger of 97 is
       liquidated in the dip. The stock never left 99-101: the liquidation was the perp's alone.
DRIFT  follows a weekend proxy down 13% on Saturday, sits there until Sunday night, and is back at 50 by
       Monday's premarket. A long is liquidated at 44.5 on Saturday; the stock never went below 49.5.
REAL   bad news on Friday night: down from 80 to about 70 all weekend, 67 at Monday's premarket, and the
       stock opens at 66.5. Both longs liquidated here were the market's doing.
"""

import csv
import math
from datetime import datetime, timedelta, timezone

UTC = timezone.utc
STEP = timedelta(minutes=15)
START = datetime(2026, 1, 9, 20, 0, tzinfo=UTC)        # Friday 3pm New York
SHUT = datetime(2026, 1, 9, 21, 0, tzinfo=UTC)         # Friday 4pm close
RESUME = datetime(2026, 1, 12, 9, 0, tzinfo=UTC)       # Monday 4am premarket
END = datetime(2026, 1, 12, 15, 30, tzinfo=UTC)        # Monday 10:30
iso = lambda t: t.strftime("%Y-%m-%dT%H:%M:%SZ")


def piecewise(points):
    """Linear interpolation through (time, price) points, flat outside them."""
    def f(t):
        if t <= points[0][0]:
            return points[0][1]
        for (t0, p0), (t1, p1) in zip(points, points[1:]):
            if t <= t1:
                return p0 + (p1 - p0) * (t - t0) / (t1 - t0)
        return points[-1][1]
    return f


def at(day, hour, minute=0):
    return datetime(2026, 1, day, hour, minute, tzinfo=UTC)


PATHS = {
    "WICK": piecewise([(START, 100.0), (END, 100.4)]),
    "DRIFT": piecewise([(START, 50.0), (at(10, 12), 50.0), (at(10, 18), 43.5), (at(11, 22), 43.6),
                        (at(12, 6), 49.8), (END, 50.2)]),
    "REAL": piecewise([(START, 80.0), (at(10, 0), 80.0), (at(10, 1, 30), 72.5), (at(10, 6), 70.5),
                       (at(10, 12), 72.0), (at(11, 23), 71.5), (at(12, 9), 67.0), (END, 66.5)]),
}
WICK_DIP = at(10, 14)                                   # the candle opening Saturday 14:00 closes at 96.5


def close(market, t):
    if market == "WICK" and t == WICK_DIP:
        return 96.5
    wiggle = 0.0015 * math.sin(t.timestamp() / 3_600) * PATHS[market](t)
    return round(PATHS[market](t + STEP) + wiggle, 3)


with open("candles.csv", "w", newline="") as f:
    w = csv.writer(f)
    w.writerow(["market", "interval", "open_time", "close"])
    for market in PATHS:
        t = START
        while t < END:
            w.writerow([market, "15m", iso(t), close(market, t)])
            if t.minute == 45:                          # an hour closes with its last quarter
                w.writerow([market, "1h", iso(t - 3 * STEP), close(market, t)])
            t += STEP

with open("markets.csv", "w", newline="") as f:
    csv.writer(f).writerows([["market", "max_leverage"], ["WICK", 10], ["DRIFT", 10], ["REAL", 25]])

EVENTS = [
    # market, time, side, size, trigger, fill, verdict
    ("WICK", at(10, 14, 5), "long", 2_000, 97.0, 96.8, "unreached"),
    ("DRIFT", at(10, 17, 10), "long", 8_000, 44.5, 44.3, "unreached"),
    ("REAL", at(10, 1, 20), "long", 3_000, 74.0, 73.7, "reached"),
    ("REAL", at(10, 5, 10), "long", 3_000, 71.0, 70.8, "reached"),
]
with open("events.csv", "w", newline="") as f:
    w = csv.writer(f)
    w.writerow(["market", "time", "side", "size", "notional", "trigger", "fill", "shut", "resume", "end", "verdict"])
    for market, t, side, size, trigger, fill, verdict in EVENTS:
        w.writerow([market, iso(t), side, size, round(size * fill, 2), trigger, fill, iso(SHUT), iso(RESUME), iso(END), verdict])
