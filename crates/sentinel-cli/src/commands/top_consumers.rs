//! Rank the instance, code, and explicitly resolved keys from a normal scan.

use std::path::Path;

use sentinel_core::adapters::{parse_contract_id, SorobanRpcClient};
use sentinel_core::usecases::{ScanContractUseCase, ScanRequest, TTLReport};
use serde::Serialize;

use super::{
    build_rpc_reader, resolve_rpc_url, resolve_threshold_config, validate_circuit_breaker_args,
    EXIT_INVALID_ARGS, EXIT_OK, EXIT_RPC_FAILURE,
};
use crate::args::{StorageScanOptions, TopConsumersArgs};
use crate::config::load_manifest;

/// A single entry in the top-consumers ranking, for CSV and text output.
#[derive(Serialize, Clone)]
struct TopConsumerEntry {
    /// Contract ID that this entry belongs to
    contract_id: String,
    /// Key identifier (e.g. "instance", "persistent:Admin")
    key: String,
    /// Durability tier: instance, persistent, temporary, or code
    durability: String,
    /// Byte size of the entry
    byte_size: u128,
    /// Rent burn in stroops for this entry
    rent_burn_stroops: u128,
}

/// Complete top-consumers report, used for JSON output (keeps original format).
/// Original ConsumersReport structure for backward-compatible JSON output.
#[derive(Serialize)]
#[allow(dead_code)]
struct ConsumersReportOriginal {
    /// Contract ID being reported on
    contract_id: String,
    /// Total number of entries resolved
    total_entries: usize,
    /// Total byte size across all entries
    total_bytes: u128,
    /// Ranked entries (already limited by --limit)
    entries: Vec<Consumer<'static>>,
}

/// Scan a single contract entry and return its TTL report.
/// This is the original function kept for backward compatibility.
pub(super) async fn scan_entries(
    id: &str,
    options: &StorageScanOptions,
) -> Result<TTLReport, (i32, &'static str)> {
    parse_contract_id(id).map_err(|_| (EXIT_INVALID_ARGS, "invalid contract address"))?;
    let url = resolve_rpc_url(&options.network, options.rpc_url.as_deref())
        .map_err(|_| (EXIT_INVALID_ARGS, "invalid network or RPC URL"))?;
    let thresholds =
        resolve_threshold_config(options.warning_threshold, options.critical_threshold)
            .map_err(|_| (EXIT_INVALID_ARGS, "invalid warning or critical threshold"))?;
    let cb_config = validate_circuit_breaker_args(
        options.circuit_breaker_threshold,
        options.circuit_breaker_cooldown,
    )
    .map_err(|_| (EXIT_INVALID_ARGS, "invalid circuit-breaker configuration"))?;
    let request = ScanRequest::new(id)
        .with_network(&options.network)
        .with_threshold_config(thresholds)
        .with_persistent_symbols(options.key.clone())
        .with_persistent_xdr_keys(options.key_xdr.clone())
        .with_persistent_key_exprs(options.key_expr.clone());
    let reader = build_rpc_reader(SorobanRpcClient::new(url), cb_config);
    ScanContractUseCase::new(reader)
        .execute(request)
        .await
        .map_err(|error| match error {
            sentinel_core::SentinelError::InvalidContractAddress(_)
            | sentinel_core::SentinelError::InvalidXdrKey(_)
            | sentinel_core::SentinelError::InvalidRpcUrl(_)
            | sentinel_core::SentinelError::InvalidThresholdConfig(_) => {
                (EXIT_INVALID_ARGS, "invalid contract scan arguments")
            }
            _ => (EXIT_RPC_FAILURE, "contract scan failed"),
        })
}

/// Scan a single contract and return its TTL report.
async fn scan_contract(contract_id_strkey: &str, options: &StorageScanOptions) -> Result<TTLReport, (i32, &'static str)> {
    let url = resolve_rpc_url(&options.network, options.rpc_url.as_deref())
        .map_err(|_| (EXIT_INVALID_ARGS, "invalid network or RPC URL"))?;
    let thresholds =
        resolve_threshold_config(options.warning_threshold, options.critical_threshold)
            .map_err(|_| (EXIT_INVALID_ARGS, "invalid warning or critical threshold"))?;
    let request = ScanRequest::new(contract_id_strkey.to_string())
        .with_network(&options.network)
        .with_threshold_config(thresholds)
        .with_persistent_symbols(options.key.clone())
        .with_persistent_xdr_keys(options.key_xdr.clone())
        .with_persistent_key_exprs(options.key_expr.clone());
    ScanContractUseCase::new(sentinel_core::adapters::SorobanRpcClient::new(url))
        .execute(request)
        .await
        .map_err(|error| match error {
            sentinel_core::SentinelError::InvalidContractAddress(_)
            | sentinel_core::SentinelError::InvalidXdrKey(_)
            | sentinel_core::SentinelError::InvalidRpcUrl(_)
            | sentinel_core::SentinelError::InvalidThresholdConfig(_) => {
                (EXIT_INVALID_ARGS, "invalid contract scan arguments")
            }
            _ => (EXIT_RPC_FAILURE, "contract scan failed"),
        })
}

/// Scan all contracts from a fleet manifest and combine top-consumers results.
async fn scan_fleet_contracts(
    manifest_path: &Path,
    options: &StorageScanOptions,
) -> Result<Vec<TopConsumersReport>, (i32, String)> {
    let manifest = load_manifest(manifest_path, None)
        .map_err(|e| (EXIT_INVALID_ARGS, format!("failed to load manifest: {e}")))?;
    let mut results = Vec::new();
    for contract in &manifest.contracts {
        let report = scan_contract(&contract.request.contract_id_strkey, options).await;
        match report {
            Ok(r) => {
                let total_bytes: u128 = r
                    .entries
                    .iter()
                    .map(|entry| entry.byte_size as u128)
                    .sum();
                let entries: Vec<TopConsumerEntry> = r
                    .entries
                    .iter()
                    .map(|entry| TopConsumerEntry {
                        contract_id: r.contract_id.clone(),
                        key: entry.key_identifier.clone(),
                        durability: match entry.durability {
                            sentinel_core::Durability::Instance => "instance".into(),
                            sentinel_core::Durability::Persistent => "persistent".into(),
                            sentinel_core::Durability::Temporary => "temporary".into(),
                            sentinel_core::Durability::Code => "code".into(),
                        },
                        byte_size: entry.byte_size as u128,
                        rent_burn_stroops: 0, // TODO: calculate with RentDebtCalculator
                    })
                    .collect();
                results.push(TopConsumersReport {
                    contract_id: r.contract_id,
                    contract_name: contract.name.as_deref().unwrap_or_default().to_string(),
                    total_entries: entries.len(),
                    total_bytes,
                    entries,
                });
            }
            Err((code, error)) => {
                return Err((code, error.to_string()));
            }
        }
    }
    Ok(results)
}

/// Original Consumer struct kept for backward-compatible JSON serialization.
#[derive(Serialize)]
struct Consumer<'a> {
    key_identifier: &'a str,
    byte_size: usize,
    storage_percent: f64,
}

/// Original ConsumersReport struct kept for backward-compatible JSON serialization.
#[derive(Serialize)]
struct ConsumersReportOriginalWrapper<'a> {
    contract_id: &'a str,
    total_entries: usize,
    total_bytes: u128,
    entries: Vec<Consumer<'a>>,
}

/// Report structure for fleet mode (combines entries from multiple contracts).
#[derive(Serialize)]
struct TopConsumersReport {
    /// Contract ID being reported on
    contract_id: String,
    /// Contract name (empty for fleet-wide reports, or the single contract name)
    contract_name: String,
    /// Total number of entries resolved
    total_entries: usize,
    /// Total byte size across all entries
    total_bytes: u128,
    /// Ranked entries (already limited by --limit)
    entries: Vec<TopConsumerEntry>,
}

pub async fn run_top_consumers(args: TopConsumersArgs) -> i32 {
    // Fleet mode: scan all contracts from the manifest
    if let Some(manifest_path) = args.config.as_ref() {
        return run_top_consumers_fleet(args.clone(), manifest_path).await;
    }

    // Single-contract mode (existing behaviour)
    let contract_id_str = args.contract_id.as_str();
    let report = match scan_contract(contract_id_str, &args.scan).await {
        Ok(report) => report,
        Err((code, error)) => {
            eprintln!("Error: {error}");
            return code;
        }
    };
    let total_bytes: u128 = report
        .entries
        .iter()
        .map(|entry| entry.byte_size as u128)
        .sum();
    let total_entries_before_trunc = report.entries.len();
    let mut entries: Vec<Consumer<'_>> = Vec::with_capacity(report.entries.len());
    for entry in &report.entries {
        entries.push(Consumer {
            key_identifier: &entry.key_identifier,
            byte_size: entry.byte_size,
            storage_percent: if total_bytes == 0 {
                0.0
            } else {
                entry.byte_size as f64 / total_bytes as f64 * 100.0
            },
        });
    }
    entries.sort_by(|left, right| {
        right
            .byte_size
            .cmp(&left.byte_size)
            .then_with(|| left.key_identifier.cmp(right.key_identifier))
    });
    entries.truncate(args.limit);
    let output_total_entries = total_entries_before_trunc;
    let output = ConsumersReportOriginalWrapper {
        contract_id: &report.contract_id,
        total_entries: output_total_entries,
        total_bytes,
        entries,
    };
    if args.format == "json" {
        match serde_json::to_string_pretty(&output) {
            Ok(json) => println!("{json}"),
            Err(_) => {
                eprintln!("Error: report serialization failed");
                return EXIT_RPC_FAILURE;
            }
        }
    } else {
        println!(
            "Contract {} — {} resolved entries, {} bytes",
            report.contract_id, output_total_entries, total_bytes
        );
        println!(
            "{:<32} {:>12} {:>9}  Storage share",
            "Entry", "XDR bytes", "Percent"
        );
        for entry in &output.entries {
            let bars = "#".repeat((entry.storage_percent / 5.0).round() as usize);
            println!(
                "{:<32} {:>12} {:>8.2}%  [{}]",
                entry.key_identifier.escape_default(),
                entry.byte_size,
                entry.storage_percent,
                bars
            );
        }
    }
    EXIT_OK
}

async fn run_top_consumers_fleet(
    args: TopConsumersArgs,
    manifest_path: &std::path::Path,
) -> i32 {
    let fleet_results = match scan_fleet_contracts(manifest_path, &args.scan).await {
        Ok(results) => results,
        Err((code, error)) => {
            eprintln!("Error: {error}");
            return code;
        }
    };

    // Combine all entries into a unified ranking across all contracts
    let mut all_entries: Vec<TopConsumerEntry> = Vec::new();
    let mut total_entry_count: usize = 0;
    for report in &fleet_results {
        total_entry_count += report.total_entries;
        all_entries.extend(report.entries.clone());
    }

    // Sort by byte_size descending, then by key identifier
    all_entries.sort_by(|left, right| {
        right
            .byte_size
            .cmp(&left.byte_size)
            .then_with(|| left.key.cmp(&right.key))
    });

    // Apply limit
    let limited_entries: Vec<TopConsumerEntry> = all_entries.into_iter().take(args.limit).collect();

    // Determine the combined contract name (first contract's name for fleet mode)
    let combined_contract_name = fleet_results
        .first()
        .map(|r| r.contract_name.clone())
        .unwrap_or_default();

    // Determine format
    if args.format == "csv" {
        // CSV output: contract_id,key,durability,byte_size,rent_burn_stroops
        println!("contract_id,key,durability,byte_size,rent_burn_stroops");
        for entry in &limited_entries {
            println!(
                "{},{},{},{},{}",
                entry.contract_id, entry.key, entry.durability, entry.byte_size, entry.rent_burn_stroops
            );
        }
    } else if args.format == "json" {
        let report = TopConsumersReport {
            contract_id: limited_entries
                .first()
                .map(|e| e.contract_id.clone())
                .unwrap_or_default(),
            contract_name: combined_contract_name,
            total_entries: total_entry_count,
            total_bytes: limited_entries.iter().map(|e| e.byte_size).sum(),
            entries: limited_entries,
        };
        match serde_json::to_string_pretty(&report) {
            Ok(json) => println!("{json}"),
            Err(_) => {
                eprintln!("Error: report serialization failed");
                return EXIT_RPC_FAILURE;
            }
        }
    } else {
        // text mode - show per-contract summary
        println!("Fleet top-consumers analysis across {} contracts", fleet_results.len());
        for report in &fleet_results {
            println!(
                "\nContract {} ({}): {} resolved entries, {} bytes",
                report.contract_id, report.contract_name, report.total_entries, report.total_bytes
            );
            println!(
                "{:<32} {:>12} {:>9}  Storage share",
                "Entry", "XDR bytes", "Percent"
            );
            for entry in report.entries.iter().take(args.limit) {
                let total_bytes_val: u128 = report
                    .entries
                    .iter()
                    .map(|e| e.byte_size)
                    .sum();
                let storage_percent = if total_bytes_val == 0 {
                    0.0
                } else {
                    entry.byte_size as f64 / total_bytes_val as f64 * 100.0
                };
                let bars = "#".repeat((storage_percent / 5.0).round() as usize);
                println!(
                    "{:<32} {:>12} {:>8.2}%  [{}]",
                    entry.key.escape_default(),
                    entry.byte_size,
                    storage_percent,
                    bars
                );
            }
        }
    }
    EXIT_OK
}