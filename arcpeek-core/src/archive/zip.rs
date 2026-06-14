use super::{ArchiveEntry, ArchiveReader};
use crate::error::Result;
use crate::vfs::entry::EntryType;
use crate::vfs::inode::ContentRef;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, UNIX_EPOCH};
use zip::ZipArchive;

struct Request {
    index: usize,
    offset: u64,
    length: u64,
    reply: mpsc::Sender<Result<Vec<u8>>>,
}

/// Zipreader struct.
pub struct ZipReader {
    path: PathBuf,
    tx: std::sync::Mutex<mpsc::Sender<Request>>,
}

impl ZipReader {
    /// Function `new`.
    pub fn new(path: &Path) -> Self {
        let (tx, rx) = mpsc::channel::<Request>();
        let path_clone = path.to_path_buf();

        thread::spawn(move || {
            let file = match File::open(&path_clone) {
                Ok(f) => f,
                Err(e) => {
                    tracing::error!("ZipReader thread failed to open file: {}", e);
                    return;
                }
            };

            let mut archive = match ZipArchive::new(file)
                .map_err(|e| crate::error::Error::ArchiveError(e.to_string()))
            {
                Ok(a) => a,
                Err(e) => {
                    tracing::error!("ZipReader thread failed to read archive: {:?}", e);
                    return;
                }
            };

            let mut pending_req: Option<Request> = None;

            loop {
                // Outer loop: Get request and open a new ZipFile
                let mut req = if let Some(r) = pending_req.take() {
                    r
                } else {
                    match rx.recv() {
                        Ok(r) => r,
                        Err(_) => break, // Channel closed, terminate thread
                    }
                };

                let current_index = req.index;
                let mut zip_file = match archive
                    .by_index(current_index)
                    .map_err(|e| crate::error::Error::ArchiveError(e.to_string()))
                {
                    Ok(f) => f,
                    Err(e) => {
                        let _ = req.reply.send(Err(e));
                        continue;
                    }
                };
                let mut current_offset: u64 = 0;

                // Inner loop: process sequential reads for the SAME ZipFile
                loop {
                    // If request is for a different file, or it's a backward seek, break and re-open
                    if req.index != current_index || req.offset < current_offset {
                        pending_req = Some(req);
                        break;
                    }

                    // Fast-forward seek if needed
                    if req.offset > current_offset {
                        let skip_len = req.offset - current_offset;
                        if let Err(e) = std::io::copy(
                            &mut zip_file.by_ref().take(skip_len),
                            &mut std::io::sink(),
                        ) {
                            let _ = req.reply.send(Err(crate::error::Error::Io(e)));
                            break;
                        }
                        current_offset = req.offset;
                    }

                    // Fulfill the read request
                    let mut data = vec![0; req.length as usize];
                    let mut total_read = 0;
                    let mut read_err = None;
                    while total_read < req.length as usize {
                        match zip_file.read(&mut data[total_read..]) {
                            Ok(0) => break,
                            Ok(n) => total_read += n,
                            Err(e) => {
                                read_err = Some(e);
                                break;
                            }
                        }
                    }

                    if let Some(e) = read_err {
                        let _ = req.reply.send(Err(crate::error::Error::Io(e)));
                        break;
                    } else {
                        data.truncate(total_read);
                        current_offset += total_read as u64;
                        let _ = req.reply.send(Ok(data));
                    }

                    // Wait for the next request
                    match rx.recv() {
                        Ok(r) => req = r,
                        Err(_) => return, // Channel closed, terminate thread
                    }
                }
            }
        });

        Self {
            path: path.to_path_buf(),
            tx: std::sync::Mutex::new(tx),
        }
    }
}

impl ArchiveReader for ZipReader {
    fn list_entries(&self) -> Result<Vec<ArchiveEntry>> {
        let file = File::open(&self.path)?;
        let mut archive =
            ZipArchive::new(file).map_err(|e| crate::error::Error::ArchiveError(e.to_string()))?;

        let mut entries = Vec::new();

        for i in 0..archive.len() {
            let file = archive
                .by_index(i)
                .map_err(|e| crate::error::Error::ArchiveError(e.to_string()))?;
            let path = file.enclosed_name().unwrap_or_else(|| PathBuf::from(""));

            let entry_type = if file.is_dir() {
                EntryType::Directory
            } else {
                EntryType::RegularFile
            };

            let size = file.size();
            let mtime_sec = file.last_modified().map(|_dt| 0).unwrap_or(0);
            let mtime = UNIX_EPOCH + Duration::from_secs(mtime_sec);
            let permissions = file
                .unix_mode()
                .unwrap_or(if entry_type == EntryType::Directory {
                    0o755
                } else {
                    0o644
                }) as u16;

            let offset = i as u64;

            entries.push(ArchiveEntry {
                path,
                entry_type,
                size,
                mtime,
                permissions,
                uid: unsafe { libc::getuid() as u32 },
                gid: unsafe { libc::getgid() as u32 },
                content_ref: ContentRef::StreamOffset {
                    offset,
                    compressed_size: file.compressed_size(),
                },
                link_target: None,
                hardlink_target: None,
            });
        }

        Ok(entries)
    }

    fn read_content(&self, content_ref: &ContentRef, offset: u64, length: u64) -> Result<Vec<u8>> {
        let index = match content_ref {
            ContentRef::StreamOffset {
                offset: index_val, ..
            } => *index_val as usize,
            _ => {
                return Err(crate::error::Error::Unsupported(
                    "Invalid content ref".into(),
                ))
            }
        };

        let (reply_tx, reply_rx) = mpsc::channel();
        let req = Request {
            index,
            offset,
            length,
            reply: reply_tx,
        };

        let tx = self.tx.lock().unwrap();
        tx.send(req)
            .map_err(|_| crate::error::Error::ArchiveError("ZipReader thread dead".into()))?;
        drop(tx);

        reply_rx
            .recv()
            .map_err(|_| crate::error::Error::ArchiveError("ZipReader thread dead".into()))?
    }

    fn entry_size(&self, _content_ref: &ContentRef) -> Result<u64> {
        Ok(0)
    }

    fn format_name(&self) -> &'static str {
        "zip"
    }

    fn supports_random_access(&self) -> bool {
        false
    }
}
