use sentinel_core::{
    analyze_restore_roi, Durability, EntryType, FootprintFeeCalculator, RestoreFeeCalculator,
    RestoreRoiRecommendation, RestoreRoiRequest,
};

fn restore_fees() -> RestoreFeeCalculator {
    RestoreFeeCalculator {
        fee_write_1kb: 1_000,
        min_persistent_entry_ttl: 4_096.try_into().unwrap(),
        fee_write_entry: 20_000,
        fee_read_1kb: 1_000,
        fee_read_entry: 5_000,
        persistent_rent_rate_denominator: 252_480.try_into().unwrap(),
    }
}

fn request(
    durability: Durability,
    invocations_per_month: u64,
    horizon_months: u32,
    proactive_bump_cost_per_month_stroops: u128,
) -> RestoreRoiRequest {
    RestoreRoiRequest {
        entry_type: EntryType::PersistentData,
        durability,
        entry_byte_size: 1_024,
        invocations_per_month,
        horizon_months,
        proactive_bump_cost_per_month_stroops,
    }
}

#[test]
fn frequent_access_recommends_proactive_bumps() {
    let report = analyze_restore_roi(
        request(Durability::Persistent, 100, 6, 100_000),
        &restore_fees(),
        &FootprintFeeCalculator::new(1_000, 2_000),
    )
    .expect("ROI estimate");

    assert_eq!(
        report.recommendation,
        RestoreRoiRecommendation::ProactiveBump
    );
    assert_eq!(report.proactive_bump_cost_over_horizon_stroops, 600_000);
    assert!(report.archival_cost_over_horizon_stroops.unwrap() > 600_000);
}

#[test]
fn dormant_access_can_make_archival_cheaper() {
    let report = analyze_restore_roi(
        request(Durability::Persistent, 0, 12, 100_000),
        &restore_fees(),
        &FootprintFeeCalculator::new(1_000, 2_000),
    )
    .expect("ROI estimate");

    assert_eq!(
        report.recommendation,
        RestoreRoiRecommendation::AllowArchival
    );
    assert_eq!(report.archival_cost_over_horizon_stroops, Some(0));
}

#[test]
fn exact_break_even_frequency_and_horizon_costs_are_reported() {
    let restore_fees = restore_fees();
    let footprint_fees = FootprintFeeCalculator::new(1_000, 2_000);
    let per_invocation = analyze_restore_roi(
        request(Durability::Persistent, 0, 1, 0),
        &restore_fees,
        &footprint_fees,
    )
    .unwrap()
    .archival_cost_per_invocation_stroops
    .unwrap();
    let report = analyze_restore_roi(
        request(Durability::Persistent, 3, 4, per_invocation * 3),
        &restore_fees,
        &footprint_fees,
    )
    .expect("ROI estimate");

    assert_eq!(report.break_even_invocations_per_month, Some(3));
    assert_eq!(report.recommendation, RestoreRoiRecommendation::BreakEven);
    assert_eq!(report.restoration_fee_per_invocation_stroops, Some(47_064));
    assert_eq!(
        report.footprint_write_fee_penalty_per_invocation_stroops,
        Some(2_000)
    );
    assert_eq!(
        report.archival_cost_over_horizon_stroops,
        Some(report.proactive_bump_cost_over_horizon_stroops)
    );
}

#[test]
fn non_integral_break_even_uses_the_first_whole_invocation_threshold() {
    let restore_fees = restore_fees();
    let footprint_fees = FootprintFeeCalculator::new(1_000, 2_000);
    let per_invocation = analyze_restore_roi(
        request(Durability::Persistent, 0, 1, 0),
        &restore_fees,
        &footprint_fees,
    )
    .unwrap()
    .archival_cost_per_invocation_stroops
    .unwrap();
    let proactive_monthly = per_invocation * 2 + 1;
    let report = analyze_restore_roi(
        request(Durability::Persistent, 2, 1, proactive_monthly),
        &restore_fees,
        &footprint_fees,
    )
    .expect("ROI estimate");

    assert_eq!(report.break_even_invocations_per_month, Some(3));
    assert_eq!(
        report.recommendation,
        RestoreRoiRecommendation::AllowArchival
    );
    assert!(report.archival_cost_over_horizon_stroops.unwrap() < proactive_monthly);
}

#[test]
fn temporary_entries_never_recommend_archival() {
    let report = analyze_restore_roi(
        request(Durability::Temporary, 0, 3, 10_000),
        &restore_fees(),
        &FootprintFeeCalculator::new(1_000, 2_000),
    )
    .expect("temporary entries are handled explicitly");

    assert_eq!(
        report.recommendation,
        RestoreRoiRecommendation::ProactiveBump
    );
    assert_eq!(report.archival_cost_over_horizon_stroops, None);
    assert_eq!(report.break_even_invocations_per_month, None);
    assert!(!report.warnings.is_empty());
}
