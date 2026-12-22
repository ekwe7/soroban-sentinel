use assert_cmd::Command;
use serde_json::Value;
use stellar_strkey::Contract;
use stellar_xdr::curr::{
    ContractDataDurability, ExtendFootprintTtlOp, ExtensionPoint, Hash, LedgerFootprint, LedgerKey,
    LedgerKeyContractData, Limits, Memo, MuxedAccount, Operation, OperationBody, Preconditions,
    RestoreFootprintOp, ScAddress, ScVal, SequenceNumber, SorobanResources, SorobanTransactionData,
    Transaction, TransactionEnvelope, TransactionExt, TransactionResult, TransactionResultExt,
    TransactionResultResult, TransactionV1Envelope, Uint256, VecM, WriteXdr,
};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn transaction_xdr(
    contract_id: [u8; 32],
    operation: OperationBody,
    instructions: u32,
    read_bytes: u32,
    write_bytes: u32,
) -> String {
    let footprint = LedgerFootprint {
        read_only: VecM::try_from(vec![LedgerKey::ContractData(LedgerKeyContractData {
            contract: ScAddress::Contract(Hash(contract_id)),
            key: ScVal::U32(1),
            durability: ContractDataDurability::Persistent,
        })])
        .unwrap(),
        read_write: VecM::default(),
    };
    let soroban_data = SorobanTransactionData {
        ext: ExtensionPoint::V0,
        resources: SorobanResources {
            footprint,
            instructions,
            read_bytes,
            write_bytes,
        },
        resource_fee: 0,
    };
    let operations = VecM::try_from(vec![Operation {
        source_account: None,
        body: operation,
    }])
    .unwrap();
    TransactionEnvelope::Tx(TransactionV1Envelope {
        tx: Transaction {
            source_account: MuxedAccount::Ed25519(Uint256([1; 32])),
            fee: 100,
            seq_num: SequenceNumber(1),
            cond: Preconditions::None,
            memo: Memo::None,
            operations,
            ext: TransactionExt::V1(soroban_data),
        },
        signatures: VecM::default(),
    })
    .to_xdr_base64(Limits::none())
    .unwrap()
}

fn result_xdr(fee: i64, success: bool) -> String {
    let result = if success {
        TransactionResultResult::TxSuccess(VecM::default())
    } else {
        TransactionResultResult::TxFailed(VecM::default())
    };
    TransactionResult {
        fee_charged: fee,
        result,
        ext: TransactionResultExt::V0,
    }
    .to_xdr_base64(Limits::none())
    .unwrap()
}

fn rpc_record(
    contract_id: [u8; 32],
    ledger: u32,
    operation: OperationBody,
    status: &str,
    fee: i64,
    instructions: u32,
    read_bytes: u32,
    write_bytes: u32,
) -> Value {
    serde_json::json!({
        "status": status,
        "txHash": format!("hash-{ledger}"),
        "ledger": ledger,
        "feeBump": false,
        "envelopeXdr": transaction_xdr(
            contract_id,
            operation,
            instructions,
            read_bytes,
            write_bytes,
        ),
        "resultXdr": result_xdr(fee, status == "SUCCESS"),
    })
}

#[tokio::test]
async fn tx_audit_decodes_filters_and_summarizes_transactions() {
    let selected_contract = [7; 32];
    let other_contract = [8; 32];
    let records = serde_json::json!([
        rpc_record(
            selected_contract,
            100,
            OperationBody::ExtendFootprintTtl(ExtendFootprintTtlOp {
                ext: ExtensionPoint::V0,
                extend_to: 5_000,
            }),
            "SUCCESS",
            100,
            1_000,
            100,
            50,
        ),
        rpc_record(
            other_contract,
            101,
            OperationBody::RestoreFootprint(RestoreFootprintOp {
                ext: ExtensionPoint::V0,
            }),
            "SUCCESS",
            200,
            4_000,
            300,
            150,
        ),
        rpc_record(
            selected_contract,
            102,
            OperationBody::RestoreFootprint(RestoreFootprintOp {
                ext: ExtensionPoint::V0,
            }),
            "FAILED",
            300,
            3_000,
            200,
            100,
        ),
    ]);

    let server = MockServer::start().await;
    let response = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "result": {
            "transactions": records,
            "latestLedger": 1_000,
            "oldestLedger": 1,
            "cursor": "next-page"
        }
    });
    Mock::given(method("POST"))
        .and(path("/"))
        .respond_with(move |request: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            assert_eq!(body["method"], "getTransactions");
            assert_eq!(body["params"]["startLedger"], 100);
            assert_eq!(body["params"]["pagination"]["limit"], 10);
            assert_eq!(body["params"]["xdrFormat"], "base64");
            ResponseTemplate::new(200).set_body_json(response.clone())
        })
        .expect(1)
        .mount(&server)
        .await;

    let contract = Contract(selected_contract).to_string();
    let assert = Command::cargo_bin("sentinel")
        .unwrap()
        .args([
            "tx-audit",
            "--start-ledger",
            "100",
            "--contract-id",
            &contract,
            "--limit",
            "10",
            "--format",
            "json",
            "--rpc-url",
            &server.uri(),
        ])
        .assert()
        .success();
    let report: Value = serde_json::from_slice(&assert.get_output().stdout).unwrap();

    assert_eq!(report["scanned_transactions"], 3);
    assert_eq!(report["maintenance_transactions"], 2);
    assert_eq!(report["successful_transactions"], 1);
    assert_eq!(report["failed_transactions"], 1);
    assert_eq!(report["extend_footprint_ttl_operations"], 1);
    assert_eq!(report["restore_footprint_operations"], 1);
    assert_eq!(report["total_fees_paid_stroops"], 400);
    assert_eq!(report["average_instructions"], 2_000.0);
    assert_eq!(report["average_read_bytes"], 150.0);
    assert_eq!(report["average_write_bytes"], 75.0);
    assert_eq!(report["transactions"].as_array().unwrap().len(), 2);
    assert_eq!(
        report["transactions"][0]["operations"][0],
        "extend_footprint_ttl"
    );
    assert_eq!(
        report["transactions"][1]["operations"][0],
        "restore_footprint"
    );
}

#[test]
fn tx_audit_rejects_unbounded_page_size() {
    Command::cargo_bin("sentinel")
        .unwrap()
        .args(["tx-audit", "--start-ledger", "1", "--limit", "201"])
        .assert()
        .failure();
}
