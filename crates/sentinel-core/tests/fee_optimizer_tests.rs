use sentinel_core::domain::{urgency_rank, ThresholdConfig};

#[test]
fn fee_optimizer_orders_critical_before_warn_and_ok_brackets() {
    let thresholds = ThresholdConfig::new(100, 20);
    let mut candidates = [(120, "ok"), (19, "critical"), (50, "warn"), (0, "archived")];
    candidates.sort_by_key(|(remaining, _)| urgency_rank(*remaining, &thresholds));

    assert_eq!(
        candidates
            .iter()
            .map(|(_, label)| *label)
            .collect::<Vec<_>>(),
        vec!["archived", "critical", "warn", "ok"]
    );
}
