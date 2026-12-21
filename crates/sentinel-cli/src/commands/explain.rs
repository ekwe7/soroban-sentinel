//! Execution logic for the `sentinel explain` offline WASM inspection command.

use std::collections::BTreeMap;
use std::fs;

use sentinel_core::domain::{scan_wasm_imports, HostSubsystem, WasmEnvironmentProfile, WasmImport};

use crate::args::ExplainArgs;
use crate::commands::{EXIT_INVALID_ARGS, EXIT_OK};

const MAX_WASM_BYTES: usize = 16 * 1024 * 1024;

pub fn run_explain(args: ExplainArgs) -> i32 {
    let metadata = match fs::metadata(&args.wasm) {
        Ok(m) => m,
        Err(err) => {
            eprintln!(
                "Error: unable to read WASM file '{}': {err}",
                args.wasm.display()
            );
            return EXIT_INVALID_ARGS;
        }
    };
    if metadata.len() as usize > MAX_WASM_BYTES {
        eprintln!(
            "Error: WASM file '{}' exceeds maximum size of {} bytes",
            args.wasm.display(),
            MAX_WASM_BYTES
        );
        return EXIT_INVALID_ARGS;
    }

    let bytes = match fs::read(&args.wasm) {
        Ok(b) => b,
        Err(err) => {
            eprintln!(
                "Error: unable to read WASM file '{}': {err}",
                args.wasm.display()
            );
            return EXIT_INVALID_ARGS;
        }
    };

    let profile = match scan_wasm_imports(&bytes) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("Error: invalid WASM file '{}': {err}", args.wasm.display());
            return EXIT_INVALID_ARGS;
        }
    };

    if args.format == "json" {
        match serde_json::to_string_pretty(&profile) {
            Ok(json) => println!("{json}"),
            Err(err) => {
                eprintln!("Error: failed to serialize WASM profile: {err}");
                return EXIT_INVALID_ARGS;
            }
        }
    } else {
        print!(
            "{}",
            render_text(&args.wasm.display().to_string(), &profile)
        );
    }

    EXIT_OK
}

fn render_text(path: &str, profile: &WasmEnvironmentProfile) -> String {
    let mut out = format!(
        "WASM Host Import Profile: {path}\nTotal imports: {}\n",
        profile.total_imports()
    );
    let mut by_subsystem: BTreeMap<String, Vec<&WasmImport>> = BTreeMap::new();
    for import in &profile.imports {
        by_subsystem
            .entry(format!("{:?}", import.subsystem))
            .or_default()
            .push(import);
    }
    for (subsystem, imports) in by_subsystem {
        out.push_str(&format!("\n[{subsystem}] ({})\n", imports.len()));
        for import in imports {
            let cap = if import.subsystem == HostSubsystem::Unrecognized {
                "unrecognized"
            } else {
                "soroban-host"
            };
            out.push_str(&format!("  - {}.{} ({cap})\n", import.module, import.field));
        }
    }
    if !profile.unrecognized_modules.is_empty() {
        out.push_str(&format!(
            "\nUnrecognized modules: {}\n",
            profile.unrecognized_modules.join(", ")
        ));
    }
    out
}
