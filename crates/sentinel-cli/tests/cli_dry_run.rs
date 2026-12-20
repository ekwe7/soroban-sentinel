use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use assert_cmd::Command;
use predicates::prelude::*;

static NEXT: AtomicUsize = AtomicUsize::new(0);

const CONTRACT_ID: &str =
    "CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAD2KM";

fn temp_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "sentinel-dry-run-{name}-{}-{}.toml",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

#[test]
fn dry_run_rejects_invalid_contract_id() {
    Command::cargo_bin("sentinel")
        .unwrap()
        .args(["dry-run", "not-a-contract"])
        .assert()
        .code(10)
        .stderr(predicate::str::contains("invalid contract ID"));
}

#[test]
fn dry_run_rejects_malformed_fleet_manifest() {
    let config = temp_path("invalid");
    fs::write(&config, "this is not valid TOML = [").unwrap();

    Command::cargo_bin("sentinel")
        .unwrap()
        .args(["dry-run", "--config"])
        .arg(&config)
        .assert()
        .code(10)
        .stderr(predicate::str::contains("invalid fleet manifest"));

    fs::remove_file(config).unwrap();
}

#[test]
fn dry_run_single_contract_reports_unreachable_rpc() {
    Command::cargo_bin("sentinel")
        .unwrap()
        .args([
            "dry-run",
            CONTRACT_ID,
            "--rpc-url",
            "http://127.0.0.1:1",
            "--format",
            "json",
        ])
        .assert()
        .code(11)
        .stdout(predicate::str::contains("\"mode\": \"single-contract\""))
        .stdout(predicate::str::contains("\"healthy\": false"));
}

#[test]
fn dry_run_fleet_reports_unreachable_rpc() {
    let config = temp_path("fleet");

    let contents = format!(
        r#"
[defaults]
network = "testnet"
rpc_url = "http://127.0.0.1:1"

[[contracts]]
id = "{CONTRACT_ID}"
"#
    );

    fs::write(&config, contents).unwrap();

    Command::cargo_bin("sentinel")
        .unwrap()
        .args(["dry-run", "--config"])
        .arg(&config)
        .args(["--format", "json"])
        .assert()
        .code(11)
        .stdout(predicate::str::contains("\"mode\": \"fleet\""))
        .stdout(predicate::str::contains("\"contracts\": 1"));

    fs::remove_file(config).unwrap();
}
