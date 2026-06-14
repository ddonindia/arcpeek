use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use gpt_disk_io::BlockIoAdapter;
use gpt_disk_types::BlockSize;
use iso9660::directory::iterator::DirectoryIterator;

use crate::archive::{ArchiveEntry, ArchiveReader, ContentRef, EntryType};
use crate::error::Error;

/// Isoreader struct.
pub struct IsoReader {
    file_path: PathBuf,
}

impl IsoReader {
    /// Function `new`.
    pub fn new(path: &Path) -> Result<Self, Error> {
        // Just verify the file can be opened and mounted as ISO
        let file = File::open(path).map_err(Error::Io)?;
        let mut adapter = BlockIoAdapter::new(file, BlockSize::new(2048).unwrap());
        iso9660::mount(&mut adapter, 0).map_err(|e| Error::Archive {
            format: "iso9660".into(),
            message: format!("Failed to mount ISO: {:?}", e),
            source: None,
        })?;

        Ok(Self {
            file_path: path.to_path_buf(),
        })
    }

    fn walk_directory(
        &self,
        adapter: &mut BlockIoAdapter<File>,
        lba: u32,
        len: u32,
        current_path: &Path,
        entries: &mut Vec<ArchiveEntry>,
    ) -> Result<(), Error> {
        let mut subdirs = Vec::new();

        let mut iter = DirectoryIterator::new(adapter, lba, len);
        for res in iter.by_ref() {
            let entry = res.map_err(|e| Error::Archive {
                format: "iso9660".into(),
                message: format!("Directory iteration error: {:?}", e),
                source: None,
            })?;

            // Skip current and parent dir markers
            if entry.name == "."
                || entry.name == ".."
                || entry.name == "\x00"
                || entry.name == "\x01"
            {
                continue;
            }

            let file_path = current_path.join(&entry.name);
            let is_dir = entry.flags.directory;

            entries.push(ArchiveEntry {
                path: file_path.clone(),
                entry_type: if is_dir {
                    EntryType::Directory
                } else {
                    EntryType::RegularFile
                },
                size: entry.size,
                mtime: SystemTime::now(),
                permissions: if is_dir { 0o755 } else { 0o644 },
                uid: 0,
                gid: 0,
                content_ref: ContentRef::StreamOffset {
                    offset: (entry.extent_lba as u64) * 2048,
                    compressed_size: entry.data_length as u64,
                },
                link_target: None,
                hardlink_target: None,
            });

            if is_dir {
                subdirs.push((entry.extent_lba, entry.data_length, file_path));
            }
        }

        // Drop iter so we can borrow adapter again
        drop(iter);

        for (sub_lba, sub_len, sub_path) in subdirs {
            self.walk_directory(adapter, sub_lba, sub_len, &sub_path, entries)?;
        }

        Ok(())
    }
}

impl ArchiveReader for IsoReader {
    fn list_entries(&self) -> Result<Vec<ArchiveEntry>, Error> {
        let file = File::open(&self.file_path).map_err(Error::Io)?;
        let mut adapter = BlockIoAdapter::new(file, BlockSize::new(2048).unwrap());

        let vol_info = iso9660::mount(&mut adapter, 0).map_err(|e| Error::Archive {
            format: "iso9660".into(),
            message: format!("Failed to mount ISO: {:?}", e),
            source: None,
        })?;

        let mut entries = Vec::new();
        self.walk_directory(
            &mut adapter,
            vol_info.root_extent_lba,
            vol_info.root_extent_len,
            Path::new(""),
            &mut entries,
        )?;

        Ok(entries)
    }

    fn read_content(
        &self,
        content_ref: &ContentRef,
        offset: u64,
        length: u64,
    ) -> Result<Vec<u8>, Error> {
        let ContentRef::StreamOffset {
            offset: entry_offset,
            compressed_size: entry_length,
        } = content_ref
        else {
            return Err(Error::Unsupported("Invalid ContentRef for ISO".into()));
        };

        let file = File::open(&self.file_path)?;

        let read_offset = entry_offset + offset;
        let read_len = std::cmp::min(length, entry_length.saturating_sub(offset));

        let mut buf = vec![0; read_len as usize];
        file.read_exact_at(&mut buf, read_offset)
            .map_err(Error::Io)?;

        Ok(buf)
    }

    fn entry_size(&self, content_ref: &ContentRef) -> Result<u64, Error> {
        if let ContentRef::StreamOffset {
            compressed_size, ..
        } = content_ref
        {
            Ok(*compressed_size)
        } else {
            Err(Error::Unsupported("Invalid ContentRef for ISO".into()))
        }
    }

    fn format_name(&self) -> &'static str {
        "ISO 9660"
    }

    fn supports_random_access(&self) -> bool {
        true
    }
}
