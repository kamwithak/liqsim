//! `liqsim calibrate` on the made-up market in examples/calibrate, whose observed liquidations come from a
//! known book: the fit has to find that book.

use std::path::PathBuf;
use std::process::Command;

fn example(file: &str) -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/calibrate")
        .join(file)
        .to_str()
        .unwrap()
        .to_string()
}

fn liqsim(args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_liqsim"))
        .args(args)
        .output()
        .expect("liqsim runs");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn calibrate_finds_the_book_that_made_the_liquidations() {
    let out = liqsim(&["calibrate", "--config", &example("calibrate.toml")]);
    let best = out
        .lines()
        .find(|l| l.trim_start().starts_with("mostly") || l.trim_start().starts_with("even"))
        .expect("a ranked row");
    let cells: Vec<&str> = best.split_whitespace().collect();
    assert_eq!(
        &cells[..7],
        ["mostly", "5-10x", "mostly", "2-3x", "7d", "1.00x", "$4.63M"],
        "{out}"
    );
    assert!(out.contains("out of sample: 1.00x"), "{out}");
    assert!(out.contains("lookback_days = 7"), "{out}");
    assert!(!out.contains("cannot tell them apart"), "{out}");
}

#[test]
fn the_fitted_book_runs_as_a_scenario() {
    let out = liqsim(&["venue", "--scenario", &example("scenario.toml")]);
    assert!(
        out.starts_with("503 accounts, $20.00M open interest a side"),
        "{out}"
    );
}
