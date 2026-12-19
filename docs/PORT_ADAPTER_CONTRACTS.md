# Port and Adapter Contracts

This document describes the ports, adapters, error boundaries, CLI exit codes, and offline testing conventions used by Soroban Sentinel.

## 1. Architecture overview

Soroban Sentinel follows a Ports and Adapters (Hexagonal Architecture) approach.

- `sentinel-core` contains domain logic, use cases, port definitions, and infrastructure adapters.
- `sentinel-cli` provides command-line interfaces and invokes core use cases.
- Ports define capabilities required by the application.
- Adapters implement those capabilities using RPC, HTTP, storage, or other infrastructure.

Core business logic should depend on port traits rather than concrete infrastructure implementations.

## 2. Core ports

Port definitions are located in `crates/sentinel-core/src/ports/`.

### LedgerReader

File: `ports/reader.rs`

Purpose: Read the latest ledger information and retrieve ledger entries.

Primary methods:
- `get_latest_ledger`
- `get_ledger_entries`
- `get_ledger_close_velocity`
- `get_ledger_close_samples`

Implementations and decorators:
- `SorobanRpcClient` — RPC-backed ledger reader.
- `MockLedgerReader` — deterministic test implementation.
- `RateLimitedLedgerReader` — token-bucket rate-limiting decorator.
- `CachedLedgerReader` — in-memory caching decorator.

### SimulationEngine

File: `ports/simulator.rs`

Purpose: Simulate unsigned Soroban transactions and return resource and rent estimates.

Primary method:
- `simulate_transaction`

Implementation:
- `MockSimulationEngine` provides deterministic test results.

### TransactionSubmitter

File: `ports/submitter.rs`

Purpose: Submit an already-signed transaction envelope and report its outcome.

Primary method:
- `submit`

Implementation:
- `MockTransactionSubmitter` provides a configurable result for tests.

Submission outcomes include confirmed, failed, and timed-out transactions.

### EventStreamReader

File: `ports/events.rs`

Purpose: Retrieve contract events from a specified ledger sequence.

Primary method:
- `get_contract_events`

Implementations should return domain `ContractEvent` values and translate infrastructure errors into `SentinelError`.

### AlertNotifier

File: `ports/notifier.rs`

Purpose: Deliver storage-risk notifications.

Primary method:
- `notify`

Alert kinds:
- `Slack`
- `Discord`

Minimum alert levels:
- `Warn`
- `Critical`

Implementation:
- `WebhookAlertNotifier` in `adapters/webhook.rs`.

### RateLimitedLedgerReader

File: `ports/rate_limit.rs`

Purpose: Decorate a `LedgerReader` with token-bucket request pacing.

Important types:
- `RateLimiterConfig`
- `RateLimitConfigError`
- `RateLimitedLedgerReader`

The decorator implements `LedgerReader` and delegates operations after acquiring the required token.

### CachedLedgerReader

File: `ports/cache.rs`

Purpose: Decorate a `LedgerReader` with an in-memory cache.

Important types:
- `CachedLedgerReader`
- `CacheStats`

The cache tracks hits, misses, and evictions. Its underlying reader is accessible through `inner()`.

## 3. Thread-safety and object-safety

Port traits intended for asynchronous use require `Send + Sync`.

Methods use `async_trait` where asynchronous trait methods are needed.

Generic decorators such as `CachedLedgerReader<R>` and `RateLimitedLedgerReader<R>` accept concrete `LedgerReader` implementations. They are not required to be used as trait objects.

When introducing a new port:
1. Keep its interface focused on an application capability.
2. Use owned or borrowed domain values rather than infrastructure-specific response types where practical.
3. Require `Send + Sync` when the port is shared across asynchronous tasks.
4. Keep infrastructure-specific details inside adapters.
5. Provide a mock or deterministic test implementation where appropriate.

## 4. Error handling

Core errors are defined in `crates/sentinel-core/src/error.rs`.

Relevant variants include:

- `InvalidContractAddress`
- `InvalidXdrKey`
- `RpcConnectionTimeout`
- `RpcResponseError`
- `ContractInstanceNotFound`
- `CodeEntryNotFound`
- `SerializationError`
- `InvalidThresholdConfig`
- `InvalidArgument`
- `InvalidTransactionEnvelope`
- `TransactionRejected`
- `TransactionRetryExhausted`
- `InvalidRpcUrl`
- `SnapshotError`
- `WasmAnalysisError`
- `MissingNetworkConfig`
- `MalformedNetworkConfig`
- `UnexpectedNetworkConfigVariant`

Adapters should translate external failures into these domain errors rather than leaking arbitrary infrastructure errors into use cases.

## 5. CLI exit-code matrix

The principal scan exit codes are defined in `crates/sentinel-cli/src/commands/scan.rs`.

| Exit code | Meaning | Source |
|---:|---|---|
| 0 | Successful operation / all entries OK | `scan.rs` |
| 1 | One or more entries have WARN status | `scan.rs` |
| 2 | One or more entries are CRITICAL or ARCHIVED | `scan.rs` |
| 3 | Invalid monitoring invocation handled by the CLI entry point | `main.rs` |
| 10 | Invalid arguments, configuration, or input | `scan.rs`, command modules |
| 11 | RPC communication, timeout, or network failure | `scan.rs`, command modules |

`check` uses the scan status constants when producing fleet monitoring results. `audit_keys` also uses the shared invalid-argument and RPC-failure codes.

Do not assume every command uses every exit code. Check the command implementation before documenting or depending on its behavior.

## 6. Offline CLI integration testing

CLI integration tests should avoid live Stellar RPC dependencies.

Use:
- `wiremock` to provide deterministic HTTP responses.
- `assert_cmd` or `std::process::Command` to invoke the compiled CLI.
- `serde_json` to inspect JSON output.
- `tempfile` for temporary input and output files.

Example:

```rust
use assert_cmd::Command;
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn command_returns_json_from_mock_rpc() {
    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/rpc"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "result": {
                    "status": "healthy",
                    "latestLedger": 100
                }
            })
        ))
        .mount(&server)
        .await;

    let output = Command::cargo_bin("sentinel")
        .unwrap()
        .args([
            "doctor",
            "--rpc-url",
            &server.uri(),
            "--format",
            "json",
        ])
        .output()
        .unwrap();

    let body: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(body.is_object());
}
```

For commands that make multiple requests, configure each expected request explicitly and use `.expect(n)` where appropriate.

Tests should:
- Use local mock servers only.
- Avoid real API keys and credentials.
- Assert both output and exit status.
- Cover invalid input and failure responses.
- Avoid depending on request timing unless timing is the behavior under test.

## 7. Verification

Run focused tests first:

```bash
cargo test -p sentinel-core
cargo test -p sentinel-cli
```

Then run the workspace checks:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
```
