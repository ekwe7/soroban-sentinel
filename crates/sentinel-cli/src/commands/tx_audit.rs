use sentinel_core::{
    adapters::SorobanRpcClient,
    usecases::{audit_transactions, TxAuditReport, TxAuditStatus},
};

use super::{resolve_rpc_url, EXIT_INVALID_ARGS, EXIT_OK, EXIT_RPC_FAILURE};
use crate::args::TxAuditArgs;

fn render_text(report: &TxAuditReport) -> String {
    let mut output = format!(
        "Transaction TTL Audit\nStart ledger: {}\nScanned transactions: {}\nMaintenance transactions: {}\nSuccessful: {}\nFailed: {}\nExtendFootprintTtl operations: {}\nRestoreFootprint operations: {}\nTotal fees paid: {} stroops\n",
        report.start_ledger,
        report.scanned_transactions,
        report.maintenance_transactions,
        report.successful_transactions,
        report.failed_transactions,
        report.extend_footprint_ttl_operations,
        report.restore_footprint_operations,
        report.total_fees_paid_stroops
    );
    output.push_str("Average declared Soroban resources per maintenance transaction:\n");
    output.push_str(&format!(
        "  Instructions: {}\n  Read bytes: {}\n  Write bytes: {}\n",
        format_average(report.average_instructions),
        format_average(report.average_read_bytes),
        format_average(report.average_write_bytes)
    ));
    if !report.transactions.is_empty() {
        output.push_str("Transactions:\n");
        for transaction in &report.transactions {
            let operations = transaction
                .operations
                .iter()
                .map(|operation| operation.label())
                .collect::<Vec<_>>()
                .join(", ");
            let status = match transaction.status {
                TxAuditStatus::Success => "SUCCESS",
                TxAuditStatus::Failed => "FAILED",
            };
            output.push_str(&format!(
                "  {} ledger={} status={} fee={} stroops operations=[{}]\n",
                transaction.tx_hash,
                transaction.ledger,
                status,
                transaction.fee_paid_stroops,
                operations
            ));
        }
    }
    output
}

fn format_average(value: Option<f64>) -> String {
    value.map_or_else(|| "n/a".to_owned(), |value| format!("{value:.2}"))
}

pub async fn run_tx_audit(args: TxAuditArgs) -> i32 {
    let contract_id = match args
        .contract_id
        .as_deref()
        .map(sentinel_core::parse_contract_id)
        .transpose()
    {
        Ok(contract_id) => contract_id,
        Err(error) => {
            eprintln!("Error: {error}");
            return EXIT_INVALID_ARGS;
        }
    };
    let rpc_url = match resolve_rpc_url(&args.network, args.rpc_url.as_deref()) {
        Ok(url) => url,
        Err(error) => {
            eprintln!("Error: {error}");
            return EXIT_INVALID_ARGS;
        }
    };

    let client = SorobanRpcClient::new(rpc_url);
    let result = async {
        let response = client
            .get_transactions(args.start_ledger, args.limit)
            .await?;
        audit_transactions(args.start_ledger, &response.transactions, contract_id)
    }
    .await;

    let report = match result {
        Ok(report) => report,
        Err(error) => {
            eprintln!("Error: {error}");
            return EXIT_RPC_FAILURE;
        }
    };
    match args.format.as_str() {
        "json" => match serde_json::to_string_pretty(&report) {
            Ok(json) => println!("{json}"),
            Err(error) => {
                eprintln!("Error: cannot serialize transaction audit report: {error}");
                return EXIT_RPC_FAILURE;
            }
        },
        _ => print!("{}", render_text(&report)),
    }
    EXIT_OK
}
