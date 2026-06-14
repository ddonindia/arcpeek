# arcpeek API Reference

This document provides a precise, verified reference for the core modules and structs exposed by the `arcpeek` library.

---

## Table of Contents
1. [FUSE Subsystem (`arcpeek::fuse`)](#1-fuse-subsystem-arcpeekfuse)
2. [Configuration (`arcpeek::config`)](#2-configuration-arcpeekconfig)
3. [Virtual Filesystem (`arcpeek::vfs`)](#3-virtual-filesystem-arcpeekvfs)
4. [Archive Abstraction (`arcpeek::archive`)](#4-archive-abstraction-arcpeekarchive)
5. [Copy-on-Write (`arcpeek::cow`)](#5-copy-on-write-arcpeekcow)
6. [Caching Subsystem (`arcpeek::cache`)](#6-caching-subsystem-arcpeekcache)

---

## 1. FUSE Subsystem (`arcpeek::fuse`)

The `fuse` module is responsible for binding the internal Virtual Filesystem (VFS) to the Linux kernel via the `fuse3` crate.

### `fn mount`
```rust
pub fn mount(archive_path: &Path, mountpoint: &Path, config: Config) -> crate::error::Result<MountGuard>
```
The primary entry point for the library. It initializes the caching tiers, scans the archive to build the `InodeTable`, sets up the `CowOverlay`, and spawns the FUSE background threads. 

**Returns:** A `MountGuard`. The filesystem is unmounted automatically when this guard is dropped.

### `struct ArcPeekFs`
```rust
pub struct ArcPeekFs { ... }
```
Implements the `fuser::Filesystem` trait. It handles all FUSE operations like `lookup`, `read`, `write`, `getattr`, `readdir`, etc. It bridges the gap between the kernel requests and the internal `InodeTable`, `BlockCache`, and `CowOverlay`.

---

## 2. Configuration (`arcpeek::config`)

### `struct Config`
```rust
pub struct Config {
    pub archive_path: PathBuf,
    pub mountpoint: PathBuf,
    pub fuse: FuseConfig,
}
```
The master configuration struct passed to `mount()`. 

### `struct FuseConfig`
```rust
pub struct FuseConfig {
    pub allow_other: bool,
    pub allow_root: bool,
    pub read_only: bool,
    pub max_threads: usize,
}
```
Controls FUSE-specific mount options. By default, it sets `max_threads` to `4` and `read_only` to `true`. *(Note: `read_only` may be bypassed/overridden internally when the COW overlay requires it).*

---

## 3. Virtual Filesystem (`arcpeek::vfs`)

The VFS layer is an entirely in-memory representation of the archive's directory tree, backed by `dashmap` for concurrent access.

### `struct InodeTable`
```rust
pub struct InodeTable { ... }
```
The heart of the VFS. It maps an `Ino` (a `u64` inode number) to an `InodeData` struct. It provides methods like `lookup_child`, `insert`, `alloc_ino`, and `read_dir`.
- **Persistence:** It can be serialized and saved to disk via `save_to_disk(&self, path: &Path)` so large archives don't have to be re-scanned on subsequent mounts.

### `struct InodeData`
```rust
pub struct InodeData {
    pub ino: Ino,
    pub parent: Ino,
    pub name: String,
    pub attr: fuser::FileAttr,
    pub kind: InodeKind,
    pub lookup_count: AtomicU64,
}
```

### `enum InodeKind`
Describes the actual nature of the inode.
```rust
pub enum InodeKind {
    Directory { children: Vec<Ino> },
    RegularFile { content_ref: ContentRef, size: u64 },
    Symlink { target: String },
    OverlayFile { host_path: String, size: u64 },
    Whiteout,
    Hardlink { target_ino: Ino },
}
```
- **`OverlayFile`**: Represents a file that has been modified or created via the COW layer.
- **`Whiteout`**: Represents a file that was deleted from the archive.

### `enum ContentRef`
```rust
pub enum ContentRef {
    StreamOffset { offset: u64, compressed_size: u64 },
    Index(usize),
    Path(String),
    PathRef(String),
}
```
An abstract reference used by the `ArchiveReader` to quickly locate the data for a specific file within the compressed archive stream.

---

## 4. Archive Abstraction (`arcpeek::archive`)

### `fn create_reader`
```rust
pub fn create_reader(path: &Path) -> crate::error::Result<Box<dyn ArchiveReader>>
```
A factory function that detects the archive format and returns a specialized reader.

### `trait ArchiveReader`
```rust
pub trait ArchiveReader: Send + Sync {
    fn list_entries(&self) -> crate::error::Result<Vec<ArchiveEntry>>;
    fn read_content(&self, content_ref: &ContentRef, offset: u64, length: u64) -> crate::error::Result<Vec<u8>>;
    fn entry_size(&self, content_ref: &ContentRef) -> crate::error::Result<u64>;
    fn format_name(&self) -> &'static str;
    fn supports_random_access(&self) -> bool;
}
```
If you want to add support for a new archive format, you simply implement this trait! 

**Implementations provided:**
- `TarReader` (supports raw TAR, gzip, bzip2, xz, zstd)
- `ZipReader`
- `SevenZReader`
- `RarReader`
- `IsoReader`
- `LibArchiveReader` (fallback for unsupported formats via FFI)

---

## 5. Copy-on-Write (`arcpeek::cow`)

### `struct CowOverlay`
```rust
pub struct CowOverlay { ... }
```
Manages write operations. Since archives are strictly read-only, `arcpeek` simulates a writable filesystem using an overlay strategy.
- When a user writes to an existing archive file, `copy_up()` extracts the original file to a scratch directory, and subsequent writes go to the scratch file.
- The `InodeTable` is updated to point to an `InodeKind::OverlayFile`.
- Deleting files creates an `InodeKind::Whiteout`.

---

## 6. Caching Subsystem (`arcpeek::cache`)

Performance is achieved via a multi-tiered caching system.

### `struct BlockCache`
```rust
pub struct BlockCache { ... }
```
An LRU (Least Recently Used) cache for raw file data blocks. 
- Method: `get_or_load(key, loader)` ensures that identical concurrent read requests to the same block are coalesced into a single decompression operation.

### `struct AttrCache`
```rust
pub struct AttrCache { ... }
```
A TTL-based cache mapping `Ino` to `fuser::FileAttr`. This dramatically speeds up `getattr` calls for standard Linux traversal (`ls -l`, `find`).

### `struct IndexCache`
```rust
pub struct IndexCache { ... }
```
Serializes the initial `list_entries` scan of an archive. Parsing the central directory of a massive archive file takes time; the `IndexCache` uses `bincode` to ensure the metadata is cached across executions.
