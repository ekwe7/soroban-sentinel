use assert_cmd::Command;
#[cfg(feature = "tui")]
use crossterm::event::KeyCode;
use predicates::prelude::*;
#[cfg(feature = "tui")]
use ratatui::backend::TestBackend;
#[cfg(feature = "tui")]
use ratatui::Terminal;
#[cfg(feature = "tui")]
use sentinel_cli::commands::tui::handle_key;
#[cfg(feature = "tui")]
use sentinel_cli::tui::{draw, App, Panel};
#[cfg(feature = "tui")]
use sentinel_core::{
    derive_persistent_symbol_key, Durability, EntryType, RiskLevel, StorageEntryReport, TTLReport,
    ThresholdConfig,
};
use stellar_strkey::Contract;

fn contract_id() -> String {
    Contract([7u8; 32]).to_string()
}

#[cfg(not(feature = "tui"))]
#[test]
fn tui_flag_without_feature_exits_10_with_clear_message() {
    Command::cargo_bin("sentinel")
        .unwrap()
        .args([
            "scan",
            &contract_id(),
            "--tui",
            "--rpc-url",
            "http://127.0.0.1:1",
        ])
        .assert()
        .code(10)
        .stderr(
            predicate::str::contains("--tui")
                .and(predicate::str::contains("tui"))
                .and(predicate::str::contains("feature")),
        );
}

#[cfg(feature = "tui")]
#[test]
fn tui_flag_with_non_tty_stdout_exits_10_with_clear_message() {
    Command::cargo_bin("sentinel")
        .unwrap()
        .args([
            "scan",
            &contract_id(),
            "--tui",
            "--rpc-url",
            "http://127.0.0.1:1",
        ])
        .assert()
        .code(10)
        .stderr(predicate::str::contains(
            "--tui requires an interactive TTY",
        ));
}

#[cfg(feature = "tui")]
fn tui_report(entries: Vec<StorageEntryReport>) -> TTLReport {
    let mut report = TTLReport::default();
    report.contract_id = contract_id();
    report.latest_ledger = 900;
    report.ledger_velocity_seconds = 5.0;
    report.entries = entries;
    report
}

#[cfg(feature = "tui")]
fn rendered_text(terminal: &Terminal<TestBackend>) -> String {
    terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect::<Vec<_>>()
        .join("")
}

#[cfg(feature = "tui")]
#[test]
fn enter_and_escape_open_close_detail_modal_with_full_entry_details() {
    let entry = StorageEntryReport::new(
        "persistent:COUNTER",
        EntryType::PersistentData,
        Durability::Persistent,
        64,
        1_000,
        100,
        500.0,
        0.01,
        RiskLevel::Warn,
    );
    let raw_key_xdr = derive_persistent_symbol_key(&[7; 32], "COUNTER").unwrap();
    let report = tui_report(vec![entry]);
    let mut app = App::new(
        report,
        ThresholdConfig::new(100, 25),
        "testnet",
        "https://soroban-testnet.stellar.org",
        vec![raw_key_xdr.clone()],
    );
    let mut terminal = Terminal::new(TestBackend::new(320, 50)).unwrap();

    assert!(!app.show_detail_modal);
    app.toggle_panel();
    assert_eq!(app.panel, Panel::Detail);
    assert!(!handle_key(&mut app, KeyCode::Enter));
    assert!(app.show_detail_modal);
    terminal.draw(|frame| draw(frame, &mut app)).unwrap();

    let rendered = rendered_text(&terminal);
    assert!(rendered.contains("persistent:COUNTER"));
    assert!(rendered.contains(raw_key_xdr.as_str()));
    assert!(rendered.contains("Decoded ScVal: COUNTER"));
    assert!(rendered.contains("Durability: Persistent"));
    assert!(rendered.contains("Byte size: 64 bytes"));
    assert!(rendered.contains("live until ledger 1000; 100 ledgers remaining"));
    assert!(rendered.contains("Estimated expiry (UTC):"));
    let expected_command = format!(
        "stellar contract extend --id '{}' --key 'COUNTER' --durability persistent --ledgers-to-extend 518400 --rpc-url 'https://soroban-testnet.stellar.org' --network 'testnet'",
        contract_id()
    );
    assert!(rendered.contains(expected_command.as_str()));

    assert!(!handle_key(&mut app, KeyCode::Enter));
    assert!(!app.show_detail_modal);
    assert_eq!(app.panel, Panel::Entries);
    assert!(!handle_key(&mut app, KeyCode::Enter));
    assert!(app.show_detail_modal);
    assert!(!handle_key(&mut app, KeyCode::Esc));
    assert!(!app.show_detail_modal);
}

#[cfg(feature = "tui")]
#[test]
fn enter_on_empty_entry_table_does_not_open_modal() {
    let mut app = App::new(
        tui_report(Vec::new()),
        ThresholdConfig::new(100, 25),
        "testnet",
        "https://soroban-testnet.stellar.org",
        Vec::new(),
    );
    assert!(!handle_key(&mut app, KeyCode::Enter));
    assert!(!app.show_detail_modal);
}
