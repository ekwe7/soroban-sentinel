//! Structural cross-version comparison for Soroban contract WASM modules.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use stellar_xdr::curr::{Limited, Limits, ReadXdr, ScSpecEntry, WriteXdr};
use wasmparser::{CompositeInnerType, Parser, Payload, Validator};

use crate::adapters::wasm_spec::is_storage_type;
use crate::adapters::{safe_xdr_limits, XDR_MAX_BYTE_LENGTH};
use crate::domain::wasm_imports::{
    scan_wasm_imports, WasmFunctionSignature, WasmImport, WasmImportKind, WasmValueType,
};
use crate::{SentinelError, SentinelResult, MAX_WASM_ANALYSIS_BYTES};

/// Classification of a change between module versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WasmChange {
    Added,
    Removed,
    Modified,
}

/// Kind of WASM component that changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WasmDiffCategory {
    Section,
    Import,
    Export,
    ContractSpec,
}

/// A single structural difference between two WASM modules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WasmDiffItem {
    pub category: WasmDiffCategory,
    pub change: WasmChange,
    pub name: String,
    pub old_value: Option<String>,
    pub new_value: Option<String>,
}

/// Structural changes and byte-size details for a pair of WASM modules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WasmDiffReport {
    pub old_size: usize,
    pub new_size: usize,
    pub size_delta: i64,
    pub changes: Vec<WasmDiffItem>,
    pub breaking_spec_change: bool,
}

#[derive(Default)]
struct ModuleInventory {
    sections: BTreeMap<String, usize>,
    imports: BTreeMap<String, WasmImport>,
    exports: BTreeMap<String, String>,
    specs: BTreeMap<String, ScSpecEntry>,
}

/// Compares module size, section sizes, host imports, function exports, and
/// Soroban `contractspecv0` entries without executing or disassembling code.
pub fn diff_wasm_modules(old: &[u8], new: &[u8]) -> SentinelResult<WasmDiffReport> {
    let old_inventory = inventory(old)?;
    let new_inventory = inventory(new)?;
    let mut changes = Vec::new();
    let mut breaking_spec_change = false;

    append_map_changes(
        &mut changes,
        WasmDiffCategory::Section,
        &old_inventory.sections,
        &new_inventory.sections,
        |size| size.to_string(),
    );
    append_map_changes(
        &mut changes,
        WasmDiffCategory::Import,
        &old_inventory.imports,
        &new_inventory.imports,
        |import| format!("{import:?}"),
    );
    append_map_changes(
        &mut changes,
        WasmDiffCategory::Export,
        &old_inventory.exports,
        &new_inventory.exports,
        Clone::clone,
    );

    let spec_names: BTreeSet<_> = old_inventory
        .specs
        .keys()
        .chain(new_inventory.specs.keys())
        .cloned()
        .collect();
    for name in spec_names {
        match (
            old_inventory.specs.get(&name),
            new_inventory.specs.get(&name),
        ) {
            (None, Some(new_entry)) => changes.push(WasmDiffItem {
                category: WasmDiffCategory::ContractSpec,
                change: WasmChange::Added,
                name,
                old_value: None,
                new_value: Some(spec_summary(new_entry)?),
            }),
            (Some(old_entry), None) => {
                breaking_spec_change |= spec_removal_is_breaking(old_entry);
                changes.push(WasmDiffItem {
                    category: WasmDiffCategory::ContractSpec,
                    change: WasmChange::Removed,
                    name,
                    old_value: Some(spec_summary(old_entry)?),
                    new_value: None,
                });
            }
            (Some(old_entry), Some(new_entry)) if old_entry != new_entry => {
                breaking_spec_change |= spec_modification_is_breaking(old_entry, new_entry);
                changes.push(WasmDiffItem {
                    category: WasmDiffCategory::ContractSpec,
                    change: WasmChange::Modified,
                    name,
                    old_value: Some(spec_summary(old_entry)?),
                    new_value: Some(spec_summary(new_entry)?),
                });
            }
            _ => {}
        }
    }

    for change in &changes {
        if change.category == WasmDiffCategory::Export
            && matches!(change.change, WasmChange::Removed | WasmChange::Modified)
        {
            breaking_spec_change = true;
        }
    }

    Ok(WasmDiffReport {
        old_size: old.len(),
        new_size: new.len(),
        size_delta: new.len() as i64 - old.len() as i64,
        changes,
        breaking_spec_change,
    })
}

fn inventory(wasm: &[u8]) -> SentinelResult<ModuleInventory> {
    if wasm.len() > MAX_WASM_ANALYSIS_BYTES {
        return Err(invalid_wasm("module exceeds the 16 MiB analysis limit"));
    }
    Validator::new()
        .validate_all(wasm)
        .map_err(|error| invalid_wasm(error.to_string()))?;

    let imports = scan_wasm_imports(wasm).map_err(|error| invalid_wasm(error.to_string()))?;
    let mut inventory = ModuleInventory::default();
    let mut function_signatures: Vec<_> = imports
        .imports
        .iter()
        .filter(|import| import.kind == WasmImportKind::Function)
        .map(|import| import.signature.clone())
        .collect();
    for import in imports.imports {
        let name = format!("{}::{}::{:?}", import.module, import.field, import.kind);
        inventory.imports.insert(name, import);
    }
    let mut types: Vec<Option<WasmFunctionSignature>> = Vec::new();

    for payload in Parser::new(0).parse_all(wasm) {
        let payload = payload.map_err(|error| invalid_wasm(error.to_string()))?;
        if let Some((id, range)) = payload.as_section() {
            *inventory
                .sections
                .entry(section_name(id).to_string())
                .or_insert(0) += range.len();
        }
        match payload {
            Payload::TypeSection(reader) => {
                for group in reader {
                    let group = group.map_err(|error| invalid_wasm(error.to_string()))?;
                    for sub_type in group.into_types() {
                        types.push(match sub_type.composite_type.inner {
                            CompositeInnerType::Func(function) => Some(WasmFunctionSignature {
                                params: function
                                    .params()
                                    .iter()
                                    .copied()
                                    .map(WasmValueType::from)
                                    .collect(),
                                results: function
                                    .results()
                                    .iter()
                                    .copied()
                                    .map(WasmValueType::from)
                                    .collect(),
                            }),
                            _ => None,
                        });
                    }
                }
            }
            Payload::FunctionSection(reader) => {
                for function_type in reader {
                    let function_type =
                        function_type.map_err(|error| invalid_wasm(error.to_string()))?;
                    let signature = types
                        .get(function_type as usize)
                        .and_then(Option::as_ref)
                        .ok_or_else(|| {
                            invalid_wasm(format!(
                                "function references invalid function type {function_type}"
                            ))
                        })?;
                    function_signatures.push(Some(signature.clone()));
                }
            }
            Payload::CustomSection(section) => {
                *inventory
                    .sections
                    .entry(format!("custom:{}", section.name()))
                    .or_insert(0) += section.range().len();
                if section.name() != "contractspecv0" {
                    continue;
                }
                if section.data().len() > XDR_MAX_BYTE_LENGTH {
                    return Err(invalid_wasm(
                        "contractspecv0 section exceeds the XDR size limit",
                    ));
                }
                let mut input = Limited::new(section.data(), safe_xdr_limits());
                for entry in ScSpecEntry::read_xdr_iter(&mut input) {
                    let entry = entry.map_err(|error| invalid_wasm(error.to_string()))?;
                    let name = spec_entry_name(&entry);
                    inventory.specs.insert(name, entry);
                }
            }
            Payload::ExportSection(reader) => {
                for export in reader {
                    let export = export.map_err(|error| invalid_wasm(error.to_string()))?;
                    if export.kind == wasmparser::ExternalKind::Func {
                        let signature =
                            function_signatures
                                .get(export.index as usize)
                                .ok_or_else(|| {
                                    invalid_wasm(format!(
                                        "export {} references missing function index {}",
                                        export.name, export.index
                                    ))
                                })?;
                        inventory
                            .exports
                            .insert(export.name.to_string(), format!("{signature:?}"));
                    }
                }
            }
            _ => {}
        }
    }

    Ok(inventory)
}

fn section_name(id: u8) -> &'static str {
    match id {
        1 => "type",
        2 => "import",
        3 => "function",
        4 => "table",
        5 => "memory",
        6 => "global",
        7 => "export",
        8 => "start",
        9 => "element",
        10 => "code",
        11 => "data",
        12 => "data_count",
        13 => "tag",
        _ => "unknown",
    }
}

fn spec_entry_name(entry: &ScSpecEntry) -> String {
    let (kind, name) = match entry {
        ScSpecEntry::FunctionV0(function) => ("function", function.name.to_string()),
        ScSpecEntry::UdtStructV0(value) => ("struct", value.name.to_string()),
        ScSpecEntry::UdtUnionV0(value) => ("union", value.name.to_string()),
        ScSpecEntry::UdtEnumV0(value) => ("enum", value.name.to_string()),
        ScSpecEntry::UdtErrorEnumV0(value) => ("error_enum", value.name.to_string()),
    };
    format!("{kind}::{name}")
}

fn spec_summary(entry: &ScSpecEntry) -> SentinelResult<String> {
    let bytes = entry
        .to_xdr(Limits::none())
        .map_err(|error| invalid_wasm(format!("cannot encode contract spec: {error}")))?;
    let digest = Sha256::digest(&bytes);
    let digest = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    Ok(format!("{} bytes, sha256:{digest}", bytes.len()))
}

fn spec_removal_is_breaking(entry: &ScSpecEntry) -> bool {
    match entry {
        ScSpecEntry::FunctionV0(_) => true,
        ScSpecEntry::UdtStructV0(value) => is_storage_type(value.name.as_slice()),
        ScSpecEntry::UdtUnionV0(value) => is_storage_type(value.name.as_slice()),
        ScSpecEntry::UdtEnumV0(value) => is_storage_type(value.name.as_slice()),
        ScSpecEntry::UdtErrorEnumV0(value) => is_storage_type(value.name.as_slice()),
    }
}

fn spec_modification_is_breaking(old: &ScSpecEntry, new: &ScSpecEntry) -> bool {
    match (old, new) {
        (ScSpecEntry::FunctionV0(old), ScSpecEntry::FunctionV0(new)) => {
            old.inputs != new.inputs || old.outputs != new.outputs
        }
        (ScSpecEntry::UdtStructV0(old), ScSpecEntry::UdtStructV0(new)) => {
            is_storage_type(old.name.as_slice())
                && (old.fields != new.fields || old.name != new.name)
        }
        (ScSpecEntry::UdtUnionV0(old), ScSpecEntry::UdtUnionV0(new)) => {
            is_storage_type(old.name.as_slice()) && (old.cases != new.cases || old.name != new.name)
        }
        (ScSpecEntry::UdtEnumV0(old), ScSpecEntry::UdtEnumV0(new)) => {
            is_storage_type(old.name.as_slice()) && (old.cases != new.cases || old.name != new.name)
        }
        (ScSpecEntry::UdtErrorEnumV0(old), ScSpecEntry::UdtErrorEnumV0(new)) => {
            is_storage_type(old.name.as_slice()) && (old.cases != new.cases || old.name != new.name)
        }
        _ => false,
    }
}

fn append_map_changes<T: PartialEq>(
    changes: &mut Vec<WasmDiffItem>,
    category: WasmDiffCategory,
    old: &BTreeMap<String, T>,
    new: &BTreeMap<String, T>,
    describe: impl Fn(&T) -> String,
) {
    let names: BTreeSet<_> = old.keys().chain(new.keys()).cloned().collect();
    for name in names {
        match (old.get(&name), new.get(&name)) {
            (None, Some(value)) => changes.push(WasmDiffItem {
                category,
                change: WasmChange::Added,
                name,
                old_value: None,
                new_value: Some(describe(value)),
            }),
            (Some(value), None) => changes.push(WasmDiffItem {
                category,
                change: WasmChange::Removed,
                name,
                old_value: Some(describe(value)),
                new_value: None,
            }),
            (Some(old_value), Some(new_value)) if old_value != new_value => {
                changes.push(WasmDiffItem {
                    category,
                    change: WasmChange::Modified,
                    name,
                    old_value: Some(describe(old_value)),
                    new_value: Some(describe(new_value)),
                })
            }
            _ => {}
        }
    }
}

fn invalid_wasm(message: impl std::fmt::Display) -> SentinelError {
    SentinelError::InvalidWasm(message.to_string())
}
