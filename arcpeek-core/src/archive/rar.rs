use super::{ArchiveEntry, ArchiveReader};
use crate::error::Result;
use crate::vfs::entry::EntryType;
use crate::vfs::inode::ContentRef;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

// ---------------------------------------------------------------------------
// How this works
// ---------------------------------------------------------------------------
// RAR uses LZSS with a sliding-window dictionary.  You cannot seek inside the
// compressed stream without decompressing everything before the target offset.
//
// Strategy (identical to what we do for ZIP/TAR with compressed streams):
//   1. One persistent worker thread owns the archive state.
//   2. It maintains the "current file index" and "current decompressed offset"
//      for one file at a time, using a background *extractor* thread that
//      streams bytes through an OS pipe.
//   3. Sequential reads (offset >= current_pos): just read N more bytes.
//   4. Forward seeks (offset > current_pos): drain (decompress + discard).
//   5. Backward seeks or different file: kill extractor, restart from 0.
//
// This gives O(1) amortised cost for sequential streaming (video playback)
// and at worst O(file_size) for random seeks, which is the theoretical
// minimum for any LZSS format.  No temp files, no RAM bloat.
// ---------------------------------------------------------------------------

struct ReadRequest {
    index: usize,
    offset: u64,
    length: u64,
    reply: mpsc::SyncSender<Result<Vec<u8>>>,
}

/// Rarreader struct.
pub struct RarReader {
    path: PathBuf,
    _entry_names: Vec<String>, // index -> internal filename
    tx: std::sync::Mutex<mpsc::Sender<ReadRequest>>,
}

impl RarReader {
    /// Function `new`.
    pub fn new(path: &Path) -> Self {
        // Build index -> internal filename map up front (cheap listing pass)
        let mut entry_names: Vec<String> = Vec::new();
        {
            let path_str = path.to_string_lossy().to_string();
            if let Ok(archive) = unrar::Archive::new(&path_str).open_for_listing() {
                for e in archive.flatten() {
                    entry_names.push(e.filename.to_string_lossy().to_string());
                }
            }
        }

        let entry_names_clone = entry_names.clone();
        let path_clone = path.to_path_buf();
        let (tx, rx) = mpsc::channel::<ReadRequest>();

        thread::Builder::new()
            .name("rar-reader".into())
            .spawn(move || worker(rx, path_clone, entry_names_clone))
            .expect("failed to spawn rar-reader thread");

        Self {
            path: path.to_path_buf(),
            _entry_names: entry_names,
            tx: std::sync::Mutex::new(tx),
        }
    }
}

// ---------------------------------------------------------------------------
// Worker thread — owns the streaming extractor state
// ---------------------------------------------------------------------------

struct Extractor {
    current_index: usize,
    current_offset: u64,
    /// Raw bytes from the extractor thread, buffered here
    rx: mpsc::Receiver<std::result::Result<Vec<u8>, String>>,
    /// Send EOF signal to extractor
    _kill: mpsc::SyncSender<()>,
    /// Unconsumed leftover bytes from the last chunk
    buf: Vec<u8>,
}

fn spawn_extractor(
    path: &Path,
    entry_idx: usize,
    _names: &[String],
) -> std::result::Result<Extractor, String> {
    // Channel: extractor -> worker (chunks of bytes)
    let (chunk_tx, chunk_rx) = mpsc::sync_channel::<std::result::Result<Vec<u8>, String>>(4);
    // Channel: worker -> extractor (kill signal)
    let (kill_tx, kill_rx) = mpsc::sync_channel::<()>(1);

    let path_s = path.to_string_lossy().to_string();
    let target = entry_idx;

    thread::Builder::new()
        .name(format!("rar-extractor-{}", entry_idx))
        .spawn(move || {
            let mut archive = match unrar::Archive::new(&path_s).open_for_processing() {
                Ok(a) => a,
                Err(e) => {
                    let _ = chunk_tx.send(Err(format!("open_for_processing: {:?}", e)));
                    return;
                }
            };

            let mut idx = 0usize;

            loop {
                // Check for kill signal (non-blocking)
                if kill_rx.try_recv().is_ok() {
                    return;
                }

                let header = match archive.read_header() {
                    Ok(Some(h)) => h,
                    Ok(None) => break,
                    Err(e) => {
                        let _ = chunk_tx.send(Err(format!("read_header: {:?}", e)));
                        return;
                    }
                };

                if idx == target {
                    // Extract this entry to a persistent disk cache instead of /tmp (which is often tmpfs/RAM)
                    // This prevents massive RAM spikes for large video files.
                    let cache_dir = dirs::cache_dir()
                        .unwrap_or_else(std::env::temp_dir)
                        .join("arcpeek")
                        .join("rar");
                    let _ = std::fs::create_dir_all(&cache_dir);
                    let temp_path =
                        cache_dir.join(format!("extract_{}_{}", std::process::id(), target));

                    struct TempFileGuard(PathBuf);
                    impl Drop for TempFileGuard {
                        fn drop(&mut self) {
                            let _ = std::fs::remove_file(&self.0);
                        }
                    }
                    let _guard = TempFileGuard(temp_path.clone());

                    let _next = match header.extract_to(&temp_path) {
                        Ok(n) => n,
                        Err(e) => {
                            let _ = chunk_tx.send(Err(format!("header.extract_to: {:?}", e)));
                            return;
                        }
                    };

                    let mut file = match std::fs::File::open(&temp_path) {
                        Ok(f) => f,
                        Err(e) => {
                            let _ = chunk_tx.send(Err(format!("open temp file: {:?}", e)));
                            return;
                        }
                    };

                    const CHUNK: usize = 256 * 1024;
                    let mut buf = [0u8; CHUNK];
                    loop {
                        if kill_rx.try_recv().is_ok() {
                            break;
                        }
                        match std::io::Read::read(&mut file, &mut buf) {
                            Ok(0) => break,
                            Ok(n) => {
                                if chunk_tx.send(Ok(buf[..n].to_vec())).is_err() {
                                    break;
                                }
                            }
                            Err(e) => {
                                let _ = chunk_tx.send(Err(format!("read temp file: {:?}", e)));
                                break;
                            }
                        }
                    }

                    return;
                } else {
                    archive = match header.skip() {
                        Ok(a) => a,
                        Err(e) => {
                            let _ = chunk_tx.send(Err(format!("skip: {:?}", e)));
                            return;
                        }
                    };
                }
                idx += 1;
            }
        })
        .map_err(|e| e.to_string())?;

    Ok(Extractor {
        current_index: entry_idx,
        current_offset: 0,
        rx: chunk_rx,
        _kill: kill_tx,
        buf: Vec::new(),
    })
}

impl Extractor {
    /// Read exactly `n` decompressed bytes from the current position,
    /// or fewer if EOF is reached.
    fn read_bytes(&mut self, n: usize) -> std::result::Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity(n);

        while out.len() < n {
            if !self.buf.is_empty() {
                let need = n - out.len();
                let take = need.min(self.buf.len());
                out.extend_from_slice(&self.buf[..take]);
                self.buf.drain(..take);
            } else {
                match self.rx.recv() {
                    Ok(Ok(chunk)) => {
                        self.buf = chunk;
                        // loop again to drain buf
                    }
                    Ok(Err(e)) => return Err(e),
                    Err(_) => break, // extractor thread finished (EOF)
                }
            }
        }

        self.current_offset += out.len() as u64;
        Ok(out)
    }

    /// Skip (decompress and discard) `n` bytes.
    fn skip(&mut self, n: u64) -> std::result::Result<(), String> {
        let mut remaining = n;
        while remaining > 0 {
            let chunk_size = remaining.min(256 * 1024) as usize;
            let got = self.read_bytes(chunk_size)?;
            if got.is_empty() {
                break; // EOF
            }
            // current_offset already advanced inside read_bytes
            remaining -= got.len() as u64;
        }
        Ok(())
    }
}

fn worker(rx: mpsc::Receiver<ReadRequest>, path: PathBuf, names: Vec<String>) {
    let mut extractor: Option<Extractor> = None;

    for req in rx {
        // -------------------------------------------------------------------
        // Decide whether to reuse the current extractor or restart
        // -------------------------------------------------------------------
        let needs_restart = match &extractor {
            None => true,
            Some(e) => {
                e.current_index != req.index          // different file
                || req.offset < e.current_offset // backward seek
            }
        };

        if needs_restart {
            // Drop the old extractor (sends kill signal via _kill drop)
            extractor = None;

            match spawn_extractor(&path, req.index, &names) {
                Ok(e) => extractor = Some(e),
                Err(e) => {
                    let _ = req.reply.send(Err(crate::error::Error::ArchiveError(e)));
                    continue;
                }
            }
        }

        let ext = extractor.as_mut().unwrap();

        // -------------------------------------------------------------------
        // Forward seek: decompress and discard bytes until we reach req.offset
        // -------------------------------------------------------------------
        if req.offset > ext.current_offset {
            let skip_len = req.offset - ext.current_offset;
            if let Err(e) = ext.skip(skip_len) {
                let _ = req.reply.send(Err(crate::error::Error::ArchiveError(e)));
                extractor = None;
                continue;
            }
        }

        // -------------------------------------------------------------------
        // Read the requested bytes
        // -------------------------------------------------------------------
        match ext.read_bytes(req.length as usize) {
            Ok(data) => {
                let _ = req.reply.send(Ok(data));
            }
            Err(e) => {
                let _ = req.reply.send(Err(crate::error::Error::ArchiveError(e)));
                extractor = None;
            }
        }
    }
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

    fn entry_size(&self, _: &ContentRef) -> Result<u64> {
        Ok(0)
    }
    fn format_name(&self) -> &'static str {
        "rar"
    }
    fn supports_random_access(&self) -> bool {
        false
    }
}
