use crate::error::Error;
use crate::vfs::inode::Ino;
use lru::LruCache;
use std::sync::atomic::{AtomicUsize, Ordering};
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
pub struct BlockCache {
    /// The underlying LRU map.
    cache: Mutex<LruCache<BlockKey, Arc<Vec<u8>>>>,

    /// Maximum total cache size in bytes.
    max_bytes: usize,

    /// Current total cached bytes.
    current_bytes: AtomicUsize,

    /// Block size (default: 128 KiB).
    pub block_size: usize,

    stats: Mutex<CacheStats>,
}

impl BlockCache {
    /// Function `new`.
    pub fn new(max_bytes: usize, block_size: usize) -> Self {
        Self {
            cache: Mutex::new(LruCache::unbounded()),
            max_bytes,
            current_bytes: AtomicUsize::new(0),
            block_size,
            stats: Mutex::new(CacheStats::default()),
        }
    }

    /// Retrieve a block from cache, or call `loader` to fetch it.
    pub fn get_or_load<F>(&self, key: BlockKey, loader: F) -> Result<Arc<Vec<u8>>, Error>
    where
        F: FnOnce() -> Result<Vec<u8>, Error>,
    {
        // Early return if cache is disabled
        if self.max_bytes == 0 {
            let data = loader()?;
            return Ok(Arc::new(data));
        }

        // Try to get from cache
        {
            let mut cache = self.cache.lock().unwrap();
            if let Some(data) = cache.get(&key) {
                let mut stats = self.stats.lock().unwrap();
                stats.hits += 1;
                return Ok(data.clone());
            }
        }

        // Cache miss
        {
            let mut stats = self.stats.lock().unwrap();
            stats.misses += 1;
        }

        // Fetch data outside the lock
        let data = loader()?;
        let data_size = data.len();
        let arc_data = Arc::new(data);

        // Store in cache
        {
            let mut cache = self.cache.lock().unwrap();

            // Re-check in case another thread loaded it while we were unlocked
            if let Some(existing) = cache.get(&key) {
                return Ok(existing.clone());
            }

            cache.put(key, arc_data.clone());
            let prev_bytes = self.current_bytes.fetch_add(data_size, Ordering::SeqCst);
            let mut total_bytes = prev_bytes + data_size;

            // Evict if over limit
            while total_bytes > self.max_bytes && !cache.is_empty() {
                if let Some((_, evicted_data)) = cache.pop_lru() {
                    let evict_size = evicted_data.len();
                    total_bytes =
                        self.current_bytes.fetch_sub(evict_size, Ordering::SeqCst) - evict_size;
                }
            }
        }

        Ok(arc_data)
    }

    /// Invalidate all blocks for a given inode (used by COW on copy-up).
    pub fn invalidate_inode(&self, ino: Ino) {
        let mut cache = self.cache.lock().unwrap();
        // Since LruCache doesn't have a way to iterate and remove efficiently by partial key,
        // we'll just scan and collect keys to remove. If the cache is huge, this is slow,
        // but it only happens on COW copy-up which is rare.
        let mut to_remove = Vec::new();
        for (k, _) in cache.iter() {
            if k.ino == ino {
                to_remove.push(k.clone());
            }
        }

        for k in to_remove {
            if let Some(data) = cache.pop(&k) {
                self.current_bytes.fetch_sub(data.len(), Ordering::SeqCst);
            }
        }
    }

    /// Function `stats`.
    pub fn stats(&self) -> CacheStats {
        self.stats.lock().unwrap().clone()
    }
}
