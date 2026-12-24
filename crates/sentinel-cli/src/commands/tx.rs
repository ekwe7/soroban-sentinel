//! Offline Stellar envelope signing and submission of previously signed XDR.

use std::{fs::File, io::Read, path::Path};

use ed25519_dalek::{Signer, SigningKey};
use sentinel_core::{
    safe_xdr_limits, SentinelError, SorobanRpcClient, SubmissionOutcome, SubmissionPolicy,
    TransactionSubmitter,
};
use sha2::{Digest, Sha256};
use stellar_strkey::ed25519::PrivateKey;
use stellar_xdr::curr::{
    DecoratedSignature, FeeBumpTransactionInnerTx, Hash, MuxedAccount, Preconditions, ReadXdr,
    Signature, SignatureHint, Transaction, TransactionEnvelope, TransactionExt, TransactionResult,
    TransactionSignaturePayload, TransactionSignaturePayloadTaggedTransaction as Tagged, VecM,
    WriteXdr,
};
use zeroize::Zeroizing;

use super::{
    resolve_rpc_url, scan::network_passphrase, EXIT_INVALID_ARGS, EXIT_OK, EXIT_RPC_FAILURE,
};
use crate::args::{TxArgs, TxInput, TxSubcommand};

pub async fn run_tx(args: TxArgs) -> i32 {
    let result = match args.command {
        TxSubcommand::Sign {
            input,
            secret_file,
            inner,
        } => sign(input, secret_file.as_deref(), inner),
        TxSubcommand::Submit { input, rpc_url } => submit(input, rpc_url.as_deref()).await,
    };
    result.unwrap_or_else(|error| {
        eprintln!("Error: {error}");
        EXIT_INVALID_ARGS
    })
}

fn envelope(value: &str) -> Result<TransactionEnvelope, &'static str> {
    let limit = safe_xdr_limits().len.div_ceil(3) * 4 + 2;
    let mut contents = String::new();
    let encoded = if Path::new(value).is_file() {
        File::open(value)
            .and_then(|file| file.take(limit as u64 + 1).read_to_string(&mut contents))
            .map_err(|_| "cannot read envelope file")?;
        contents.as_str()
    } else {
        value
    };
    if encoded.len() > limit {
        return Err("envelope exceeds XDR size limit");
    }
    TransactionEnvelope::from_xdr_base64(encoded.trim(), safe_xdr_limits())
        .map_err(|_| "expected base64 transaction envelope or readable XDR file")
}

fn signing_key(path: Option<&Path>) -> Result<SigningKey, &'static str> {
    let secret = if let Some(path) = path {
        let mut data = Zeroizing::new(String::with_capacity(64));
        File::open(path)
            .and_then(|file| file.take(64).read_to_string(&mut data))
            .map_err(|_| "cannot read secret file")?;
        if data.len() == 64 {
            return Err("invalid secret file length");
        }
        data
    } else {
        Zeroizing::new(
            std::env::var("SENTINEL_SECRET_KEY")
                .map_err(|_| "provide SENTINEL_SECRET_KEY or --secret-file")?,
        )
    };
    let seed = Zeroizing::new(
        PrivateKey::from_string(secret.trim())
            .map_err(|_| "invalid Stellar secret seed")?
            .0,
    );
    Ok(SigningKey::from_bytes(&seed))
}

type Signatures = VecM<DecoratedSignature, 20>;

// Inner signatures are part of the outer transaction's signed payload.
fn signing_target(
    envelope: &mut TransactionEnvelope,
    inner: bool,
) -> Result<(Tagged, &mut Signatures), &'static str> {
    match (envelope, inner) {
        (TransactionEnvelope::TxFeeBump(fee), true) => {
            if !fee.signatures.is_empty() {
                return Err("inner signing would invalidate existing outer signatures");
            }
            let FeeBumpTransactionInnerTx::Tx(tx) = &mut fee.tx.inner_tx;
            Ok((Tagged::Tx(tx.tx.clone()), &mut tx.signatures))
        }
        (_, true) => Err("--inner requires a fee bump envelope"),
        (TransactionEnvelope::TxFeeBump(fee), false) => {
            Ok((Tagged::TxFeeBump(fee.tx.clone()), &mut fee.signatures))
        }
        (TransactionEnvelope::Tx(tx), false) => Ok((Tagged::Tx(tx.tx.clone()), &mut tx.signatures)),
        (TransactionEnvelope::TxV0(v0), false) => {
            let tx = &v0.tx;
            Ok((
                Tagged::Tx(Transaction {
                    source_account: MuxedAccount::Ed25519(tx.source_account_ed25519.clone()),
                    fee: tx.fee,
                    seq_num: tx.seq_num.clone(),
                    cond: tx
                        .time_bounds
                        .clone()
                        .map_or(Preconditions::None, Preconditions::Time),
                    memo: tx.memo.clone(),
                    operations: tx.operations.clone(),
                    ext: TransactionExt::V0,
                }),
                &mut v0.signatures,
            ))
        }
    }
}

fn sign(input: TxInput, path: Option<&Path>, inner: bool) -> Result<i32, &'static str> {
    let mut tx = envelope(&input.xdr)?;
    let (tagged_transaction, signatures) = signing_target(&mut tx, inner)?;
    let payload = TransactionSignaturePayload {
        network_id: Hash(Sha256::digest(network_passphrase(&input.network).as_bytes()).into()),
        tagged_transaction,
    }
    .to_xdr(safe_xdr_limits())
    .map_err(|_| "cannot encode signature payload")?;
    let hash = Sha256::digest(payload);
    let key = signing_key(path)?;
    let mut hint = [0; 4];
    hint.copy_from_slice(&key.verifying_key().as_bytes()[28..]);
    let signature = DecoratedSignature {
        hint: SignatureHint(hint),
        signature: Signature(
            key.sign(&hash)
                .to_bytes()
                .to_vec()
                .try_into()
                .map_err(|_| "invalid signature length")?,
        ),
    };
    let mut all = signatures.to_vec();
    if all.contains(&signature) {
        return Err("this signature is already present");
    }
    all.push(signature);
    *signatures = all
        .try_into()
        .map_err(|_| "envelope signature limit reached")?;
    let signed = tx
        .to_xdr_base64(safe_xdr_limits())
        .map_err(|_| "cannot encode signed envelope")?;
    if input.format == "json" {
        println!(
            "{}",
            serde_json::json!({"signed_xdr": signed, "tx_hash": format!("{hash:x}"), "ledger":null, "result_code":"SIGNED"})
        );
    } else {
        println!("{signed}");
    }
    Ok(EXIT_OK)
}

async fn submit(input: TxInput, rpc_url: Option<&str>) -> Result<i32, &'static str> {
    let tx = envelope(&input.xdr)?;
    let signatures = match &tx {
        TransactionEnvelope::Tx(v1) => &v1.signatures,
        TransactionEnvelope::TxV0(v0) => &v0.signatures,
        TransactionEnvelope::TxFeeBump(fee) => &fee.signatures,
    };
    if signatures.is_empty() {
        return Err("unsigned envelope: at least one signature is required");
    }
    let encoded = tx
        .to_xdr_base64(safe_xdr_limits())
        .map_err(|_| "cannot encode transaction")?;
    let url = resolve_rpc_url(&input.network, rpc_url).map_err(|_| "invalid RPC endpoint")?;
    let result = SorobanRpcClient::new(url)
        .submit(
            &encoded,
            network_passphrase(&input.network),
            SubmissionPolicy::default(),
        )
        .await;
    let (hash, ledger, code) = match result {
        Ok(SubmissionOutcome::Confirmed { tx_hash, ledger }) => {
            (tx_hash, Some(ledger), "SUCCESS".to_owned())
        }
        Ok(SubmissionOutcome::Failed {
            tx_hash,
            result_xdr,
        }) => {
            let code = TransactionResult::from_xdr_base64(result_xdr, safe_xdr_limits())
                .map(|result| format!("{:?}", result.result.discriminant()))
                .unwrap_or_else(|_| "FAILED".to_owned());
            (tx_hash, None, code)
        }
        Ok(SubmissionOutcome::TimedOut { tx_hash }) => (tx_hash, None, "TIMED_OUT".to_owned()),
        Err(SentinelError::TransactionRejected { tx_hash, code }) => (
            tx_hash,
            None,
            code.map_or_else(|| "REJECTED".to_owned(), |c| format!("{c:?}")),
        ),
        Err(SentinelError::TransactionRetryExhausted(hash)) => {
            (hash, None, "RETRY_EXHAUSTED".to_owned())
        }
        Err(error) => {
            eprintln!("RPC submission failed: {error}");
            return Ok(EXIT_RPC_FAILURE);
        }
    };
    if input.format == "json" {
        println!(
            "{}",
            serde_json::json!({"tx_hash":hash,"ledger":ledger,"result_code":code})
        );
    } else {
        println!(
            "Transaction {hash} | ledger {} | result {code}",
            ledger.map_or_else(|| "unknown".to_owned(), |n| n.to_string())
        );
    }
    Ok(if ledger.is_some() {
        EXIT_OK
    } else {
        EXIT_RPC_FAILURE
    })
}
