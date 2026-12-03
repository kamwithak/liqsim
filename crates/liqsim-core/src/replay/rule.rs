use std::fmt;
use std::str::FromStr;

/// A rule the venue applies while the underlying is shut, from the window's `shut` until its `resume`.
/// After `resume` every rule liquidates on the first price past the trigger.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Rule {
    /// What happened: the liquidation stands as recorded.
    Baseline,
    /// Liquidate only once the price has stayed past the trigger for `minutes`, on consecutive candle
    /// closes. A wick that comes back inside the window liquidates no one.
    Guard {
        /// How long the price must hold past the trigger. A whole number of candle intervals.
        minutes: u32,
    },
    /// The price that triggers liquidations cannot leave `reference × (1 ± width)`, where the reference
    /// is the perp's own price when the underlying closed. A liquidation whose trigger lies outside the
    /// band waits for `resume`.
    Band {
        /// Half-width of the band as a fraction, 0.10 for ±10%.
        width: f64,
    },
    /// Both at once: the banded price must hold past the trigger for `minutes`.
    GuardAndBand {
        /// See [`Rule::Guard`].
        minutes: u32,
        /// See [`Rule::Band`].
        width: f64,
    },
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Rule::Baseline => write!(f, "baseline"),
            Rule::Guard { minutes } => write!(f, "guard {minutes}min"),
            Rule::Band { width } => write!(f, "band {}%", fmt_pct(width)),
            Rule::GuardAndBand { minutes, width } => {
                write!(f, "guard {minutes}min + band {}%", fmt_pct(width))
            }
        }
    }
}

fn fmt_pct(width: f64) -> String {
    let pct = width * 100.0;
    if (pct - pct.round()).abs() < 1e-9 {
        format!("{pct:.0}")
    } else {
        format!("{pct}")
    }
}

/// Why a rule string did not parse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseRuleError(String);

impl fmt::Display for ParseRuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}; expected baseline, guard:<minutes>, band:<fraction> or guard:<minutes>+band:<fraction>",
            self.0
        )
    }
}

impl std::error::Error for ParseRuleError {}

impl FromStr for Rule {
    type Err = ParseRuleError;

    /// `baseline`, `guard:30`, `band:0.10`, or `guard:30+band:0.10`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bad = |why: &str| ParseRuleError(format!("{why} in {s:?}"));
        let (mut minutes, mut width) = (None, None);
        for part in s.trim().split('+') {
            match part.trim().split_once(':') {
                None if part.trim() == "baseline" && !s.contains('+') => return Ok(Rule::Baseline),
                Some(("guard", m)) if minutes.is_none() => {
                    let m: u32 = m
                        .trim()
                        .parse()
                        .map_err(|_| bad("guard minutes must be a whole number"))?;
                    if m == 0 {
                        return Err(bad("a guard needs at least one minute"));
                    }
                    minutes = Some(m);
                }
                Some(("band", w)) if width.is_none() => {
                    let w: f64 = w
                        .trim()
                        .parse()
                        .map_err(|_| bad("band width must be a number"))?;
                    if !(w > 0.0 && w < 1.0) {
                        return Err(bad("band width must be a fraction between 0 and 1"));
                    }
                    width = Some(w);
                }
                _ => return Err(bad("unrecognised rule")),
            }
        }
        match (minutes, width) {
            (Some(minutes), None) => Ok(Rule::Guard { minutes }),
            (None, Some(width)) => Ok(Rule::Band { width }),
            (Some(minutes), Some(width)) => Ok(Rule::GuardAndBand { minutes, width }),
            (None, None) => Err(bad("empty rule")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_prints() {
        for (spec, shown) in [
            ("baseline", "baseline"),
            ("guard:30", "guard 30min"),
            ("band:0.10", "band 10%"),
            ("band:0.025", "band 2.5%"),
            ("guard:60+band:0.1", "guard 60min + band 10%"),
            (" band:0.05 + guard:15 ", "guard 15min + band 5%"),
        ] {
            assert_eq!(spec.parse::<Rule>().unwrap().to_string(), shown);
        }
    }

    #[test]
    fn rejects_nonsense() {
        for s in [
            "",
            "guard:0",
            "guard:x",
            "band:1.5",
            "band:0",
            "guard:15+guard:30",
            "baseline+band:0.1",
            "stop:5",
        ] {
            assert!(s.parse::<Rule>().is_err(), "{s:?} should not parse");
        }
    }
}
