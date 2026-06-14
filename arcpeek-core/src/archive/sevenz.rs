use super::{ArchiveEntry, ArchiveReader};
use crate::error::Result;
use crate::vfs::entry::EntryType;
use crate::vfs::inode::ContentRef;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

/// Sevenzreader struct.
pub struct SevenZReader {
    path: PathBuf,
}

impl SevenZReader {
    /// Function `new`.
    pub fn new(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
        }
    }
}

impl ArchiveReader for SevenZReader {
    fn list_entries(&self) -> Result<Vec<ArchiveEntry>> {
        let mut file = std::fs::File::open(&self.path)?;
        let archive = sevenz_rust::Archive::read(&mut file, Default::default(), &[])
            .map_err(|e| crate::error::Error::ArchiveError(e.to_string()))?;

        let mut entries = Vec::new();

        for (i, folder_file) in archive.files.iter().enumerate() {
            let path = PathBuf::from(folder_file.name());

            let entry_type = if folder_file.is_directory() {
                EntryType::Directory
            } else {
                EntryType::RegularFile
            };

            let size = folder_file.size();

            let mtime_sec = 0; // We'll just fallback to 0 instead of dealing with nt_time parsing
            let mtime = UNIX_EPOCH + Duration::from_secs(mtime_sec);

            let permissions = if entry_type == EntryType::Directory {
                0o755
            } else {
                0o644
            };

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
                    compressed_size: 0,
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

        let file = std::fs::File::open(&self.path)?;
        let file_len = file.metadata()?.len();

        let mut archive =
            sevenz_rust::SevenZReader::new(file, file_len, sevenz_rust::Password::empty())
                .map_err(|e| crate::error::Error::ArchiveError(e.to_string()))?;

        let mut decompressed = Vec::new();
        let mut current_idx = 0;

        archive
            .for_each_entries(|entry, reader| {
                if current_idx == index {
                    if entry.has_stream() && entry.size() > 0 {
                        decompressed.reserve_exact(entry.size() as usize);
                        std::io::Read::read_to_end(reader, &mut decompressed)
                            .map_err(sevenz_rust::Error::io)?;
                    }
                    current_idx += 1;
                    Ok(false) // Stop iteration
                } else {
                    current_idx += 1;
                    Ok(true) // Continue iteration
                }
            })
            .map_err(|e| crate::error::Error::ArchiveError(e.to_string()))?;

        let start = offset as usize;
        let end = (offset + length) as usize;

        if start >= decompressed.len() {
            return Ok(Vec::new());
        }

        let end = std::cmp::min(end, decompressed.len());
        Ok(decompressed[start..end].to_vec())
    }

    fn entry_size(&self, _content_ref: &ContentRef) -> Result<u64> {
        Ok(0)
    }

    fn format_name(&self) -> &'static str {
        "7z"
    }

    fn supports_random_access(&self) -> bool {
        false
    }
}
