use std::fs;
use std::io::Write;
use tempfile::TempDir;

#[test]
fn test_cow_overlay_e2e() {
    let _ = tracing_subscriber::fmt::try_init();

    // 1. Create a dummy tarball
    let test_dir = TempDir::new().unwrap();
    let archive_path = test_dir.path().join("test.tar");
    let mut file = fs::File::create(&archive_path).unwrap();
    let mut builder = tar::Builder::new(&mut file);

    let mut header = tar::Header::new_gnu();
    header.set_path("hello.txt").unwrap();
    header.set_size(11);
    header.set_cksum();
    builder.append(&header, b"hello world" as &[u8]).unwrap();

    let mut dir_header = tar::Header::new_gnu();
    dir_header.set_path("dir1/").unwrap();
    dir_header.set_size(0);
    dir_header.set_entry_type(tar::EntryType::Directory);
    dir_header.set_cksum();
    builder.append(&dir_header, &[] as &[u8]).unwrap();

    builder.into_inner().unwrap();

    // 2. Clear previous cache for this test so we start fresh
    // The hash logic uses DefaultHasher which is deterministic
    // We will just let the mount handle it, but maybe we should override HOME to temp
    std::env::set_var("HOME", test_dir.path());

    // 3. Mount it
    let mountpoint = test_dir.path().join("mnt");
    fs::create_dir(&mountpoint).unwrap();

    let config = arcpeek::config::Config::default();
    let _guard = arcpeek::fuse::mount::mount(&archive_path, &mountpoint, config).unwrap();

    // Give it a moment to mount
    std::thread::sleep(std::time::Duration::from_millis(100));

    // 4. Test reading original file
    let hello_path = mountpoint.join("hello.txt");
    assert_eq!(fs::read_to_string(&hello_path).unwrap(), "hello world");

    // 5. Test copy-up (appending to original file)
    let mut hello_file = fs::OpenOptions::new()
        .append(true)
        .open(&hello_path)
        .unwrap();
    hello_file.write_all(b" appended").unwrap();
    drop(hello_file);

    // FUSE attribute caching might cache the old file size (11) for 1 second.
    std::thread::sleep(std::time::Duration::from_secs(2));

    assert_eq!(
        fs::read_to_string(&hello_path).unwrap(),
        "hello world appended"
    );

    // 6. Test creating new file
    let new_path = mountpoint.join("dir1").join("new_file.txt");
    fs::write(&new_path, "new file content").unwrap();
    assert_eq!(fs::read_to_string(&new_path).unwrap(), "new file content");

    // 7. Test unlinking original file
    // Wait, let's create a temp file and unlink it, or unlink hello.txt
    let another_new_path = mountpoint.join("to_delete.txt");
    fs::write(&another_new_path, "delete me").unwrap();
    assert!(another_new_path.exists());
    fs::remove_file(&another_new_path).unwrap();
    assert!(!another_new_path.exists());

    // Unlink original hello.txt
    fs::remove_file(&hello_path).unwrap();
    assert!(!hello_path.exists());

    // 8. Test mkdir
    let new_dir_path = mountpoint.join("new_dir");
    fs::create_dir(&new_dir_path).unwrap();
    assert!(new_dir_path.exists());

    // 9. Unmount
    drop(_guard);
    // Give it a moment to unmount
    std::thread::sleep(std::time::Duration::from_millis(100));

    // 10. Remount and verify persistence
    let config2 = arcpeek::config::Config::default();
    let _guard2 = arcpeek::fuse::mount::mount(&archive_path, &mountpoint, config2).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(100));

    assert!(
        !hello_path.exists(),
        "Original file should still be deleted (whiteout applied)"
    );
    assert_eq!(
        fs::read_to_string(&new_path).unwrap(),
        "new file content",
        "New file should be preserved"
    );
    assert!(
        !another_new_path.exists(),
        "Deleted new file should stay deleted"
    );
    assert!(new_dir_path.exists(), "New directory should be preserved");
}
