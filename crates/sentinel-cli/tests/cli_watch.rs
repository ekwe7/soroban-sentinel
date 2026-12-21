use assert_cmd::Command;
use predicates::prelude::*;
use sentinel_core::adapters::{derive_contract_instance_key, derive_persistent_symbol_key};
use stellar_xdr::curr::{ContractDataDurability, ScSymbol, ScVal};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;

fn served_state(
    contract_id: [u8; 32],
    instance_live_until: u32,
    counter_live_until: u32,
) -> Vec<common::ServedEntry> {
    let counter = ScVal::Symbol(ScSymbol("COUNTER".try_into().unwrap()));
    vec![
        (
            derive_contract_instance_key(&contract_id).unwrap(),
            common::instance_entry_xdr(contract_id, None),
            instance_live_until,
        ),
        (
            derive_persistent_symbol_key(&contract_id, "COUNTER").unwrap(),
            common::data_entry_xdr(contract_id, counter, ContractDataDurability::Persistent),
            counter_live_until,
        ),
    ]
}

// Two scans against changing ledger data: full report, then only the transitions
#[ignore = "requires unification of PR #105 diff watcher with PR #133/#213 incident dispatch watcher"]
#[tokio::test]
async fn test_cli_watch_prints_transitions_between_scans() {
    let mock_server = MockServer::start().await;
    let contract_id = [100u8; 32];
    let contract_strkey = stellar_strkey::Contract(contract_id).to_string();
    common::mount_ledger_sequence(
        &mock_server,
        vec![
            // instance 200,000 left (OK); COUNTER 100,000 left (WARN)
            (5_400_000, served_state(contract_id, 5_600_000, 5_500_000)),
            // instance now 50,000 left (WARN); COUNTER bumped to 400,000 left (OK)
            (5_550_000, served_state(contract_id, 5_600_000, 5_950_000)),
        ],
    )
    .await;

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use assert_cmd::Command;
use predicates::prelude::*;
use sentinel_core::adapters::derive_contract_instance_key;
use serde_json::{json, Value};
use stellar_strkey::Contract;
use stellar_xdr::curr::{
    ContractDataDurability, ContractDataEntry, ContractExecutable, ExtensionPoint, Hash,
    LedgerEntryData, Limits, ScAddress, ScContractInstance, ScVal, WriteXdr,
};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

static NEXT_MANIFEST: AtomicUsize = AtomicUsize::new(0);

struct ManifestFile(PathBuf);

impl ManifestFile {
    fn new(contents: String) -> Self {
        let file = std::env::temp_dir().join(format!(
            "sentinel-watch-{}-{}.toml",
            std::process::id(),
            NEXT_MANIFEST.fetch_add(1, Ordering::Relaxed)
        ));
        fs::write(&file, contents).unwrap();
        Self(file)
    }

    fn command(&self) -> Command {
        let mut command = Command::cargo_bin("sentinel").unwrap();
        command
            .args([
                "watch",
                "--interval",
                "1",
                "--max-iterations",
                "2",
                "--max-consecutive-failures",
                "1",
                "--config",
            ])
            .arg(&self.0)
            .env_remove("SOROBAN_RPC_URL");
        command
    }
}

impl Drop for ManifestFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn contract(bytes: [u8; 32], name: &str) -> String {
    format!(
        "[[contracts]]\nid = '{}'\nname = '{name}'\n",
        stellar_strkey::Contract(bytes)
    )
}

fn instance_entry(id: [u8; 32], ttl: u32) -> Value {
    let xdr = LedgerEntryData::ContractData(ContractDataEntry {
        ext: ExtensionPoint::V0,
        contract: ScAddress::Contract(Hash(id)),
        key: ScVal::LedgerKeyContractInstance,
        durability: ContractDataDurability::Persistent,
        val: ScVal::ContractInstance(ScContractInstance {
            executable: ContractExecutable::StellarAsset,
            storage: None,
        }),
    })
    .to_xdr_base64(Limits::none())
    .unwrap();
    json!({
        "key": derive_contract_instance_key(&id).unwrap(),
        "xdr": xdr,
        "liveUntilLedgerSeq": ttl,
        "lastModifiedLedgerSeq": 900
    })
}

async fn mock_fleet() -> MockServer {
    let server = MockServer::start().await;
    let warning = instance_entry([1; 32], 51_000);
    let critical = instance_entry([2; 32], 10_000);
    let ok = instance_entry([4; 32], 200_000);
    Mock::given(method("POST"))
        .respond_with(move |req: &wiremock::Request| {
            let call: Value = serde_json::from_slice(&req.body).unwrap();
            let response = match call["method"].as_str().unwrap() {
                "getLatestLedger" => json!({"result": {"sequence": 1000, "protocolVersion": 22}}),
                "getLedgers" => json!({"result": {"ledgers": []}}),
                "getLedgerEntries" => {
                    let key = &call["params"]["keys"][0];
                    if let Some(entry) = [&warning, &critical, &ok]
                        .into_iter()
                        .find(|entry| &entry["key"] == key)
                    {
                        json!({"result": {"latestLedger": 1000, "entries": [entry]}})
                    } else {
                        json!({"error": {"code": -32602, "message": "mock RPC failure"}})
                    }
                }
                method => panic!("Unexpected method {method}"),
            };
            let mut response = response;
            response["jsonrpc"] = json!("2.0");
            response["id"] = call["id"].clone();
            ResponseTemplate::new(200).set_body_json(response)
        })
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn polls_even_after_partial_failure() {
    let server = mock_fleet().await;
    let manifest = ManifestFile::new(format!(
        "[defaults]\nrpc_url = '{}'\n{}{}{}",
        server.uri(),
        contract([1; 32], "Token"),
        contract([2; 32], "Pool"),
        contract([3; 32], "Offline")
    ));
    let output = manifest
        .command()
        .args(["--format", "json"])
        .assert()
        .success();
    let text = std::str::from_utf8(&output.get_output().stdout).unwrap();
    assert_eq!(text.lines().count(), 2);
    for line in text.lines() {
        let value: Value = serde_json::from_str(line).unwrap();
        let rows = value["contracts"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows.iter().filter(|r| r.get("error").is_some()).count(), 1);
    }
}

#[test]
fn validates_targets() {
    let bad = ManifestFile::new("bad = true".into());
    bad.command()
        .assert()
        .failure()
        .stderr(predicate::str::contains("Error"));
    bad.command()
        .arg(stellar_strkey::Contract([1; 32]).to_string())
        .assert()
        .failure();
    Command::cargo_bin("sentinel")
        .unwrap()
        .arg("watch")
        .assert()
        .failure();
}

#[tokio::test]
async fn watch_state_file_prevents_duplicate_alerts_across_restarts() {
    let rpc = MockServer::start().await;
    let webhook = MockServer::start().await;
    let contract_bytes = [8u8; 32];
    let contract = Contract(contract_bytes).to_string();
    let key = derive_contract_instance_key(&contract_bytes).unwrap();
    let xdr = instance_entry(contract_bytes, 1000)["xdr"].clone();
    Mock::given(method("POST"))
        .and(path("/"))
        .respond_with(move |request: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            match body["method"].as_str().unwrap() {
                "getLatestLedger" => ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"jsonrpc":"2.0","id":1,"result":{"sequence":100,"protocolVersion":22}}),
                ),
                "getLedgerEntries" => ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"jsonrpc":"2.0","id":1,"result":{"latestLedger":100,"entries":[{"key":key,"xdr":xdr,"liveUntilLedgerSeq":1000,"lastModifiedLedgerSeq":90}]}}),
                ),
                "getLedgers" => ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"jsonrpc":"2.0","id":1,"result":{"ledgers":[]}}),
                ),
                method => panic!("unexpected method: {method}"),
            }
        })
        .mount(&rpc)
        .await;
    Mock::given(method("POST"))
        .and(path("/hooks/alert"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&webhook)
        .await;

    let dir = tempfile::tempdir().unwrap();
    let state_file = dir.path().join("watch-state.json");
    let webhook_url = format!("{}/hooks/alert", webhook.uri());
    for run in 0..2 {
        Command::cargo_bin("sentinel")
            .unwrap()
            .args([
                "watch",
                &contract,
                "--rpc-url",
                &rpc.uri(),
                "--interval",
                "1",
                "--max-iterations",
                "1",
                "--state-file",
                state_file.to_str().unwrap(),
                "--alert-mattermost",
                &webhook_url,
            ])
            .assert()
            .success();
        let _ = run;
    }
    // State persisted with version 1, and the breaching key alerted only once.
    let state: Value =
        serde_json::from_str(&std::fs::read_to_string(&state_file).unwrap()).unwrap();
    assert_eq!(state["version"], 1);
    assert!(!state["reported"].as_object().unwrap().is_empty());
    let requests = webhook.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1, "duplicate alert fired after restart");
}

#[tokio::test]
async fn watch_corrupted_state_file_warns_and_starts_fresh() {
    let rpc = MockServer::start().await;
    let contract_bytes = [8u8; 32];
    let contract = Contract(contract_bytes).to_string();
    let key = derive_contract_instance_key(&contract_bytes).unwrap();
    let xdr = instance_entry(contract_bytes, 1000)["xdr"].clone();
    Mock::given(method("POST"))
        .and(path("/"))
        .respond_with(move |request: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            match body["method"].as_str().unwrap() {
                "getLatestLedger" => ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"jsonrpc":"2.0","id":1,"result":{"sequence":100,"protocolVersion":22}}),
                ),
                "getLedgerEntries" => ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"jsonrpc":"2.0","id":1,"result":{"latestLedger":100,"entries":[{"key":key,"xdr":xdr,"liveUntilLedgerSeq":1000000,"lastModifiedLedgerSeq":90}]}}),
                ),
                "getLedgers" => ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"jsonrpc":"2.0","id":1,"result":{"ledgers":[]}}),
                ),
                method => panic!("unexpected method: {method}"),
            }
        })
        .mount(&rpc)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let state_file = dir.path().join("watch-state.json");
    std::fs::write(&state_file, "not json at all").unwrap();
    let output = Command::cargo_bin("sentinel")
        .unwrap()
        .args([
            "watch",
            &contract_strkey,
            "--rpc-url",
            &mock_server.uri(),
            "--key",
            "COUNTER",
            "--interval",
            "10",
            "--max-iterations",
            "2",
        ])
        .timeout(std::time::Duration::from_secs(60))
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).unwrap();
    // Exit code reflects the last scan: the instance is now WARN.
    assert_eq!(output.status.code(), Some(1), "{stdout}");
    assert!(stdout.contains("Initial scan"));
    assert!(stdout.contains("Summary: 2 entries checked. 1 OK, 1 WARN, 0 CRITICAL/ARCHIVED."));
    assert!(stdout.contains("] Contract Instance: status OK -> WARN"));
    assert!(stdout.contains("] Persistent Key: COUNTER: status WARN -> OK"));
    assert!(stdout.contains(
        "] Persistent Key: COUNTER: live_until 5,500,000 -> 5,950,000 (+450,000 ledgers, bumped)"
    ));
    // The second scan prints transitions only, not a second table.
    assert_eq!(stdout.matches("Entry Description").count(), 1);
}

// Invalid watch flags exit 10 before any RPC request
#[ignore = "requires unification of PR #105 diff watcher with PR #133/#213 incident dispatch watcher"]
#[tokio::test]
async fn test_cli_watch_rejects_invalid_flags_before_rpc() {
    let mock_server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&mock_server)
        .await;
    let contract_strkey = stellar_strkey::Contract([101u8; 32]).to_string();

    for extra in [
        vec!["--interval", "5"],
        vec!["--interval", "86401"],
        vec!["--max-consecutive-failures", "0"],
        vec!["--max-iterations", "0"],
        vec!["--format", "markdown"],
        vec!["--rpc-timeout", "0"],
    ] {
        Command::cargo_bin("sentinel")
            .unwrap()
            .args(["watch", &contract_strkey, "--rpc-url", &mock_server.uri()])
            .args(&extra)
            .assert()
            .code(10);
    }
    mock_server.verify().await;
}

#[ignore = "requires unification of PR #105 diff watcher with PR #133/#213 incident dispatch watcher"]
#[test]
fn test_cli_watch_help() {
    Command::cargo_bin("sentinel")
        .unwrap()
        .args(["watch", "--help"])
        .assert()
        .code(0)
        .stdout(predicate::str::contains("--interval <SECS>"))
        .stdout(predicate::str::contains("--max-iterations <N>"))
        .stdout(predicate::str::contains("--max-consecutive-failures <N>"))
        .stdout(predicate::str::contains("--temp-key <SYMBOL>"))
        .stdout(predicate::str::contains("SIGTERM"));
}

// SIGTERM or Ctrl-C (SIGINT) stops a running watch cleanly with the last scan's risk code
#[ignore = "requires unification of PR #105 diff watcher with PR #133/#213 incident dispatch watcher"]
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_cli_watch_sigterm_and_sigint_exit_cleanly_with_last_status() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;

    let mock_server = MockServer::start().await;
    let contract_id = [102u8; 32];
    let contract_strkey = stellar_strkey::Contract(contract_id).to_string();
    // COUNTER 10,000 left -> CRITICAL
    common::mount_ledger(
        &mock_server,
        5_400_000,
        served_state(contract_id, 5_600_000, 5_410_000),
    )
    .await;

    for signal in ["-TERM", "-INT"] {
        let mut child = std::process::Command::new(assert_cmd::cargo::cargo_bin("sentinel"))
            .args([
                "watch",
                &contract_strkey,
                "--rpc-url",
                &mock_server.uri(),
                "--key",
                "COUNTER",
                "--interval",
                "3600",
                "--format",
                "json",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();

        // Wait for the first NDJSON report line, then signal while the loop waits for its
        // next tick.
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut first_line = String::new();
        tokio::task::block_in_place(|| stdout.read_line(&mut first_line)).unwrap();
        let report: serde_json::Value = serde_json::from_str(&first_line).unwrap();
        assert_eq!(report["type"], "report");
        assert_eq!(report["report"]["summary"]["critical"], 1);

        let killed = std::process::Command::new("kill")
            .args([signal, &child.id().to_string()])
            .status()
            .unwrap();
        assert!(killed.success());

        let status = tokio::task::block_in_place(|| child.wait()).unwrap();
        assert_eq!(
            status.code(),
            Some(2),
            "{signal}: exits with the last scan's CRITICAL code"
        );
    }
            &contract,
            "--rpc-url",
            &rpc.uri(),
            "--interval",
            "1",
            "--max-iterations",
            "1",
            "--state-file",
            state_file.to_str().unwrap(),
        ])
        .assert()
        .success()
        .get_output()
        .stderr
        .clone();
    assert!(String::from_utf8_lossy(&output).contains("corrupted watch state file"));
    // Fresh valid state was written over the corrupted file.
    let state: Value =
        serde_json::from_str(&std::fs::read_to_string(&state_file).unwrap()).unwrap();
    assert_eq!(state["version"], 1);
}

/// A window from `from` to `to` minutes relative to the current UTC time.
fn window_around_now(from: i64, to: i64) -> String {
    let since_epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let now = (since_epoch.as_secs() / 60) as i64;
    let clock = |offset: i64| {
        let minute = (now + offset).rem_euclid(1_440);
        format!("{:02}:{:02}", minute / 60, minute % 60)
    };
    format!("{}-{}", clock(from), clock(to))
}

#[tokio::test]
async fn maintenance_window_suppresses_only_warn_alerts_while_active() {
    let rpc = mock_fleet().await;
    let manifest = ManifestFile::new(format!(
        "[defaults]\nrpc_url = '{}'\n{}{}",
        rpc.uri(),
        contract([1; 32], "Warning"),
        contract([2; 32], "Critical")
    ));
    for (window, state, alerts) in [
        (window_around_now(-60, 60), "active", 1),
        (window_around_now(120, 180), "inactive", 2),
    ] {
        let webhook = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&webhook)
            .await;
        let expected = format!("Maintenance window: {state}");
        manifest
            .command()
            .args(["--alert-mattermost", &webhook.uri()])
            .args(["--maintenance-window", &window, "--suppress-warn-in-window"])
            .assert()
            .success()
            .stderr(predicate::str::contains(expected));
        assert_eq!(webhook.received_requests().await.unwrap().len(), alerts);
    }
}

/// Mock RPC whose contract instance TTL is `first_ttl` on the first poll and
/// `later_ttl` on every later poll.
async fn mock_watch_sequence(
    contract_bytes: [u8; 32],
    first_ttl: u32,
    later_ttl: u32,
) -> MockServer {
    let server = MockServer::start().await;
    let first = instance_entry(contract_bytes, first_ttl);
    let later = instance_entry(contract_bytes, later_ttl);
    let polls = std::sync::Arc::new(AtomicUsize::new(0));
    let polls_for_ledger = std::sync::Arc::clone(&polls);
    Mock::given(method("POST"))
        .respond_with(move |req: &wiremock::Request| {
            let call: Value = serde_json::from_slice(&req.body).unwrap();
            let polls_entry = std::sync::Arc::clone(&polls);
            let mut response = match call["method"].as_str().unwrap() {
                "getLatestLedger" => {
                    polls_for_ledger.fetch_add(1, Ordering::SeqCst);
                    json!({"result": {"sequence": 1000, "protocolVersion": 22}})
                }
                "getLedgers" => json!({"result": {"ledgers": []}}),
                "getLedgerEntries" => {
                    let entry = if polls_entry.load(Ordering::SeqCst) <= 1 {
                        &first
                    } else {
                        &later
                    };
                    assert_eq!(&call["params"]["keys"][0], &entry["key"]);
                    json!({"result": {"latestLedger": 1000, "entries": [entry]}})
                }
                method => panic!("Unexpected method {method}"),
            };
            response["jsonrpc"] = json!("2.0");
            response["id"] = call["id"].clone();
            ResponseTemplate::new(200).set_body_json(response)
        })
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn summary_only_reports_transitions_and_suppresses_tables() {
    let bytes = [9u8; 32];
    let contract = Contract(bytes).to_string();
    let server = mock_watch_sequence(bytes, 200_000, 51_000).await;
    let output = Command::cargo_bin("sentinel")
        .unwrap()
        .args([
            "watch",
            &contract,
            "--rpc-url",
            &server.uri(),
            "--interval",
            "1",
            "--max-iterations",
            "2",
            "--summary-only",
            "--format",
            "text",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8(output).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 3, "unexpected output:\n{text}");
    assert!(
        lines[0].starts_with("SUMMARY ") && lines[0].contains("status=OK"),
        "{text}"
    );
    assert!(
        lines[1].starts_with("TRANSITION ")
            && lines[1].contains(&contract)
            && lines[1].contains("OK -> WARN"),
        "{text}"
    );
    assert!(
        lines[2].starts_with("SUMMARY ") && lines[2].contains("status=WARN"),
        "{text}"
    );
    assert!(!text.contains("+--") && !text.contains("---"), "{text}");
}

#[tokio::test]
async fn summary_only_json_emits_compact_lines_with_transitions() {
    let bytes = [10u8; 32];
    let contract = Contract(bytes).to_string();
    let server = mock_watch_sequence(bytes, 200_000, 51_000).await;
    let output = Command::cargo_bin("sentinel")
        .unwrap()
        .args([
            "watch",
            &contract,
            "--rpc-url",
            &server.uri(),
            "--interval",
            "1",
            "--max-iterations",
            "2",
            "--summary-only",
            "--format",
            "json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8(output).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "unexpected output:\n{text}");
    let first: Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(first["overall_status"], "OK");
    assert_eq!(first["ok"], 1);
    assert_eq!(first["transitions"].as_array().unwrap().len(), 0);
    let second: Value = serde_json::from_str(lines[1]).unwrap();
    assert_eq!(second["overall_status"], "WARN");
    assert_eq!(second["warn"], 1);
    let transitions = second["transitions"].as_array().unwrap();
    assert_eq!(transitions.len(), 1);
    assert_eq!(transitions[0]["from"], "OK");
    assert_eq!(transitions[0]["to"], "WARN");
}

#[tokio::test]
async fn global_quiet_suppresses_unchanged_watch_tables() {
    let bytes = [11u8; 32];
    let contract = Contract(bytes).to_string();
    let server = mock_watch_sequence(bytes, 200_000, 200_000).await;
    let output = Command::cargo_bin("sentinel")
        .unwrap()
        .args([
            "--quiet",
            "watch",
            &contract,
            "--rpc-url",
            &server.uri(),
            "--interval",
            "1",
            "--max-iterations",
            "2",
            "--format",
            "text",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8(output).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "unexpected output:\n{text}");
    for line in &lines {
        assert!(line.starts_with("SUMMARY "), "{text}");
    }
    assert!(!text.contains("TRANSITION"), "{text}");
    assert!(!text.contains("+--") && !text.contains("---"), "{text}");
}

#[test]
fn maintenance_window_rejects_malformed_ranges() {
    Command::cargo_bin("sentinel")
        .unwrap()
        .arg("watch")
        .arg(Contract([1; 32]).to_string())
        .args(["--maintenance-window", "25:00-26:00"])
        .assert()
        .code(10);
}
