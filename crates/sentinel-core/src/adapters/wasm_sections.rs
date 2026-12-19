//! WASM binary section analysis and Soroban metadata decoding.

use serde::Serialize;
use stellar_xdr::curr::{
    Limited, ReadXdr, ScEnvMetaEntry, ScMetaEntry,
};
use wasmparser::{Parser, Payload};

use crate::domain::scenario::NetworkRentParameters;
use crate::domain::wasm_analysis::{WasmAnalysis, WasmSectionSizes};
use crate::error::{SentinelError, SentinelResult};

use super::{safe_xdr_limits, XDR_MAX_BYTE_LENGTH};

/// Maximum WASM module size accepted for section analysis (16 MiB).
pub const MAX_WASM_ANALYSIS_BYTES: usize = 16 * 1024 * 1024;

/// Decoded Soroban metadata embedded in a WASM module.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct WasmMetadata {
    /// Protocol and pre-release interface version.
    pub interface_version: Option<String>,
    /// Contract metadata key/value pairs.
    pub metadata: Vec<WasmMetadataEntry>,
    /// Non-fatal diagnostics encountered while decoding metadata.
    pub diagnostics: Vec<String>,
}

/// One contract metadata key/value pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WasmMetadataEntry {
    pub key: String,
    pub value: String,
}

/// Parses a WASM module and reports section categories.
pub fn analyze_wasm(
    wasm: &[u8],
    rent: Option<&NetworkRentParameters>,
) -> SentinelResult<WasmAnalysis> {
    if wasm.len() > MAX_WASM_ANALYSIS_BYTES {
        return Err(SentinelError::WasmAnalysisError(
            "WASM input exceeds 16 MiB analysis limit".to_string(),
        ));
    }

    let mut sizes = WasmSectionSizes::default();

    for payload in Parser::new(0).parse_all(wasm) {
        let payload = payload.map_err(|error| {
            SentinelError::WasmAnalysisError(format!(
                "Malformed or truncated WASM: {error}"
            ))
        })?;

        match payload {
            Payload::CodeSectionStart { range, .. } => {
                sizes.code = sizes.code.saturating_add(range.len());
            }
            Payload::DataSection(reader) => {
                sizes.data = sizes.data.saturating_add(reader.range().len());
            }
            Payload::ElementSection(reader) => {
                sizes.element = sizes.element.saturating_add(reader.range().len());
            }
            Payload::TypeSection(reader) => {
                sizes.type_ = sizes.type_.saturating_add(reader.range().len());
            }
            Payload::ExportSection(reader) => {
                sizes.export = sizes.export.saturating_add(reader.range().len());
            }
            Payload::CustomSection(reader) => {
                sizes.custom = sizes.custom.saturating_add(reader.range().len());
            }
            _ => {}
        }
    }

    let categorized = sizes
        .code
        .saturating_add(sizes.data)
        .saturating_add(sizes.element)
        .saturating_add(sizes.type_)
        .saturating_add(sizes.export)
        .saturating_add(sizes.custom);

    sizes.other = wasm.len().saturating_sub(categorized);

    Ok(crate::domain::wasm_analysis::analyze_wasm_sections(
        wasm.len(),
        sizes,
        rent,
    ))
}

/// Decode contractmetav0 and contractenvmetav0 custom sections.
///
/// Metadata decoding errors are collected as diagnostics instead of making
/// otherwise valid WASM section analysis fail.
pub fn decode_wasm_metadata(wasm: &[u8]) -> SentinelResult<WasmMetadata> {
    if wasm.len() > XDR_MAX_BYTE_LENGTH {
        return Err(SentinelError::WasmAnalysisError(
            "WASM input exceeds the XDR size limit".to_string(),
        ));
    }

    let mut metadata = WasmMetadata::default();

    for payload in Parser::new(0).parse_all(wasm) {
        let payload = payload.map_err(|error| {
            SentinelError::WasmAnalysisError(format!(
                "Malformed or truncated WASM: {error}"
            ))
        })?;

        let Payload::CustomSection(section) = payload else {
            continue;
        };

        match section.name() {
            "contractmetav0" => {
                let mut input = Limited::new(section.data(), safe_xdr_limits());

                for entry in ScMetaEntry::read_xdr_iter(&mut input) {
                    match entry {
                        Ok(ScMetaEntry::ScMetaV0(value)) => {
                            let key = String::from_utf8_lossy(value.key.as_slice()).into_owned();
                            let value =
                                String::from_utf8_lossy(value.val.as_slice()).into_owned();

                            metadata.metadata.push(WasmMetadataEntry { key, value });
                        }
                        Err(error) => {
                            metadata.diagnostics.push(format!(
                                "Unable to decode contractmetav0 entry: {error}"
                            ));
                            break;
                        }
                    }
                }
            }
            "contractenvmetav0" => {
                let mut input = Limited::new(section.data(), safe_xdr_limits());

                for entry in ScEnvMetaEntry::read_xdr_iter(&mut input) {
                    match entry {
                        Ok(ScEnvMetaEntry::ScEnvMetaKindInterfaceVersion(version)) => {
                            metadata.interface_version = Some(format!(
                                "protocol={}, pre_release={}",
                                version.protocol, version.pre_release
                            ));
                        }
                        Err(error) => {
                            metadata.diagnostics.push(format!(
                                "Unable to decode contractenvmetav0 entry: {error}"
                            ));
                            break;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    Ok(metadata)
}
