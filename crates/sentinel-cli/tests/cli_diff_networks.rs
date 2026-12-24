use assert_cmd::Command;
use predicates::prelude::*;
use stellar_xdr::curr::{
    ContractCodeEntry, ContractCodeEntryExt, ContractDataDurability, ContractDataEntry,
    ContractExecutable, ExtensionPoint, Hash, LedgerEntryData, Limits, ScAddress,
    ScContractInstance, ScVal, WriteXdr,
};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use sentinel_core::adapters::{derive_contract_code_key, derive_contract_instance_key};

fn make_instance_xdr(contract_id: [u8; 32], executable: ContractExecutable) -> String {
    let data = LedgerEntryData::ContractData(ContractDataEntry {
        ext: ExtensionPoint::V0,
        contract: ScAddress::Contract(Hash(contract_id)),
        key: ScVal::LedgerKeyContractInstance,
        durability: ContractDataDurability::Persistent,
        val: ScVal::ContractInstance(ScContractInstance {
            executable,
            storage: None,
        }),
    });
    data.to_xdr_base64(Limits::none()).unwrap()
}

async fn mock_network(
    contract_id: [u8; 32],
    latest_ledger: u32,
    live_until: u32,
    include_entry: bool,
) -> MockServer {
    let deployments = if include_entry {
        vec![(contract_id, ContractExecutable::StellarAsset)]
    } else {
        vec![]
    };
    fleet_network(deployments, latest_ledger, live_until).await
}

async fn fleet_network(
    deployments: Vec<([u8; 32], ContractExecutable)>,
    latest_ledger: u32,
    live_until: u32,
) -> MockServer {
    let server = MockServer::start().await;
    let mut entries_by_key = std::collections::BTreeMap::new();
    for (id, executable) in deployments {
        if let ContractExecutable::Wasm(hash) = &executable {
            let key = derive_contract_code_key(&hash.0).unwrap();
            let code = LedgerEntryData::ContractCode(ContractCodeEntry {
                ext: ContractCodeEntryExt::V0,
                hash: hash.clone(),
                code: b"\0asm\x01\0\0\0".to_vec().try_into().unwrap(),
            });
            entries_by_key.insert(key, code.to_xdr_base64(Limits::none()).unwrap());
        }
        entries_by_key.insert(
            derive_contract_instance_key(&id).unwrap(),
            make_instance_xdr(id, executable),
        );
    }
    Mock::given(method("POST"))
        .and(path("/"))
        .respond_with(move |request: &Request| {
            let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
            match body["method"].as_str().unwrap() {
                "getLatestLedger" => ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": body["id"],
                    "result": { "sequence": latest_ledger, "protocolVersion": 22 }
                })),
                "getLedgerEntries" => {
                    let keys = body["params"]["keys"].as_array().unwrap();
                    let entries: Vec<_> = entries_by_key
                        .iter()
                        .filter(|(key, _)| keys.iter().any(|k| k.as_str() == Some(key.as_str())))
                        .map(|(key, xdr)| {
                            serde_json::json!({
                                "key": key, "xdr": xdr,
                                "liveUntilLedgerSeq": live_until,
                                "lastModifiedLedgerSeq": latest_ledger.saturating_sub(100)
                            })
                        })
                        .collect();
                    ResponseTemplate::new(200).set_body_json(serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": body["id"],
                        "result": { "entries": entries }
                    }))
                }
                "getLedgers" => ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": body["id"],
                    "result": { "ledgers": [] }
                })),
                other => panic!("unexpected RPC method: {other}"),
            }
        })
        .mount(&server)
        .await;
    server
}

fn diff_command(
    contract_id: &str,
    network_a: &str,
    network_b: &str,
    rpc_a: &str,
    rpc_b: &str,
) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sentinel"));
    command.args([
        "diff-networks",
        contract_id,
        "--network-a",
        network_a,
        "--network-b",
        network_b,
        "--rpc-url-a",
        rpc_a,
        "--rpc-url-b",
        rpc_b,
    ]);
    command
}

#[tokio::test]
async fn diff_networks_reports_ttl_drift_and_returns_one() {
    let contract = [7; 32];
    let contract_id = stellar_strkey::Contract(contract).to_string();
    let a = mock_network(contract, 5_400_000, 5_600_000, true).await;
    let b = mock_network(contract, 5_400_000, 5_450_000, true).await;

    diff_command(&contract_id, "testnet", "mainnet", &a.uri(), &b.uri())
        .args(["--format", "json", "--ttl-drift-threshold", "100"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains("\"significant_changes\": 1"))
        .stdout(predicate::str::contains("TTL drift"));
}

#[tokio::test]
async fn diff_networks_returns_zero_for_identical_health() {
    let contract = [8; 32];
    let contract_id = stellar_strkey::Contract(contract).to_string();
    let a = mock_network(contract, 5_400_000, 5_600_000, true).await;
    let b = mock_network(contract, 5_400_000, 5_600_000, true).await;

    diff_command(&contract_id, "testnet", "mainnet", &a.uri(), &b.uri())
        .assert()
        .code(0)
        .stdout(predicate::str::contains("within threshold"));
}

#[tokio::test]
async fn diff_networks_treats_different_risk_statuses_as_significant() {
    let contract = [10; 32];
    let contract_id = stellar_strkey::Contract(contract).to_string();
    let a = mock_network(contract, 5_400_000, 5_400_010, true).await;
    let b = mock_network(contract, 5_400_000, 5_450_000, true).await;

    diff_command(&contract_id, "testnet", "mainnet", &a.uri(), &b.uri())
        .args(["--format", "json", "--ttl-drift-threshold", "100000"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "\"change\": \"risk status differs\"",
        ));
}

#[tokio::test]
async fn diff_networks_marks_keys_missing_on_one_network() {
    let contract = [9; 32];
    let contract_id = stellar_strkey::Contract(contract).to_string();
    let a = mock_network(contract, 5_400_000, 5_600_000, true).await;
    let b = mock_network(contract, 5_400_000, 0, false).await;

    diff_command(&contract_id, "testnet", "mainnet", &a.uri(), &b.uri())
        .assert()
        .code(1)
        .stdout(predicate::str::contains("missing from B"));
}

#[tokio::test]
async fn fleet_compares_hashes_drift_and_missing_deployments_in_manifest_order() {
    let first = [17; 32];
    let second = [18; 32];
    let a = fleet_network(
        vec![
            (first, ContractExecutable::Wasm(Hash([1; 32]))),
            (second, ContractExecutable::StellarAsset),
        ],
        1000,
        201000,
    )
    .await;
    let b = fleet_network(
        vec![(first, ContractExecutable::Wasm(Hash([2; 32])))],
        1000,
        51000,
    )
    .await;
    let first_id = stellar_strkey::Contract(first).to_string();
    let second_id = stellar_strkey::Contract(second).to_string();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sentinel.toml");
    std::fs::write(
        &file,
        format!("[[contracts]]\nid='{first_id}'\n[[contracts]]\nid='{second_id}'\n"),
    )
    .unwrap();
    let command = |format: &str| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_sentinel"));
        cmd.args(["diff-networks", "--config"]).arg(&file).args([
            "--rpc-url-a",
            &a.uri(),
            "--rpc-url-b",
            &b.uri(),
            "--format",
            format,
        ]);
        cmd
    };
    let output = command("json")
        .arg("--fail-on-wasm-mismatch")
        .assert()
        .code(2);
    let json: serde_json::Value = serde_json::from_slice(&output.get_output().stdout).unwrap();
    let reports = json["contracts"].as_array().unwrap();
    assert_eq!(reports.len(), 2);
    assert_eq!(reports[0]["contract_id"], first_id);
    assert_eq!(reports[0]["wasm_mismatch"], true);
    let entries = reports[0]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert!(entries
        .iter()
        .all(|e| e["remaining_ledgers_delta"] == -150000));
    assert_ne!(reports[0]["wasm_hash_a"], reports[0]["wasm_hash_b"]);
    assert_eq!(reports[0]["entries"][0]["remaining_ledgers_delta"], -150000);
    assert_ne!(
        reports[0]["entries"][0]["status_a"],
        reports[0]["entries"][0]["status_b"]
    );
    assert_eq!(reports[1]["contract_id"], second_id);
    assert_eq!(reports[1]["missing_b"], true);
    assert_eq!(reports[1]["wasm_mismatch"], false);
    for format in ["markdown", "text"] {
        command(format)
            .assert()
            .code(1)
            .stdout(predicate::str::contains("WASM mismatch"))
            .stdout(predicate::str::contains("missing deployment"))
            .stdout(predicate::str::contains("-150000"));
    }
}

#[tokio::test]
async fn hash_only_drift_is_gated_by_flag() {
    let id = [19; 32];
    let a = fleet_network(
        vec![(id, ContractExecutable::Wasm(Hash([3; 32])))],
        1000,
        201000,
    )
    .await;
    let b = fleet_network(
        vec![(id, ContractExecutable::Wasm(Hash([4; 32])))],
        1000,
        201000,
    )
    .await;
    let mut cmd = diff_command(
        &stellar_strkey::Contract(id).to_string(),
        "testnet",
        "mainnet",
        &a.uri(),
        &b.uri(),
    );
    cmd.assert()
        .code(0)
        .stdout(predicate::str::contains("WASM mismatch"));
    cmd.arg("--fail-on-wasm-mismatch").assert().code(2);
}
