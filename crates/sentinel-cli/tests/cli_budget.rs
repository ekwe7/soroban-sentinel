use assert_cmd::Command;
use predicates::prelude::*;
use sentinel_core::derive_contract_instance_key;
use serde_json::{json, Value};
use stellar_xdr::curr::{
    ContractDataDurability, ContractDataEntry, ContractExecutable, ExtensionPoint, Hash,
    LedgerEntryData, Limits, ScAddress, ScContractInstance, ScVal, WriteXdr,
};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

const LATEST: u32 = 5_000_000;

async fn fleet() -> (MockServer, String, String, u64) {
    let server = MockServer::start().await;
    let live = [21; 32];
    let expired = [22; 32];
    let instance = |id| {
        LedgerEntryData::ContractData(ContractDataEntry {
            ext: ExtensionPoint::V0,
            contract: ScAddress::Contract(Hash(id)),
            key: ScVal::LedgerKeyContractInstance,
            durability: ContractDataDurability::Persistent,
            val: ScVal::ContractInstance(ScContractInstance {
                executable: ContractExecutable::StellarAsset,
                storage: None,
            }),
        })
    };
    let bytes = instance(live).to_xdr(Limits::none()).unwrap().len() as u64;
    Mock::given(method("POST"))
        .respond_with(move |req: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            let result = match body["method"].as_str().unwrap() {
                "getLatestLedger" => json!({"sequence":LATEST,"protocolVersion":23}),
                "getLedgerEntries" => {
                    let key = body["params"]["keys"][0].as_str().unwrap();
                    let (id, until) = if key == derive_contract_instance_key(&live).unwrap() {
                        (live, LATEST + 10)
                    } else {
                        assert_eq!(key, derive_contract_instance_key(&expired).unwrap());
                        (expired, LATEST - 50)
                    };
                    json!({"latestLedger":LATEST,"entries":[{"key":key,
                    "xdr":instance(id).to_xdr_base64(Limits::none()).unwrap(),
                    "liveUntilLedgerSeq":until}]})
                }
                other => panic!("unexpected RPC {other}"),
            };
            ResponseTemplate::new(200)
                .set_body_json(json!({"jsonrpc":"2.0","id":body["id"],"result":result}))
        })
        .mount(&server)
        .await;
    (
        server,
        stellar_strkey::Contract(live).to_string(),
        stellar_strkey::Contract(expired).to_string(),
        bytes,
    )
}

#[tokio::test]
async fn live_contract_has_no_recovery_debt() {
    let (server, live, _, _) = fleet().await;
    let output = Command::cargo_bin("sentinel")
        .unwrap()
        .args([
            "budget",
            "--contract",
            &live,
            "--include-debt",
            "--rpc-url",
            &server.uri(),
            "--format",
            "json",
        ])
        .assert()
        .success();
    let report: Value = serde_json::from_slice(&output.get_output().stdout).unwrap();
    assert_eq!(report["contracts"][0]["recovery_debt_stroops"], 0);
    assert_eq!(report["recovery_debt_stroops"], 0);
    assert_eq!(report["total_stroops"], report["extension_stroops"]);
}

#[tokio::test]
async fn fleet_adds_expired_recovery_once_and_credits_restored_ttl() {
    let (server, live, expired, bytes) = fleet().await;
    let manifest = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(
        manifest.path(),
        format!("[[contracts]]\nid = '{live}'\n[[contracts]]\nid = '{expired}'\n"),
    )
    .unwrap();
    let run = |format: &str| {
        Command::cargo_bin("sentinel")
            .unwrap()
            .args([
                "budget",
                "--manifest",
                manifest.path().to_str().unwrap(),
                "--rpc-url",
                &server.uri(),
                "--days",
                "1",
                "--include-debt",
                "--rent-rate-per-kib",
                "1024",
                "--persistent-rent-denominator",
                "1",
                "--min-persistent-ttl",
                "20000",
                "--write-fee-per-entry",
                "10",
                "--format",
                format,
            ])
            .assert()
            .success()
    };
    let output = run("json");
    let report: Value = serde_json::from_slice(&output.get_output().stdout).unwrap();
    let extension = bytes * (17280 - 10) + 100;
    let debt = bytes * (50 + 20000) + 68 + 10;
    assert_eq!(report["contracts"][1]["recovery_debt_stroops"], debt);
    assert_eq!(report["contracts"][1]["extension_stroops"], 0);
    assert_eq!(report["recovery_debt_stroops"], debt);
    assert_eq!(report["extension_stroops"], extension);
    assert_eq!(report["total_stroops"], extension + debt);
    run("text")
        .stdout(predicate::str::contains(format!(
            "Fleet ongoing extension: {extension}"
        )))
        .stdout(predicate::str::contains(format!(
            "Fleet recovery debt (modeled): {debt}"
        )));
}

#[tokio::test]
async fn recovery_is_opt_in_for_expired_instances() {
    let (server, _, expired, _) = fleet().await;
    let output = Command::cargo_bin("sentinel")
        .unwrap()
        .args([
            "budget",
            "--contract",
            &expired,
            "--rpc-url",
            &server.uri(),
            "--format",
            "json",
        ])
        .assert()
        .success();
    let report: Value = serde_json::from_slice(&output.get_output().stdout).unwrap();
    assert!(report.get("recovery_debt_stroops").is_none());
    assert_eq!(report["total_stroops"], 0);
    assert_eq!(
        report["contracts"][0]["skipped_entries"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}
