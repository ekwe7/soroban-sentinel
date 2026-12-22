//! Urgency ranking helpers used when simulated rent extensions share a fee budget.

use crate::domain::{evaluate_risk, RiskLevel, ThresholdConfig};

/// Rank an entry using the core TTL urgency brackets (Archived, Critical, Warn, Ok).
/// Lower values have higher urgency. Keeping this mapping here lets CLI callers use
/// the same bracket definitions as the rest of the domain risk engine.
pub fn urgency_rank(remaining_ledgers: i64, thresholds: &ThresholdConfig) -> u8 {
    match evaluate_risk(remaining_ledgers, thresholds) {
        RiskLevel::Archived => 0,
        RiskLevel::Critical => 1,
        RiskLevel::Warn => 2,
        RiskLevel::Ok => 3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urgency_rank_follows_core_ttl_brackets() {
        let thresholds = ThresholdConfig::new(100, 20);
        assert_eq!(urgency_rank(0, &thresholds), 0);
        assert_eq!(urgency_rank(19, &thresholds), 1);
        assert_eq!(urgency_rank(20, &thresholds), 2);
        assert_eq!(urgency_rank(99, &thresholds), 2);
        assert_eq!(urgency_rank(100, &thresholds), 3);
    }
}
