use std::ffi::OsString;
use std::path::PathBuf;
use std::time::SystemTime;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
/// Archiveentry struct.
pub struct ArchiveEntry {
    /// Full path within the archive (e.g., "src/main.rs").
    pub path: PathBuf,

    /// Entry type.
    pub entry_type: EntryType,

    /// Uncompressed size in bytes (0 for directories).
    pub size: u64,

    /// Modification time.
    pub mtime: SystemTime,

    /// POSIX permission bits (default: 0o644 for files, 0o755 for dirs).
    pub permissions: u16,

    /// Owner UID (default: mounting user's UID).
    pub uid: u32,

    /// Owner GID (default: mounting user's GID).
    pub gid: u32,

    /// Opaque content reference for the backend.
    pub content_ref: crate::vfs::inode::ContentRef,

    /// Symlink target (only for EntryType::Symlink).
    pub link_target: Option<OsString>,

    /// Hardlink target path (only for EntryType::Hardlink).
    pub hardlink_target: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
/// Entrytype enum.
pub enum EntryType {
    /// The `RegularFile` variant.
    RegularFile,
    /// The `Directory` variant.
    Directory,
    /// The `Symlink` variant.
    Symlink,
    /// The `Hardlink` variant.
    Hardlink,
    /// The `BlockDevice` variant.
    BlockDevice,
    /// The `CharDevice` variant.
    CharDevice,
    /// The `Fifo` variant.
    Fifo,
}

impl From<EntryType> for fuser::FileType {
    fn from(t: EntryType) -> fuser::FileType {
        match t {
            EntryType::RegularFile => fuser::FileType::RegularFile,
            EntryType::Directory => fuser::FileType::Directory,
            EntryType::Symlink => fuser::FileType::Symlink,
            EntryType::Hardlink => fuser::FileType::RegularFile, // Hardlinks act as regular files at FUSE layer
            EntryType::BlockDevice => fuser::FileType::BlockDevice,
            EntryType::CharDevice => fuser::FileType::CharDevice,
            EntryType::Fifo => fuser::FileType::NamedPipe,
        }
    }
}
