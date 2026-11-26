//! In-memory filesystem used for `/tmp`.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;

use super::{FileSystem, FsResult, Inode, dirent};
use crate::sync::SpinLock;
use abi::{DirEntry, Stat, err};

enum Content {
    File(Vec<u8>),
    Dir(BTreeMap<String, Arc<RamInode>>),
}

pub struct RamInode {
    content: SpinLock<Content>,
    mtime: SpinLock<u64>,
}

impl RamInode {
    fn new(dir: bool) -> Arc<RamInode> {
        Arc::new(RamInode {
            content: SpinLock::new(if dir { Content::Dir(BTreeMap::new()) } else { Content::File(Vec::new()) }),
            mtime: SpinLock::new(crate::time::unix_time()),
        })
    }
    fn touch(&self) {
        *self.mtime.lock() = crate::time::unix_time();
    }
}

impl Inode for RamInode {
    fn stat(&self) -> Stat {
        let m = *self.mtime.lock();
        match &*self.content.lock() {
            Content::File(d) => Stat { size: d.len() as u64, mtime: m, ..Default::default() },
            Content::Dir(_) => Stat { is_dir: 1, mtime: m, ..Default::default() },
        }
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> FsResult<usize> {
        match &*self.content.lock() {
            Content::File(d) => {
                let off = off as usize;
                if off >= d.len() {
                    return Ok(0);
                }
                let n = buf.len().min(d.len() - off);
                buf[..n].copy_from_slice(&d[off..off + n]);
                Ok(n)
            }
            Content::Dir(_) => Err(-err::EISDIR),
        }
    }
    fn write_at(&self, off: u64, buf: &[u8]) -> FsResult<usize> {
        let r = match &mut *self.content.lock() {
            Content::File(d) => {
                let off = off as usize;
                if off + buf.len() > d.len() {
                    d.resize(off + buf.len(), 0);
                }
                d[off..off + buf.len()].copy_from_slice(buf);
                Ok(buf.len())
            }
            Content::Dir(_) => Err(-err::EISDIR),
        };
        self.touch();
        r
    }
    fn truncate(&self, size: u64) -> FsResult<()> {
        match &mut *self.content.lock() {
            Content::File(d) => {
                d.resize(size as usize, 0);
                Ok(())
            }
            Content::Dir(_) => Err(-err::EISDIR),
        }
    }
    fn lookup(&self, name: &str) -> FsResult<Arc<dyn Inode>> {
        match &*self.content.lock() {
            Content::Dir(c) => c.get(name).map(|x| x.clone() as Arc<dyn Inode>).ok_or(-err::ENOENT),
            _ => Err(-err::ENOTDIR),
        }
    }
    fn readdir(&self) -> FsResult<Vec<DirEntry>> {
        let entries: Vec<(String, Arc<RamInode>)> = match &*self.content.lock() {
            Content::Dir(c) => c.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            _ => return Err(-err::ENOTDIR),
        };
        Ok(entries
            .iter()
            .map(|(n, i)| {
                let s = i.stat();
                dirent(n, s.size, s.is_dir != 0, s.mtime)
            })
            .collect())
    }
    fn create(&self, name: &str, dir: bool) -> FsResult<Arc<dyn Inode>> {
        let r = match &mut *self.content.lock() {
            Content::Dir(c) => {
                if c.contains_key(name) {
                    return Err(-err::EEXIST);
                }
                let n = RamInode::new(dir);
                c.insert(String::from(name), n.clone());
                Ok(n as Arc<dyn Inode>)
            }
            _ => Err(-err::ENOTDIR),
        };
        self.touch();
        r
    }
    fn unlink(&self, name: &str) -> FsResult<()> {
        match &mut *self.content.lock() {
            Content::Dir(c) => {
                let n = c.get(name).ok_or(-err::ENOENT)?;
                if let Content::Dir(sub) = &*n.content.lock() {
                    if !sub.is_empty() {
                        return Err(-err::ENOTEMPTY);
                    }
                }
                c.remove(name);
                Ok(())
            }
            _ => Err(-err::ENOTDIR),
        }
    }
    fn rename(&self, old: &str, new_dir: &Arc<dyn Inode>, new: &str) -> FsResult<()> {
        let target = new_dir.as_any().downcast_ref::<RamInode>().ok_or(-err::EXDEV)?;
        if core::ptr::eq(self, target) {
            return match &mut *self.content.lock() {
                Content::Dir(c) => {
                    let n = c.remove(old).ok_or(-err::ENOENT)?;
                    c.insert(String::from(new), n);
                    Ok(())
                }
                _ => Err(-err::ENOTDIR),
            };
        }
        let node = match &mut *self.content.lock() {
            Content::Dir(c) => c.remove(old).ok_or(-err::ENOENT)?,
            _ => return Err(-err::ENOTDIR),
        };
        match &mut *target.content.lock() {
            Content::Dir(c) => {
                c.insert(String::from(new), node);
                Ok(())
            }
            _ => Err(-err::ENOTDIR),
        }
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub struct RamFs {
    root: Arc<RamInode>,
}

impl RamFs {
    pub fn new() -> RamFs {
        RamFs { root: RamInode::new(true) }
    }
}

impl FileSystem for RamFs {
    fn root(&self) -> Arc<dyn Inode> {
        self.root.clone()
    }
    fn name(&self) -> &'static str {
        "ramfs"
    }
}
