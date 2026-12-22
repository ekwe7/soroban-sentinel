//! SonarQube Generic Issue Import. Locations refer to the scanned manifest.

use super::ContractResult;
use serde_json::{json, Value};
use std::path::Path;

pub(crate) fn render_fleet(contracts: &[ContractResult], manifest: &Path) -> Value {
    let rules = [
        ("warn", "Storage expiration approaching", "MAJOR", "MEDIUM"),
        (
            "critical",
            "Storage expiration imminent",
            "CRITICAL",
            "HIGH",
        ),
        ("archived", "Storage entry archived", "BLOCKER", "BLOCKER"),
        ("rpc", "Contract scan failed", "MAJOR", "MEDIUM"),
    ]
    .map(|(id, name, severity, impact)| {
        json!({
            "id":id,"engineId":"soroban-sentinel","name":name,"description":name,
            "cleanCodeAttribute":"COMPLETE","type":"BUG","severity":severity,
            "impacts":[{"softwareQuality":"RELIABILITY","severity":impact}]
        })
    });
    let mut issues = Vec::new();
    for contract in contracts {
        let mut finding = |rule: &str, detail: &str| {
            let message = format!(
                "{} ({}): {detail}",
                contract.name.as_deref().unwrap_or("Contract"),
                contract.id
            );
            issues.push(json!({
                "ruleId": rule,
                "primaryLocation": {
                    "filePath": manifest.to_string_lossy(),
                    "message": message
                }
            }));
        };
        if let Some(error) = &contract.error {
            finding("rpc", error);
        }
        if let Some(report) = &contract.report {
            for entry in &report.entries {
                if entry.status != "ok" {
                    finding(
                        &entry.status,
                        &format!(
                            "{} is {} ({} ledgers remaining)",
                            entry.identifier, entry.status, entry.remaining_ledgers
                        ),
                    );
                }
            }
        }
    }
    json!({"rules":rules,"issues":issues})
}
