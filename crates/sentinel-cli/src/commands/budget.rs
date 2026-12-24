//! Fleet planning using observed entry sizes and operator-supplied fee assumptions.
use sentinel_core::domain::budget::{duration_ledgers, extension_budget, BudgetEntry, BudgetRates};
use sentinel_core::domain::{RentDebtCalculator, TARGET_LEDGER_CLOSE_SECONDS};
use sentinel_core::{ScanContractUseCase, ScanRequest, SorobanRpcClient, TTLReport};
use serde::Serialize;

use super::{
    cost_matrix::xlm, resolve_rpc_url, scan::build_rate_limited_reader, EXIT_INVALID_ARGS, EXIT_OK,
    EXIT_RPC_FAILURE,
};
use crate::{
    args::BudgetArgs,
    config::{load_manifest, ContractScan, ManifestScan},
};

#[derive(Serialize)]
struct Costs {
    extension_stroops: u128,
    #[serde(skip_serializing_if = "Option::is_none")]
    recovery_debt_stroops: Option<u128>,
    total_stroops: u128,
    total_xlm: String,
}

impl Costs {
    fn new(extension_stroops: u128, recovery_debt_stroops: Option<u128>) -> Self {
        let total_stroops = extension_stroops + recovery_debt_stroops.unwrap_or_default();
        Self {
            extension_stroops,
            recovery_debt_stroops,
            total_stroops,
            total_xlm: xlm(total_stroops),
        }
    }

    fn print(&self, label: &str) {
        println!(
            "{label} ongoing extension: {} stroops",
            self.extension_stroops
        );
        if let Some(debt) = self.recovery_debt_stroops {
            println!("{label} recovery debt (modeled): {debt} stroops");
        }
        println!(
            "{label} total: {} stroops ({} XLM)",
            self.total_stroops, self.total_xlm
        );
    }
}

#[derive(Serialize)]
struct ContractBudget {
    contract_id: String,
    #[serde(flatten)]
    costs: Costs,
    skipped_entries: Vec<String>,
}

#[derive(Serialize)]
struct FleetBudget {
    contracts: Vec<ContractBudget>,
    #[serde(flatten)]
    totals: Costs,
}

fn fleet(args: &BudgetArgs) -> Result<ManifestScan, String> {
    if let Some(path) = &args.manifest {
        return load_manifest(path, args.rpc_url.as_deref());
    }
    let rpc_url = resolve_rpc_url(&args.network, args.rpc_url.as_deref())?;
    let contracts = args
        .contracts
        .iter()
        .map(|id| ContractScan {
            name: None,
            request: ScanRequest::new(id)
                .with_network(args.network.clone())
                .with_persistent_symbols(args.key.clone()),
        })
        .collect();
    Ok(ManifestScan {
        contracts,
        rpc_url,
        rate_limit_rps: None,
        rate_limit_burst: None,
    })
}

fn estimate(report: TTLReport, args: &BudgetArgs, horizon: u32) -> ContractBudget {
    let rates = BudgetRates {
        rent_rate_per_kib: args.rent_rate_per_kib,
        persistent_rent_denominator: args.persistent_rent_denominator.get(),
        transaction_fee: args.transaction_fee,
        base_reserve: 0,
    };
    let calculator = RentDebtCalculator {
        write_fee_per_kib_stroops: rates.rent_rate_per_kib,
        write_fee_per_entry_stroops: args.write_fee_per_entry,
        persistent_rent_rate_denominator: args.persistent_rent_denominator.into(),
        min_persistent_ttl: args.min_persistent_ttl,
    };
    let mut entries = Vec::new();
    let mut skipped_entries = Vec::new();
    let mut debt = 0;
    for entry in report.entries {
        let Ok(byte_size @ 1..) = u32::try_from(entry.byte_size) else {
            skipped_entries.push(entry.key_identifier);
            continue;
        };
        let prepaid_ledgers = match entry.live_until_ledger.checked_sub(report.latest_ledger) {
            Some(remaining) if entry.live_until_ledger != 0 => remaining,
            _ => {
                let Some(recovery) = calculator
                    .calculate(
                        entry.durability,
                        byte_size,
                        entry.live_until_ledger,
                        report.latest_ledger,
                    )
                    .filter(|_| args.include_debt)
                else {
                    skipped_entries.push(entry.key_identifier);
                    continue;
                };
                debt += recovery.modeled_total_stroops;
                // The minimum lifetime paid at restoration includes the restore ledger.
                args.min_persistent_ttl.get() - 1
            }
        };
        entries.push(BudgetEntry {
            byte_size,
            prepaid_ledgers,
        });
    }
    let extension =
        extension_budget(&entries, horizon, horizon, rates).expect("positive horizon and divisor");
    ContractBudget {
        contract_id: report.contract_id,
        costs: Costs::new(extension.total_stroops, args.include_debt.then_some(debt)),
        skipped_entries,
    }
}

pub async fn run_budget(args: BudgetArgs) -> i32 {
    let Some(horizon) = duration_ledgers(args.days, TARGET_LEDGER_CLOSE_SECONDS) else {
        eprintln!("Error: unsupported --days horizon");
        return EXIT_INVALID_ARGS;
    };
    let (scan, requests) = match fleet(&args).and_then(|fleet| {
        let reader = build_rate_limited_reader(
            SorobanRpcClient::new(fleet.rpc_url),
            fleet.rate_limit_rps,
            fleet.rate_limit_burst,
        )?;
        Ok((ScanContractUseCase::new(reader), fleet.contracts))
    }) {
        Ok(plan) => plan,
        Err(error) => {
            eprintln!("Error: {error}");
            return EXIT_INVALID_ARGS;
        }
    };
    let mut contracts = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for contract in requests {
        let request = contract
            .request
            .with_ledger_seconds(Some(TARGET_LEDGER_CLOSE_SECONDS));
        if !seen.insert(request.contract_id_strkey.clone()) {
            eprintln!("Error: duplicate contract in budget");
            return EXIT_INVALID_ARGS;
        }
        match scan.execute(request).await {
            Ok(report) => contracts.push(estimate(report, &args, horizon)),
            Err(error) => {
                eprintln!("Error: {error}");
                return match error {
                    sentinel_core::error::SentinelError::InvalidContractAddress(_)
                    | sentinel_core::error::SentinelError::InvalidXdrKey(_) => EXIT_INVALID_ARGS,
                    _ => EXIT_RPC_FAILURE,
                };
            }
        }
    }
    let totals = Costs::new(
        contracts.iter().map(|c| c.costs.extension_stroops).sum(),
        args.include_debt.then(|| {
            contracts
                .iter()
                .filter_map(|c| c.costs.recovery_debt_stroops)
                .sum()
        }),
    );
    if args.format == "json" {
        match serde_json::to_string_pretty(&FleetBudget { contracts, totals }) {
            Ok(json) => println!("{json}"),
            Err(error) => {
                eprintln!("Error: {error}");
                return EXIT_INVALID_ARGS;
            }
        }
    } else {
        for contract in contracts {
            contract.costs.print(&contract.contract_id);
            if !contract.skipped_entries.is_empty() {
                println!("Skipped: {}", contract.skipped_entries.join(", "));
            }
        }
        totals.print("Fleet");
    }
    EXIT_OK
}
