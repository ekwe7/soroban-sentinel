
use std::process::Command;

use serde_json::Value;

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_sentinel"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn exports_valid_grafana_dashboard() {
    let output = run(&[
        "export-grafana",
        "--datasource-uid",
        "prom-main",
        "--title",
        "Production Sentinel",
        "--warning-ledgers",
        "150000",
        "--critical-ledgers",
        "50000",
    ]);

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let dashboard: Value = serde_json::from_slice(&output.stdout).unwrap();

    assert_eq!(dashboard["title"], "Production Sentinel");
    assert_eq!(
        dashboard["panels"][0]["datasource"]["uid"],
        "prom-main"
    );
    assert_eq!(
        dashboard["panels"][0]["fieldConfig"]["defaults"]
            ["thresholds"]["steps"][1]["value"],
        150000
    );
    assert_eq!(
        dashboard["panels"][0]["fieldConfig"]["defaults"]
            ["thresholds"]["steps"][2]["value"],
        50000
    );
}

#[test]
fn rejects_warning_threshold_not_above_critical() {
    let output = run(&[
        "export-grafana",
        "--warning-ledgers",
        "100",
        "--critical-ledgers",
        "100",
    ]);

    assert_eq!(output.status.code(), Some(10));
}

#[test]
fn rejects_empty_datasource_uid() {
    let output = run(&[
        "export-grafana",
        "--datasource-uid",
        "",
    ]);

    assert_eq!(output.status.code(), Some(10));
}
