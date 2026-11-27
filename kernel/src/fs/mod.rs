//! Virtual file system: mount table, path resolution and open files.
//!
//! Mounts: `/sys` (initrd tar, read only), `/tmp` (ramfs), `/home` (ext4 on
//! the first disk), `/usb` (FAT32 or ext4 on a USB flash drive).

pub mod ext4;
pub mod fat;
pub mod initrd;
pub mod ramfs;

use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;

use crate::sched::Mutex;
use crate::sync::SpinLock;
use abi::{DirEntry, Stat, err};

pub type FsResult<T> = Result<T, isize>;

use crate::users::{self, Cred, R, W, X};

/// Owner and permission bits of a new file or directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Owner {
    pub uid: u32,
    pub gid: u32,
    pub perm: u16,
}

impl Owner {
    /// What a process creates: owned by it, 0644 for files, 0755 for directories.
    pub fn of(c: Cred, dir: bool) -> Owner {
        Owner { uid: c.uid, gid: c.gid, perm: if dir { 0o755 } else { 0o644 } }
    }
}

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
    /// Create `name`; `owner` `None` means "like this directory" (file
    /// systems without owners ignore it).
    fn create(&self, _name: &str, _dir: bool, _owner: Option<Owner>) -> FsResult<Arc<dyn Inode>> {
        Err(-err::EROFS)
    }
    /// Change permission bits and/or owner (`EPERM` where the file system
    /// has no owners, such as FAT).
    fn set_attr(&self, _perm: Option<u16>, _owner: Option<(u32, u32)>) -> FsResult<()> {
        Err(-err::EPERM)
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
    /// The target of this symbolic link (`EINVAL` if it is not one).
    fn readlink(&self) -> FsResult<String> {
        Err(-err::EINVAL)
    }
    /// Create symbolic link `name` -> `target` in this directory
    /// (`EPERM` on file systems without links, such as FAT).
    fn symlink(&self, _name: &str, _target: &str, _owner: Option<(u32, u32)>) -> FsResult<Arc<dyn Inode>> {
        Err(-err::EPERM)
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
    // Sync without holding MOUNTS (see `lookup`).
    let fs = MOUNTS.lock().iter().find(|x| x.path == path).map(|x| x.fs.clone());
    if let Some(f) = &fs {
        let _ = f.sync();
    }
    let mut m = MOUNTS.lock();
    let before = m.len();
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
        Stat { is_dir: 1, read_only: 1, mode: 0o755, ..Default::default() }
    }
    fn lookup(&self, name: &str) -> FsResult<Arc<dyn Inode>> {
        let want = alloc::format!("/{}", name);
        let fs = MOUNTS.lock().iter().find(|x| x.path == want).map(|x| x.fs.clone()).ok_or(-err::ENOENT)?;
        Ok(fs.root())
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
///
/// Never call into a file system while holding `MOUNTS`: it is a spin lock
/// (interrupts off), and a file system may sleep (ext4 and FAT take a mutex
/// that a disk check holds for seconds). That used to deadlock the machine
/// during a repair of the mounted /home: a lookup slept holding `MOUNTS`, the
/// flusher spun on it with interrupts off, and the disk interrupt the repair
/// waited for never came.
pub fn lookup(path: &str) -> FsResult<Arc<dyn Inode>> {
    resolve(path, true, None)
}

/// Like [`lookup`], but a symbolic link as the last component is returned
/// itself (for `READLINK` and `lstat`-like uses).
pub fn lookup_nofollow(path: &str) -> FsResult<Arc<dyn Inode>> {
    resolve(path, false, None)
}

/// Most symbolic links followed while resolving one path (then `ELOOP`).
const MAX_LINK_HOPS: usize = 40;

/// Walk `path` component by component, following symbolic links: a link in the
/// middle always, the last one if `follow_last`. A link's target is resolved
/// against the directory holding the link (or `/` if absolute), then the walk
/// restarts with the rest of the path; paths stay lexical (`..` is resolved
/// textually, as everywhere in the VFS).
///
/// With credentials, every directory walked through must be searchable
/// (`X`) by them, else `EACCES`.
fn resolve(path: &str, follow_last: bool, cred: Option<Cred>) -> FsResult<Arc<dyn Inode>> {
    let mut path = String::from(path);
    let mut hops = 0;
    'restart: loop {
        let (mut cur, start) = mount_root(&path);
        let comps: Vec<String> = path[start..].split('/').filter(|c| !c.is_empty()).map(String::from).collect();
        let mut walked = String::from(&path[..start]);
        for (i, comp) in comps.iter().enumerate() {
            if let Some(c) = cred
                && !users::may(c, &cur.stat(), X)
            {
                return Err(-err::EACCES);
            }
            let next = cur.lookup(comp)?;
            let last = i + 1 == comps.len();
            if (!last || follow_last) && next.stat().is_link != 0 {
                hops += 1;
                if hops > MAX_LINK_HOPS {
                    return Err(-err::ELOOP);
                }
                let target = next.readlink()?;
                let rest = comps[i + 1..].join("/");
                let dir = if walked.is_empty() { String::from("/") } else { walked.clone() };
                path = normalize(&dir, &alloc::format!("{}/{}", target, rest));
                continue 'restart;
            }
            if !walked.ends_with('/') {
                walked.push('/');
            }
            walked.push_str(comp);
            cur = next;
        }
        return Ok(cur);
    }
}

/// The root inode of the mount holding `path` and the length of the mount path
/// (or the virtual root directory and 0).
fn mount_root(path: &str) -> (Arc<dyn Inode>, usize) {
    let found = {
        let m = MOUNTS.lock();
        m.iter()
            .find(|x| path == x.path || (path.starts_with(&x.path) && path.as_bytes().get(x.path.len()) == Some(&b'/')))
            .map(|x| (x.fs.clone(), x.path.len()))
    };
    match found {
        Some((fs, n)) => (fs.root(), n),
        None => (Arc::new(RootDir) as Arc<dyn Inode>, 0),
    }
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
    dir.create(n, true, kernel_owner(path, true))?;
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
    pub flags: usize,
    pub offset: SpinLock<u64>,
    /// Directory listing snapshot for readdir.
    pub dir: SpinLock<Option<(Vec<DirEntry>, usize)>>,
}

impl OpenFile {
    /// An open file on `inode` at offset 0.
    pub fn new(inode: Arc<dyn Inode>, flags: usize) -> OpenFile {
        OpenFile { inode, flags, offset: SpinLock::new(0), dir: SpinLock::new(None) }
    }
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
        // The size comes from the file system, which may sleep: ask before
        // taking the offset's spin lock (interrupts are off while it is held).
        let end = if whence == abi::seek::END { self.inode.stat().size as i64 } else { 0 };
        let mut o = self.offset.lock();
        let base = match whence {
            abi::seek::SET => 0i64,
            abi::seek::CUR => *o as i64,
            abi::seek::END => end,
            _ => return Err(-err::EINVAL),
        };
        // An offset that overflows is as invalid as a negative one.
        let n = base.checked_add(off).filter(|&n| n >= 0).ok_or(-err::EINVAL)?;
        *o = n as u64;
        Ok(*o)
    }
    pub fn readdir(&self, max: usize) -> FsResult<Vec<DirEntry>> {
        // Read the entries without the spin lock held: the file system may
        // sleep (with two readers at once, the second one's list is dropped).
        if self.dir.lock().is_none() {
            let ents = self.inode.readdir()?;
            let mut d = self.dir.lock();
            if d.is_none() {
                *d = Some((ents, 0));
            }
        }
        let mut d = self.dir.lock();
        let Some((ents, pos)) = d.as_mut() else { return Ok(Vec::new()) };
        let end = (*pos + max).min(ents.len());
        let out = ents[*pos..end].to_vec();
        *pos = end;
        Ok(out)
    }
}

pub fn open(path: &str, flags: usize) -> FsResult<Arc<OpenFile>> {
    open_inner(path, flags, None)
}

/// What the kernel creates in `/home` (settings, crash reports, the standard
/// folders) belongs to the desktop's account; elsewhere, and for the private
/// `/home/.ochre`, it is owned like its directory.
fn kernel_owner(path: &str, dir: bool) -> Option<Owner> {
    let home = path.starts_with("/home/") && !path.starts_with("/home/.ochre");
    home.then(|| Owner::of(Cred::USER, dir))
}

fn open_inner(path: &str, flags: usize, cred: Option<Cred>) -> FsResult<Arc<OpenFile>> {
    use abi::open::*;
    let owner = cred.map(|c| Owner::of(c, false));
    let ino = match resolve(path, true, cred) {
        Ok(i) => {
            if let Some(c) = cred {
                // Without READ or WRITE a file is opened for reading.
                let mut want = 0;
                if flags & READ != 0 || flags & (READ | WRITE) == 0 {
                    want |= R;
                }
                if flags & WRITE != 0 {
                    want |= W;
                }
                if !users::may(c, &i.stat(), want) {
                    return Err(-err::EACCES);
                }
            }
            if flags & CREATE != 0 && flags & DIRECTORY == 0 && i.stat().is_dir != 0 && flags & WRITE != 0 {
                return Err(-err::EISDIR);
            }
            i
        }
        Err(e) if e == -err::ENOENT && flags & CREATE != 0 => {
            let _g = FS_LOCK.lock();
            let (p, n) = split_parent(path)?;
            let dir = resolve(p, true, cred)?;
            if let Some(c) = cred
                && !users::may(c, &dir.stat(), W | X)
            {
                return Err(-err::EACCES);
            }
            match dir.lookup(n) {
                Ok(i) => i,
                Err(_) => dir.create(n, false, owner.or(kernel_owner(path, false)))?,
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
    Ok(Arc::new(OpenFile { inode: ino, flags: fl, offset: SpinLock::new(0), dir: SpinLock::new(None) }))
}

pub fn stat(path: &str) -> FsResult<Stat> {
    Ok(lookup(path)?.stat())
}

// ---- checked operations (system calls) ------------------------------------------------
//
// The functions above are the kernel's own and check nothing. These act for a
// process: directories on the way must be searchable, and the usual Unix rules
// apply (write and search permission on the directory to create, remove or
// rename an entry; in a sticky directory only the entry's owner, the
// directory's owner or root may remove or rename it).

/// Directory `p` for changing its entries: searchable and writable by `c`.
fn writable_dir(c: Cred, p: &str) -> FsResult<Arc<dyn Inode>> {
    let dir = resolve(p, true, Some(c))?;
    let st = dir.stat();
    if st.is_dir == 0 {
        return Err(-err::ENOTDIR);
    }
    if !users::may(c, &st, W | X) {
        return Err(-err::EACCES);
    }
    Ok(dir)
}

/// The sticky-directory rule for removing or replacing entry `n` of `dir`.
fn sticky_ok(c: Cred, dir: &Arc<dyn Inode>, n: &str) -> FsResult<()> {
    let ds = dir.stat();
    if c.is_root() || ds.mode & abi::user::S_ISVTX == 0 || ds.uid == c.uid {
        return Ok(());
    }
    match dir.lookup(n) {
        Ok(e) if e.stat().uid != c.uid => Err(-err::EPERM),
        _ => Ok(()),
    }
}

pub fn lookup_as(c: Cred, path: &str) -> FsResult<Arc<dyn Inode>> {
    resolve(path, true, Some(c))
}

pub fn lookup_nofollow_as(c: Cred, path: &str) -> FsResult<Arc<dyn Inode>> {
    resolve(path, false, Some(c))
}

pub fn open_as(c: Cred, path: &str, flags: usize) -> FsResult<Arc<OpenFile>> {
    open_inner(path, flags, Some(c))
}

pub fn mkdir_as(c: Cred, path: &str) -> FsResult<()> {
    let _g = FS_LOCK.lock();
    let (p, n) = split_parent(path)?;
    let dir = writable_dir(c, p)?;
    if dir.lookup(n).is_ok() {
        return Err(-err::EEXIST);
    }
    dir.create(n, true, Some(Owner::of(c, true)))?;
    Ok(())
}

pub fn unlink_as(c: Cred, path: &str) -> FsResult<()> {
    let _g = FS_LOCK.lock();
    let (p, n) = split_parent(path)?;
    let dir = writable_dir(c, p)?;
    sticky_ok(c, &dir, n)?;
    dir.unlink(n)
}

pub fn rename_as(c: Cred, old: &str, new: &str) -> FsResult<()> {
    let _g = FS_LOCK.lock();
    let (op, on) = split_parent(old)?;
    let (np, nn) = split_parent(new)?;
    let odir = writable_dir(c, op)?;
    let ndir = writable_dir(c, np)?;
    sticky_ok(c, &odir, on)?;
    sticky_ok(c, &ndir, nn)?;
    if mount_of(old) != mount_of(new) {
        return Err(-err::EXDEV);
    }
    odir.rename(on, &ndir, nn)
}

pub fn symlink_as(c: Cred, target: &str, link: &str) -> FsResult<()> {
    if target.is_empty() || target.contains('\0') {
        return Err(-err::EINVAL);
    }
    let _g = FS_LOCK.lock();
    let (p, n) = split_parent(link)?;
    let dir = writable_dir(c, p)?;
    if dir.lookup(n).is_ok() {
        return Err(-err::EEXIST);
    }
    dir.symlink(n, target, Some((c.uid, c.gid))).map(|_| ())
}

/// `CHMOD`: the owner or root; only permission bits.
pub fn chmod_as(c: Cred, path: &str, mode: usize) -> FsResult<()> {
    if mode & !0o7777 != 0 {
        return Err(-err::EINVAL);
    }
    let i = resolve(path, true, Some(c))?;
    if !c.is_root() && i.stat().uid != c.uid {
        return Err(-err::EPERM);
    }
    let _g = FS_LOCK.lock();
    i.set_attr(Some(mode as u16), None)
}

/// `CHOWN`: root only (giving files away would let users plant files in
/// each other's names). `KEEP` leaves an id unchanged.
pub fn chown_as(c: Cred, path: &str, uid: u32, gid: u32) -> FsResult<()> {
    if !c.is_root() {
        return Err(-err::EPERM);
    }
    let i = resolve(path, true, Some(c))?;
    let st = i.stat();
    let uid = if uid == abi::user::KEEP { st.uid } else { uid };
    let gid = if gid == abi::user::KEEP { st.gid } else { gid };
    let _g = FS_LOCK.lock();
    i.set_attr(None, Some((uid, gid)))
}
