use std::fs::File;
use std::path::PathBuf;
use tempfile::tempdir;

#[test]
fn test_tar_archive_mounting() {
    let dir = tempdir().unwrap();
    let archive_path = dir.path().join("test.tar");
    let mountpoint = dir.path().join("mnt");
    std::fs::create_dir(&mountpoint).unwrap();

    // 1. Create a dummy tar file programmatically
    let file = File::create(&archive_path).unwrap();
    let mut builder = tar::Builder::new(file);

    let mut header1 = tar::Header::new_gnu();
    header1.set_size(13);
    header1.set_cksum();
    builder
        .append_data(&mut header1, "hello.txt", "Hello, World!".as_bytes())
        .unwrap();

    let mut header2 = tar::Header::new_gnu();
    header2.set_size(0);
    header2.set_entry_type(tar::EntryType::Directory);
    header2.set_cksum();
    builder
        .append_data(&mut header2, "nested/", "".as_bytes())
        .unwrap();

    let mut header3 = tar::Header::new_gnu();
    header3.set_size(11);
    header3.set_cksum();
    builder
        .append_data(&mut header3, "nested/data.txt", "Nested Data".as_bytes())
        .unwrap();

    builder.into_inner().unwrap();

    // 2. We verify the `ArchiveReader` trait implementation for `tar` without doing a full FUSE mount,
    // to ensure this test passes reliably in CI environments without /dev/fuse permissions.
    let reader = arcpeek::archive::tar::TarReader::new(
        &archive_path,
        arcpeek::archive::tar::TarCompression::None,
    );
    use arcpeek::archive::ArchiveReader;

    let entries = reader.list_entries().expect("Failed to list entries");
    assert_eq!(entries.len(), 3);

    // Find hello.txt and read its content
    let hello_entry = entries.iter().find(|e| e.path == *"hello.txt").unwrap();
    let hello_data = reader
        .read_content(&hello_entry.content_ref, 0, hello_entry.size)
        .unwrap();
    assert_eq!(std::str::from_utf8(&hello_data).unwrap(), "Hello, World!");

    // Find nested/data.txt and read its content
    let nested_entry = entries
        .iter()
        .find(|e| e.path == *"nested/data.txt")
        .unwrap();
    let nested_data = reader
        .read_content(&nested_entry.content_ref, 0, nested_entry.size)
        .unwrap();
    assert_eq!(std::str::from_utf8(&nested_data).unwrap(), "Nested Data");

    // 3. Verify the tree builder works on real archive entries
    let table = arcpeek::vfs::tree::build_inode_tree(entries);

    let nested_dir_ino = table.lookup_child(1, "nested").unwrap();
    let _file_ino = table.lookup_child(nested_dir_ino, "data.txt").unwrap();
}
