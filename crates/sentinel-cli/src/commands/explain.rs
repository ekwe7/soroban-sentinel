
use serde::Serialize;
use serde_json::Value;
use sentinel_core::adapters::{safe_xdr_limits, scval_to_json, summarize_scval};
use stellar_xdr::curr::{LedgerKey, ReadXdr, ScVal};

use crate::args::ExplainArgs;
use crate::commands::{EXIT_INVALID_ARGS, EXIT_OK};

#[derive(Serialize)]
struct ExplainOutput {
    kind: &'static str,
    representation: String,
    value: Value,
}

pub fn run_explain(args: ExplainArgs) -> i32 {
    if let Ok(key) = LedgerKey::from_xdr_base64(&args.xdr, safe_xdr_limits()) {
        if let LedgerKey::ContractData(data) = key {
            return emit(
                ExplainOutput {
                    kind: "LedgerKey::ContractData",
                    representation: summarize_scval(&data.key),
                    value: match scval_to_json(&data.key) {
                        Ok(value) => value,
                        Err(error) => return invalid(error),
                    },
                },
                &args.format,
            );
        }

        return emit(
            ExplainOutput {
                kind: "LedgerKey",
                representation: format!("{key:?}"),
                value: serde_json::json!({
                    "debug": format!("{key:?}")
                }),
            },
            &args.format,
        );
    }

    match ScVal::from_xdr_base64(&args.xdr, safe_xdr_limits()) {
        Ok(scval) => {
            let value = match scval_to_json(&scval) {
                Ok(value) => value,
                Err(error) => return invalid(error),
            };

            emit(
                ExplainOutput {
                    kind: "ScVal",
                    representation: summarize_scval(&scval),
                    value,
                },
                &args.format,
            )
        }
        Err(error) => invalid(format!(
            "Unable to decode XDR as LedgerKey or ScVal: {error}"
        )),
    }
}

fn emit(output: ExplainOutput, format: &str) -> i32 {
    if format == "json" {
        match serde_json::to_string_pretty(&output) {
            Ok(json) => println!("{json}"),
            Err(error) => return invalid(error),
        }
    } else {
        println!("Type: {}", output.kind);
        println!("Representation: {}", output.representation);
        println!(
            "Structured value:\n{}",
            serde_json::to_string_pretty(&output.value)
                .unwrap_or_else(|_| "null".to_string())
        );
    }

    EXIT_OK
}

fn invalid(error: impl std::fmt::Display) -> i32 {
    eprintln!("Error: {error}");
    EXIT_INVALID_ARGS
}
