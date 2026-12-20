use std::time::Duration;

use serde::Serialize;
use sentinel_core::adapters::parse_contract_id;
use sentinel_core::{LedgerReader, RetryPolicy, SorobanRpcClient};

use crate::args::DryRunArgs;
use crate::commands::{
    resolve_rpc_url, EXIT_INVALID_ARGS, EXIT_OK, EXIT_RPC_FAILURE,
};

#[derive(Debug, Serialize)]
struct PreflightCheck {
    name: &'static str,
    passed: bool,
    detail: String,
}

#[derive(Debug, Serialize)]
struct DryRunReport {
    mode: &'static str,
    healthy: bool,
    contracts: usize,
    checks: Vec<PreflightCheck>,
}

fn expected_passphrase(network: &str) -> Option<&'static str> {
    match network.to_ascii_lowercase().as_str() {
        "testnet" => Some("Test SDF Network ; September 2015"),
        "mainnet" => Some("Public Global Stellar Network ; September 2015"),
        "futurenet" => Some("Test SDF Future Network ; October 2022"),
        "local" => Some("Standalone Network ; February 2017"),
        _ => None,
    }
}

fn add_check(
    checks: &mut Vec<PreflightCheck>,
    name: &'static str,
    passed: bool,
    detail: impl Into<String>,
) {
    checks.push(PreflightCheck {
        name,
        passed,
        detail: detail.into(),
    });
}

async fn check_rpc(
    rpc_url: &str,
    network_name: &str,
) -> Result<Vec<PreflightCheck>, String> {
    let expected = expected_passphrase(network_name)
        .ok_or_else(|| format!("unsupported network '{network_name}'"))?;

    let rpc = SorobanRpcClient::new_with_timeout(
        rpc_url.to_owned(),
        Duration::from_secs(10),
    )
    .with_retry_policy(RetryPolicy {
        max_retries: 1,
        ..RetryPolicy::default()
    });

    let mut checks = Vec::new();

    let health = rpc
        .get_health()
        .await
        .map_err(|error| format!("RPC getHealth failed: {error}"))?;

    let healthy = health.status == "healthy" && health.latest_ledger > 0;

    add_check(
        &mut checks,
        "RPC health",
        healthy,
        format!(
            "status={}, latest ledger={}",
            health.status, health.latest_ledger
        ),
    );

    let latest_ledger = rpc
        .get_latest_ledger()
        .await
        .map_err(|error| format!("RPC getLatestLedger failed: {error}"))?;

    add_check(
        &mut checks,
        "Latest ledger",
        latest_ledger.sequence > 0,
        format!(
            "ledger={}, protocol={}",
            latest_ledger.sequence, latest_ledger.protocol_version
        ),
    );

    let network = rpc
        .get_network()
        .await
        .map_err(|error| format!("RPC getNetwork failed: {error}"))?;

    add_check(
        &mut checks,
        "Network identity",
        network.passphrase == expected,
        format!("requested network={network_name}"),
    );

    Ok(checks)
}

fn print_report(report: &DryRunReport, format: &str) {
    if format == "json" {
        println!(
            "{}",
            serde_json::to_string_pretty(report)
                .expect("dry-run report serialization should succeed")
        );
        return;
    }

    println!("Dry-run preflight");
    println!("Mode: {}", report.mode);
    println!("Contracts: {}", report.contracts);
    println!();

    for check in &report.checks {
        println!(
            "[{}] {} — {}",
            if check.passed { "PASS" } else { "FAIL" },
            check.name,
            check.detail
        );
    }

    println!();
    println!(
        "Result: {}",
        if report.healthy { "READY" } else { "NOT READY" }
    );
}

pub async fn run_dry_run(args: DryRunArgs) -> i32 {
    let (mode, contract_count, rpc_url, network_name) =
        if let Some(config_path) = args.config.as_deref() {
            let env_rpc = std::env::var("SOROBAN_RPC_URL").ok();

            let manifest = match crate::config::load_manifest(
                config_path,
                env_rpc.as_deref(),
            ) {
                Ok(manifest) => manifest,
                Err(error) => {
                    eprintln!("Error: invalid fleet manifest: {error}");
                    return EXIT_INVALID_ARGS;
                }
            };

            let network = manifest
                .contracts
                .first()
                .and_then(|contract| contract.request.network.as_deref())
                .unwrap_or("testnet")
                .to_owned();

            (
                "fleet",
                manifest.contracts.len(),
                manifest.rpc_url,
                network,
            )
        } else {
            let contract_id = match args.contract_id.as_deref() {
                Some(id) => id,
                None => {
                    eprintln!("Error: provide a contract ID or --config PATH");
                    return EXIT_INVALID_ARGS;
                }
            };

            if let Err(error) = parse_contract_id(contract_id) {
                eprintln!("Error: invalid contract ID '{contract_id}': {error}");
                return EXIT_INVALID_ARGS;
            }

            let rpc_url = match resolve_rpc_url(
                &args.network,
                args.rpc_url.as_deref(),
            ) {
                Ok(url) => url,
                Err(error) => {
                    eprintln!("Error: {error}");
                    return EXIT_INVALID_ARGS;
                }
            };

            ("single-contract", 1, rpc_url, args.network.clone())
        };

    let checks = match check_rpc(&rpc_url, &network_name).await {
        Ok(checks) => checks,
        Err(error) => {
            let report = DryRunReport {
                mode,
                healthy: false,
                contracts: contract_count,
                checks: vec![PreflightCheck {
                    name: "RPC preflight",
                    passed: false,
                    detail: error,
                }],
            };

            print_report(&report, &args.format);
            return EXIT_RPC_FAILURE;
        }
    };

    let healthy = checks.iter().all(|check| check.passed);

    let report = DryRunReport {
        mode,
        healthy,
        contracts: contract_count,
        checks,
    };

    print_report(&report, &args.format);

    if healthy {
        EXIT_OK
    } else {
        EXIT_RPC_FAILURE
    }
}
