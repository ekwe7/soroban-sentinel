//! Compare a contract's observed storage health across two RPC networks.

use std::collections::{BTreeMap, BTreeSet};

use sentinel_core::adapters::SorobanRpcClient;
use sentinel_core::domain::{Durability, EntryType, RiskLevel};
use sentinel_core::error::SentinelError;
use sentinel_core::usecases::{ScanContractUseCase, ScanRequest, StorageEntryReport};
use serde::Serialize;

use crate::args::DiffNetworksArgs;
use crate::commands::{resolve_rpc_url, EXIT_INVALID_ARGS, EXIT_OK, EXIT_RPC_FAILURE, EXIT_WARN};

#[derive(Debug, Serialize)]
struct NetworkDiffReport {
    contract_id: String,
    network_a: String,
    network_b: String,
    missing_a: bool,
    missing_b: bool,
    wasm_hash_a: Option<String>,
    wasm_hash_b: Option<String>,
    wasm_mismatch: bool,
    latest_ledger_a: u32,
    latest_ledger_b: u32,
    ttl_drift_threshold: u32,
    significant_changes: usize,
    entries: Vec<NetworkEntryDiff>,
}

#[derive(Debug, Serialize)]
struct NetworkEntryDiff {
    key: String,
    durability_a: Option<Durability>,
    durability_b: Option<Durability>,
    entry_type_a: Option<EntryType>,
    entry_type_b: Option<EntryType>,
    status_a: Option<RiskLevel>,
    status_b: Option<RiskLevel>,
    remaining_ledgers_a: Option<i64>,
    remaining_ledgers_b: Option<i64>,
    remaining_ledgers_delta: Option<i64>,
    change: String,
    significant: bool,
}

pub async fn run_diff_networks(args: DiffNetworksArgs) -> i32 {
    let rpc_url_a = match resolve_rpc_url(&args.network_a, args.rpc_url_a.as_deref()) {
        Ok(url) => url,
        Err(_) => {
            eprintln!("Error resolving network A; use a supported network or valid --rpc-url-a");
            return EXIT_INVALID_ARGS;
        }
    };
    let rpc_url_b = match resolve_rpc_url(&args.network_b, args.rpc_url_b.as_deref()) {
        Ok(url) => url,
        Err(_) => {
            eprintln!("Error resolving network B; use a supported network or valid --rpc-url-b");
            return EXIT_INVALID_ARGS;
        }
    };

    let requests = if let Some(path) = &args.config {
        match crate::config::load_manifest(path, None) {
            Ok(fleet) => fleet.contracts.into_iter().map(|c| c.request).collect(),
            Err(error) => {
                eprintln!("Invalid fleet: {error}");
                return EXIT_INVALID_ARGS;
            }
        }
    } else {
        vec![
            ScanRequest::new(args.contract_id.as_deref().expect("required by clap"))
                .with_persistent_symbols(args.key.clone())
                .with_persistent_xdr_keys(args.key_xdr.clone())
                .with_persistent_key_exprs(args.key_expr.clone()),
        ]
    };

    // Both networks run together. Bound fleet fan-out and preserve manifest order.
    let mut reports = Vec::with_capacity(requests.len());
    for batch in requests.chunks(8) {
        let mut tasks = Vec::new();
        for request in batch {
            tasks.push(tokio::spawn(compare_contract(
                args.clone(),
                request.clone(),
                rpc_url_a.clone(),
                rpc_url_b.clone(),
            )));
        }
        for task in tasks {
            match task.await {
                Ok(Ok(report)) => reports.push(report),
                Ok(Err(code)) => return code,
                Err(error) => {
                    eprintln!("Network comparison failed: {error}");
                    return EXIT_RPC_FAILURE;
                }
            }
        }
    }

    if args.format == "json" {
        let result = if args.config.is_some() {
            serde_json::to_string_pretty(&serde_json::json!({"contracts": reports}))
        } else {
            serde_json::to_string_pretty(&reports[0])
        };
        match result {
            Ok(json) => println!("{json}"),
            Err(error) => {
                eprintln!("Error serializing comparison: {error}");
                return EXIT_RPC_FAILURE;
            }
        }
    } else {
        for report in &reports {
            render_table(report, args.format == "markdown");
        }
    }
    if args.fail_on_wasm_mismatch && reports.iter().any(|r| r.wasm_mismatch) {
        crate::commands::EXIT_CRITICAL_OR_ARCHIVED
    } else if reports
        .iter()
        .any(|r| r.significant_changes > 0 || r.missing_a || r.missing_b)
    {
        EXIT_WARN
    } else {
        EXIT_OK
    }
}

async fn compare_contract(
    args: DiffNetworksArgs,
    request: ScanRequest,
    rpc_url_a: String,
    rpc_url_b: String,
) -> Result<NetworkDiffReport, i32> {
    let request_a = request.clone().with_network(&args.network_a);
    let request_b = request.with_network(&args.network_b);
    let scan_a = ScanContractUseCase::new(SorobanRpcClient::new(rpc_url_a));
    let scan_b = ScanContractUseCase::new(SorobanRpcClient::new(rpc_url_b));
    let (result_a, result_b) = tokio::join!(
        scan_a.execute_with_keys(request_a),
        scan_b.execute_with_keys(request_b)
    );
    let (report_a, keys_a) = result_a.map_err(|e| print_scan_error("network A", e))?;
    let (report_b, keys_b) = result_b.map_err(|e| print_scan_error("network B", e))?;
    let invalid_scan = |error: String| {
        eprintln!("Error comparing network scans: {error}");
        EXIT_RPC_FAILURE
    };
    let observed_a = observed_entries(&report_a.entries, &keys_a).map_err(invalid_scan)?;
    let observed_b = observed_entries(&report_b.entries, &keys_b).map_err(invalid_scan)?;
    let missing_a = !observed_a
        .values()
        .any(|e| e.entry_type == EntryType::ContractInstance);
    let missing_b = !observed_b
        .values()
        .any(|e| e.entry_type == EntryType::ContractInstance);
    let wasm_mismatch =
        !missing_a && !missing_b && report_a.contract_code_hash != report_b.contract_code_hash;
    let keys: BTreeSet<_> = observed_a
        .keys()
        .chain(observed_b.keys())
        .cloned()
        .collect();
    let mut entries = Vec::with_capacity(keys.len());
    for key in keys {
        let entry_a = observed_a.get(&key).copied();
        let entry_b = observed_b.get(&key).copied();
        let missing_a = entry_a.is_none();
        let missing_b = entry_b.is_none();
        let durability_differs =
            matches!((entry_a, entry_b), (Some(a), Some(b)) if a.durability != b.durability);
        let entry_type_differs =
            matches!((entry_a, entry_b), (Some(a), Some(b)) if a.entry_type != b.entry_type);
        let status_differs =
            matches!((entry_a, entry_b), (Some(a), Some(b)) if a.status != b.status);
        let remaining_ledgers_a = entry_a.map(|entry| entry.remaining_ledgers);
        let remaining_ledgers_b = entry_b.map(|entry| entry.remaining_ledgers);
        let remaining_ledgers_delta = remaining_ledgers_a
            .zip(remaining_ledgers_b)
            .map(|(a, b)| b - a);
        let ttl_drift = remaining_ledgers_delta
            .is_some_and(|delta| delta.unsigned_abs() > u64::from(args.ttl_drift_threshold));
        let significant = missing_a
            || missing_b
            || durability_differs
            || entry_type_differs
            || status_differs
            || ttl_drift;
        let change = describe_change(
            missing_a,
            missing_b,
            durability_differs,
            entry_type_differs,
            status_differs,
            ttl_drift,
        );
        entries.push(NetworkEntryDiff {
            key: display_key(&key, entry_a.or(entry_b)),
            durability_a: entry_a.map(|entry| entry.durability),
            durability_b: entry_b.map(|entry| entry.durability),
            entry_type_a: entry_a.map(|entry| entry.entry_type),
            entry_type_b: entry_b.map(|entry| entry.entry_type),
            status_a: entry_a.map(|entry| entry.status),
            status_b: entry_b.map(|entry| entry.status),
            remaining_ledgers_a,
            remaining_ledgers_b,
            remaining_ledgers_delta,
            change,
            significant,
        });
    }

    let significant_changes = entries.iter().filter(|entry| entry.significant).count();
    Ok(NetworkDiffReport {
        contract_id: report_a.contract_id,
        missing_a,
        missing_b,
        wasm_hash_a: report_a.contract_code_hash,
        wasm_hash_b: report_b.contract_code_hash,
        wasm_mismatch,
        network_a: args.network_a,
        network_b: args.network_b,
        latest_ledger_a: report_a.latest_ledger,
        latest_ledger_b: report_b.latest_ledger,
        ttl_drift_threshold: args.ttl_drift_threshold,
        significant_changes,
        entries,
    })
}

fn observed_entries<'a>(
    entries: &'a [StorageEntryReport],
    keys: &'a [String],
) -> Result<BTreeMap<String, &'a StorageEntryReport>, String> {
    if entries.len() != keys.len() {
        return Err(format!(
            "scan returned {} report entries for {} ledger keys",
            entries.len(),
            keys.len()
        ));
    }
    Ok(keys
        .iter()
        .zip(entries)
        .filter(|(_, entry)| entry.live_until_ledger != 0 && entry.status != RiskLevel::Archived)
        // Each deployment has one code entry. Its ledger key contains the
        // WASM hash, so comparing by XDR would lose TTL deltas on upgrades.
        .map(|(key, entry)| {
            let identity = if entry.entry_type == EntryType::ContractCode {
                "contract-code".to_owned()
            } else {
                key.clone()
            };
            (identity, entry)
        })
        .collect())
}

fn display_key(key_xdr: &str, entry: Option<&StorageEntryReport>) -> String {
    let label = entry
        .map(|entry| entry.key_identifier.as_str())
        .unwrap_or("unknown");
    if key_xdr == "contract-code" {
        return label.to_owned();
    }
    let fingerprint_len = key_xdr.len().min(12);
    format!("{label} [{}]", &key_xdr[..fingerprint_len])
}

fn describe_change(
    missing_a: bool,
    missing_b: bool,
    durability_differs: bool,
    entry_type_differs: bool,
    status_differs: bool,
    ttl_drift: bool,
) -> String {
    let mut changes = Vec::new();
    if missing_a {
        changes.push("missing from A");
    }
    if missing_b {
        changes.push("missing from B");
    }
    if durability_differs {
        changes.push("durability differs");
    }
    if entry_type_differs {
        changes.push("entry type differs");
    }
    if status_differs {
        changes.push("risk status differs");
    }
    if ttl_drift {
        changes.push("TTL drift");
    }
    if changes.is_empty() {
        "within threshold".to_string()
    } else {
        changes.join(", ")
    }
}

fn print_scan_error(network: &str, error: SentinelError) -> i32 {
    match error {
        SentinelError::InvalidContractAddress(_)
        | SentinelError::InvalidXdrKey(_)
        | SentinelError::InvalidThresholdConfig(_)
        | SentinelError::InvalidRpcUrl(_) => {
            eprintln!("Error scanning {network}: invalid contract or RPC configuration");
            EXIT_INVALID_ARGS
        }
        SentinelError::RpcResponseError { code, .. } => {
            eprintln!("Error scanning {network}: RPC request failed (code {code})");
            EXIT_RPC_FAILURE
        }
        SentinelError::RpcConnectionTimeout(_) => {
            eprintln!("Error scanning {network}: RPC connection failed or timed out");
            EXIT_RPC_FAILURE
        }
        SentinelError::SerializationError(_) => {
            eprintln!("Error scanning {network}: RPC response could not be decoded");
            EXIT_RPC_FAILURE
        }
        error => {
            eprintln!("Error scanning {network}: {error}");
            EXIT_INVALID_ARGS
        }
    }
}

fn render_table(report: &NetworkDiffReport, markdown: bool) {
    let heading = if markdown { "### " } else { "" };
    println!(
        "{heading}{} on {} (ledger {}) vs {} (ledger {})",
        report.contract_id,
        report.network_a,
        report.latest_ledger_a,
        report.network_b,
        report.latest_ledger_b
    );
    let deployment = |missing, hash: Option<&str>| {
        if missing {
            "missing deployment".to_owned()
        } else {
            hash.unwrap_or("no WASM").to_owned()
        }
    };
    println!(
        "WASM A: {} / B: {}{}",
        deployment(report.missing_a, report.wasm_hash_a.as_deref()),
        deployment(report.missing_b, report.wasm_hash_b.as_deref()),
        if report.wasm_mismatch {
            " (WASM mismatch)"
        } else {
            ""
        }
    );
    println!();
    println!("| Entry key | A durability / TTL / status | B durability / TTL / status | B - A ledgers | change |");
    if markdown {
        println!("|---|---|---|---:|---|");
    }
    for entry in &report.entries {
        let a = format_side(
            entry.durability_a,
            entry.remaining_ledgers_a,
            entry.status_a,
        );
        let b = format_side(
            entry.durability_b,
            entry.remaining_ledgers_b,
            entry.status_b,
        );
        let delta = entry
            .remaining_ledgers_delta
            .map(|delta| delta.to_string())
            .unwrap_or_else(|| "-".to_string());
        let key = entry.key.replace('|', r"\|").replace(['\n', '\r'], " ");
        println!("| {key} | {a} | {b} | {delta} | {} |", entry.change);
    }
    println!(
        "\nSignificant changes: {} (TTL drift threshold: {} ledgers)\n",
        report.significant_changes, report.ttl_drift_threshold
    );
}

fn format_side(
    durability: Option<Durability>,
    remaining_ledgers: Option<i64>,
    status: Option<RiskLevel>,
) -> String {
    match (durability, remaining_ledgers, status) {
        (Some(durability), Some(remaining), Some(status)) => {
            format!("{durability} / {remaining} / {status:?}")
        }
        _ => "missing".to_string(),
    }
}
