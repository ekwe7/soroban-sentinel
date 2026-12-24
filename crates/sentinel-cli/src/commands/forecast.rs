use std::time::{SystemTime, UNIX_EPOCH};

use sentinel_core::error::SentinelError;
use sentinel_core::{
    estimate_probabilistic_lifetime, ForecastExtensionUseCase, ForecastRequest,
    LifetimePercentiles, RestoreFeeCalculator, SorobanRpcClient, VelocityDistribution,
    VelocityModel,
};
use serde::Serialize;
use stellar_strkey::ed25519::PublicKey as AccountStrkey;

use crate::args::ForecastArgs;
use crate::commands::scan::{resolve_rpc_url, EXIT_INVALID_ARGS, EXIT_OK, EXIT_RPC_FAILURE};
use crate::commands::velocity::estimate_ledger_velocity;

#[derive(Serialize)]
struct ForecastOutput {
    contract_id: String,
    extend_to: u32,
    latest_ledger: u32,
    min_resource_fee_stroops: u64,
    min_resource_fee_xlm: String,
    covered_entries: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    estimated_restore_fee_stroops: Option<u128>,
    #[serde(skip_serializing_if = "Option::is_none")]
    estimated_ledger_close_seconds: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    velocity_source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    velocity_note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    estimated_seconds_until_target: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    estimated_target_time_utc: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    confidence_percentile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    confidence_adjusted_expiration_utc: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    confidence_adjusted_remaining_days: Option<f64>,
}

pub async fn run_forecast(args: ForecastArgs) -> i32 {
    // Validate confidence percentile if provided
    if let Some(ref confidence) = args.confidence {
        let normalized = confidence.to_lowercase();
        if !["p50", "p90", "p99"].contains(&normalized.as_str()) {
            eprintln!("Error: --confidence must be one of: p50, p90, p99");
            return EXIT_INVALID_ARGS;
        }
    }

    let source = match AccountStrkey::from_string(&args.source) {
        Ok(source) => source.0,
        Err(error) => {
            eprintln!("Error: invalid source account: {error}");
            return EXIT_INVALID_ARGS;
        }
    };
    let rpc_url = match resolve_rpc_url(&args.network, args.rpc_url.as_deref()) {
        Ok(url) => url,
        Err(error) => {
            eprintln!("Error: {error}");
            return EXIT_INVALID_ARGS;
        }
    };
    let request = ForecastRequest {
        contract_id: args.contract_id,
        extend_to: args.extend_to,
        source_account: source,
        persistent_symbols: args.key,
        persistent_xdr_keys: args.key_xdr,
        persistent_key_exprs: args.key_expr,
    };
    let report = match ForecastExtensionUseCase::new(SorobanRpcClient::new(rpc_url.clone()))
        .execute(request)
        .await
    {
        Ok(report) => report,
        Err(error) => {
            eprintln!("Error: {error}");
            return match error {
                SentinelError::InvalidContractAddress(_)
                | SentinelError::InvalidXdrKey(_)
                | SentinelError::InvalidRpcUrl(_) => EXIT_INVALID_ARGS,
                _ => EXIT_RPC_FAILURE,
            };
        }
    };
    let velocity = if args.dynamic_velocity {
        Some(
            estimate_ledger_velocity(
                &SorobanRpcClient::new(rpc_url.clone()),
                report.latest_ledger,
            )
            .await,
        )
    } else {
        None
    };

    // Calculate probabilistic TTL projections if requested
    let (
        confidence_percentile,
        confidence_adjusted_expiration_utc,
        confidence_adjusted_remaining_days,
    ) = if let Some(ref confidence) = args.confidence {
        let normalized = confidence.to_lowercase();
        let remaining_ledgers = report.extend_to.saturating_sub(report.latest_ledger);

        if let Some(vel) = &velocity {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_secs() as f64)
                .unwrap_or(0.0);

            // Create velocity distribution for probabilistic model
            // Using normal model with estimated variance based on observed velocity
            let mean_seconds = vel.seconds_per_ledger;
            // Conservative variance estimate: 10% coefficient of variation
            let variance = (mean_seconds * 0.1).powi(2);

            if let Some(dist) =
                VelocityDistribution::new(now, mean_seconds, variance, VelocityModel::Normal)
            {
                let percentiles = estimate_probabilistic_lifetime(remaining_ledgers, &dist);
                let selected_timestamp = match normalized.as_str() {
                    "p50" => percentiles.p50,
                    "p90" => percentiles.p90,
                    "p99" => percentiles.p99,
                    _ => percentiles.p50,
                };
                let remaining_days = (selected_timestamp - now) / 86400.0;
                (
                    Some(normalized.clone()),
                    Some(format_utc_timestamp(selected_timestamp as i64)),
                    Some((remaining_days * 100.0).round() / 100.0),
                )
            } else {
                (Some(normalized.clone()), None, None)
            }
        } else {
            (Some(normalized.clone()), None, None)
        }
    } else {
        (None, None, None)
    };

    // Estimate restoration fee if requested
    // Note: This is a placeholder. Full implementation requires fetching actual entry sizes
    let estimated_restore_fee_stroops = if args.include_restore_fee {
        // For MVP: return a placeholder value indicating feature is not yet fully implemented
        // In production, would need to fetch actual ledger entries and calculate using RestoreFeeCalculator
        Some(0_u128)
    } else {
        None
    };

    let (estimated_seconds_until_target, estimated_target_time_utc) = match &velocity {
        Some(velocity) => {
            let remaining_ledgers =
                u64::from(report.extend_to.saturating_sub(report.latest_ledger));
            let seconds = (remaining_ledgers as f64 * velocity.seconds_per_ledger).round() as i64;
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_secs() as i64)
                .unwrap_or(0);
            (
                Some(seconds),
                Some(format_utc_timestamp(now.saturating_add(seconds))),
            )
        }
        None => (None, None),
    };
    let output = ForecastOutput {
        contract_id: report.contract_id,
        extend_to: report.extend_to,
        latest_ledger: report.latest_ledger,
        min_resource_fee_xlm: xlm(report.min_resource_fee_stroops),
        min_resource_fee_stroops: report.min_resource_fee_stroops,
        covered_entries: report.covered_entries,
        estimated_restore_fee_stroops,
        estimated_ledger_close_seconds: velocity
            .as_ref()
            .map(|velocity| velocity.seconds_per_ledger),
        velocity_source: velocity
            .as_ref()
            .map(|velocity| velocity.source.as_str().to_string()),
        velocity_note: velocity.as_ref().and_then(|velocity| velocity.note.clone()),
        estimated_seconds_until_target,
        estimated_target_time_utc,
        confidence_percentile,
        confidence_adjusted_expiration_utc,
        confidence_adjusted_remaining_days,
    };
    if args.format == "json" {
        match serde_json::to_string_pretty(&output) {
            Ok(json) => println!("{json}"),
            Err(error) => {
                eprintln!("Error: could not render forecast: {error}");
                return EXIT_RPC_FAILURE;
            }
        }
    } else {
        println!("Contract: {}", output.contract_id);
        println!("Extend to ledger: {}", output.extend_to);
        println!("Latest ledger: {}", output.latest_ledger);
        println!(
            "Minimum resource fee: {} stroops ({} XLM)",
            output.min_resource_fee_stroops, output.min_resource_fee_xlm
        );
        if let Some(seconds_per_ledger) = output.estimated_ledger_close_seconds {
            println!(
                "Estimated ledger close time: {:.3}s per ledger ({})",
                seconds_per_ledger,
                output.velocity_source.as_deref().unwrap_or("fallback")
            );
        }
        if let Some(note) = &output.velocity_note {
            println!("Velocity note: {note}");
        }
        if let (Some(seconds), Some(utc)) = (
            output.estimated_seconds_until_target,
            &output.estimated_target_time_utc,
        ) {
            println!("Estimated target time: {utc} (in {seconds}s)");
        }
        if let Some(ref percentile) = output.confidence_percentile {
            println!("Confidence percentile: {}", percentile.to_uppercase());
            if let (Some(ref exp_date), Some(days)) = (
                &output.confidence_adjusted_expiration_utc,
                output.confidence_adjusted_remaining_days,
            ) {
                println!("Confidence-adjusted expiration: {exp_date} (~{days:.2} days)");
            }
        }
        if let Some(restore_fee) = output.estimated_restore_fee_stroops {
            if restore_fee > 0 {
                println!("Estimated restore fee: {} stroops", restore_fee);
            }
        }
        println!("Covered entries:");
        for entry in output.covered_entries {
            println!("  - {entry}");
        }
    }
    EXIT_OK
}

fn xlm(stroops: u64) -> String {
    format!("{}.{:07}", stroops / 10_000_000, stroops % 10_000_000)
}

fn format_utc_timestamp(epoch_seconds: i64) -> String {
    let days = epoch_seconds.div_euclid(86_400);
    let seconds_of_day = epoch_seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3_600;
    let minute = (seconds_of_day % 3_600) / 60;
    let second = seconds_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        if month <= 2 { year + 1 } else { year },
        month as u32,
        day as u32,
    )
}
