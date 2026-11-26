//! Virtual file system: mount table, path resolution and open files.
//!
//! Mounts: `/sys` (initrd tar, read only), `/tmp` (ramfs), `/home` (ext4 on
//! the first disk), `/usb` (FAT32 or ext4 on a USB flash drive).

pub mod ext4;
pub mod fat;
pub mod initrd;
pub mod ramfs;

use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;

use crate::sched::Mutex;
use crate::sync::SpinLock;
use abi::{DirEntry, Stat, err};

pub type FsResult<T> = Result<T, isize>;

pub trait Inode: Send + Sync {
    fn stat(&self) -> Stat;
    fn read_at(&self, _off: u64, _buf: &mut [u8]) -> FsResult<usize> {
        Err(-err::EISDIR)
    }
    fn write_at(&self, _off: u64, _buf: &[u8]) -> FsResult<usize> {
        Err(-err::EROFS)
    }
    fn truncate(&self, _size: u64) -> FsResult<()> {
        Err(-err::EROFS)
    }
    fn lookup(&self, _name: &str) -> FsResult<Arc<dyn Inode>> {
        Err(-err::ENOTDIR)
    }
    fn readdir(&self) -> FsResult<Vec<DirEntry>> {
        Err(-err::ENOTDIR)
    }
    fn create(&self, _name: &str, _dir: bool) -> FsResult<Arc<dyn Inode>> {
        Err(-err::EROFS)
    }
    fn unlink(&self, _name: &str) -> FsResult<()> {
        Err(-err::EROFS)
    }
    /// Rename `old` in this directory to `new` in `new_dir` (same filesystem).
    fn rename(&self, _old: &str, _new_dir: &Arc<dyn Inode>, _new: &str) -> FsResult<()> {
        Err(-err::EROFS)
    }
    fn sync(&self) -> FsResult<()> {
        Ok(())
    }
    fn as_any(&self) -> &dyn Any;
}

pub trait FileSystem: Send + Sync {
    fn root(&self) -> Arc<dyn Inode>;
    fn name(&self) -> &'static str;
    fn sync(&self) -> FsResult<()> {
        Ok(())
    }
}

struct Mount {
    path: String,
    fs: Arc<dyn FileSystem>,
    source: String,
}

static MOUNTS: SpinLock<Vec<Mount>> = SpinLock::named("mounts", Vec::new());
/// Serialises metadata-changing operations (simple but safe).
static FS_LOCK: Mutex<()> = Mutex::new(());

pub fn mount(path: &str, fs: Arc<dyn FileSystem>, source: &str) {
    let mut m = MOUNTS.lock();
    m.retain(|x| x.path != path);
    klog!("vfs: mounted {} ({}) on {}", source, fs.name(), path);
    m.push(Mount { path: path.to_string(), fs, source: source.to_string() });
    // longest prefix first
    m.sort_by_key(|x| core::cmp::Reverse(x.path.len()));
}

pub fn unmount(path: &str) -> bool {
    let mut m = MOUNTS.lock();
    let before = m.len();
    if let Some(x) = m.iter().find(|x| x.path == path) {
        let _ = x.fs.sync();
    }
    m.retain(|x| x.path != path);
    before != m.len()
}

pub fn mounts() -> Vec<(String, String, &'static str)> {
    MOUNTS.lock().iter().map(|m| (m.path.clone(), m.source.clone(), m.fs.name())).collect()
}

pub fn sync_all() {
    let fss: Vec<Arc<dyn FileSystem>> = MOUNTS.lock().iter().map(|m| m.fs.clone()).collect();
    for f in fss {
        let _ = f.sync();
    }
}

pub fn sync_all_quiet() -> FsResult<()> {
    sync_all();
    Ok(())
}

/// Write everything and mark the disk volumes as cleanly unmounted
/// (before power off / reboot).
pub fn shutdown_all() {
    sync_all();
    fat::mark_all_clean();
}

/// Background thread that writes dirty filesystem data every few seconds
/// (and marks FAT volumes clean once they are idle, see [`fat`]).
pub fn flusher_main() {
    loop {
        crate::sched::sleep_ms(3000);
        sync_all();
        fat::idle_tick();
    }
}

/// Normalise a path: absolute, no `.`/`..`/empty components.
pub fn normalize(cwd: &str, path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let full = if path.starts_with('/') { String::from(path) } else { alloc::format!("{}/{}", cwd, path) };
    for c in full.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            x => parts.push(x),
        }
    }
    let mut s = String::from("/");
    s.push_str(&parts.join("/"));
    s
}

/// Virtual root directory listing the mount points.
struct RootDir;

impl Inode for RootDir {
    fn stat(&self) -> Stat {
        Stat { is_dir: 1, read_only: 1, ..Default::default() }
    }
    fn lookup(&self, name: &str) -> FsResult<Arc<dyn Inode>> {
        let want = alloc::format!("/{}", name);
        let m = MOUNTS.lock();
        m.iter().find(|x| x.path == want).map(|x| x.fs.root()).ok_or(-err::ENOENT)
    }
    fn readdir(&self) -> FsResult<Vec<DirEntry>> {
        let m = MOUNTS.lock();
        Ok(m.iter().filter(|x| x.path != "/" && x.path.matches('/').count() == 1).map(|x| dirent(&x.path[1..], 0, true, 0)).collect())
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn dirent(name: &str, size: u64, dir: bool, mtime: u64) -> DirEntry {
    let mut d = DirEntry::default();
    let b = name.as_bytes();
    let n = b.len().min(255);
    d.name[..n].copy_from_slice(&b[..n]);
    d.name_len = n as u8;
    d.size = size;
    d.is_dir = dir as u8;
    d.mtime = mtime;
    d
}

/// Resolve an absolute normalised path to an inode.
pub fn lookup(path: &str) -> FsResult<Arc<dyn Inode>> {
    let (root, rest) = {
        let m = MOUNTS.lock();
        let mut found: Option<(Arc<dyn Inode>, String)> = None;
        for x in m.iter() {
            if path == x.path || (path.starts_with(&x.path) && path.as_bytes().get(x.path.len()) == Some(&b'/')) {
                found = Some((x.fs.root(), String::from(&path[x.path.len()..])));
                break;
            }
        }
        match found {
            Some(f) => f,
            None => (Arc::new(RootDir) as Arc<dyn Inode>, String::from(path)),
        }
    };
    let mut cur = root;
    for comp in rest.split('/').filter(|c| !c.is_empty()) {
        cur = cur.lookup(comp)?;
    }
    Ok(cur)
}

fn split_parent(path: &str) -> FsResult<(&str, &str)> {
    let i = path.rfind('/').ok_or(-err::EINVAL)?;
    let parent = if i == 0 { "/" } else { &path[..i] };
    let name = &path[i + 1..];
    if name.is_empty() {
        return Err(-err::EINVAL);
    }
    if name.len() > 255 {
        return Err(-err::ENAMETOOLONG);
    }
    Ok((parent, name))
}

pub fn read_file(path: &str) -> FsResult<Vec<u8>> {
    let ino = lookup(path)?;
    let st = ino.stat();
    if st.is_dir != 0 {
        return Err(-err::EISDIR);
    }
    let mut v = alloc::vec![0u8; st.size as usize];
    let mut off = 0;
    while off < v.len() {
        let n = ino.read_at(off as u64, &mut v[off..])?;
        if n == 0 {
            break;
        }
        off += n;
    }
    v.truncate(off);
    Ok(v)
}

pub fn write_file(path: &str, data: &[u8]) -> FsResult<()> {
    let f = open(path, abi::open::WRITE | abi::open::CREATE | abi::open::TRUNCATE)?;
    let mut off = 0;
    while off < data.len() {
        off += f.write(&data[off..])?;
    }
    f.inode.sync()?;
    Ok(())
}

pub fn mkdir(path: &str) -> FsResult<()> {
    let _g = FS_LOCK.lock();
    let (p, n) = split_parent(path)?;
    let dir = lookup(p)?;
    if dir.lookup(n).is_ok() {
        return Err(-err::EEXIST);
    }
    dir.create(n, true)?;
    Ok(())
}

pub fn unlink(path: &str) -> FsResult<()> {
    let _g = FS_LOCK.lock();
    let (p, n) = split_parent(path)?;
    lookup(p)?.unlink(n)
}

pub fn rename(old: &str, new: &str) -> FsResult<()> {
    let _g = FS_LOCK.lock();
    let (op, on) = split_parent(old)?;
    let (np, nn) = split_parent(new)?;
    let odir = lookup(op)?;
    let ndir = lookup(np)?;
    // Must be on the same mount.
    if mount_of(old) != mount_of(new) {
        return Err(-err::EXDEV);
    }
    odir.rename(on, &ndir, nn)
}

fn mount_of(path: &str) -> String {
    let m = MOUNTS.lock();
    for x in m.iter() {
        if path == x.path || (path.starts_with(&x.path) && path.as_bytes().get(x.path.len()) == Some(&b'/')) {
            return x.path.clone();
        }
    }
    String::from("/")
}

// ---- open files ---------------------------------------------------------------------

pub struct OpenFile {
    pub inode: Arc<dyn Inode>,
    pub path: String,
    pub flags: usize,
    pub offset: SpinLock<u64>,
    /// Directory listing snapshot for readdir.
    pub dir: SpinLock<Option<(Vec<DirEntry>, usize)>>,
}

impl OpenFile {
    pub fn read(&self, buf: &mut [u8]) -> FsResult<usize> {
        if self.flags & abi::open::READ == 0 {
            return Err(-err::EBADF);
        }
        let off = *self.offset.lock();
        let n = self.inode.read_at(off, buf)?;
        *self.offset.lock() = off + n as u64;
        Ok(n)
    }
    pub fn write(&self, buf: &[u8]) -> FsResult<usize> {
        if self.flags & abi::open::WRITE == 0 {
            return Err(-err::EBADF);
        }
        let off = if self.flags & abi::open::APPEND != 0 { self.inode.stat().size } else { *self.offset.lock() };
        let n = self.inode.write_at(off, buf)?;
        *self.offset.lock() = off + n as u64;
        Ok(n)
    }
    pub fn seek(&self, off: i64, whence: usize) -> FsResult<u64> {
        let mut o = self.offset.lock();
        let base = match whence {
            abi::seek::SET => 0i64,
            abi::seek::CUR => *o as i64,
            abi::seek::END => self.inode.stat().size as i64,
            _ => return Err(-err::EINVAL),
        };
        let n = base + off;
        if n < 0 {
            return Err(-err::EINVAL);
        }
        *o = n as u64;
        Ok(*o)
    }
    pub fn readdir(&self, max: usize) -> FsResult<Vec<DirEntry>> {
        let mut d = self.dir.lock();
        if d.is_none() {
            *d = Some((self.inode.readdir()?, 0));
        }
        let (ents, pos) = d.as_mut().unwrap();
        let end = (*pos + max).min(ents.len());
        let out = ents[*pos..end].to_vec();
        *pos = end;
        Ok(out)
    }
}

pub fn open(path: &str, flags: usize) -> FsResult<Arc<OpenFile>> {
    use abi::open::*;
    let ino = match lookup(path) {
        Ok(i) => {
            if flags & CREATE != 0 && flags & DIRECTORY == 0 && i.stat().is_dir != 0 && flags & WRITE != 0 {
                return Err(-err::EISDIR);
            }
            i
        }
        Err(e) if e == -err::ENOENT && flags & CREATE != 0 => {
            let _g = FS_LOCK.lock();
            let (p, n) = split_parent(path)?;
            let dir = lookup(p)?;
            match dir.lookup(n) {
                Ok(i) => i,
                Err(_) => dir.create(n, false)?,
            }
        }
        Err(e) => return Err(e),
    };
    let st = ino.stat();
    if flags & DIRECTORY != 0 && st.is_dir == 0 {
        return Err(-err::ENOTDIR);
    }
    if st.is_dir != 0 && flags & WRITE != 0 {
        return Err(-err::EISDIR);
    }
    if flags & TRUNCATE != 0 && flags & WRITE != 0 {
        ino.truncate(0)?;
    }
    let mut fl = flags;
    if fl & (READ | WRITE) == 0 {
        fl |= READ;
    }
    Ok(Arc::new(OpenFile { inode: ino, path: String::from(path), flags: fl, offset: SpinLock::new(0), dir: SpinLock::new(None) }))
}

pub fn stat(path: &str) -> FsResult<Stat> {
    Ok(lookup(path)?.stat())
}

/// Boxed helper used by filesystems for `as_any`.
pub fn boxed<T: FileSystem + 'static>(fs: T) -> Arc<dyn FileSystem> {
    Arc::new(fs) as Arc<dyn FileSystem>
}

#[allow(dead_code)]
fn _assert_obj_safe(_: Box<dyn Inode>) {}
