use serde::Serialize;
use stellar_xdr::curr::{
    LedgerKey, OperationBody, ReadXdr, ScAddress, TransactionExt, TransactionResult,
    TransactionResultResult,
};

use crate::adapters::{
    safe_xdr_limits, unwrap_fee_bump_envelope, RpcTransactionRecord, MAX_TRANSACTIONS_PER_REQUEST,
};
use crate::error::{SentinelError, SentinelResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TxAuditOperation {
    ExtendFootprintTtl,
    RestoreFootprint,
}

impl TxAuditOperation {
    pub fn label(self) -> &'static str {
        match self {
            Self::ExtendFootprintTtl => "ExtendFootprintTtl",
            Self::RestoreFootprint => "RestoreFootprint",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TxAuditStatus {
    Success,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuditedTransaction {
    pub tx_hash: String,
    pub ledger: u32,
    pub status: TxAuditStatus,
    pub fee_paid_stroops: u64,
    pub operations: Vec<TxAuditOperation>,
    pub instructions: u32,
    pub read_bytes: u32,
    pub write_bytes: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TxAuditReport {
    pub start_ledger: u32,
    pub scanned_transactions: usize,
    pub maintenance_transactions: usize,
    pub successful_transactions: usize,
    pub failed_transactions: usize,
    pub extend_footprint_ttl_operations: usize,
    pub restore_footprint_operations: usize,
    pub total_fees_paid_stroops: u128,
    pub average_instructions: Option<f64>,
    pub average_read_bytes: Option<f64>,
    pub average_write_bytes: Option<f64>,
    pub transactions: Vec<AuditedTransaction>,
}

/// Decodes and summarizes one bounded page of Soroban maintenance transactions.
pub fn audit_transactions(
    start_ledger: u32,
    records: &[RpcTransactionRecord],
    contract_id: Option<[u8; 32]>,
) -> SentinelResult<TxAuditReport> {
    if start_ledger == 0 {
        return Err(SentinelError::InvalidArgument(
            "start_ledger must be greater than 0".to_owned(),
        ));
    }
    if records.len() > MAX_TRANSACTIONS_PER_REQUEST as usize {
        return Err(SentinelError::InvalidArgument(format!(
            "transaction page exceeds the limit of {MAX_TRANSACTIONS_PER_REQUEST}"
        )));
    }

    let mut report = TxAuditReport {
        start_ledger,
        scanned_transactions: records.len(),
        maintenance_transactions: 0,
        successful_transactions: 0,
        failed_transactions: 0,
        extend_footprint_ttl_operations: 0,
        restore_footprint_operations: 0,
        total_fees_paid_stroops: 0,
        average_instructions: None,
        average_read_bytes: None,
        average_write_bytes: None,
        transactions: Vec::new(),
    };
    let mut total_instructions = 0_u128;
    let mut total_read_bytes = 0_u128;
    let mut total_write_bytes = 0_u128;

    for record in records {
        if record.ledger < start_ledger {
            return Err(SentinelError::SerializationError(format!(
                "getTransactions returned ledger {} before requested start ledger {start_ledger}",
                record.ledger
            )));
        }

        let transaction = unwrap_fee_bump_envelope(&record.envelope_xdr)?;
        let operations: Vec<TxAuditOperation> = transaction
            .operations
            .iter()
            .filter_map(|operation| match &operation.body {
                OperationBody::ExtendFootprintTtl(_) => Some(TxAuditOperation::ExtendFootprintTtl),
                OperationBody::RestoreFootprint(_) => Some(TxAuditOperation::RestoreFootprint),
                _ => None,
            })
            .collect();
        if operations.is_empty() {
            continue;
        }

        let TransactionExt::V1(transaction_data) = &transaction.ext else {
            return Err(SentinelError::SerializationError(format!(
                "maintenance transaction {} has no Soroban resource data",
                record.tx_hash
            )));
        };
        if let Some(contract_id) = contract_id {
            let contract_address = ScAddress::Contract(stellar_xdr::curr::Hash(contract_id));
            let has_contract = transaction_data
                .resources
                .footprint
                .read_only
                .iter()
                .chain(transaction_data.resources.footprint.read_write.iter())
                .any(|key| {
                    matches!(
                        key,
                        LedgerKey::ContractData(data) if data.contract == contract_address
                    )
                });
            if !has_contract {
                continue;
            }
        }

        let result = TransactionResult::from_xdr_base64(&record.result_xdr, safe_xdr_limits())
            .map_err(|error| {
                SentinelError::SerializationError(format!(
                    "cannot decode transaction result for {}: {error}",
                    record.tx_hash
                ))
            })?;
        if result.fee_charged < 0 {
            return Err(SentinelError::SerializationError(format!(
                "transaction {} has a negative charged fee",
                record.tx_hash
            )));
        }
        let status = match record.status.as_str() {
            "SUCCESS" => TxAuditStatus::Success,
            "FAILED" => TxAuditStatus::Failed,
            other => {
                return Err(SentinelError::SerializationError(format!(
                    "transaction {} has unrecognized status {other:?}",
                    record.tx_hash
                )))
            }
        };
        let result_succeeded = matches!(
            &result.result,
            TransactionResultResult::TxSuccess(_)
                | TransactionResultResult::TxFeeBumpInnerSuccess(_)
        );
        if result_succeeded != (status == TxAuditStatus::Success) {
            return Err(SentinelError::SerializationError(format!(
                "transaction {} status does not match its XDR result",
                record.tx_hash
            )));
        }
        let fee_paid_stroops = u64::try_from(result.fee_charged).map_err(|error| {
            SentinelError::SerializationError(format!(
                "invalid charged fee for transaction {}: {error}",
                record.tx_hash
            ))
        })?;

        report.total_fees_paid_stroops = report
            .total_fees_paid_stroops
            .checked_add(u128::from(fee_paid_stroops))
            .ok_or_else(|| {
                SentinelError::SerializationError(
                    "total transaction fees exceed supported range".to_owned(),
                )
            })?;
        for operation in &operations {
            match operation {
                TxAuditOperation::ExtendFootprintTtl => {
                    report.extend_footprint_ttl_operations += 1;
                }
                TxAuditOperation::RestoreFootprint => {
                    report.restore_footprint_operations += 1;
                }
            }
        }
        match status {
            TxAuditStatus::Success => report.successful_transactions += 1,
            TxAuditStatus::Failed => report.failed_transactions += 1,
        }

        total_instructions += u128::from(transaction_data.resources.instructions);
        total_read_bytes += u128::from(transaction_data.resources.read_bytes);
        total_write_bytes += u128::from(transaction_data.resources.write_bytes);
        report.transactions.push(AuditedTransaction {
            tx_hash: record.tx_hash.clone(),
            ledger: record.ledger,
            status,
            fee_paid_stroops,
            operations,
            instructions: transaction_data.resources.instructions,
            read_bytes: transaction_data.resources.read_bytes,
            write_bytes: transaction_data.resources.write_bytes,
        });
    }

    report.maintenance_transactions = report.transactions.len();
    if report.maintenance_transactions > 0 {
        let count = report.maintenance_transactions as f64;
        report.average_instructions = Some(total_instructions as f64 / count);
        report.average_read_bytes = Some(total_read_bytes as f64 / count);
        report.average_write_bytes = Some(total_write_bytes as f64 / count);
    }
    Ok(report)
}
