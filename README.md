# arcpeek

> **FUSE-based Archive Filesystem for Linux, built to be embedded in your Rust projects.**

**arcpeek** mounts archive files as FUSE filesystems on Linux. The archive contents appear as a normal directory tree — readable by any tool (`ls`, `cat`, `grep`, `ffmpeg`, …) without extracting anything to disk. A Copy-on-Write overlay layer makes the mount writable: reads come from the compressed archive, writes go to a host-side scratch directory.

## 🚀 Using `arcpeek` as a Library

While `arcpeek` comes with a standalone CLI, it is designed from the ground up as a highly concurrent, modular library. You can easily embed archive-mounting capabilities directly into your own Rust applications!

### Quick Start: Programmatic Mounting

Add `arcpeek` to your `Cargo.toml`:

```toml
[dependencies]
arcpeek = "0.1.0"
```

Mount an archive with just a few lines of code:

```rust
use arcpeek::config::Config;
use arcpeek::fuse::mount::mount;
use std::path::Path;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let archive_path = Path::new("my_data.tar.gz");
    let mountpoint = Path::new("/mnt/my_archive");

    // Mount the archive in the background
    let _guard = mount(&archive_path, &mountpoint, Config::default())?;
    
    println!("Mounted! The archive will be unmounted when `_guard` is dropped.");
    
    // Keep your application running
    loop { std::thread::park(); }
}
```

### Direct Archive Inspection (Without FUSE)

You can also use `arcpeek`'s powerful abstraction layer to read from compressed archives without mounting them:

```rust
use arcpeek::archive::create_reader;
use std::path::Path;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let reader = create_reader(Path::new("data.zip"))?;
    
    for entry in reader.list_entries()? {
        println!("Found: {} ({} bytes)", entry.path, entry.size);
    }
    
    Ok(())
}
```

---

## Architecture & Internals

| Format | Extensions | Compression handled |
|--------|-----------|---------------------|
| TAR | `.tar` | none (seekable, direct `pread`) |
| TAR+Gzip | `.tar.gz`, `.tgz` | flate2 |
| TAR+Bzip2 | `.tar.bz2`, `.tbz2` | bzip2 |
| TAR+XZ | `.tar.xz`, `.txz` | xz2 |
| TAR+Zstd | `.tar.zst` | zstd |
| ZIP | `.zip` | zip (random-access central directory) |
| 7-Zip | `.7z` | sevenz-rust |
| RAR | `.rar` | unrar |
| ISO 9660 | `.iso` | iso9660-rs (Joliet + Rock Ridge) |
| Any other | — | `libarchive` via `compress-tools` (optional feature `libarchive`) |

Format detection is by file extension (`detect_format`). A `create_reader` factory returns a `Box<dyn ArchiveReader>`.

### `ArchiveReader` trait

Every format implements:

```rust
pub trait ArchiveReader: Send + Sync {
    fn list_entries(&self)  -> Result<Vec<ArchiveEntry>>;
    fn read_content(&self, content_ref: &ContentRef, offset: u64, length: u64) -> Result<Vec<u8>>;
    fn entry_size(&self, content_ref: &ContentRef) -> Result<u64>;
    fn format_name(&self)   -> &'static str;
    fn supports_random_access(&self) -> bool;
}
```

`ContentRef` encodes how to locate a file's data:

| Variant | Used by |
|---------|---------|
| `StreamOffset { offset, compressed_size }` | TAR, RAR |
| `Index(usize)` | ZIP, 7z |
| `Path(String)` / `PathRef(String)` | fallback / libarchive |

### Streaming I/O for non-seekable formats

Compressed TAR and RAR streams cannot be seeked without decompressing from the beginning. Both use a **persistent background worker thread** that owns the decompressor state:

- **Sequential reads** cost O(1) — the worker just reads more bytes.
- **Forward seeks** cost O(skipped bytes) — the worker drains and discards.
- **Backward seeks / different file** — the worker restarts the decompressor from offset 0.

This gives streaming-quality performance for video playback and similar workloads without any temp-file extraction.

### VFS layer (`vfs/`)

#### `ArchiveEntry`

A flat struct produced by `list_entries`:

- `path`, `entry_type` (`RegularFile`, `Directory`, `Symlink`, `Hardlink`, `BlockDevice`, `CharDevice`, `Fifo`)
- `size`, `mtime`, `permissions`, `uid`, `gid`
- `content_ref`, `link_target`, `hardlink_target`

#### `InodeTable`

A `DashMap`-backed concurrent inode table:

- `entries: DashMap<Ino, InodeData>` — full inode data by inode number
- `name_index: DashMap<(Ino, String), Ino>` — O(1) child lookup by `(parent_ino, name)`
- `next_ino: AtomicU64` — lock-free inode allocation

`InodeKind` variants:

| Variant | Description |
|---------|-------------|
| `Directory { children: Vec<Ino> }` | directory with child list |
| `RegularFile { content_ref, size }` | file backed by the archive |
| `Symlink { target }` | symbolic link |
| `OverlayFile { host_path, size }` | file that has been copied up to the COW layer |
| `Hardlink { target_ino }` | hard link |
| `Whiteout` | deleted entry (COW deletion marker) |

The inode table is serialized to disk via `bincode` so it only needs to be built once per archive. On remount, `load_from_disk` restores it instantly. The cache key is a hash of the archive path + mtime.

#### `build_inode_tree`

Converts a flat `Vec<ArchiveEntry>` into the inode tree in one pass, with:

- **Synthetic intermediate directories** — created automatically when only leaf paths appear in the archive.
- **Zip-slip protection** — paths containing `..` components are rejected.
- **Decompression bomb protection** — entries larger than 1 TiB are rejected.
- **Absolute symlink rejection** — symlinks pointing to `/…` paths are dropped.
- **Duplicate path handling** — first entry wins, duplicates are warned and skipped.

### Caching (`cache/`)

Three independent caches:

| Cache | Key | What it stores |
|-------|-----|---------------|
| `BlockCache` | `(ino, block_index)` | LRU cache of decompressed 1 MiB blocks (default 256 MiB cap) |
| `AttrCache` | `ino` | `FileAttr` with a configurable TTL (default 1 hour) |
| `IndexCache` | archive path hash | serialized `Vec<ArchiveEntry>` validated by archive size + mtime |

`BlockCache` uses LRU eviction with byte-accurate accounting. `invalidate_inode` purges all blocks for a given inode when COW copy-up occurs.

### Copy-on-Write overlay (`cow/`)

`CowOverlay` stores modified files under `~/.cache/arcpeek/overlays/<hash>/`:

| Operation | Implementation |
|-----------|---------------|
| Read | served from the compressed archive via `BlockCache` |
| Write | `copy_up` extracts the file to the overlay dir, then `write_at` |
| Create | new empty host file created in the overlay dir |
| Delete/unlink | a `.wh.<ino>` whiteout marker file is created |
| Rename | whiteout in old location + inode updated to new parent/name |

`NestedIo` (`archive/nested.rs`) wraps any `ArchiveReader` as a `Read + Seek` adapter, enabling formats like 7z and ISO to be used as inner streams.

### FUSE filesystem (`fuse/`)

Implemented FUSE operations:

| Operation | Notes |
|-----------|-------|
| `lookup` | attr-cache hit → inode table lookup |
| `getattr` | attr-cache hit → inode table lookup |
| `readdir` | returns `.`, `..` and children from inode table |
| `readdirplus` | same but includes `FileAttr` per entry |
| `open` | write-mode triggers copy-up; tracks open file handles in `DashMap<fh, ino>` |
| `read` | block-cache-backed; reads from COW overlay if file was written |
| `write` | writes to COW overlay, updates inode size in table |
| `release` | removes file handle from open set |
| `create` | creates new host file in overlay, inserts inode |
| `unlink` | creates whiteout, marks inode as `Whiteout` |
| `mkdir` | inserts directory inode, adds to parent |
| `rmdir` | delegates to `unlink` |
| `rename` | whiteout in old parent + inode reparented |
| `setattr` | mode, uid, gid, size, mtime, atime — copy-up if needed |
| `forget` | decrements inode lookup count |

On `Drop`, the filesystem saves the inode table to disk.

**Mount options**: `FSName=arcpeek`, `NoSuid`, `NoDev`, plus optional `AllowOther` / `AllowRoot`.

---

## Standalone CLI Usage

If you just want to use `arcpeek` from the command line, we provide a binary: `arcpeek-cli`.

### Subcommands

```
arcpeek-cli mount      <ARCHIVE> <MOUNTPOINT> [OPTIONS]
arcpeek-cli unmount    <MOUNTPOINT>
arcpeek-cli automountd [OPTIONS]
arcpeek-cli list
arcpeek-cli info       <ARCHIVE>
arcpeek-cli check      <ARCHIVE>
```

| Subcommand | What it does |
|------------|-------------|
| `mount` | Mounts the archive; daemonizes by default, or stays in foreground with `-f` |
| `unmount` | Runs `fusermount -u <mountpoint>` |
| `automountd` | Watches a directory and auto-mounts/unmounts archives (see below) |
| `list` | Lists running `arcpeek` processes via `sysinfo` |
| `info` | Prints format, entry count, and total uncompressed size |
| `check` | Validates the archive by listing all entries; exits non-zero on error |

#### `mount` options

| Flag | Description |
|------|-------------|
| `-f` / `--foreground` | Stay in foreground; Ctrl-C unmounts |
| `--allow-other` | Pass `AllowOther` FUSE option |
| `--allow-root` | Pass `AllowRoot` FUSE option |
| `-v` / `-vv` | Increase log verbosity (INFO → DEBUG → TRACE) |

In daemon mode, logs go to `~/.cache/arcpeek/logs/<hash>.log` and the PID is written to `~/.cache/arcpeek/pids/<hash>.pid`.

---

## Auto-mount Daemon (`automountd`)

`arcpeek-cli automountd` watches a directory for archive files and mounts/unmounts them automatically using the arcpeek library directly — no subprocesses, no extra dependencies.

```
~/.archives/                      ← drop/symlink archives here
    movie.tar.gz
    photos.zip

~/.cache/arcpeek/mounts/          ← FUSE mountpoints (auto-created and removed)
    movie.tar.gz/
    photos.zip/
```

1. **Drop** an archive into the watch dir → daemon detects it via inotify and mounts it
2. **Browse** at `~/.cache/arcpeek/mounts/<name>/` — any tool works (`ls`, `cat`, `grep`, `ffmpeg`, …)
3. **Walk away** → after the idle timeout the daemon unmounts and removes the mountpoint directory

### `automountd` options

| Flag | Env var | Default | Description |
|------|---------|---------|-------------|
| `--watch-dir` | `ARCPEEK_WATCH_DIR` | `~/.archives` | Directory to watch |
| `--mount-base` | `ARCPEEK_MOUNT_BASE` | `~/.cache/arcpeek/mounts` | Where mountpoints are created |
| `--idle-timeout` | `ARCPEEK_IDLE_TIMEOUT` | `30` | Seconds idle before unmount |
| `--poll-interval` | `ARCPEEK_POLL_INTERVAL` | `5` | Poll interval alongside inotify |
| `-f` / `--foreground` | — | — | Run in foreground instead of daemonizing |

### Quick start

```bash
# Foreground (logs to terminal)
arcpeek-cli automountd -f --watch-dir ~/.archives

# Daemonize (logs to ~/.cache/arcpeek/logs/automountd.log)
arcpeek-cli automountd --watch-dir ~/.archives

# Custom watch dir via env var
ARCPEEK_WATCH_DIR=/media/mmc/xdcc arcpeek-cli automountd -f
```

### Run via systemd (auto-start on login)

```bash
# Create the service file
cat > ~/.config/systemd/user/arcpeek-automountd.service << 'EOF'
[Unit]
Description=arcpeek auto-mount daemon

[Service]
Type=simple
ExecStart=%h/.local/bin/arcpeek-cli automountd --foreground
Restart=on-failure
StandardOutput=journal
StandardError=journal

[Install]
WantedBy=default.target
EOF

systemctl --user daemon-reload
systemctl --user enable --now arcpeek-automountd

# Logs
journalctl --user -u arcpeek-automountd -f
```

### Idle detection

A mount is considered idle when no process has an open file descriptor inside the mountpoint (`/proc/<pid>/fd/`) and no shell has its cwd inside it (`/proc/<pid>/cwd`). Once idle for `--idle-timeout` seconds, the FUSE session is dropped and the mountpoint directory is removed.

### Dependencies

**arcpeek-core**: `fuser`, `tar`, `flate2`, `bzip2`, `xz2`, `zstd`, `zip`, `sevenz-rust`, `unrar`, `iso9660-rs`, `gpt_disk_io`, `dashmap`, `lru`, `serde` + `bincode`, `tracing`, `crossbeam`, `dirs`

**arcpeek-cli**: `clap` (derive + env), `daemonize`, `sysinfo`, `ctrlc`, `anyhow`, `tracing-subscriber`, `tracing-appender`, `notify`, `dirs`

**Optional**: `compress-tools` (libarchive FFI) via `--features libarchive`

---

## Building

```bash
# Standard build
cargo build --release

# With libarchive fallback support
cargo build --release --features libarchive

# Run tests
cargo test

# Run benchmarks
cargo bench
```

## Usage

```bash
# Mount a .tar.gz
arcpeek-cli mount archive.tar.gz /mnt/myarchive

# Mount in foreground (logs to terminal)
arcpeek-cli mount archive.tar.gz /mnt/myarchive -f

# Inspect an archive without mounting
arcpeek-cli info archive.zip
arcpeek-cli check archive.7z

# Unmount
arcpeek-cli unmount /mnt/myarchive
```

## Requirements

- Linux with FUSE support (`/dev/fuse`, `fuse` kernel module)
- For RAR: `libunrar` installed (used by the `unrar` crate)
- For `--allow-other`: `user_allow_other` must be set in `/etc/fuse.conf`
