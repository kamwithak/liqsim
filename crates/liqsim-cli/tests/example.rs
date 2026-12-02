//! The made-up weekend in examples/weekend, end to end through the binary.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;

fn example(file: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/weekend")
        .join(file)
}

/// (rule, market, order within the market) → (fate, venue cost).
type Fates = HashMap<(String, String, usize), (String, f64)>;

fn run() -> (String, Fates) {
    let out = std::env::temp_dir().join(format!("liqsim-example-{}.csv", std::process::id()));
    let res = Command::new(env!("CARGO_BIN_EXE_liqsim"))
        .args(["replay", "--interval", "15m"])
        .arg("--events")
        .arg(example("events.csv"))
        .arg("--candles")
        .arg(example("candles.csv"))
        .arg("--markets")
        .arg(example("markets.csv"))
        .args([
            "--rule",
            "baseline",
            "--rule",
            "guard:30",
            "--rule",
            "band:0.10",
            "--rule",
            "guard:30+band:0.10",
        ])
        .arg("--out")
        .arg(&out)
        .output()
        .expect("liqsim runs");
    assert!(
        res.status.success(),
        "{}",
        String::from_utf8_lossy(&res.stderr)
    );
    let mut rows = HashMap::new();
    let mut seen: HashMap<(String, String), usize> = HashMap::new();
    for r in csv::Reader::from_path(&out).unwrap().records() {
        let r = r.unwrap();
        let k = (r[0].to_string(), r[1].to_string());
        let n = seen.entry(k.clone()).or_default();
        rows.insert((k.0, k.1, *n), (r[5].to_string(), r[7].parse().unwrap()));
        *n += 1;
    }
    std::fs::remove_file(out).ok();
    (String::from_utf8(res.stdout).unwrap(), rows)
}

fn fate<'a>(
    rows: &'a HashMap<(String, String, usize), (String, f64)>,
    rule: &str,
    market: &str,
    i: usize,
) -> &'a str {
    &rows[&(rule.to_string(), market.to_string(), i)].0
}

#[test]
fn each_rule_catches_what_it_is_built_for() {
    let (table, rows) = run();
    for m in ["WICK", "DRIFT", "REAL"] {
        assert_eq!(fate(&rows, "baseline", m, 0), "during closure");
    }
    // The guard spares the one-candle wick, not the drift that held for hours.
    assert_eq!(fate(&rows, "guard 30min", "WICK", 0), "survived");
    assert_eq!(fate(&rows, "guard 30min", "DRIFT", 0), "during closure");
    // The band spares the drift past 10%, not the wick inside it.
    assert_eq!(fate(&rows, "band 10%", "WICK", 0), "during closure");
    assert_eq!(fate(&rows, "band 10%", "DRIFT", 0), "survived");
    // Together they spare both, and still liquidate the real move.
    assert_eq!(fate(&rows, "guard 30min + band 10%", "WICK", 0), "survived");
    assert_eq!(
        fate(&rows, "guard 30min + band 10%", "DRIFT", 0),
        "survived"
    );
    assert_eq!(
        fate(&rows, "guard 30min + band 10%", "REAL", 0),
        "during closure"
    );
    // The real move's second long sat past the band, waited for Monday and cost the venue money.
    let (f, venue) = &rows[&("band 10%".to_string(), "REAL".to_string(), 1)];
    assert_eq!(f, "after resume");
    assert!(*venue > 0.0, "the band's cost shows up as venue loss");
    assert!(table.contains("guard 30min + band 10%"));
}
