use sentinel_core::adapters::MAX_WASM_ANALYSIS_BYTES;
use sentinel_core::{
    analyze_wasm_memory_limits, SentinelError, WasmMemoryConfig, WASM_PAGE_SIZE_BYTES,
};

fn leb(mut value: usize, out: &mut Vec<u8>) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn section(id: u8, payload: Vec<u8>) -> Vec<u8> {
    let mut bytes = vec![id];
    leb(payload.len(), &mut bytes);
    bytes.extend(payload);
    bytes
}

fn wasm(sections: Vec<(u8, Vec<u8>)>) -> Vec<u8> {
    let mut bytes = b"\0asm\x01\0\0\0".to_vec();
    for (id, payload) in sections {
        bytes.extend(section(id, payload));
    }
    bytes
}

fn config(
    max_linear_memory_bytes: u64,
    max_table_elements: u64,
    max_globals: u64,
    max_data_bytes: u64,
    warning_threshold: f64,
) -> WasmMemoryConfig {
    WasmMemoryConfig {
        max_linear_memory_bytes,
        max_table_elements,
        max_globals,
        max_data_bytes,
        warning_threshold,
    }
}

fn bounded_soroban_wasm() -> Vec<u8> {
    wasm(vec![
        (4, vec![1, 0x70, 1, 1, 4]),
        (5, vec![1, 1, 1, 2]),
        (6, vec![1, 0x7f, 0, 0x41, 0, 0x0b]),
        (
            11,
            vec![2, 0, 0x41, 0, 0x0b, 3, b'a', b'b', b'c', 1, 2, b'x', b'y'],
        ),
    ])
}

#[test]
fn parses_declared_limits_and_active_passive_data() {
    let report = analyze_wasm_memory_limits(
        &bounded_soroban_wasm(),
        &config(4 * WASM_PAGE_SIZE_BYTES, 8, 4, 10, 0.8),
    )
    .expect("valid WASM");

    assert_eq!(report.memories.len(), 1);
    assert_eq!(report.memories[0].initial_bytes, WASM_PAGE_SIZE_BYTES);
    assert_eq!(
        report.memories[0].maximum_bytes,
        Some(2 * WASM_PAGE_SIZE_BYTES)
    );
    assert_eq!(report.initial_memory_bytes, WASM_PAGE_SIZE_BYTES);
    assert_eq!(report.maximum_memory_bytes, Some(2 * WASM_PAGE_SIZE_BYTES));
    assert_eq!(report.initial_memory_utilization_ratio, 0.25);
    assert_eq!(report.maximum_memory_utilization_ratio, Some(0.5));

    assert_eq!(report.tables.len(), 1);
    assert_eq!(report.initial_table_elements, 1);
    assert_eq!(report.maximum_table_elements, Some(4));
    assert_eq!(report.global_count, 1);
    assert_eq!(report.active_data_bytes, 3);
    assert_eq!(report.passive_data_bytes, 2);
    assert_eq!(report.total_data_bytes, 5);
    assert!(report.warnings.is_empty());
}

#[test]
fn warns_for_unbounded_memory_and_high_ceiling_utilization() {
    let unbounded = wasm(vec![(5, vec![1, 0, 1])]);
    let report = analyze_wasm_memory_limits(
        &unbounded,
        &config(2 * WASM_PAGE_SIZE_BYTES, 10, 10, 10, 0.8),
    )
    .expect("valid unbounded-memory module");

    assert_eq!(report.maximum_memory_bytes, None);
    assert_eq!(report.maximum_memory_utilization_ratio, None);
    assert!(report
        .warnings
        .iter()
        .any(|warning| warning.contains("no declared maximum")));

    let bounded = analyze_wasm_memory_limits(
        &bounded_soroban_wasm(),
        &config(WASM_PAGE_SIZE_BYTES, 2, 2, 4, 0.8),
    )
    .expect("valid bounded module");
    assert!(bounded
        .warnings
        .iter()
        .any(|warning| warning.contains("maximum linear memory")));
    assert!(bounded
        .warnings
        .iter()
        .any(|warning| warning.contains("maximum table size")));
    assert!(bounded
        .warnings
        .iter()
        .any(|warning| warning.contains("data segments")));
}

#[test]
fn malformed_wasm_and_invalid_config_return_errors() {
    let malformed =
        analyze_wasm_memory_limits(b"not wasm", &config(WASM_PAGE_SIZE_BYTES, 10, 10, 10, 0.8));
    assert!(matches!(
        malformed,
        Err(SentinelError::WasmAnalysisError(_))
    ));

    let invalid_config = analyze_wasm_memory_limits(
        &wasm(Vec::new()),
        &config(WASM_PAGE_SIZE_BYTES, 10, 10, 10, 1.1),
    );
    assert!(matches!(
        invalid_config,
        Err(SentinelError::InvalidArgument(_))
    ));

    let oversized = vec![0; MAX_WASM_ANALYSIS_BYTES + 1];
    let oversized =
        analyze_wasm_memory_limits(&oversized, &config(WASM_PAGE_SIZE_BYTES, 10, 10, 10, 0.8));
    assert!(matches!(
        oversized,
        Err(SentinelError::WasmAnalysisError(_))
    ));
}
