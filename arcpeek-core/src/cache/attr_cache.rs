use crate::vfs::inode::Ino;
use fuser::FileAttr;
use std::collections::HashMap;
use std::sync::RwLock;
use std::time::{Duration, Instant};

/// Attribute cache with TTL.
pub struct AttrCache {
    cache: RwLock<HashMap<Ino, (FileAttr, Instant)>>,
    ttl: Duration,
}

impl AttrCache {
    /// Function `new`.
    pub fn new(ttl: Duration) -> Self {
        Self {
            cache: RwLock::new(HashMap::new()),
            ttl,
        }
    }

    /// Retrieve an attribute if it's within TTL.
    pub fn get(&self, ino: Ino) -> Option<FileAttr> {
        let cache = self.cache.read().unwrap();
        if let Some((attr, timestamp)) = cache.get(&ino) {
            if timestamp.elapsed() <= self.ttl {
                return Some(*attr);
            }
        }
        None
    }

    /// Insert or update an attribute.
    pub fn insert(&self, ino: Ino, attr: FileAttr) {
        let mut cache = self.cache.write().unwrap();
        cache.insert(ino, (attr, Instant::now()));
    }

    /// Invalidate a specific inode.
    pub fn invalidate(&self, ino: Ino) {
        let mut cache = self.cache.write().unwrap();
        cache.remove(&ino);
    }
}
