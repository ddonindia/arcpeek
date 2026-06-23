//! automountd — watches a directory for archive files and mounts/unmounts them
//! automatically using the arcpeek FUSE library.
//!
//! Activated via: `arcpeek-cli automountd [OPTIONS]`

use anyhow::{Context, Result};
use arcpeek::config::{Config, FuseConfig};
use arcpeek::fuse::mount::{mount, MountGuard};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::HashMap;
use std::fs;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tracing::{debug, error, info, warn};

// ── Archive extensions we recognise ──────────────────────────────────────────

const ARCHIVE_EXTENSIONS: &[&str] = &[
    ".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tgz", ".tbz2", ".txz", ".tar", ".zip", ".7z",
    ".rar", ".iso",
];

fn is_archive(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    ARCHIVE_EXTENSIONS.iter().any(|ext| name.ends_with(ext))
}

// ── Mountpoint derivation ─────────────────────────────────────────────────────

fn mountpoint_for(archive: &Path, mount_base: &Path) -> PathBuf {
    // Use the archive filename as the directory name under mount_base
    let name = archive.file_name().expect("archive has no filename");
    mount_base.join(name)
}

// ── /proc helpers for idle detection ─────────────────────────────────────────

/// Returns true if any process has an open file descriptor pointing into `mountpoint`.
fn has_open_handles(mountpoint: &Path) -> bool {
    let mp = match mountpoint.canonicalize() {
        Ok(p) => p,
        Err(_) => mountpoint.to_path_buf(),
    };

    let proc = Path::new("/proc");
    let Ok(entries) = fs::read_dir(proc) else {
        return false;
    };

    for entry in entries.flatten() {
        let fname = entry.file_name();
        let fname_str = fname.to_string_lossy();
        if !fname_str.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }

        let fd_dir = entry.path().join("fd");
        let Ok(fds) = fs::read_dir(&fd_dir) else {
            continue;
        };

        for fd in fds.flatten() {
            if let Ok(target) = fs::read_link(fd.path()) {
                if target.starts_with(&mp) {
                    return true;
                }
            }
        }
    }
    false
}

/// Returns true if any process has its cwd inside `mountpoint`.
fn has_shell_inside(mountpoint: &Path) -> bool {
    let mp = match mountpoint.canonicalize() {
        Ok(p) => p,
        Err(_) => mountpoint.to_path_buf(),
    };

    let Ok(proc_entries) = fs::read_dir("/proc") else {
        return false;
    };

    for entry in proc_entries.flatten() {
        let fname = entry.file_name();
        if !fname.to_string_lossy().chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let cwd_link = entry.path().join("cwd");
        if let Ok(cwd) = fs::read_link(&cwd_link) {
            if cwd.starts_with(&mp) {
                return true;
            }
        }
    }

    false
}

/// Check `/proc/mounts` to see if a path is an active FUSE mount.
fn is_mounted(mountpoint: &Path) -> bool {
    // Canonicalize so the string matches exactly what the kernel writes to /proc/mounts.
    let mp_str = mountpoint
        .canonicalize()
        .unwrap_or_else(|_| mountpoint.to_path_buf())
        .to_string_lossy()
        .into_owned();

    let Ok(file) = fs::File::open("/proc/mounts") else {
        return false;
    };
    // Use map_while instead of flatten so we stop cleanly on I/O errors
    // rather than silently skipping them forever.
    for line in std::io::BufReader::new(file).lines().map_while(|l| l.ok()) {
        let mut parts = line.splitn(4, ' ');
        let _device = parts.next();
        if let Some(mp) = parts.next() {
            if mp == mp_str {
                return true;
            }
        }
    }
    false
}

// ── Active mount record ───────────────────────────────────────────────────────

struct ActiveMount {
    mountpoint: PathBuf,
    /// The RAII guard — dropping it unmounts the filesystem and the mountpoint dir.
    _guard: MountGuard,
    last_active: Instant,
}

// ── Daemon ────────────────────────────────────────────────────────────────────

pub struct AutomountDaemon {
    watch_dir: PathBuf,
    mount_base: PathBuf,
    idle_timeout: Duration,
    poll_interval: Duration,
    mounts: HashMap<PathBuf, ActiveMount>, // keyed by archive canonical path
}

impl AutomountDaemon {
    pub fn new(
        watch_dir: PathBuf,
        mount_base: PathBuf,
        idle_timeout: Duration,
        poll_interval: Duration,
    ) -> Self {
        Self {
            watch_dir,
            mount_base,
            idle_timeout,
            poll_interval,
            mounts: HashMap::new(),
        }
    }

    // ── Mount / unmount helpers ───────────────────────────────────────────────

    fn try_mount(&mut self, archive_path: &Path) {
        let archive = match archive_path.canonicalize() {
            Ok(p) => p,
            Err(e) => {
                warn!("Cannot resolve {}: {}", archive_path.display(), e);
                return;
            }
        };

        if self.mounts.contains_key(&archive) {
            return; // already mounted
        }

        if !is_archive(&archive) {
            return;
        }

        let mountpoint = mountpoint_for(&archive, &self.mount_base);

        if let Err(e) = fs::create_dir_all(&mountpoint) {
            error!("Cannot create mountpoint {}: {}", mountpoint.display(), e);
            return;
        }

        info!("Mounting {} → {}", archive.display(), mountpoint.display());

        let config = Config {
            archive_path: archive.clone(),
            mountpoint: mountpoint.clone(),
            fuse: FuseConfig {
                allow_other: false,
                allow_root: false,
                read_only: true,
                max_threads: 4,
            },
        };

        match mount(&archive, &mountpoint, config) {
            Ok(guard) => {
                info!("Mounted: {}", mountpoint.display());
                self.mounts.insert(
                    archive,
                    ActiveMount {
                        mountpoint,
                        _guard: guard,
                        last_active: Instant::now(),
                    },
                );
            }
            Err(e) => {
                error!("Mount failed for {}: {}", archive.display(), e);
                // MountGuard was never created, so we clean up the dir ourselves.
                let _ = fs::remove_dir(&mountpoint);
            }
        }
    }

    fn unmount_archive(&mut self, archive: &Path) {
        if let Some(active) = self.mounts.remove(archive) {
            info!("Unmounting {}", active.mountpoint.display());
            // Dropping the guard unmounts the FUSE fs and removes the mountpoint dir
            drop(active);
        }
    }

    // ── Scan watch directory ──────────────────────────────────────────────────

    fn scan_watch_dir(&mut self) {
        let entries = match fs::read_dir(&self.watch_dir) {
            Ok(e) => e,
            Err(e) => {
                warn!("Cannot read watch dir {}: {}", self.watch_dir.display(), e);
                return;
            }
        };

        // Use a HashSet — we only need canonical paths, not the originals.
        let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();

        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() && !path.is_symlink() {
                continue;
            }
            if let Ok(canonical) = path.canonicalize() {
                if is_archive(&canonical) {
                    seen.insert(canonical);
                }
            }
        }

        // Mount new archives
        for canonical in &seen {
            if !self.mounts.contains_key(canonical) {
                self.try_mount(canonical);
            }
        }

        // Unmount archives that have disappeared from the watch dir
        let gone: Vec<PathBuf> = self
            .mounts
            .keys()
            .filter(|k| !seen.contains(*k))
            .cloned()
            .collect();

        for archive in gone {
            info!(
                "Archive removed from watch dir: {} — unmounting",
                archive.display()
            );
            self.unmount_archive(&archive);
        }
    }

    // ── Idle eviction ─────────────────────────────────────────────────────────

    fn check_idle_mounts(&mut self) {
        let now = Instant::now();
        let idle_timeout = self.idle_timeout;

        let idle_archives: Vec<PathBuf> = self
            .mounts
            .iter_mut()
            .filter_map(|(archive, active)| {
                if !is_mounted(&active.mountpoint) {
                    // Already gone externally
                    return Some(archive.clone());
                }

                let in_use =
                    has_open_handles(&active.mountpoint) || has_shell_inside(&active.mountpoint);

                if in_use {
                    active.last_active = now;
                    debug!(
                        "Mount {} is active — resetting idle timer",
                        active.mountpoint.display()
                    );
                    None
                } else {
                    let idle_for = now.duration_since(active.last_active);
                    if idle_for >= idle_timeout {
                        info!(
                            "Mount {} idle for {:.0}s — unmounting",
                            active.mountpoint.display(),
                            idle_for.as_secs_f32()
                        );
                        Some(archive.clone())
                    } else {
                        debug!(
                            "Mount {} idle for {:.0}s / {}s",
                            active.mountpoint.display(),
                            idle_for.as_secs_f32(),
                            idle_timeout.as_secs()
                        );
                        None
                    }
                }
            })
            .collect();

        for archive in idle_archives {
            self.unmount_archive(&archive);
        }
    }

    // ── Main run loop ─────────────────────────────────────────────────────────

    pub fn run(mut self) -> Result<()> {
        // Ensure directories exist
        fs::create_dir_all(&self.watch_dir)
            .with_context(|| format!("Creating watch dir {}", self.watch_dir.display()))?;
        fs::create_dir_all(&self.mount_base)
            .with_context(|| format!("Creating mount base {}", self.mount_base.display()))?;

        info!("arcpeek-automountd starting");
        info!("  Watch dir    : {}", self.watch_dir.display());
        info!("  Mount base   : {}", self.mount_base.display());
        info!("  Idle timeout : {}s", self.idle_timeout.as_secs());

        // Set up filesystem watcher (inotify on Linux via the `notify` crate)
        let (tx, rx) = mpsc::channel::<notify::Result<Event>>();
        let mut watcher = RecommendedWatcher::new(tx, notify::Config::default())
            .context("Creating filesystem watcher")?;

        watcher
            .watch(&self.watch_dir, RecursiveMode::NonRecursive)
            .with_context(|| format!("Watching {}", self.watch_dir.display()))?;

        info!("Watching {} for archive files", self.watch_dir.display());

        // Initial scan to pick up archives already present
        self.scan_watch_dir();

        // Set up Ctrl-C / SIGTERM handler
        let (shutdown_tx, shutdown_rx) = mpsc::channel::<()>();
        ctrlc::set_handler(move || {
            let _ = shutdown_tx.send(());
        })
        .context("Setting signal handler")?;

        let poll = self.poll_interval;

        loop {
            // Check for shutdown signal
            if shutdown_rx.try_recv().is_ok() {
                break;
            }

            // Drain all pending inotify events; sleep only when the queue is empty.
            let mut had_removal = false;
            let mut received_any = false;
            loop {
                match rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(Ok(event)) => {
                        debug!("FS event: {:?}", event.kind);
                        received_any = true;
                        match event.kind {
                            EventKind::Create(_) | EventKind::Modify(_) => {
                                for path in &event.paths {
                                    if path.is_file() || path.is_symlink() {
                                        self.try_mount(path);
                                    }
                                }
                            }
                            EventKind::Remove(_) => {
                                // Defer removal scan until after draining the queue
                                // so we handle rapid rename-over-delete cleanly.
                                had_removal = true;
                            }
                            _ => {}
                        }
                    }
                    Ok(Err(e)) => warn!("Watcher error: {}", e),
                    Err(mpsc::RecvTimeoutError::Timeout) => break,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        warn!("Watcher channel disconnected — falling back to polling");
                        break;
                    }
                }
            }

            if had_removal || !received_any {
                // Full scan on removals (to detect gone archives) or on every
                // poll tick when there were no inotify events.
                if !received_any {
                    std::thread::sleep(poll);
                }
                self.scan_watch_dir();
            }
            self.check_idle_mounts();
        }

        info!("Shutting down — unmounting all active mounts");
        let archives: Vec<PathBuf> = self.mounts.keys().cloned().collect();
        for archive in archives {
            self.unmount_archive(&archive);
        }
        info!("arcpeek-automountd stopped");
        Ok(())
    }
}
