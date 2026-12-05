"""Write the made-up market in this folder, and the liquidations a known book gives on it, so that
`liqsim calibrate` has something to find. Deterministic; standard library only. From the repository root:

    cargo build --release
    python3 examples/calibrate/generate.py

ACME   a stock perp around 100, priced hourly from 1 January to 20 February 2026. Four of its weekends
       move: down 6%, up 9%, down 3% after a dip on Saturday, and down 14%.

The observed liquidations come from the book in scenario.toml: longs mostly 5-10x, shorts mostly 2-3x,
opened over the 7 days before each weekend. calibrate.toml offers it among 48 candidates without saying
which one it is.
"""

import csv
import math
import subprocess
import tempfile
from datetime import datetime, timedelta, timezone
from pathlib import Path

HERE = Path(__file__).resolve().parent
LIQSIM = HERE.parent.parent / "target" / "release" / "liqsim"
UTC = timezone.utc
START = datetime(2026, 1, 1, 0, 0, tzinfo=UTC)
END = datetime(2026, 2, 20, 0, 0, tzinfo=UTC)
HOUR = timedelta(hours=1)
iso = lambda t: t.strftime("%Y-%m-%dT%H:%M:%SZ")

# (Friday, move from the close to the reopen, share of it while shut, open interest a side)
WEEKENDS = [
    ("jan-16", datetime(2026, 1, 16, tzinfo=UTC), -0.06, 0.5, 18e6),
    ("jan-30", datetime(2026, 1, 30, tzinfo=UTC), 0.09, 0.6, 22e6),
    ("feb-06", datetime(2026, 2, 6, tzinfo=UTC), -0.03, 0.3, 25e6),
    ("feb-13", datetime(2026, 2, 13, tzinfo=UTC), -0.14, 0.5, 20e6),
]
SATURDAY_DIP = (datetime(2026, 2, 7, 13, tzinfo=UTC), datetime(2026, 2, 7, 15, tzinfo=UTC), 0.96)

MIXES = {
    "1-2x": [(1, 0.5), (2, 0.5)],
    "mostly 2-3x": [(2, 0.40), (3, 0.30), (5, 0.20), (10, 0.10)],
    "even": [(2, 0.25), (3, 0.25), (5, 0.25), (10, 0.25)],
    "mostly 5-10x": [(2, 0.10), (3, 0.15), (5, 0.30), (10, 0.45)],
}
TRUE_LONGS, TRUE_SHORTS, TRUE_LOOKBACK = "mostly 5-10x", "mostly 2-3x", 7
LONG_ACCOUNTS, SHORT_ACCOUNTS = 400, 150


def shut(friday):
    return friday + timedelta(hours=21)                  # Friday 4pm New York, in winter


def reopen(friday):
    return friday + timedelta(days=3, hours=14, minutes=30)  # Monday 9:30am


def closed(t):
    """US equity hours in winter: 14:30 to 21:00 UTC, Monday to Friday. No holidays."""
    minutes = t.hour * 60 + t.minute
    return t.weekday() >= 5 or not (14 * 60 + 30 <= minutes < 21 * 60)


def mark(t):
    d = (t - START).total_seconds() / 86_400
    base = 100 * math.exp(0.06 * math.sin(2 * math.pi * d / 13)
                          + 0.03 * math.sin(2 * math.pi * d / 4.1 + 1)
                          + 0.008 * math.sin(2 * math.pi * d / 0.7))
    level = 1.0
    for _, friday, move, during, _ in WEEKENDS:
        s, r = shut(friday), reopen(friday)
        if t >= r:
            level *= 1 + move
        elif t > s:
            level *= 1 + move * during * (t - s) / (r - s)
    lo, hi, dip = SATURDAY_DIP
    if lo <= t < hi:
        level *= dip
    return round(base * level, 4)


def history():
    t, out = START, []
    while t <= END:
        out.append((t, mark(t)))
        t += HOUR
    return out


def write_csv(path, header, rows):
    with open(path, "w", newline="") as f:
        w = csv.writer(f, lineterminator="\n")
        w.writerow(header)
        w.writerows(rows)


def pairs(mix):
    return "[" + ", ".join(f"[{l}, {s}]" for l, s in mix) + "]"


SCENARIO = """# ACME, the made-up stock perp that calibrate.toml fits.
#
#   liqsim venue --scenario examples/calibrate/scenario.toml
#
# calibrate uses the market, the liquidation engine, the backstop and the depth here, and not [book]. That
# holds the book generate.py made the observed liquidations with, which calibrate should find.

# The weekend `liqsim venue` runs. A history book is taken at its first time, and the mark is the price then.
path = "{path}"

[market]
mark = {mark}
max_leverage = 10

[backstop]
kind = "vault"
capital_usd = 5000000

[depth]
source = "median Hyperliquid US stock perp, one side, Dec 1-2 2026 (closed = weeknight hours)"
open = [[10, 23800], [25, 45800], [50, 188400], [100, 331800]]
closed = [[10, 14300], [25, 28200], [50, 96900], [100, 204100]]

[book]
# A history book: positions opened at the mark of their time over the lookback, and only those the price
# since has not liquidated.
open_interest_usd = {oi:.0f}
long_accounts = {longs}
short_accounts = {shorts}
long_leverage = {long_mix}    # {long_name}
short_leverage = {short_mix}  # {short_name}
history = "{history}"
lookback_days = {lookback}
"""


def liquidated(scenario_text, folder):
    """Notional liquidated, at any stage, running `scenario_text` through liqsim venue."""
    sc, ev = folder / "scenario.toml", folder / "events.csv"
    sc.write_text(scenario_text)
    subprocess.run([LIQSIM, "venue", "--scenario", sc, "--events", ev], check=True, capture_output=True)
    with open(ev) as f:
        return sum(float(r["size"]) * float(r["mark"]) for r in csv.DictReader(f)
                   if r["event"] in ("book", "takeover", "forced takeover", "adl"))


def main():
    if not LIQSIM.exists():
        raise SystemExit(f"build liqsim first: cargo build --release (looked for {LIQSIM})")
    h = history()
    write_csv(HERE / "history.csv", ["time", "mark"], [(iso(t), p) for t, p in h])

    windows = []
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        for name, friday, _, _, oi in WEEKENDS:
            first, last = shut(friday) - HOUR, reopen(friday) + timedelta(minutes=90)
            rows = [(t, p) for t, p in h if first <= t <= last]
            path = HERE / f"path-{name}.csv"
            write_csv(path, ["time", "mark", "closed"],
                      [(iso(t), p, "true" if closed(t) else "false") for t, p in rows])
            text = SCENARIO.format(path=path, mark=rows[0][1], oi=oi, longs=LONG_ACCOUNTS,
                                   shorts=SHORT_ACCOUNTS, long_mix=pairs(MIXES[TRUE_LONGS]),
                                   long_name=TRUE_LONGS, short_mix=pairs(MIXES[TRUE_SHORTS]),
                                   short_name=TRUE_SHORTS, history=HERE / "history.csv",
                                   lookback=TRUE_LOOKBACK)
            windows.append((name, oi, liquidated(text, tmp), rows[0][1]))

    name, oi = WEEKENDS[-1][0], WEEKENDS[-1][4]
    last_mark = windows[-1][3]
    (HERE / "scenario.toml").write_text(SCENARIO.format(
        path=f"path-{name}.csv", mark=last_mark, oi=oi, longs=LONG_ACCOUNTS, shorts=SHORT_ACCOUNTS,
        long_mix=pairs(MIXES[TRUE_LONGS]), long_name=TRUE_LONGS, short_mix=pairs(MIXES[TRUE_SHORTS]),
        short_name=TRUE_SHORTS, history="history.csv", lookback=TRUE_LOOKBACK))

    text = """# Fit a history book to ACME's four weekends.
#
#   liqsim calibrate --config examples/calibrate/calibrate.toml
#
# The observed amounts are what scenario.toml's book liquidates on each weekend (generate.py), so the best
# fit should be that book, at 1.00x.

scenario = "scenario.toml"   # the market, liquidation engine, backstop and depth; its [book] is not used
history = "history.csv"      # time,mark: the price before and through every window
lookback_days = [3, 7, 14]   # positions were opened over this many days before each window
long_accounts = {longs}        # accounts on each side, unless a window says otherwise
short_accounts = {shorts}
""".format(longs=LONG_ACCOUNTS, shorts=SHORT_ACCOUNTS)
    text += "\n# Leverage mixes, (leverage, share of accounts). Every pair is tried, one for each side.\n"
    for mix_name, mix in MIXES.items():
        text += f'[[mix]]\nname = "{mix_name}"\nleverage = {pairs(mix)}\n\n'
    text += "# A window is a real mark path, the open interest when it began, and what was liquidated along it.\n"
    for name, oi, observed, _ in windows:
        text += (f'[[window]]\nname = "{name}"\npath = "path-{name}.csv"\n'
                 f"open_interest_usd = {oi:.0f}   # each side, at the path's first mark\n"
                 f"observed_usd = {observed:.2f}\n\n")
    (HERE / "calibrate.toml").write_text(text.rstrip() + "\n")


if __name__ == "__main__":
    main()
