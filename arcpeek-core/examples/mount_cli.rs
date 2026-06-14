use arcpeek::config::Config;
use arcpeek::fuse::mount::mount;
use std::env;
use std::path::PathBuf;

fn main() {
    tracing_subscriber::fmt::init();
    let args: Vec<String> = env::args().collect();
    if args.len() != 3 {
        eprintln!("Usage: {} <archive> <mountpoint>", args[0]);
        std::process::exit(1);
    }

    let archive = PathBuf::from(&args[1]);
    let mountpoint = PathBuf::from(&args[2]);

    let config = Config {
        archive_path: archive.clone(),
        mountpoint: mountpoint.clone(),
        ..Default::default()
    };

    println!("Mounting {:?} to {:?}", archive, mountpoint);
    let _guard = mount(&archive, &mountpoint, config).unwrap();

    println!("Mounted successfully! Press Ctrl+C to unmount.");
    loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}
