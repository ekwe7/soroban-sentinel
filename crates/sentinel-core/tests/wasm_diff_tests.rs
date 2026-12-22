use sentinel_core::{diff_wasm_modules, SentinelError, WasmChange, WasmDiffCategory};
use stellar_xdr::curr::{Limits, ScSpecEntry, ScSpecUdtEnumCaseV0, ScSpecUdtEnumV0, WriteXdr};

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
    let mut out = vec![id];
    leb(payload.len(), &mut out);
    out.extend(payload);
    out
}

fn name(value: &str, out: &mut Vec<u8>) {
    leb(value.len(), out);
    out.extend_from_slice(value.as_bytes());
}

fn module(import: Option<(&str, &str)>, exports: &[&str]) -> Vec<u8> {
    module_with_signature(import, exports, 0)
}

fn module_with_signature(
    import: Option<(&str, &str)>,
    exports: &[&str],
    parameter_count: usize,
) -> Vec<u8> {
    let mut wasm = b"\0asm\x01\0\0\0".to_vec();
    let mut function_type = vec![1, 0x60];
    leb(parameter_count, &mut function_type);
    function_type.extend(vec![0x7f; parameter_count]);
    function_type.push(0);
    wasm.extend(section(1, function_type));

    if let Some((module, field)) = import {
        let mut payload = vec![1];
        name(module, &mut payload);
        name(field, &mut payload);
        payload.extend_from_slice(&[0, 0]);
        wasm.extend(section(2, payload));
    } else if !exports.is_empty() {
        let mut functions = Vec::new();
        leb(exports.len(), &mut functions);
        for _ in exports {
            functions.push(0);
        }
        wasm.extend(section(3, functions));
    }

    if !exports.is_empty() {
        let mut payload = Vec::new();
        leb(exports.len(), &mut payload);
        for (index, export) in exports.iter().enumerate() {
            name(export, &mut payload);
            payload.extend_from_slice(&[0, index as u8]);
        }
        wasm.extend(section(7, payload));
    }
    if import.is_none() && !exports.is_empty() {
        let mut code = Vec::new();
        leb(exports.len(), &mut code);
        for _ in exports {
            code.extend_from_slice(&[2, 0, 0x0b]);
        }
        wasm.extend(section(10, code));
    }
    wasm
}

fn module_with_storage_spec(cases: &[(&str, u32)]) -> Vec<u8> {
    let mut wasm = module(None, &[]);
    let spec = ScSpecEntry::UdtEnumV0(ScSpecUdtEnumV0 {
        doc: "".try_into().unwrap(),
        lib: "".try_into().unwrap(),
        name: "DataKey".try_into().unwrap(),
        cases: cases
            .iter()
            .map(|(name, value)| ScSpecUdtEnumCaseV0 {
                doc: "".try_into().unwrap(),
                name: (*name).try_into().unwrap(),
                value: *value,
            })
            .collect::<Vec<_>>()
            .try_into()
            .unwrap(),
    });
    let mut payload = Vec::new();
    name("contractspecv0", &mut payload);
    payload.extend(spec.to_xdr(Limits::none()).unwrap());
    wasm.extend(section(0, payload));
    wasm
}

fn has_change(
    report: &sentinel_core::WasmDiffReport,
    category: WasmDiffCategory,
    change: WasmChange,
    name: &str,
) -> bool {
    report
        .changes
        .iter()
        .any(|item| item.category == category && item.change == change && item.name == name)
}

#[test]
fn identical_modules_have_zero_diff() {
    let wasm = module(Some(("l", "0")), &["run"]);
    let report = diff_wasm_modules(&wasm, &wasm).expect("valid WASM");

    assert_eq!(report.old_size, wasm.len());
    assert_eq!(report.new_size, wasm.len());
    assert_eq!(report.size_delta, 0);
    assert!(report.changes.is_empty());
    assert!(!report.breaking_spec_change);
}

#[test]
fn reports_added_host_import() {
    let old = module(None, &[]);
    let new = module(Some(("l", "0")), &[]);
    let report = diff_wasm_modules(&old, &new).expect("valid WASM");

    assert!(has_change(
        &report,
        WasmDiffCategory::Import,
        WasmChange::Added,
        "l::0::Function"
    ));
    assert_ne!(report.size_delta, 0);
}

#[test]
fn removed_exported_function_is_breaking() {
    let old = module(None, &["keep", "remove"]);
    let new = module(None, &["keep"]);
    let report = diff_wasm_modules(&old, &new).expect("valid WASM");

    assert!(has_change(
        &report,
        WasmDiffCategory::Export,
        WasmChange::Removed,
        "remove"
    ));
    assert!(report.breaking_spec_change);
}

#[test]
fn changed_exported_function_signature_is_modified_and_breaking() {
    let old = module_with_signature(None, &["run"], 0);
    let new = module_with_signature(None, &["run"], 1);
    let report = diff_wasm_modules(&old, &new).expect("valid WASM");

    assert!(has_change(
        &report,
        WasmDiffCategory::Export,
        WasmChange::Modified,
        "run"
    ));
    assert!(report.breaking_spec_change);
}

#[test]
fn altered_storage_key_spec_is_reported_as_breaking() {
    let old = module_with_storage_spec(&[("Count", 0), ("Owner", 1)]);
    let new = module_with_storage_spec(&[("Count", 0)]);
    let report = diff_wasm_modules(&old, &new).expect("valid contract spec");

    assert!(has_change(
        &report,
        WasmDiffCategory::ContractSpec,
        WasmChange::Modified,
        "enum::DataKey"
    ));
    assert!(report.breaking_spec_change);
}

#[test]
fn malformed_bytecode_returns_invalid_wasm() {
    assert!(matches!(
        diff_wasm_modules(b"not wasm", b"\0asm\x01\0\0\0"),
        Err(SentinelError::InvalidWasm(_))
    ));
}
