//! Manifest configuration: loading and validation for `sentinel lint-manifest`,
//! and loading and preflight validation for one-shot contract manifests.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use schemars::JsonSchema;
use sentinel_core::adapters::{
    derive_persistent_symbol_key, derive_persistent_xdr_key, parse_contract_id,
};
use sentinel_core::domain::DEFAULT_WARNING_LEDGERS;
use sentinel_core::usecases::ScanRequest;
use serde::{Deserialize, Serialize};

use crate::commands::scan::{resolve_rpc_url, resolve_threshold_config};

const MAX_FILE_BYTES: usize = 256 * 1024;
const MAX_CONTRACTS: usize = 100;

// ---------------------------------------------------------------------------
// lint-manifest (JSON manifest + JSON Schema export)
// ---------------------------------------------------------------------------

/// Configuration structure for a sentinel manifest file.
///
/// A manifest file defines a fleet of Soroban contracts to monitor,
/// along with threshold settings for risk classification.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ManifestConfig {
    /// Target network (testnet, mainnet, futurenet, local)
    pub network: String,

    /// List of contract IDs to scan, with associated thresholds
    #[serde(default)]
    pub contracts: Vec<ManifestContractConfig>,

    /// Global warning threshold in ledgers (default: 120960 ≈ 7 days)
    #[serde(default = "default_warning_threshold")]
    pub warning_threshold: u32,

    /// Global critical threshold in ledgers (default: 34560 ≈ 2 days)
    #[serde(default = "default_critical_threshold")]
    pub critical_threshold: u32,
}

impl ManifestConfig {
    fn load(text: &str) -> Result<Self, String> {
        serde_json::from_str(text).map_err(|e| format!("Malformed manifest JSON: {e}"))
    }

    fn validate(&self) -> Result<(), String> {
        if !matches!(
            self.network.as_str(),
            "testnet" | "mainnet" | "futurenet" | "local"
        ) {
            return Err(format!("Invalid network '{}'", self.network));
        }
        check_count(self.contracts.len())?;
        resolve_threshold_config(self.warning_threshold, Some(self.critical_threshold))
            .map_err(|e| format!("warning_threshold / critical_threshold: {e}"))?;
        let mut seen = std::collections::HashSet::new();
        for contract in &self.contracts {
            let id = &contract.contract_id;
            if !seen.insert(id) {
                return Err(format!("Duplicate contract ID {id}"));
            }
            validate_keys(id, &contract.keys, &contract.key_xdr, &contract.key_expr)
                .map_err(|e| format!("contract {id}: {e}"))?;
            resolve_threshold_config(
                contract.warning_threshold.unwrap_or(self.warning_threshold),
                Some(
                    contract
                        .critical_threshold
                        .unwrap_or(self.critical_threshold),
                ),
            )
            .map_err(|e| format!("contract {id} warning_threshold / critical_threshold: {e}"))?;
        }
        Ok(())
    }
}

fn validate_keys(
    address: &str,
    keys: &[String],
    xdr: &[String],
    expressions: &[String],
) -> Result<(), String> {
    let id = parse_contract_id(address).map_err(|e| format!("Invalid contract ID: {e}"))?;
    for expr in expressions {
        sentinel_core::adapters::parse_key_expr(expr)
            .map_err(|e| format!("key_expr {expr:?}: {e}"))?;
    }
    for key in keys {
        derive_persistent_symbol_key(&id, key).map_err(|e| format!("keys entry {key:?}: {e}"))?;
    }
    for (index, key) in xdr.iter().enumerate() {
        derive_persistent_xdr_key(&id, key).map_err(|e| format!("key_xdr[{}]: {e}", index + 1))?;
    }
    Ok(())
}

fn default_warning_threshold() -> u32 {
    120960
}

fn default_critical_threshold() -> u32 {
    34560
}

/// Configuration for a single contract within a manifest.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ManifestContractConfig {
    /// Target Soroban contract address (C... Strkey format)
    pub contract_id: String,
    #[serde(default)]
    pub keys: Vec<String>,
    #[serde(default)]
    pub key_xdr: Vec<String>,
    #[serde(default)]
    pub key_expr: Vec<String>,

    /// Per-contract warning threshold (overrides global if set)
    #[serde(default)]
    pub warning_threshold: Option<u32>,

    /// Per-contract critical threshold (overrides global if set)
    #[serde(default)]
    pub critical_threshold: Option<u32>,
}

// ---------------------------------------------------------------------------
// check (one-shot TOML manifest)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    #[serde(default)]
    defaults: Defaults,
    contracts: Vec<toml::Value>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Defaults {
    network: Option<String>,
    rpc_url: Option<String>,
    #[serde(alias = "threshold")]
    warning_threshold: Option<u32>,
    critical_threshold: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Contract {
    id: String,
    name: Option<String>,
    #[serde(default)]
    keys: Vec<String>,
    #[serde(default)]
    key_xdr: Vec<String>,
    #[serde(default)]
    key_expr: Vec<String>,
    #[serde(alias = "threshold")]
    warning_threshold: Option<u32>,
    critical_threshold: Option<u32>,
}

pub struct ManifestScan {
    pub rpc_url: String,
    pub contracts: Vec<ContractScan>,
}

pub struct ContractScan {
    pub name: Option<String>,
    pub request: ScanRequest,
}

/// Read a bounded manifest and validate the entire fleet before returning scan requests.
pub fn load_manifest(path: &Path, rpc_env: Option<&str>) -> Result<ManifestScan, String> {
    read_manifest(path)
        .and_then(|text| parse_manifest(text.as_bytes(), rpc_env))
        .map_err(|error| format!("{}: {error}", path.display()))
}

fn read_manifest(path: &Path) -> Result<String, String> {
    let mut text = String::new();
    File::open(path)
        .and_then(|file| {
            file.take((MAX_FILE_BYTES + 1) as u64)
                .read_to_string(&mut text)
        })
        .map_err(|e| e.to_string())?;
    if text.len() > MAX_FILE_BYTES {
        return Err(format!("manifest exceeds {MAX_FILE_BYTES} bytes"));
    }
    Ok(text)
}

pub fn lint_file(path: &Path, format: &str, count: &mut usize) -> Result<(), String> {
    let text = read_manifest(path)?;
    match format {
        "json" => {
            let manifest = ManifestConfig::load(&text)?;
            *count = manifest.contracts.len();
            manifest.validate()
        }
        "toml" => {
            let raw: Manifest = toml::from_str(&text).map_err(|e| e.to_string())?;
            *count = raw.contracts.len();
            let fleet = validate_fleet(raw, None)?;
            let mut seen = std::collections::HashSet::new();
            for contract in fleet.contracts {
                let id = contract.request.contract_id_strkey;
                if !seen.insert(id.clone()) {
                    return Err(format!("Duplicate contract ID {id}"));
                }
            }
            Ok(())
        }
        _ => Err("Expected a .toml or .json manifest".into()),
    }
}

fn parse_manifest(bytes: &[u8], rpc_env: Option<&str>) -> Result<ManifestScan, String> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(format!("manifest exceeds {MAX_FILE_BYTES} bytes"));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "manifest must be UTF-8".to_owned())?;
    let raw: Manifest = toml::from_str(text).map_err(|error| error.to_string())?;
    validate_fleet(raw, rpc_env)
}

fn check_count(count: usize) -> Result<(), String> {
    if !(1..=MAX_CONTRACTS).contains(&count) {
        return Err(format!(
            "manifest must contain 1 to {MAX_CONTRACTS} contracts"
        ));
    }
    Ok(())
}

fn validate_fleet(raw: Manifest, rpc_env: Option<&str>) -> Result<ManifestScan, String> {
    check_count(raw.contracts.len())?;
    let defaults = raw.defaults;
    let network = defaults.network.as_deref().unwrap_or("testnet");
    if let Some(url) = &defaults.rpc_url {
        resolve_rpc_url(network, Some(url))
            .map_err(|_| "defaults.rpc_url must be a valid HTTP(S) URL".to_owned())?;
    }
    let endpoint = rpc_env.or(defaults.rpc_url.as_deref());
    let rpc_url = resolve_rpc_url(network, endpoint).map_err(|error| {
        if rpc_env.is_some() {
            "SOROBAN_RPC_URL must be a valid HTTP(S) URL".to_owned()
        } else {
            format!("defaults: {error}")
        }
    })?;
    let warning = defaults
        .warning_threshold
        .unwrap_or(DEFAULT_WARNING_LEDGERS);
    resolve_threshold_config(warning, defaults.critical_threshold)
        .map_err(|error| format!("defaults: {error}"))?;

    let contracts = raw
        .contracts
        .into_iter()
        .enumerate()
        .map(|(index, value)| {
            let label = value.get("id").and_then(toml::Value::as_str).map_or_else(
                || format!("contracts[{}]", index + 1),
                |id| format!("contract {id}"),
            );
            let result = (|| -> Result<ContractScan, String> {
                let contract: Contract = value
                    .try_into()
                    .map_err(|e: toml::de::Error| e.to_string())?;
                validate_keys(
                    &contract.id,
                    &contract.keys,
                    &contract.key_xdr,
                    &contract.key_expr,
                )?;
                let thresholds = resolve_threshold_config(
                    contract.warning_threshold.unwrap_or(warning),
                    contract.critical_threshold.or(defaults.critical_threshold),
                )?;
                Ok(ContractScan {
                    name: contract.name,
                    request: ScanRequest::new(contract.id)
                        .with_network(network)
                        .with_threshold_config(thresholds)
                        .with_persistent_symbols(contract.keys)
                        .with_persistent_xdr_keys(contract.key_xdr)
                        .with_persistent_key_exprs(contract.key_expr),
                })
            })();
            result.map_err(|error| format!("{label}: {error}"))
        })
        .collect::<Result<_, _>>()?;

    Ok(ManifestScan { rpc_url, contracts })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAD2KM";

    #[test]
    fn example_config_parses_and_resolves_overrides() {
        let config = parse_manifest(
            include_bytes!("../../../sentinel.example.toml"),
            Some("https://rpc.example.com"),
        )
        .unwrap();
        assert_eq!(config.rpc_url, "https://rpc.example.com");
        assert_eq!(config.contracts.len(), 2);
        assert_eq!(config.contracts[0].name.as_deref(), Some("Token"));
        assert_eq!(config.contracts[0].request.persistent_symbols, ["COUNTER"]);
        let pool = &config.contracts[1].request;
        assert_eq!(pool.network.as_deref(), Some("testnet"));
        assert_eq!(pool.threshold_config.warning_ledgers, 86400);
        assert_eq!(pool.threshold_config.critical_ledgers, 17280);
    }

    #[test]
    fn invalid_contract_fields_and_keys_include_contract_id() {
        for (line, expected) in [
            ("unexpected = 1", "unknown field"),
            ("warning_threshold = 0", "Warning threshold"),
            ("critical_threshold = 999999", "Critical threshold"),
            ("key_xdr = ['invalid!']", "key_xdr[1]"),
        ] {
            let input = format!("[[contracts]]\nid = '{ID}'\n{line}");
            let error = parse_manifest(input.as_bytes(), None).err().unwrap();
            assert!(error.contains(ID), "{error}");
            assert!(error.contains(expected), "{error}");
        }
        let error = parse_manifest(b"[[contracts]]\nid = 'bad-id'", None)
            .err()
            .unwrap();
        assert!(error.contains("bad-id"), "{error}");
    }

    #[test]
    fn manifest_bounds_and_default_fields_are_validated() {
        let oversized = vec![b' '; MAX_FILE_BYTES + 1];
        let contract = format!("[[contracts]]\nid = '{ID}'\n");
        let too_many = contract.repeat(MAX_CONTRACTS + 1);
        for (input, expected) in [
            (oversized.as_slice(), "exceeds"),
            (too_many.as_bytes(), "1 to 100"),
            (b"contracts = []".as_slice(), "1 to 100"),
            (
                b"contracts = []\nunknown = true".as_slice(),
                "unknown field",
            ),
        ] {
            let error = parse_manifest(input, None).err().unwrap();
            assert!(error.contains(expected), "{error}");
        }
        let unknown_default = format!("[defaults]\nunknown = true\n{contract}");
        let error = parse_manifest(unknown_default.as_bytes(), None)
            .err()
            .unwrap();
        assert!(error.contains("unknown field"), "{error}");
    }
}
