use crate::archive::rar::RarReader;
use crate::archive::sevenz::SevenZReader;
use crate::archive::tar::{TarCompression, TarReader};
use crate::archive::zip::ZipReader;
use crate::archive::{detect_format, ArchiveFormat};
use crate::config::Config;
use crate::error::Result;
use crate::fuse::filesystem::ArcPeekFs;
use crate::vfs::tree::build_inode_tree;
use fuser::MountOption;
use std::path::Path;
use std::sync::Arc;

/// RAII guard that keeps a FUSE archive mount alive.
/// Dropping it unmounts the filesystem and removes the (now-empty) mountpoint directory.
pub struct MountGuard {
    _session: fuser::BackgroundSession,
    mountpoint: std::path::PathBuf,
}

impl Drop for MountGuard {
    fn drop(&mut self) {
        // Rust drops struct fields in declaration order, so `_session` (the
        // fuser::BackgroundSession) is dropped before `mountpoint`. The session
        // drop blocks until the FUSE kernel connection is torn down, guaranteeing
        // the mountpoint directory is empty by the time we call remove_dir.
        if let Err(e) = std::fs::remove_dir(&self.mountpoint) {
            // Non-fatal: dir may have been removed manually or never existed.
            tracing::warn!(
                "MountGuard: could not remove mountpoint {:?}: {}",
                self.mountpoint,
                e
            );
        } else {
            tracing::debug!("MountGuard: removed mountpoint {:?}", self.mountpoint);
        }
    }
}

/// Function `mount`.
pub fn mount(archive_path: &Path, mountpoint: &Path, config: Config) -> Result<MountGuard> {
    tracing::info!("Mounting {:?} to {:?}", archive_path, mountpoint);

    let format = detect_format(archive_path)?;

    let archive_reader: Arc<dyn crate::archive::ArchiveReader> = match format {
        ArchiveFormat::Tar => Arc::new(TarReader::new(archive_path, TarCompression::None)),
        ArchiveFormat::TarGz => Arc::new(TarReader::new(archive_path, TarCompression::Gzip)),
        ArchiveFormat::TarBz2 => Arc::new(TarReader::new(archive_path, TarCompression::Bzip2)),
        ArchiveFormat::TarXz => Arc::new(TarReader::new(archive_path, TarCompression::Xz)),
        ArchiveFormat::TarZst => Arc::new(TarReader::new(archive_path, TarCompression::Zstd)),
        ArchiveFormat::Zip => Arc::new(ZipReader::new(archive_path)),
        ArchiveFormat::SevenZ => Arc::new(SevenZReader::new(archive_path)),
        ArchiveFormat::Rar => Arc::new(RarReader::new(archive_path)),
        ArchiveFormat::Iso9660 => Arc::new(crate::archive::iso::IsoReader::new(archive_path)?),
        #[allow(unused_variables)]
        ArchiveFormat::Unsupported(ext) => {
            #[cfg(feature = "libarchive")]
            {
                tracing::warn!("Format not natively supported, falling back to libarchive. Performance will be degraded.");
                Arc::new(crate::archive::libarchive::LibArchiveReader::new(
                    archive_path,
                )?)
            }
            #[cfg(not(feature = "libarchive"))]
            {
                return Err(crate::error::Error::Unsupported(format!(
                    "Unsupported format: {} (libarchive fallback disabled)",
                    ext
                )));
            }
        }
    };

    let hash = get_cache_hash(archive_path);
    let cache_path = get_cache_path(archive_path, hash);
    let inode_table = if let Ok(table) = crate::vfs::inode::InodeTable::load_from_disk(&cache_path)
    {
        tracing::info!("Loaded inode tree from persistent cache: {:?}", cache_path);
        Arc::new(table)
    } else {
        tracing::info!("Listing entries...");
        let entries = archive_reader.list_entries()?;
        tracing::info!("Found {} entries", entries.len());

        tracing::info!("Building inode tree...");
        let table = build_inode_tree(entries);
        let _ = table.save_to_disk(&cache_path);
        tracing::info!("Inode tree built and saved to cache");
        Arc::new(table)
    };

    let block_cache = Arc::new(crate::cache::BlockCache::new(32 * 1024 * 1024, 1024 * 1024)); // 32MB capacity, 1MB block size
    let attr_cache = Arc::new(crate::cache::AttrCache::new(
        std::time::Duration::from_secs(3600),
    ));
    let hash_hex = format!("{:x}", hash);
    let overlay = Arc::new(crate::cow::CowOverlay::new(&hash_hex)?);
    let fs = ArcPeekFs::new(
        inode_table,
        archive_reader,
        Arc::new(config.clone()),
        block_cache,
        attr_cache,
        overlay,
        cache_path.clone(),
    );

    let options = vec![
        MountOption::FSName("arcpeek".to_string()),
        MountOption::NoSuid,
        MountOption::NoDev,
    ];

    let mut fuse_config = fuser::Config::default();
    fuse_config.mount_options = options;

    if config.fuse.allow_other {
        fuse_config.acl = fuser::SessionACL::All;
    } else if config.fuse.allow_root {
        fuse_config.acl = fuser::SessionACL::RootAndOwner;
    }

    tracing::info!("Spawning FUSE session...");
    let session =
        fuser::spawn_mount2(fs, mountpoint, &fuse_config).map_err(crate::error::Error::Io)?;

    tracing::info!("Mounted successfully");

    Ok(MountGuard {
        _session: session,
        mountpoint: mountpoint.to_path_buf(),
    })
}

/// Function `get_cache_hash`.
pub fn get_cache_hash(archive_path: &Path) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut hasher = DefaultHasher::new();
    archive_path.hash(&mut hasher);
    if let Ok(metadata) = std::fs::metadata(archive_path) {
        if let Ok(mtime) = metadata.modified() {
            mtime.hash(&mut hasher);
        }
    }
    hasher.finish()
}

fn get_cache_path(_archive_path: &Path, hash: u64) -> std::path::PathBuf {
    let cache_dir = if let Ok(home) = std::env::var("HOME") {
        std::path::PathBuf::from(home)
            .join(".cache")
            .join("arcpeek")
    } else {
        std::path::PathBuf::from("/tmp/arcpeek")
    };

    let _ = std::fs::create_dir_all(&cache_dir);
    cache_dir.join(format!("{:x}.bin", hash))
}
