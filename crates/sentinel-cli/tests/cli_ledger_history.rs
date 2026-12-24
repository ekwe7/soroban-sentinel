use assert_cmd::Command;
use serde_json::{json, Value};
use std::str;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn ledger_history_args(server: &MockServer, format: &str) -> Vec<String> {
    vec![
        "ledger-history".to_string(),
        "--start-ledger".to_string(),
        "50".to_string(),
        "--limit".to_string(),
        "4".to_string(),
        "--rpc-url".to_string(),
        server.uri(),
        "--format".to_string(),
        format.to_string(),
    ]
}

async fn mount_history(server: &MockServer, response: Value) {
    Mock::given(method("POST"))
        .and(path("/"))
        .respond_with(move |request: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            assert_eq!(body["method"], "getLedgers");
            assert_eq!(body["params"]["startLedger"], 50);
            assert_eq!(body["params"]["pagination"]["limit"], 4);
            ResponseTemplate::new(200).set_body_json(response.clone())
        })
        .mount(server)
        .await;
}

fn fixture() -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 1,
        "result": {
            "ledgers": [
                {"sequence": 50, "ledgerCloseTime": "1700000000", "protocolVersion": 22},
                {"sequence": 51, "ledgerCloseTime": "1700000004", "protocolVersion": 22},
                {"sequence": 52, "ledgerCloseTime": "1700000014", "protocolVersion": 23},
                {"sequence": 53, "ledgerCloseTime": "1700000018", "protocolVersion": 23}
            ]
        }
    })
}

#[tokio::test]
async fn computes_close_time_statistics_and_formats_text_json_and_csv() {
    let server = MockServer::start().await;
    mount_history(&server, fixture()).await;

    let json_output = Command::cargo_bin("sentinel")
        .unwrap()
        .args(ledger_history_args(&server, "json"))
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let report: Value = serde_json::from_slice(&json_output).unwrap();
    assert_eq!(report["start_ledger"], 50);
    assert_eq!(report["requested_limit"], 4);
    assert_eq!(report["ledger_count"], 4);
    assert_eq!(report["interval_count"], 3);
    assert_eq!(report["min_interval_seconds"], 4.0);
    assert_eq!(report["median_interval_seconds"], 4.0);
    assert_eq!(report["p95_interval_seconds"], 10.0);
    assert_eq!(report["max_interval_seconds"], 10.0);
    assert!((report["jitter_seconds"].as_f64().unwrap() - 2.828427).abs() < 0.00001);
    assert_eq!(report["protocol_transitions"][0]["ledger"], 52);
    assert_eq!(report["protocol_transitions"][0]["from_protocol"], 22);
    assert_eq!(report["protocol_transitions"][0]["to_protocol"], 23);

    let text_output = Command::cargo_bin("sentinel")
        .unwrap()
        .args(ledger_history_args(&server, "text"))
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = str::from_utf8(&text_output).unwrap();
    assert!(text.contains("min 4.000, median 4.000, p95 10.000, max 10.000"));
    assert!(text.contains("Protocol transition at ledger 52: 22 -> 23"));

    let csv_output = Command::cargo_bin("sentinel")
        .unwrap()
        .args(ledger_history_args(&server, "csv"))
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let mut csv = csv::Reader::from_reader(csv_output.as_slice());
    let headers = csv.headers().unwrap().clone();
    assert_eq!(headers.get(0), Some("record_type"));
    assert_eq!(headers.get(7), Some("min_interval_seconds"));
    let rows: Vec<csv::StringRecord> = csv.records().map(Result::unwrap).collect();
    let summary = rows
        .iter()
        .find(|row| row.get(0) == Some("summary"))
        .unwrap();
    assert_eq!(summary.get(7), Some("4.0"));
    assert_eq!(summary.get(9), Some("10.0"));
    assert!((summary.get(11).unwrap().parse::<f64>().unwrap() - 2.828427).abs() < 0.00001);
    assert!(rows
        .iter()
        .any(|row| row.get(0) == Some("protocol_transition") && row.get(1) == Some("52")));
}

#[tokio::test]
async fn reports_empty_ranges_and_unsupported_get_ledgers() {
    for (response, diagnostic) in [
        (
            json!({"jsonrpc":"2.0","id":1,"result":{"ledgers":[]}}),
            "getLedgers returned no ledger headers",
        ),
        (
            json!({"jsonrpc":"2.0","id":1,"error":{"code":-32601,"message":"Method not found"}}),
            "does not support getLedgers",
        ),
    ] {
        let server = MockServer::start().await;
        mount_history(&server, response).await;
        Command::cargo_bin("sentinel")
            .unwrap()
            .args(ledger_history_args(&server, "text"))
            .assert()
            .code(11)
            .stderr(predicates::str::contains(diagnostic));
    }
}

#[tokio::test]
async fn paginates_ranges_larger_than_one_rpc_page() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/"))
        .respond_with(|request: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let start = body["params"]["startLedger"].as_u64().unwrap() as u32;
            let limit = body["params"]["pagination"]["limit"].as_u64().unwrap() as u32;
            let ledgers: Vec<Value> = (start..start + limit)
                .map(|sequence| {
                    json!({
                        "sequence": sequence,
                        "ledgerCloseTime": (1_700_000_000_u64 + u64::from(sequence)).to_string(),
                        "protocolVersion": 22
                    })
                })
                .collect();
            ResponseTemplate::new(200).set_body_json(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "result": {"ledgers": ledgers}
            }))
        })
        .expect(2)
        .mount(&server)
        .await;

    let output = Command::cargo_bin("sentinel")
        .unwrap()
        .args([
            "ledger-history",
            "--start-ledger",
            "50",
            "--limit",
            "201",
            "--rpc-url",
            &server.uri(),
            "--format",
            "json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let report: Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(report["ledger_count"], 201);
    assert_eq!(report["ledgers"][200]["sequence"], 250);
}
