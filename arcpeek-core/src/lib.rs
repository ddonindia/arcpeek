//! # arcpeek
//!
//! **arcpeek** is a high-performance Rust library for mounting and interacting with
//! archive files (ZIP, TAR, RAR, 7z, ISO) as virtual filesystems.
//!
//! While it comes with a CLI binary, `arcpeek` is primarily designed to be used as a
//! **library in third-party projects**. It provides a robust FUSE integration and
//! a concurrent, Copy-on-Write (COW) Virtual Filesystem (VFS) layer.
//!
//! ## Features
//!
//! - **Broad Format Support**: TAR, ZIP, 7z, RAR, ISO 9660 natively, plus libarchive fallback.
//! - **Streaming Decompression**: Efficiently handles non-seekable compressed streams (like `.tar.gz`) with background worker threads.
//! - **Copy-on-Write (COW)**: Safely allows write operations on the mounted archive by storing modifications in a local scratch directory.
//! - **High Performance**: Features a multi-tiered caching system (Block Cache, Attribute Cache, Index Cache).
//!
//! ## Quick Start: Mounting an Archive Programmatically
//!
//! Using `arcpeek` in your Rust project is easy. You can mount any supported archive
//! to a local directory with just a few lines of code:
//!
//! ```rust,no_run
//! use arcpeek::config::Config;
//! use arcpeek::fuse::mount::mount;
//! use std::path::Path;
//!
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     // 1. Specify the path to the archive and the target mountpoint
//!     let archive_path = Path::new("my_data.tar.gz");
//!     let mountpoint = Path::new("/mnt/my_archive");
//!
//!     // 2. Configure the filesystem (cache sizes, COW overlay paths, etc.)
//!     let config = Config::default();
//!
//!     // 3. Mount the archive! This spawns background threads and returns a guard.
//!     let _guard = mount(&archive_path, &mountpoint, config)?;
//!     
//!     println!("Successfully mounted {} at {}", archive_path.display(), mountpoint.display());
//!     
//!     // The filesystem will remain mounted until `_guard` is dropped.
//!     // In a real application, you might block the main thread here.
//!     loop {
//!         std::thread::park();
//!     }
//! }
//! ```
//!
//! ## Reading Archive Contents Directly (No FUSE)
//!
//! If you just want to inspect archives without mounting them, you can use the
//! `archive` module directly:
//!
//! ```rust,no_run
//! use arcpeek::archive::create_reader;
//! use std::path::Path;
//!
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     let reader = create_reader(Path::new("data.zip"))?;
//!     
//!     println!("Format: {}", reader.format_name());
//!     
//!     let entries = reader.list_entries()?;
//!     for entry in entries {
//!         println!("Found file: {}", entry.path.display());
//!     }
//!     
//!     Ok(())
//! }
//! ```

#![warn(missing_docs)]

/// Module `archive`.
pub mod archive;
/// Module `cache`.
pub mod cache;
/// Module `config`.
pub mod config;
/// Module `cow`.
pub mod cow;
/// Module `error`.
pub mod error;
/// Module `fuse`.
pub mod fuse;
/// Module `vfs`.
pub mod vfs;
