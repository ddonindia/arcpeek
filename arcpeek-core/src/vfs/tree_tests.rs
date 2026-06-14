#[cfg(test)]
mod tests {
    use super::*;
    use crate::vfs::entry::EntryType;
    use crate::vfs::inode::ContentRef;
    use std::path::PathBuf;
    use std::time::UNIX_EPOCH;

    fn dummy_entry(path: &str, entry_type: EntryType) -> ArchiveEntry {
        ArchiveEntry {
            path: PathBuf::from(path),
            entry_type,
            size: 0,
            mtime: UNIX_EPOCH,
            permissions: 0o644,
            uid: 1000,
            gid: 1000,
            content_ref: ContentRef::Index(0),
            link_target: None,
            hardlink_target: None,
        }
    }

    #[test]
    fn test_tree_builder_flat() {
        let entries = vec![
            dummy_entry("file1.txt", EntryType::RegularFile),
            dummy_entry("dir1", EntryType::Directory),
            dummy_entry("dir1/file2.txt", EntryType::RegularFile),
        ];

        let table = build_inode_tree(entries);
        
        // Root should be 1
        let root = table.get(1).expect("Root inode missing");
        assert_eq!(root.name, "/");
        
        // Check children
        let dir1_ino = table.lookup_child(1, "dir1").expect("dir1 should exist");
        let file1_ino = table.lookup_child(1, "file1.txt").expect("file1.txt should exist");
        
        let dir1 = table.get(dir1_ino).unwrap();
        let file1 = table.get(file1_ino).unwrap();
        
        assert_eq!(dir1.name, "dir1");
        assert_eq!(file1.name, "file1.txt");
        
        // Check nested
        let file2_ino = table.lookup_child(dir1_ino, "file2.txt").expect("dir1/file2.txt should exist");
        let file2 = table.get(file2_ino).unwrap();
        assert_eq!(file2.name, "file2.txt");
        assert_eq!(file2.parent, dir1_ino);
    }

    #[test]
    fn test_tree_builder_synthetic_dirs() {
        // Only provide the leaf node. The builder must create 'a' and 'a/b'
        let entries = vec![
            dummy_entry("a/b/c.txt", EntryType::RegularFile),
        ];

        let table = build_inode_tree(entries);
        
        let a_ino = table.lookup_child(1, "a").expect("a should exist");
        let b_ino = table.lookup_child(a_ino, "b").expect("a/b should exist");
        let c_ino = table.lookup_child(b_ino, "c.txt").expect("a/b/c.txt should exist");
        
        let a = table.get(a_ino).unwrap();
        assert!(matches!(a.kind, InodeKind::Directory { .. }));
        
        let b = table.get(b_ino).unwrap();
        assert!(matches!(b.kind, InodeKind::Directory { .. }));
        assert_eq!(b.parent, a_ino);
        
        let c = table.get(c_ino).unwrap();
        assert!(matches!(c.kind, InodeKind::RegularFile { .. }));
        assert_eq!(c.parent, b_ino);
    }
}
