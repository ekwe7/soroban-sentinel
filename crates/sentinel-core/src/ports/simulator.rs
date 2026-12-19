use async_trait::async_trait;

use crate::error::SentinelResult;

/// Result returned by a Soroban transaction simulation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RentEstimate {
    pub min_resource_fee_stroops: u64,
    pub latest_ledger: u32,
    pub cpu_instructions: u64,
    pub memory_bytes: u64,
}

/// Optional configuration for transaction simulation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SimulationOptions {
    /// Resource leeway percentage (0-100) to apply to simulated resource limits.
    /// When set, increases instruction, read_bytes, and write_bytes estimates
    /// to provide headroom against minor state changes between simulation and submission.
    pub resource_leeway_percent: Option<u8>,
}

impl SimulationOptions {
    /// Creates simulation options with no resource leeway.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the resource leeway percentage (0-100).
    pub fn with_resource_leeway(mut self, percent: u8) -> Self {
        self.resource_leeway_percent = Some(percent);
        self
    }
}

/// Port for simulating unsigned Soroban transactions.
#[async_trait]
pub trait SimulationEngine: Send + Sync {
    async fn simulate_transaction(
        &self,
        transaction_xdr_base64: &str,
        latest_ledger: u32,
    ) -> SentinelResult<RentEstimate>;

    /// Simulates a transaction with optional resource configuration.
    /// Default implementation delegates to `simulate_transaction` for backward compatibility.
    async fn simulate_transaction_with_options(
        &self,
        transaction_xdr_base64: &str,
        latest_ledger: u32,
        _options: SimulationOptions,
    ) -> SentinelResult<RentEstimate> {
        // Default implementation ignores options and delegates to the existing method.
        // Implementations that support resource leeway should override this method.
        self.simulate_transaction(transaction_xdr_base64, latest_ledger)
            .await
    }
}

#[derive(Debug, Clone, Default)]
pub struct MockSimulationEngine {
    result: Option<RentEstimate>,
    error: Option<crate::error::SentinelError>,
}

impl MockSimulationEngine {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_result(mut self, result: RentEstimate) -> Self {
        self.result = Some(result);
        self
    }
    pub fn with_error(mut self, error: crate::error::SentinelError) -> Self {
        self.error = Some(error);
        self
    }
}

#[async_trait]
impl SimulationEngine for MockSimulationEngine {
    async fn simulate_transaction(
        &self,
        _transaction_xdr_base64: &str,
        _latest_ledger: u32,
    ) -> SentinelResult<RentEstimate> {
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        self.result
            .clone()
            .ok_or_else(|| crate::error::SentinelError::RpcResponseError {
                code: -1,
                message: "mock simulation result not configured".to_owned(),
            })
    }

    async fn simulate_transaction_with_options(
        &self,
        transaction_xdr_base64: &str,
        latest_ledger: u32,
        _options: SimulationOptions,
    ) -> SentinelResult<RentEstimate> {
        // Mock ignores options for simplicity; real implementations apply them
        self.simulate_transaction(transaction_xdr_base64, latest_ledger)
            .await
    }
}
