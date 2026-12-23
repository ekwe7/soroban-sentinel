//! Z-score based anomaly detection for TTL time-series analysis.
//!
//! **IMPORTANT**: This is a STUB IMPLEMENTATION placeholder.
//! The actual statistical algorithms must be provided by domain experts.
//! Current implementation uses basic z-score calculation for integration testing only.

use serde::{Deserialize, Serialize};

/// Classification of a detected anomaly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnomalyKind {
    /// Unusual increase in TTL.
    SpikeUp,
    /// Unusual decrease in TTL.
    SpikeDown,
}

/// A detected anomaly in a TTL time-series.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TtlAnomaly {
    /// Index in the observation sequence where the anomaly occurred.
    pub observation_index: usize,
    /// Ledger sequence where the anomaly was detected.
    pub ledger: u32,
    /// Observed TTL value (remaining_ledgers).
    pub observed_value: i64,
    /// Calculated z-score for this observation.
    pub z_score: f64,
    /// Detection threshold that was exceeded.
    pub threshold: f64,
    /// Classification of the anomaly.
    pub kind: AnomalyKind,
}

/// Detects anomalies in a TTL time-series using z-score analysis.
///
/// # Stub Implementation Notice
///
/// This is a placeholder implementation using simple z-score calculation on
/// the first-order differences (deltas) of TTL values. The actual statistical
/// algorithm should:
/// - Account for expected linear decay patterns
/// - Use robust statistical measures (e.g. median absolute deviation)
/// - Consider autocorrelation and seasonality
/// - Distinguish between TTL bumps and genuine anomalies
///
/// # Arguments
///
/// * `ledgers` - Ledger sequence numbers for each observation
/// * `remaining_ledgers` - Corresponding remaining TTL values
/// * `z_threshold` - Z-score threshold for anomaly detection (typically 2.5-3.0)
///
/// # Returns
///
/// Vector of detected anomalies exceeding the z-score threshold.
pub fn detect_ttl_anomalies(
    ledgers: &[u32],
    remaining_ledgers: &[i64],
    z_threshold: f64,
) -> Vec<TtlAnomaly> {
    if ledgers.len() < 3 || ledgers.len() != remaining_ledgers.len() || z_threshold <= 0.0 {
        return Vec::new();
    }

    // **STUB**: Calculate deltas (first-order differences)
    let mut deltas = Vec::with_capacity(ledgers.len() - 1);
    for i in 1..remaining_ledgers.len() {
        deltas.push((remaining_ledgers[i] - remaining_ledgers[i - 1]) as f64);
    }

    if deltas.is_empty() {
        return Vec::new();
    }

    // Calculate mean and standard deviation of deltas
    let mean = deltas.iter().sum::<f64>() / deltas.len() as f64;
    let variance = deltas
        .iter()
        .map(|d| {
            let diff = d - mean;
            diff * diff
        })
        .sum::<f64>()
        / deltas.len() as f64;
    let std_dev = variance.sqrt();

    if std_dev < 1e-9 {
        // No variation - no anomalies
        return Vec::new();
    }

    // Detect anomalies based on z-scores of deltas
    let mut anomalies = Vec::new();
    for (i, delta) in deltas.iter().enumerate() {
        let z_score = (delta - mean) / std_dev;
        let abs_z = z_score.abs();

        if abs_z > z_threshold {
            let kind = if *delta > 0.0 {
                AnomalyKind::SpikeUp
            } else {
                AnomalyKind::SpikeDown
            };

            anomalies.push(TtlAnomaly {
                observation_index: i + 1, // delta[i] corresponds to observation[i+1]
                ledger: ledgers[i + 1],
                observed_value: remaining_ledgers[i + 1],
                z_score: round_4(z_score),
                threshold: z_threshold,
                kind,
            });
        }
    }

    anomalies
}

fn round_4(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_steady_decay_produces_no_anomalies() {
        let ledgers = vec![
            5_000_000,
            5_017_280,
            5_034_560,
            5_051_840,
        ];
        let remaining = vec![
            100_000,
            95_000,
            90_000,
            85_000,
        ];

        let anomalies = detect_ttl_anomalies(&ledgers, &remaining, 2.5);
        assert_eq!(anomalies.len(), 0);
    }

    #[test]
    fn test_detects_sharp_increase() {
        let ledgers = vec![
            5_000_000,
            5_017_280,
            5_034_560, // Sharp increase here
            5_051_840,
        ];
        let remaining = vec![
            100_000,
            95_000,
            150_000, // +55,000 (vs expected ~-5,000)
            145_000,
        ];

        let anomalies = detect_ttl_anomalies(&ledgers, &remaining, 2.0);
        assert_eq!(anomalies.len(), 1);
        assert_eq!(anomalies[0].kind, AnomalyKind::SpikeUp);
        assert_eq!(anomalies[0].ledger, 5_034_560);
    }

    #[test]
    fn test_detects_sharp_decrease() {
        let ledgers = vec![
            5_000_000,
            5_017_280,
            5_034_560, // Sharp drop here
            5_051_840,
        ];
        let remaining = vec![
            100_000,
            95_000,
            50_000, // -45,000 (vs expected ~-5,000)
            45_000,
        ];

        let anomalies = detect_ttl_anomalies(&ledgers, &remaining, 2.0);
        assert_eq!(anomalies.len(), 1);
        assert_eq!(anomalies[0].kind, AnomalyKind::SpikeDown);
        assert_eq!(anomalies[0].ledger, 5_034_560);
    }

    #[test]
    fn test_respects_z_threshold() {
        let ledgers = vec![5_000_000, 5_017_280, 5_034_560];
        let remaining = vec![100_000, 95_000, 150_000];

        // High threshold: no detection
        let anomalies_high = detect_ttl_anomalies(&ledgers, &remaining, 100.0);
        assert_eq!(anomalies_high.len(), 0);

        // Low threshold: detection
        let anomalies_low = detect_ttl_anomalies(&ledgers, &remaining, 1.0);
        assert!(anomalies_low.len() > 0);
    }

    #[test]
    fn test_insufficient_data() {
        let anomalies = detect_ttl_anomalies(&[1_000_000], &[100_000], 2.5);
        assert_eq!(anomalies.len(), 0);
    }

    #[test]
    fn test_zero_threshold_returns_empty() {
        let ledgers = vec![5_000_000, 5_017_280, 5_034_560];
        let remaining = vec![100_000, 95_000, 90_000];
        let anomalies = detect_ttl_anomalies(&ledgers, &remaining, 0.0);
        assert_eq!(anomalies.len(), 0);
    }

    #[test]
    fn test_negative_threshold_returns_empty() {
        let ledgers = vec![5_000_000, 5_017_280, 5_034_560];
        let remaining = vec![100_000, 95_000, 90_000];
        let anomalies = detect_ttl_anomalies(&ledgers, &remaining, -2.5);
        assert_eq!(anomalies.len(), 0);
    }
}
