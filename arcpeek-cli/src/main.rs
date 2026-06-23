#![warn(missing_docs)]
//! arcpeek-cli main binary.

mod automountd;

use arcpeek::config::{Config, FuseConfig};
use clap::{Parser, Subcommand};
use daemonize::Daemonize;
use std::path::PathBuf;
use std::time::Duration;
use sysinfo::System;

#[derive(Parser, Debug)]
#[command(author, version, about = "Mount archives as FUSE filesystems", long_about = None)]
struct Args {
    #[command(subcommand)]
    command: Commands,

    /// Increase logging verbosity
    #[arg(short, long, action = clap::ArgAction::Count, global = true)]
    verbose: u8,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Mount an archive
    Mount {
        /// Path to the archive file to mount
        archive: PathBuf,

        /// Directory to mount the archive on (must exist and be empty)
        mountpoint: PathBuf,

        /// Allow other users to access the mount
        #[arg(long)]
        allow_other: bool,

        /// Allow root to access the mount
        #[arg(long)]
        allow_root: bool,

        /// Run in foreground (don't daemonize)
        #[arg(short, long)]
        foreground: bool,
    },
    /// Unmount an archive
    Unmount {
        /// Directory to unmount
        mountpoint: PathBuf,
    },
    /// List active mounts
    List,
    /// Get information about an archive
    Info {
        /// Path to the archive file
        archive: PathBuf,
    },
    /// Check archive integrity
    Check {
        /// Path to the archive file
        archive: PathBuf,
    },
    /// Watch a directory and auto-mount/unmount archives inside it.
    ///
    /// Archives placed in the watch directory are mounted automatically using
    /// the arcpeek library directly (no subprocess). Mounts are torn down once
    /// no process has open files or a shell cwd inside them.
    ///
    /// Example:
    ///   arcpeek-cli automountd --watch-dir ~/.archives
    ///   ls ~/.cache/arcpeek/mounts/
    Automountd {
        /// Directory to watch for archives [default: ~/.archives]
        #[arg(long, env = "ARCPEEK_WATCH_DIR")]
        watch_dir: Option<PathBuf>,

        /// Base directory where mountpoints are created [default: ~/.cache/arcpeek/mounts]
        #[arg(long, env = "ARCPEEK_MOUNT_BASE")]
        mount_base: Option<PathBuf>,

        /// Seconds of inactivity before a mount is automatically torn down [default: 30]
        #[arg(long, env = "ARCPEEK_IDLE_TIMEOUT", default_value = "30")]
        idle_timeout: u64,

        /// Polling interval in seconds (used alongside inotify as a safety net) [default: 5]
        #[arg(long, env = "ARCPEEK_POLL_INTERVAL", default_value = "5")]
        poll_interval: u64,

        /// Run in the foreground (default: daemonize)
        #[arg(short, long)]
        foreground: bool,
    },
}

fn main() -> anyhow::Result<()> {
    let args = Args::parse();

    // Set up tracing based on verbosity
    let log_level = match args.verbose {
        0 => tracing::Level::INFO,
        1 => tracing::Level::DEBUG,
        _ => tracing::Level::TRACE,
    };

    match args.command {
        Commands::Mount {
            archive,
            mountpoint,
            allow_other,
            allow_root,
            foreground,
        } => {
            // Setup cache path for logs and pids
            let hash = arcpeek::fuse::mount::get_cache_hash(&archive);
            let cache_dir = dirs::cache_dir()
                .unwrap_or_else(|| PathBuf::from("/tmp"))
                .join("arcpeek");

            std::fs::create_dir_all(cache_dir.join("logs")).unwrap();
            std::fs::create_dir_all(cache_dir.join("pids")).unwrap();

            let _log_file = cache_dir.join("logs").join(format!("{}.log", hash));
            let pid_file = cache_dir.join("pids").join(format!("{}.pid", hash));

            if !foreground {
                // In daemon mode, write logs to file
                let file_appender = tracing_appender::rolling::never(
                    cache_dir.join("logs"),
                    format!("{}.log", hash),
                );
                tracing_subscriber::fmt()
                    .with_max_level(log_level)
                    .with_writer(file_appender)
                    .init();
            } else {
                tracing_subscriber::fmt().with_max_level(log_level).init();
            }

            let config = Config {
                archive_path: archive.clone(),
                mountpoint: mountpoint.clone(),
                fuse: FuseConfig {
                    allow_other,
                    allow_root,
                    read_only: true,
                    max_threads: 4,
                },
            };

            if foreground {
                let _mount = arcpeek::fuse::mount::mount(&archive, &mountpoint, config)?;

                let (tx, rx) = std::sync::mpsc::channel();
                ctrlc::set_handler(move || {
                    let _ = tx.send(());
                })
                .expect("Error setting Ctrl-C handler");

                tracing::info!("Running in foreground. Press Ctrl+C to unmount.");
                rx.recv().unwrap();
                tracing::info!("Unmounting...");
            } else {
                // Output redirection for daemon
                let stdout = std::fs::File::create("/dev/null").unwrap();
                let stderr = std::fs::File::create("/dev/null").unwrap();

                let daemonize = Daemonize::new()
                    .working_directory("/")
                    .stdout(stdout)
                    .stderr(stderr)
                    .pid_file(&pid_file);

                match daemonize.start() {
                    Ok(_) => {
                        let _mount =
                            arcpeek::fuse::mount::mount(&archive, &mountpoint, config).unwrap();
                        tracing::info!(
                            "Mount active. Use `arcpeek unmount {:?}` to unmount.",
                            mountpoint
                        );

                        let (tx, rx) = std::sync::mpsc::channel();
                        ctrlc::set_handler(move || {
                            tracing::info!("Received SIGINT/SIGTERM, unmounting...");
                            let _ = tx.send(());
                        })
                        .expect("Error setting signal handler");

                        rx.recv().unwrap();
                    }
                    Err(e) => {
                        eprintln!("Failed to daemonize: {}", e);
                        std::process::exit(1);
                    }
                }
            }
        }
        Commands::Unmount { mountpoint } => {
            let status = std::process::Command::new("fusermount")
                .arg("-u")
                .arg(&mountpoint)
                .status()?;

            if status.success() {
                println!("Successfully unmounted {:?}", mountpoint);
            } else {
                println!("Failed to unmount {:?}", mountpoint);
            }
        }
        Commands::List => {
            let mut sys = System::new_all();
            sys.refresh_all();

            println!("Active arcpeek processes:");
            for (pid, process) in sys.processes() {
                if process.name().to_string_lossy().contains("arcpeek") {
                    println!("PID: {} - {:?}", pid, process.cmd());
                }
            }
        }
        Commands::Info { archive } => {
            let reader = arcpeek::archive::create_reader(&archive)?;
            let entries = reader.list_entries()?;

            let total_size: u64 = entries.iter().map(|e| e.size).sum();

            println!("Archive: {:?}", archive);
            println!("Format: {}", reader.format_name());
            println!("Entries: {}", entries.len());
            println!("Uncompressed size: {} bytes", total_size);
        }
        Commands::Check { archive } => {
            println!("Checking archive integrity for {:?}", archive);
            let reader = arcpeek::archive::create_reader(&archive)?;
            match reader.list_entries() {
                Ok(entries) => {
                    println!("Archive is valid. Found {} entries.", entries.len());
                }
                Err(e) => {
                    eprintln!("Archive is corrupted or invalid: {}", e);
                    std::process::exit(1);
                }
            }
        }
        Commands::Automountd {
            watch_dir,
            mount_base,
            idle_timeout,
            poll_interval,
            foreground,
        } => {
            let cache_dir = dirs::cache_dir()
                .unwrap_or_else(|| PathBuf::from("/tmp"))
                .join("arcpeek");

            let watch_dir = watch_dir.unwrap_or_else(|| {
                dirs::home_dir()
                    .unwrap_or_else(|| PathBuf::from("/tmp"))
                    .join(".archives")
            });
            let mount_base = mount_base.unwrap_or_else(|| cache_dir.join("mounts"));

            if foreground {
                tracing_subscriber::fmt().with_max_level(log_level).init();
                let daemon = automountd::AutomountDaemon::new(
                    watch_dir,
                    mount_base,
                    Duration::from_secs(idle_timeout),
                    Duration::from_secs(poll_interval),
                );
                daemon.run()?;
            } else {
                // Daemonize, then run
                std::fs::create_dir_all(cache_dir.join("logs")).unwrap();
                std::fs::create_dir_all(cache_dir.join("pids")).unwrap();

                let log_appender =
                    tracing_appender::rolling::never(cache_dir.join("logs"), "automountd.log");
                let pid_file = cache_dir.join("pids").join("automountd.pid");

                let stdout = std::fs::File::create("/dev/null").unwrap();
                let stderr = std::fs::File::create("/dev/null").unwrap();

                let daemonize = Daemonize::new()
                    .working_directory("/")
                    .stdout(stdout)
                    .stderr(stderr)
                    .pid_file(&pid_file);

                match daemonize.start() {
                    Ok(_) => {
                        tracing_subscriber::fmt()
                            .with_max_level(log_level)
                            .with_writer(log_appender)
                            .init();
                        let daemon = automountd::AutomountDaemon::new(
                            watch_dir,
                            mount_base,
                            Duration::from_secs(idle_timeout),
                            Duration::from_secs(poll_interval),
                        );
                        daemon.run()?;
                    }
                    Err(e) => {
                        eprintln!("Failed to daemonize: {}", e);
                        std::process::exit(1);
                    }
                }
            }
        }
    }

    Ok(())
}
