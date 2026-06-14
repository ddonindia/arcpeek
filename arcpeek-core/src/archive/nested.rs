use crate::archive::ArchiveReader;
use crate::vfs::inode::ContentRef;
use std::io::{Read, Seek, SeekFrom};
use std::sync::Arc;

pub struct NestedIo {
    reader: Arc<dyn ArchiveReader>,
    content_ref: ContentRef,
    size: u64,
    offset: u64,
}

impl NestedIo {
    pub fn new(reader: Arc<dyn ArchiveReader>, content_ref: ContentRef, size: u64) -> Self {
        Self {
            reader,
            content_ref,
            size,
            offset: 0,
        }
    }
}

impl Read for NestedIo {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.offset >= self.size {
            return Ok(0);
        }
        let read_size = std::cmp::min(buf.len() as u64, self.size - self.offset) as usize;
        let data = self.reader.read_content(&self.content_ref, self.offset, read_size)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
        
        let n = data.len();
        buf[..n].copy_from_slice(&data);
        self.offset += n as u64;
        Ok(n)
    }
}

impl Seek for NestedIo {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        let new_offset = match pos {
            SeekFrom::Start(off) => off as i64,
            SeekFrom::Current(off) => self.offset as i64 + off,
            SeekFrom::End(off) => self.size as i64 + off,
        };

        if new_offset < 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "Invalid seek"));
        }
        
        self.offset = new_offset as u64;
        Ok(self.offset)
    }
}
