use assert_cmd::Command;
use predicates::prelude::*;
use std::path::PathBuf;

const UNREACHABLE_RPC: &str = "http://127.0.0.1:1";

fn strkey(n: u8) -> String {
    stellar_strkey::Contract([n; 32]).to_string()
}

fn account_strkey(n: u8) -> String {
    stellar_strkey::ed25519::PublicKey([n; 32]).to_string()
}

fn alias_file(test: &str, body: &str) -> PathBuf {
    let path =
        std::env::temp_dir().join(format!("sentinel-alias-{}-{test}.toml", std::process::id()));
    std::fs::write(&path, body).unwrap();
    path
}

fn default_aliases(test: &str) -> PathBuf {
    alias_file(
        test,
        &format!(
            "[aliases]\ntreasury = \"{}\"\npool-usdc = \"{}\"\n",
            strkey(1),
            strkey(2)
        ),
    )
}

fn scan(file: &PathBuf, target: &str) -> Command {
    let mut cmd = Command::cargo_bin("sentinel").unwrap();
    cmd.env("SENTINEL_ALIASES", file)
        .args(["scan", target, "--rpc-url", UNREACHABLE_RPC]);
    cmd
}

#[test]
fn exact_alias_resolves_and_reaches_the_rpc() {
    let file = default_aliases("exact");
    scan(&file, "treasury")
        .assert()
        .code(11)
        .stderr(predicate::str::contains("Invalid contract address").not())
        .stderr(predicate::str::contains("did you mean").not());
    scan(&file, "pool-usdc").assert().code(11);
}

#[test]
fn direct_strkey_passes_through_with_aliases_configured() {
    let file = default_aliases("passthrough");
    scan(&file, &strkey(9))
        .assert()
        .code(11)
        .stderr(predicate::str::contains("Invalid contract address").not());
}

#[test]
fn typo_suggests_the_closest_alias() {
    let file = default_aliases("typo");
    scan(&file, "treasuri")
        .assert()
        .code(10)
        .stderr(predicate::str::contains("Invalid contract address"))
        .stderr(predicate::str::contains("did you mean 	reasury?"));
}

#[test]
fn unknown_alias_without_close_match_keeps_the_malformed_error() {
    let file = default_aliases("unknown");
    scan(&file, "zzzzzz")
        .assert()
        .code(10)
        .stderr(predicate::str::contains("Invalid contract address"))
        .stderr(predicate::str::contains("did you mean").not());
}

#[test]
fn alias_file_with_duplicate_target_is_rejected() {
    let id = strkey(3);
    let file = alias_file(
        "dup-target",
        &format!("[aliases]\na = \"{id}\"\nb = \"{id}\"\n"),
    );
    scan(&file, "a")
        .assert()
        .code(10)
        .stderr(predicate::str::contains("already registered"));
}

#[test]
fn alias_file_with_invalid_target_is_rejected() {
    let file = alias_file("bad-target", "[aliases]\ntreasury = \"not-a-strkey\"\n");
    scan(&file, "treasury")
        .assert()
        .code(10)
        .stderr(predicate::str::contains("not a valid contract strkey"));
}

fn assert_alias_resolves(cmd: &mut Command) {
    cmd.assert()
        .code(11)
        .stderr(predicate::str::contains("Invalid contract address").not())
        .stderr(predicate::str::contains("did you mean").not());
}

fn assert_typo_suggested(cmd: &mut Command) {
    cmd.assert()
        .code(10)
        .stderr(predicate::str::contains("Invalid contract address"))
        .stderr(predicate::str::contains("did you mean 	reasury?"));
}

#[test]
fn bump_resolves_alias_before_strkey_validation() {
    let file = default_aliases("bump");
    let mut cmd = Command::cargo_bin("sentinel").unwrap();
    cmd.env("SENTINEL_ALIASES", &file).args([
        "bump",
        "treasury",
        "--extend-to",
        "100",
        "--source-account",
        &account_strkey(7),
        "--rpc-url",
        UNREACHABLE_RPC,
    ]);
    assert_alias_resolves(&mut cmd);

    let mut bad = Command::cargo_bin("sentinel").unwrap();
    bad.env("SENTINEL_ALIASES", &file).args([
        "bump",
        "treasuri",
        "--extend-to",
        "100",
        "--source-account",
        &account_strkey(7),
        "--rpc-url",
        UNREACHABLE_RPC,
    ]);
    assert_typo_suggested(&mut bad);
}

#[test]
fn restore_resolves_alias_before_strkey_validation() {
    let file = default_aliases("restore");
    let mut cmd = Command::cargo_bin("sentinel").unwrap();
    cmd.env("SENTINEL_ALIASES", &file).args([
        "restore",
        "treasury",
        "--rpc-url",
        UNREACHABLE_RPC,
    ]);
    assert_alias_resolves(&mut cmd);

    let mut bad = Command::cargo_bin("sentinel").unwrap();
    bad.env("SENTINEL_ALIASES", &file)
        .args(["restore", "treasuri", "--rpc-url", UNREACHABLE_RPC]);
    assert_typo_suggested(&mut bad);
}

#[test]
fn bundle_resolves_alias_before_strkey_validation() {
    let file = default_aliases("bundle");
    let mut cmd = Command::cargo_bin("sentinel").unwrap();
    cmd.env("SENTINEL_ALIASES", &file).args([
        "bundle",
        "--contract",
        "treasury",
        "--source-account",
        &account_strkey(7),
        "--extend-by",
        "100",
        "--rpc-url",
        UNREACHABLE_RPC,
    ]);
    assert_alias_resolves(&mut cmd);

    let mut bad = Command::cargo_bin("sentinel").unwrap();
    bad.env("SENTINEL_ALIASES", &file).args([
        "bundle",
        "--contract",
        "treasuri",
        "--source-account",
        &account_strkey(7),
        "--extend-by",
        "100",
        "--rpc-url",
        UNREACHABLE_RPC,
    ]);
    assert_typo_suggested(&mut bad);
}

#[test]
fn forecast_resolves_alias_before_strkey_validation() {
    let file = default_aliases("forecast");
    let mut cmd = Command::cargo_bin("sentinel").unwrap();
    cmd.env("SENTINEL_ALIASES", &file).args([
        "forecast",
        "treasury",
        "--extend-to",
        "100",
        "--source",
        &account_strkey(7),
        "--rpc-url",
        UNREACHABLE_RPC,
    ]);
    assert_alias_resolves(&mut cmd);

    let mut bad = Command::cargo_bin("sentinel").unwrap();
    bad.env("SENTINEL_ALIASES", &file).args([
        "forecast",
        "treasuri",
        "--extend-to",
        "100",
        "--source",
        &account_strkey(7),
        "--rpc-url",
        UNREACHABLE_RPC,
    ]);
    assert_typo_suggested(&mut bad);
}

#[test]
fn audit_keys_resolves_alias_before_strkey_validation() {
    let file = default_aliases("audit-keys");
    let mut cmd = Command::cargo_bin("sentinel").unwrap();
    cmd.env("SENTINEL_ALIASES", &file)
        .args(["audit-keys", "treasury", "--rpc-url", UNREACHABLE_RPC]);
    assert_alias_resolves(&mut cmd);

    let mut bad = Command::cargo_bin("sentinel").unwrap();
    bad.env("SENTINEL_ALIASES", &file)
        .args(["audit-keys", "treasuri", "--rpc-url", UNREACHABLE_RPC]);
    assert_typo_suggested(&mut bad);
}

#[test]
fn direct_strkey_still_works_for_newly_supported_commands() {
    let file = default_aliases("direct-new");
    let c = strkey(9);
    let src = account_strkey(7);

    let mut bump = Command::cargo_bin("sentinel").unwrap();
    bump.env("SENTINEL_ALIASES", &file).args([
        "bump",
        &c,
        "--extend-to",
        "100",
        "--source-account",
        &src,
        "--rpc-url",
        UNREACHABLE_RPC,
    ]);
    assert_alias_resolves(&mut bump);

    let mut restore = Command::cargo_bin("sentinel").unwrap();
    restore
        .env("SENTINEL_ALIASES", &file)
        .args(["restore", &c, "--rpc-url", UNREACHABLE_RPC]);
    assert_alias_resolves(&mut restore);

    let mut bundle = Command::cargo_bin("sentinel").unwrap();
    bundle.env("SENTINEL_ALIASES", &file).args([
        "bundle",
        "--contract",
        &c,
        "--source-account",
        &src,
        "--extend-by",
        "100",
        "--rpc-url",
        UNREACHABLE_RPC,
    ]);
    assert_alias_resolves(&mut bundle);

    let mut forecast = Command::cargo_bin("sentinel").unwrap();
    forecast.env("SENTINEL_ALIASES", &file).args([
        "forecast",
        &c,
        "--extend-to",
        "100",
        "--source",
        &src,
        "--rpc-url",
        UNREACHABLE_RPC,
    ]);
    assert_alias_resolves(&mut forecast);
}
