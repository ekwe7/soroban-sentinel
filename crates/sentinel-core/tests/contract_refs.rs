//! Integration tests for contract reference extraction from ContractInstance storage.

use sentinel_core::domain::{extract_contract_references, extract_contract_references_filtered};
use stellar_strkey::Contract;
use stellar_xdr::curr::{Hash, ScAddress, ScMap, ScMapEntry, ScVal, ScVec};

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
fn test_flat_storage_value() {
    let storage = vec![ScMapEntry {
        key: ScVal::Symbol("admin".try_into().unwrap()),
        val: ScVal::Address(contract_address(0x42)),
    }];

    let refs = extract_contract_references(&storage);
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].contract_id, contract_strkey(0x42));
    assert!(refs[0].storage_path.contains("val"));
}

#[test]
fn test_nested_in_map() {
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
}

#[test]
fn test_nested_in_vector() {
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
}

#[test]
fn test_multiple_levels_nested() {
    // Map -> Vec -> Map -> Address
    let inner_map = ScMap::sorted_from(vec![ScMapEntry {
        key: ScVal::U32(1),
        val: ScVal::Address(contract_address(0xBB)),
    }])
    .unwrap();

    let vec_entries = ScVec::try_from(vec![ScVal::Map(Some(inner_map))]).unwrap();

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
}

#[test]
fn test_multiple_distinct_contracts() {
    let storage = vec![
        ScMapEntry {
            key: ScVal::Symbol("admin".try_into().unwrap()),
            val: ScVal::Address(contract_address(0x11)),
        },
        ScMapEntry {
            key: ScVal::Symbol("backup".try_into().unwrap()),
            val: ScVal::Address(contract_address(0x22)),
        },
    ];

    let refs = extract_contract_references(&storage);
    assert_eq!(refs.len(), 2);
    
    let ids: Vec<String> = refs.iter().map(|r| r.contract_id.clone()).collect();
    assert!(ids.contains(&contract_strkey(0x11)));
    assert!(ids.contains(&contract_strkey(0x22)));
}

#[test]
fn test_duplicate_contract_references() {
    let storage = vec![
        ScMapEntry {
            key: ScVal::Symbol("admin".try_into().unwrap()),
            val: ScVal::Address(contract_address(0x11)),
        },
        ScMapEntry {
            key: ScVal::Symbol("admin_backup".try_into().unwrap()),
            val: ScVal::Address(contract_address(0x11)),
        },
    ];

    let refs = extract_contract_references(&storage);
    // Should preserve multiple storage paths for same contract
    let count_11 = refs.iter().filter(|r| r.contract_id == contract_strkey(0x11)).count();
    assert_eq!(count_11, 2);
}

#[test]
fn test_deterministic_sorting() {
    let storage = vec![
        ScMapEntry {
            key: ScVal::Symbol("z".try_into().unwrap()),
            val: ScVal::Address(contract_address(0xFF)),
        },
        ScMapEntry {
            key: ScVal::Symbol("a".try_into().unwrap()),
            val: ScVal::Address(contract_address(0x01)),
        },
        ScMapEntry {
            key: ScVal::Symbol("m".try_into().unwrap()),
            val: ScVal::Address(contract_address(0x88)),
        },
    ];

    let refs = extract_contract_references(&storage);
    assert_eq!(refs.len(), 3);
    
    // Verify sorted by contract_id
    for i in 0..refs.len() - 1 {
        assert!(refs[i] <= refs[i + 1]);
    }
}

#[test]
fn test_storage_path_preservation() {
    let storage = vec![
        ScMapEntry {
            key: ScVal::Symbol("first".try_into().unwrap()),
            val: ScVal::Address(contract_address(0x11)),
        },
        ScMapEntry {
            key: ScVal::Symbol("second".try_into().unwrap()),
            val: ScVal::Address(contract_address(0x11)),
        },
    ];

    let refs = extract_contract_references(&storage);
    assert_eq!(refs.len(), 2);
    
    // Both should have different storage paths
    assert_ne!(refs[0].storage_path, refs[1].storage_path);
}

#[test]
fn test_exclude_self_references() {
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
fn test_ignore_account_addresses() {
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
fn test_maximum_recursion_depth_safety() {
    const MAX_DEPTH: usize = 32;
    
    // Build nested structure at the limit
    let mut nested_val = ScVal::Address(contract_address(0xDD));
    
    for _ in 0..MAX_DEPTH - 2 {
        let vec_entries = ScVec::try_from(vec![nested_val.clone()]).unwrap();
        nested_val = ScVal::Vec(Some(vec_entries));
    }

    let storage = vec![ScMapEntry {
        key: ScVal::Symbol("deep".try_into().unwrap()),
        val: nested_val,
    }];

    let refs = extract_contract_references(&storage);
    // Should extract without panicking
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].contract_id, contract_strkey(0xDD));
}

#[test]
fn test_empty_storage() {
    let refs = extract_contract_references(&[]);
    assert_eq!(refs.len(), 0);
}

#[test]
fn test_storage_without_contracts() {
    let storage = vec![
        ScMapEntry {
            key: ScVal::Symbol("count".try_into().unwrap()),
            val: ScVal::U32(42),
        },
        ScMapEntry {
            key: ScVal::Symbol("name".try_into().unwrap()),
            val: ScVal::String("test".try_into().unwrap()),
        },
        ScMapEntry {
            key: ScVal::Symbol("flag".try_into().unwrap()),
            val: ScVal::Bool(true),
        },
    ];

    let refs = extract_contract_references(&storage);
    assert_eq!(refs.len(), 0);
}
