use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use compress_tools::{ArchiveContents, ArchiveIteratorBuilder};

use crate::archive::{ArchiveEntry, ArchiveReader, ContentRef, EntryType};
use crate::error::Error;

/// Libarchivereader struct.
pub struct LibArchiveReader {
    file_path: PathBuf,
}

impl LibArchiveReader {
    /// Function `new`.
    pub fn new(path: &Path) -> Result<Self, Error> {
        // Test open to ensure it exists
        File::open(path).map_err(Error::Io)?;
        Ok(Self {
            file_path: path.to_path_buf(),
        })
    }
}

impl ArchiveReader for LibArchiveReader {
    fn list_entries(&self) -> Result<Vec<ArchiveEntry>, Error> {
        let file = File::open(&self.file_path).map_err(Error::Io)?;
        let mut iter = ArchiveIteratorBuilder::new(file)
            .build()
            .map_err(|e| Error::Archive {
                format: "libarchive".into(),
                message: format!("Failed to create libarchive iterator: {:?}", e),
                source: None,
            })?;

        let mut entries = Vec::new();
        for content in &mut iter {
            match content {
                ArchiveContents::StartOfEntry(name, stat) => {
                    let entry_type = if (stat.st_mode & 0o170000) == 0o040000 {
                        EntryType::Directory
                    } else {
                        EntryType::RegularFile
                    };

                    let mtime = UNIX_EPOCH + Duration::from_secs(stat.st_mtime as u64);

                    entries.push(ArchiveEntry {
                        path: PathBuf::from(&name),
                        entry_type,
                        size: stat.st_size as u64,
                        mtime,
                        permissions: (stat.st_mode as u16) & 0o777,
                        uid: stat.st_uid,
                        gid: stat.st_gid,
                        // Libarchive streams the data sequentially. We encode the filename
                        // inside the ContentRef to search for it during read_content.
                        content_ref: ContentRef::Path(name),
                        link_target: None,
                        hardlink_target: None,
                    });
                }
                ArchiveContents::DataChunk(_) => {}
                ArchiveContents::EndOfEntry => {}
                ArchiveContents::Err(e) => {
                    return Err(Error::Archive {
                        format: "libarchive".into(),
                        message: format!("Archive iteration error: {:?}", e),
                        source: None,
                    });
                }
            }
        }

        // Iterator is automatically dropped and freed.
        Ok(entries)
    }

    fn read_content(
        &self,
        content_ref: &ContentRef,
        offset: u64,
        length: u64,
    ) -> Result<Vec<u8>, Error> {
        let ContentRef::Path(target_name) = content_ref else {
            return Err(Error::Unsupported(
                "Invalid ContentRef for LibArchive".into(),
            ));
        };

        let file = File::open(&self.file_path).map_err(Error::Io)?;
        let mut iter = ArchiveIteratorBuilder::new(file)
            .build()
            .map_err(|e| Error::Archive {
                format: "libarchive".into(),
                message: format!("Failed to create libarchive iterator: {:?}", e),
                source: None,
            })?;

        let mut current_name = String::new();
        let mut found = false;
        let mut data = Vec::new();
        let mut current_offset: u64 = 0;

        for content in &mut iter {
            match content {
                ArchiveContents::StartOfEntry(name, _) => {
                    current_name = name.clone();
                    if &current_name == target_name {
                        found = true;
                    }
                }
                ArchiveContents::DataChunk(chunk) => {
                    if found {
                        // Calculate overlap with requested range
                        let chunk_start = current_offset;
                        let chunk_end = current_offset + chunk.len() as u64;
                        let req_start = offset;
                        let req_end = offset + length;

                        if chunk_end > req_start && chunk_start < req_end {
                            // There is an overlap
                            let start_idx = if req_start > chunk_start {
                                (req_start - chunk_start) as usize
                            } else {
                                0
                            };

                            let end_idx = if req_end < chunk_end {
                                (req_end - chunk_start) as usize
                            } else {
                                chunk.len()
                            };

                            data.extend_from_slice(&chunk[start_idx..end_idx]);
                        }
                        current_offset += chunk.len() as u64;

                        // Early exit if we have read enough
                        if current_offset >= req_end {
                            break;
                        }
                    }
                }
                ArchiveContents::EndOfEntry => {
                    if found {
                        break;
                    }
                }
                ArchiveContents::Err(e) => {
                    if found {
                        return Err(Error::Archive {
                            format: "libarchive".into(),
                            message: format!("Archive read error: {:?}", e),
                            source: None,
                        });
                    }
                }
            }
        }

        if !found {
            return Err(Error::Unsupported(format!(
                "File {} not found in archive",
                target_name
            )));
        }

        Ok(data)
    }

    fn entry_size(&self, _content_ref: &ContentRef) -> Result<u64, Error> {
        // Size is provided in metadata during list_entries, so this method
        // isn't strictly necessary to parse the archive again if the inode table
        // caches sizes correctly. However, we'll return 0 or an error here to
        // signify that size should be fetched from the InodeTable.
        Err(Error::Unsupported(
            "entry_size is deferred to cached metadata".into(),
        ))
    }

    fn format_name(&self) -> &'static str {
        "LibArchive (compress-tools)"
    }

    fn supports_random_access(&self) -> bool {
        false // Requires scanning the entire archive up to the entry sequentially
    }
}
