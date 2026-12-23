//! Half-life decay and churn velocity modeling for storage TTL analysis.
//!
//! **IMPORTANT**: This is a STUB IMPLEMENTATION placeholder.
//! The actual statistical algorithms must be provided by domain experts.
//! Current implementation uses simple approximations for integration testing only.

use serde::{Deserialize, Serialize};

/// Result of half-life decay analysis for a storage entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HalfLifeMetrics {
    /// Half-life in ledgers (number of ledgers for TTL to decay to 50% of initial value).
    pub half_life_ledgers: Option<f64>,
    /// Half-life in calendar days.
    pub half_life_days: Option<f64>,
    /// Churn velocity: rate of TTL change per unit time.
    pub churn_velocity: Option<f64>,
    /// Diagnostic message when calculation cannot be performed.
    pub diagnostic: Option<String>,
}

/// Calculates half-life decay metrics from a time-series of TTL observations.
///
/// # Stub Implementation Notice
///
/// This is a placeholder implementation that provides reasonable approximations
/// for CLI integration testing. The actual statistical algorithm should:
/// - Model exponential decay rather than linear decay
/// - Account for discrete ledger-based measurements
/// - Handle irregular sampling intervals
/// - Provide confidence intervals
///
/// # Arguments
///
/// * `timestamps_secs` - Unix epoch timestamps for each observation
/// * `remaining_ledgers` - Corresponding remaining TTL values in ledgers
/// * `ledger_velocity_seconds` - Average seconds per ledger
///
/// # Returns
///
/// Half-life metrics if calculation is possible, with diagnostics for edge cases.
pub fn calculate_half_life(
    timestamps_secs: &[i64],
    remaining_ledgers: &[i64],
    ledger_velocity_seconds: f64,
) -> HalfLifeMetrics {
    if timestamps_secs.len() < 2 || timestamps_secs.len() != remaining_ledgers.len() {
        return HalfLifeMetrics {
            half_life_ledgers: None,
            half_life_days: None,
            churn_velocity: None,
            diagnostic: Some("Insufficient observations (need >= 2 matching pairs)".to_string()),
        };
    }

    // **STUB**: Simple linear approximation
    // Real implementation should fit exponential decay model
    let n = timestamps_secs.len();
    let time_span_secs = (timestamps_secs[n - 1] - timestamps_secs[0]) as f64;
    let ttl_delta = (remaining_ledgers[n - 1] - remaining_ledgers[0]) as f64;

    if time_span_secs.abs() < 1.0 {
        return HalfLifeMetrics {
            half_life_ledgers: None,
            half_life_days: None,
            churn_velocity: None,
            diagnostic: Some("Time span too small for meaningful calculation".to_string()),
        };
    }

    // Churn velocity: TTL change per day
    let churn_velocity = ttl_delta / (time_span_secs / 86_400.0);

    // **STUB**: Approximate half-life assuming constant decay rate
    // For exponential decay: N(t) = N0 * e^(-λt), half-life = ln(2)/λ
    // Here we use linear approximation: if TTL decays at rate r per day, half-life ≈ initial_TTL / (2*r)
    let decay_rate_per_day = churn_velocity.abs();
    
    if decay_rate_per_day < 0.001 {
        return HalfLifeMetrics {
            half_life_ledgers: None,
            half_life_days: None,
            churn_velocity: Some(round_4(churn_velocity)),
            diagnostic: Some("Decay rate too small to estimate half-life".to_string()),
        };
    }

    let initial_ttl = remaining_ledgers[0].max(0) as f64;
    let half_life_days_approx = if initial_ttl > 0.0 {
        initial_ttl / (2.0 * decay_rate_per_day)
    } else {
        return HalfLifeMetrics {
            half_life_ledgers: None,
            half_life_days: None,
            churn_velocity: Some(round_4(churn_velocity)),
            diagnostic: Some("Initial TTL is zero or negative".to_string()),
        };
    };

    let half_life_ledgers = half_life_days_approx * (86_400.0 / ledger_velocity_seconds);

    HalfLifeMetrics {
        half_life_ledgers: Some(round_2(half_life_ledgers)),
        half_life_days: Some(round_2(half_life_days_approx)),
        churn_velocity: Some(round_4(churn_velocity)),
        diagnostic: None,
    }
}

fn round_2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn round_4(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_calculates_half_life_from_steady_decay() {
        let timestamps = vec![
            1_700_000_000,
            1_700_086_400, // +1 day
            1_700_172_800, // +2 days
        ];
        let remaining = vec![
            100_000, // Initial
            95_000,  // -5000 after 1 day
            90_000,  // -5000 after 2 days
        ];
        let ledger_velocity = 5.0;

        let metrics = calculate_half_life(&timestamps, &remaining, ledger_velocity);
        
        assert!(metrics.half_life_ledgers.is_some());
        assert!(metrics.half_life_days.is_some());
        assert!(metrics.churn_velocity.is_some());
        assert!(metrics.diagnostic.is_none());
        
        // Churn velocity should be negative (decaying)
        assert!(metrics.churn_velocity.unwrap() < 0.0);
    }

    #[test]
    fn test_insufficient_observations() {
        let metrics = calculate_half_life(&[1_000_000], &[100_000], 5.0);
        assert!(metrics.diagnostic.is_some());
        assert!(metrics.half_life_ledgers.is_none());
    }

    #[test]
    fn test_mismatched_lengths() {
        let metrics = calculate_half_life(&[1_000_000, 1_001_000], &[100_000], 5.0);
        assert!(metrics.diagnostic.is_some());
    }

    #[test]
    fn test_zero_time_span() {
        let timestamps = vec![1_000_000, 1_000_000];
        let remaining = vec![100_000, 95_000];
        let metrics = calculate_half_life(&timestamps, &remaining, 5.0);
        assert!(metrics.diagnostic.is_some());
    }
}
