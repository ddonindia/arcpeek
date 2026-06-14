use super::{ArchiveEntry, ArchiveReader};
use crate::error::Result;
use crate::vfs::entry::EntryType;
use crate::vfs::inode::ContentRef;
use bzip2::read::BzDecoder;
use flate2::read::GzDecoder;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, UNIX_EPOCH};
use tar::Archive;
use xz2::read::XzDecoder;
use zstd::stream::read::Decoder as ZstdDecoder;

#[derive(Clone, Copy, PartialEq, Eq)]
/// Tarcompression enum.
pub enum TarCompression {
    /// The `None` variant.
    None,
    /// The `Gzip` variant.
    Gzip,
    /// The `Bzip2` variant.
    Bzip2,
    /// The `Xz` variant.
    Xz,
    /// The `Zstd` variant.
    Zstd,
}

struct Request {
    absolute_offset: u64,
    length: u64,
    reply: mpsc::Sender<Result<Vec<u8>>>,
}

/// Tarreader struct.
pub struct TarReader {
    path: PathBuf,
    compression: TarCompression,
    tx: Option<std::sync::Mutex<mpsc::Sender<Request>>>,
}

impl TarReader {
    /// Function `new`.
    pub fn new(path: &Path, compression: TarCompression) -> Self {
        let tx = if compression != TarCompression::None {
            let (tx, rx) = mpsc::channel::<Request>();
            let path_clone = path.to_path_buf();

            thread::spawn(move || {
                let open_reader = || -> Result<Box<dyn Read>> {
                    let file = File::open(&path_clone)?;
                    match compression {
                        TarCompression::None => unreachable!(),
                        TarCompression::Gzip => Ok(Box::new(GzDecoder::new(file))),
                        TarCompression::Bzip2 => Ok(Box::new(BzDecoder::new(file))),
                        TarCompression::Xz => Ok(Box::new(XzDecoder::new(file))),
                        TarCompression::Zstd => {
                            let decoder =
                                ZstdDecoder::new(file).map_err(crate::error::Error::Io)?;
                            Ok(Box::new(decoder))
                        }
                    }
                };

                let mut reader = match open_reader() {
                    Ok(r) => r,
                    Err(e) => {
                        tracing::error!("TarReader thread failed to open file: {}", e);
                        return;
                    }
                };

                let mut current_offset: u64 = 0;

                for req in rx {
                    if req.absolute_offset < current_offset {
                        // Backward seek, re-open
                        reader = match open_reader() {
                            Ok(r) => r,
                            Err(e) => {
                                let _ = req.reply.send(Err(e));
                                continue;
                            }
                        };
                        current_offset = 0;
                    }

                    if req.absolute_offset > current_offset {
                        let skip_len = req.absolute_offset - current_offset;
                        if let Err(e) =
                            std::io::copy(&mut reader.by_ref().take(skip_len), &mut std::io::sink())
                        {
                            let _ = req.reply.send(Err(crate::error::Error::Io(e)));
                            continue;
                        }
                        current_offset = req.absolute_offset;
                    }

                    let mut data = vec![0; req.length as usize];
                    match reader.read(&mut data) {
                        Ok(n) => {
                            data.truncate(n);
                            current_offset += n as u64;
                            let _ = req.reply.send(Ok(data));
                        }
                        Err(e) => {
                            let _ = req.reply.send(Err(crate::error::Error::Io(e)));
                        }
                    }
                }
            });
            Some(std::sync::Mutex::new(tx))
        } else {
            None
        };

        Self {
            path: path.to_path_buf(),
            compression,
            tx,
        }
    }

    fn open_archive(&self) -> Result<Box<dyn Read>> {
        let file = File::open(&self.path)?;
        match self.compression {
            TarCompression::None => Ok(Box::new(file)),
            TarCompression::Gzip => Ok(Box::new(GzDecoder::new(file))),
            TarCompression::Bzip2 => Ok(Box::new(BzDecoder::new(file))),
            TarCompression::Xz => Ok(Box::new(XzDecoder::new(file))),
            TarCompression::Zstd => {
                let decoder = ZstdDecoder::new(file)?;
                Ok(Box::new(decoder))
            }
        }
    }
}

impl ArchiveReader for TarReader {
    fn list_entries(&self) -> Result<Vec<ArchiveEntry>> {
        let reader = self.open_archive()?;
        let mut archive = Archive::new(reader);

        let mut entries = Vec::new();

        let entries_iter = match archive.entries() {
            Ok(iter) => iter,
            Err(e) => {
                tracing::warn!("Failed to read archive entries: {}", e);
                return Err(e.into());
            }
        };

        for entry_result in entries_iter {
            let entry = match entry_result {
                Ok(e) => e,
                Err(e) => {
                    tracing::warn!("Stopping archive iteration due to error (possibly incomplete/truncated): {}", e);
                    break;
                }
            };
            let header = entry.header();

            // We can also gracefully break if other header reads fail
            let path = match entry.path() {
                Ok(p) => p.into_owned(),
                Err(e) => {
                    tracing::warn!("Failed to read path, stopping: {}", e);
                    break;
                }
            };

            let entry_type = match header.entry_type() {
                tar::EntryType::Regular => EntryType::RegularFile,
                tar::EntryType::Directory => EntryType::Directory,
                tar::EntryType::Symlink => EntryType::Symlink,
                tar::EntryType::Link => EntryType::Hardlink,
                tar::EntryType::Block => EntryType::BlockDevice,
                tar::EntryType::Char => EntryType::CharDevice,
                tar::EntryType::Fifo => EntryType::Fifo,
                _ => EntryType::RegularFile,
            };

            let size = match header.size() {
                Ok(s) => s,
                Err(e) => {
                    tracing::warn!("Failed to read size, stopping: {}", e);
                    break;
                }
            };
            let mtime_sec = header.mtime().unwrap_or(0);
            let mtime = UNIX_EPOCH + Duration::from_secs(mtime_sec);
            let permissions = header
                .mode()
                .unwrap_or(if entry_type == EntryType::Directory {
                    0o755
                } else {
                    0o644
                }) as u16;
            let uid = header
                .uid()
                .unwrap_or_else(|_| unsafe { libc::getuid() as u64 }) as u32;
            let gid = header
                .gid()
                .unwrap_or_else(|_| unsafe { libc::getgid() as u64 }) as u32;

            let offset = entry.raw_file_position();

            let link_target = if entry_type == EntryType::Symlink {
                match header.link_name() {
                    Ok(Some(p)) => Some(p.into_owned().into_os_string()),
                    _ => None,
                }
            } else {
                None
            };

            let hardlink_target = if entry_type == EntryType::Hardlink {
                match header.link_name() {
                    Ok(Some(p)) => Some(p.into_owned()),
                    _ => None,
                }
            } else {
                None
            };

            entries.push(ArchiveEntry {
                path,
                entry_type,
                size,
                mtime,
                permissions,
                uid,
                gid,
                content_ref: ContentRef::StreamOffset {
                    offset,
                    compressed_size: 0,
                },
                link_target,
                hardlink_target,
            });
        }

        Ok(entries)
    }

    fn read_content(&self, content_ref: &ContentRef, offset: u64, length: u64) -> Result<Vec<u8>> {
        let target_offset = match content_ref {
            ContentRef::StreamOffset {
                offset: start_offset,
                ..
            } => *start_offset,
            _ => {
                return Err(crate::error::Error::Unsupported(
                    "Invalid content ref".into(),
                ))
            }
        };

        if let Some(tx) = &self.tx {
            let (reply_tx, reply_rx) = mpsc::channel();
            let req = Request {
                absolute_offset: target_offset + offset,
                length,
                reply: reply_tx,
            };

            let tx_guard = tx.lock().unwrap();
            tx_guard
                .send(req)
                .map_err(|_| crate::error::Error::ArchiveError("TarReader thread dead".into()))?;
            drop(tx_guard);

            reply_rx
                .recv()
                .map_err(|_| crate::error::Error::ArchiveError("TarReader thread dead".into()))?
        } else {
            let mut file = File::open(&self.path)?;
            file.seek(SeekFrom::Start(target_offset + offset))?;

            let mut data = vec![0; length as usize];
            let mut total_read = 0;
            while total_read < length as usize {
                let n = file.read(&mut data[total_read..])?;
                if n == 0 {
                    break;
                }
                total_read += n;
            }
            data.truncate(total_read);
            Ok(data)
        }
    }

    fn entry_size(&self, _content_ref: &ContentRef) -> Result<u64> {
        Ok(0)
    }

    fn format_name(&self) -> &'static str {
        match self.compression {
            TarCompression::None => "tar",
            TarCompression::Gzip => "tar.gz",
            TarCompression::Bzip2 => "tar.bz2",
            TarCompression::Xz => "tar.xz",
            TarCompression::Zstd => "tar.zst",
        }
    }

    fn supports_random_access(&self) -> bool {
        self.compression == TarCompression::None
    }
}
