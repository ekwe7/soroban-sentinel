//! Persistent disk-based cache for Soroban RPC responses.
//!
//! Provides optional disk caching to reduce redundant RPC requests across separate
//! CLI invocations. Uses JSON serialization with atomic file writes and TTL-based expiration.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use sentinel_core::error::{SentinelError, SentinelResult};
use sentinel_core::ports::reader::{LatestLedgerInfo, LedgerReader, RawLedgerEntry};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::fs as async_fs;
use tokio::io::AsyncWriteExt;

/// Maximum number of cache entries to retain (simple LRU-style eviction).
const DEFAULT_MAX_ENTRIES: usize = 10_000;

/// A cached ledger entry with metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedLedgerEntry {
    network: String,
    key_xdr_base64: String,
    xdr_base64: String,
    last_modified_ledger_seq: u32,
    latest_ledger: u32,
    created_at: u64,
    ttl_seconds: u64,
}

/// A cached latest ledger info response.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedLatestLedger {
    network: String,
    sequence: u32,
    protocol_version: u32,
    created_at: u64,
    ttl_seconds: u64,
}

/// Disk-persisted cache wrapping a [`LedgerReader`].
pub struct DiskCachedLedgerReader<R: LedgerReader> {
    inner: R,
    cache_dir: PathBuf,
    network: String,
    ttl_seconds: u64,
    enabled: bool,
    max_entries: usize,
}

impl<R: LedgerReader> DiskCachedLedgerReader<R> {
    /// Creates a new disk-cached reader.
    ///
    /// # Arguments
    ///
    /// * `inner` - The underlying ledger reader
    /// * `cache_dir` - Directory for cache files
    /// * `network` - Network identifier (e.g. "testnet", "mainnet")
    /// * `ttl_seconds` - Maximum age of cached data
    /// * `enabled` - Whether caching is active
    pub async fn new(
        inner: R,
        cache_dir: PathBuf,
        network: String,
        ttl_seconds: u64,
        enabled: bool,
    ) -> SentinelResult<Self> {
        if enabled {
            async_fs::create_dir_all(&cache_dir).await.map_err(|e| {
                SentinelError::IoError(format!("Failed to create cache directory: {}", e))
            })?;
        }

        Ok(Self {
            inner,
            cache_dir,
            network,
            ttl_seconds,
            enabled,
            max_entries: DEFAULT_MAX_ENTRIES,
        })
    }

    /// Derives a cache filename from network, method, and key hash.
    fn cache_filename(&self, method: &str, key_hash: &str) -> PathBuf {
        self.cache_dir
            .join(format!("{}_{method}_{key_hash}.json", self.network))
    }

    /// Computes SHA-256 hash of a string for cache key derivation.
    fn hash_key(input: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(input.as_bytes());
        format!("{:x}", hasher.finalize())
    }

    /// Reads and validates a cached ledger entry.
    async fn read_cached_entry(&self, key_xdr: &str) -> Option<RawLedgerEntry> {
        if !self.enabled {
            return None;
        }

        let key_hash = Self::hash_key(key_xdr);
        let cache_path = self.cache_filename("get_ledger_entries", &key_hash);

        let content = async_fs::read_to_string(&cache_path).await.ok()?;
        let cached: CachedLedgerEntry = serde_json::from_str(&content).ok()?;

        // Validate network match
        if cached.network != self.network {
            return None;
        }

        // Check expiration
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_secs();
        if now.saturating_sub(cached.created_at) > cached.ttl_seconds {
            // Expired - remove asynchronously
            let _ = async_fs::remove_file(&cache_path).await;
            return None;
        }

        Some(RawLedgerEntry {
            key_xdr_base64: cached.key_xdr_base64,
            xdr_base64: cached.xdr_base64,
            last_modified_ledger_seq: cached.last_modified_ledger_seq,
            latest_ledger: cached.latest_ledger,
        })
    }

    /// Writes a ledger entry to the cache with atomic rename.
    async fn write_cached_entry(&self, entry: &RawLedgerEntry) {
        if !self.enabled {
            return;
        }

        let key_hash = Self::hash_key(&entry.key_xdr_base64);
        let cache_path = self.cache_filename("get_ledger_entries", &key_hash);

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        let cached = CachedLedgerEntry {
            network: self.network.clone(),
            key_xdr_base64: entry.key_xdr_base64.clone(),
            xdr_base64: entry.xdr_base64.clone(),
            last_modified_ledger_seq: entry.last_modified_ledger_seq,
            latest_ledger: entry.latest_ledger,
            created_at: now,
            ttl_seconds: self.ttl_seconds,
        };

        let serialized = match serde_json::to_string_pretty(&cached) {
            Ok(s) => s,
            Err(_) => return,
        };

        // Atomic write: temp file + rename
        let temp_path = cache_path.with_extension("tmp");
        let write_result = async {
            let mut file = async_fs::File::create(&temp_path).await?;
            file.write_all(serialized.as_bytes()).await?;
            file.flush().await?;
            drop(file); // Ensure file is closed
            async_fs::rename(&temp_path, &cache_path).await?;
            Ok::<(), std::io::Error>(())
        }
        .await;

        if write_result.is_err() {
            let _ = async_fs::remove_file(&temp_path).await;
        }
    }

    /// Reads cached latest ledger info.
    async fn read_cached_latest_ledger(&self) -> Option<LatestLedgerInfo> {
        if !self.enabled {
            return None;
        }

        let cache_path = self.cache_filename("get_latest_ledger", "singleton");
        let content = async_fs::read_to_string(&cache_path).await.ok()?;
        let cached: CachedLatestLedger = serde_json::from_str(&content).ok()?;

        // Validate network
        if cached.network != self.network {
            return None;
        }

        // Check expiration
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_secs();
        if now.saturating_sub(cached.created_at) > cached.ttl_seconds {
            let _ = async_fs::remove_file(&cache_path).await;
            return None;
        }

        Some(LatestLedgerInfo {
            sequence: cached.sequence,
            protocol_version: cached.protocol_version,
        })
    }

    /// Writes latest ledger info to cache with atomic rename.
    async fn write_cached_latest_ledger(&self, info: &LatestLedgerInfo) {
        if !self.enabled {
            return;
        }

        let cache_path = self.cache_filename("get_latest_ledger", "singleton");

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        let cached = CachedLatestLedger {
            network: self.network.clone(),
            sequence: info.sequence,
            protocol_version: info.protocol_version,
            created_at: now,
            ttl_seconds: self.ttl_seconds,
        };

        let serialized = match serde_json::to_string_pretty(&cached) {
            Ok(s) => s,
            Err(_) => return,
        };

        let temp_path = cache_path.with_extension("tmp");
        let write_result = async {
            let mut file = async_fs::File::create(&temp_path).await?;
            file.write_all(serialized.as_bytes()).await?;
            file.flush().await?;
            drop(file);
            async_fs::rename(&temp_path, &cache_path).await?;
            Ok::<(), std::io::Error>(())
        }
        .await;

        if write_result.is_err() {
            let _ = async_fs::remove_file(&temp_path).await;
        }
    }

    /// Performs cache cleanup: removes expired entries and enforces max entry limit.
    pub async fn cleanup_cache(&self) -> SentinelResult<()> {
        if !self.enabled {
            return Ok(());
        }

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        let mut entries = Vec::new();
        let mut read_dir = async_fs::read_dir(&self.cache_dir)
            .await
            .map_err(|e| SentinelError::IoError(format!("Failed to read cache dir: {}", e)))?;

        while let Some(entry) = read_dir.next_entry().await.ok().flatten() {
            let path = entry.path();
            if !path.extension().map(|e| e == "json").unwrap_or(false) {
                continue;
            }

            // Check expiration
            if let Ok(content) = async_fs::read_to_string(&path).await {
                // Try parsing as either entry type
                let expired = if let Ok(cached) = serde_json::from_str::<CachedLedgerEntry>(&content)
                {
                    now.saturating_sub(cached.created_at) > cached.ttl_seconds
                } else if let Ok(cached) = serde_json::from_str::<CachedLatestLedger>(&content) {
                    now.saturating_sub(cached.created_at) > cached.ttl_seconds
                } else {
                    true // Corrupted - remove
                };

                if expired {
                    let _ = async_fs::remove_file(&path).await;
                } else if let Ok(metadata) = entry.metadata().await {
                    if let Ok(modified) = metadata.modified() {
                        entries.push((path, modified));
                    }
                }
            }
        }

        // Enforce max entry limit by removing oldest entries
        if entries.len() > self.max_entries {
            entries.sort_by_key(|(_, modified)| *modified);
            let to_remove = entries.len() - self.max_entries;
            for (path, _) in entries.iter().take(to_remove) {
                let _ = async_fs::remove_file(path).await;
            }
        }

        Ok(())
    }
}

#[async_trait]
impl<R: LedgerReader + Send + Sync> LedgerReader for DiskCachedLedgerReader<R> {
    async fn get_latest_ledger(&self) -> SentinelResult<LatestLedgerInfo> {
        if let Some(cached) = self.read_cached_latest_ledger().await {
            return Ok(cached);
        }

        let fresh = self.inner.get_latest_ledger().await?;
        self.write_cached_latest_ledger(&fresh).await;
        Ok(fresh)
    }

    async fn get_ledger_entries(
        &self,
        keys_xdr_base64: &[String],
    ) -> SentinelResult<Vec<RawLedgerEntry>> {
        if keys_xdr_base64.is_empty() {
            return Ok(Vec::new());
        }

        let mut results = Vec::new();
        let mut missed_keys = Vec::new();

        for key in keys_xdr_base64 {
            if let Some(cached) = self.read_cached_entry(key).await {
                results.push(cached);
            } else {
                missed_keys.push(key.clone());
            }
        }

        if missed_keys.is_empty() {
            return Ok(results);
        }

        // Fetch misses from inner reader
        let fetched = self.inner.get_ledger_entries(&missed_keys).await?;

        // Cache fetched entries
        for entry in &fetched {
            self.write_cached_entry(entry).await;
        }

        results.extend(fetched);
        Ok(results)
    }

    async fn get_ledger_close_velocity(&self, latest_ledger: u32) -> SentinelResult<Option<f64>> {
        // Velocity calculations are time-sensitive and not cached
        self.inner.get_ledger_close_velocity(latest_ledger).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sentinel_core::ports::mock::MockLedgerReader;
    use tempfile::TempDir;

    #[tokio::test]
    async fn test_cache_hit_and_miss() {
        let temp_dir = TempDir::new().unwrap();
        let mock = MockLedgerReader::new()
            .with_latest_ledger(5_000_000, 22)
            .with_entry(RawLedgerEntry::new("key1", "val1", 5_100_000, 5_000_000));

        let cached_reader = DiskCachedLedgerReader::new(
            mock,
            temp_dir.path().to_path_buf(),
            "testnet".to_string(),
            3600,
            true,
        )
        .await
        .unwrap();

        // First call: cache miss
        let entries = cached_reader
            .get_ledger_entries(&["key1".to_string()])
            .await
            .unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].key_xdr_base64, "key1");

        // Second call: cache hit (no RPC call to inner reader)
        let entries2 = cached_reader
            .get_ledger_entries(&["key1".to_string()])
            .await
            .unwrap();
        assert_eq!(entries2.len(), 1);
        assert_eq!(entries2[0].key_xdr_base64, "key1");
    }

    #[tokio::test]
    async fn test_latest_ledger_caching() {
        let temp_dir = TempDir::new().unwrap();
        let mock = MockLedgerReader::new().with_latest_ledger(5_000_000, 22);

        let cached_reader = DiskCachedLedgerReader::new(
            mock,
            temp_dir.path().to_path_buf(),
            "testnet".to_string(),
            3600,
            true,
        )
        .await
        .unwrap();

        // First call
        let ledger1 = cached_reader.get_latest_ledger().await.unwrap();
        assert_eq!(ledger1.sequence, 5_000_000);

        // Second call should use cache
        let ledger2 = cached_reader.get_latest_ledger().await.unwrap();
        assert_eq!(ledger2.sequence, 5_000_000);
    }

    #[tokio::test]
    async fn test_disabled_cache() {
        let temp_dir = TempDir::new().unwrap();
        let mock = MockLedgerReader::new()
            .with_entry(RawLedgerEntry::new("key1", "val1", 5_100_000, 5_000_000));

        let cached_reader = DiskCachedLedgerReader::new(
            mock,
            temp_dir.path().to_path_buf(),
            "testnet".to_string(),
            3600,
            false, // disabled
        )
        .await
        .unwrap();

        // Should always query inner reader
        let entries = cached_reader
            .get_ledger_entries(&["key1".to_string()])
            .await
            .unwrap();
        assert_eq!(entries.len(), 1);

        // No cache files should be created
        let cache_files: Vec<_> = std::fs::read_dir(temp_dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert_eq!(cache_files.len(), 0);
    }

    #[tokio::test]
    async fn test_network_isolation() {
        let temp_dir = TempDir::new().unwrap();
        let mock = MockLedgerReader::new()
            .with_entry(RawLedgerEntry::new("key1", "val1", 5_100_000, 5_000_000));

        let testnet_reader = DiskCachedLedgerReader::new(
            mock.clone(),
            temp_dir.path().to_path_buf(),
            "testnet".to_string(),
            3600,
            true,
        )
        .await
        .unwrap();

        let mainnet_reader = DiskCachedLedgerReader::new(
            mock,
            temp_dir.path().to_path_buf(),
            "mainnet".to_string(),
            3600,
            true,
        )
        .await
        .unwrap();

        // Cache for testnet
        let _ = testnet_reader
            .get_ledger_entries(&["key1".to_string()])
            .await
            .unwrap();

        // Mainnet should not hit testnet cache (different network)
        let _ = mainnet_reader
            .get_ledger_entries(&["key1".to_string()])
            .await
            .unwrap();

        // Different cache files should exist
        let cache_files: Vec<_> = std::fs::read_dir(temp_dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert!(cache_files.len() >= 2);
    }
}
