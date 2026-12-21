use sentinel_core::adapters::{
    RetryPolicy, SorobanRpcClient, TransactionRecord,
};
use std::time::Duration;
use wiremock::matchers::{body_json, method};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn get_transactions_returns_typed_records_and_cursor() {
    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(body_json(serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "getTransactions",
            "params": {
                "startLedger": 100,
                "pagination": {
                    "cursor": "cursor-before",
                    "limit": 10
                }
            }
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "result": {
                    "transactions": [{
                        "txHash": "abc123",
                        "status": "SUCCESS",
                        "ledger": 101,
                        "createdAt": "2026-12-19T10:00:00Z",
                        "pagingToken": "cursor-after"
                    }],
                    "latestLedger": 105,
                    "oldestLedger": 1
                }
            })
        ))
        .expect(1)
        .mount(&server)
        .await;

    let client = SorobanRpcClient::new(server.uri());
    let page = client
        .get_transactions(Some(100), Some("cursor-before".into()), 10)
        .await
        .unwrap();

    assert_eq!(page.transactions.len(), 1);
    assert_eq!(page.transactions[0].status, "SUCCESS");
    assert_eq!(
        page.transactions[0].paging_token.as_deref(),
        Some("cursor-after")
    );
    assert_eq!(page.latest_ledger, Some(105));
}

#[tokio::test]
async fn get_transaction_handles_not_found_without_optional_fields() {
    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(body_json(serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "getTransaction",
            "params": { "hash": "missing-hash" }
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "result": {
                    "status": "NOT_FOUND"
                }
            })
        ))
        .expect(1)
        .mount(&server)
        .await;

    let client = SorobanRpcClient::new(server.uri());
    let transaction = client.get_transaction("missing-hash").await.unwrap();

    assert_eq!(transaction.status, "NOT_FOUND");
    assert!(transaction.tx_hash.is_none());
    assert!(transaction.ledger.is_none());
}

#[tokio::test]
async fn get_transaction_handles_failed_status() {
    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(body_json(serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "getTransaction",
            "params": { "hash": "failed-hash" }
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "result": {
                    "txHash": "failed-hash",
                    "status": "FAILED",
                    "ledger": 123
                }
            })
        ))
        .expect(1)
        .mount(&server)
        .await;

    let client = SorobanRpcClient::new(server.uri());
    let transaction = client.get_transaction("failed-hash").await.unwrap();

    assert_eq!(transaction.status, "FAILED");
    assert_eq!(transaction.ledger, Some(123));
}

#[tokio::test]
async fn transaction_page_limit_is_bounded() {
    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(body_json(serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "getTransactions",
            "params": {
                "pagination": {
                    "limit": 200
                }
            }
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "result": { "transactions": [] }
            })
        ))
        .expect(1)
        .mount(&server)
        .await;

    let client = SorobanRpcClient::new(server.uri());
    let page = client.get_transactions(None, None, 10_000).await.unwrap();

    assert!(page.transactions.is_empty());
}

#[tokio::test]
async fn get_transactions_rejects_zero_page_limit() {
    let client = SorobanRpcClient::new("http://127.0.0.1:1");

    assert!(client.get_transactions(None, None, 0).await.is_err());
}

#[tokio::test]
async fn get_transactions_retries_http_503() {
    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "result": { "transactions": [] }
            })
        ))
        .expect(1)
        .mount(&server)
        .await;

    let policy = RetryPolicy {
        max_retries: 2,
        base_delay: Duration::from_millis(1),
        max_delay: Duration::from_millis(2),
        jitter: sentinel_core::adapters::Jitter::None,
        seed: Some(1),
    };

    let client = SorobanRpcClient::new(server.uri()).with_retry_policy(policy);
    let page = client.get_transactions(None, None, 10).await.unwrap();

    assert!(page.transactions.is_empty());
}
