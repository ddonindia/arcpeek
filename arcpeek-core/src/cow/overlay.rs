use crate::archive::ArchiveReader;
use crate::error::Result;
use crate::vfs::inode::ContentRef;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

/// Cowoverlay struct.
pub struct CowOverlay {
    base_dir: PathBuf,
}

impl CowOverlay {
    /// Function `new`.
    pub fn new(hash: &str) -> Result<Self> {
        let mut base_dir = dirs::cache_dir().unwrap_or_else(|| PathBuf::from("/tmp"));
        base_dir.push("arcpeek");
        base_dir.push("overlays");
        base_dir.push(hash);

        if !base_dir.exists() {
            fs::create_dir_all(&base_dir)?;
        }

        Ok(Self { base_dir })
    }

    /// Function `get_host_path`.
    pub fn get_host_path(&self, ino: u64) -> PathBuf {
        self.base_dir.join(ino.to_string())
    }

    /// Function `get_whiteout_path`.
    pub fn get_whiteout_path(&self, ino: u64) -> PathBuf {
        self.base_dir.join(format!(".wh.{}", ino))
    }

    /// Function `is_whiteout`.
    pub fn is_whiteout(&self, ino: u64) -> bool {
        self.get_whiteout_path(ino).exists()
    }

    /// Function `create_whiteout`.
    pub fn create_whiteout(&self, ino: u64) -> Result<()> {
        let path = self.get_whiteout_path(ino);
        fs::File::create(path)?;
        // Also remove the overlay file if it exists
        let host_path = self.get_host_path(ino);
        if host_path.exists() {
            let _ = fs::remove_file(host_path);
        }
        Ok(())
    }

    /// Function `clear_whiteout`.
    pub fn clear_whiteout(&self, ino: u64) -> Result<()> {
        let path = self.get_whiteout_path(ino);
        if path.exists() {
            fs::remove_file(path)?;
        }
        Ok(())
    }

    /// Function `copy_up`.
    pub fn copy_up(
        &self,
        reader: &dyn ArchiveReader,
        content_ref: &ContentRef,
        ino: u64,
        size: u64,
    ) -> Result<PathBuf> {
        let host_path = self.get_host_path(ino);
        if host_path.exists() {
            return Ok(host_path);
        }

        let mut file = fs::File::create(&host_path)?;
        let chunk_size = 1024 * 1024; // 1MB chunks
        let mut offset = 0;

        while offset < size {
            let read_size = std::cmp::min(chunk_size, size - offset);
            let data = reader.read_content(content_ref, offset, read_size)?;
            file.write_all(&data)?;
            offset += read_size;
        }

        Ok(host_path)
    }

    /// Function `write`.
    pub fn write(&self, ino: u64, offset: u64, data: &[u8]) -> Result<usize> {
        let host_path = self.get_host_path(ino);

        let file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&host_path)?;

        use std::os::unix::fs::FileExt;
        file.write_at(data, offset)?;

        Ok(data.len())
    }

    /// Function `read`.
    pub fn read(&self, ino: u64, offset: u64, size: u32) -> Result<Vec<u8>> {
        let host_path = self.get_host_path(ino);
        let file = fs::File::open(&host_path)?;

        use std::os::unix::fs::FileExt;
        let mut buf = vec![0; size as usize];
        let bytes_read = file.read_at(&mut buf, offset)?;
        buf.truncate(bytes_read);
        Ok(buf)
    }
}
