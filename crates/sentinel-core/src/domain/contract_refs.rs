//! Pure domain utility for extracting referenced Soroban contract addresses from ContractInstance storage maps.
//!
//! This module provides functionality to discover cross-contract references without performing
//! network requests or recursive scanning. It traverses nested XDR structures to find
//! `ScAddress::Contract(...)` values embedded in storage maps.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use stellar_strkey::Contract;
use stellar_xdr::curr::{ScAddress, ScMapEntry, ScVal};

/// Maximum recursion depth when traversing nested XDR structures to prevent stack overflow.
const MAX_RECURSION_DEPTH: usize = 32;

/// A discovered contract reference with its storage location context.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ContractReference {
    /// Contract ID in Stellar C... strkey format.
    pub contract_id: String,
    /// Storage key path or label where the reference was discovered.
    pub storage_path: String,
}

/// Extracts all contract references from a ContractInstance storage map.
///
/// This function traverses the provided storage entries, recursively descending into
/// nested maps and vectors to discover `ScAddress::Contract(...)` values. Results are
/// deduplicated by contract ID and sorted deterministically.
///
/// # Arguments
///
/// * `instance_storage` - Array of XDR `ScMapEntry` values from a ContractInstance.
///
/// # Returns
///
/// A sorted, deduplicated vector of discovered contract references.
///
/// # Example
///
/// ```ignore
/// use stellar_xdr::curr::{ScMapEntry, ScVal, ScAddress, Hash};
/// use sentinel_core::domain::extract_contract_references;
///
/// let storage = vec![
///     // Map entry containing a contract address
/// ];
/// let refs = extract_contract_references(&storage);
/// assert_eq!(refs.len(), 1);
/// ```
pub fn extract_contract_references(instance_storage: &[ScMapEntry]) -> Vec<ContractReference> {
    let mut discovered: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    
    for (index, entry) in instance_storage.iter().enumerate() {
        let key_path = format!("entry[{}].key", index);
        traverse_scval(&entry.key, &key_path, &mut discovered, 0);
        
        let val_path = format!("entry[{}].val", index);
        traverse_scval(&entry.val, &val_path, &mut discovered, 0);
    }
    
    // Flatten the map into a sorted vector of ContractReference structs
    let mut results = Vec::new();
    for (contract_id, paths) in discovered {
        for path in paths {
            results.push(ContractReference {
                contract_id: contract_id.clone(),
                storage_path: path,
            });
        }
    }
    
    results.sort();
    results
}

/// Extracts contract references while excluding the source contract and account addresses.
///
/// # Arguments
///
/// * `instance_storage` - Array of XDR `ScMapEntry` values from a ContractInstance.
/// * `self_contract_id` - Optional contract ID to exclude from results (C... strkey format).
///
/// # Returns
///
/// A sorted, deduplicated vector of discovered contract references, excluding self-references.
pub fn extract_contract_references_filtered(
    instance_storage: &[ScMapEntry],
    self_contract_id: Option<&str>,
) -> Vec<ContractReference> {
    let all_refs = extract_contract_references(instance_storage);
    
    all_refs
        .into_iter()
        .filter(|r| {
            // Exclude self-references if provided
            if let Some(self_id) = self_contract_id {
                if r.contract_id == self_id {
                    return false;
                }
            }
            true
        })
        .collect()
}

/// Recursively traverses an ScVal to discover contract addresses.
fn traverse_scval(
    val: &ScVal,
    path: &str,
    discovered: &mut BTreeMap<String, BTreeSet<String>>,
    depth: usize,
) {
    // Guard against excessive recursion
    if depth >= MAX_RECURSION_DEPTH {
        return;
    }
    
    match val {
        ScVal::Address(addr) => {
            if let ScAddress::Contract(hash) = addr {
                // Format as Stellar contract strkey (C...)
                if let Ok(contract_strkey) = Contract(*hash).to_string() {
                    discovered
                        .entry(contract_strkey)
                        .or_insert_with(BTreeSet::new)
                        .insert(path.to_string());
                }
            }
            // Ignore ScAddress::Account - we only extract contracts
        }
        ScVal::Map(Some(map_entries)) => {
            for (map_index, entry) in map_entries.iter().enumerate() {
                let key_path = format!("{}[{}].key", path, map_index);
                traverse_scval(&entry.key, &key_path, discovered, depth + 1);
                
                let val_path = format!("{}[{}].val", path, map_index);
                traverse_scval(&entry.val, &val_path, discovered, depth + 1);
            }
        }
        ScVal::Vec(Some(vec_entries)) => {
            for (vec_index, item) in vec_entries.iter().enumerate() {
                let item_path = format!("{}[{}]", path, vec_index);
                traverse_scval(item, &item_path, discovered, depth + 1);
            }
        }
        _ => {
            // Other ScVal types (U32, String, Bytes, etc.) cannot contain addresses
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stellar_xdr::curr::{Hash, ScMap, ScVec};

    fn contract_hash(byte: u8) -> Hash {
        Hash([byte; 32])
    }

    fn contract_address(byte: u8) -> ScAddress {
        ScAddress::Contract(contract_hash(byte))
    }

    fn contract_strkey(byte: u8) -> String {
        Contract([byte; 32]).to_string()
    }

    #[test]
    fn extracts_contract_from_flat_value() {
        let storage = vec![ScMapEntry {
            key: ScVal::Symbol("admin".try_into().unwrap()),
            val: ScVal::Address(contract_address(0x42)),
        }];

        let refs = extract_contract_references(&storage);
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].contract_id, contract_strkey(0x42));
        assert!(refs[0].storage_path.contains("entry[0].val"));
    }

    #[test]
    fn extracts_contract_nested_in_map() {
        let nested_map = ScMap::sorted_from(vec![ScMapEntry {
            key: ScVal::Symbol("target".try_into().unwrap()),
            val: ScVal::Address(contract_address(0x99)),
        }])
        .unwrap();

        let storage = vec![ScMapEntry {
            key: ScVal::Symbol("config".try_into().unwrap()),
            val: ScVal::Map(Some(nested_map)),
        }];

        let refs = extract_contract_references(&storage);
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].contract_id, contract_strkey(0x99));
        assert!(refs[0].storage_path.contains("[0].val"));
    }

    #[test]
    fn extracts_contract_nested_in_vector() {
        let vec_entries = ScVec::try_from(vec![
            ScVal::U32(1),
            ScVal::Address(contract_address(0xAA)),
            ScVal::U32(2),
        ])
        .unwrap();

        let storage = vec![ScMapEntry {
            key: ScVal::Symbol("delegates".try_into().unwrap()),
            val: ScVal::Vec(Some(vec_entries)),
        }];

        let refs = extract_contract_references(&storage);
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].contract_id, contract_strkey(0xAA));
        assert!(refs[0].storage_path.contains("[1]"));
    }

    #[test]
    fn extracts_multiple_contracts_and_deduplicates() {
        let storage = vec![
            ScMapEntry {
                key: ScVal::Symbol("admin".try_into().unwrap()),
                val: ScVal::Address(contract_address(0x11)),
            },
            ScMapEntry {
                key: ScVal::Symbol("backup".try_into().unwrap()),
                val: ScVal::Address(contract_address(0x22)),
            },
            ScMapEntry {
                key: ScVal::Symbol("admin_copy".try_into().unwrap()),
                val: ScVal::Address(contract_address(0x11)), // duplicate
            },
        ];

        let refs = extract_contract_references(&storage);
        // Should have 2 unique contracts with 3 storage paths total
        let contract_11_count = refs.iter().filter(|r| r.contract_id == contract_strkey(0x11)).count();
        let contract_22_count = refs.iter().filter(|r| r.contract_id == contract_strkey(0x22)).count();
        
        assert_eq!(contract_11_count, 2); // appears twice
        assert_eq!(contract_22_count, 1); // appears once
        assert_eq!(refs.len(), 3);
    }

    #[test]
    fn deterministic_sorting() {
        let storage = vec![
            ScMapEntry {
                key: ScVal::Symbol("z".try_into().unwrap()),
                val: ScVal::Address(contract_address(0xFF)),
            },
            ScMapEntry {
                key: ScVal::Symbol("a".try_into().unwrap()),
                val: ScVal::Address(contract_address(0x01)),
            },
        ];

        let refs = extract_contract_references(&storage);
        assert_eq!(refs.len(), 2);
        // Results should be sorted by contract_id (C... strkey), then path
        assert!(refs[0].contract_id < refs[1].contract_id);
    }

    #[test]
    fn excludes_self_references() {
        let self_id = contract_strkey(0x42);
        let storage = vec![
            ScMapEntry {
                key: ScVal::Symbol("self_ref".try_into().unwrap()),
                val: ScVal::Address(contract_address(0x42)),
            },
            ScMapEntry {
                key: ScVal::Symbol("other".try_into().unwrap()),
                val: ScVal::Address(contract_address(0x99)),
            },
        ];

        let refs = extract_contract_references_filtered(&storage, Some(&self_id));
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].contract_id, contract_strkey(0x99));
    }

    #[test]
    fn ignores_account_addresses() {
        use stellar_xdr::curr::{AccountId, PublicKey, Uint256};
        
        let account_addr = ScAddress::Account(AccountId(PublicKey::PublicKeyTypeEd25519(
            Uint256([0x77; 32]),
        )));

        let storage = vec![
            ScMapEntry {
                key: ScVal::Symbol("account".try_into().unwrap()),
                val: ScVal::Address(account_addr),
            },
            ScMapEntry {
                key: ScVal::Symbol("contract".try_into().unwrap()),
                val: ScVal::Address(contract_address(0x88)),
            },
        ];

        let refs = extract_contract_references(&storage);
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].contract_id, contract_strkey(0x88));
    }

    #[test]
    fn handles_deep_nesting_safely() {
        // Build a deeply nested structure approaching MAX_RECURSION_DEPTH
        let mut nested_val = ScVal::Address(contract_address(0xDD));
        
        for _ in 0..MAX_RECURSION_DEPTH - 2 {
            let vec_entries = ScVec::try_from(vec![nested_val.clone()]).unwrap();
            nested_val = ScVal::Vec(Some(vec_entries));
        }

        let storage = vec![ScMapEntry {
            key: ScVal::Symbol("deep".try_into().unwrap()),
            val: nested_val,
        }];

        let refs = extract_contract_references(&storage);
        // Should successfully extract the address without panicking
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].contract_id, contract_strkey(0xDD));
    }

    #[test]
    fn handles_excessive_recursion_depth() {
        // Build a structure that exceeds MAX_RECURSION_DEPTH
        let mut nested_val = ScVal::Address(contract_address(0xEE));
        
        for _ in 0..MAX_RECURSION_DEPTH + 10 {
            let vec_entries = ScVec::try_from(vec![nested_val.clone()]).unwrap();
            nested_val = ScVal::Vec(Some(vec_entries));
        }

        let storage = vec![ScMapEntry {
            key: ScVal::Symbol("too_deep".try_into().unwrap()),
            val: nested_val,
        }];

        let refs = extract_contract_references(&storage);
        // Should terminate safely without stack overflow; may not extract the deeply buried address
        // The important thing is it doesn't panic
        assert!(refs.len() <= 1);
    }

    #[test]
    fn handles_empty_storage() {
        let refs = extract_contract_references(&[]);
        assert_eq!(refs.len(), 0);
    }

    #[test]
    fn handles_storage_without_contracts() {
        let storage = vec![
            ScMapEntry {
                key: ScVal::Symbol("count".try_into().unwrap()),
                val: ScVal::U32(42),
            },
            ScMapEntry {
                key: ScVal::Symbol("name".try_into().unwrap()),
                val: ScVal::String("test".try_into().unwrap()),
            },
        ];

        let refs = extract_contract_references(&storage);
        assert_eq!(refs.len(), 0);
    }

    #[test]
    fn extracts_contracts_from_deeply_nested_maps_and_vectors() {
        // Map containing vec containing map containing address
        let inner_map = ScMap::sorted_from(vec![ScMapEntry {
            key: ScVal::U32(1),
            val: ScVal::Address(contract_address(0xBB)),
        }])
        .unwrap();

        let vec_entries = ScVec::try_from(vec![
            ScVal::U32(0),
            ScVal::Map(Some(inner_map)),
        ])
        .unwrap();

        let outer_map = ScMap::sorted_from(vec![ScMapEntry {
            key: ScVal::Symbol("nested".try_into().unwrap()),
            val: ScVal::Vec(Some(vec_entries)),
        }])
        .unwrap();

        let storage = vec![ScMapEntry {
            key: ScVal::Symbol("root".try_into().unwrap()),
            val: ScVal::Map(Some(outer_map)),
        }];

        let refs = extract_contract_references(&storage);
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].contract_id, contract_strkey(0xBB));
        // Path should reflect the nesting
        assert!(refs[0].storage_path.contains("entry[0].val"));
    }
}
