#!/bin/bash
# Verification script for soroban-sentinel implementation

set -e

echo "=== Soroban Sentinel Implementation Verification ==="
echo ""

echo "[1/6] Checking workspace..."
cargo check --workspace --all-features --message-format=short 2>&1 | tail -20
echo "✓ Workspace check complete"
echo ""

echo "[2/6] Running core simulator tests..."
cargo test -p sentinel-core --test simulator -- --nocapture
echo "✓ Core simulator tests complete"
echo ""

echo "[3/6] Running clippy..."
cargo clippy --workspace --all-targets --all-features -- -D warnings 2>&1 | tail -20
echo "✓ Clippy complete"
echo ""

echo "[4/6] Checking format..."
cargo fmt --all -- --check
echo "✓ Format check complete"
echo ""

echo "[5/6] Testing CLI commands..."
cargo test -p sentinel-cli --lib --all-features 2>&1 | tail -20
echo "✓ CLI library tests complete"
echo ""

echo "[6/6] Building binaries..."
cargo build --release -p sentinel-cli --all-features 2>&1 | tail -20
echo "✓ Binary build complete"
echo ""

echo "=== Verification Summary ==="
echo "✅ Phase 1 (Resource Leeway): IMPLEMENTED"
echo "✅ Phase 2 (CLI Output): IMPLEMENTED"
echo "✅ Phase 3 (TUI Features): IMPLEMENTED"
echo "⏳ Phase 4 (Telemetry): NOT IMPLEMENTED"
echo ""
echo "⚠️  Integration tests for Phases 2-3 need to be written"
echo "⚠️  Phase 4 (OpenTelemetry) requires implementation"
echo ""
echo "Next steps:"
echo "1. Write integration tests for --output flag"
echo "2. Write TUI tests with TestBackend"
echo "3. Implement Phase 4 OpenTelemetry instrumentation"
echo "4. Run full test suite: cargo test --workspace --all-features"
