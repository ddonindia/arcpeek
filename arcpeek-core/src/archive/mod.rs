use crate::error::Result;
use crate::vfs::entry::{ArchiveEntry, EntryType};
use crate::vfs::inode::ContentRef;
use std::path::Path;

/// Module `iso`.
pub mod iso;
/// Module `rar`.
pub mod rar;
/// Module `sevenz`.
pub mod sevenz;
/// Module `tar`.
pub mod tar;
/// Module `zip`.
pub mod zip;

#[cfg(feature = "libarchive")]
/// Module `libarchive`.
pub mod libarchive;

/// Archivereader trait.
pub trait ArchiveReader: Send + Sync {
    /// Scan the archive and return a flat list of all entries with metadata.
    fn list_entries(&self) -> Result<Vec<ArchiveEntry>>;

    /// Read the decompressed content of a specific entry.
    fn read_content(&self, content_ref: &ContentRef, offset: u64, length: u64) -> Result<Vec<u8>>;

    /// Return the total uncompressed size of an entry without reading its data.
    fn entry_size(&self, content_ref: &ContentRef) -> Result<u64>;

    /// Return the archive format name (for logging/diagnostics).
    fn format_name(&self) -> &'static str;

    /// Check if this backend supports efficient random-access reads.
    fn supports_random_access(&self) -> bool;
}

/// Archiveformat enum.
pub enum ArchiveFormat {
    /// The `Tar` variant.
    Tar,
    /// The `TarGz` variant.
    TarGz,
    /// The `TarBz2` variant.
    TarBz2,
    /// The `TarXz` variant.
    TarXz,
    /// The `TarZst` variant.
    TarZst,
    /// The `Zip` variant.
    Zip,
    /// The `SevenZ` variant.
    SevenZ,
    /// The `Rar` variant.
    Rar,
    /// The `Iso9660` variant.
    Iso9660,
    /// The `Unsupported` variant.
    Unsupported(String),
}

/// Function `detect_format`.
pub fn detect_format(path: &Path) -> Result<ArchiveFormat> {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    if name.ends_with(".tar") {
        Ok(ArchiveFormat::Tar)
    } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        Ok(ArchiveFormat::TarGz)
    } else if name.ends_with(".tar.bz2") || name.ends_with(".tbz2") {
        Ok(ArchiveFormat::TarBz2)
    } else if name.ends_with(".tar.xz") || name.ends_with(".txz") {
        Ok(ArchiveFormat::TarXz)
    } else if name.ends_with(".tar.zst") {
        Ok(ArchiveFormat::TarZst)
    } else if name.ends_with(".zip") {
        Ok(ArchiveFormat::Zip)
    } else if name.ends_with(".7z") {
        Ok(ArchiveFormat::SevenZ)
    } else if name.ends_with(".rar") {
        Ok(ArchiveFormat::Rar)
    } else if name.ends_with(".iso") {
        Ok(ArchiveFormat::Iso9660)
    } else {
        Ok(ArchiveFormat::Unsupported(name))
    }
}

/// Function `create_reader`.
pub fn create_reader(path: &Path) -> Result<Box<dyn ArchiveReader>> {
    let format = detect_format(path)?;

    let reader: Box<dyn ArchiveReader> = match format {
        ArchiveFormat::Tar => Box::new(tar::TarReader::new(path, tar::TarCompression::None)),
        ArchiveFormat::TarGz => Box::new(tar::TarReader::new(path, tar::TarCompression::Gzip)),
        ArchiveFormat::TarBz2 => Box::new(tar::TarReader::new(path, tar::TarCompression::Bzip2)),
        ArchiveFormat::TarXz => Box::new(tar::TarReader::new(path, tar::TarCompression::Xz)),
        ArchiveFormat::TarZst => Box::new(tar::TarReader::new(path, tar::TarCompression::Zstd)),
        ArchiveFormat::Zip => Box::new(zip::ZipReader::new(path)),
        ArchiveFormat::SevenZ => Box::new(sevenz::SevenZReader::new(path)),
        ArchiveFormat::Rar => Box::new(rar::RarReader::new(path)),
        ArchiveFormat::Iso9660 => Box::new(iso::IsoReader::new(path)?),
        ArchiveFormat::Unsupported(_ext) => {
            #[cfg(feature = "libarchive")]
            {
                Box::new(crate::archive::libarchive::LibArchiveReader::new(path)?)
            }
            #[cfg(not(feature = "libarchive"))]
            {
                return Err(crate::error::Error::Unsupported(format!(
                    "Unsupported format: {} (libarchive fallback disabled)",
                    _ext
                )));
            }
        }
    };
    Ok(reader)
}
