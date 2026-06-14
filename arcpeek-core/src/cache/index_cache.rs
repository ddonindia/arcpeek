use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use serde::{Deserialize, Serialize};
use crate::vfs::entry::ArchiveEntry;
use crate::error::Error;

#[derive(Serialize, Deserialize)]
struct IndexHeader {
    archive_path: String,
    archive_size: u64,
    archive_mtime_secs: u64,
}

pub struct IndexCache {
    cache_dir: PathBuf,
}

impl IndexCache {
    pub fn new(cache_dir: Option<PathBuf>) -> Self {
        let dir = cache_dir.unwrap_or_else(|| {
            let mut path = dirs::cache_dir().unwrap_or_else(|| PathBuf::from("/tmp"));
            path.push("arcpeek");
            path
        });
        
        let _ = std::fs::create_dir_all(&dir);
        Self { cache_dir: dir }
    }

    fn get_cache_path(&self, archive_path: &Path) -> PathBuf {
        use std::hash::{Hash, Hasher};
        use std::collections::hash_map::DefaultHasher;
        
        let mut hasher = DefaultHasher::new();
        archive_path.hash(&mut hasher);
        let hash = hasher.finish();
        
        let file_name = format!("{:x}.arcpeek-index", hash);
        self.cache_dir.join(file_name)
    }

    pub fn load_index(&self, archive_path: &Path) -> Result<Option<Vec<ArchiveEntry>>, Error> {
        let cache_path = self.get_cache_path(archive_path);
        
        if !cache_path.exists() {
            return Ok(None);
        }

        let mut file = match File::open(&cache_path) {
            Ok(f) => f,
            Err(_) => return Ok(None),
        };

        // Get archive current metadata to validate cache
        let archive_meta = std::fs::metadata(archive_path).map_err(|e| Error::Io(e))?;
        let archive_size = archive_meta.len();
        let archive_mtime = archive_meta.modified()
            .unwrap_or(std::time::UNIX_EPOCH)
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        // Read header
        let mut data = Vec::new();
        if file.read_to_end(&mut data).is_err() {
            return Ok(None);
        }

        if let Ok(value_deserialized) = <serde_wincode::SerdeCompat<(IndexHeader, Vec<ArchiveEntry>)> as wincode::Deserialize>::deserialize(&data) {
            let (header, entries_data) = value_deserialized;
            if header.archive_size == archive_size && header.archive_mtime_secs == archive_mtime {
                return Ok(Some(entries_data));
            }
        }
        
        Ok(None)
    }

    pub fn save_index(&self, archive_path: &Path, entries: &[ArchiveEntry]) -> Result<(), Error> {
        let cache_path = self.get_cache_path(archive_path);
        
        let archive_meta = std::fs::metadata(archive_path).map_err(|e| Error::Io(e))?;
        let archive_size = archive_meta.len();
        let archive_mtime = archive_meta.modified()
            .unwrap_or(std::time::UNIX_EPOCH)
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        let header = IndexHeader {
            archive_path: archive_path.to_string_lossy().into_owned(),
            archive_size,
            archive_mtime_secs: archive_mtime,
        };

        let data = <serde_wincode::SerdeCompat<(IndexHeader, Vec<ArchiveEntry>)> as wincode::Serialize>::serialize(&(header, entries.to_vec()))
            .map_err(|e| Error::Unsupported(format!("Serialization failed: {}", e)))?;

        let mut file = File::create(&cache_path).map_err(|e| Error::Io(e))?;
        file.write_all(&data).map_err(|e| Error::Io(e))?;

        Ok(())
    }
}
