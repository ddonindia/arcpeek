use crate::archive::ArchiveReader;
use crate::cache::{AttrCache, BlockCache};
use crate::config::Config;
use crate::vfs::inode::{InodeKind, InodeTable};
use dashmap::DashMap;
use fuser::{
    Filesystem, ReplyAttr, ReplyCreate, ReplyData, ReplyDirectory, ReplyDirectoryPlus, ReplyEmpty,
    ReplyEntry, ReplyOpen, ReplyWrite, Request,
};
use std::ffi::OsStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

const TTL: Duration = Duration::from_secs(3600); // 1 hour for phase 1 read-only

/// Arcpeekfs struct.
pub struct ArcPeekFs {
    inode_table: Arc<InodeTable>,
    archive_reader: Arc<dyn ArchiveReader>,
    #[allow(dead_code)]
    config: Arc<Config>,
    block_cache: Arc<BlockCache>,
    attr_cache: Arc<AttrCache>,
    overlay: Arc<crate::cow::CowOverlay>,
    cache_path: std::path::PathBuf,
    open_files: DashMap<u64, u64>, // fh -> ino
    next_fh: AtomicU64,
}

impl ArcPeekFs {
    /// Function `new`.
    pub fn new(
        inode_table: Arc<InodeTable>,
        archive_reader: Arc<dyn ArchiveReader>,
        config: Arc<Config>,
        block_cache: Arc<BlockCache>,
        attr_cache: Arc<AttrCache>,
        overlay: Arc<crate::cow::CowOverlay>,
        cache_path: std::path::PathBuf,
    ) -> Self {
        Self {
            inode_table,
            archive_reader,
            config,
            block_cache,
            attr_cache,
            overlay,
            cache_path,
            open_files: DashMap::new(),
            next_fh: AtomicU64::new(1),
        }
    }
}

impl Filesystem for ArcPeekFs {
    #[tracing::instrument(skip(self, _req, reply), level = "trace")]
    fn lookup(&mut self, _req: &Request, parent: u64, name: &OsStr, reply: ReplyEntry) {
        if let Some(ino) = self
            .inode_table
            .lookup_child(parent, &name.to_string_lossy())
        {
            if let Some(attr) = self.attr_cache.get(ino) {
                reply.entry(&TTL, &attr, 0);
                return;
            }
            if let Some(data) = self.inode_table.get(ino) {
                self.attr_cache.insert(ino, data.attr);
                reply.entry(&TTL, &data.attr, 0);
                return;
            }
        }
        reply.error(libc::ENOENT);
    }

    fn forget(&mut self, _req: &Request, ino: u64, nlookup: u64) {
        self.inode_table.forget(ino, nlookup);
    }

    #[tracing::instrument(skip(self, _req, reply), level = "trace")]
    fn getattr(&mut self, _req: &Request, ino: u64, reply: ReplyAttr) {
        if let Some(attr) = self.attr_cache.get(ino) {
            reply.attr(&TTL, &attr);
            return;
        }
        if let Some(data) = self.inode_table.get(ino) {
            self.attr_cache.insert(ino, data.attr);
            reply.attr(&TTL, &data.attr);
        } else {
            reply.error(libc::ENOENT);
        }
    }

    #[tracing::instrument(skip(self, _req, reply), level = "trace")]
    fn readdir(
        &mut self,
        _req: &Request,
        ino: u64,
        _fh: u64,
        offset: i64,
        mut reply: ReplyDirectory,
    ) {
        match self.inode_table.read_dir(ino) {
            Ok(entries) => {
                for (i, (child_ino, name, kind)) in
                    entries.into_iter().enumerate().skip(offset as usize)
                {
                    // offset is 1-indexed for the next entry
                    if reply.add(child_ino, (i + 1) as i64, kind, name) {
                        break;
                    }
                }
                reply.ok();
            }
            Err(e) => crate::fuse::reply::reply_err(|err| reply.error(err), e),
        }
    }

    #[tracing::instrument(skip(self, _req, reply), level = "trace")]
    fn open(&mut self, _req: &Request, ino: u64, flags: i32, reply: ReplyOpen) {
        if flags & libc::O_WRONLY != 0 || flags & libc::O_RDWR != 0 {
            if let Some(mut data) = self.inode_table.entries.get_mut(&ino) {
                if let InodeKind::RegularFile { content_ref, size } = &data.kind {
                    let size = *size;
                    let content_ref = content_ref.clone();
                    match self.overlay.copy_up(
                        self.archive_reader.as_ref(),
                        &content_ref,
                        ino,
                        size,
                    ) {
                        Ok(host_path) => {
                            data.kind = InodeKind::OverlayFile {
                                host_path: host_path.to_string_lossy().to_string(),
                                size,
                            };
                            tracing::info!("Copied up ino {} to {:?}", ino, host_path);
                        }
                        Err(e) => {
                            tracing::error!("Failed to copy up ino {}: {}", ino, e);
                            reply.error(libc::EIO);
                            return;
                        }
                    }
                }
            }
        }

        let fh = self.next_fh.fetch_add(1, Ordering::SeqCst);
        self.open_files.insert(fh, ino);
        reply.opened(fh, 0);
    }

    #[tracing::instrument(skip(self, _req, reply), level = "trace")]
    fn read(
        &mut self,
        _req: &Request,
        ino: u64,
        fh: u64,
        offset: i64,
        size: u32,
        _flags: i32,
        _lock_owner: Option<u64>,
        reply: ReplyData,
    ) {
        if !self.open_files.contains_key(&fh) {
            reply.error(libc::EBADF);
            return;
        }

        if let Some(data) = self.inode_table.get(ino) {
            tracing::trace!(
                "read: ino={}, fh={}, offset={}, size={}, kind={:?}",
                ino,
                fh,
                offset,
                size,
                data.kind
            );
            if let InodeKind::RegularFile {
                content_ref,
                size: file_size,
            } = &data.kind
            {
                if offset < 0 {
                    reply.error(libc::EINVAL);
                    return;
                }
                let offset = offset as u64;
                if offset >= *file_size {
                    reply.data(&[]);
                    return;
                }

                let read_size = std::cmp::min(size as u64, *file_size - offset) as usize;
                let block_size = self.block_cache.block_size as u64;
                let start_block = offset / block_size;
                let end_block = (offset + read_size as u64 - 1) / block_size;

                let mut result = Vec::with_capacity(read_size);
                let mut current_offset = offset;
                let mut remaining = read_size;

                for block_idx in start_block..=end_block {
                    let block_start = block_idx * block_size;

                    let key = crate::cache::BlockKey {
                        ino,
                        block_index: block_idx,
                    };
                    let content_ref_clone = content_ref.clone();
                    let archive_reader = self.archive_reader.clone();

                    let block_data_res = self.block_cache.get_or_load(key, || {
                        let max_read = std::cmp::min(block_size, *file_size - block_start);
                        archive_reader.read_content(&content_ref_clone, block_start, max_read)
                    });

                    let block_data = match block_data_res {
                        Ok(data) => data,
                        Err(e) => {
                            tracing::error!("Read error on ino {}: {}", ino, e);
                            reply.error(libc::EIO);
                            return;
                        }
                    };

                    let block_offset = (current_offset - block_start) as usize;
                    if block_offset >= block_data.len() {
                        break;
                    }
                    let bytes_to_take = std::cmp::min(remaining, block_data.len() - block_offset);
                    result
                        .extend_from_slice(&block_data[block_offset..block_offset + bytes_to_take]);

                    current_offset += bytes_to_take as u64;
                    remaining -= bytes_to_take;
                }
                reply.data(&result);
            } else if let InodeKind::OverlayFile {
                size: file_size, ..
            } = &data.kind
            {
                if offset < 0 {
                    reply.error(libc::EINVAL);
                    return;
                }
                let offset = offset as u64;
                if offset >= *file_size {
                    reply.data(&[]);
                    return;
                }
                let read_size = std::cmp::min(size as u64, *file_size - offset);
                match self.overlay.read(ino, offset, read_size as u32) {
                    Ok(buf) => {
                        tracing::trace!(
                            "Overlay file read {} bytes: {:?}",
                            buf.len(),
                            String::from_utf8_lossy(&buf)
                        );
                        reply.data(&buf);
                    }
                    Err(e) => {
                        tracing::error!("Failed to read overlay file ino {}: {}", ino, e);
                        reply.error(libc::EIO);
                    }
                }
            } else {
                reply.error(libc::EINVAL);
            }
        } else {
            reply.error(libc::ENOENT);
        }
    }

    #[tracing::instrument(skip(self, _req, reply), level = "trace")]
    fn release(
        &mut self,
        _req: &Request,
        _ino: u64,
        fh: u64,
        _flags: i32,
        _lock_owner: Option<u64>,
        _flush: bool,
        reply: ReplyEmpty,
    ) {
        self.open_files.remove(&fh);
        reply.ok();
    }

    #[tracing::instrument(skip(self, _req, reply, data), level = "trace")]
    fn write(
        &mut self,
        _req: &Request,
        ino: u64,
        fh: u64,
        offset: i64,
        data: &[u8],
        _write_flags: u32,
        _flags: i32,
        _lock_owner: Option<u64>,
        reply: ReplyWrite,
    ) {
        tracing::trace!(
            "write: ino={}, fh={}, offset={}, len={}",
            ino,
            fh,
            offset,
            data.len()
        );
        if !self.open_files.contains_key(&fh) {
            reply.error(libc::EBADF);
            return;
        }

        if offset < 0 {
            reply.error(libc::EINVAL);
            return;
        }

        match self.overlay.write(ino, offset as u64, data) {
            Ok(written) => {
                // Update file size in InodeTable if needed
                if let Some(mut inode) = self.inode_table.entries.get_mut(&ino) {
                    let new_size = std::cmp::max(inode.attr.size, offset as u64 + written as u64);
                    inode.attr.size = new_size;
                    inode.attr.mtime = std::time::SystemTime::now();
                    if let InodeKind::OverlayFile { size, .. } = &mut inode.kind {
                        *size = new_size;
                    }
                    self.attr_cache.insert(ino, inode.attr);
                }
                reply.written(written as u32);
            }
            Err(e) => {
                tracing::error!("Failed to write to overlay ino {}: {}", ino, e);
                reply.error(libc::EIO);
            }
        }
    }

    #[tracing::instrument(skip(self, _req, reply), level = "trace")]
    fn create(
        &mut self,
        _req: &Request,
        parent: u64,
        name: &OsStr,
        mode: u32,
        umask: u32,
        flags: i32,
        reply: ReplyCreate,
    ) {
        let ino = self.inode_table.alloc_ino();
        let name_str = name.to_string_lossy().to_string();

        // Add to InodeTable
        let attr = crate::vfs::inode::FileAttrBuilder {
            ino,
            size: 0,
            blocks: 0,
            atime: std::time::SystemTime::now(),
            mtime: std::time::SystemTime::now(),
            ctime: std::time::SystemTime::now(),
            crtime: std::time::SystemTime::now(),
            kind: fuser::FileType::RegularFile,
            perm: (mode & !umask) as u16,
            nlink: 1,
            uid: _req.uid(),
            gid: _req.gid(),
            rdev: 0,
            blksize: 4096,
            flags: 0,
        }
        .build();

        let host_path = self.overlay.get_host_path(ino);
        if let Err(e) = std::fs::File::create(&host_path) {
            tracing::error!("Failed to create host file {:?}: {}", host_path, e);
            reply.error(libc::EIO);
            return;
        }

        self.inode_table.insert(crate::vfs::inode::InodeData {
            ino,
            parent,
            name: name_str,
            attr,
            kind: InodeKind::OverlayFile {
                host_path: host_path.to_string_lossy().to_string(),
                size: 0,
            },
            lookup_count: std::sync::atomic::AtomicU64::new(1),
        });

        // Add to parent's children
        if let Some(mut parent_data) = self.inode_table.entries.get_mut(&parent) {
            if let InodeKind::Directory { children } = &mut parent_data.kind {
                children.push(ino);
            }
        }

        let fh = self.next_fh.fetch_add(1, Ordering::SeqCst);
        self.open_files.insert(fh, ino);

        reply.created(&crate::fuse::filesystem::TTL, &attr, 0, fh, 0);
    }

    #[tracing::instrument(skip(self, _req, reply), level = "trace")]
    fn unlink(&mut self, _req: &Request, parent: u64, name: &OsStr, reply: ReplyEmpty) {
        let name_str = name.to_string_lossy().to_string();
        if let Some(ino) = self.inode_table.lookup_child(parent, &name_str) {
            if let Err(e) = self.overlay.create_whiteout(ino) {
                tracing::error!("Failed to create whiteout for {}: {}", ino, e);
                reply.error(libc::EIO);
                return;
            }

            // Update InodeTable
            if let Some(mut data) = self.inode_table.entries.get_mut(&ino) {
                data.kind = InodeKind::Whiteout;
            }

            // Remove from parent
            if let Some(mut parent_data) = self.inode_table.entries.get_mut(&parent) {
                if let InodeKind::Directory { children } = &mut parent_data.kind {
                    children.retain(|&x| x != ino);
                }
            }

            self.inode_table.name_index.remove(&(parent, name_str));
            reply.ok();
        } else {
            reply.error(libc::ENOENT);
        }
    }

    #[tracing::instrument(skip(self, _req, reply), level = "trace")]
    fn mkdir(
        &mut self,
        _req: &Request,
        parent: u64,
        name: &OsStr,
        mode: u32,
        umask: u32,
        reply: ReplyEntry,
    ) {
        let ino = self.inode_table.alloc_ino();
        let name_str = name.to_string_lossy().to_string();

        let attr = crate::vfs::inode::FileAttrBuilder {
            ino,
            size: 4096,
            blocks: 8,
            atime: std::time::SystemTime::now(),
            mtime: std::time::SystemTime::now(),
            ctime: std::time::SystemTime::now(),
            crtime: std::time::SystemTime::now(),
            kind: fuser::FileType::Directory,
            perm: (mode & !umask) as u16,
            nlink: 2,
            uid: _req.uid(),
            gid: _req.gid(),
            rdev: 0,
            blksize: 4096,
            flags: 0,
        }
        .build();

        // Host directory is not really needed since we track tree in InodeTable,
        // but we can create it to be consistent or just leave it out.
        // For directories, we just add them to the table.

        self.inode_table.insert(crate::vfs::inode::InodeData {
            ino,
            parent,
            name: name_str,
            attr,
            kind: InodeKind::Directory {
                children: Vec::new(),
            },
            lookup_count: std::sync::atomic::AtomicU64::new(1),
        });

        if let Some(mut parent_data) = self.inode_table.entries.get_mut(&parent) {
            if let InodeKind::Directory { children } = &mut parent_data.kind {
                children.push(ino);
            }
        }

        reply.entry(&crate::fuse::filesystem::TTL, &attr, 0);
    }

    #[tracing::instrument(skip(self, _req, reply), level = "trace")]
    fn rmdir(&mut self, _req: &Request, parent: u64, name: &OsStr, reply: ReplyEmpty) {
        // Rmdir is same as unlink in our overlay model. Whiteout is created.
        self.unlink(_req, parent, name, reply);
    }

    #[tracing::instrument(skip(self, _req, reply), level = "trace")]
    fn rename(
        &mut self,
        _req: &Request,
        parent: u64,
        name: &OsStr,
        newparent: u64,
        newname: &OsStr,
        flags: u32,
        reply: ReplyEmpty,
    ) {
        let name_str = name.to_string_lossy().to_string();
        let newname_str = newname.to_string_lossy().to_string();

        if let Some(ino) = self.inode_table.lookup_child(parent, &name_str) {
            // Remove from old parent
            if let Some(mut old_parent_data) = self.inode_table.entries.get_mut(&parent) {
                if let InodeKind::Directory { children } = &mut old_parent_data.kind {
                    children.retain(|&x| x != ino);
                }
            }
            self.inode_table
                .name_index
                .remove(&(parent, name_str.clone()));

            // Add whiteout in old parent
            let whiteout_ino = self.inode_table.alloc_ino();
            self.inode_table.insert(crate::vfs::inode::InodeData {
                ino: whiteout_ino,
                parent,
                name: name_str.clone(),
                attr: crate::vfs::inode::default_dir_attr(whiteout_ino),
                kind: InodeKind::Whiteout,
                lookup_count: std::sync::atomic::AtomicU64::new(0),
            });
            if let Some(mut old_parent_data) = self.inode_table.entries.get_mut(&parent) {
                if let InodeKind::Directory { children } = &mut old_parent_data.kind {
                    children.push(whiteout_ino);
                }
            }
            if let Err(e) = self.overlay.create_whiteout(whiteout_ino) {
                tracing::warn!("Failed to write whiteout to disk: {}", e);
            }

            // Update inode and add to new parent
            if let Some(mut data) = self.inode_table.entries.get_mut(&ino) {
                data.parent = newparent;
                data.name = newname_str.clone();
            }

            if let Some(mut new_parent_data) = self.inode_table.entries.get_mut(&newparent) {
                if let InodeKind::Directory { children } = &mut new_parent_data.kind {
                    children.push(ino);
                }
            }
            self.inode_table
                .name_index
                .insert((newparent, newname_str.clone()), ino);

            reply.ok();
        } else {
            reply.error(libc::ENOENT);
        }
    }

    #[tracing::instrument(skip(self, _req, reply), level = "trace")]
    fn setattr(
        &mut self,
        _req: &Request,
        ino: u64,
        mode: Option<u32>,
        uid: Option<u32>,
        gid: Option<u32>,
        size: Option<u64>,
        atime: Option<fuser::TimeOrNow>,
        mtime: Option<fuser::TimeOrNow>,
        _ctime: Option<std::time::SystemTime>,
        fh: Option<u64>,
        _crtime: Option<std::time::SystemTime>,
        _chgtime: Option<std::time::SystemTime>,
        _bkuptime: Option<std::time::SystemTime>,
        flags: Option<u32>,
        reply: ReplyAttr,
    ) {
        // Needs copy up!
        let mut needs_copy_up = false;
        let mut file_size = 0;
        let mut content_ref = None;
        if let Some(data) = self.inode_table.entries.get(&ino) {
            if let InodeKind::RegularFile {
                content_ref: cr,
                size: s,
            } = &data.kind
            {
                needs_copy_up = true;
                file_size = *s;
                content_ref = Some(cr.clone());
            }
        }

        if needs_copy_up {
            if let Some(cr) = content_ref {
                if let Ok(host_path) =
                    self.overlay
                        .copy_up(self.archive_reader.as_ref(), &cr, ino, file_size)
                {
                    if let Some(mut data) = self.inode_table.entries.get_mut(&ino) {
                        data.kind = InodeKind::OverlayFile {
                            host_path: host_path.to_string_lossy().to_string(),
                            size: file_size,
                        };
                    }
                }
            }
        }

        if let Some(mut data) = self.inode_table.entries.get_mut(&ino) {
            if let Some(m) = mode {
                data.attr.perm = m as u16;
            }
            if let Some(u) = uid {
                data.attr.uid = u;
            }
            if let Some(g) = gid {
                data.attr.gid = g;
            }
            if let Some(s) = size {
                data.attr.size = s;
                if let InodeKind::OverlayFile {
                    size: ref mut os,
                    host_path,
                } = &mut data.kind
                {
                    *os = s;
                    // Truncate host file
                    if let Ok(f) = std::fs::File::open(host_path) {
                        let _ = f.set_len(s);
                    }
                }
            }
            if let Some(m) = mtime {
                data.attr.mtime = match m {
                    fuser::TimeOrNow::SpecificTime(t) => t,
                    fuser::TimeOrNow::Now => std::time::SystemTime::now(),
                };
            }
            if let Some(a) = atime {
                data.attr.atime = match a {
                    fuser::TimeOrNow::SpecificTime(t) => t,
                    fuser::TimeOrNow::Now => std::time::SystemTime::now(),
                };
            }

            self.attr_cache.insert(ino, data.attr);
            reply.attr(&crate::fuse::filesystem::TTL, &data.attr);
        } else {
            reply.error(libc::ENOENT);
        }
    }

    #[tracing::instrument(skip(self, _req, reply), level = "trace")]
    fn readdirplus(
        &mut self,
        _req: &Request,
        ino: u64,
        _fh: u64,
        offset: i64,
        mut reply: ReplyDirectoryPlus,
    ) {
        match self.inode_table.read_dir(ino) {
            Ok(entries) => {
                for (i, (child_ino, name, _)) in
                    entries.into_iter().enumerate().skip(offset as usize)
                {
                    if let Some(child_data) = self.inode_table.get(child_ino) {
                        let next_offset = (i + 1) as i64;
                        if reply.add(child_ino, next_offset, &name, &TTL, &child_data.attr, 0) {
                            break;
                        }
                    }
                }
                reply.ok();
            }
            Err(e) => crate::fuse::reply::reply_err(|err| reply.error(err), e),
        }
    }
}

impl Drop for ArcPeekFs {
    fn drop(&mut self) {
        tracing::info!(
            "ArcPeekFs dropped, saving inode tree to {:?}",
            self.cache_path
        );
        if let Err(e) = self.inode_table.save_to_disk(&self.cache_path) {
            tracing::error!("Failed to save inode tree: {}", e);
        }
    }
}
