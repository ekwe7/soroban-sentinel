
use std::process::Command;

use serde_json::Value;
use stellar_xdr::curr::{Limits, ScVal, WriteXdr};

fn encode(value: ScVal) -> String {
    value.to_xdr_base64(Limits::none()).unwrap()
}

#[test]
fn explain_formats_nested_scval_as_json() {
    let value = ScVal::Vec(Some(
        vec![
            ScVal::Symbol("Balance".try_into().unwrap()),
            ScVal::U32(42),
            ScVal::String("stellar".try_into().unwrap()),
        ]
        .try_into()
        .unwrap(),
    ));

    let xdr = encode(value);

    let output = Command::new(env!("CARGO_BIN_EXE_sentinel"))
        .args(["explain", &xdr, "--format", "json"])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let json: Value = serde_json::from_slice(&output.stdout).unwrap();

    assert_eq!(json["kind"], "ScVal");
    assert_eq!(json["value"][0], "Balance");
    assert_eq!(json["value"][1], 42);
    assert_eq!(json["value"][2], "stellar");
}

#[test]
fn explain_rejects_invalid_xdr() {
    let output = Command::new(env!("CARGO_BIN_EXE_sentinel"))
        .args(["explain", "not-valid-xdr", "--format", "json"])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(10));
}

#[test]
fn key_decode_returns_structured_json() {
    let xdr = encode(ScVal::U32(123));

    let output = Command::new(env!("CARGO_BIN_EXE_sentinel"))
        .args(["key-decode", &xdr, "--format", "json"])
        .output()
        .unwrap();

    assert!(output.status.success());

    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["kind"], "ScVal");
    assert_eq!(json["value"], 123);
}
