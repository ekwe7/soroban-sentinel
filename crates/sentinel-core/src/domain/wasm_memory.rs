//! Analyze declared WASM memory, table, global, and data-section limits.

use serde::{Deserialize, Serialize};
use wasmparser::{DataKind, Parser, Payload, TypeRef, Validator};

use crate::adapters::MAX_WASM_ANALYSIS_BYTES;
use crate::{SentinelError, SentinelResult};

/// WebAssembly linear memory page size.
pub const WASM_PAGE_SIZE_BYTES: u64 = 65_536;

/// Caller-supplied Soroban VM ceilings and warning threshold.
///
/// Ceilings are supplied by the caller so the analysis can use the limits
/// appropriate to the target network or runtime configuration.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WasmMemoryConfig {
    pub max_linear_memory_bytes: u64,
    pub max_table_elements: u64,
    pub max_globals: u64,
    pub max_data_bytes: u64,
    /// Utilization ratio in the inclusive range `(0.0, 1.0]`.
    pub warning_threshold: f64,
}

/// Declared minimum and maximum for one linear memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WasmMemoryDeclaration {
    pub initial_bytes: u64,
    pub maximum_bytes: Option<u64>,
}

/// Declared minimum and maximum for one table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WasmTableDeclaration {
    pub initial_elements: u64,
    pub maximum_elements: Option<u64>,
}

/// Memory and data-section metrics for a WASM module.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WasmMemoryReport {
    pub memories: Vec<WasmMemoryDeclaration>,
    pub tables: Vec<WasmTableDeclaration>,
    pub initial_memory_bytes: u64,
    pub maximum_memory_bytes: Option<u64>,
    pub initial_memory_utilization_ratio: f64,
    pub maximum_memory_utilization_ratio: Option<f64>,
    pub initial_table_elements: u64,
    pub maximum_table_elements: Option<u64>,
    pub initial_table_utilization_ratio: f64,
    pub maximum_table_utilization_ratio: Option<f64>,
    pub global_count: u64,
    pub global_utilization_ratio: f64,
    pub active_data_bytes: u64,
    pub passive_data_bytes: u64,
    pub total_data_bytes: u64,
    pub data_utilization_ratio: f64,
    pub warnings: Vec<String>,
}

/// Parses memory/table declarations, globals, and active/passive data segments.
pub fn analyze_wasm_memory_limits(
    wasm: &[u8],
    config: &WasmMemoryConfig,
) -> SentinelResult<WasmMemoryReport> {
    validate_config(config)?;
    if wasm.len() > MAX_WASM_ANALYSIS_BYTES {
        return Err(invalid_wasm("module exceeds the 16 MiB analysis limit"));
    }
    Validator::new()
        .validate_all(wasm)
        .map_err(|error| invalid_wasm(error.to_string()))?;

    let mut memories = Vec::new();
    let mut tables = Vec::new();
    let mut global_count = 0u64;
    let mut active_data_bytes = 0u64;
    let mut passive_data_bytes = 0u64;

    for payload in Parser::new(0).parse_all(wasm) {
        let payload = payload.map_err(|error| invalid_wasm(error.to_string()))?;
        match payload {
            Payload::ImportSection(reader) => {
                for import in reader {
                    let import = import.map_err(|error| invalid_wasm(error.to_string()))?;
                    match import.ty {
                        TypeRef::Memory(memory) => {
                            memories.push(memory_declaration(memory.initial, memory.maximum)?)
                        }
                        TypeRef::Table(table) => tables.push(WasmTableDeclaration {
                            initial_elements: table.initial,
                            maximum_elements: table.maximum,
                        }),
                        TypeRef::Global(_) => {
                            global_count = checked_add(global_count, 1, "global count")?;
                        }
                        _ => {}
                    }
                }
            }
            Payload::MemorySection(reader) => {
                for memory in reader {
                    let memory = memory.map_err(|error| invalid_wasm(error.to_string()))?;
                    memories.push(memory_declaration(memory.initial, memory.maximum)?);
                }
            }
            Payload::TableSection(reader) => {
                for table in reader {
                    let table = table.map_err(|error| invalid_wasm(error.to_string()))?;
                    tables.push(WasmTableDeclaration {
                        initial_elements: table.ty.initial,
                        maximum_elements: table.ty.maximum,
                    });
                }
            }
            Payload::GlobalSection(reader) => {
                for global in reader {
                    global.map_err(|error| invalid_wasm(error.to_string()))?;
                    global_count = checked_add(global_count, 1, "global count")?;
                }
            }
            Payload::DataSection(reader) => {
                for segment in reader {
                    let segment = segment.map_err(|error| invalid_wasm(error.to_string()))?;
                    let length = u64::try_from(segment.data.len())
                        .map_err(|_| invalid_wasm("data segment length exceeds u64"))?;
                    match segment.kind {
                        DataKind::Active { .. } => {
                            active_data_bytes =
                                checked_add(active_data_bytes, length, "active data bytes")?;
                        }
                        DataKind::Passive => {
                            passive_data_bytes =
                                checked_add(passive_data_bytes, length, "passive data bytes")?;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let initial_memory_bytes = memories.iter().try_fold(0u64, |total, memory| {
        checked_add(total, memory.initial_bytes, "initial memory bytes")
    })?;
    let maximum_memory_bytes = aggregate_maximum(
        memories.iter().map(|memory| memory.maximum_bytes),
        "maximum memory bytes",
    )?;
    let initial_table_elements = tables.iter().try_fold(0u64, |total, table| {
        checked_add(total, table.initial_elements, "initial table elements")
    })?;
    let maximum_table_elements = aggregate_maximum(
        tables.iter().map(|table| table.maximum_elements),
        "maximum table elements",
    )?;
    let total_data_bytes = checked_add(active_data_bytes, passive_data_bytes, "total data bytes")?;
    let initial_memory_utilization_ratio =
        utilization(initial_memory_bytes, config.max_linear_memory_bytes);
    let maximum_memory_utilization_ratio =
        maximum_memory_bytes.map(|maximum| utilization(maximum, config.max_linear_memory_bytes));
    let initial_table_utilization_ratio =
        utilization(initial_table_elements, config.max_table_elements);
    let maximum_table_utilization_ratio =
        maximum_table_elements.map(|maximum| utilization(maximum, config.max_table_elements));
    let global_utilization_ratio = utilization(global_count, config.max_globals);
    let data_utilization_ratio = utilization(total_data_bytes, config.max_data_bytes);

    let mut warnings = Vec::new();
    add_memory_warnings(
        &mut warnings,
        &memories,
        initial_memory_utilization_ratio,
        maximum_memory_utilization_ratio,
        config.warning_threshold,
    );
    add_table_warnings(
        &mut warnings,
        &tables,
        initial_table_utilization_ratio,
        maximum_table_utilization_ratio,
        config.warning_threshold,
    );
    add_utilization_warning(
        &mut warnings,
        "global count",
        global_utilization_ratio,
        config.warning_threshold,
    );
    add_utilization_warning(
        &mut warnings,
        "data segments",
        data_utilization_ratio,
        config.warning_threshold,
    );

    Ok(WasmMemoryReport {
        memories,
        tables,
        initial_memory_bytes,
        maximum_memory_bytes,
        initial_memory_utilization_ratio,
        maximum_memory_utilization_ratio,
        initial_table_elements,
        maximum_table_elements,
        initial_table_utilization_ratio,
        maximum_table_utilization_ratio,
        global_count,
        global_utilization_ratio,
        active_data_bytes,
        passive_data_bytes,
        total_data_bytes,
        data_utilization_ratio,
        warnings,
    })
}

fn validate_config(config: &WasmMemoryConfig) -> SentinelResult<()> {
    if config.max_linear_memory_bytes == 0
        || config.max_table_elements == 0
        || config.max_globals == 0
        || config.max_data_bytes == 0
        || !config.warning_threshold.is_finite()
        || config.warning_threshold <= 0.0
        || config.warning_threshold > 1.0
    {
        return Err(SentinelError::InvalidArgument(
            "WASM memory ceilings must be positive and the warning threshold must be in (0, 1]"
                .to_string(),
        ));
    }
    Ok(())
}

fn memory_declaration(
    initial_pages: u64,
    maximum_pages: Option<u64>,
) -> SentinelResult<WasmMemoryDeclaration> {
    let initial_bytes = initial_pages
        .checked_mul(WASM_PAGE_SIZE_BYTES)
        .ok_or_else(|| invalid_wasm("initial memory byte size overflows u64"))?;
    let maximum_bytes = maximum_pages
        .map(|pages| {
            pages
                .checked_mul(WASM_PAGE_SIZE_BYTES)
                .ok_or_else(|| invalid_wasm("maximum memory byte size overflows u64"))
        })
        .transpose()?;
    Ok(WasmMemoryDeclaration {
        initial_bytes,
        maximum_bytes,
    })
}

fn aggregate_maximum(
    values: impl Iterator<Item = Option<u64>>,
    label: &str,
) -> SentinelResult<Option<u64>> {
    let mut total = 0u64;
    for value in values {
        let Some(value) = value else {
            return Ok(None);
        };
        total = checked_add(total, value, label)?;
    }
    Ok(Some(total))
}

fn checked_add(total: u64, value: u64, label: &str) -> SentinelResult<u64> {
    total
        .checked_add(value)
        .ok_or_else(|| invalid_wasm(format!("{label} overflow")))
}

fn utilization(value: u64, ceiling: u64) -> f64 {
    value as f64 / ceiling as f64
}

fn add_memory_warnings(
    warnings: &mut Vec<String>,
    memories: &[WasmMemoryDeclaration],
    initial_ratio: f64,
    maximum_ratio: Option<f64>,
    threshold: f64,
) {
    if memories.iter().any(|memory| memory.maximum_bytes.is_none()) {
        warnings.push("Linear memory has no declared maximum".to_string());
    }
    add_utilization_warning(warnings, "initial linear memory", initial_ratio, threshold);
    if let Some(ratio) = maximum_ratio {
        add_utilization_warning(warnings, "maximum linear memory", ratio, threshold);
    }
}

fn add_table_warnings(
    warnings: &mut Vec<String>,
    tables: &[WasmTableDeclaration],
    initial_ratio: f64,
    maximum_ratio: Option<f64>,
    threshold: f64,
) {
    if tables.iter().any(|table| table.maximum_elements.is_none()) {
        warnings.push("A table has no declared maximum".to_string());
    }
    add_utilization_warning(warnings, "initial table size", initial_ratio, threshold);
    if let Some(ratio) = maximum_ratio {
        add_utilization_warning(warnings, "maximum table size", ratio, threshold);
    }
}

fn add_utilization_warning(warnings: &mut Vec<String>, resource: &str, ratio: f64, threshold: f64) {
    if ratio > threshold {
        warnings.push(format!(
            "{resource} uses {:.1}% of its configured ceiling",
            ratio * 100.0
        ));
    }
}

fn invalid_wasm(message: impl std::fmt::Display) -> SentinelError {
    SentinelError::WasmAnalysisError(message.to_string())
}
