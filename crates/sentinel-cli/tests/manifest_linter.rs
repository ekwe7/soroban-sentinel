use assert_cmd::Command;
use predicates::prelude::*;

fn make_valid_manifest(path: &str) {
    let manifest = serde_json::json!({
        "network": "testnet",
        "contracts": [
            {
                "contract_id": "CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC",
                "warning_threshold": 100000,
                "critical_threshold": 30000
            },
            {
                "contract_id": "CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAD2KM",
                "warning_threshold": 200000,
                "critical_threshold": 50000
            }
        ],
        "warning_threshold": 120960,
        "critical_threshold": 34560
    });

    std::fs::write(path, serde_json::to_string(&manifest).unwrap()).unwrap();
}

fn make_manifest_with_invalid_contract(path: &str) {
    let manifest = serde_json::json!({
        "network": "testnet",
        "contracts": [
            {
                "contract_id": "INVALID_CONTRACT_ID_NOT_A_STRKEY"
            }
        ],
        "warning_threshold": 120960,
        "critical_threshold": 34560
    });

    std::fs::write(path, serde_json::to_string(&manifest).unwrap()).unwrap();
}

fn make_manifest_with_warning_le_critical(path: &str) {
    let manifest = serde_json::json!({
        "network": "testnet",
        "contracts": [
            {
                "contract_id": "CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC",
                "warning_threshold": 10000,
                "critical_threshold": 20000
            }
        ],
        "warning_threshold": 10000,
        "critical_threshold": 20000
    });

    std::fs::write(path, serde_json::to_string(&manifest).unwrap()).unwrap();
}

fn make_manifest_with_duplicate_contracts(path: &str) {
    let manifest = serde_json::json!({
        "network": "testnet",
        "contracts": [
            {
                "contract_id": "CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC",
                "warning_threshold": 100000,
                "critical_threshold": 30000
            },
            {
                "contract_id": "CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC",
                "warning_threshold": 200000,
                "critical_threshold": 50000
            }
        ],
        "warning_threshold": 120960,
        "critical_threshold": 34560
    });

    std::fs::write(path, serde_json::to_string(&manifest).unwrap()).unwrap();
}

#[test]
fn test_lint_manifest_valid() {
    let temp_file = std::env::temp_dir().join("valid_manifest_test.json");
    make_valid_manifest(temp_file.to_str().unwrap());

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sentinel"));
    cmd.args(["lint-manifest", "--manifest", temp_file.to_str().unwrap()]);

    cmd.assert()
        .code(0)
        .stderr(predicate::str::is_empty())
        .stdout(predicate::str::contains("validated successfully"));
}

#[test]
fn test_lint_manifest_invalid_contract_id() {
    let temp_file = std::env::temp_dir().join("invalid_contract_test.json");
    make_manifest_with_invalid_contract(temp_file.to_str().unwrap());

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sentinel"));
    cmd.args(["lint-manifest", "--manifest", temp_file.to_str().unwrap()]);

    cmd.assert()
        .code(10)
        .stderr(predicate::str::contains("Invalid contract ID"));
}

#[test]
fn test_lint_manifest_warning_le_critical() {
    let temp_file = std::env::temp_dir().join("warning_le_critical_test.json");
    make_manifest_with_warning_le_critical(temp_file.to_str().unwrap());

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sentinel"));
    cmd.args(["lint-manifest", "--manifest", temp_file.to_str().unwrap()]);

    cmd.assert()
        .code(10)
        .stderr(predicate::str::contains("warning_threshold"));
}

#[test]
fn test_lint_manifest_with_duplicate_contracts() {
    let temp_file = std::env::temp_dir().join("duplicate_contracts_test.json");
    make_manifest_with_duplicate_contracts(temp_file.to_str().unwrap());

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sentinel"));
    cmd.args(["lint-manifest", "--manifest", temp_file.to_str().unwrap()]);

    cmd.assert()
        .code(10)
        .stderr(predicate::str::contains("Duplicate contract ID"));
}

#[test]
fn test_schema_command_generates_json() {
    let temp_file = std::env::temp_dir().join("schema_test.json");
    make_valid_manifest(temp_file.to_str().unwrap());

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sentinel"));
    cmd.args(["schema", "--manifest", temp_file.to_str().unwrap()]);

    let assert = cmd.assert().code(0);
    let stdout_bytes = assert.get_output().stdout.clone();
    let _parsed: serde_json::Value =
        serde_json::from_slice(&stdout_bytes).expect("Schema output must be valid JSON");
}

#[test]
fn test_schema_command_has_required_fields() {
    let temp_file = std::env::temp_dir().join("schema_fields_test.json");
    make_valid_manifest(temp_file.to_str().unwrap());

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sentinel"));
    cmd.args(["schema", "--manifest", temp_file.to_str().unwrap()]);

    let assert = cmd.assert().code(0);
    let stdout_bytes = assert.get_output().stdout.clone();
    let parsed: serde_json::Value =
        serde_json::from_slice(&stdout_bytes).expect("Schema output must be valid JSON");

    // Schema should have title, type, properties
    assert!(parsed["title"].is_string(), "Schema must have a title");
    assert!(parsed["type"].is_string(), "Schema must have a type");
    assert!(
        parsed["properties"].is_object(),
        "Schema must have properties"
    );
}

fn diagnostics(path: &std::path::Path, code: i32) -> serde_json::Value {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_sentinel"))
        .arg("lint-manifest")
        .arg(path)
        .args(["--format", "json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["valid"], code == 0);
    assert_eq!(result["errors"].as_array().unwrap().is_empty(), code == 0);
    result
}

#[test]
fn example_and_json_diagnostics() {
    let example =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sentinel.example.toml");
    assert_eq!(
        diagnostics(&example, 0),
        serde_json::json!({
            "valid": true, "format":"toml", "contract_count":2, "errors":[]
        })
    );
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("fleet.json");
    make_valid_manifest(file.to_str().unwrap());
    assert_eq!(diagnostics(&file, 0)["contract_count"], 2);
    make_manifest_with_duplicate_contracts(file.to_str().unwrap());
    let result = diagnostics(&file, 10);
    assert_eq!(result["format"], "json");
    assert_eq!(result["contract_count"], 2);
    assert!(result["errors"][0].as_str().unwrap().contains("Duplicate"));
}

#[test]
fn invalid_fleets_are_diagnosed_without_modifying_input() {
    let dir = tempfile::tempdir().unwrap();
    let id = "CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAD2KM";
    let contract = format!("[[contracts]]\nid = '{id}'\n");
    for (ext, input) in [
        ("toml","[broken".to_owned()),
        ("json","{".to_owned()),
        ("toml",format!("{contract}{contract}")),
        ("toml",format!("{contract}key_expr = ['unknown:42']")),
        ("toml",format!("{contract}warning_threshold=10\ncritical_threshold=10")),
        ("json",serde_json::json!({"network":"testnet","contracts":[{"contract_id":format!("{id}X")}]}).to_string()),
        ("json",serde_json::json!({"network":"testnet","contracts":[{"contract_id":id,"key_xdr":["!"]}]}).to_string()),
        ("json",serde_json::json!({"network":"testnet","contracts":[{"contract_id":id,"warning_threshold":50000,"critical_threshold":60000}]}).to_string()),
    ] {
        let file = dir.path().join(format!("fleet.{ext}"));
        std::fs::write(&file,&input).unwrap();
        assert_eq!(diagnostics(&file,10)["format"],ext);
        assert_eq!(std::fs::read_to_string(file).unwrap(),input);
    }
}
