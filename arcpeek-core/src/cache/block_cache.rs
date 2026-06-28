use crate::error::Error;
use crate::vfs::inode::Ino;
use lru::LruCache;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};

#[derive(Hash, Eq, PartialEq, Clone, Debug)]
/// Blockkey struct.
pub struct BlockKey {
    /// The `ino` field.
    pub ino: Ino,
    /// The `block_index` field.
    pub block_index: u64,
}

#[derive(Debug, Clone, Default)]
/// Cachestats struct.
pub struct CacheStats {
    /// The `hits` field.
    pub hits: usize,
    /// The `misses` field.
    pub misses: usize,
}

/// LRU cache for decompressed file content blocks.
///
/// Capacity is expressed in bytes (`max_bytes`). The underlying LRU holds at
/// most `max_bytes / block_size` entries. When the LRU is full `put` evicts
/// the least-recently-used entry automatically — no manual byte accounting
/// needed, which eliminates the previous racy `AtomicUsize` drift bug.
pub struct BlockCache {
    /// The underlying LRU map.  Capacity = max_bytes / block_size entries.
    cache: Mutex<LruCache<BlockKey, Arc<Vec<u8>>>>,

    /// Block size (default: 1 MiB).
    pub block_size: usize,

    stats: Mutex<CacheStats>,
}

impl BlockCache {
    /// Function `new`.
    pub fn new(max_bytes: usize, block_size: usize) -> Self {
        // Capacity in number of blocks.  Fall back to 1 if the division rounds
        // to zero so we always have a valid NonZeroUsize.
        let capacity = if max_bytes == 0 || block_size == 0 {
            1
        } else {
            (max_bytes / block_size).max(1)
        };

        Self {
            cache: Mutex::new(LruCache::new(
                NonZeroUsize::new(capacity).expect("capacity > 0"),
            )),
            block_size,
            stats: Mutex::new(CacheStats::default()),
        }
    }

    /// Retrieve a block from cache, or call `loader` to fetch it.
    ///
    /// The LRU enforces the entry cap directly — no manual eviction loop, no
    /// AtomicUsize drift.
    pub fn get_or_load<F>(&self, key: BlockKey, loader: F) -> Result<Arc<Vec<u8>>, Error>
    where
        F: FnOnce() -> Result<Vec<u8>, Error>,
    {
        // Try to get from cache.
        {
            let mut cache = self.cache.lock().unwrap();
            if let Some(data) = cache.get(&key) {
                self.stats.lock().unwrap().hits += 1;
                return Ok(data.clone());
            }
        }

        // Cache miss — load outside the lock.
        self.stats.lock().unwrap().misses += 1;
        let data = loader()?;
        let arc_data = Arc::new(data);

        // Insert; the LRU automatically evicts the LRU entry when over capacity.
        {
            let mut cache = self.cache.lock().unwrap();
            // Re-check: another thread may have loaded this while we were unlocked.
            if let Some(existing) = cache.get(&key) {
                return Ok(existing.clone());
            }
            cache.put(key, arc_data.clone());
        }

        Ok(arc_data)
    }

    /// Invalidate all blocks for a given inode (used by COW on copy-up).
    pub fn invalidate_inode(&self, ino: Ino) {
        let mut cache = self.cache.lock().unwrap();
        // LruCache doesn't support partial-key iteration, so collect then remove.
        let to_remove: Vec<BlockKey> = cache
            .iter()
            .filter(|(k, _)| k.ino == ino)
            .map(|(k, _)| k.clone())
            .collect();

        for k in to_remove {
            cache.pop(&k);
        }
    }

    /// Function `stats`.
    pub fn stats(&self) -> CacheStats {
        self.stats.lock().unwrap().clone()
    }
}
