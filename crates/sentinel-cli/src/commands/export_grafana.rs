
use serde_json::{json, Value};

use crate::args::ExportGrafanaArgs;
use crate::commands::{EXIT_INVALID_ARGS, EXIT_OK};

pub fn build_dashboard(args: &ExportGrafanaArgs) -> Result<Value, String> {
    if args.warning_ledgers == 0 || args.critical_ledgers == 0 {
        return Err("Thresholds must be greater than zero".into());
    }

    if args.warning_ledgers <= args.critical_ledgers {
        return Err(
            "warning-ledgers must be greater than critical-ledgers".into()
        );
    }

    if args.datasource_uid.trim().is_empty() {
        return Err("datasource UID cannot be empty".into());
    }

    if args.title.trim().is_empty() {
        return Err("dashboard title cannot be empty".into());
    }

    let datasource = json!({
        "type": "prometheus",
        "uid": args.datasource_uid
    });

    let thresholds = json!({
        "mode": "absolute",
        "steps": [
            {
                "color": "green",
                "value": null
            },
            {
                "color": "yellow",
                "value": args.warning_ledgers
            },
            {
                "color": "red",
                "value": args.critical_ledgers
            }
        ]
    });

    Ok(json!({
        "uid": "soroban-sentinel",
        "title": args.title,
        "schemaVersion": 39,
        "version": 1,
        "refresh": "30s",
        "templating": {
            "list": [
                {
                    "name": "network",
                    "type": "custom",
                    "label": "Network",
                    "query": "testnet,mainnet,futurenet",
                    "current": {
                        "text": "testnet",
                        "value": "testnet"
                    }
                },
                {
                    "name": "contract",
                    "type": "textbox",
                    "label": "Contract ID",
                    "query": ""
                }
            ]
        },
        "panels": [
            {
                "id": 1,
                "title": "Storage TTL",
                "type": "timeseries",
                "datasource": datasource,
                "targets": [
                    {
                        "refId": "A",
                        "expr": "sentinel_storage_ttl{network=\"$network\",contract=\"$contract\"}"
                    }
                ],
                "fieldConfig": {
                    "defaults": {
                        "thresholds": thresholds
                    },
                    "overrides": []
                }
            },
            {
                "id": 2,
                "title": "Critical Storage Entries",
                "type": "stat",
                "datasource": datasource,
                "targets": [
                    {
                        "refId": "A",
                        "expr": "sentinel_storage_entries_critical{network=\"$network\"}"
                    }
                ]
            },
            {
                "id": 3,
                "title": "Warning Storage Entries",
                "type": "stat",
                "datasource": datasource,
                "targets": [
                    {
                        "refId": "A",
                        "expr": "sentinel_storage_entries_warning{network=\"$network\"}"
                    }
                ]
            }
        ]
    }))
}

pub fn run_export_grafana(args: ExportGrafanaArgs) -> i32 {
    let dashboard = match build_dashboard(&args) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("Error: {error}");
            return EXIT_INVALID_ARGS;
        }
    };

    match serde_json::to_string_pretty(&dashboard) {
        Ok(output) => {
            println!("{output}");
            EXIT_OK
        }
        Err(error) => {
            eprintln!("Error serializing Grafana dashboard: {error}");
            EXIT_INVALID_ARGS
        }
    }
}
