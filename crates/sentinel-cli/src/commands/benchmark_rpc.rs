
use std::time::Instant;

use serde::Serialize;
use serde_json::json;

use sentinel_core::adapters::validate_rpc_url;

use crate::args::BenchmarkArgs;
use crate::commands::{EXIT_INVALID_ARGS, EXIT_OK, EXIT_RPC_FAILURE};

const HEALTH_REQUEST: &str =
    r#"{"jsonrpc":"2.0","id":1,"method":"getHealth"}"#;

#[derive(Debug, Clone, Serialize)]
pub struct BenchmarkResult {
    pub endpoint: String,
    pub requests: u32,
    pub successful_requests: u32,
    pub failed_requests: u32,
    pub error_rate_percent: f64,
    pub throughput_requests_per_second: f64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub average_ms: f64,
}

#[derive(Serialize)]
struct BenchmarkReport {
    primary: BenchmarkResult,
    comparison: Option<BenchmarkResult>,
}

pub async fn benchmark_rpc_requests(
    endpoint: &str,
    requests: u32,
) -> Result<BenchmarkResult, String> {
    validate_rpc_url(endpoint).map_err(|error| error.to_string())?;

    if requests == 0 {
        return Err("request count must be greater than zero".into());
    }

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|error| error.to_string())?;

    let mut latencies = Vec::with_capacity(requests as usize);
    let mut successful = 0_u32;
    let mut failed = 0_u32;

    let benchmark_start = Instant::now();

    for index in 0..requests {
        let start = Instant::now();

        let result = client
            .post(endpoint)
            .header("content-type", "application/json")
            .body(HEALTH_REQUEST.replace(
                "\"id\":1",
                &format!("\"id\":{}", index + 1),
            ))
            .send()
            .await;

        match result {
            Ok(response) if response.status().is_success() => {
                let body = response.text().await;

                match body {
                    Ok(body) => {
                        let parsed: serde_json::Value =
                            serde_json::from_str(&body)
                                .map_err(|error| error.to_string())?;

                        if parsed.get("error").is_some() {
                            failed += 1;
                        } else {
                            successful += 1;
                            latencies.push(
                                start.elapsed().as_secs_f64() * 1000.0
                            );
                        }
                    }
                    Err(_) => failed += 1,
                }
            }
            _ => failed += 1,
        }
    }

    let elapsed = benchmark_start.elapsed().as_secs_f64();

    if successful == 0 {
        return Err(format!(
            "all {requests} requests failed for {endpoint}"
        ));
    }

    latencies.sort_by(|a, b| {
        a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal)
    });

    let average_ms =
        latencies.iter().sum::<f64>() / latencies.len() as f64;

    let percentile = |percent: f64| -> f64 {
        let index = ((latencies.len() - 1) as f64 * percent).ceil()
            as usize;
        latencies[index.min(latencies.len() - 1)]
    };

    Ok(BenchmarkResult {
        endpoint: endpoint.to_string(),
        requests,
        successful_requests: successful,
        failed_requests: failed,
        error_rate_percent: failed as f64 / requests as f64 * 100.0,
        throughput_requests_per_second: successful as f64
            / elapsed.max(f64::EPSILON),
        p50_ms: percentile(0.50),
        p95_ms: percentile(0.95),
        p99_ms: percentile(0.99),
        average_ms,
    })
}

pub fn calculate_percentiles(samples: &[f64]) -> (f64, f64, f64) {
    if samples.is_empty() {
        return (0.0, 0.0, 0.0);
    }

    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| {
        a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal)
    });

    let percentile = |percent: f64| {
        let index = ((sorted.len() - 1) as f64 * percent).ceil()
            as usize;
        sorted[index.min(sorted.len() - 1)]
    };

    (
        percentile(0.50),
        percentile(0.95),
        percentile(0.99),
    )
}

pub async fn run_benchmark_rpc(args: BenchmarkArgs) -> i32 {
    if let Err(error) = validate_rpc_url(&args.rpc_url) {
        eprintln!("Invalid primary RPC URL: {error}");
        return EXIT_INVALID_ARGS;
    }

    if let Some(compare_url) = &args.compare_rpc_url {
        if let Err(error) = validate_rpc_url(compare_url) {
            eprintln!("Invalid comparison RPC URL: {error}");
            return EXIT_INVALID_ARGS;
        }
    }

    if args.requests == 0 {
        eprintln!("Request count must be greater than zero");
        return EXIT_INVALID_ARGS;
    }

    let primary = match benchmark_rpc_requests(
        &args.rpc_url,
        args.requests,
    )
    .await
    {
        Ok(result) => result,
        Err(error) => {
            eprintln!("Primary RPC benchmark failed: {error}");
            return EXIT_RPC_FAILURE;
        }
    };

    let comparison = if let Some(url) = &args.compare_rpc_url {
        match benchmark_rpc_requests(url, args.requests).await {
            Ok(result) => Some(result),
            Err(error) => {
                eprintln!("Comparison RPC benchmark failed: {error}");
                return EXIT_RPC_FAILURE;
            }
        }
    } else {
        None
    };

    let report = BenchmarkReport {
        primary,
        comparison,
    };

    if args.format == "json" {
        match serde_json::to_string_pretty(&report) {
            Ok(output) => println!("{output}"),
            Err(error) => {
                eprintln!("JSON serialization failed: {error}");
                return EXIT_RPC_FAILURE;
            }
        }
    } else {
        print_result("Primary endpoint", &report.primary);

        if let Some(comparison) = &report.comparison {
            print_result("Comparison endpoint", comparison);

            println!("\nSide-by-side comparison");
            println!(
                "{:<18} {:>14} {:>14}",
                "Metric", "Primary", "Comparison"
            );
            println!(
                "{:<18} {:>14.2} {:>14.2}",
                "p50 (ms)",
                report.primary.p50_ms,
                comparison.p50_ms
            );
            println!(
                "{:<18} {:>14.2} {:>14.2}",
                "p95 (ms)",
                report.primary.p95_ms,
                comparison.p95_ms
            );
            println!(
                "{:<18} {:>14.2} {:>14.2}",
                "p99 (ms)",
                report.primary.p99_ms,
                comparison.p99_ms
            );
            println!(
                "{:<18} {:>13.2}% {:>13.2}%",
                "Error rate",
                report.primary.error_rate_percent,
                comparison.error_rate_percent
            );
            println!(
                "{:<18} {:>14.2} {:>14.2}",
                "Throughput",
                report.primary.throughput_requests_per_second,
                comparison.throughput_requests_per_second
            );
        }
    }

    EXIT_OK
}

fn print_result(label: &str, result: &BenchmarkResult) {
    println!("\n{label}");
    println!("Endpoint: {}", result.endpoint);
    println!("Requests: {}", result.requests);
    println!("Successful: {}", result.successful_requests);
    println!("Failed: {}", result.failed_requests);
    println!("Error rate: {:.2}%", result.error_rate_percent);
    println!(
        "Throughput: {:.2} requests/sec",
        result.throughput_requests_per_second
    );
    println!("Average: {:.2} ms", result.average_ms);
    println!("p50: {:.2} ms", result.p50_ms);
    println!("p95: {:.2} ms", result.p95_ms);
    println!("p99: {:.2} ms", result.p99_ms);
}
