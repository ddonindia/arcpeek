use super::entry::ArchiveEntry;
use super::inode::{default_dir_attr, FileAttrBuilder, InodeData, InodeKind, InodeTable};
use std::sync::atomic::AtomicU64;

/// Function `build_inode_tree`.
pub fn build_inode_tree(entries: Vec<ArchiveEntry>) -> InodeTable {
    let table = InodeTable::new();

    // 1. Create root inode (ino=1, kind=Directory, name="/")
    let root_ino = table.alloc_ino(); // Should be 1
    assert_eq!(root_ino, 1);
    table.insert(InodeData {
        ino: root_ino,
        parent: root_ino,
        name: String::from("/"),
        attr: default_dir_attr(root_ino),
        kind: InodeKind::Directory {
            children: Vec::new(),
        },
        lookup_count: AtomicU64::new(1), // Root is always looked up
    });

    for entry in entries {
        // Decompression Bomb Protection: max 1TB
        if entry.size > 1_099_511_627_776 {
            tracing::warn!(
                "Rejecting massive file (decompression bomb protection): {:?}",
                entry.path
            );
            continue;
        }

        // Strip leading "/" or "./"
        let mut path = entry.path.as_path();
        while path.starts_with("/") {
            path = path.strip_prefix("/").unwrap();
        }
        while path.starts_with("./") {
            path = path.strip_prefix("./").unwrap();
        }

        let components: Vec<_> = path.iter().collect();
        if components.is_empty() {
            continue;
        }

        // Zip-slip protection: reject paths containing ".."
        if components.iter().any(|c| c == &"..") {
            tracing::warn!(
                "Rejecting path with '..' (zip-slip protection): {:?}",
                entry.path
            );
            continue;
        }

        let mut current_parent = root_ino;

        // Traverse intermediate components to create synthetic directories
        for comp in &components[..components.len() - 1] {
            let comp = *comp;
            if comp == "." || comp == ".." {
                continue; // Simplify for now: skip relative traversals
            }

            if let Some(existing_ino) = table.lookup_child(current_parent, &comp.to_string_lossy())
            {
                current_parent = existing_ino;
            } else {
                // Create synthetic directory
                let new_ino = table.alloc_ino();
                table.insert(InodeData {
                    ino: new_ino,
                    parent: current_parent,
                    name: comp.to_string_lossy().to_string(),
                    attr: default_dir_attr(new_ino),
                    kind: InodeKind::Directory {
                        children: Vec::new(),
                    },
                    lookup_count: AtomicU64::new(0),
                });

                // Add to parent's children list
                if let Some(_parent_data) = table.get(current_parent) {
                    // We need to mutate parent. Wait, DashMap get() returns a Ref, we need RefMut.
                    // But we don't have RefMut in our simple `get()`. Let's assume we can update it.
                    // Actually, modifying `children` in DashMap requires `get_mut()`.
                }

                current_parent = new_ino;
            }
        }

        // Final component
        let final_comp = components.last().unwrap();
        if final_comp == &"." || final_comp == &".." {
            continue;
        }

        if table
            .lookup_child(current_parent, &final_comp.to_string_lossy())
            .is_some()
        {
            // Already exists (duplicate path in archive)
            tracing::warn!("Duplicate entry in archive: {:?}", entry.path);
            continue; // Keep the first one, or overwrite? We'll keep the first.
        }

        let new_ino = table.alloc_ino();
        let attr = FileAttrBuilder {
            ino: new_ino,
            size: entry.size,
            blocks: entry.size.div_ceil(512),
            atime: entry.mtime,
            mtime: entry.mtime,
            ctime: entry.mtime,
            crtime: entry.mtime,
            kind: entry.entry_type.into(),
            perm: entry.permissions,
            nlink: 1,
            uid: entry.uid,
            gid: entry.gid,
            rdev: 0,
            blksize: 4096,
            flags: 0,
        }
        .build();

        let kind = match entry.entry_type {
            super::entry::EntryType::Directory => InodeKind::Directory {
                children: Vec::new(),
            },
            super::entry::EntryType::Symlink => {
                let target = entry
                    .link_target
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                // Reject absolute symlinks to prevent host file access
                if target.starts_with("/") {
                    tracing::warn!("Rejecting absolute symlink: {:?}", target);
                    continue;
                }
                InodeKind::Symlink { target }
            }
            super::entry::EntryType::Hardlink => {
                // Hardlink resolving requires looking up the target path.
                // For now, we stub it as a file with 0 size.
                InodeKind::RegularFile {
                    content_ref: entry.content_ref.clone(),
                    size: 0,
                }
            }
            _ => InodeKind::RegularFile {
                content_ref: entry.content_ref,
                size: entry.size,
            },
        };

        table.insert(InodeData {
            ino: new_ino,
            parent: current_parent,
            name: final_comp.to_string_lossy().to_string(),
            attr,
            kind,
            lookup_count: AtomicU64::new(0),
        });

        // We will do a second pass to populate `children` vectors to avoid borrowing issues during tree build.
    }

    // Second pass: populate `children` for directories
    // Collect all parent-child relationships
    let mut relationships = Vec::new();
    for entry in table.entries.iter() {
        if entry.ino != 1 {
            relationships.push((entry.parent, entry.ino));
        }
    }

    for (parent_ino, child_ino) in relationships {
        if let Some(mut parent) = table.entries.get_mut(&parent_ino) {
            if let InodeKind::Directory { ref mut children } = parent.kind {
                children.push(child_ino);
            }
        }
    }

    table
}

#[cfg(test)]
include!("tree_tests.rs");
