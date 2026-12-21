use assert_cmd::Command;
use predicates::prelude::*;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_WASM: AtomicUsize = AtomicUsize::new(0);

struct TempWasm(PathBuf);

impl TempWasm {
    fn new(bytes: &[u8]) -> Self {
        let path = std::env::temp_dir().join(format!(
            "sentinel-explain-{}-{}.wasm",
            std::process::id(),
            NEXT_WASM.fetch_add(1, Ordering::Relaxed)
        ));
        fs::write(&path, bytes).unwrap();
        Self(path)
    }
}

impl Drop for TempWasm {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Minimal valid WASM binary containing a single import (`env::log`).
fn minimal_wasm_with_import() -> Vec<u8> {
    // Magic + version + Type section (1 func type: () -> ()) + Import section (1 import: "env"."log" func 0)
    vec![
        0x00, 0x61, 0x73, 0x6d, // \0asm
        0x01, 0x00, 0x00, 0x00, // version 1
        // Type section (id=1, len=4): 1 type, func () -> ()
        0x01, 0x04, 0x01, 0x60, 0x00, 0x00,
        // Import section (id=2, len=11): 1 import: "env", "log", kind=func(0), type=0
        0x02, 0x0b, 0x01, 0x03, b'e', b'n', b'v', 0x03, b'l', b'o', b'g', 0x00, 0x00,
    ]
}

#[test]
fn explain_json_reports_imports_offline() {
    let wasm = TempWasm::new(&minimal_wasm_with_import());
    let output = Command::cargo_bin("sentinel")
        .unwrap()
        .args([
            "explain",
            "--wasm",
            wasm.0.to_str().unwrap(),
            "--format",
            "json",
        ])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(0));
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(!json["imports"].as_array().unwrap().is_empty());
}

#[test]
fn explain_text_renders_summary() {
    let wasm = TempWasm::new(&minimal_wasm_with_import());
    Command::cargo_bin("sentinel")
        .unwrap()
        .args([
            "explain",
            "--wasm",
            wasm.0.to_str().unwrap(),
            "--format",
            "text",
        ])
        .assert()
        .code(0)
        .stdout(predicate::str::contains("WASM Host Import Profile:"))
        .stdout(predicate::str::contains("Total imports:"));
}

#[test]
fn explain_rejects_missing_file_and_invalid_wasm() {
    Command::cargo_bin("sentinel")
        .unwrap()
        .args(["explain", "--wasm", "/nonexistent/does_not_exist.wasm"])
        .assert()
        .code(10);

    let bad = TempWasm::new(b"not-a-wasm-binary");
    Command::cargo_bin("sentinel")
        .unwrap()
        .args(["explain", "--wasm", bad.0.to_str().unwrap()])
        .assert()
        .code(10);
}
