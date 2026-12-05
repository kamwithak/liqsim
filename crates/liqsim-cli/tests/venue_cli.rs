//! `liqsim venue` and `liqsim stress` on the example scenario, end to end through the binary.

use std::path::PathBuf;
use std::process::Command;

fn scenario() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/backstop/scenario.toml")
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

fn row<'a>(text: &'a str, label: &str) -> &'a str {
    text.lines()
        .find(|l| l.trim_start().starts_with(label))
        .unwrap_or_else(|| panic!("no {label:?} row in\n{text}"))
}

#[test]
fn a_small_backstop_deleverages_on_a_big_gap_and_a_big_one_does_not() {
    let s = scenario();
    let s = s.to_str().unwrap();
    let small = liqsim(&[
        "venue",
        "--scenario",
        s,
        "--move=-0.3",
        "--capital",
        "50000",
    ]);
    assert!(
        !row(&small, "ADL ").contains("     0 "),
        "ADL fires with $50k:\n{small}"
    );
    let big = liqsim(&[
        "venue",
        "--scenario",
        s,
        "--move=-0.3",
        "--capital",
        "1000000",
    ]);
    assert!(
        row(&big, "ADL ").split_whitespace().nth(1) == Some("0"),
        "no ADL with $1M:\n{big}"
    );
    assert!(row(&big, "bad debt").contains("$0"));
}

#[test]
fn stress_finds_the_backstop_each_shock_needs() {
    let s = scenario();
    let out = liqsim(&[
        "stress",
        "--scenario",
        s.to_str().unwrap(),
        "--moves=-0.1,-0.3",
    ]);
    for m in ["-10%", "-30%"] {
        let line = row(&out, m);
        assert!(
            line.contains("of OI)"),
            "a capital was found for {m}: {line}"
        );
    }
}

#[test]
fn events_are_written() {
    let s = scenario();
    let file = std::env::temp_dir().join(format!("liqsim-events-{}.csv", std::process::id()));
    liqsim(&[
        "venue",
        "--scenario",
        s.to_str().unwrap(),
        "--move=-0.3",
        "--events",
        file.to_str().unwrap(),
    ]);
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::remove_file(&file).ok();
    assert!(text.starts_with("time_ms,event,account,counterparty,size,price,mark,usd"));
    for kind in [",book,", ",takeover,", ",adl,"] {
        assert!(text.contains(kind), "no {kind} event");
    }
}

#[test]
fn another_backstop_design_runs_on_the_same_scenario() {
    let s = scenario();
    let s = s.to_str().unwrap();
    let fund = liqsim(&[
        "stress",
        "--scenario",
        s,
        "--moves=-0.3",
        "--backstop",
        "insurance-fund",
    ]);
    assert!(fund.contains("Backstop: insurance fund"), "{fund}");
    assert!(
        row(&fund, "-30%").contains("none up to"),
        "no capital clears a 30% gap for a fund:\n{fund}"
    );
    let vault = liqsim(&["stress", "--scenario", s, "--moves=-0.3"]);
    assert!(
        row(&vault, "-30%").contains("of OI)"),
        "a vault can:\n{vault}"
    );
}

#[test]
fn impact_in_a_scenario_moves_the_mark() {
    let text = std::fs::read_to_string(scenario()).unwrap().replace(
        "[book]",
        "[impact]\npermanent = 0.5\nhalf_life_minutes = 60\n\n[book]",
    );
    let path = std::env::temp_dir().join(format!("liqsim-impact-{}.toml", std::process::id()));
    std::fs::write(&path, text).unwrap();
    let out = liqsim(&[
        "venue",
        "--scenario",
        path.to_str().unwrap(),
        "--move=-0.15",
    ]);
    assert!(
        out.contains("Liquidations move the mark: 50% of the distance they walk the book stays in it, half of that gone after 60 min."),
        "{out}"
    );
    assert!(out.contains("mark pushed"), "{out}");
}
