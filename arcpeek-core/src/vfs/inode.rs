use dashmap::{mapref::one::Ref, DashMap};
use fuser::{FileAttr, FileType};
use std::ffi::OsString;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

/// Ino type alias.
pub type Ino = u64;

#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
/// Contentref enum.
pub enum ContentRef {
    /// Byte offset and length within the (possibly compressed) archive stream.
    /// The `StreamOffset` field.
    StreamOffset {
        /// The `offset` field.
        offset: u64,
        /// The `compressed_size` field.
        compressed_size: u64,
    },
    /// Index into a random-access archive (e.g., ZIP central directory index).
    Index(usize),
    /// Named entry path within the archive (fallback).
    Path(String),
    /// Reference to a file path within the archive.
    PathRef(String),
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
/// Inodekind enum.
pub enum InodeKind {
    /// A directory. Children are stored as a sorted Vec for cache locality.
    Directory {
        /// The `children` field.
        children: Vec<Ino>,
    },
    /// A regular file within the archive.
    RegularFile {
        /// The `content_ref` field.
        content_ref: ContentRef,
        /// The `size` field.
        size: u64,
    },
    /// A symbolic link.
    Symlink {
        /// The `target` field.
        target: String,
    },
    /// The `OverlayFile` variant.
    OverlayFile {
        /// The `host_path` field.
        host_path: String,
        /// The `size` field.
        size: u64,
    },
    /// The `Whiteout` variant.
    Whiteout,
    /// A hard link.
    Hardlink {
        /// The `target_ino` field.
        target_ino: Ino,
    },
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
/// Inodedata struct.
pub struct InodeData {
    /// The `ino` field.
    pub ino: Ino,
    /// The `parent` field.
    pub parent: Ino,
    /// The `name` field.
    pub name: String,
    #[serde(with = "file_attr_def")]
    /// The `attr` field.
    pub attr: FileAttr,
    /// The `kind` field.
    pub kind: InodeKind,
    #[serde(skip, default = "default_atomic_u64")]
    /// The `lookup_count` field.
    pub lookup_count: AtomicU64,
}

fn default_atomic_u64() -> AtomicU64 {
    AtomicU64::new(0)
}

impl Clone for InodeData {
    fn clone(&self) -> Self {
        Self {
            ino: self.ino,
            parent: self.parent,
            name: self.name.clone(),
            attr: self.attr,
            kind: self.kind.clone(),
            lookup_count: AtomicU64::new(
                self.lookup_count.load(std::sync::atomic::Ordering::Relaxed),
            ),
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
/// Serfiletype enum.
pub enum SerFileType {
    /// The `NamedPipe` variant.
    NamedPipe,
    /// The `CharDevice` variant.
    CharDevice,
    /// The `BlockDevice` variant.
    BlockDevice,
    /// The `Directory` variant.
    Directory,
    /// The `RegularFile` variant.
    RegularFile,
    /// The `Symlink` variant.
    Symlink,
    /// The `Socket` variant.
    Socket,
}
impl From<FileType> for SerFileType {
    fn from(ft: FileType) -> Self {
        match ft {
            FileType::NamedPipe => SerFileType::NamedPipe,
            FileType::CharDevice => SerFileType::CharDevice,
            FileType::BlockDevice => SerFileType::BlockDevice,
            FileType::Directory => SerFileType::Directory,
            FileType::RegularFile => SerFileType::RegularFile,
            FileType::Symlink => SerFileType::Symlink,
            FileType::Socket => SerFileType::Socket,
        }
    }
}
impl From<SerFileType> for FileType {
    fn from(val: SerFileType) -> Self {
        match val {
            SerFileType::NamedPipe => FileType::NamedPipe,
            SerFileType::CharDevice => FileType::CharDevice,
            SerFileType::BlockDevice => FileType::BlockDevice,
            SerFileType::Directory => FileType::Directory,
            SerFileType::RegularFile => FileType::RegularFile,
            SerFileType::Symlink => FileType::Symlink,
            SerFileType::Socket => FileType::Socket,
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
/// Serfileattr struct.
pub struct SerFileAttr {
    /// The `ino` field.
    pub ino: u64,
    /// The `size` field.
    pub size: u64,
    /// The `blocks` field.
    pub blocks: u64,
    /// The `atime` field.
    pub atime: SystemTime,
    /// The `mtime` field.
    pub mtime: SystemTime,
    /// The `ctime` field.
    pub ctime: SystemTime,
    /// The `crtime` field.
    pub crtime: SystemTime,
    /// The `kind` field.
    pub kind: SerFileType,
    /// The `perm` field.
    pub perm: u16,
    /// The `nlink` field.
    pub nlink: u32,
    /// The `uid` field.
    pub uid: u32,
    /// The `gid` field.
    pub gid: u32,
    /// The `rdev` field.
    pub rdev: u32,
    /// The `flags` field.
    pub flags: u32,
    /// The `blksize` field.
    pub blksize: u32,
}

impl From<FileAttr> for SerFileAttr {
    fn from(attr: FileAttr) -> Self {
        Self {
            ino: attr.ino.into(),
            size: attr.size,
            blocks: attr.blocks,
            atime: attr.atime,
            mtime: attr.mtime,
            ctime: attr.ctime,
            crtime: attr.crtime,
            kind: attr.kind.into(),
            perm: attr.perm,
            nlink: attr.nlink,
            uid: attr.uid,
            gid: attr.gid,
            rdev: attr.rdev,
            flags: attr.flags,
            blksize: attr.blksize,
        }
    }
}

impl From<SerFileAttr> for FileAttr {
    fn from(val: SerFileAttr) -> Self {
        FileAttr {
            ino: fuser::INodeNo(val.ino),
            size: val.size,
            blocks: val.blocks,
            atime: val.atime,
            mtime: val.mtime,
            ctime: val.ctime,
            crtime: val.crtime,
            kind: val.kind.into(),
            perm: val.perm,
            nlink: val.nlink,
            uid: val.uid,
            gid: val.gid,
            rdev: val.rdev,
            flags: val.flags,
            blksize: val.blksize,
        }
    }
}

mod file_attr_def {
    use super::*;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S>(attr: &FileAttr, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let ser_attr: SerFileAttr = (*attr).into();
        ser_attr.serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<FileAttr, D::Error>
    where
        D: Deserializer<'de>,
    {
        let ser_attr = SerFileAttr::deserialize(deserializer)?;
        Ok(ser_attr.into())
    }
}

mod atomic_u64_def {
    use serde::{Deserialize, Deserializer, Serializer};
    use std::sync::atomic::{AtomicU64, Ordering};

    pub fn serialize<S>(atomic: &AtomicU64, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_u64(atomic.load(Ordering::SeqCst))
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<AtomicU64, D::Error>
    where
        D: Deserializer<'de>,
    {
        let val = u64::deserialize(deserializer)?;
        Ok(AtomicU64::new(val))
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
/// Inodetable struct.
pub struct InodeTable {
    /// The `entries` field.
    pub entries: DashMap<Ino, InodeData>,
    /// The `name_index` field.
    pub name_index: DashMap<(Ino, String), Ino>,
    #[serde(with = "atomic_u64_def")]
    /// The `next_ino` field.
    pub next_ino: AtomicU64,
}

impl Default for InodeTable {
    fn default() -> Self {
        Self::new()
    }
}

impl InodeTable {
    /// Function `new`.
    pub fn new() -> Self {
        Self {
            entries: DashMap::new(),
            name_index: DashMap::new(),
            next_ino: AtomicU64::new(1),
        }
    }

    /// Function `save_to_disk`.
    pub fn save_to_disk(&self, path: &std::path::Path) -> crate::error::Result<()> {
        let mut file = std::fs::File::create(path).map_err(crate::error::Error::Io)?;
        let data = <serde_wincode::SerdeCompat<Self> as wincode::Serialize>::serialize(self)
            .map_err(|e| crate::error::Error::Io(std::io::Error::other(e)))?;
        std::io::Write::write_all(&mut file, &data).map_err(crate::error::Error::Io)?;
        Ok(())
    }

    /// Function `load_from_disk`.
    pub fn load_from_disk(path: &std::path::Path) -> crate::error::Result<Self> {
        let mut file = std::fs::File::open(path).map_err(crate::error::Error::Io)?;
        let mut data = Vec::new();
        std::io::Read::read_to_end(&mut file, &mut data).map_err(crate::error::Error::Io)?;
        let table = <serde_wincode::SerdeCompat<Self> as wincode::Deserialize>::deserialize(&data)
            .map_err(|e| crate::error::Error::Io(std::io::Error::other(e)))?;
        Ok(table)
    }

    /// Function `alloc_ino`.
    pub fn alloc_ino(&self) -> Ino {
        self.next_ino.fetch_add(1, Ordering::SeqCst)
    }

    /// Function `insert`.
    pub fn insert(&self, data: InodeData) {
        let parent = data.parent;
        let name = data.name.clone();
        let ino = data.ino;
        self.entries.insert(ino, data);
        self.name_index.insert((parent, name.clone()), ino);
    }

    /// Function `get`.
    pub fn get(&self, ino: Ino) -> Option<Ref<'_, Ino, InodeData>> {
        self.entries.get(&ino)
    }

    /// Function `lookup_child`.
    pub fn lookup_child(&self, parent: Ino, name: &str) -> Option<Ino> {
        self.name_index.get(&(parent, name.to_string())).map(|r| *r)
    }

    /// Function `read_dir`.
    pub fn read_dir(&self, ino: Ino) -> crate::error::Result<Vec<(Ino, OsString, FileType)>> {
        if let Some(entry) = self.get(ino) {
            match &entry.kind {
                InodeKind::Directory { children } => {
                    let mut result = Vec::new();
                    // Always add . and ..
                    result.push((ino, OsString::from("."), FileType::Directory));
                    let parent_ino = if ino == 1 { 1 } else { entry.parent };
                    result.push((parent_ino, OsString::from(".."), FileType::Directory));

                    for &child_ino in children {
                        if let Some(child_data) = self.get(child_ino) {
                            result.push((
                                child_ino,
                                std::ffi::OsString::from(&child_data.name),
                                child_data.attr.kind,
                            ));
                        }
                    }
                    Ok(result)
                }
                _ => Err(crate::error::Error::NotADirectory { ino }),
            }
        } else {
            Err(crate::error::Error::InodeNotFound { ino })
        }
    }

    /// Function `forget`.
    pub fn forget(&self, ino: Ino, nlookup: u64) -> bool {
        if let Some(entry) = self.get(ino) {
            let current = entry.lookup_count.load(Ordering::SeqCst);
            if current >= nlookup {
                entry.lookup_count.fetch_sub(nlookup, Ordering::SeqCst);
                entry.lookup_count.load(Ordering::SeqCst) == 0
            } else {
                entry.lookup_count.store(0, Ordering::SeqCst);
                true
            }
        } else {
            false
        }
    }
}

/// Fileattrbuilder struct.
pub struct FileAttrBuilder {
    /// The `ino` field.
    pub ino: Ino,
    /// The `size` field.
    pub size: u64,
    /// The `blocks` field.
    pub blocks: u64,
    /// The `atime` field.
    pub atime: SystemTime,
    /// The `mtime` field.
    pub mtime: SystemTime,
    /// The `ctime` field.
    pub ctime: SystemTime,
    /// The `crtime` field.
    pub crtime: SystemTime,
    /// The `kind` field.
    pub kind: FileType,
    /// The `perm` field.
    pub perm: u16,
    /// The `nlink` field.
    pub nlink: u32,
    /// The `uid` field.
    pub uid: u32,
    /// The `gid` field.
    pub gid: u32,
    /// The `rdev` field.
    pub rdev: u32,
    /// The `blksize` field.
    pub blksize: u32,
    /// The `flags` field.
    pub flags: u32,
}

impl FileAttrBuilder {
    /// Function `build`.
    pub fn build(self) -> FileAttr {
        FileAttr {
            ino: fuser::INodeNo(self.ino),
            size: self.size,
            blocks: self.blocks,
            atime: self.atime,
            mtime: self.mtime,
            ctime: self.ctime,
            crtime: self.crtime,
            kind: self.kind,
            perm: self.perm,
            nlink: self.nlink,
            uid: self.uid,
            gid: self.gid,
            rdev: self.rdev,
            blksize: self.blksize,
            flags: self.flags,
        }
    }
}

/// Function `default_dir_attr`.
pub fn default_dir_attr(ino: Ino) -> FileAttr {
    let now = SystemTime::now();
    FileAttr {
        ino: fuser::INodeNo(ino),
        size: 0,
        blocks: 0,
        atime: now,
        mtime: now,
        ctime: now,
        crtime: now,
        kind: FileType::Directory,
        perm: 0o755,
        nlink: 2,
        uid: unsafe { libc::getuid() },
        gid: unsafe { libc::getgid() },
        rdev: 0,
        blksize: 4096,
        flags: 0,
    }
}
