# Port and adapter contracts

Start at [the port registry](../crates/sentinel-core/src/ports/mod.rs). The five traits in this directory are asynchronous and require `Send + Sync`. Cache, rate limiting and circuit breaking wrap a reader. They do not require additional traits. Implement the smallest interface the caller needs and keep transport details in [adapters](../crates/sentinel-core/src/adapters/).

## Calls and implementations

| Port | Caller contract | Implementations and failure handling |
| --- | --- | --- |
| [LedgerReader](../crates/sentinel-core/src/ports/reader.rs) | `get_latest_ledger` returns `LatestLedgerInfo`. Pass encoded keys to `get_ledger_entries` and match returned `RawLedgerEntry` values by key. `get_ledger_close_velocity` and `get_ledger_close_samples` provide timing data. Treat absent timing as unknown. | [SorobanRpcClient](../crates/sentinel-core/src/adapters/soroban_rpc.rs), [ReplayReader and SnapshotLedgerReader](../crates/sentinel-core/src/adapters/snapshot.rs), [MockLedgerReader](../crates/sentinel-core/src/ports/mock.rs). Distinguish an omitted key from a failed read. Preserve RPC errors and snapshot decoding failures. |
| [EventStreamReader](../crates/sentinel-core/src/ports/events.rs) | `get_contract_events` reads from a starting ledger. Follow cursors, remove duplicates and return ordered `ContractEvent` values. | `SorobanRpcClient` performs a bounded query. Propagate RPC or decoding errors so callers can distinguish incomplete reads from an empty event history. |
| [SimulationEngine](../crates/sentinel-core/src/ports/simulator.rs) | `simulate_transaction` estimates costs and returns `RentEstimate`. Simulation does not submit the envelope. | `SorobanRpcClient` and `MockSimulationEngine`. Propagate transport and response errors. Never substitute a zero fee for a failed estimate. |
| [TransactionSubmitter](../crates/sentinel-core/src/ports/submitter.rs) | `submit` uses `SubmissionPolicy` for send and polling deadlines. Inspect `SubmissionOutcome` even on success at the Rust result layer. | [SorobanRpcClient](../crates/sentinel-core/src/adapters/submitter.rs) and `MockTransactionSubmitter`. Record the hash for `Confirmed`, inspect result XDR for `Failed`, and reconcile `TimedOut` before retrying. Errors include `InvalidTransactionEnvelope`, `TransactionRejected` and `TransactionRetryExhausted`. |
| [AlertNotifier](../crates/sentinel-core/src/ports/notifier.rs) | `notify` filters a report using `AlertKind` and `AlertMinLevel`. `Ok(false)` means suppressed and `Ok(true)` means delivered. | [WebhookAlertNotifier](../crates/sentinel-core/src/adapters/webhook.rs) rejects invalid destinations with `InvalidRpcUrl`. Delivery failures use `RpcConnectionTimeout` or `RpcResponseError`. Track delivery separately from storage health. |

Reader wrappers also implement `LedgerReader`. [CachedLedgerReader](../crates/sentinel-core/src/ports/cache.rs) reuses reads, [RateLimitedLedgerReader](../crates/sentinel-core/src/ports/rate_limit.rs) limits request rate, [CircuitBreakerReader](../crates/sentinel-core/src/adapters/circuit_breaker.rs) can return `CircuitBreakerOpen`, and [MultiRpcFailoverReader](../crates/sentinel-core/src/adapters/failover_rpc.rs) selects among endpoints. Keep all endpoints on the same network. Test a new wrapper against missing entries and upstream errors as well as successful batches.

## Translating results into process status

The ports return [SentinelResult and SentinelError](../crates/sentinel-core/src/error.rs). The command selects the process status. [scan](../crates/sentinel-cli/src/commands/scan.rs) uses `exit_code_for_error` and `is_rpc_failure`. [check](../crates/sentinel-cli/src/commands/check.rs) distinguishes fleet and monitoring modes.

| Exit | Meaning | Automation |
| --- | --- | --- |
| 0 | `EXIT_OK`, successful command or healthy scan | Retain the report. With `--fail-on-risk critical`, Warn also exits 0. |
| 1 | `EXIT_WARN`, warning threshold reached in a normal scan | Schedule an extension and check the remaining ledgers. |
| 2 | `EXIT_CRITICAL_OR_ARCHIVED`, Critical or Archived, or a failing regression under `--fail-on-regression` | Inspect the report before acting. [audit-limits](../crates/sentinel-cli/src/commands/audit_limits.rs) uses 2 for a ceiling breach. Argument parsing can also exit 2 before a report exists. |
| 3 | Monitoring check reports UNKNOWN after a scan error or no resolved entries | Investigate coverage and connectivity. This is distinct from the archived metric value 3. |
| 10 | `EXIT_INVALID_ARGS`, invalid configuration or other scan errors outside the RPC group | Review the address, key, thresholds and endpoint. The scan mapper also sends `CircuitBreakerOpen` here. |
| 11 | `EXIT_RPC_FAILURE`, scan received `RpcConnectionTimeout`, `RpcResponseError` or `SerializationError` | Check provider health and response compatibility. Retry transient failures with backoff. |

The [dry-run command](../crates/sentinel-cli/src/commands/dry_run.rs) also defines `EXIT_RPC_UNREACHABLE` as 20. Do not apply the scan matrix to arbitrary subprocesses. For response procedures see the [operations runbook](OPERATIONS_RUNBOOK.md).
