//! `liqsim fetch` through the binary, offline: its help, and the arguments it refuses before asking
//! Hyperliquid anything. What it does with responses is tested in the module, on fixed responses.

use std::process::{Command, Output};

fn liqsim(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_liqsim"))
        .args(args)
        .output()
        .expect("liqsim runs")
}

fn refused(args: &[&str]) -> String {
    let out = liqsim(args);
    assert!(!out.status.success(), "{args:?} should fail");
    String::from_utf8(out.stderr).unwrap()
}

fn out_file() -> String {
    std::env::temp_dir()
        .join("liqsim-fetch-cli-test.csv")
        .display()
        .to_string()
}

#[test]
fn every_subcommand_is_listed() {
    let out = liqsim(&["fetch", "--help"]);
    assert!(out.status.success());
    let help = String::from_utf8(out.stdout).unwrap();
    for sub in ["candles", "path", "markets", "scenario"] {
        assert!(help.contains(sub), "{sub} in\n{help}");
    }
}

#[test]
fn the_path_help_says_holidays_are_not_modelled() {
    let out = liqsim(&["fetch", "path", "--help"]);
    let help = String::from_utf8(out.stdout).unwrap();
    assert!(help.contains("holidays are not modelled"), "{help}");
    assert!(help.contains("us-equity") && help.contains("always-open"));
}

#[test]
fn an_interval_liqsim_cannot_read_back_is_refused() {
    let out = out_file();
    let err = refused(&[
        "fetch",
        "candles",
        "--coin",
        "BTC",
        "--interval",
        "1w",
        "--start",
        "2026-11-01",
        "--out",
        &out,
    ]);
    assert!(err.contains("must be one of"), "{err}");
}

#[test]
fn a_start_after_the_end_is_refused() {
    let out = out_file();
    let err = refused(&[
        "fetch",
        "path",
        "--coin",
        "xyz:NVDA",
        "--interval",
        "1h",
        "--start",
        "2026-11-20",
        "--end",
        "2026-11-10",
        "--session",
        "us-equity",
        "--out",
        &out,
    ]);
    assert!(err.contains("--start must be before --end"), "{err}");
}
