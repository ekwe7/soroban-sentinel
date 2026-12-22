//! Concurrent JSON-RPC health benchmarks for comparing Soroban providers.

use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;
use tokio::task::JoinSet;
use url::{Position, Url};

use crate::args::BenchmarkArgs;
use crate::commands::{EXIT_INVALID_ARGS, EXIT_OK, EXIT_RPC_FAILURE};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, Serialize)]
struct Percentiles {
    p50: f64,
    p95: f64,
    p99: f64,
}

#[derive(Debug, Serialize)]
struct EndpointReport {
    /// Scheme, host, and port only; credentials, paths, and query tokens are omitted.
    endpoint: String,
    requests: u32,
    concurrency: u32,
    successes: u32,
    errors: u32,
    /// Successful-request latency percentiles in milliseconds; null if all requests failed.
    #[serde(flatten)]
    percentiles_ms: Option<Percentiles>,
    /// Error ratio in the inclusive range 0.0 through 1.0.
    error_rate: f64,
    /// Total attempted requests divided by wall-clock run time.
    rps: f64,
    elapsed_ms: f64,
}

#[derive(Debug, Serialize)]
struct ComparisonDeltas {
    /// Compared endpoint minus primary endpoint.
    p50_ms: Option<f64>,
    p95_ms: Option<f64>,
    p99_ms: Option<f64>,
    error_rate: f64,
    rps: f64,
}

#[derive(Debug, Serialize)]
struct BenchmarkReport {
    endpoints: Vec<EndpointReport>,
    /// All deltas are comparison minus primary; latency values are milliseconds.
    comparison_deltas: Option<ComparisonDeltas>,
}

pub async fn run_benchmark_rpc(args: BenchmarkArgs) -> i32 {
    let mut urls = Vec::with_capacity(2);
    for raw in std::iter::once(&args.rpc_url).chain(args.compare_rpc_url.iter()) {
        if let Err(error) = sentinel_core::adapters::validate_rpc_url(raw) {
            eprintln!("Error: invalid RPC endpoint '{raw}': {error}");
            return EXIT_INVALID_ARGS;
        }
        match Url::parse(raw) {
            Ok(url) if url.has_host() => urls.push(url),
            _ => {
                eprintln!("Error: invalid RPC endpoint '{raw}'");
                return EXIT_INVALID_ARGS;
            }
        }
    }

    let client = match reqwest::Client::builder().timeout(REQUEST_TIMEOUT).build() {
        Ok(client) => client,
        Err(error) => {
            eprintln!("Error: failed to create RPC client: {error}");
            return EXIT_RPC_FAILURE;
        }
    };

    let primary = benchmark_rpc_requests(&client, &urls[0], args.requests, args.concurrency);
    let reports = if let Some(compare_url) = urls.get(1) {
        let comparison =
            benchmark_rpc_requests(&client, compare_url, args.requests, args.concurrency);
        let (primary, comparison) = tokio::join!(primary, comparison);
        vec![primary, comparison]
    } else {
        vec![primary.await]
    };

    let deltas = reports.get(1).map(|comparison| ComparisonDeltas {
        p50_ms: percentile_delta(&reports[0], comparison, |p| p.p50),
        p95_ms: percentile_delta(&reports[0], comparison, |p| p.p95),
        p99_ms: percentile_delta(&reports[0], comparison, |p| p.p99),
        error_rate: comparison.error_rate - reports[0].error_rate,
        rps: comparison.rps - reports[0].rps,
    });
    let report = BenchmarkReport {
        endpoints: reports,
        comparison_deltas: deltas,
    };

    if args.format == "json" {
        match serde_json::to_string_pretty(&report) {
            Ok(json) => println!("{json}"),
            Err(error) => {
                eprintln!("Error: failed to encode benchmark output: {error}");
                return EXIT_RPC_FAILURE;
            }
        }
    } else {
        print_report(&report);
    }
    EXIT_OK
}

async fn benchmark_rpc_requests(
    client: &reqwest::Client,
    url: &Url,
    request_count: u32,
    concurrency: u32,
) -> EndpointReport {
    let started = Instant::now();
    let mut latencies_ms = Vec::new();
    let mut next_request = 0u32;
    let mut tasks = JoinSet::new();
    let initial = request_count.min(concurrency);

    while next_request < initial {
        spawn_request(&mut tasks, client.clone(), url.to_string(), next_request);
        next_request += 1;
    }

    while let Some(result) = tasks.join_next().await {
        if let Ok(Some(latency)) = result {
            latencies_ms.push(latency);
        }
        if next_request < request_count {
            spawn_request(&mut tasks, client.clone(), url.to_string(), next_request);
            next_request += 1;
        }
    }

    let elapsed = started.elapsed();
    let successes = latencies_ms.len() as u32;
    let errors = request_count.saturating_sub(successes);
    let error_rate = errors as f64 / request_count as f64;
    let rps = request_count as f64 / elapsed.as_secs_f64().max(f64::EPSILON);

    EndpointReport {
        endpoint: safe_endpoint_label(url),
        requests: request_count,
        concurrency,
        successes,
        errors,
        percentiles_ms: calculate_percentiles(latencies_ms),
        error_rate,
        rps,
        elapsed_ms: elapsed.as_secs_f64() * 1_000.0,
    }
}

fn spawn_request(
    tasks: &mut JoinSet<Option<f64>>,
    client: reqwest::Client,
    endpoint: String,
    id: u32,
) {
    tasks.spawn(async move {
        let started = Instant::now();
        let response = client
            .post(endpoint)
            .json(&serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "getHealth"
            }))
            .send()
            .await
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        let body = response.json::<Value>().await.ok()?;
        if body.get("error").is_some_and(|error| !error.is_null()) {
            return None;
        }
        Some(started.elapsed().as_secs_f64() * 1_000.0)
    });
}

/// Uses the existing nearest-rank percentile definition for successful request times.
fn calculate_percentiles(mut latencies_ms: Vec<f64>) -> Option<Percentiles> {
    if latencies_ms.is_empty() {
        return None;
    }
    latencies_ms.sort_by(f64::total_cmp);
    let nearest_rank = |percent: usize| {
        let index = (latencies_ms.len() * percent)
            .div_ceil(100)
            .saturating_sub(1);
        latencies_ms[index]
    };
    Some(Percentiles {
        p50: nearest_rank(50),
        p95: nearest_rank(95),
        p99: nearest_rank(99),
    })
}

fn percentile_delta(
    primary: &EndpointReport,
    comparison: &EndpointReport,
    select: impl Fn(Percentiles) -> f64,
) -> Option<f64> {
    Some(select(comparison.percentiles_ms?) - select(primary.percentiles_ms?))
}

fn safe_endpoint_label(url: &Url) -> String {
    format!(
        "{}://{}",
        url.scheme(),
        &url[Position::BeforeHost..Position::AfterPort]
    )
}

fn print_report(report: &BenchmarkReport) {
    if report.endpoints.len() == 1 {
        let endpoint = &report.endpoints[0];
        println!("RPC benchmark: {}", endpoint.endpoint);
        println!(
            "Requests: {} | Concurrency: {} | Errors: {} ({:.2}%) | Rate: {:.2} req/s",
            endpoint.requests,
            endpoint.concurrency,
            endpoint.errors,
            endpoint.error_rate * 100.0,
            endpoint.rps
        );
        print_percentiles(endpoint);
        return;
    }

    let primary = &report.endpoints[0];
    let comparison = &report.endpoints[1];
    println!(
        "RPC benchmark comparison ({} requests, concurrency {})",
        primary.requests, primary.concurrency
    );
    println!(
        "{:<14} {:>14} {:>14} {:>14}",
        "metric", "primary", "comparison", "delta"
    );
    for (name, left, right, delta) in [
        (
            "p50 (ms)",
            percentile(primary, |p| p.p50),
            percentile(comparison, |p| p.p50),
            report.comparison_deltas.as_ref().and_then(|d| d.p50_ms),
        ),
        (
            "p95 (ms)",
            percentile(primary, |p| p.p95),
            percentile(comparison, |p| p.p95),
            report.comparison_deltas.as_ref().and_then(|d| d.p95_ms),
        ),
        (
            "p99 (ms)",
            percentile(primary, |p| p.p99),
            percentile(comparison, |p| p.p99),
            report.comparison_deltas.as_ref().and_then(|d| d.p99_ms),
        ),
        (
            "error rate",
            Some(primary.error_rate * 100.0),
            Some(comparison.error_rate * 100.0),
            report
                .comparison_deltas
                .as_ref()
                .map(|d| d.error_rate * 100.0),
        ),
        (
            "requests/s",
            Some(primary.rps),
            Some(comparison.rps),
            report.comparison_deltas.as_ref().map(|d| d.rps),
        ),
    ] {
        print!("{name:<14}");
        print_metric(left);
        print_metric(right);
        print_metric(delta);
        println!();
    }
    println!("primary: {}", primary.endpoint);
    println!("compare: {}", comparison.endpoint);
}

fn print_percentiles(endpoint: &EndpointReport) {
    match endpoint.percentiles_ms {
        Some(p) => println!(
            "Latency: p50 {:.2} ms | p95 {:.2} ms | p99 {:.2} ms",
            p.p50, p.p95, p.p99
        ),
        None => println!("Latency percentiles: unavailable (all requests failed)"),
    }
}

fn percentile(endpoint: &EndpointReport, select: impl Fn(Percentiles) -> f64) -> Option<f64> {
    endpoint.percentiles_ms.map(select)
}

fn print_metric(value: Option<f64>) {
    match value {
        Some(value) => print!(" {:>14.2}", value),
        None => print!(" {:>14}", "n/a"),
    }
}
