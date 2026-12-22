use std::time::Duration;

use assert_cmd::Command;
use serde_json::Value;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn mock_rpc(delay: Duration) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_delay(delay).set_body_json(
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "result": { "status": "healthy" }
            }),
        ))
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn benchmark_rpc_json_reports_both_endpoints_and_comparison_deltas() {
    let primary = mock_rpc(Duration::from_millis(2)).await;
    let comparison = mock_rpc(Duration::from_millis(15)).await;
    let mut command = Command::cargo_bin("sentinel").unwrap();
    let output = command
        .args([
            "benchmark-rpc",
            "--rpc-url",
            &primary.uri(),
            "--compare-rpc-url",
            &comparison.uri(),
            "--requests",
            "6",
            "--concurrency",
            "2",
            "--format",
            "json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let report: Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(report["endpoints"].as_array().unwrap().len(), 2);
    for endpoint in report["endpoints"].as_array().unwrap() {
        assert_eq!(endpoint["requests"], 6);
        assert_eq!(endpoint["concurrency"], 2);
        assert_eq!(endpoint["successes"], 6);
        assert_eq!(endpoint["errors"], 0);
        assert_eq!(endpoint["error_rate"], 0.0);
        assert!(endpoint["rps"].as_f64().unwrap() > 0.0);
        assert!(endpoint["p50"].as_f64().is_some());
        assert!(endpoint["p95"].as_f64().is_some());
        assert!(endpoint["p99"].as_f64().is_some());
    }
    assert!(report["comparison_deltas"]["p50_ms"].as_f64().is_some());
    assert!(report["comparison_deltas"]["p95_ms"].as_f64().is_some());
    assert!(report["comparison_deltas"]["p99_ms"].as_f64().is_some());
    assert!(report["comparison_deltas"]["error_rate"].as_f64().is_some());
    assert!(report["comparison_deltas"]["rps"].as_f64().is_some());
    assert_eq!(primary.received_requests().await.unwrap().len(), 6);
    assert_eq!(comparison.received_requests().await.unwrap().len(), 6);
}

#[tokio::test]
async fn benchmark_rpc_text_prints_side_by_side_table() {
    let primary = mock_rpc(Duration::ZERO).await;
    let comparison = mock_rpc(Duration::ZERO).await;
    let mut command = Command::cargo_bin("sentinel").unwrap();
    command
        .args([
            "benchmark-rpc",
            "--rpc-url",
            &primary.uri(),
            "--compare-rpc-url",
            &comparison.uri(),
            "--requests",
            "2",
            "--concurrency",
            "1",
        ])
        .assert()
        .success()
        .stdout(predicates::str::contains("primary"))
        .stdout(predicates::str::contains("comparison"))
        .stdout(predicates::str::contains("error rate"));
}

#[test]
fn benchmark_rpc_rejects_invalid_comparison_url() {
    let mut command = Command::cargo_bin("sentinel").unwrap();
    command
        .args([
            "benchmark-rpc",
            "--rpc-url",
            "http://127.0.0.1:1",
            "--compare-rpc-url",
            "ftp://example.com/rpc",
            "--requests",
            "1",
        ])
        .assert()
        .code(10)
        .stderr(predicates::str::contains("invalid RPC endpoint"));
}
