use assert_cmd::Command;
use ed25519_dalek::{Signature, SigningKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use stellar_strkey::ed25519::PrivateKey;
use stellar_xdr::curr::{
    BumpSequenceOp, EnvelopeType, FeeBumpTransaction, FeeBumpTransactionEnvelope,
    FeeBumpTransactionExt, FeeBumpTransactionInnerTx, Limits, Memo, MuxedAccount, Operation,
    OperationBody, Preconditions, ReadXdr, SequenceNumber, Transaction, TransactionEnvelope,
    TransactionExt, TransactionV1Envelope, Uint256, WriteXdr,
};
use wiremock::{matchers::method, Mock, MockServer, Request, ResponseTemplate};

const SEED: [u8; 32] = [42; 32];

fn transaction() -> TransactionV1Envelope {
    let public = SigningKey::from_bytes(&SEED).verifying_key().to_bytes();
    TransactionV1Envelope {
        tx: Transaction {
            source_account: MuxedAccount::Ed25519(Uint256(public)),
            fee: 100,
            seq_num: SequenceNumber(12),
            cond: Preconditions::None,
            memo: Memo::None,
            operations: vec![Operation {
                source_account: None,
                body: OperationBody::BumpSequence(BumpSequenceOp {
                    bump_to: SequenceNumber(13),
                }),
            }]
            .try_into()
            .unwrap(),
            ext: TransactionExt::V0,
        },
        signatures: Default::default(),
    }
}

fn encoded(tx: TransactionEnvelope) -> String {
    tx.to_xdr_base64(Limits::none()).unwrap()
}

fn command(action: &str, xdr: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sentinel"));
    cmd.args(["tx", action, "--xdr", xdr, "--network", "testnet"])
        .env_remove("SENTINEL_SECRET_KEY")
        .env_remove("OTEL_EXPORTER_OTLP_ENDPOINT");
    cmd
}

fn signed_json(xdr: &str, url: &str) -> Value {
    let output = command("sign", xdr)
        .env("SENTINEL_SECRET_KEY", PrivateKey(SEED).to_string())
        .env("SOROBAN_RPC_URL", url)
        .env("OTEL_EXPORTER_OTLP_ENDPOINT", url)
        .args(["--format", "json"])
        .assert()
        .success();
    serde_json::from_slice(&output.get_output().stdout).unwrap()
}

fn digest(kind: EnvelopeType, tx: &impl WriteXdr) -> [u8; 32] {
    Sha256::new()
        .chain_update(Sha256::digest(b"Test SDF Network ; September 2015"))
        .chain_update(kind.to_xdr(Limits::none()).unwrap())
        .chain_update(tx.to_xdr(Limits::none()).unwrap())
        .finalize()
        .into()
}

#[tokio::test]
async fn offline_signature_verifies_and_unsigned_submit_never_connects() {
    let server = MockServer::start().await;
    let unsigned = encoded(TransactionEnvelope::Tx(transaction()));
    let report = signed_json(&unsigned, &server.uri());
    let TransactionEnvelope::Tx(signed) = TransactionEnvelope::from_xdr_base64(
        report["signed_xdr"].as_str().unwrap(),
        Limits::none(),
    )
    .unwrap() else {
        panic!("expected Tx")
    };
    let key = SigningKey::from_bytes(&SEED).verifying_key();
    let hash = digest(EnvelopeType::Tx, &signed.tx);
    assert_eq!(signed.signatures.len(), 1);
    assert_eq!(signed.signatures[0].hint.0, key.as_bytes()[28..]);
    key.verify_strict(
        &hash,
        &Signature::from_slice(signed.signatures[0].signature.0.as_slice()).unwrap(),
    )
    .unwrap();
    assert_eq!(report["result_code"], "SIGNED");
    command("submit", &unsigned)
        .args(["--rpc-url", &server.uri()])
        .assert()
        .code(10)
        .stderr(predicates::str::contains("unsigned"));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[test]
fn file_input_and_fee_bump_signatures_preserve_the_inner_transaction() {
    let tx = transaction();
    let fee = TransactionEnvelope::TxFeeBump(FeeBumpTransactionEnvelope {
        tx: FeeBumpTransaction {
            fee_source: tx.tx.source_account.clone(),
            fee: 500,
            inner_tx: FeeBumpTransactionInnerTx::Tx(tx),
            ext: FeeBumpTransactionExt::V0,
        },
        signatures: Default::default(),
    });
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("envelope.xdr");
    let secret = dir.path().join("seed");
    std::fs::write(&file, format!("{}\n", encoded(fee))).unwrap();
    std::fs::write(&secret, PrivateKey(SEED).to_string()).unwrap();
    let sign = |xdr: &str, inner: bool| {
        let mut cmd = command("sign", xdr);
        cmd.arg("--secret-file").arg(&secret);
        if inner {
            cmd.arg("--inner");
        }
        String::from_utf8(cmd.assert().success().get_output().stdout.clone())
            .unwrap()
            .trim()
            .to_owned()
    };
    let inner = sign(file.to_str().unwrap(), true);
    let outer = sign(&inner, false);
    let TransactionEnvelope::TxFeeBump(fee) =
        TransactionEnvelope::from_xdr_base64(&outer, Limits::none()).unwrap()
    else {
        panic!("expected fee bump")
    };
    let key = SigningKey::from_bytes(&SEED).verifying_key();
    let FeeBumpTransactionInnerTx::Tx(inner) = &fee.tx.inner_tx;
    key.verify_strict(
        &digest(EnvelopeType::Tx, &inner.tx),
        &Signature::from_slice(inner.signatures[0].signature.0.as_slice()).unwrap(),
    )
    .unwrap();
    key.verify_strict(
        &digest(EnvelopeType::TxFeeBump, &fee.tx),
        &Signature::from_slice(fee.signatures[0].signature.0.as_slice()).unwrap(),
    )
    .unwrap();
    command("sign", &outer)
        .arg("--inner")
        .env("SENTINEL_SECRET_KEY", PrivateKey(SEED).to_string())
        .assert()
        .code(10);
}

#[tokio::test]
async fn submits_exact_signed_bytes_and_polls_by_hash_until_success() {
    let server = MockServer::start().await;
    let report = signed_json(
        &encoded(TransactionEnvelope::Tx(transaction())),
        &server.uri(),
    );
    let signed = report["signed_xdr"].as_str().unwrap();
    let expected = report.clone();
    let polls = std::sync::atomic::AtomicUsize::new(0);
    Mock::given(method("POST"))
        .respond_with(move |req: &Request| {
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            let result = match body["method"].as_str().unwrap() {
                "sendTransaction" => {
                    assert_eq!(body["params"]["transaction"], expected["signed_xdr"]);
                    json!({"status":"PENDING"})
                }
                "getTransaction" => {
                    assert_eq!(body["params"]["hash"], expected["tx_hash"]);
                    if polls.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0 {
                        json!({"status":"NOT_FOUND"})
                    } else {
                        json!({"status":"SUCCESS","ledger":12345})
                    }
                }
                other => panic!("unexpected method {other}"),
            };
            ResponseTemplate::new(200)
                .set_body_json(json!({"jsonrpc":"2.0","id":body["id"],"result":result}))
        })
        .expect(3)
        .mount(&server)
        .await;
    let output = command("submit", signed)
        .args(["--rpc-url", &server.uri(), "--format", "json"])
        .assert()
        .success();
    let result: Value = serde_json::from_slice(&output.get_output().stdout).unwrap();
    assert_eq!(
        result,
        json!({"tx_hash":report["tx_hash"],"ledger":12345,"result_code":"SUCCESS"})
    );
}

#[tokio::test]
async fn rejection_reports_the_hash_without_polling_or_resending() {
    let server = MockServer::start().await;
    let report = signed_json(
        &encoded(TransactionEnvelope::Tx(transaction())),
        &server.uri(),
    );
    Mock::given(method("POST"))
        .respond_with(|req: &Request| {
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            assert_eq!(body["method"], "sendTransaction");
            ResponseTemplate::new(200).set_body_json(json!({
                "jsonrpc":"2.0", "id":body["id"], "result":{"status":"ERROR"}
            }))
        })
        .expect(1)
        .mount(&server)
        .await;
    let output = command("submit", report["signed_xdr"].as_str().unwrap())
        .args(["--rpc-url", &server.uri(), "--format", "json"])
        .assert()
        .code(11);
    let result: Value = serde_json::from_slice(&output.get_output().stdout).unwrap();
    assert_eq!(
        result,
        json!({"tx_hash":report["tx_hash"],"ledger":null,"result_code":"REJECTED"})
    );
}

#[test]
fn invalid_seed_does_not_leak_into_diagnostics() {
    let unsigned = encoded(TransactionEnvelope::Tx(transaction()));
    let secret = "invalid-seed-that-must-stay-private";
    let output = command("sign", &unsigned)
        .env("SENTINEL_SECRET_KEY", secret)
        .assert()
        .code(10);
    assert!(output.get_output().stdout.is_empty());
    let message = String::from_utf8_lossy(&output.get_output().stderr);
    assert!(message.contains("invalid Stellar secret seed"));
    assert!(!message.contains(secret));
}
