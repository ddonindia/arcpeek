use std::path::PathBuf;

/// Runtime configuration for an arcpeek mount.
#[derive(Debug, Clone)]
pub struct Config {
    /// Path to the archive file.
    pub archive_path: PathBuf,

    /// Mountpoint directory (must exist).
    pub mountpoint: PathBuf,

    /// FUSE mount options.
    pub fuse: FuseConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            archive_path: PathBuf::new(),
            mountpoint: PathBuf::new(),
            fuse: FuseConfig::default(),
        }
    }
}

#[derive(Debug, Clone)]
/// Fuseconfig struct.
pub struct FuseConfig {
    /// Allow other users to access the mount (requires user_allow_other in /etc/fuse.conf).
    pub allow_other: bool,

    /// Allow root to access the mount.
    pub allow_root: bool,

    /// Mount as read-only (always true for phase 1).
    pub read_only: bool,

    /// Maximum number of FUSE worker threads.
    pub max_threads: usize,
}

impl Default for FuseConfig {
    fn default() -> Self {
        Self {
            allow_other: false,
            allow_root: false,
            read_only: true,
            max_threads: 4, // Reasonable default for phase 1
        }
    }
}
