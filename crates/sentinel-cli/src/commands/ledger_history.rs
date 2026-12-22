use sentinel_core::{LedgerSummary, SentinelError, SorobanRpcClient};
use serde::Serialize;

use crate::args::LedgerHistoryArgs;
use crate::commands::scan::{resolve_rpc_url, EXIT_INVALID_ARGS, EXIT_OK, EXIT_RPC_FAILURE};

#[derive(Debug, Serialize)]
struct LedgerHistoryEntry {
    sequence: u32,
    close_time: Option<i64>,
    protocol_version: Option<u32>,
    interval_seconds: Option<f64>,
}

#[derive(Debug, Serialize)]
struct ProtocolTransition {
    ledger: u32,
    from_protocol: u32,
    to_protocol: u32,
}

#[derive(Debug, Serialize)]
struct LedgerHistoryOutput {
    start_ledger: u32,
    requested_limit: u32,
    ledger_count: usize,
    interval_count: usize,
    min_interval_seconds: f64,
    median_interval_seconds: f64,
    p95_interval_seconds: f64,
    max_interval_seconds: f64,
    jitter_seconds: f64,
    protocol_transitions: Vec<ProtocolTransition>,
    ledgers: Vec<LedgerHistoryEntry>,
}

#[derive(Serialize)]
struct CsvRow {
    record_type: &'static str,
    sequence: Option<u32>,
    close_time: Option<i64>,
    protocol_version: Option<u32>,
    interval_seconds: Option<f64>,
    from_protocol: Option<u32>,
    to_protocol: Option<u32>,
    min_interval_seconds: Option<f64>,
    median_interval_seconds: Option<f64>,
    p95_interval_seconds: Option<f64>,
    max_interval_seconds: Option<f64>,
    jitter_seconds: Option<f64>,
}

pub async fn run_ledger_history(args: LedgerHistoryArgs) -> i32 {
    let rpc_url = match resolve_rpc_url(&args.network, args.rpc_url.as_deref()) {
        Ok(url) => url,
        Err(error) => {
            eprintln!("Error: {error}");
            return EXIT_INVALID_ARGS;
        }
    };

    let ledgers = match SorobanRpcClient::new(rpc_url)
        .get_ledgers_range(args.start_ledger, args.limit)
        .await
    {
        Ok(ledgers) => ledgers,
        Err(SentinelError::RpcResponseError { code: -32601, .. }) => {
            eprintln!(
                "Error: this Soroban RPC endpoint does not support getLedgers (JSON-RPC -32601)."
            );
            return EXIT_RPC_FAILURE;
        }
        Err(error) => {
            eprintln!("Error fetching ledger history: {error}");
            return EXIT_RPC_FAILURE;
        }
    };
    if ledgers.is_empty() {
        eprintln!(
            "Error: getLedgers returned no ledger headers starting at ledger {} (limit {}).",
            args.start_ledger, args.limit
        );
        return EXIT_RPC_FAILURE;
    }

    let output = match build_output(args.start_ledger, args.limit, ledgers) {
        Ok(output) => output,
        Err(error) => {
            eprintln!("Error: {error}");
            return EXIT_RPC_FAILURE;
        }
    };

    match args.format.as_str() {
        "json" => match serde_json::to_string_pretty(&output) {
            Ok(json) => println!("{json}"),
            Err(error) => {
                eprintln!("Error rendering ledger history JSON: {error}");
                return EXIT_RPC_FAILURE;
            }
        },
        "csv" => {
            if let Err(error) = render_csv(&output) {
                eprintln!("Error rendering ledger history CSV: {error}");
                return EXIT_RPC_FAILURE;
            }
        }
        _ => render_text(&output),
    }
    EXIT_OK
}

fn build_output(
    start_ledger: u32,
    requested_limit: u32,
    summaries: Vec<LedgerSummary>,
) -> Result<LedgerHistoryOutput, String> {
    let mut entries = Vec::with_capacity(summaries.len());
    let mut intervals = Vec::new();
    let mut transitions = Vec::new();
    let mut previous_close: Option<(u32, i64)> = None;
    let mut previous_protocol = None;

    for ledger in &summaries {
        let interval_seconds = match (previous_close, ledger.close_time) {
            (Some((previous_sequence, previous_close_time)), Some(close_time))
                if close_time > 0 && ledger.sequence > previous_sequence =>
            {
                let elapsed = close_time.checked_sub(previous_close_time);
                elapsed
                    .filter(|elapsed| *elapsed >= 0)
                    .map(|elapsed| elapsed as f64 / f64::from(ledger.sequence - previous_sequence))
            }
            _ => None,
        };
        if let Some(interval) = interval_seconds {
            intervals.push(interval);
        }

        if let Some(close_time) = ledger.close_time.filter(|close_time| *close_time > 0) {
            previous_close = Some((ledger.sequence, close_time));
        }
        if let Some(protocol) = ledger.protocol_version {
            if let Some(previous) = previous_protocol {
                if previous != protocol {
                    transitions.push(ProtocolTransition {
                        ledger: ledger.sequence,
                        from_protocol: previous,
                        to_protocol: protocol,
                    });
                }
            }
            previous_protocol = Some(protocol);
        }

        entries.push(LedgerHistoryEntry {
            sequence: ledger.sequence,
            close_time: ledger.close_time,
            protocol_version: ledger.protocol_version,
            interval_seconds,
        });
    }

    if intervals.is_empty() {
        return Err(
            "ledger range contains no usable close-time intervals; at least two valid ledger close times are required."
                .to_string(),
        );
    }
    intervals.sort_by(f64::total_cmp);
    let min_interval_seconds = intervals[0];
    let max_interval_seconds = intervals[intervals.len() - 1];
    let median_interval_seconds = median(&intervals);
    let p95_interval_seconds = percentile_nearest_rank(&intervals, 0.95);
    let mean = intervals.iter().sum::<f64>() / intervals.len() as f64;
    let jitter_seconds = (intervals
        .iter()
        .map(|interval| (interval - mean).powi(2))
        .sum::<f64>()
        / intervals.len() as f64)
        .sqrt();

    Ok(LedgerHistoryOutput {
        start_ledger,
        requested_limit,
        ledger_count: entries.len(),
        interval_count: intervals.len(),
        min_interval_seconds,
        median_interval_seconds,
        p95_interval_seconds,
        max_interval_seconds,
        jitter_seconds,
        protocol_transitions: transitions,
        ledgers: entries,
    })
}

fn median(sorted: &[f64]) -> f64 {
    let middle = sorted.len() / 2;
    if sorted.len() % 2 == 0 {
        (sorted[middle - 1] + sorted[middle]) / 2.0
    } else {
        sorted[middle]
    }
}

fn percentile_nearest_rank(sorted: &[f64], percentile: f64) -> f64 {
    let rank = (percentile * sorted.len() as f64).ceil() as usize;
    sorted[rank.saturating_sub(1).min(sorted.len() - 1)]
}

fn render_text(output: &LedgerHistoryOutput) {
    println!(
        "Ledger history: {} requested from ledger {} ({} returned)",
        output.requested_limit, output.start_ledger, output.ledger_count
    );
    println!(
        "Close-time intervals (seconds): min {:.3}, median {:.3}, p95 {:.3}, max {:.3}, jitter {:.3}",
        output.min_interval_seconds,
        output.median_interval_seconds,
        output.p95_interval_seconds,
        output.max_interval_seconds,
        output.jitter_seconds
    );
    println!("LEDGER     CLOSE TIME   INTERVAL (s)   PROTOCOL");
    for ledger in &output.ledgers {
        println!(
            "{:<10} {:<12} {:<14} {}",
            ledger.sequence,
            ledger
                .close_time
                .map_or_else(|| "-".to_string(), |time| time.to_string()),
            ledger
                .interval_seconds
                .map_or_else(|| "-".to_string(), |interval| format!("{interval:.3}")),
            ledger
                .protocol_version
                .map_or_else(|| "-".to_string(), |version| version.to_string())
        );
    }
    for transition in &output.protocol_transitions {
        println!(
            "Protocol transition at ledger {}: {} -> {}",
            transition.ledger, transition.from_protocol, transition.to_protocol
        );
    }
}

fn render_csv(output: &LedgerHistoryOutput) -> Result<(), csv::Error> {
    let mut writer = csv::Writer::from_writer(std::io::stdout());
    writer.serialize(CsvRow {
        record_type: "summary",
        sequence: None,
        close_time: None,
        protocol_version: None,
        interval_seconds: None,
        from_protocol: None,
        to_protocol: None,
        min_interval_seconds: Some(output.min_interval_seconds),
        median_interval_seconds: Some(output.median_interval_seconds),
        p95_interval_seconds: Some(output.p95_interval_seconds),
        max_interval_seconds: Some(output.max_interval_seconds),
        jitter_seconds: Some(output.jitter_seconds),
    })?;
    for ledger in &output.ledgers {
        writer.serialize(CsvRow {
            record_type: "ledger",
            sequence: Some(ledger.sequence),
            close_time: ledger.close_time,
            protocol_version: ledger.protocol_version,
            interval_seconds: ledger.interval_seconds,
            from_protocol: None,
            to_protocol: None,
            min_interval_seconds: None,
            median_interval_seconds: None,
            p95_interval_seconds: None,
            max_interval_seconds: None,
            jitter_seconds: None,
        })?;
    }
    for transition in &output.protocol_transitions {
        writer.serialize(CsvRow {
            record_type: "protocol_transition",
            sequence: Some(transition.ledger),
            close_time: None,
            protocol_version: Some(transition.to_protocol),
            interval_seconds: None,
            from_protocol: Some(transition.from_protocol),
            to_protocol: Some(transition.to_protocol),
            min_interval_seconds: None,
            median_interval_seconds: None,
            p95_interval_seconds: None,
            max_interval_seconds: None,
            jitter_seconds: None,
        })?;
    }
    writer.flush().map_err(csv::Error::from)
}
