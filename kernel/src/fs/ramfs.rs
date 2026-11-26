//! In-memory filesystem used for `/tmp`.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;

use super::{FileSystem, FsResult, Inode, Owner, dirent};
use crate::sync::SpinLock;
use abi::{DirEntry, Stat, err};

enum Content {
    File(Vec<u8>),
    Dir(BTreeMap<String, Arc<RamInode>>),
    /// Symbolic link and its target.
    Link(String),
}

pub struct RamInode {
    content: SpinLock<Content>,
    mtime: SpinLock<u64>,
    /// Owner, group, permission bits.
    attr: SpinLock<(u32, u32, u16)>,
}

impl RamInode {
    fn new(dir: bool, o: Owner) -> Arc<RamInode> {
        Arc::new(RamInode {
            content: SpinLock::new(if dir { Content::Dir(BTreeMap::new()) } else { Content::File(Vec::new()) }),
            mtime: SpinLock::new(crate::time::unix_time()),
            attr: SpinLock::new((o.uid, o.gid, o.perm)),
        })
    }
    /// A new child's owner: as given, or like this directory.
    fn child_owner(&self, dir: bool, owner: Option<Owner>) -> Owner {
        owner.unwrap_or_else(|| {
            let (uid, gid, _) = *self.attr.lock();
            Owner { uid, gid, perm: if dir { 0o755 } else { 0o644 } }
        })
    }
    fn touch(&self) {
        *self.mtime.lock() = crate::time::unix_time();
    }
}

/// Grow file data to `len` bytes (zero-filled). Files live in kernel memory,
/// so a size that does not fit, or would take more than half of the free
/// memory, is `ENOSPC`; the allocation itself is fallible. (An unchecked
/// resize here let any program panic the kernel with one write at a huge
/// offset.)
fn grow(d: &mut Vec<u8>, len: u64) -> FsResult<()> {
    let Ok(len) = usize::try_from(len) else { return Err(-err::ENOSPC) };
    if len <= d.len() {
        return Ok(());
    }
    let more = len - d.len();
    let (_, free) = crate::mm::frame::stats();
    if more > free / 2 {
        return Err(-err::ENOSPC);
    }
    d.try_reserve_exact(more).map_err(|_| -err::ENOSPC)?;
    d.resize(len, 0);
    Ok(())
}

impl Inode for RamInode {
    fn stat(&self) -> Stat {
        let m = *self.mtime.lock();
        let (uid, gid, mode) = *self.attr.lock();
        let base = Stat { mtime: m, uid, gid, mode, ..Default::default() };
        match &*self.content.lock() {
            Content::File(d) => Stat { size: d.len() as u64, ..base },
            Content::Dir(_) => Stat { is_dir: 1, ..base },
            Content::Link(t) => Stat { size: t.len() as u64, is_link: 1, ..base },
        }
    }
    fn set_attr(&self, perm: Option<u16>, owner: Option<(u32, u32)>) -> FsResult<()> {
        let mut a = self.attr.lock();
        if let Some(p) = perm {
            a.2 = p;
        }
        if let Some((u, g)) = owner {
            a.0 = u;
            a.1 = g;
        }
        Ok(())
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
            // The VFS follows links before reading or writing.
            Content::Link(_) => Err(-err::EINVAL),
        }
    }
    fn write_at(&self, off: u64, buf: &[u8]) -> FsResult<usize> {
        let r = match &mut *self.content.lock() {
            Content::File(d) => {
                let end = off.checked_add(buf.len() as u64).ok_or(-err::ENOSPC)?;
                grow(d, end)?;
                let off = off as usize;
                d[off..off + buf.len()].copy_from_slice(buf);
                Ok(buf.len())
            }
            Content::Dir(_) => Err(-err::EISDIR),
            // The VFS follows links before reading or writing.
            Content::Link(_) => Err(-err::EINVAL),
        };
        self.touch();
        r
    }
    fn truncate(&self, size: u64) -> FsResult<()> {
        match &mut *self.content.lock() {
            Content::File(d) => {
                if size < d.len() as u64 {
                    d.truncate(size as usize);
                    d.shrink_to_fit();
                } else {
                    grow(d, size)?;
                }
                Ok(())
            }
            Content::Dir(_) => Err(-err::EISDIR),
            // The VFS follows links before reading or writing.
            Content::Link(_) => Err(-err::EINVAL),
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
    fn create(&self, name: &str, dir: bool, owner: Option<Owner>) -> FsResult<Arc<dyn Inode>> {
        let o = self.child_owner(dir, owner);
        let r = match &mut *self.content.lock() {
            Content::Dir(c) => {
                if c.contains_key(name) {
                    return Err(-err::EEXIST);
                }
                let n = RamInode::new(dir, o);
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
                if let Content::Dir(sub) = &*n.content.lock()
                    && !sub.is_empty()
                {
                    return Err(-err::ENOTEMPTY);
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
    fn readlink(&self) -> FsResult<String> {
        match &*self.content.lock() {
            Content::Link(t) => Ok(t.clone()),
            _ => Err(-err::EINVAL),
        }
    }
    fn symlink(&self, name: &str, target: &str, owner: Option<(u32, u32)>) -> FsResult<Arc<dyn Inode>> {
        let o = self.child_owner(false, owner.map(|(uid, gid)| Owner { uid, gid, perm: 0o777 }));
        let r = match &mut *self.content.lock() {
            Content::Dir(c) => {
                if c.contains_key(name) {
                    return Err(-err::EEXIST);
                }
                let n = Arc::new(RamInode {
                    content: SpinLock::new(Content::Link(String::from(target))),
                    mtime: SpinLock::new(crate::time::unix_time()),
                    attr: SpinLock::new((o.uid, o.gid, 0o777)),
                });
                c.insert(String::from(name), n.clone());
                Ok(n as Arc<dyn Inode>)
            }
            _ => Err(-err::ENOTDIR),
        };
        self.touch();
        r
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub struct RamFs {
    root: Arc<RamInode>,
}

impl RamFs {
    /// An empty file system whose root is shared by everyone like `/tmp`:
    /// root-owned, writable by all, sticky (only owners remove their entries).
    pub fn new() -> RamFs {
        RamFs { root: RamInode::new(true, Owner { uid: 0, gid: 0, perm: 0o1777 }) }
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
