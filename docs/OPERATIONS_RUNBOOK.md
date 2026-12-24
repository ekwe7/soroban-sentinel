# Production operations runbook

Use the [CLI definitions](../crates/sentinel-cli/src/args.rs) and [exit-code reference](PORT_ADAPTER_CONTRACTS.md) when automating these steps. Examples assume a POSIX shell. Replace deployment variables with values for one network. Keep signing credentials out of the monitoring service.

## Start and supervise a watch

Set `CONTRACT` to the deployed C-address, `NETWORK` to the intended network and `SOROBAN_RPC_URL` to its approved RPC endpoint. Confirm the endpoint belongs to that network. Replace COUNTER with an actual persistent symbol. Repeat `--key` or supply `--key-xdr` for additional keys. Unspecified application keys can expire without a warning.

```sh
sentinel scan "$CONTRACT" --network "$NETWORK" --key COUNTER --format json
sentinel watch "$CONTRACT" --network "$NETWORK" --key COUNTER --interval 60 --format json
```

Confirm the contract, latest ledger and expected entries in two successive reports. Stop the foreground watch before deploying. [watch](../crates/sentinel-cli/src/commands/watch.rs) accepts text or JSON. Monitor report freshness independently of process uptime. Page after three missed intervals and check RPC errors before restarting.

### systemd

Install the binary at the example location below. Create a dedicated unprivileged `sentinel` account and a root-readable environment file containing the three variables above, one assignment per line. Save this unit as `sentinel.service` in the system unit directory.

```ini
[Unit]
Description=Soroban Sentinel watch
Wants=network-online.target
After=network-online.target

[Service]
User=sentinel
EnvironmentFile=/etc/sentinel/watch.env
ExecStart=/usr/local/bin/sentinel watch ${CONTRACT} --network ${NETWORK} --key COUNTER --interval 60 --format json
Restart=on-failure
RestartSec=15
NoNewPrivileges=true
PrivateTmp=true

[Install]
WantedBy=multi-user.target
```

Run `systemctl daemon-reload`, then `systemctl enable --now sentinel.service`. Check `journalctl -u sentinel.service -f` for advancing ledgers. After rotating the environment file, run `systemctl restart sentinel.service`.

### Docker

Use a reviewed image pinned by digest in `IMAGE`, with a non-root user, trusted CA certificates and the Sentinel binary as its entrypoint. Export the RPC variable in the launching environment.

```sh
docker run -d --name sentinel-watch --restart unless-stopped --read-only \
  -e SOROBAN_RPC_URL "$IMAGE" watch "$CONTRACT" --network "$NETWORK" \
  --key COUNTER --interval 60 --format json
docker logs --tail 20 sentinel-watch
```

Choose one supervisor per watch. For rollback, stop the replacement, redeploy the previous binary or image digest with its matching configuration and confirm fresh reports.

## Publish and scrape metrics

Run a separate scheduled scan every minute. Both formatters write to stdout. The watch loop does not expose an HTTP scrape endpoint. For a node_exporter textfile collector, set `TEXTFILE_DIR` to its configured directory. Use a unique filename per network and contract. Only publish complete samples, including Warn and Critical.

```sh
set -eu
tmp=$(mktemp "$TEXTFILE_DIR/sentinel.XXXXXX")
trap 'rm -f "$tmp"' EXIT
rc=0
sentinel scan "$CONTRACT" --network "$NETWORK" --key COUNTER --format prometheus >"$tmp" || rc=$?
case "$rc" in 0|1|2) ;; *) exit "$rc" ;; esac
grep -q '^soroban_sentinel_latest_ledger{' "$tmp"
chmod 0644 "$tmp"
mv "$tmp" "$TEXTFILE_DIR/sentinel_${NETWORK}_${CONTRACT}.prom"
```

Alternatively, use a private Pushgateway. Set `GATEWAY` to its base URL. Run this job separately from the textfile job.

```sh
set -eu
tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT
rc=0
sentinel scan "$CONTRACT" --network "$NETWORK" --key COUNTER --format pushgateway >"$tmp" || rc=$?
case "$rc" in 0|1|2) ;; *) exit "$rc" ;; esac
grep -q '^soroban_sentinel_entry_remaining_ledgers{' "$tmp"
curl -fsS -X PUT --data-binary @"$tmp" \
  "$GATEWAY/metrics/job/sentinel/network/$NETWORK/contract/$CONTRACT"
```

Add the applicable job to Prometheus, replacing the example hosts. Reload and confirm the scrape target is UP.

```yaml
scrape_configs:
  - job_name: sentinel-textfile
    static_configs:
      - targets: ["collector:9100"]
  - job_name: sentinel-push
    honor_labels: true
    static_configs:
      - targets: ["pushgateway:9091"]
```

Check `soroban_sentinel_entry_remaining_ledgers` for the expected series. Alert on missing series and stale data. For textfiles check collector file age and whether `soroban_sentinel_latest_ledger` advances. For pushes alert when `time() - push_time_seconds{job="sentinel"} > 180`. Remove retired groups from the gateway to prevent stale pages.

## Import Grafana and test routing

1. Run `sentinel export-grafana --output-dir .` in an empty directory. [The exporter](../crates/sentinel-cli/src/commands/export_grafana.rs) writes `sentinel_dashboard.json` and `sentinel_alerts.yml`.
2. In Grafana, import the dashboard JSON and choose the Prometheus data source. Compare the template with the [Prometheus](../crates/sentinel-cli/src/formatters/prometheus.rs) or [Pushgateway](../crates/sentinel-cli/src/formatters/pushgateway.rs) output in Explore.
3. For textfiles, change the contract variable query to `label_values(soroban_sentinel_entry_remaining_ledgers, contract)`. Use `soroban_sentinel_entry_remaining_ledgers{network="$network",contract="$contract_id"}` for TTL. Replace the critical count with `count(soroban_sentinel_entry_status >= 2)` scoped to the selected fleet. Hide RPC latency unless a separate histogram is available.
4. Adapt the generated alert expression to the actual series. For textfiles route `soroban_sentinel_entry_status == 1` to the owner and `soroban_sentinel_entry_status >= 2` to on-call. Pushgateway emits `soroban_sentinel_entry_risk_level` instead. Check its labels and values before enabling rules. Validate with `promtool check rules sentinel_alerts.yml`, add the file to Prometheus `rule_files` and reload. Test firing and recovery through Alertmanager in staging.

## Verify webhook delivery

[WebhookSigner](../crates/sentinel-cli/src/alerts/webhook_auth.rs) signs the exact transmitted body with HMAC-SHA256. The signature is standard padded Base64. The timestamp is Unix seconds and is outside the MAC. Although `--webhook-url`, `--webhook-secret` and `--webhook-token` are parsed, the watch loop does not wire them to this signer. Use a tested signing integration or an authenticated relay. Verify a captured staging request before enabling pages.

```python
import base64, hashlib, hmac, time

def verified(headers, body, secret):
    # body and secret are bytes. Read the body before JSON decoding.
    signature = headers.get("X-Sentinel-Signature", "")
    try:
        timestamp = int(headers["X-Sentinel-Timestamp"])
    except (KeyError, TypeError, ValueError):
        return False
    if not secret or abs(time.time() - timestamp) > 300:
        return False
    expected = base64.b64encode(hmac.digest(secret, body, hashlib.sha256))
    return hmac.compare_digest(expected, signature.encode("utf-8"))
```

Require TLS. Check any configured bearer token separately. Reject duplicate headers and failed verification before processing. Deduplicate accepted deliveries by authenticated body digest because an unsigned timestamp alone cannot prevent replay. Test a changed byte, missing signature and stale timestamp. On failure compare raw bytes and secret versions without logging credentials.

## Triage a storage incident

Record the network, contract, key, ledger, remaining TTL and report time. Recheck with a fresh scan on a healthy endpoint. Set `SOURCE` to an authorized public G-address and `TARGET` to the approved extension in ledgers.

- **Warn**. Forecast cost and schedule the extension before the critical window.
- **Critical**. Page the contract owner now. Confirm the entry is still live, review fees and prepare a bump.
- **Archived**. Confirm persistent storage and the exact key. Prepare a restore, then reassess TTL after confirmation. Expired temporary data requires application-level recovery.

```sh
sentinel forecast "$CONTRACT" --network "$NETWORK" --key COUNTER --source "$SOURCE" --extend-to "$TARGET"
sentinel bump "$CONTRACT" --network "$NETWORK" --key COUNTER --source-account "$SOURCE" --extend-to "$TARGET"
sentinel restore "$CONTRACT" --network "$NETWORK" --key COUNTER --source-account "$SOURCE" --format json
```

Choose the matching operation. Run previews without signing secrets. Review the footprint, source, network and fees before approved signing and submission. The bump example omits `--submit`. Restore prepares an envelope for separate signing. Reconcile an uncertain transaction by hash before retrying. Close the incident when a later scan shows the expected live entries above warning, the dashboard is current and alerts have resolved.
