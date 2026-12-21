use std::time::Duration;

use sentinel_core::{
    adapters::{parse_contract_id, parse_key_expr, validate_rpc_url, SorobanRpcClient},
    RetryPolicy,
};
use serde::Serialize;

use crate::{args::DryRunArgs, commands::resolve_rpc_url};

pub const EXIT_INVALID_ARGS: i32 = 10;
pub const EXIT_RPC_UNREACHABLE: i32 = 20;

#[derive(Serialize)]
struct CheckResult<'a> {
    check: &'a str,
    status: &'a str,
    detail: String,
}

pub async fn run_dry_run(args: DryRunArgs) -> i32 {
    let mut checks = Vec::new();
    if let Err(error) = parse_contract_id(&args.contract_id) {
        checks.push(CheckResult {
            check: "contract_id",
            status: "failed",
            detail: error.to_string(),
        });
    } else {
        checks.push(CheckResult {
            check: "contract_id",
            status: "passed",
            detail: "valid contract strkey and checksum".into(),
        });
    }
    for expression in &args.key_expr {
        match parse_key_expr(expression) {
            Ok(_) => checks.push(CheckResult {
                check: "key_expr",
                status: "passed",
                detail: "valid key expression".into(),
            }),
            Err(error) => checks.push(CheckResult {
                check: "key_expr",
                status: "failed",
                detail: error.to_string(),
            }),
        }
    }
    let rpc_url = match resolve_rpc_url("testnet", args.rpc_url.as_deref()) {
        Ok(url) => url,
        Err(error) => {
            checks.push(CheckResult {
                check: "rpc_url",
                status: "failed",
                detail: error,
            });
            print_checks(&checks);
            return EXIT_INVALID_ARGS;
        }
    };
    if let Err(error) = validate_rpc_url(&rpc_url) {
        checks.push(CheckResult {
            check: "rpc_url",
            status: "failed",
            detail: error.to_string(),
        });
    }
    if checks.iter().any(|check| check.status == "failed") {
        print_checks(&checks);
        return EXIT_INVALID_ARGS;
    }

    let rpc = SorobanRpcClient::new_with_timeout(rpc_url, Duration::from_secs(5))
        .with_retry_policy(RetryPolicy {
            max_retries: 1,
            ..RetryPolicy::default()
        });
    match rpc.get_health().await {
        Ok(health) if health.status.eq_ignore_ascii_case("healthy") && health.latest_ledger > 0 => {
            checks.push(CheckResult {
                check: "rpc_health",
                status: "passed",
                detail: format!("{} at ledger {}", health.status, health.latest_ledger),
            });
            print_checks(&checks);
            0
        }
        Ok(health) => {
            checks.push(CheckResult {
                check: "rpc_health",
                status: "failed",
                detail: format!("{} at ledger {}", health.status, health.latest_ledger),
            });
            print_checks(&checks);
            EXIT_RPC_UNREACHABLE
        }
        Err(_) => {
            checks.push(CheckResult {
                check: "rpc_health",
                status: "failed",
                detail: "getHealth request failed".into(),
            });
            print_checks(&checks);
            EXIT_RPC_UNREACHABLE
        }
    }
}

fn print_checks(checks: &[CheckResult<'_>]) {
    let result = serde_json::json!({ "status": if checks.iter().any(|item| item.status == "failed") { "failed" } else { "passed" }, "checks": checks });
    println!(
        "{}",
        serde_json::to_string_pretty(&result).expect("check result serializes")
    );
//! Execution logic for `sentinel dry-run`: pre-flight checks without scanning storage.

use std::time::Duration;

use sentinel_core::adapters::{
    derive_persistent_symbol_key, derive_persistent_xdr_key, parse_contract_id,
};
use sentinel_core::usecases::fetch_network_limits;
use sentinel_core::{RetryPolicy, SorobanRpcClient};
use serde::Serialize;

use crate::args::DryRunArgs;
use crate::commands::scan::{resolve_rpc_url, EXIT_INVALID_ARGS, EXIT_OK, EXIT_RPC_FAILURE};

const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Serialize)]
struct Check {
    name: String,
    status: &'static str,
    detail: String,
}

impl Check {
    fn new(name: impl Into<String>, result: Result<String, String>) -> Self {
        let (status, detail) = match result {
            Ok(detail) => ("pass", detail),
            Err(detail) => ("fail", detail),
        };
        Self {
            name: name.into(),
            status,
            detail,
        }
    }

    fn passed(&self) -> bool {
        self.status == "pass"
    }
}

#[derive(Serialize)]
struct Report {
    ready: bool,
    checks: Vec<Check>,
}

/// What remains to be checked against the network once the input is valid.
struct Target {
    network: String,
    rpc_url: String,
}

fn key_summary(symbols: usize, xdr_keys: usize) -> String {
    format!("{symbols} symbol key(s), {xdr_keys} XDR key(s)")
}

fn contract_check(id: &str, name: Option<&str>, symbols: usize, xdr_keys: usize) -> Check {
    let label = match name {
        Some(name) => format!("contract {name} ({id})"),
        None => format!("contract {id}"),
    };
    Check::new(label, Ok(key_summary(symbols, xdr_keys)))
}

/// Validates a manifest, or a single contract and its keys, without any network access.
fn validate_input(args: &DryRunArgs, checks: &mut Vec<Check>) -> Option<Target> {
    if let Some(path) = &args.config {
        let fleet = match crate::config::load_manifest(path, args.rpc_url.as_deref()) {
            Ok(fleet) => fleet,
            Err(error) => {
                checks.push(Check::new("manifest", Err(error)));
                return None;
            }
        };
        let count = fleet.contracts.len();
        checks.push(Check::new("manifest", Ok(format!("{count} contract(s)"))));
        let mut network = "testnet".to_string();
        for contract in &fleet.contracts {
            let request = &contract.request;
            if let Some(configured) = &request.network {
                network.clone_from(configured);
            }
            checks.push(contract_check(
                &request.contract_id_strkey,
                contract.name.as_deref(),
                request.persistent_symbols.len(),
                request.persistent_xdr_keys.len(),
            ));
        }
        return Some(Target {
            network,
            rpc_url: fleet.rpc_url,
        });
    }

    let contract_id = args.contract_id.clone().unwrap_or_default();
    let keys = parse_contract_id(&contract_id)
        .map_err(|error| error.to_string())
        .and_then(|id| {
            for key in &args.key {
                derive_persistent_symbol_key(&id, key)
                    .map_err(|error| format!("--key {key:?}: {error}"))?;
            }
            for key in &args.key_xdr {
                derive_persistent_xdr_key(&id, key)
                    .map_err(|error| format!("--key-xdr: {error}"))?;
            }
            Ok(())
        });
    match keys {
        Ok(()) => checks.push(contract_check(
            &contract_id,
            None,
            args.key.len(),
            args.key_xdr.len(),
        )),
        Err(error) => checks.push(Check::new(format!("contract {contract_id}"), Err(error))),
    }
    match resolve_rpc_url(&args.network, args.rpc_url.as_deref()) {
        Ok(rpc_url) => checks.iter().all(Check::passed).then(|| Target {
            network: args.network.clone(),
            rpc_url,
        }),
        Err(error) => {
            checks.push(Check::new("RPC configuration", Err(error)));
            None
        }
    }
}

fn expected_passphrase(network: &str) -> Option<&'static str> {
    match network.to_ascii_lowercase().as_str() {
        "mainnet" => Some("Public Global Stellar Network ; September 2015"),
        "testnet" => Some("Test SDF Network ; September 2015"),
        "futurenet" => Some("Test SDF Future Network ; October 2022"),
        "local" => Some("Standalone Network ; February 2017"),
        _ => None,
    }
}

/// Runs the network checks and returns the exit code they call for.
async fn check_network(target: Target, checks: &mut Vec<Check>) -> i32 {
    let rpc = SorobanRpcClient::new_with_timeout(target.rpc_url, TIMEOUT).with_retry_policy(
        RetryPolicy {
            max_retries: 1,
            ..RetryPolicy::default()
        },
    );
    let mut exit = EXIT_OK;

    let health = match rpc.get_health().await {
        Ok(health) if health.status == "healthy" => {
            Ok(format!("healthy at ledger {}", health.latest_ledger))
        }
        Ok(health) => Err(format!("endpoint reports '{}'", health.status)),
        Err(error) => Err(error.to_string()),
    };
    if health.is_err() {
        exit = EXIT_RPC_FAILURE;
    }
    checks.push(Check::new("RPC health", health));

    let passphrase = match rpc.get_network().await {
        Ok(network) => match expected_passphrase(&target.network) {
            Some(expected) if network.passphrase == expected => {
                Ok(format!("matches {}", target.network))
            }
            Some(expected) => {
                // The endpoint answered, so the configuration is what is wrong.
                if exit == EXIT_OK {
                    exit = EXIT_INVALID_ARGS;
                }
                Err(format!(
                    "expected '{expected}', endpoint reports '{}'",
                    network.passphrase
                ))
            }
            None => {
                if exit == EXIT_OK {
                    exit = EXIT_INVALID_ARGS;
                }
                Err(format!("unknown network '{}'", target.network))
            }
        },
        Err(error) => {
            exit = EXIT_RPC_FAILURE;
            Err(error.to_string())
        }
    };
    checks.push(Check::new("network passphrase", passphrase));

    let archival = match fetch_network_limits(&rpc).await {
        Ok(limits) => Ok(format!(
            "max entry TTL {} ledgers, protocol {}",
            limits.max_entry_ttl, limits.protocol_version
        )),
        Err(error) => {
            exit = EXIT_RPC_FAILURE;
            Err(error.to_string())
        }
    };
    checks.push(Check::new("state archival config", archival));
    exit
}

/// Executes the dry-run command.
pub async fn run_dry_run(args: DryRunArgs) -> i32 {
    let mut checks = Vec::new();
    let exit = match validate_input(&args, &mut checks) {
        Some(target) => check_network(target, &mut checks).await,
        None => EXIT_INVALID_ARGS,
    };
    let report = Report {
        ready: exit == EXIT_OK,
        checks,
    };
    if args.format == "json" {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).expect("dry-run report is serializable")
        );
    } else {
        for check in &report.checks {
            println!(
                "{} {}: {}",
                check.status.to_ascii_uppercase(),
                check.name,
                check.detail
            );
        }
        println!("Ready: {}", if report.ready { "yes" } else { "no" });
    }
    exit
}
