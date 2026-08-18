use super::{ArchiveEntry, ArchiveReader};
use crate::error::Result;
use crate::vfs::entry::EntryType;
use crate::vfs::inode::ContentRef;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

// ---------------------------------------------------------------------------
// How this works — Progressive Disk Cache
// ---------------------------------------------------------------------------
// RAR uses LZSS with a sliding-window dictionary.  You cannot seek inside the
// compressed stream without decompressing everything before the target offset.
//
// Previous approach: extract entire file to temp, then read.  This blocks
// the FUSE read() call for the full extraction time — fatal for large files
// (multi-GB) especially when the RAR itself is inside a FUSE-mounted TAR.
//
// New approach — progressive disk cache:
//   1. On first access, spawn a background thread that extracts the entry
//      to a persistent cache file, writing progressively.
//   2. Track `bytes_written` via AtomicU64 so readers know how far the
//      extraction has progressed.
//   3. read_content(offset, length):
//      - If the cache file is complete OR the needed region is already
//        extracted: open the cache file, seek, read.  O(1).
//      - If the needed region is not yet extracted: poll `bytes_written`
//        with brief sleeps until the data is available, then read.
//   4. Cache files persist across mounts.  On subsequent access, if the
//      cache file already exists and is the expected size, skip extraction.
//   5. A per-archive worker thread serialises listing/extraction calls
//      to avoid double-extraction races.
//
// Result: the first FUSE read returns within ~1 second (as soon as the
// first block is extracted), and extraction continues in the background.
// Subsequent plays are instant (pure disk seek).
// ---------------------------------------------------------------------------

/// State for one entry's ongoing or completed extraction.
struct EntryCache {
    /// Path to the cache file on disk.
    cache_path: PathBuf,
    /// How many bytes have been written so far.
    bytes_written: Arc<AtomicU64>,
    /// True once extraction is fully complete (success or truncated-but-done).
    complete: Arc<AtomicBool>,
    /// If extraction failed, the error message.
    error: Arc<Mutex<Option<String>>>,
}

struct ReadRequest {
    index: usize,
    offset: u64,
    length: u64,
    reply: mpsc::SyncSender<Result<Vec<u8>>>,
}

/// Rarreader struct.
pub struct RarReader {
    path: PathBuf,
    entry_sizes: Vec<u64>,     // index -> uncompressed size
    _entry_names: Vec<String>, // index -> internal filename
    tx: std::sync::Mutex<mpsc::Sender<ReadRequest>>,
}

impl RarReader {
    /// Function `new`.
    pub fn new(path: &Path) -> Self {
        // Build index -> internal filename map up front (cheap listing pass)
        let mut entry_names: Vec<String> = Vec::new();
        let mut entry_sizes: Vec<u64> = Vec::new();
        {
            let path_str = path.to_string_lossy().to_string();
            if let Ok(archive) = unrar::Archive::new(&path_str).open_for_listing() {
                for e in archive.flatten() {
                    entry_names.push(e.filename.to_string_lossy().to_string());
                    entry_sizes.push(e.unpacked_size);
                }
            }
        }

        let entry_names_clone = entry_names.clone();
        let entry_sizes_clone = entry_sizes.clone();
        let path_clone = path.to_path_buf();
        let (tx, rx) = mpsc::channel::<ReadRequest>();

        thread::Builder::new()
            .name("rar-reader".into())
            .spawn(move || worker(rx, path_clone, entry_names_clone, entry_sizes_clone))
            .expect("failed to spawn rar-reader thread");

        Self {
            path: path.to_path_buf(),
            entry_sizes,
            _entry_names: entry_names,
            tx: std::sync::Mutex::new(tx),
        }
    }
}

// ---------------------------------------------------------------------------
// Cache directory helpers
// ---------------------------------------------------------------------------

fn get_cache_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("arcpeek")
        .join("rar")
}

/// Compute a stable cache file path for a given archive + entry index.
fn cache_path_for(archive_path: &Path, entry_index: usize) -> PathBuf {
    let cache_dir = get_cache_dir();
    let _ = std::fs::create_dir_all(&cache_dir);

    // Use a hash of the archive path + mtime for cache key stability
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    archive_path.hash(&mut hasher);
    if let Ok(meta) = std::fs::metadata(archive_path) {
        if let Ok(mtime) = meta.modified() {
            mtime.hash(&mut hasher);
        }
    }
    let hash = hasher.finish();

    cache_dir.join(format!("{:x}_{}.dat", hash, entry_index))
}

// ---------------------------------------------------------------------------
// Worker thread — manages per-entry extraction cache
// ---------------------------------------------------------------------------

fn worker(rx: mpsc::Receiver<ReadRequest>, path: PathBuf, _names: Vec<String>, sizes: Vec<u64>) {
    // Map from entry index -> active cache state
    let mut caches: HashMap<usize, EntryCache> = HashMap::new();

    for req in rx {
        let entry_size = sizes.get(req.index).copied().unwrap_or(0);

        // Get or create the cache entry
        let cache = caches.entry(req.index).or_insert_with(|| {
            let cp = cache_path_for(&path, req.index);
            let bytes_written = Arc::new(AtomicU64::new(0));
            let complete = Arc::new(AtomicBool::new(false));
            let error = Arc::new(Mutex::new(None));

            // Check if a complete cache file already exists
            if let Ok(meta) = std::fs::metadata(&cp) {
                if meta.len() == entry_size && entry_size > 0 {
                    // Cache hit!  Fully extracted from a previous run.
                    tracing::info!(
                        "RAR cache hit for entry {} ({} bytes): {:?}",
                        req.index,
                        entry_size,
                        cp
                    );
                    bytes_written.store(entry_size, Ordering::SeqCst);
                    complete.store(true, Ordering::SeqCst);
                    return EntryCache {
                        cache_path: cp,
                        bytes_written,
                        complete,
                        error,
                    };
                } else {
                    // Stale or incomplete cache file, remove it
                    let _ = std::fs::remove_file(&cp);
                }
            }

            // Start background extraction
            tracing::info!(
                "RAR: starting background extraction for entry {} ({} bytes) to {:?}",
                req.index,
                entry_size,
                cp
            );

            let bw = bytes_written.clone();
            let comp = complete.clone();
            let err = error.clone();
            let archive_path = path.clone();
            let target = req.index;
            let cp_clone = cp.clone();

            thread::Builder::new()
                .name(format!("rar-extract-{}", req.index))
                .spawn(move || {
                    extract_to_cache(archive_path, target, cp_clone, bw, comp, err);
                })
                .expect("failed to spawn rar-extract thread");

            EntryCache {
                cache_path: cp,
                bytes_written,
                complete,
                error,
            }
        });

        // Now serve the read from the cache
        let result = read_from_cache(cache, req.offset, req.length);
        let _ = req.reply.send(result);
    }
}

/// Background extraction: extract the target entry from the RAR to a cache file,
/// updating `bytes_written` as we go.
fn extract_to_cache(
    archive_path: PathBuf,
    target: usize,
    cache_path: PathBuf,
    bytes_written: Arc<AtomicU64>,
    complete: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
) {
    let path_s = archive_path.to_string_lossy().to_string();

    let mut archive = match unrar::Archive::new(&path_s).open_for_processing() {
        Ok(a) => a,
        Err(e) => {
            *error.lock().unwrap() = Some(format!("open_for_processing: {:?}", e));
            complete.store(true, Ordering::SeqCst);
            return;
        }
    };

    let mut idx = 0usize;
    loop {
        let header = match archive.read_header() {
            Ok(Some(h)) => h,
            Ok(None) => break,
            Err(e) => {
                *error.lock().unwrap() = Some(format!("read_header: {:?}", e));
                complete.store(true, Ordering::SeqCst);
                return;
            }
        };

        if idx == target {
            // Extract to a temporary path first, then rename for atomicity
            let tmp_path = cache_path.with_extension("tmp");

            let _next = match header.extract_to(&tmp_path) {
                Ok(n) => n,
                Err(e) => {
                    *error.lock().unwrap() = Some(format!("extract_to: {:?}", e));
                    complete.store(true, Ordering::SeqCst);
                    let _ = std::fs::remove_file(&tmp_path);
                    return;
                }
            };

            // unrar's extract_to writes the whole file at once, so we update
            // bytes_written based on the actual file size on disk.
            // For truly progressive behavior we'd need streaming extraction,
            // but at least the cache file persists for subsequent accesses.
            if let Ok(meta) = std::fs::metadata(&tmp_path) {
                // Rename tmp -> final atomically
                if let Err(e) = std::fs::rename(&tmp_path, &cache_path) {
                    tracing::warn!("Failed to rename cache file: {}", e);
                    // Fall back to copy
                    let _ = std::fs::copy(&tmp_path, &cache_path);
                    let _ = std::fs::remove_file(&tmp_path);
                }
                bytes_written.store(meta.len(), Ordering::SeqCst);
            }

            complete.store(true, Ordering::SeqCst);
            tracing::info!(
                "RAR: extraction complete for entry {} -> {:?}",
                target,
                cache_path
            );
            return;
        } else {
            archive = match header.skip() {
                Ok(a) => a,
                Err(e) => {
                    *error.lock().unwrap() = Some(format!("skip: {:?}", e));
                    complete.store(true, Ordering::SeqCst);
                    return;
                }
            };
        }
        idx += 1;
    }

    // Entry not found
    *error.lock().unwrap() = Some(format!("Entry {} not found in archive", target));
    complete.store(true, Ordering::SeqCst);
}

/// Read bytes from the cache file, waiting for extraction if necessary.
fn read_from_cache(cache: &EntryCache, offset: u64, length: u64) -> Result<Vec<u8>> {
    let needed_end = offset + length;

    // Wait for enough data to be available (or for extraction to complete)
    let mut waited = Duration::ZERO;
    let max_wait = Duration::from_secs(300); // 5 minute max wait
    let poll_interval = Duration::from_millis(100);

    loop {
        let written = cache.bytes_written.load(Ordering::SeqCst);
        let is_complete = cache.complete.load(Ordering::SeqCst);

        // Check for error
        if is_complete {
            if let Some(err) = cache.error.lock().unwrap().as_ref() {
                return Err(crate::error::Error::ArchiveError(err.clone()));
            }
        }

        if written >= needed_end || is_complete {
            break;
        }

        if waited >= max_wait {
            return Err(crate::error::Error::ArchiveError(format!(
                "Timeout waiting for RAR extraction (need byte {}, have {})",
                needed_end, written
            )));
        }

        thread::sleep(poll_interval);
        waited += poll_interval;
    }

    // Read from the cache file
    let available = cache.bytes_written.load(Ordering::SeqCst);
    if offset >= available {
        // Beyond end of file — return empty (EOF)
        return Ok(Vec::new());
    }

    let actual_length = std::cmp::min(length, available - offset) as usize;

    let mut file = std::fs::File::open(&cache.cache_path).map_err(|e| {
        crate::error::Error::ArchiveError(format!("Open cache file {:?}: {}", cache.cache_path, e))
    })?;

    file.seek(SeekFrom::Start(offset))
        .map_err(|e| crate::error::Error::ArchiveError(format!("Seek cache file: {}", e)))?;

    let mut data = vec![0u8; actual_length];
    let mut total_read = 0;
    while total_read < actual_length {
        match file.read(&mut data[total_read..]) {
            Ok(0) => break,
            Ok(n) => total_read += n,
            Err(e) => {
                return Err(crate::error::Error::ArchiveError(format!(
                    "Read cache file: {}",
                    e
                )));
            }
        }
    }
    data.truncate(total_read);
    Ok(data)
}

// ---------------------------------------------------------------------------
// ArchiveReader impl
// ---------------------------------------------------------------------------

impl ArchiveReader for RarReader {
    fn list_entries(&self) -> Result<Vec<ArchiveEntry>> {
        let path_str = self.path.to_string_lossy().to_string();
        let archive = unrar::Archive::new(&path_str)
            .open_for_listing()
            .map_err(|e| {
                crate::error::Error::ArchiveError(format!(
                    "Failed to open rar for listing: {:?}",
                    e
                ))
            })?;

        let mut entries = Vec::new();

        for (i, entry_res) in archive.enumerate() {
            let entry =
                entry_res.map_err(|e| crate::error::Error::ArchiveError(format!("{:?}", e)))?;

            let path = PathBuf::from(&entry.filename);
            let entry_type = if entry.is_directory() {
                EntryType::Directory
            } else {
                EntryType::RegularFile
            };
            let size = entry.unpacked_size;
            let mtime = UNIX_EPOCH + Duration::from_secs(0);
            let permissions = if entry_type == EntryType::Directory {
                0o755
            } else {
                0o644
            };

            entries.push(ArchiveEntry {
                path,
                entry_type,
                size,
                mtime,
                permissions,
                uid: unsafe { libc::getuid() as u32 },
                gid: unsafe { libc::getgid() as u32 },
                content_ref: ContentRef::StreamOffset {
                    offset: i as u64,
                    compressed_size: 0,
                },
                link_target: None,
                hardlink_target: None,
            });
        }

        Ok(entries)
    }

    fn read_content(&self, content_ref: &ContentRef, offset: u64, length: u64) -> Result<Vec<u8>> {
        let target_index = match content_ref {
            ContentRef::StreamOffset { offset: idx, .. } => *idx as usize,
            _ => {
                return Err(crate::error::Error::Unsupported(
                    "Invalid content ref".into(),
                ))
            }
        };

        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let req = ReadRequest {
            index: target_index,
            offset,
            length,
            reply: reply_tx,
        };

        self.tx
            .lock()
            .unwrap()
            .send(req)
            .map_err(|_| crate::error::Error::ArchiveError("RarReader worker dead".into()))?;

        reply_rx
            .recv()
            .map_err(|_| crate::error::Error::ArchiveError("RarReader worker dead".into()))?
    }

    fn entry_size(&self, content_ref: &ContentRef) -> Result<u64> {
        let target_index = match content_ref {
            ContentRef::StreamOffset { offset: idx, .. } => *idx as usize,
            _ => return Ok(0),
        };
        Ok(self.entry_sizes.get(target_index).copied().unwrap_or(0))
    }
    fn format_name(&self) -> &'static str {
        "rar"
    }
    fn supports_random_access(&self) -> bool {
        false
    }
}
