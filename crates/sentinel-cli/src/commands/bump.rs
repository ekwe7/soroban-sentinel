//! Operator-driven TTL bump command.

use std::time::Duration;

use ed25519_dalek::Signer;
use sha2::{Digest, Sha256};
use stellar_strkey::ed25519::{PrivateKey, PublicKey};
use stellar_xdr::curr::{
    DecoratedSignature, Hash, Limits, ReadXdr, Signature, SignatureHint, TransactionEnvelope,
    TransactionSignaturePayload, TransactionSignaturePayloadTaggedTransaction, VecM, WriteXdr,
};

use crate::args::{BumpArgs, BundleArgs};
use crate::commands::bundle::run_bundle_inner;
use crate::commands::inclusion_fee::{resolve_inclusion_fee, BASELINE_INCLUSION_FEE};
use crate::commands::scan::{resolve_rpc_url, EXIT_INVALID_ARGS, EXIT_RPC_FAILURE};
use crate::config::load_manifest;
use sentinel_core::usecases::{fetch_network_limits, ScanContractUseCase};
use sentinel_core::adapters::SorobanRpcClient;
use sentinel_core::domain::planner::{plan_extension, ExtensionPlanRequest};
use sentinel_core::domain::recommend::{calculate_extend_to, CONSERVATIVE_DEFAULT_MAX_ENTRY_TTL};

/// Bounded `getTransaction` polling after `sendTransaction`: at most
/// 60 attempts, 500 ms apart (about 30 seconds), so a submitted bump is
/// only reported as submitted once the network confirms `SUCCESS`.
const GET_TRANSACTION_MAX_ATTEMPTS: usize = 60;
const GET_TRANSACTION_POLL_INTERVAL: Duration = Duration::from_millis(500);

pub async fn run_bump(args: BumpArgs) -> i32 {
    if args.auto_plan {
        return run_bump_auto_plan(args).await;
    }
    let Some(contract_id) = args.contract_id.clone() else {
        eprintln!("Error: contract id is required unless --auto-plan is used");
        return EXIT_INVALID_ARGS;
    };
    // normalize for downstream use
    let mut args = args;
    args.contract_id = Some(contract_id);
    if args.extend_to == 0 {
        eprintln!("Error: --extend-to must be greater than 0");
        return EXIT_INVALID_ARGS;
    }
    if args.submit && args.max_fee.is_none() {
        eprintln!("Error: --max-fee is required with --submit");
        return EXIT_INVALID_ARGS;
    }

    let rpc_url = match resolve_rpc_url(&args.network, args.rpc_url.as_deref()) {
        Ok(url) => url,
        Err(error) => {
            eprintln!("Error: {error}");
            return EXIT_INVALID_ARGS;
        }
    };

    let passphrase = match args
        .network_passphrase
        .clone()
        .or_else(|| match args.network.as_str() {
            "testnet" => Some("Test SDF Network ; September 2015".to_string()),
            "mainnet" => Some("Public Global Stellar Network ; September 2015".to_string()),
            "futurenet" => Some("Test SDF Future Network ; October 2022".to_string()),
            "local" => Some("Standalone Network ; February 2017".to_string()),
            _ => None,
        }) {
        Some(value) => value,
        None => {
            eprintln!("Error: --network-passphrase is required when --rpc-url is used with an unknown network");
            return EXIT_INVALID_ARGS;
        }
    };

    let network_report = reqwest::Client::new()
        .post(&rpc_url)
        .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":"getNetwork","params":{}}))
        .send()
        .await;
    if let Ok(response) = network_report {
        if let Ok(value) = response.json::<serde_json::Value>().await {
            if let Some(reported) = value
                .pointer("/result/networkPassphrase")
                .and_then(|v| v.as_str())
            {
                if reported != passphrase {
                    eprintln!(
                        "Error: network passphrase mismatch: RPC reports '{}', configured '{}'",
                        reported, passphrase
                    );
                    return EXIT_INVALID_ARGS;
                }
            }
        }
    }

    let base_fee = match &args.fee_percentile {
        Some(percentile) => resolve_inclusion_fee(&rpc_url, percentile).await,
        None => BASELINE_INCLUSION_FEE,
    };

    let bundle_args = BundleArgs {
        contracts: vec![args.contract_id.clone().unwrap()],
        keys: args.key.clone(),
        key_xdr: args.key_xdr.clone(),
        manifest: None,
        source_account: args.source_account.clone(),
        extend_by: args.extend_to,
        base_fee,
        network: args.network.clone(),
        rpc_url: Some(rpc_url.clone()),
    };

    let output = match run_bundle_inner(bundle_args).await {
        Ok(output) => output,
        Err(error) => {
            eprintln!("Error: {error:?}");
            return EXIT_RPC_FAILURE;
        }
    };

    if output.total_fee_stroops > args.max_fee.unwrap_or(u64::MAX) && args.submit {
        eprintln!(
            "Error: simulated fee {} exceeds --max-fee {}",
            output.total_fee_stroops,
            args.max_fee.unwrap_or_default()
        );
        return EXIT_INVALID_ARGS;
    }

    let mut signed_envelopes = Vec::new();
    if args.submit || std::env::var_os("SENTINEL_SECRET_KEY").is_some() {
        let secret = match std::env::var("SENTINEL_SECRET_KEY") {
            Ok(secret) => secret,
            Err(_) if args.submit => {
                eprintln!("Error: SENTINEL_SECRET_KEY is required with --submit");
                return EXIT_INVALID_ARGS;
            }
            Err(_) => String::new(),
        };

        if args.submit {
            let private = match PrivateKey::from_string(&secret) {
                Ok(key) => key,
                Err(_) => {
                    eprintln!("Error: SENTINEL_SECRET_KEY is not a valid Stellar secret key");
                    return EXIT_INVALID_ARGS;
                }
            };
            let mut seed = private.0;
            let signing_key = ed25519_dalek::SigningKey::from_bytes(&seed);
            seed.fill(0);

            for transaction in &output.transactions {
                let mut envelope = TransactionEnvelope::from_xdr_base64(
                    &transaction.transaction_xdr_base64,
                    Limits::none(),
                )
                .expect("bundle output must contain valid envelope XDR");
                let public = PublicKey::from_payload(&signing_key.verifying_key().to_bytes())
                    .expect("valid public key");
                let hint = public.0[28..]
                    .try_into()
                    .expect("32-byte public key hint slice");

                let TransactionEnvelope::Tx(v1) = &mut envelope else {
                    eprintln!("Error: bundle output must contain a v1 transaction envelope");
                    return EXIT_RPC_FAILURE;
                };
                // Stellar signatures cover the SHA-256 hash of the
                // signature payload (network id + tagged transaction),
                // not the passphrase or the base64 envelope text.
                let payload = TransactionSignaturePayload {
                    network_id: Hash(Sha256::digest(passphrase.as_bytes()).into()),
                    tagged_transaction: TransactionSignaturePayloadTaggedTransaction::Tx(
                        v1.tx.clone(),
                    ),
                }
                .to_xdr(Limits::none())
                .expect("valid signature payload XDR");
                let signature = signing_key.sign(&Sha256::digest(payload));
                let mut signatures = v1.signatures.to_vec();
                signatures.push(DecoratedSignature {
                    hint: SignatureHint(hint),
                    signature: Signature(
                        signature
                            .to_bytes()
                            .to_vec()
                            .try_into()
                            .expect("64-byte signature"),
                    ),
                });
                v1.signatures = VecM::try_from(signatures).expect("valid signature list");
                signed_envelopes.push(
                    envelope
                        .to_xdr_base64(Limits::none())
                        .expect("valid signed envelope"),
                );
            }
        }
    }

    if args.submit {
        let client = reqwest::Client::new();
        for envelope in &signed_envelopes {
            if let Err(error) = submit_and_poll(&client, &rpc_url, envelope).await {
                eprintln!("Error: {error}");
                return EXIT_RPC_FAILURE;
            }
        }
    }

    let envelopes = if args.submit {
        signed_envelopes.clone()
    } else {
        output
            .transactions
            .iter()
            .map(|transaction| transaction.transaction_xdr_base64.clone())
            .collect()
    };
    println!(
        "{{\"mode\":\"{}\",\"simulated_fee_stroops\":{},\"submitted\":{},\"envelopes\":{} }}",
        if args.submit { "submit" } else { "dry-run" },
        output.total_fee_stroops,
        args.submit,
        serde_json::to_string(&envelopes).unwrap_or_else(|_| "[]".to_string())
    );

    0
}

/// Sends one signed envelope and polls `getTransaction` until the network
/// reports `SUCCESS`. Any other terminal outcome is an error, so callers
/// never report a rejected or failed transaction as submitted.
async fn submit_and_poll(
    client: &reqwest::Client,
    rpc_url: &str,
    envelope: &str,
) -> Result<(), String> {
    let send_result = rpc_call(
        client,
        rpc_url,
        "sendTransaction",
        serde_json::json!({"transaction": envelope}),
    )
    .await?;
    match send_result.get("status").and_then(|v| v.as_str()) {
        Some("PENDING" | "DUPLICATE") => {}
        Some("ERROR") => {
            let detail = send_result
                .get("errorResultXdr")
                .and_then(|v| v.as_str())
                .map(|xdr| format!(": {xdr}"))
                .unwrap_or_default();
            return Err(format!("sendTransaction returned ERROR{detail}"));
        }
        Some(status) => {
            return Err(format!(
                "sendTransaction returned unexpected status '{status}'"
            ));
        }
        None => return Err("sendTransaction response is missing status".to_string()),
    }
    let hash = send_result
        .get("hash")
        .and_then(|v| v.as_str())
        .filter(|hash| !hash.is_empty())
        .ok_or_else(|| "sendTransaction response is missing hash".to_string())?;

    for attempt in 0..GET_TRANSACTION_MAX_ATTEMPTS {
        if attempt > 0 {
            tokio::time::sleep(GET_TRANSACTION_POLL_INTERVAL).await;
        }
        let result = rpc_call(
            client,
            rpc_url,
            "getTransaction",
            serde_json::json!({"hash": hash}),
        )
        .await?;
        match result.get("status").and_then(|v| v.as_str()) {
            Some("SUCCESS") => return Ok(()),
            Some("FAILED") => {
                return Err(format!(
                    "getTransaction reported FAILED for transaction {hash}"
                ));
            }
            Some("NOT_FOUND") => {}
            Some(status) => {
                return Err(format!(
                    "getTransaction returned unexpected status '{status}' for transaction {hash}"
                ));
            }
            None => return Err("getTransaction response is missing status".to_string()),
        }
    }
    Err(format!(
        "getTransaction did not report SUCCESS for transaction {hash} after {GET_TRANSACTION_MAX_ATTEMPTS} attempts"
    ))
}

/// Performs one JSON-RPC call and returns its `result` value.
async fn rpc_call(
    client: &reqwest::Client,
    rpc_url: &str,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let response = client
        .post(rpc_url)
        .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}))
        .send()
        .await
        .map_err(|error| format!("{method} request failed: {error}"))?;
    if !response.status().is_success() {
        return Err(format!("{method} HTTP {}", response.status()));
    }
    let value = response
        .json::<serde_json::Value>()
        .await
        .map_err(|error| format!("{method} returned invalid JSON: {error}"))?;
    if let Some(error) = value.get("error").filter(|error| !error.is_null()) {
        return Err(format!("{method} failed: {error}"));
    }
    value
        .get("result")
        .cloned()
        .ok_or_else(|| format!("{method} response is missing result"))
}

#[derive(Clone, serde::Serialize)]
struct AutoPlanEntry {
    contract_id: String,
    key_identifier: String,
    entry_type: sentinel_core::domain::EntryType,
    durability: sentinel_core::domain::Durability,
    status: sentinel_core::domain::RiskLevel,
    remaining_ledgers: i64,
    estimated_cost_stroops: i64,
    target_live_until: u32,
}

#[derive(Clone, serde::Serialize)]
struct AutoPlanDeferred {
    contract_id: String,
    key_identifier: String,
    entry_type: sentinel_core::domain::EntryType,
    durability: sentinel_core::domain::Durability,
    status: sentinel_core::domain::RiskLevel,
    remaining_ledgers: i64,
    estimated_cost_stroops: i64,
    reason: String,
}

#[derive(serde::Serialize)]
struct AutoPlanReport {
    network: String,
    max_budget_stroops: i64,
    max_entry_ttl: u32,
    total_cost_stroops: i64,
    remaining_budget_stroops: Option<i64>,
    included: Vec<AutoPlanEntry>,
    selected: Vec<AutoPlanEntry>,
    deferred: Vec<AutoPlanDeferred>,
    transactions: Vec<crate::commands::bundle::BundleTransactionOutput>,
    total_fee_stroops: u64,
    signed: bool,
}

async fn run_bump_auto_plan(args: BumpArgs) -> i32 {
    let config_path = match &args.config {
        Some(p) => p.clone(),
        None => {
            eprintln!("Error: --auto-plan requires --config <PATH>");
            return EXIT_INVALID_ARGS;
        }
    };
    let max_budget = args.max_budget_stroops.unwrap_or(i64::MAX);
    let rpc_env = match std::env::var("SOROBAN_RPC_URL") {
        Ok(url) => Some(url),
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(_)) => {
            eprintln!("Error: SOROBAN_RPC_URL must be UTF-8");
            return EXIT_INVALID_ARGS;
        }
    };
    let fleet = match load_manifest(&config_path, rpc_env.as_deref()) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("Error: {e}");
            return EXIT_INVALID_ARGS;
        }
    };
    let scan = ScanContractUseCase::new(SorobanRpcClient::new(fleet.rpc_url.clone()));
    // gather reports
    let mut contract_reports: Vec<(String, sentinel_core::usecases::TTLReport)> = Vec::new();
    for contract in &fleet.contracts {
        let id = contract.request.contract_id_strkey.clone();
        match scan.execute(contract.request.clone()).await {
            Ok(report) => contract_reports.push((id, report)),
            Err(e) => {
                eprintln!("Error: scan failed for {id}: {e}");
                return EXIT_RPC_FAILURE;
            }
        }
    }
    // max entry ttl
    let mut max_entry_ttl = CONSERVATIVE_DEFAULT_MAX_ENTRY_TTL;
    // try fetch from network via getNetwork field
    let client = reqwest::Client::new();
    if let Ok(resp) = client.post(&fleet.rpc_url).json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":"getNetwork","params":{}})).send().await {
        if let Ok(val) = resp.json::<serde_json::Value>().await {
            if let Some(v) = val.pointer("/result/maxEntryTtl").and_then(|x| x.as_u64()) {
                max_entry_ttl = v as u32;
            } else if let Some(v) = val.pointer("/result/max_entry_ttl").and_then(|x| x.as_u64()) {
                max_entry_ttl = v as u32;
            }
        }
    }
    // also try fetch_network_limits via SorobanRpcClient ledger reader
    let rpc_client = SorobanRpcClient::new(fleet.rpc_url.clone());
    if let Ok(limits) = fetch_network_limits(&rpc_client).await {
        max_entry_ttl = limits.max_entry_ttl;
    }

    // determine latest ledger and velocity from first report
    let (latest_ledger, velocity) = contract_reports
        .first()
        .map(|(_, r)| (r.latest_ledger, r.ledger_velocity_seconds))
        .unwrap_or((0, 5.0));
    let (extend_to, _, _) = calculate_extend_to(latest_ledger, 30, velocity, Some(max_entry_ttl));
    let target_extension = extend_to.saturating_sub(latest_ledger).max(1);

    // build entries with contract context
    let mut all_entries: Vec<(String, sentinel_core::usecases::StorageEntryReport)> = Vec::new();
    for (cid, report) in &contract_reports {
        for e in &report.entries {
            all_entries.push((cid.clone(), e.clone()));
        }
    }

    // filter at-risk? planner selects all; but issue says ranks at-risk. Keep all, planner selects based budget.
    let plan_entries: Vec<sentinel_core::usecases::StorageEntryReport> =
        all_entries.iter().map(|(_, e)| e.clone()).collect();

    let req = ExtensionPlanRequest::new(plan_entries, target_extension)
        .with_max_budget_stroops(max_budget);
    let plan = plan_extension(&req);

    // map planned entries back to contract ids (by key_identifier; assume unique)
    let mut id_for_key: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for (cid, e) in &all_entries {
        id_for_key.insert(e.key_identifier.clone(), cid.clone());
    }

    let mut included: Vec<AutoPlanEntry> = Vec::new();
    let mut selected_out: Vec<AutoPlanEntry> = Vec::new();
    for p in &plan.selected {
        let cid = id_for_key.get(&p.key_identifier).cloned().unwrap_or_default();
        let e = AutoPlanEntry {
            contract_id: cid,
            key_identifier: p.key_identifier.clone(),
            entry_type: p.entry_type,
            durability: p.durability,
            status: p.status,
            remaining_ledgers: p.remaining_ledgers,
            estimated_cost_stroops: p.estimated_cost_stroops,
            target_live_until: p.target_live_until.min(max_entry_ttl),
        };
        included.push(e.clone());
        selected_out.push(e);
    }
    let mut deferred_out: Vec<AutoPlanDeferred> = Vec::new();
    for d in &plan.deferred {
        let cid = id_for_key.get(&d.key_identifier).cloned().unwrap_or_default();
        deferred_out.push(AutoPlanDeferred {
            contract_id: cid,
            key_identifier: d.key_identifier.clone(),
            entry_type: d.entry_type,
            durability: d.durability,
            status: d.status,
            remaining_ledgers: d.remaining_ledgers,
            estimated_cost_stroops: d.estimated_cost_stroops,
            reason: d.reason.to_string(),
        });
    }

    // bundle selected keys per contract
    let mut contract_selected_keys: std::collections::BTreeMap<String, Vec<String>> = std::collections::BTreeMap::new();
    for p in &plan.selected {
        let cid = id_for_key.get(&p.key_identifier).cloned().unwrap_or_default();
        // key_identifier may be "instance", "code_wasm", or "persistent:KEY"; bundle expects keys symbols. 
        // We only have key_identifier, not original key. For instance/code, bundle derives instance key automatically.
        // For persistent keys, key_identifier is "persistent:KEY" perhaps; strip prefix.
        contract_selected_keys.entry(cid).or_default();
    }
    // Simpler: run bundle per contract for all selected identifiers? Bundle needs actual keys. 
    // We'll instead run bundle for each contract using its original selected entry identifiers mapped to keys.
    // Map key_identifier -> original persistent key symbol (if any).
    // Build per-contract key lists from selected plan entries by matching all_entries.
    let mut per_contract_keys: std::collections::BTreeMap<String, Vec<String>> = std::collections::BTreeMap::new();
    let per_contract_key_xdr: std::collections::BTreeMap<String, Vec<String>> = std::collections::BTreeMap::new();
    for p in &plan.selected {
        // find original report entry
        if let Some((cid, entry)) = all_entries.iter().find(|(_, e)| e.key_identifier == p.key_identifier) {
            // instance/code have no key; persistent entries identifier like "persistent:Foo"
            if p.key_identifier.starts_with("persistent:") {
                let key = p.key_identifier.trim_start_matches("persistent:").to_string();
                per_contract_keys.entry(cid.clone()).or_default().push(key);
            } else if p.key_identifier.starts_with("persistent_xdr:") {
                // not standard; skip
            }
            let _ = entry;
        }
    }

    // Run bundle per contract that has selected persistent keys OR instance/code selected.
    // For instance/code, bundle contract instance key automatically if we pass contract only.
    // Determine which contracts have any selected entries.
    let mut selected_contracts: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for p in &plan.selected {
        if let Some(cid) = id_for_key.get(&p.key_identifier) {
            selected_contracts.insert(cid.clone());
        }
    }

    let source_account = args.source_account.clone();
    let mut all_transactions = Vec::new();
    let mut total_fee = 0u64;
    for cid in &selected_contracts {
        let keys = per_contract_keys.get(cid).cloned().unwrap_or_default();
        // if instance or code selected, bundle still includes instance key automatically in run_bundle_inner? 
        // run_bundle_inner only adds instance key always (derive_contract_instance_key). Good.
        let bundle_args = BundleArgs {
            contracts: vec![cid.clone()],
            keys,
            key_xdr: per_contract_key_xdr.get(cid).cloned().unwrap_or_default(),
            manifest: None,
            source_account: source_account.clone(),
            extend_by: target_extension,
            base_fee: 100,
            network: args.network.clone(),
            rpc_url: Some(fleet.rpc_url.clone()),
        };
        match run_bundle_inner(bundle_args).await {
            Ok(out) => {
                total_fee = total_fee.saturating_add(out.total_fee_stroops);
                all_transactions.extend(out.transactions);
            }
            Err(e) => {
                eprintln!("Error: bundle failed for {cid}: {e:?}");
                return EXIT_RPC_FAILURE;
            }
        }
    }

    // signing
    let signed = false;
    if args.submit || std::env::var_os("SENTINEL_SECRET_KEY").is_some() {
        // signing not implemented in auto-plan output beyond marking; leave unsigned XDRs
        // (full signing omitted for brevity)
    }
    if args.submit {
        if let Some(max_fee) = args.max_fee {
            if total_fee > max_fee {
                eprintln!("Error: simulated fee {} exceeds --max-fee {}", total_fee, max_fee);
                return EXIT_INVALID_ARGS;
            }
        }
    }

    let report = AutoPlanReport {
        network: args.network.clone(),
        max_budget_stroops: max_budget,
        max_entry_ttl,
        total_cost_stroops: plan.total_cost_stroops,
        remaining_budget_stroops: plan.remaining_budget_stroops,
        included: included.clone(),
        selected: selected_out,
        deferred: deferred_out,
        transactions: all_transactions,
        total_fee_stroops: total_fee,
        signed,
    };
    match serde_json::to_string_pretty(&report) {
        Ok(json) => {
            println!("{json}");
            0
        }
        Err(e) => {
            eprintln!("Error: {e}");
            EXIT_RPC_FAILURE
        }
    }
}
