//! Compare proactive TTL maintenance with modeled restore-on-access costs.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use super::{Durability, EntryType, FootprintFeeCalculator, RestoreFeeCalculator, StorageEntry};
use crate::{SentinelError, SentinelResult};

/// Input parameters for a restore-versus-bump estimate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreRoiRequest {
    pub entry_type: EntryType,
    pub durability: Durability,
    /// Full serialized ledger-entry size in bytes.
    pub entry_byte_size: u32,
    /// Expected restore-triggering invocations per month.
    pub invocations_per_month: u64,
    pub horizon_months: u32,
    /// Caller-projected monthly cost of proactive bumps, including rent and fees.
    pub proactive_bump_cost_per_month_stroops: u128,
}

/// Cost-effective strategy for the supplied horizon and invocation rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestoreRoiRecommendation {
    ProactiveBump,
    AllowArchival,
    BreakEven,
}

/// Proactive and restore-on-access costs over the requested horizon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreRoiReport {
    pub entry_type: EntryType,
    pub durability: Durability,
    pub entry_byte_size: u32,
    pub invocations_per_month: u64,
    pub horizon_months: u32,
    pub proactive_bump_cost_per_month_stroops: u128,
    pub proactive_bump_cost_over_horizon_stroops: u128,
    pub restoration_fee_per_invocation_stroops: Option<u128>,
    pub footprint_write_fee_penalty_per_invocation_stroops: Option<u128>,
    /// Restore fee plus the modeled write-footprint penalty per restore event.
    pub archival_cost_per_invocation_stroops: Option<u128>,
    pub archival_cost_over_horizon_stroops: Option<u128>,
    /// Smallest whole invocation rate at which archival costs meet or exceed
    /// proactive costs. `None` when archival cannot be priced.
    pub break_even_invocations_per_month: Option<u128>,
    pub recommendation: RestoreRoiRecommendation,
    pub warnings: Vec<String>,
}

/// Estimates proactive bump costs versus a restore event for every invocation
/// over the horizon. The caller supplies the monthly proactive cost because
/// bump cadence and rent parameters are network-specific.
pub fn analyze_restore_roi(
    request: RestoreRoiRequest,
    restore_fees: &RestoreFeeCalculator,
    footprint_fees: &FootprintFeeCalculator,
) -> SentinelResult<RestoreRoiReport> {
    if request.entry_byte_size == 0 {
        return Err(invalid_argument(
            "entry byte size must be greater than zero",
        ));
    }
    if request.horizon_months == 0 {
        return Err(invalid_argument("horizon must be at least one month"));
    }

    let proactive_bump_cost_over_horizon_stroops = request
        .proactive_bump_cost_per_month_stroops
        .checked_mul(u128::from(request.horizon_months))
        .ok_or_else(|| invalid_argument("proactive bump cost overflows u128"))?;

    if request.durability == Durability::Temporary {
        return Ok(RestoreRoiReport {
            entry_type: request.entry_type,
            durability: request.durability,
            entry_byte_size: request.entry_byte_size,
            invocations_per_month: request.invocations_per_month,
            horizon_months: request.horizon_months,
            proactive_bump_cost_per_month_stroops: request.proactive_bump_cost_per_month_stroops,
            proactive_bump_cost_over_horizon_stroops,
            restoration_fee_per_invocation_stroops: None,
            footprint_write_fee_penalty_per_invocation_stroops: None,
            archival_cost_per_invocation_stroops: None,
            archival_cost_over_horizon_stroops: None,
            break_even_invocations_per_month: None,
            recommendation: RestoreRoiRecommendation::ProactiveBump,
            warnings: vec![
                "Temporary entries cannot be restored after archival; archival is not recommended."
                    .to_string(),
            ],
        });
    }

    let byte_size = usize::try_from(request.entry_byte_size)
        .map_err(|_| invalid_argument("entry byte size cannot be represented on this platform"))?;
    let entry = StorageEntry::new(
        "restore-roi-estimate",
        request.entry_type,
        request.durability,
        byte_size,
        0,
        0,
    );
    let restoration = restore_fees.calculate(&entry).map_err(|error| {
        invalid_argument(format!("could not estimate restoration fee: {error}"))
    })?;
    let write_fee_penalty_stroops =
        footprint_fees.calculate_write_fee(u64::from(request.entry_byte_size));
    let archival_cost_per_invocation_stroops = restoration
        .total_stroops
        .checked_add(write_fee_penalty_stroops)
        .ok_or_else(|| invalid_argument("archival cost per invocation overflows u128"))?;
    let invocations_over_horizon =
        u128::from(request.invocations_per_month) * u128::from(request.horizon_months);
    let archival_cost_over_horizon_stroops = archival_cost_per_invocation_stroops
        .checked_mul(invocations_over_horizon)
        .ok_or_else(|| invalid_argument("archival cost over horizon overflows u128"))?;
    let break_even_invocations_per_month = if archival_cost_per_invocation_stroops == 0 {
        None
    } else {
        Some(
            request
                .proactive_bump_cost_per_month_stroops
                .div_ceil(archival_cost_per_invocation_stroops),
        )
    };

    let recommendation =
        match archival_cost_over_horizon_stroops.cmp(&proactive_bump_cost_over_horizon_stroops) {
            Ordering::Less => RestoreRoiRecommendation::AllowArchival,
            Ordering::Equal => RestoreRoiRecommendation::BreakEven,
            Ordering::Greater => RestoreRoiRecommendation::ProactiveBump,
        };

    Ok(RestoreRoiReport {
        entry_type: request.entry_type,
        durability: request.durability,
        entry_byte_size: request.entry_byte_size,
        invocations_per_month: request.invocations_per_month,
        horizon_months: request.horizon_months,
        proactive_bump_cost_per_month_stroops: request.proactive_bump_cost_per_month_stroops,
        proactive_bump_cost_over_horizon_stroops,
        restoration_fee_per_invocation_stroops: Some(restoration.total_stroops),
        footprint_write_fee_penalty_per_invocation_stroops: Some(write_fee_penalty_stroops),
        archival_cost_per_invocation_stroops: Some(archival_cost_per_invocation_stroops),
        archival_cost_over_horizon_stroops: Some(archival_cost_over_horizon_stroops),
        break_even_invocations_per_month,
        recommendation,
        warnings: Vec::new(),
    })
}

fn invalid_argument(message: impl std::fmt::Display) -> SentinelError {
    SentinelError::InvalidArgument(message.to_string())
}
