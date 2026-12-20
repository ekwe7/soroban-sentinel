
use std::time::Duration;

use serde_json::Value;
use wiremock::matchers::{body_json, method};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn mock_rpc(server: &MockServer, delay_ms: u64) {
    Mock::given(method("POST"))
        .and(body_json(serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "getHealth"
        })))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_millis(delay_ms))
                .set_body_json(serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "result": {
                        "status": "healthy",
                        "latestLedger": 100
                    }
                })),
        )
        .mount(server)
        .await;
}

#[tokio::test]
async fn benchmark_compares_two_rpc_endpoints() {
    let primary = MockServer::start().await;
    let secondary = MockServer::start().await;

    mock_rpc(&primary, 5).await;
    mock_rpc(&secondary, 20).await;

    let output = tokio::process::Command::new(
        env!("CARGO_BIN_EXE_sentinel")
    )
    .args([
        "benchmark-rpc",
        "--rpc-url",
        &primary.uri(),
        "--compare-rpc-url",
        &secondary.uri(),
        "--requests",
        "3",
        "--format",
        "json",
    ])
    .output()
    .await
    .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let report: Value = serde_json::from_slice(&output.stdout).unwrap();

    assert_eq!(report["primary"]["requests"], 3);
    assert_eq!(report["comparison"]["requests"], 3);

    assert!(report["primary"]["p50_ms"].is_number());
    assert!(report["primary"]["p95_ms"].is_number());
    assert!(report["primary"]["p99_ms"].is_number());

    assert!(report["comparison"]["error_rate_percent"].is_number());
    assert!(
        report["comparison"]["throughput_requests_per_second"]
            .is_number()
    );
}

#[tokio::test]
async fn benchmark_rejects_invalid_comparison_url() {
    let server = MockServer::start().await;
    mock_rpc(&server, 1).await;

    let output = tokio::process::Command::new(
        env!("CARGO_BIN_EXE_sentinel")
    )
    .args([
        "benchmark-rpc",
        "--rpc-url",
        &server.uri(),
        "--compare-rpc-url",
        "ftp://invalid.example",
        "--requests",
        "1",
    ])
    .output()
    .await
    .unwrap();

    assert_eq!(output.status.code(), Some(10));
}

#[test]
fn benchmark_rejects_zero_requests() {
    let output = std::process::Command::new(
        env!("CARGO_BIN_EXE_sentinel")
    )
    .args([
        "benchmark-rpc",
        "--rpc-url",
        "http://127.0.0.1:8000",
        "--requests",
        "0",
    ])
    .output()
    .unwrap();

    assert_eq!(output.status.code(), Some(2));
}
