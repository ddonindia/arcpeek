use std::path::PathBuf;

/// Top-level error type for arcpeek-core.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O error: {0}")]
    /// The `Io` variant.
    Io(#[from] std::io::Error),

    #[error("Archive error ({format}): {message}")]
    /// The `Archive` variant.
    Archive {
        /// The `format` field.
        format: String,
        /// The `message` field.
        message: String,
        #[source]
        /// The `source` field.
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },

    #[error("Archive error: {0}")]
    /// The `ArchiveError` variant.
    ArchiveError(String),

    #[error("Inode {ino} not found")]
    /// The `InodeNotFound` variant.
    InodeNotFound {
        /// The `ino` field.
        ino: u64,
    },

    #[error("Not a directory: inode {ino}")]
    /// The `NotADirectory` variant.
    NotADirectory {
        /// The `ino` field.
        ino: u64,
    },

    #[error("Not a file: inode {ino}")]
    /// The `NotAFile` variant.
    NotAFile {
        /// The `ino` field.
        ino: u64,
    },

    #[error("Entry not found: {path}")]
    /// The `EntryNotFound` variant.
    EntryNotFound {
        /// The `path` field.
        path: PathBuf,
    },

    #[error("Read-only filesystem")]
    /// The `ReadOnlyFilesystem` variant.
    ReadOnlyFilesystem,

    #[error("Operation not supported: {0}")]
    /// The `Unsupported` variant.
    Unsupported(String),

    #[error("Cache error: {0}")]
    /// The `Cache` variant.
    Cache(String),

    #[error("Configuration error: {0}")]
    /// The `Config` variant.
    Config(String),

    #[error("Corrupted archive: {0}")]
    /// The `Corrupted` variant.
    Corrupted(String),

    #[error("Permission denied")]
    /// The `PermissionDenied` variant.
    PermissionDenied,
}

impl From<&Error> for libc::c_int {
    fn from(e: &Error) -> libc::c_int {
        match e {
            Error::InodeNotFound { .. } | Error::EntryNotFound { .. } => libc::ENOENT,
            Error::NotADirectory { .. } => libc::ENOTDIR,
            Error::NotAFile { .. } => libc::EISDIR,
            Error::ReadOnlyFilesystem => libc::EROFS,
            Error::Unsupported(_) => libc::ENOSYS,
            Error::PermissionDenied => libc::EACCES,
            Error::Io(e) => e.raw_os_error().unwrap_or(libc::EIO),
            Error::Corrupted(_) | Error::Archive { .. } | Error::ArchiveError(_) => libc::EIO,
            Error::Cache(_) => libc::EIO,
            Error::Config(_) => libc::EINVAL,
        }
    }
}

/// Result type alias.
pub type Result<T> = std::result::Result<T, Error>;
