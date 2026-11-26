//! Consistency check and repair ("fsck") of ext4 volumes.
//!
//! [`check_device`] checks a volume that is not in use (the caller quiesces
//! a mounted one first) and, with [`CheckOptions::repair`], repairs what can
//! be repaired safely. It works like `e2fsck` in passes:
//!
//! * **superblock and group descriptors**: geometry, checksums; a damaged
//!   primary superblock or descriptor table is restored from a backup copy;
//!   the error state and the journal (a dirty journal is replayed first);
//! * **orphan list**: inodes left by an interrupted delete or truncate are
//!   released or truncated, as Linux would do at mount;
//! * **inodes**: checksums, file types, deletion times, extent trees
//!   (headers, checksums, ordering, bounds: a file pointing at invalid
//!   blocks is truncated there), block maps of ext2/3 files, extended
//!   attribute blocks and their reference counts, `i_blocks` and sizes;
//!   blocks claimed by two files (the second file gets its own copy);
//! * **directories**: block structure (`rec_len` chain, checksum tail),
//!   `htree` indexes (a damaged index is dropped: the folder stays valid as
//!   a plain one), `.` and `..`, entries pointing at free or invalid
//!   inodes, wrong file types, duplicate names, second links to folders;
//! * **connectivity**: every folder must be reachable from the root; lost
//!   folders and files that are in use but have no name go to
//!   `/lost+found` (created if missing), link counts are corrected;
//! * **bitmaps and counters**: block and inode bitmaps are compared with
//!   the use computed from all of the above (and rewritten from it), their
//!   checksums, the free block / inode / folder counts of every group and
//!   of the superblock, unused inode table areas.
//!
//! All changes are first made in a private in-memory overlay of the device:
//! a check (without repair) runs the very same passes and throws the
//! overlay away, so both report the same problems, and nothing is written
//! to a healthy volume or when the damage cannot be repaired (a destroyed
//! root folder, a superblock without a usable backup, a damaged journal
//! that still holds changes). A repair writes the overlay to the device at
//! the end.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;

use crate::bytes::*;
use crate::cache::Kind;
use crate::crc::crc32c_le;
use crate::dir::{FT_DIR, FT_TAIL, ftype_of_mode};
use crate::fs::{Ext4Fs, MountOptions, geometry_ok};
use crate::inode::{FL_INDEX, FL_INLINE_DATA, Inode, ROOT_INO, S_IFDIR, S_IFLNK, S_IFMT, S_IFREG};
use crate::sb::*;
use crate::{BlockDev, Error, ReplayStats, SECTOR_SIZE};

/// Largest volume (in blocks) the checker accepts (its block bitmaps then
/// use at most 16 MiB).
const MAX_CHECK_BLOCKS: u64 = 1 << 26;
/// Largest number of inodes the checker accepts.
const MAX_CHECK_INODES: u32 = 1 << 23;
/// The resize inode (reserved GDT blocks for online resizing).
const RESIZE_INO: u32 = 7;
/// `dir_index` compat feature.
const COMPAT_DIR_INDEX: u32 = 0x20;
/// Extent tree magic.
const EXT_MAGIC: u16 = 0xF30A;
/// Longest initialised extent.
const MAX_INIT_LEN: u64 = 32768;
/// Deepest extent tree accepted.
const MAX_EXT_DEPTH: u16 = 5;
/// Directory links beyond which `dir_nlink` stores 1.
const LINK_MAX: u32 = 65000;
/// Extended attribute block magic.
const XATTR_MAGIC: u32 = 0xEA02_0000;
/// Magic at the end of every orphan file block.
const ORPHAN_BLOCK_MAGIC: u32 = 0x0B10_CA04;
/// Size of an orphan file block's tail (magic + checksum).
const ORPHAN_TAIL: usize = 8;
/// Cache size of the checker's private file system instance.
const CHECK_CACHE_BLOCKS: usize = 1024;

/// Options for [`check_device`].
#[derive(Debug, Clone, Copy)]
pub struct CheckOptions {
    /// Repair the problems found (otherwise the device is only read).
    pub repair: bool,
    /// Current unix time (for deletion times and the last-check time).
    pub clock: fn() -> u64,
}

fn no_clock() -> u64 {
    0
}

impl CheckOptions {
    /// Only check, never write.
    pub const CHECK: CheckOptions = CheckOptions { repair: false, clock: no_clock };
    /// Check and repair.
    pub const REPAIR: CheckOptions = CheckOptions { repair: true, clock: no_clock };
}

/// The kind of a problem found by the checker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueKind {
    /// The superblock is damaged (restored from a backup, or unusable).
    Superblock,
    /// The superblock checksum is wrong.
    SuperblockChecksum,
    /// A group descriptor is damaged (bad locations, flags, unused inode count).
    GroupDesc,
    /// A group descriptor checksum is wrong.
    GroupDescChecksum,
    /// The journal needed recovery or is damaged.
    Journal,
    /// The volume was marked as having errors.
    ErrorState,
    /// Inodes were left on the orphan list.
    Orphans,
    /// An inode checksum is wrong.
    InodeChecksum,
    /// An inode is damaged (invalid type, deletion time).
    BadInode,
    /// An extent tree is damaged (header, checksum, order).
    ExtentTree,
    /// A file refers to blocks outside the volume.
    BadBlock,
    /// Blocks are used by two files (or by a file and the file system).
    CrossLinked,
    /// The size or block count of a file is wrong.
    InodeSize,
    /// An extended attribute block is damaged or its reference count is wrong.
    Xattr,
    /// A directory block is damaged (entry chain).
    DirBlock,
    /// A directory block checksum (or its checksum tail) is wrong.
    DirChecksum,
    /// A directory index (htree) is damaged.
    DirIndex,
    /// A "." or ".." entry is missing or wrong.
    DotEntry,
    /// A directory entry is invalid (free or invalid inode, bad name, type,
    /// duplicate, second link to a folder).
    BadEntry,
    /// The root folder is damaged.
    RootDir,
    /// `/lost+found` is missing.
    LostFound,
    /// A file or folder in use has no name (moved to `/lost+found`).
    Unattached,
    /// A link count is wrong.
    LinkCount,
    /// The block bitmap does not match the blocks in use.
    BlockBitmap,
    /// The inode bitmap does not match the inodes in use.
    InodeBitmap,
    /// A bitmap checksum is wrong.
    BitmapChecksum,
    /// A free block / inode / folder count is wrong.
    FreeCount,
}

impl IssueKind {
    /// A stable identifier (used in [`Report::to_text`]).
    pub fn id(self) -> &'static str {
        match self {
            IssueKind::Superblock => "superblock",
            IssueKind::SuperblockChecksum => "superblock-checksum",
            IssueKind::GroupDesc => "group-desc",
            IssueKind::GroupDescChecksum => "group-desc-checksum",
            IssueKind::Journal => "journal",
            IssueKind::ErrorState => "error-state",
            IssueKind::Orphans => "orphans",
            IssueKind::InodeChecksum => "inode-checksum",
            IssueKind::BadInode => "bad-inode",
            IssueKind::ExtentTree => "extent-tree",
            IssueKind::BadBlock => "bad-block",
            IssueKind::CrossLinked => "cross-linked",
            IssueKind::InodeSize => "inode-size",
            IssueKind::Xattr => "xattr",
            IssueKind::DirBlock => "dir-block",
            IssueKind::DirChecksum => "dir-checksum",
            IssueKind::DirIndex => "dir-index",
            IssueKind::DotEntry => "dot-entry",
            IssueKind::BadEntry => "bad-entry",
            IssueKind::RootDir => "root-dir",
            IssueKind::LostFound => "lost-found",
            IssueKind::Unattached => "unattached",
            IssueKind::LinkCount => "link-count",
            IssueKind::BlockBitmap => "block-bitmap",
            IssueKind::InodeBitmap => "inode-bitmap",
            IssueKind::BitmapChecksum => "bitmap-checksum",
            IssueKind::FreeCount => "free-count",
        }
    }
}

/// One problem found by the checker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    /// What is wrong.
    pub kind: IssueKind,
    /// Path of the affected file or folder ("/" for volume structures;
    /// `<inode N>` if it has no name).
    pub path: String,
    /// Human-readable details (English).
    pub detail: String,
    /// Whether the problem was repaired.
    pub fixed: bool,
}

/// Result of [`check_device`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// Every problem found, in the order found.
    pub issues: Vec<Issue>,
    /// Whether repairs were requested.
    pub repair: bool,
    /// The superblock said the volume had errors.
    pub had_errors: bool,
    /// What replaying the journal did (before the check).
    pub replay: ReplayStats,
    /// Regular files seen.
    pub files: u32,
    /// Directories seen (including the root).
    pub dirs: u32,
    /// Symbolic links, devices, FIFOs and sockets seen.
    pub other: u32,
    /// Blocks on the volume.
    pub blocks: u64,
    /// Free blocks (after repairs).
    pub free_blocks: u64,
    /// Inodes on the volume.
    pub inodes: u32,
    /// Free inodes (after repairs).
    pub free_inodes: u32,
    /// Block size in bytes.
    pub block_size: u32,
    /// Files and folders moved to `/lost+found`.
    pub moved: u32,
}

impl Report {
    /// Number of problems found.
    pub fn problems(&self) -> usize {
        self.issues.len()
    }

    /// Number of problems repaired.
    pub fn fixed(&self) -> usize {
        self.issues.iter().filter(|i| i.fixed).count()
    }

    /// No problems were found.
    pub fn is_clean(&self) -> bool {
        self.issues.is_empty()
    }

    /// Serialise as text: a `summary` line with `key=value` fields (the
    /// same keys as the FAT checker where they apply: blocks are reported as
    /// `clusters`, files moved to lost+found as `lost`), then one `issue`
    /// line per problem with tab-separated kind, fixed (0/1), path and
    /// detail.
    pub fn to_text(&self) -> String {
        let mut s = format!(
            "summary\tfs=ext4\tmode={}\tfiles={}\tdirs={}\tother={}\tclusters={}\tfree={}\tcluster_size={}\tinodes={}\tfree_inodes={}\tlost={}\tjournal={}\terrors={}\tproblems={}\tfixed={}\n",
            if self.repair { "repair" } else { "check" },
            self.files,
            self.dirs,
            self.other,
            self.blocks,
            self.free_blocks,
            self.block_size,
            self.inodes,
            self.free_inodes,
            self.moved,
            self.replay.transactions,
            self.had_errors as u8,
            self.problems(),
            self.fixed()
        );
        for i in &self.issues {
            let clean = |t: &str| t.replace(['\t', '\n'], " ");
            s.push_str(&format!("issue\t{}\t{}\t{}\t{}\n", i.kind.id(), i.fixed as u8, clean(&i.path), clean(&i.detail)));
        }
        s
    }
}

// ---- the overlay device ------------------------------------------------------------------------

/// A copy-on-write view of a device: writes are kept in memory (per
/// sector) and only reach the device with [`Overlay::apply`].
pub(crate) struct Overlay<D: BlockDev> {
    inner: D,
    sectors: RefCell<BTreeMap<u64, [u8; SECTOR_SIZE]>>,
}

impl<D: BlockDev> Overlay<D> {
    fn new(inner: D) -> Self {
        Overlay { inner, sectors: RefCell::new(BTreeMap::new()) }
    }

    /// Write every changed sector to the device (consecutive sectors in one
    /// request) and flush it.
    fn apply(&self) -> Result<(), Error> {
        let map = self.sectors.borrow();
        let mut run: Vec<u8> = Vec::new();
        let mut start = 0u64;
        let mut next = u64::MAX;
        for (&lba, data) in map.iter() {
            if lba != next || run.len() >= 256 * 1024 {
                if !run.is_empty() {
                    self.inner.write(start, &run).map_err(|_| Error::Io)?;
                }
                run.clear();
                start = lba;
            }
            run.extend_from_slice(data);
            next = lba + 1;
        }
        if !run.is_empty() {
            self.inner.write(start, &run).map_err(|_| Error::Io)?;
        }
        self.inner.flush().map_err(|_| Error::Io)
    }

    fn read_raw(&self, byte: u64, len: usize) -> Result<Vec<u8>, Error> {
        let lba = byte / SECTOR_SIZE as u64;
        let skip = (byte % SECTOR_SIZE as u64) as usize;
        let n = (skip + len).div_ceil(SECTOR_SIZE);
        if lba + n as u64 > self.sectors() {
            return Err(Error::Io);
        }
        let mut b = vec![0u8; n * SECTOR_SIZE];
        self.read(lba, &mut b).map_err(|_| Error::Io)?;
        Ok(b[skip..skip + len].to_vec())
    }

    fn write_raw(&self, byte: u64, data: &[u8]) -> Result<(), Error> {
        let lba = byte / SECTOR_SIZE as u64;
        let skip = (byte % SECTOR_SIZE as u64) as usize;
        let n = (skip + data.len()).div_ceil(SECTOR_SIZE);
        let mut b = vec![0u8; n * SECTOR_SIZE];
        self.read(lba, &mut b).map_err(|_| Error::Io)?;
        b[skip..skip + data.len()].copy_from_slice(data);
        self.write(lba, &b).map_err(|_| Error::Io)
    }
}

impl<D: BlockDev> BlockDev for Overlay<D> {
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        self.inner.read(lba, buf)?;
        let n = (buf.len() / SECTOR_SIZE) as u64;
        let map = self.sectors.borrow();
        for (&s, d) in map.range(lba..lba.saturating_add(n)) {
            let o = (s - lba) as usize * SECTOR_SIZE;
            buf[o..o + SECTOR_SIZE].copy_from_slice(d);
        }
        Ok(())
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<(), ()> {
        let n = (buf.len() / SECTOR_SIZE) as u64;
        if lba.checked_add(n).is_none_or(|e| e > self.inner.sectors()) {
            return Err(());
        }
        let mut map = self.sectors.borrow_mut();
        for (i, c) in buf.as_chunks::<SECTOR_SIZE>().0.iter().enumerate() {
            map.insert(lba + i as u64, *c);
        }
        Ok(())
    }
    fn sectors(&self) -> u64 {
        self.inner.sectors()
    }
}

// ---- bookkeeping -----------------------------------------------------------------------------------

/// A plain bitmap.
struct Bits(Vec<u64>);

impl Bits {
    fn new(n: u64) -> Bits {
        Bits(vec![0; (n as usize).div_ceil(64) + 1])
    }
    fn get(&self, i: u64) -> bool {
        self.0.get((i / 64) as usize).is_some_and(|w| w & (1 << (i % 64)) != 0)
    }
    fn set(&mut self, i: u64) {
        if let Some(w) = self.0.get_mut((i / 64) as usize) {
            *w |= 1 << (i % 64);
        }
    }
    fn clear(&mut self, i: u64) {
        if let Some(w) = self.0.get_mut((i / 64) as usize) {
            *w &= !(1 << (i % 64));
        }
    }
}

fn bit(b: &[u8], i: usize) -> bool {
    b[i / 8] & (1 << (i % 8)) != 0
}

fn set_bit(b: &mut [u8], i: usize) {
    b[i / 8] |= 1 << (i % 8);
}

/// A problem waiting for its path to be known.
struct Pending {
    kind: IssueKind,
    /// The inode concerned (0: the volume).
    ino: u32,
    /// With `name`: the entry `name` of directory `dir`.
    dir: u32,
    name: Vec<u8>,
    detail: String,
    fixable: bool,
}

/// One leaf extent (or one block pointer of an ext2/3 file) and where it
/// is stored.
#[derive(Clone, Copy)]
struct Leaf {
    lblk: u64,
    pblk: u64,
    len: u64,
    uninit: bool,
    /// The tree block holding the entry (`None`: the inode itself).
    node: Option<u64>,
    /// Index of the entry in its node (block pointers: word index).
    idx: usize,
}

/// Blocks of one inode found by the walkers.
#[derive(Default)]
struct Walk {
    leaves: Vec<Leaf>,
    /// Extent tree / indirect blocks.
    tree: Vec<u64>,
    /// The file was cut at this logical block (invalid entry).
    cut: Option<u64>,
    /// The inode itself (its `i_block`) was changed.
    changed: bool,
    /// The extent tree root is unusable: the inode must be cleared.
    clear: bool,
    /// Problems found.
    problems: u32,
}

/// Result of checking one extent tree node.
struct NodeOut {
    kept: usize,
    first: Option<u32>,
    stop: bool,
}

/// State of a running check.
struct Ck {
    issues: Vec<Pending>,
    /// Stop: the damage cannot be repaired; nothing is written.
    abort: bool,
    nblocks: u64,
    ninodes: u32,
    first_ino: u32,
    /// Blocks in use (metadata and files).
    used: Bits,
    /// Blocks used by file system metadata.
    meta: Bits,
    /// Blocks claimed twice.
    dup: BTreeSet<u64>,
    /// Inodes in use.
    iused: Bits,
    /// Inodes that are directories.
    idir: Bits,
    /// Directory entry file type of every inode in use.
    itype: Vec<u8>,
    /// Directory entries referring to each inode.
    refs: Vec<u16>,
    /// Inodes in use that need no name (journal, orphan file, quota files).
    special: BTreeSet<u32>,
    /// Directories in use.
    dirs: Vec<u32>,
    /// The directory holding the first entry of each directory.
    parent: BTreeMap<u32, u32>,
    /// Where that entry is: (directory, block, offset).
    parent_entry: BTreeMap<u32, (u32, u64, usize)>,
    /// Inode number in each directory's ".." entry.
    dotdot: BTreeMap<u32, u32>,
    /// A name of each directory and of inodes with problems: (dir, name).
    names: BTreeMap<u32, (u32, Vec<u8>)>,
    /// Inodes mentioned in problems (their names are recorded).
    interesting: BTreeSet<u32>,
    /// Extended attribute blocks and the inodes referring to them.
    xattr: BTreeMap<u64, u32>,
    /// Orphans to truncate: inode -> first logical block to drop.
    truncate: BTreeMap<u32, u64>,
    lost_found: u32,
    moved: u32,
    files: u32,
    ndirs: u32,
    other: u32,
    /// Deletion time for inodes the checker frees.
    dtime: u32,
}

impl Ck {
    fn new() -> Ck {
        Ck {
            issues: Vec::new(),
            abort: false,
            nblocks: 0,
            ninodes: 0,
            first_ino: 11,
            used: Bits::new(0),
            meta: Bits::new(0),
            dup: BTreeSet::new(),
            iused: Bits::new(0),
            idir: Bits::new(0),
            itype: Vec::new(),
            refs: Vec::new(),
            special: BTreeSet::new(),
            dirs: Vec::new(),
            parent: BTreeMap::new(),
            parent_entry: BTreeMap::new(),
            dotdot: BTreeMap::new(),
            names: BTreeMap::new(),
            interesting: BTreeSet::new(),
            xattr: BTreeMap::new(),
            truncate: BTreeMap::new(),
            lost_found: 0,
            moved: 0,
            files: 0,
            ndirs: 0,
            other: 0,
            dtime: 1,
        }
    }

    fn push(&mut self, kind: IssueKind, ino: u32, detail: String, fixable: bool) {
        if ino != 0 {
            self.interesting.insert(ino);
        }
        self.issues.push(Pending { kind, ino, dir: 0, name: Vec::new(), detail, fixable });
    }

    /// A problem the repair fixes.
    fn fix(&mut self, kind: IssueKind, ino: u32, detail: String) {
        self.push(kind, ino, detail, true);
    }

    /// A problem that cannot be repaired.
    fn unfixable(&mut self, kind: IssueKind, ino: u32, detail: String) {
        self.push(kind, ino, detail, false);
    }

    /// A problem with the entry `name` of directory `dir`.
    fn entry(&mut self, kind: IssueKind, dir: u32, name: &[u8], detail: String) {
        self.interesting.insert(dir);
        self.issues.push(Pending { kind, ino: 0, dir, name: name.to_vec(), detail, fixable: true });
    }

    /// Mark blocks as used; returns how many were already in use.
    fn claim(&mut self, start: u64, len: u64) -> u64 {
        let mut dups = 0;
        for b in start..start.saturating_add(len).min(self.nblocks) {
            if self.used.get(b) {
                self.dup.insert(b);
                dups += 1;
            } else {
                self.used.set(b);
            }
        }
        dups
    }

    fn add_ref(&mut self, ino: u32) {
        if let Some(r) = self.refs.get_mut(ino as usize) {
            *r = r.saturating_add(1);
        }
    }

    fn sub_ref(&mut self, ino: u32) {
        if let Some(r) = self.refs.get_mut(ino as usize) {
            *r = r.saturating_sub(1);
        }
    }

    fn refs_of(&self, ino: u32) -> u32 {
        self.refs.get(ino as usize).copied().unwrap_or(0) as u32
    }

    /// Path of an inode, from the names seen in directories.
    fn path_of(&self, ino: u32) -> String {
        if ino == ROOT_INO {
            return "/".to_string();
        }
        let mut parts: Vec<&[u8]> = Vec::new();
        let mut x = ino;
        for _ in 0..4096 {
            if x == ROOT_INO {
                let mut s = String::new();
                for p in parts.iter().rev() {
                    s.push('/');
                    s.push_str(&String::from_utf8_lossy(p));
                }
                return s;
            }
            match self.names.get(&x) {
                Some((p, n)) => {
                    parts.push(n);
                    x = *p;
                }
                None => break,
            }
        }
        format!("<inode {}>", ino)
    }

    /// Find `len` free blocks in a row (for copies of shared blocks).
    fn alloc_run(&mut self, len: u64, goal: u64, first: u64) -> Option<u64> {
        let n = self.nblocks;
        if len == 0 || len > n {
            return None;
        }
        let mut start = goal.clamp(first, n - 1);
        let mut wrapped = false;
        loop {
            if start + len > n {
                if wrapped {
                    return None;
                }
                wrapped = true;
                start = first;
                continue;
            }
            match (start..start + len).find(|&b| self.used.get(b)) {
                None => {
                    for b in start..start + len {
                        self.used.set(b);
                    }
                    return Some(start);
                }
                Some(b) => {
                    start = b + 1;
                    if wrapped && start >= goal {
                        return None;
                    }
                }
            }
        }
    }
}

fn valid_mode(mode: u16) -> bool {
    matches!(mode & S_IFMT, S_IFREG | S_IFDIR | S_IFLNK | 0o020000 | 0o060000 | 0o010000 | 0o140000)
}

fn entry_size(name_len: usize) -> usize {
    (8 + name_len + 3) & !3
}

/// Validate an extent tree node header; `cap` is the number of entries
/// that fit in the node.
fn ext_header(b: &[u8], cap: usize, want_depth: Option<u16>) -> Result<(u16, u16, u16), &'static str> {
    if le16(b, 0) != EXT_MAGIC {
        return Err("bad magic number");
    }
    let (entries, max, depth) = (le16(b, 2), le16(b, 4), le16(b, 6));
    if max as usize > cap || (max as usize) + 2 < cap {
        return Err("bad maximum number of entries");
    }
    if entries > max {
        return Err("more entries than fit");
    }
    if depth > MAX_EXT_DEPTH || want_depth.is_some_and(|d| d != depth) {
        return Err("bad depth");
    }
    Ok((entries, max, depth))
}

/// Whether the 12 bytes at `t` are a directory block checksum tail.
fn is_tail(b: &[u8], t: usize) -> bool {
    le32(b, t) == 0 && le16(b, t + 4) == 12 && b[t + 6] == 0 && b[t + 7] == FT_TAIL
}

// ---- entry point -----------------------------------------------------------------------------------

/// Check the ext4 volume on `dev` (LBA 0 is the start of the volume) and,
/// with `opts.repair`, repair it. The volume must not be in use (flush and
/// lock a mounted volume first, and re-read it afterwards). Returns the
/// report and the device.
///
/// Fails with [`Error::Unsupported`] if the device holds no ext2/3/4 volume,
/// the volume uses features this library cannot write, or it is too large
/// for the checker (more than 64 M blocks or 8 M inodes).
pub fn check_device<D: BlockDev>(dev: D, opts: &CheckOptions) -> Result<(Report, D), Error> {
    let ov = Overlay::new(dev);
    let mut ck = Ck::new();
    let mut report = Report { repair: opts.repair, ..Report::default() };
    if !prepare(&ov, &mut ck)? {
        // No usable superblock or descriptor table.
        report.issues = finish_issues(&ck, false);
        return Ok((report, ov.inner));
    }
    let mut fs = Ext4Fs::open(ov, MountOptions { cache_blocks: CHECK_CACHE_BLOCKS, read_only: false }, true)?;
    fs.set_clock(opts.clock);
    report.had_errors = fs.sb.state() & STATE_ERROR != 0;
    report.replay = fs.replay;
    fs.run_check(&mut ck)?;
    report.files = ck.files;
    report.dirs = ck.ndirs;
    report.other = ck.other;
    report.blocks = fs.sb.blocks_count();
    report.free_blocks = fs.sb.free_blocks();
    report.inodes = fs.sb.inodes_count();
    report.free_inodes = fs.sb.free_inodes();
    report.block_size = fs.bs as u32;
    report.moved = ck.moved;
    let apply = opts.repair && !ck.abort;
    report.issues = finish_issues(&ck, apply);
    let ov = fs.dev;
    if apply && !ov.sectors.borrow().is_empty() {
        ov.apply()?;
    }
    Ok((report, ov.inner))
}

fn finish_issues(ck: &Ck, applied: bool) -> Vec<Issue> {
    ck.issues
        .iter()
        .map(|p| {
            let path = if p.dir != 0 {
                let d = ck.path_of(p.dir);
                let n = String::from_utf8_lossy(&p.name);
                if d == "/" { format!("/{}", n) } else { format!("{}/{}", d, n) }
            } else if p.ino != 0 {
                ck.path_of(p.ino)
            } else {
                "/".to_string()
            };
            Issue { kind: p.kind, path, detail: p.detail.clone(), fixed: applied && p.fixable }
        })
        .collect()
}

/// Whether a superblock can be used: magic, geometry, checksum and the
/// fields the checker relies on.
fn sb_usable(sb: &Superblock, sectors: u64) -> bool {
    sb.magic() == EXT4_MAGIC
        && geometry_ok(sb, sectors).is_ok()
        && sb.log_cluster_size() == sb.log_block_size()
        && sb.first_ino() >= 11
        && sb.first_ino() < sb.inodes_count()
}

/// The group descriptors of `raw` (the table) are usable: every bitmap and
/// inode table lies inside the volume. Returns (usable, checksums ok).
fn gdt_usable(sb: &Superblock, raw: &[u8], groups: u32) -> (bool, bool) {
    let ds = sb.desc_size();
    let bs = 1024u64 << sb.log_block_size();
    let itb = (sb.inodes_per_group() as u64 * sb.inode_size() as u64).div_ceil(bs);
    let (lo, hi) = (sb.first_data_block() as u64, sb.blocks_count());
    let mut csums = true;
    for g in 0..groups {
        let gd = GroupDesc::new(&raw[g as usize * ds..(g as usize + 1) * ds]);
        let ok = |b: u64, n: u64| b >= lo.max(1) && b.checked_add(n).is_some_and(|e| e <= hi);
        if !ok(gd.block_bitmap(), 1) || !ok(gd.inode_bitmap(), 1) || !ok(gd.inode_table(), itb) {
            return (false, false);
        }
        if !gd.checksum_ok(sb, g) {
            csums = false;
        }
    }
    (true, csums)
}

/// Check the superblock and the group descriptor table before the volume
/// is opened; restore them from backups into the overlay if needed.
/// Returns false if the volume cannot be used at all.
fn prepare<D: BlockDev>(dev: &Overlay<D>, ck: &mut Ck) -> Result<bool, Error> {
    let sectors = dev.sectors();
    if sectors < 4 {
        return Err(Error::Unsupported);
    }
    let primary = Superblock::from_bytes(&dev.read_raw(1024, 1024)?);
    let mut sb = primary.clone();
    if !sb_usable(&primary, sectors) {
        // Look for a backup in the first groups that have one, for every
        // block size (blocks per group default to 8 x block size).
        let mut found = None;
        'search: for log in 0..=6u32 {
            let bs = 1024u64 << log;
            let bpg = bs * 8;
            for g in [1u64, 3, 5, 7, 9, 25, 27] {
                let blk = g * bpg + if bs == 1024 { 1 } else { 0 };
                let byte = blk * bs;
                if byte + 1024 > sectors * SECTOR_SIZE as u64 {
                    break;
                }
                let b = Superblock::from_bytes(&dev.read_raw(byte, 1024)?);
                if sb_usable(&b, sectors)
                    && b.log_block_size() == log
                    && b.checksum_ok()
                    && b.first_data_block() as u64 + g * b.blocks_per_group() as u64 == blk
                {
                    found = Some((b, g));
                    break 'search;
                }
            }
        }
        let Some((mut b, g)) = found else {
            if primary.magic() != EXT4_MAGIC {
                return Err(Error::Unsupported);
            }
            ck.unfixable(IssueKind::Superblock, 0, "the superblock is damaged and no usable backup copy was found".into());
            return Ok(false);
        };
        b.set_block_group_nr(0);
        b.update_checksum();
        dev.write_raw(1024, &b.raw)?;
        ck.fix(IssueKind::Superblock, 0, format!("the superblock is damaged; restored from the backup copy in group {}", g));
        sb = b;
    } else if !sb.checksum_ok() {
        sb.update_checksum();
        dev.write_raw(1024, &sb.raw)?;
        ck.fix(IssueKind::SuperblockChecksum, 0, "the superblock checksum is wrong".into());
    }
    if sb.has_incompat(!(INCOMPAT_WRITE | INCOMPAT_RECOVER))
        || sb.has_ro_compat(!RO_COMPAT_WRITE)
        || (sb.has_compat(COMPAT_HAS_JOURNAL) && sb.journal_inum() == 0)
    {
        return Err(Error::Unsupported);
    }
    if sb.blocks_count() > MAX_CHECK_BLOCKS || sb.inodes_count() > MAX_CHECK_INODES {
        return Err(Error::Unsupported);
    }
    // Group descriptors.
    let bs = 1024u64 << sb.log_block_size();
    let groups = (sb.blocks_count() - sb.first_data_block() as u64).div_ceil(sb.blocks_per_group() as u64) as u32;
    let gdt_len = groups as usize * sb.desc_size();
    let gdt_at = |g: u64| (sb.first_data_block() as u64 + g * sb.blocks_per_group() as u64 + 1) * bs;
    let raw = dev.read_raw(gdt_at(0), gdt_len)?;
    if !gdt_usable(&sb, &raw, groups).0 {
        let mut restored = false;
        for g in (1..groups.min(50)).filter(|&g| group_has_super(&sb, g)) {
            let Ok(b) = dev.read_raw(gdt_at(g as u64), gdt_len) else { continue };
            if gdt_usable(&sb, &b, groups).0 {
                dev.write_raw(gdt_at(0), &b)?;
                ck.fix(IssueKind::GroupDesc, 0, format!("the group descriptors are damaged; restored from the backup copy in group {}", g));
                restored = true;
                break;
            }
        }
        if !restored {
            ck.unfixable(IssueKind::GroupDesc, 0, "the group descriptors are damaged and no usable backup copy was found".into());
            return Ok(false);
        }
    }
    Ok(true)
}

// ---- the passes --------------------------------------------------------------------------------------

impl<D: BlockDev> Ext4Fs<Overlay<D>> {
    fn run_check(&mut self, ck: &mut Ck) -> Result<(), Error> {
        // The checker writes in place (into the overlay): no transactions.
        self.ro_reason = None;
        if let Some(why) = self.journal_problem {
            if self.sb.has_incompat(INCOMPAT_RECOVER) {
                ck.unfixable(IssueKind::Journal, 0, format!("{} and still holds changes that were not written", why));
                ck.abort = true;
                return Ok(());
            }
            ck.unfixable(IssueKind::Journal, 0, why.into());
        }
        if self.replay.transactions > 0 {
            ck.fix(IssueKind::Journal, 0, format!("the journal held {} transactions that were not written yet (replayed)", self.replay.transactions));
        }
        self.journal = None;
        ck.nblocks = self.sb.blocks_count();
        ck.ninodes = self.sb.inodes_count();
        ck.first_ino = self.sb.first_ino();
        ck.used = Bits::new(ck.nblocks);
        ck.meta = Bits::new(ck.nblocks);
        ck.iused = Bits::new(ck.ninodes as u64 + 1);
        ck.idir = Bits::new(ck.ninodes as u64 + 1);
        ck.itype = vec![0; ck.ninodes as usize + 1];
        ck.refs = vec![0; ck.ninodes as usize + 1];
        let now = self.now().max(0) as u64;
        ck.dtime = now.max(self.sb.wtime() as u64).max(self.sb.inodes_count() as u64).min(u32::MAX as u64) as u32;
        for i in [self.sb.journal_inum(), self.sb.usr_quota_inum(), self.sb.grp_quota_inum(), self.sb.prj_quota_inum()] {
            if i != 0 {
                ck.special.insert(i);
            }
        }
        if self.sb.has_compat(COMPAT_ORPHAN_FILE) && self.sb.orphan_file_inum() != 0 {
            ck.special.insert(self.sb.orphan_file_inum());
        }
        self.ck_orphans(ck)?;
        self.ck_metadata(ck);
        self.ck_inodes(ck)?;
        if ck.abort {
            return Ok(());
        }
        if !ck.dup.is_empty() {
            self.ck_dups(ck)?;
        }
        self.ck_dirs(ck)?;
        if ck.abort {
            return Ok(());
        }
        self.ck_xattr_refs(ck)?;
        self.ck_bitmaps(ck)?;
        self.ck_connect(ck)?;
        self.ck_links(ck)?;
        if ck.abort {
            return Ok(());
        }
        self.ck_names(ck)?;
        let st = self.sb.state();
        if st & STATE_ERROR != 0 {
            ck.fix(IssueKind::ErrorState, 0, "the volume was marked as having errors".into());
        }
        if !ck.issues.is_empty() {
            if ck.issues.iter().all(|i| i.fixable) {
                self.sb.set_state((st & !STATE_ERROR) | STATE_VALID);
                self.sb.clear_error_info();
            }
            if now > 0 {
                self.sb.set_lastcheck(now as u32);
            }
            self.sb.set_mnt_count(0);
            self.sb_dirty = true;
        }
        self.commit()
    }

    /// Write an inode record (with its checksum) into the cache.
    fn ck_put_inode(&mut self, ind: &mut Inode) -> Result<(), Error> {
        self.write_inode(ind)
    }

    /// Read an inode record without verifying its checksum.
    fn raw_inode(&mut self, ino: u32) -> Result<Inode, Error> {
        let (blk, off) = self.inode_location(ino)?;
        let isz = self.inode_size;
        let b = self.cache.get(&self.dev, blk)?;
        Ok(Inode { ino, raw: b[off..off + isz].to_vec() })
    }

    /// Free an inode the checker found unusable: no links, a deletion
    /// time; its blocks are not claimed, so they become free.
    fn ck_clear_inode(&mut self, ck: &mut Ck, ind: &mut Inode) -> Result<(), Error> {
        ind.set_links(0);
        ind.set_dtime(ck.dtime);
        ck.iused.clear(ind.ino as u64);
        ck.idir.clear(ind.ino as u64);
        self.ck_put_inode(ind)
    }

    // ---- orphans ----

    fn ck_orphans(&mut self, ck: &mut Ck) -> Result<(), Error> {
        let mut ino = self.sb.last_orphan();
        if ino == 0 {
            return Ok(());
        }
        let mut seen = BTreeSet::new();
        let mut count = 0;
        let mut damaged = false;
        while ino != 0 {
            if ino < ck.first_ino || ino > ck.ninodes || !seen.insert(ino) {
                damaged = true;
                break;
            }
            let mut ind = self.raw_inode(ino)?;
            if ind.mode() == 0 || (self.sb.metadata_csum() && !ind.checksum_ok(self.csum_seed)) {
                damaged = true;
                break;
            }
            let next = ind.dtime();
            if ind.links() == 0 {
                ind.set_dtime(ck.dtime);
            } else {
                ind.set_dtime(0);
                if ind.has_extents() && ind.kind() == crate::FileKind::File {
                    ck.truncate.insert(ino, ind.size().div_ceil(self.bs as u64));
                }
            }
            self.ck_put_inode(&mut ind)?;
            count += 1;
            ino = next;
        }
        self.sb.set_last_orphan(0);
        self.sb_dirty = true;
        let mut d = format!("{} files on the orphan list (an interrupted delete or truncate) were finished", count);
        if damaged {
            d.push_str("; the rest of the list was damaged");
        }
        ck.fix(IssueKind::Orphans, 0, d);
        Ok(())
    }

    // ---- pass 1: metadata blocks and inodes ----

    fn ck_metadata(&mut self, ck: &mut Ck) {
        let itb = (self.sb.inodes_per_group() as u64 * self.inode_size as u64).div_ceil(self.bs as u64);
        let mut overlap = 0;
        let mut claim = |ck: &mut Ck, b: u64, n: u64| {
            overlap += ck.claim(b, n);
            for x in b..(b + n).min(ck.nblocks) {
                ck.meta.set(x);
            }
        };
        // Block 0 of a 1 KiB volume (the boot block) belongs to no group.
        if self.sb.first_data_block() > 0 {
            claim(ck, 0, self.sb.first_data_block() as u64);
        }
        for g in 0..self.group_count {
            let first = self.group_first_block(g);
            let ov = self.group_super_overhead(g).min(self.group_blocks(g));
            claim(ck, first, ov);
        }
        for g in 0..self.group_count {
            let gd = self.groups[g as usize].clone();
            claim(ck, gd.block_bitmap(), 1);
            claim(ck, gd.inode_bitmap(), 1);
            claim(ck, gd.inode_table(), itb);
        }
        if overlap > 0 {
            ck.unfixable(IssueKind::GroupDesc, 0, format!("{} blocks of file system metadata (bitmaps, inode tables) overlap", overlap));
        }
    }

    fn ck_inodes(&mut self, ck: &mut Ck) -> Result<(), Error> {
        let ipg = self.sb.inodes_per_group();
        let csum_groups = GroupDesc::has_checksum(&self.sb);
        for g in 0..self.group_count {
            let gd = &self.groups[g as usize];
            let used_limit = if !csum_groups {
                ipg
            } else if gd.flags() & BG_INODE_UNINIT != 0 {
                0
            } else {
                ipg - gd.itable_unused().min(ipg)
            };
            for idx in 0..ipg {
                let ino = g * ipg + idx + 1;
                self.ck_inode(ck, ino, idx >= used_limit && ino >= ck.first_ino)?;
                if ck.abort {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    fn ck_inode(&mut self, ck: &mut Ck, ino: u32, unused_area: bool) -> Result<(), Error> {
        let mut ind = self.raw_inode(ino)?;
        let reserved = ino < ck.first_ino && ino != ROOT_INO;
        if ind.raw.iter().all(|&b| b == 0) {
            if ino < ck.first_ino {
                ck.iused.set(ino as u64);
            }
            if ino == ROOT_INO {
                ck.unfixable(IssueKind::RootDir, 0, "the root folder's inode is destroyed".into());
                ck.abort = true;
            }
            return Ok(());
        }
        let csum = self.sb.metadata_csum();
        let csum_ok = !csum || ind.checksum_ok(self.csum_seed);
        if unused_area {
            // Only an inode with a valid checksum is believed to be in use here.
            if !(csum && csum_ok && ind.links() > 0 && valid_mode(ind.mode())) {
                return Ok(());
            }
            let g = (ino - 1) / self.sb.inodes_per_group();
            ck.fix(IssueKind::GroupDesc, ino, format!("inode {} is in use, but group {} records that part of its inode table as unused", ino, g));
        }
        let special = reserved || ck.special.contains(&ino);
        let mut dirty = false;
        if ino == ROOT_INO && (ind.links() == 0 || !ind.is_dir()) {
            ck.unfixable(IssueKind::RootDir, 0, "the root folder's inode is damaged (it is not a folder or not in use)".into());
            ck.abort = true;
            return Ok(());
        }
        if !special && ind.links() == 0 {
            // A free inode.
            let low = ind.dtime() != 0 && ind.dtime() < ck.ninodes && self.low_dtime_check();
            if ind.mode() != 0 && ind.dtime() == 0 {
                ck.fix(IssueKind::BadInode, 0, format!("deleted inode {} has no deletion time", ino));
                ind.set_dtime(ck.dtime);
                dirty = true;
            } else if low {
                ck.fix(IssueKind::Orphans, 0, format!("deleted inode {} was left on the orphan list", ino));
                ind.set_dtime(ck.dtime);
                dirty = true;
            }
            if !csum_ok && !dirty {
                ck.fix(IssueKind::InodeChecksum, 0, format!("the checksum of free inode {} is wrong", ino));
                dirty = true;
            }
            if dirty {
                self.ck_put_inode(&mut ind)?;
            }
            return Ok(());
        }
        ck.iused.set(ino as u64);
        if !special && !valid_mode(ind.mode()) {
            ck.fix(IssueKind::BadInode, ino, format!("inode {} has an invalid file type ({:o}); removed", ino, ind.mode()));
            return self.ck_clear_inode(ck, &mut ind);
        }
        if !special && ind.dtime() != 0 {
            ck.fix(IssueKind::BadInode, ino, "the file is in use but has a deletion time".into());
            ind.set_dtime(0);
            dirty = true;
        }
        let mode = ind.mode() & S_IFMT;
        let size = ind.size();
        let huge = self.sb.has_ro_compat(RO_COMPAT_HUGE_FILE);
        let bs = self.bs as u64;
        let acl = ind.file_acl() != 0;
        let blocks512 = ind.blocks512(self.bs, huge);
        let fast_symlink = mode == S_IFLNK && size < 60 && ind.flags() & FL_INLINE_DATA == 0 && blocks512 <= if acl { bs / 512 } else { 0 };
        let no_blocks = ind.flags() & FL_INLINE_DATA != 0 || fast_symlink || !matches!(mode, S_IFREG | S_IFDIR | S_IFLNK) && !special;
        let is_journal = ino == self.sb.journal_inum();
        let mut w = Walk::default();
        if ino == RESIZE_INO {
            // Only its double indirect block is its own; the reserved GDT
            // blocks it maps are counted with the group overhead.
            let dind = le32(ind.i_block(), 13 * 4) as u64;
            if dind != 0 {
                if dind >= ck.nblocks || dind < self.sb.first_data_block() as u64 {
                    ck.unfixable(IssueKind::BadInode, 0, "the resize inode refers to an invalid block".into());
                } else {
                    w.tree.push(dind);
                    if self.ck_resize_inode(&mut ind, dind)? {
                        ck.fix(IssueKind::BadInode, 0, "the resize inode (reserved space for growing the volume) is damaged; rebuilt".into());
                        dirty = true;
                    }
                }
            }
        } else if !no_blocks {
            let trunc = ck.truncate.get(&ino).copied();
            if ind.has_extents() {
                w = self.ck_extent_tree(ck, &mut ind, !is_journal, trunc)?;
            } else {
                w = self.ck_indirect(ck, &mut ind, !is_journal)?;
            }
        }
        if is_journal && (w.problems > 0 || w.clear) {
            ck.unfixable(IssueKind::Journal, 0, "the journal inode is damaged".into());
            ck.abort = true;
            return Ok(());
        }
        if w.clear {
            if ino == ROOT_INO {
                ck.unfixable(IssueKind::RootDir, 0, "the root folder's extent tree is destroyed".into());
                ck.abort = true;
                return Ok(());
            }
            ck.fix(IssueKind::ExtentTree, ino, "the extent tree is destroyed; the file was removed".into());
            return self.ck_clear_inode(ck, &mut ind);
        }
        dirty |= w.changed;
        let is_dir = mode == S_IFDIR && !special;
        // Size, from the blocks that remain.
        let last = w.leaves.iter().map(|l| l.lblk + l.len).max();
        let last_init = w.leaves.iter().filter(|l| !l.uninit).map(|l| l.lblk + l.len).max();
        if is_dir {
            match last {
                None => {
                    if ino == ROOT_INO {
                        ck.unfixable(IssueKind::RootDir, 0, "the root folder has no blocks".into());
                        ck.abort = true;
                        return Ok(());
                    }
                    ck.fix(IssueKind::BadInode, ino, "the folder has no blocks; removed".into());
                    return self.ck_clear_inode(ck, &mut ind);
                }
                Some(end) => {
                    if size != end * bs {
                        ck.fix(IssueKind::InodeSize, ino, format!("the folder size is {}, should be {}", size, end * bs));
                        ind.set_size(end * bs);
                        dirty = true;
                    }
                }
            }
        } else if mode == S_IFREG && !special {
            let mut new_size = size;
            if let Some(c) = w.cut
                && new_size > c * bs
            {
                new_size = c * bs;
            }
            if let Some(li) = last_init
                && li > 0
                && new_size < (li - 1) * bs
            {
                ck.fix(IssueKind::InodeSize, ino, format!("the file size is {}, but it has data up to {}", size, li * bs));
                new_size = li * bs;
            }
            if new_size != size {
                ind.set_size(new_size);
                dirty = true;
            }
        }
        // Extended attribute block.
        let mut nblocks = w.tree.len() as u64 + w.leaves.iter().map(|l| l.len).sum::<u64>();
        if acl {
            if self.ck_xattr_block(ck, &ind)? {
                nblocks += 1;
            } else {
                ck.fix(IssueKind::Xattr, ino, format!("extended attribute block {} is invalid; removed", ind.file_acl()));
                ind.set_file_acl(0);
                dirty = true;
            }
        }
        if ino != RESIZE_INO {
            let want = nblocks * (bs / 512);
            if ind.blocks512(self.bs, huge) != want {
                ck.fix(IssueKind::InodeSize, ino, format!("the block count is {}, should be {}", ind.blocks512(self.bs, huge), want));
                ind.set_blocks512(want, self.bs, huge);
                dirty = true;
            }
        }
        if !csum_ok {
            ck.fix(IssueKind::InodeChecksum, ino, format!("the checksum of inode {} is wrong", ino));
            dirty = true;
        }
        if dirty {
            self.ck_put_inode(&mut ind)?;
        }
        // Claim the blocks.
        let mut dups = 0;
        for &t in &w.tree {
            dups += ck.claim(t, 1);
        }
        for l in &w.leaves {
            dups += ck.claim(l.pblk, l.len);
        }
        if dups > 0 {
            ck.interesting.insert(ino);
        }
        if self.sb.has_compat(COMPAT_ORPHAN_FILE) && ino == self.sb.orphan_file_inum() {
            let n = self.ck_orphan_file(&ind, &w.leaves)?;
            if n > 0 {
                ck.fix(IssueKind::Orphans, ino, format!("{} blocks of the orphan file were damaged; cleared", n));
            }
        }
        if special {
            return Ok(());
        }
        ck.itype[ino as usize] = ftype_of_mode(ind.mode());
        if is_dir {
            ck.ndirs += 1;
            ck.idir.set(ino as u64);
            ck.dirs.push(ino);
        } else if mode == S_IFREG {
            ck.files += 1;
        } else {
            ck.other += 1;
        }
        Ok(())
    }

    /// Compare the resize inode's block map with the one its geometry
    /// implies (double indirect block -> primary reserved GDT blocks -> their
    /// backups) and rebuild it if it differs. Returns whether it changed.
    fn ck_resize_inode(&mut self, ind: &mut Inode, dind: u64) -> Result<bool, Error> {
        let rsv = self.sb.reserved_gdt_blocks() as u64;
        if !self.sb.has_compat(COMPAT_RESIZE_INODE) || rsv == 0 {
            return Ok(false);
        }
        let bs = self.bs;
        let per = (bs / 4) as u64;
        let backups: Vec<u64> = (1..self.group_count).filter(|&g| group_has_super(&self.sb, g)).map(|g| g as u64 * self.sb.blocks_per_group() as u64).collect();
        let mut changed = false;
        let mut want_dind = vec![0u8; bs];
        let first_rsv = self.gdt_start + self.gdt_blocks;
        for j in 0..rsv {
            let pblk = first_rsv + j;
            let off = ((self.gdt_blocks + j) % per) as usize;
            set_le32(&mut want_dind, off * 4, pblk as u32);
            let mut want = vec![0u8; bs];
            for (k, &b) in backups.iter().enumerate().take(per as usize) {
                set_le32(&mut want, k * 4, (pblk + b) as u32);
            }
            if self.cache.get(&self.dev, pblk)? != &want[..] {
                self.cache.get_new(&self.dev, pblk, Kind::Meta)?.copy_from_slice(&want);
                changed = true;
            }
        }
        if self.cache.get(&self.dev, dind)? != &want_dind[..] {
            self.cache.get_new(&self.dev, dind, Kind::Meta)?.copy_from_slice(&want_dind);
            changed = true;
        }
        let mut ib = [0u8; 60];
        set_le32(&mut ib, 13 * 4, dind as u32);
        if ind.i_block() != &ib[..] || ind.flags() & crate::inode::FL_EXTENTS != 0 {
            ind.i_block_mut().copy_from_slice(&ib);
            let f = ind.flags() & !crate::inode::FL_EXTENTS;
            ind.set_flags(f);
            changed = true;
        }
        let huge = self.sb.has_ro_compat(RO_COMPAT_HUGE_FILE);
        let want512 = (1 + rsv * (1 + backups.len() as u64)) * (bs as u64 / 512);
        if ind.blocks512(bs, huge) != want512 {
            ind.set_blocks512(want512, bs, huge);
            changed = true;
        }
        Ok(changed)
    }

    /// Blocks of the orphan file (`orphan_file` feature). On a volume that is
    /// not mounted every entry is zero and each block ends with the magic and,
    /// with metadata_csum, a checksum over the inode number, its generation,
    /// the block's physical number and the entries. Blocks that differ are
    /// rewritten clean; returns how many.
    fn ck_orphan_file(&mut self, ind: &Inode, leaves: &[Leaf]) -> Result<u64, Error> {
        let bs = self.bs;
        let tail = bs - ORPHAN_TAIL;
        let csum = self.sb.metadata_csum();
        let mut seed = crc32c_le(self.csum_seed, &ind.ino.to_le_bytes());
        seed = crc32c_le(seed, &ind.generation().to_le_bytes());
        let entries = vec![0u8; tail];
        let mut damaged = 0;
        for l in leaves.iter().filter(|l| !l.uninit) {
            for pblk in l.pblk..l.pblk + l.len {
                let sum = if csum { crc32c_le(crc32c_le(seed, &pblk.to_le_bytes()), &entries) } else { 0 };
                let b = self.cache.get(&self.dev, pblk)?;
                let clean = b[..tail].iter().all(|&x| x == 0) && le32(b, tail) == ORPHAN_BLOCK_MAGIC && (!csum || le32(b, tail + 4) == sum);
                if !clean {
                    let b = self.cache.get_new(&self.dev, pblk, Kind::Meta)?;
                    b.fill(0);
                    set_le32(b, tail, ORPHAN_BLOCK_MAGIC);
                    set_le32(b, tail + 4, sum);
                    damaged += 1;
                }
            }
        }
        Ok(damaged)
    }

    /// e2fsck's rule: deletion times below the inode count are orphan list
    /// links unless the volume was made at such an early time.
    fn low_dtime_check(&self) -> bool {
        let mkfs = le32(&self.sb.raw, 0x108);
        !(mkfs != 0 && mkfs < self.sb.inodes_count())
    }

    /// Check an extent tree, fixing what can be fixed (with `fix`): bad
    /// checksums are recomputed, index keys corrected, empty nodes dropped
    /// and the file is cut at the first invalid entry. `trunc` drops
    /// everything from that logical block on (orphan truncation).
    fn ck_extent_tree(&mut self, ck: &mut Ck, ind: &mut Inode, fix: bool, trunc: Option<u64>) -> Result<Walk, Error> {
        let mut w = Walk::default();
        let mut root = ind.i_block().to_vec();
        if let Err(why) = ext_header(&root, 4, None) {
            w.clear = true;
            w.problems += 1;
            let _ = why;
            return Ok(w);
        }
        let seed = ind.csum_seed(self.csum_seed);
        let before = root.clone();
        self.ck_ext_node(ck, ind.ino, seed, &mut root, None, 0, 1 << 32, fix, trunc, &mut w)?;
        if root != before && fix {
            ind.i_block_mut().copy_from_slice(&root);
            w.changed = true;
        }
        Ok(w)
    }

    #[allow(clippy::too_many_arguments)]
    fn ck_ext_node(
        &mut self,
        ck: &mut Ck,
        ino: u32,
        seed: u32,
        buf: &mut [u8],
        blk: Option<u64>,
        lo: u64,
        hi: u64,
        fix: bool,
        trunc: Option<u64>,
        w: &mut Walk,
    ) -> Result<NodeOut, Error> {
        let (entries, max, depth) = (le16(buf, 2) as usize, le16(buf, 4) as usize, le16(buf, 6));
        let fdb = (self.sb.first_data_block() as u64).max(1);
        let nb = ck.nblocks;
        let mut kept: Vec<[u8; 12]> = Vec::with_capacity(entries);
        let mut modified = false;
        let mut stop = false;
        let mut prev_end = lo;
        let mut leaves_here: Vec<(u64, u64, u64, bool, usize)> = Vec::new();
        for i in 0..entries {
            let o = 12 + i * 12;
            let mut e = [0u8; 12];
            e.copy_from_slice(&buf[o..o + 12]);
            let l = le32(&e, 0) as u64;
            if depth == 0 {
                let raw_len = le16(&e, 4) as u64;
                let uninit = raw_len > MAX_INIT_LEN;
                let mut len = if uninit { raw_len - MAX_INIT_LEN } else { raw_len };
                let p = le32(&e, 8) as u64 | (le16(&e, 6) as u64) << 32;
                if let Some(t) = trunc {
                    if l >= t {
                        modified = true;
                        stop = true;
                        break;
                    }
                    if l + len > t {
                        len = t - l;
                        set_le16(&mut e, 4, (len + if uninit { MAX_INIT_LEN } else { 0 }) as u16);
                        modified = true;
                        stop = true;
                    }
                }
                let bad = if len == 0 {
                    Some((IssueKind::ExtentTree, "an extent of length 0"))
                } else if l < prev_end || l + len > hi {
                    Some((IssueKind::ExtentTree, "extents out of order or overlapping"))
                } else if p < fdb || p.checked_add(len).is_none_or(|end| end > nb) {
                    Some((IssueKind::BadBlock, "an extent outside the volume"))
                } else {
                    None
                };
                if let Some((kind, why)) = bad {
                    w.problems += 1;
                    w.cut = Some(w.cut.map_or(l, |c| c.min(l)));
                    if fix {
                        ck.fix(kind, ino, format!("{} (logical block {}, block {}, {} blocks); the file was cut there", why, l, p, len));
                    }
                    modified = true;
                    stop = true;
                    break;
                }
                leaves_here.push((l, p, len, uninit, kept.len()));
                kept.push(e);
                prev_end = l + len;
                if stop {
                    break;
                }
            } else {
                let c = le32(&e, 4) as u64 | (le16(&e, 8) as u64) << 32;
                if trunc.is_some_and(|t| l >= t) && !kept.is_empty() {
                    modified = true;
                    stop = true;
                    break;
                }
                let next = if i + 1 < entries { le32(buf, o + 12) as u64 } else { hi };
                let child_hi = if next > l { next.min(hi) } else { hi };
                let bad = if l < prev_end || l >= hi {
                    Some((IssueKind::ExtentTree, "index entries out of order".to_string()))
                } else if c < fdb || c >= nb {
                    Some((IssueKind::BadBlock, format!("an index entry pointing outside the volume (block {})", c)))
                } else {
                    None
                };
                let mut child = Vec::new();
                let mut csum_was_bad = false;
                let bad = match bad {
                    Some(b) => Some(b),
                    None => {
                        child = self.cache.get(&self.dev, c)?.to_vec();
                        let cap = (self.bs - 12) / 12;
                        match ext_header(&child, cap, Some(depth - 1)) {
                            Err(why) => Some((IssueKind::ExtentTree, format!("extent block {} is damaged ({})", c, why))),
                            Ok((_, cmax, _)) => {
                                let t = 12 + cmax as usize * 12;
                                csum_was_bad = self.sb.metadata_csum() && t + 4 <= self.bs && crc32c_le(seed, &child[..t]) != le32(&child, t);
                                if csum_was_bad && ck.used.get(c) {
                                    Some((IssueKind::CrossLinked, format!("extent block {} belongs to another file", c)))
                                } else {
                                    None
                                }
                            }
                        }
                    }
                };
                if let Some((kind, why)) = bad {
                    w.problems += 1;
                    w.cut = Some(w.cut.map_or(l, |x| x.min(l)));
                    if fix {
                        ck.fix(kind, ino, format!("{} (logical block {}); the file was cut there", why, l));
                    }
                    modified = true;
                    stop = true;
                    break;
                }
                if csum_was_bad {
                    w.problems += 1;
                    if fix {
                        ck.fix(IssueKind::ExtentTree, ino, format!("the checksum of extent block {} is wrong", c));
                    }
                }
                let before = child.clone();
                let out = self.ck_ext_node(ck, ino, seed, &mut child, Some(c), l, child_hi, fix, trunc, w)?;
                if out.kept == 0 {
                    // Nothing left below this entry.
                    if trunc.is_none_or(|t| l < t) && !out.stop {
                        w.problems += 1;
                        if fix {
                            ck.fix(IssueKind::ExtentTree, ino, format!("extent block {} is empty", c));
                        }
                    }
                    modified = true;
                } else {
                    w.tree.push(c);
                    if (child != before || csum_was_bad) && fix {
                        self.put_ext_block(seed, c, &mut child)?;
                    }
                    let first = out.first.unwrap_or(l as u32);
                    if first as u64 != l {
                        w.problems += 1;
                        if fix {
                            ck.fix(IssueKind::ExtentTree, ino, format!("index key {} does not match the first block {} below it", l, first));
                        }
                        set_le32(&mut e, 0, first);
                        modified = true;
                    }
                    kept.push(e);
                    prev_end = first as u64 + 1;
                    prev_end = prev_end.max(l + 1);
                }
                if out.stop {
                    stop = true;
                    break;
                }
            }
        }
        if kept.len() != entries {
            modified = true;
        }
        for (l, p, len, uninit, idx) in leaves_here {
            if idx < kept.len() {
                w.leaves.push(Leaf { lblk: l, pblk: p, len, uninit, node: blk, idx });
            }
        }
        if modified {
            // Rewrite the node with the entries kept.
            let end = (12 + max * 12).min(buf.len());
            buf[12..end].fill(0);
            for (i, e) in kept.iter().enumerate() {
                buf[12 + i * 12..24 + i * 12].copy_from_slice(e);
            }
            set_le16(buf, 2, kept.len() as u16);
            if blk.is_none() && kept.is_empty() && depth > 0 {
                set_le16(buf, 6, 0);
                set_le16(buf, 4, 4);
            }
        }
        let first = kept.first().map(|e| le32(e, 0));
        Ok(NodeOut { kept: kept.len(), first, stop })
    }

    /// Store an extent tree block with its checksum.
    fn put_ext_block(&mut self, seed: u32, blk: u64, b: &mut [u8]) -> Result<(), Error> {
        if self.sb.metadata_csum() {
            let t = 12 + le16(b, 4) as usize * 12;
            if t + 4 <= b.len() {
                let c = crc32c_le(seed, &b[..t]);
                set_le32(b, t, c);
            }
        }
        self.cache.get_new(&self.dev, blk, Kind::Meta)?.copy_from_slice(b);
        Ok(())
    }

    /// Check the block map of an ext2/3 (indirect) file; pointers outside
    /// the volume are cleared.
    fn ck_indirect(&mut self, ck: &mut Ck, ind: &mut Inode, fix: bool) -> Result<Walk, Error> {
        let mut w = Walk::default();
        let per = (self.bs / 4) as u64;
        let mut ib = ind.i_block().to_vec();
        let mut changed = false;
        for i in 0..15 {
            let p = le32(&ib, i * 4) as u64;
            if p == 0 {
                continue;
            }
            let (level, base) = match i {
                0..=11 => (0, i as u64),
                12 => (1, 12),
                13 => (2, 12 + per),
                _ => (3, 12 + per + per * per),
            };
            if !self.ptr_ok(ck, p) {
                w.problems += 1;
                if fix {
                    ck.fix(IssueKind::BadBlock, ind.ino, format!("block pointer {} is outside the volume; cleared", p));
                }
                set_le32(&mut ib, i * 4, 0);
                changed = true;
                continue;
            }
            self.ck_indirect_rec(ck, ind.ino, p, level, base, i, None, fix, &mut w, 0)?;
        }
        if changed && fix {
            ind.i_block_mut().copy_from_slice(&ib);
            w.changed = true;
        }
        Ok(w)
    }

    fn ptr_ok(&self, ck: &Ck, p: u64) -> bool {
        p >= (self.sb.first_data_block() as u64).max(1) && p < ck.nblocks
    }

    #[allow(clippy::too_many_arguments)]
    fn ck_indirect_rec(
        &mut self,
        ck: &mut Ck,
        ino: u32,
        blk: u64,
        level: u32,
        base: u64,
        idx: usize,
        node: Option<u64>,
        fix: bool,
        w: &mut Walk,
        depth: u32,
    ) -> Result<(), Error> {
        if level == 0 {
            match w.leaves.last_mut() {
                Some(l) if l.lblk + l.len == base && l.pblk + l.len == blk && l.node == node && l.idx + l.len as usize == idx => l.len += 1,
                _ => w.leaves.push(Leaf { lblk: base, pblk: blk, len: 1, uninit: false, node, idx }),
            }
            return Ok(());
        }
        if depth > 3 {
            return Ok(());
        }
        w.tree.push(blk);
        let mut b = self.cache.get(&self.dev, blk)?.to_vec();
        let per = (self.bs / 4) as u64;
        let span = per.pow(level - 1);
        let mut changed = false;
        for j in 0..per as usize {
            let q = le32(&b, j * 4) as u64;
            if q == 0 {
                continue;
            }
            if !self.ptr_ok(ck, q) {
                w.problems += 1;
                if fix {
                    ck.fix(IssueKind::BadBlock, ino, format!("block pointer {} is outside the volume; cleared", q));
                }
                set_le32(&mut b, j * 4, 0);
                changed = true;
                continue;
            }
            self.ck_indirect_rec(ck, ino, q, level - 1, base + j as u64 * span, j, Some(blk), fix, w, depth + 1)?;
        }
        if changed && fix {
            self.cache.get_new(&self.dev, blk, Kind::Meta)?.copy_from_slice(&b);
        }
        Ok(())
    }

    /// Check an inode's extended attribute block; returns whether it is
    /// valid (and counts the reference).
    fn ck_xattr_block(&mut self, ck: &mut Ck, ind: &Inode) -> Result<bool, Error> {
        let blk = ind.file_acl();
        if !self.ptr_ok(ck, blk) {
            return Ok(false);
        }
        if let Some(n) = ck.xattr.get_mut(&blk) {
            *n += 1;
            return Ok(true);
        }
        let mut b = self.cache.get(&self.dev, blk)?.to_vec();
        if le32(&b, 0) != XATTR_MAGIC || le32(&b, 8) != 1 {
            return Ok(false);
        }
        if ck.used.get(blk) {
            return Ok(false);
        }
        if self.sb.metadata_csum() {
            let stored = le32(&b, 0x10);
            if self.xattr_csum(blk, &mut b) != stored {
                ck.fix(IssueKind::Xattr, ind.ino, format!("the checksum of extended attribute block {} is wrong", blk));
                self.put_xattr_block(blk, &mut b)?;
            }
        }
        ck.claim(blk, 1);
        ck.xattr.insert(blk, 1);
        Ok(true)
    }

    fn xattr_csum(&self, blk: u64, b: &mut [u8]) -> u32 {
        let stored = le32(b, 0x10);
        set_le32(b, 0x10, 0);
        let c = crc32c_le(self.csum_seed, &blk.to_le_bytes());
        let c = crc32c_le(c, b);
        set_le32(b, 0x10, stored);
        c
    }

    fn put_xattr_block(&mut self, blk: u64, b: &mut [u8]) -> Result<(), Error> {
        if self.sb.metadata_csum() {
            let c = self.xattr_csum(blk, b);
            set_le32(b, 0x10, c);
        }
        self.cache.get_new(&self.dev, blk, Kind::Meta)?.copy_from_slice(b);
        Ok(())
    }

    fn ck_xattr_refs(&mut self, ck: &mut Ck) -> Result<(), Error> {
        let list: Vec<(u64, u32)> = ck.xattr.iter().map(|(&b, &n)| (b, n)).collect();
        for (blk, n) in list {
            let mut b = self.cache.get(&self.dev, blk)?.to_vec();
            if le32(&b, 4) != n {
                ck.fix(IssueKind::Xattr, 0, format!("extended attribute block {} has reference count {}, should be {}", blk, le32(&b, 4), n));
                set_le32(&mut b, 4, n);
                self.put_xattr_block(blk, &mut b)?;
            }
        }
        Ok(())
    }

    // ---- pass 1b: blocks claimed twice ----

    /// List the blocks of a (valid) inode: leaves and tree blocks.
    fn list_blocks(&mut self, ck: &mut Ck, ind: &mut Inode) -> Result<Walk, Error> {
        let mut scratch = Ck::new();
        scratch.nblocks = ck.nblocks;
        scratch.used = Bits::new(0);
        if ind.has_extents() { self.ck_extent_tree(&mut scratch, ind, false, None) } else { self.ck_indirect(&mut scratch, ind, false) }
    }

    /// Whether an inode's `i_block` holds a block map to walk.
    fn has_block_map(&self, ind: &Inode) -> bool {
        let mode = ind.mode() & S_IFMT;
        if ind.flags() & FL_INLINE_DATA != 0 || ind.ino == RESIZE_INO {
            return false;
        }
        if mode == S_IFLNK {
            let huge = self.sb.has_ro_compat(RO_COMPAT_HUGE_FILE);
            let acl = if ind.file_acl() != 0 { self.bs as u64 / 512 } else { 0 };
            return !(ind.size() < 60 && ind.blocks512(self.bs, huge) <= acl);
        }
        matches!(mode, S_IFREG | S_IFDIR) || ind.ino < 11 || mode == 0
    }

    fn ck_dups(&mut self, ck: &mut Ck) -> Result<(), Error> {
        let mut owners: BTreeMap<u64, Vec<u32>> = ck.dup.iter().map(|&b| (b, if ck.meta.get(b) { vec![0] } else { Vec::new() })).collect();
        let dup_lo = *ck.dup.iter().next().unwrap_or(&0);
        let dup_hi = *ck.dup.iter().next_back().unwrap_or(&0);
        // Find every inode using one of the blocks.
        let mut users: BTreeMap<u32, Walk> = BTreeMap::new();
        for ino in 1..=ck.ninodes {
            if !ck.iused.get(ino as u64) {
                continue;
            }
            let mut ind = self.raw_inode(ino)?;
            if !self.has_block_map(&ind) {
                continue;
            }
            let w = self.list_blocks(ck, &mut ind)?;
            let mut hit = false;
            let touches = |s: u64, n: u64| s <= dup_hi && s + n > dup_lo;
            for &t in &w.tree {
                if touches(t, 1)
                    && let Some(o) = owners.get_mut(&t)
                {
                    o.push(ino);
                    hit = true;
                }
            }
            for l in &w.leaves {
                if !touches(l.pblk, l.len) {
                    continue;
                }
                for (_, o) in owners.range_mut(l.pblk..l.pblk + l.len) {
                    o.push(ino);
                    hit = true;
                }
            }
            if hit {
                users.insert(ino, w);
            }
        }
        // The first owner (the file system itself, or the lowest inode)
        // keeps the blocks; the others get copies.
        let keeper = |b: u64, owners: &BTreeMap<u64, Vec<u32>>| owners.get(&b).and_then(|o| o.iter().min().copied());
        let first = (self.sb.first_data_block() as u64).max(1);
        for (ino, w) in users {
            let mut ind = self.raw_inode(ino)?;
            let seed = ind.csum_seed(self.csum_seed);
            let mut shared = 0u64;
            let mut with: BTreeSet<u32> = BTreeSet::new();
            let mut ok = true;
            for &t in &w.tree {
                if keeper(t, &owners).is_some_and(|k| k != ino) {
                    ok = false;
                    shared += 1;
                }
            }
            let mut inode_changed = false;
            for l in &w.leaves {
                let theirs: Vec<u64> = (l.pblk..l.pblk + l.len).filter(|&b| keeper(b, &owners).is_some_and(|k| k != ino)).collect();
                if theirs.is_empty() {
                    continue;
                }
                for &b in &theirs {
                    if let Some(o) = owners.get(&b) {
                        with.extend(o.iter().copied().filter(|&x| x != ino));
                    }
                }
                shared += theirs.len() as u64;
                // Copy the whole extent to new blocks.
                let Some(nb) = ck.alloc_run(l.len, l.pblk, first) else {
                    ok = false;
                    continue;
                };
                // The old blocks only this file used become free.
                for b in l.pblk..l.pblk + l.len {
                    if owners.get(&b).is_none_or(|o| o.iter().all(|&x| x == ino)) {
                        ck.used.clear(b);
                    }
                }
                if !l.uninit {
                    let chunk = 64u64;
                    let mut off = 0;
                    while off < l.len {
                        let k = chunk.min(l.len - off);
                        let mut buf = vec![0u8; k as usize * self.bs];
                        self.cache.dev_read(&self.dev, l.pblk + off, &mut buf)?;
                        self.cache.overlay(l.pblk + off, &mut buf);
                        self.cache.dev_write(&self.dev, nb + off, &buf)?;
                        self.cache.absorb(nb + off, &buf);
                        off += k;
                    }
                }
                if ind.has_extents() {
                    let set = |e: &mut [u8]| {
                        set_le16(e, 6, (nb >> 32) as u16);
                        set_le32(e, 8, nb as u32);
                    };
                    let o = 12 + l.idx * 12;
                    match l.node {
                        None => {
                            set(&mut ind.i_block_mut()[o..o + 12]);
                            inode_changed = true;
                        }
                        Some(nblk) => {
                            let mut b = self.cache.get(&self.dev, nblk)?.to_vec();
                            set(&mut b[o..o + 12]);
                            self.put_ext_block(seed, nblk, &mut b)?;
                        }
                    }
                } else {
                    for i in 0..l.len as usize {
                        let p = (nb + i as u64) as u32;
                        match l.node {
                            None => {
                                set_le32(ind.i_block_mut(), (l.idx + i) * 4, p);
                                inode_changed = true;
                            }
                            Some(nblk) => {
                                let mut b = self.cache.get(&self.dev, nblk)?.to_vec();
                                set_le32(&mut b, (l.idx + i) * 4, p);
                                self.cache.get_new(&self.dev, nblk, Kind::Meta)?.copy_from_slice(&b);
                            }
                        }
                    }
                }
            }
            if inode_changed {
                self.ck_put_inode(&mut ind)?;
            }
            if shared == 0 {
                continue;
            }
            let others: Vec<String> =
                with.iter().take(4).map(|&x| if x == 0 { "the file system metadata".to_string() } else { format!("inode {}", x) }).collect();
            let d = format!("{} blocks are also used by {}{}", shared, others.join(", "), if ok { "; the file got its own copy" } else { "" });
            if ok { ck.fix(IssueKind::CrossLinked, ino, d) } else { ck.unfixable(IssueKind::CrossLinked, ino, d) }
        }
        Ok(())
    }

    // ---- pass 2: directories ----

    fn ck_dirs(&mut self, ck: &mut Ck) -> Result<(), Error> {
        let dirs = ck.dirs.clone();
        for d in dirs {
            self.ck_dir(ck, d)?;
            if ck.abort {
                return Ok(());
            }
        }
        Ok(())
    }

    fn ck_dir(&mut self, ck: &mut Ck, d: u32) -> Result<(), Error> {
        let mut ind = self.raw_inode(d)?;
        let w = self.list_blocks(ck, &mut ind)?;
        let nblk = ind.size() / self.bs as u64;
        let mut blocks: Vec<(u64, u64)> = Vec::new();
        for l in &w.leaves {
            for i in 0..l.len {
                if l.lblk + i < nblk {
                    blocks.push((l.lblk + i, l.pblk + i));
                }
            }
        }
        blocks.sort_unstable();
        let mut index: BTreeSet<u64> = BTreeSet::new();
        if ind.flags() & FL_INDEX != 0 {
            let why = if !self.sb.has_compat(COMPAT_DIR_INDEX) {
                Some("the volume does not use folder indexes")
            } else {
                match self.ck_htree(&ind, &blocks)? {
                    Ok(set) => {
                        index = set;
                        None
                    }
                    Err(why) => Some(why),
                }
            };
            if let Some(why) = why {
                ck.fix(IssueKind::DirIndex, d, format!("the folder index is damaged ({}); it is now a plain folder", why));
                let f = ind.flags() & !FL_INDEX;
                ind.set_flags(f);
                self.ck_put_inode(&mut ind)?;
            }
        }
        if blocks.first().is_none_or(|b| b.0 != 0) {
            ck.unfixable(IssueKind::DirBlock, d, "the first block of the folder is missing".into());
            if d == ROOT_INO {
                ck.abort = true;
            }
            return Ok(());
        }
        let mut seen: BTreeSet<Vec<u8>> = BTreeSet::new();
        for (lblk, pblk) in blocks {
            let mut b = self.cache.get(&self.dev, pblk)?.to_vec();
            if index.contains(&lblk) {
                if lblk == 0 {
                    ck.dotdot.insert(d, le32(&b, 12));
                }
                continue;
            }
            if self.ck_dir_block(ck, &ind, lblk, pblk, &mut b, &mut seen)? {
                if self.sb.metadata_csum() {
                    self.write_dir_block(&ind, pblk, &mut b)?;
                } else {
                    self.cache.get_new(&self.dev, pblk, Kind::Meta)?.copy_from_slice(&b);
                }
            }
        }
        Ok(())
    }

    /// Validate an htree index; returns the logical blocks that are index
    /// blocks, or why the index cannot be used.
    fn ck_htree(&mut self, dir: &Inode, blocks: &[(u64, u64)]) -> Result<Result<BTreeSet<u64>, &'static str>, Error> {
        let bs = self.bs;
        let map: BTreeMap<u64, u64> = blocks.iter().copied().collect();
        let nblk = dir.size() / bs as u64;
        let Some(&p0) = map.get(&0) else { return Ok(Err("no first block")) };
        let root = self.cache.get(&self.dev, p0)?.to_vec();
        let csum = self.sb.metadata_csum();
        let tail = if csum { 8 } else { 0 };
        if le32(&root, 0) != dir.ino || self.rec_len_from_disk(le16(&root, 4)) != 12 || root[6] != 1 || root[8] != b'.' {
            return Ok(Err("bad '.' entry"));
        }
        if self.rec_len_from_disk(le16(&root, 16)) != bs - 12 || root[18] != 2 || &root[20..22] != b".." {
            return Ok(Err("bad '..' entry"));
        }
        let levels = root[30];
        let max_levels = if self.sb.has_incompat(INCOMPAT_LARGEDIR) { 2 } else { 1 };
        if le32(&root, 24) != 0 || root[29] != 8 || levels > max_levels || root[28] > 6 {
            return Ok(Err("bad index header"));
        }
        let seed = dir.csum_seed(self.csum_seed);
        let mut set = BTreeSet::new();
        set.insert(0u64);
        // (block contents, offset of the count/limit header, level)
        let mut todo: Vec<(Vec<u8>, usize, u8)> = vec![(root, 32, 0)];
        let mut guard = 0;
        while let Some((b, cl, level)) = todo.pop() {
            guard += 1;
            if guard > 100_000 {
                return Ok(Err("index loop"));
            }
            let limit = le16(&b, cl) as usize;
            let count = le16(&b, cl + 2) as usize;
            if limit != (bs - cl - tail) / 8 || count == 0 || count > limit {
                return Ok(Err("bad entry count"));
            }
            if csum {
                let t = cl + limit * 8;
                let c = crc32c_le(seed, &b[..cl + count * 8]);
                let c = crc32c_le(crc32c_le(c, &b[t..t + 4]), &[0; 4]);
                if c != le32(&b, t + 4) {
                    return Ok(Err("index checksum mismatch"));
                }
            }
            let mut prev_hash = 0u32;
            for i in 0..count {
                let hash = if i == 0 { 0 } else { le32(&b, cl + i * 8) };
                let child = le32(&b, cl + i * 8 + 4) as u64;
                if i > 1 && hash < prev_hash {
                    return Ok(Err("index entries out of order"));
                }
                prev_hash = hash;
                if child == 0 || child >= nblk || set.contains(&child) && level < levels {
                    return Ok(Err("index entry points to an invalid block"));
                }
                let Some(&pc) = map.get(&child) else { return Ok(Err("index entry points to a hole")) };
                if level < levels {
                    let nb = self.cache.get(&self.dev, pc)?.to_vec();
                    if le32(&nb, 0) != 0 || self.rec_len_from_disk(le16(&nb, 4)) != bs {
                        return Ok(Err("bad index block"));
                    }
                    set.insert(child);
                    todo.push((nb, 8, level + 1));
                }
            }
        }
        Ok(Ok(set))
    }

    /// Check one (linear) directory block; returns whether it changed.
    fn ck_dir_block(&mut self, ck: &mut Ck, dir: &Inode, lblk: u64, pblk: u64, b: &mut [u8], seen: &mut BTreeSet<Vec<u8>>) -> Result<bool, Error> {
        let bs = self.bs;
        let d = dir.ino;
        let csum = self.sb.metadata_csum();
        let mut modified = false;
        let has_tail = csum && is_tail(b, bs - 12);
        let end = if has_tail { bs - 12 } else { bs };
        // 1. The rec_len chain.
        let mut offs: Vec<usize> = Vec::new();
        let mut off = 0;
        while off < end {
            let ok = off + 12 <= end && {
                let rl = self.rec_len_from_disk(le16(b, off + 4));
                let nl = b[off + 6] as usize;
                rl >= 12 && rl.is_multiple_of(4) && off + rl <= end && entry_size(nl) <= rl
            };
            if !ok {
                ck.fix(IssueKind::DirBlock, d, format!("block {} has a damaged entry at offset {}; the rest of the block was dropped", lblk, off));
                match offs.last() {
                    Some(&p) => {
                        let rl = self.rec_len_to_disk(end - p);
                        set_le16(b, p + 4, rl);
                    }
                    None => {
                        b[..end].fill(0);
                        let rl = self.rec_len_to_disk(end);
                        set_le16(b, 4, rl);
                        offs.push(0);
                    }
                }
                modified = true;
                break;
            }
            offs.push(off);
            off += self.rec_len_from_disk(le16(b, off + 4));
        }
        // 2. Room for the checksum tail.
        if csum && !has_tail {
            ck.fix(IssueKind::DirChecksum, d, format!("block {} has no checksum", lblk));
            let p = *offs.last().unwrap_or(&0);
            let rl = self.rec_len_from_disk(le16(b, p + 4));
            let used = if le32(b, p) == 0 { 0 } else { entry_size(b[p + 6] as usize) };
            if rl >= used + 12 && (used > 0 || rl - 12 >= 12 || offs.len() == 1) {
                let nl = self.rec_len_to_disk(rl - 12);
                set_le16(b, p + 4, nl);
            } else if offs.len() >= 2 {
                // Drop the last entry; its space goes to the previous one.
                let q = offs[offs.len() - 2];
                let ql = self.rec_len_from_disk(le16(b, q + 4));
                if le32(b, p) != 0 {
                    let name = b[p + 8..p + 8 + b[p + 6] as usize].to_vec();
                    ck.entry(IssueKind::DirBlock, d, &name, "no room for the checksum; the entry was dropped".into());
                }
                let nl = self.rec_len_to_disk(ql + rl - 12);
                set_le16(b, q + 4, nl);
                offs.pop();
            } else {
                b.fill(0);
                let nl = self.rec_len_to_disk(bs - 12);
                set_le16(b, 4, nl);
            }
            modified = true;
        } else if csum && !modified {
            let c = crc32c_le(dir.csum_seed(self.csum_seed), &b[..bs - 12]);
            if c != le32(b, bs - 4) {
                ck.fix(IssueKind::DirChecksum, d, format!("the checksum of block {} is wrong", lblk));
                modified = true;
            }
        }
        let offs: Vec<usize> = {
            // Re-walk (the tail fix may have changed the chain).
            let mut v = Vec::new();
            let lim = if csum { bs - 12 } else { bs };
            let mut o = 0;
            while o + 12 <= lim {
                v.push(o);
                let rl = self.rec_len_from_disk(le16(b, o + 4));
                if rl < 12 {
                    break;
                }
                o += rl;
            }
            v
        };
        // 3. '.' and '..'.
        let ft = self.sb.has_incompat(INCOMPAT_FILETYPE);
        let put = |b: &mut [u8], o: usize, ino: u32, name: &[u8]| {
            set_le32(b, o, ino);
            b[o + 6] = name.len() as u8;
            b[o + 7] = if ft { FT_DIR } else { 0 };
            b[o + 8..o + 8 + name.len()].copy_from_slice(name);
        };
        if lblk == 0 {
            let rl0 = self.rec_len_from_disk(le16(b, 4));
            let is_dot = le32(b, 0) == d && b[6] == 1 && b[8] == b'.';
            if !is_dot {
                ck.fix(IssueKind::DotEntry, d, "the '.' entry is missing".into());
                put(b, 0, d, b".");
                modified = true;
            } else if ft && b[7] != FT_DIR {
                b[7] = FT_DIR;
                modified = true;
            }
            if rl0 >= 24 && (offs.get(1) != Some(&12)) {
                // Split: '.' takes 12 bytes, the rest becomes a free entry.
                set_le16(b, 4, 12);
                b[12..20].fill(0);
                let nl = self.rec_len_to_disk(rl0 - 12);
                set_le16(b, 16, nl);
                if is_dot {
                    ck.fix(IssueKind::DotEntry, d, "the '.' entry is too large".into());
                }
                modified = true;
            }
            if self.rec_len_from_disk(le16(b, 4)) == 12 {
                let is_dotdot = le32(b, 12) != 0 && b[18] == 2 && &b[20..22] == b"..";
                if !is_dotdot {
                    if le32(b, 12) != 0 {
                        let nl = b[18] as usize;
                        let name = b[20..20 + nl].to_vec();
                        ck.entry(IssueKind::DotEntry, d, &name, "this entry was where '..' belongs; replaced".into());
                    } else {
                        ck.fix(IssueKind::DotEntry, d, "the '..' entry is missing".into());
                    }
                    put(b, 12, 0, b"..");
                    modified = true;
                    ck.dotdot.insert(d, 0);
                } else {
                    if ft && b[19] != FT_DIR {
                        b[19] = FT_DIR;
                        modified = true;
                    }
                    ck.dotdot.insert(d, le32(b, 12));
                }
            } else {
                ck.unfixable(IssueKind::DotEntry, d, "no room for the '..' entry".into());
            }
        }
        // 4. The entries.
        let offs: Vec<usize> = {
            let mut v = Vec::new();
            let lim = if csum { bs - 12 } else { bs };
            let mut o = 0;
            while o + 12 <= lim {
                v.push(o);
                let rl = self.rec_len_from_disk(le16(b, o + 4));
                if rl < 12 {
                    break;
                }
                o += rl;
            }
            v
        };
        for (k, &o) in offs.iter().enumerate() {
            let ino = le32(b, o);
            if ino == 0 {
                continue;
            }
            if lblk == 0 && k < 2 {
                continue;
            }
            let nl = b[o + 6] as usize;
            let name = b[o + 8..o + 8 + nl].to_vec();
            let why = if nl == 0 {
                Some("an entry with an empty name".to_string())
            } else if ino > ck.ninodes || (ino < ck.first_ino && ino != ROOT_INO) {
                Some(format!("the entry refers to an invalid inode {}", ino))
            } else if !ck.iused.get(ino as u64) {
                Some(format!("the entry refers to deleted inode {}", ino))
            } else if name == b"." || name == b".." {
                Some("an extra '.' or '..' entry".to_string())
            } else if ino == d || ino == ROOT_INO {
                Some("a second link to a folder".to_string())
            } else if ck.idir.get(ino as u64) && ck.parent.contains_key(&ino) {
                Some(format!("a second link to folder {}", ck.path_of(ino)))
            } else if seen.contains(&name) {
                Some("a duplicate name".to_string())
            } else {
                None
            };
            if let Some(why) = why {
                ck.entry(IssueKind::BadEntry, d, &name, why);
                set_le32(b, o, 0);
                modified = true;
                continue;
            }
            seen.insert(name.clone());
            if name.iter().any(|&c| c == b'/' || c == 0) {
                ck.entry(IssueKind::BadEntry, d, &name, "the name contains invalid characters; they were replaced".into());
                for c in &mut b[o + 8..o + 8 + nl] {
                    if *c == b'/' || *c == 0 {
                        *c = b'.';
                    }
                }
                modified = true;
            }
            let want = if ft { ck.itype[ino as usize] } else { 0 };
            if b[o + 7] != want {
                ck.entry(IssueKind::BadEntry, d, &name, format!("the entry has file type {}, should be {}", b[o + 7], want));
                b[o + 7] = want;
                modified = true;
            }
            let name = b[o + 8..o + 8 + nl].to_vec();
            ck.add_ref(ino);
            if ck.idir.get(ino as u64) {
                ck.parent.insert(ino, d);
                ck.parent_entry.insert(ino, (d, pblk, o));
                ck.names.insert(ino, (d, name.clone()));
                if d == ROOT_INO && name == b"lost+found" {
                    ck.lost_found = ino;
                }
            } else if ck.interesting.contains(&ino) && !ck.names.contains_key(&ino) {
                ck.names.insert(ino, (d, name));
            }
        }
        Ok(modified)
    }

    // ---- pass 5 (before 3 and 4, which allocate): bitmaps and counts ----

    fn ck_bitmaps(&mut self, ck: &mut Ck) -> Result<(), Error> {
        let bs = self.bs;
        let ipg = self.sb.inodes_per_group() as usize;
        let csum = self.sb.metadata_csum();
        let gdcsum = GroupDesc::has_checksum(&self.sb);
        let seed = self.csum_seed;
        let itb = (ipg as u64 * self.inode_size as u64).div_ceil(bs as u64);
        let (mut free_b, mut free_i) = (0u64, 0u64);
        for g in 0..self.group_count {
            let mut gd = self.groups[g as usize].clone();
            let csum_was_ok = gd.checksum_ok(&self.sb, g);
            let mut dirty = false;
            let first = self.group_first_block(g);
            let n = self.group_blocks(g) as usize;
            // Block bitmap.
            let mut want = vec![0u8; bs];
            let mut used = 0usize;
            for i in 0..n {
                if ck.used.get(first + i as u64) {
                    set_bit(&mut want, i);
                    used += 1;
                }
            }
            for i in n..bs * 8 {
                set_bit(&mut want, i);
            }
            let uninit = gdcsum && gd.flags() & BG_BLOCK_UNINIT != 0;
            let have = if uninit {
                let mut h = vec![0u8; bs];
                for i in 0..self.group_super_overhead(g).min(n as u64) as usize {
                    set_bit(&mut h, i);
                }
                for (s, len) in [(gd.block_bitmap(), 1), (gd.inode_bitmap(), 1), (gd.inode_table(), itb)] {
                    for x in s..s + len {
                        if x >= first && x < first + n as u64 {
                            set_bit(&mut h, (x - first) as usize);
                        }
                    }
                }
                for i in n..bs * 8 {
                    set_bit(&mut h, i);
                }
                h
            } else {
                self.cache.get(&self.dev, gd.block_bitmap())?.to_vec()
            };
            let mut missing = 0;
            let mut extra = 0;
            let mut example = None;
            for i in 0..n {
                match (bit(&want, i), bit(&have, i)) {
                    (true, false) => {
                        missing += 1;
                        example.get_or_insert(first + i as u64);
                    }
                    (false, true) => {
                        extra += 1;
                        example.get_or_insert(first + i as u64);
                    }
                    _ => {}
                }
            }
            let pad_bad = !uninit && (n..bs * 8).any(|i| !bit(&have, i));
            if missing + extra > 0 || pad_bad {
                let mut d = format!("group {}: ", g);
                if missing > 0 {
                    d.push_str(&format!("{} blocks in use are marked free", missing));
                }
                if extra > 0 {
                    d.push_str(&format!("{}{} free blocks are marked in use", if missing > 0 { ", " } else { "" }, extra));
                }
                if let Some(x) = example {
                    d.push_str(&format!(" (first: block {})", x));
                }
                if missing + extra == 0 {
                    d.push_str("the padding at the end of the block bitmap is not set");
                }
                ck.fix(IssueKind::BlockBitmap, 0, d);
                self.cache.get_new(&self.dev, gd.block_bitmap(), Kind::Meta)?.copy_from_slice(&want);
                gd.set_flags(gd.flags() & !BG_BLOCK_UNINIT);
                dirty = true;
            } else if csum && !uninit {
                let nbytes = (self.sb.clusters_per_group() as usize / 8).min(bs);
                let c = crc32c_le(seed, &have[..nbytes]) & gd.csum_mask();
                if c != gd.block_bitmap_csum() {
                    ck.fix(IssueKind::BitmapChecksum, 0, format!("group {}: the block bitmap checksum is wrong", g));
                    dirty = true;
                }
            }
            let fb = (n - used) as u32;
            if gd.free_blocks() != fb {
                ck.fix(IssueKind::FreeCount, 0, format!("group {}: the free block count is {}, should be {}", g, gd.free_blocks(), fb));
                gd.set_free_blocks(fb);
                dirty = true;
            }
            free_b += fb as u64;
            // Inode bitmap.
            let mut want = vec![0u8; bs];
            let mut iused = 0usize;
            let mut dirs = 0u32;
            let mut last_used = 0usize;
            for i in 0..ipg {
                let ino = g as u64 * ipg as u64 + i as u64 + 1;
                if ck.iused.get(ino) {
                    set_bit(&mut want, i);
                    iused += 1;
                    last_used = i + 1;
                    if ck.idir.get(ino) {
                        dirs += 1;
                    }
                }
            }
            for i in ipg..bs * 8 {
                set_bit(&mut want, i);
            }
            let iuninit = gdcsum && gd.flags() & BG_INODE_UNINIT != 0;
            let have = if iuninit {
                let mut h = vec![0u8; bs];
                for i in ipg..bs * 8 {
                    set_bit(&mut h, i);
                }
                h
            } else {
                self.cache.get(&self.dev, gd.inode_bitmap())?.to_vec()
            };
            let (mut missing, mut extra, mut example) = (0, 0, None);
            for i in 0..ipg {
                match (bit(&want, i), bit(&have, i)) {
                    (true, false) => {
                        missing += 1;
                        example.get_or_insert(g as usize * ipg + i + 1);
                    }
                    (false, true) => {
                        extra += 1;
                        example.get_or_insert(g as usize * ipg + i + 1);
                    }
                    _ => {}
                }
            }
            let pad_bad = !iuninit && (ipg..bs * 8).any(|i| !bit(&have, i));
            if missing + extra > 0 || pad_bad {
                let mut d = format!("group {}: ", g);
                if missing > 0 {
                    d.push_str(&format!("{} inodes in use are marked free", missing));
                }
                if extra > 0 {
                    d.push_str(&format!("{}{} free inodes are marked in use", if missing > 0 { ", " } else { "" }, extra));
                }
                if let Some(x) = example {
                    d.push_str(&format!(" (first: inode {})", x));
                }
                if missing + extra == 0 {
                    d.push_str("the padding at the end of the inode bitmap is not set");
                }
                ck.fix(IssueKind::InodeBitmap, 0, d);
                self.cache.get_new(&self.dev, gd.inode_bitmap(), Kind::Meta)?.copy_from_slice(&want);
                gd.set_flags(gd.flags() & !BG_INODE_UNINIT);
                dirty = true;
            } else if csum && !iuninit {
                let nbytes = (ipg / 8).min(bs);
                let c = crc32c_le(seed, &have[..nbytes]) & gd.csum_mask();
                if c != gd.inode_bitmap_csum() {
                    ck.fix(IssueKind::BitmapChecksum, 0, format!("group {}: the inode bitmap checksum is wrong", g));
                    dirty = true;
                }
            }
            let fi = (ipg - iused) as u32;
            if gd.free_inodes() != fi {
                ck.fix(IssueKind::FreeCount, 0, format!("group {}: the free inode count is {}, should be {}", g, gd.free_inodes(), fi));
                gd.set_free_inodes(fi);
                dirty = true;
            }
            if gd.used_dirs() != dirs {
                ck.fix(IssueKind::FreeCount, 0, format!("group {}: the folder count is {}, should be {}", g, gd.used_dirs(), dirs));
                gd.set_used_dirs(dirs);
                dirty = true;
            }
            free_i += fi as u64;
            if gdcsum {
                let max_unused = (ipg - last_used) as u32;
                if gd.itable_unused() > max_unused {
                    ck.fix(IssueKind::GroupDesc, 0, format!("group {}: the unused inode count is {}, should be at most {}", g, gd.itable_unused(), max_unused));
                    gd.set_itable_unused(max_unused);
                    dirty = true;
                }
            } else if gd.flags() & (BG_BLOCK_UNINIT | BG_INODE_UNINIT) != 0 {
                ck.fix(IssueKind::GroupDesc, 0, format!("group {} is marked uninitialised, but the volume does not use that", g));
                gd.set_flags(gd.flags() & !(BG_BLOCK_UNINIT | BG_INODE_UNINIT));
                dirty = true;
            }
            if !csum_was_ok {
                ck.fix(IssueKind::GroupDescChecksum, 0, format!("group {}: the descriptor checksum is wrong", g));
                dirty = true;
            }
            self.groups[g as usize] = gd;
            if dirty {
                self.dirty_groups.insert(g);
                self.sb_dirty = true;
            }
        }
        if self.sb.free_blocks() != free_b {
            ck.fix(IssueKind::FreeCount, 0, format!("the free block count is {}, should be {}", self.sb.free_blocks(), free_b));
            self.sb.set_free_blocks(free_b);
            self.sb_dirty = true;
        }
        if self.sb.free_inodes() as u64 != free_i {
            ck.fix(IssueKind::FreeCount, 0, format!("the free inode count is {}, should be {}", self.sb.free_inodes(), free_i));
            self.sb.set_free_inodes(free_i as u32);
            self.sb_dirty = true;
        }
        Ok(())
    }

    // ---- pass 3: connectivity ----

    /// Create `/lost+found`.
    fn make_lost_found(&mut self, ck: &mut Ck) -> Result<u32, Error> {
        let root = self.root();
        let n = match self.create(root, "lost+found", true) {
            Ok(n) => n,
            Err(Error::Exists) => {
                ck.unfixable(IssueKind::LostFound, 0, "an entry named lost+found that is not a folder is in the way".into());
                return Ok(0);
            }
            Err(e) => return Err(e),
        };
        let lf = n.ino();
        let mut ind = self.read_inode(lf)?;
        ind.set_mode(S_IFDIR | 0o700);
        self.write_inode(&mut ind)?;
        ck.iused.set(lf as u64);
        ck.idir.set(lf as u64);
        ck.itype[lf as usize] = FT_DIR;
        ck.add_ref(lf);
        ck.parent.insert(lf, ROOT_INO);
        ck.dotdot.insert(lf, ROOT_INO);
        ck.names.insert(lf, (ROOT_INO, b"lost+found".to_vec()));
        ck.dirs.push(lf);
        ck.ndirs += 1;
        Ok(lf)
    }

    /// Give `ino` the name `#ino` in /lost+found.
    fn move_to_lost_found(&mut self, ck: &mut Ck, ino: u32) -> Result<bool, Error> {
        if ck.lost_found == 0 {
            return Ok(false);
        }
        let mut lf = self.read_inode(ck.lost_found)?;
        let name = format!("#{}", ino);
        if self.dir_lookup(&lf, name.as_bytes())?.is_some() {
            return Ok(false);
        }
        let ft = if self.sb.has_incompat(INCOMPAT_FILETYPE) { ck.itype[ino as usize] } else { 0 };
        self.dir_add(&mut lf, name.as_bytes(), ino, ft)?;
        self.write_inode(&mut lf)?;
        ck.add_ref(ino);
        ck.names.insert(ino, (ck.lost_found, name.into_bytes()));
        ck.moved += 1;
        Ok(true)
    }

    fn ck_connect(&mut self, ck: &mut Ck) -> Result<(), Error> {
        let lf_needed = ck.lost_found == 0;
        if lf_needed {
            ck.lost_found = self.make_lost_found(ck)?;
            if ck.lost_found != 0 {
                ck.fix(IssueKind::LostFound, 0, "the lost+found folder was missing; created".into());
            }
        }
        ck.parent.insert(ROOT_INO, ROOT_INO);
        let mut ok: BTreeSet<u32> = BTreeSet::new();
        ok.insert(ROOT_INO);
        let dirs = ck.dirs.clone();
        for &d in &dirs {
            if ok.contains(&d) {
                continue;
            }
            // Walk up to the root.
            let mut chain = vec![d];
            let mut x = d;
            let mut cycle = false;
            let top = loop {
                match ck.parent.get(&x) {
                    None => break Some(x),
                    Some(&p) if ok.contains(&p) => break None,
                    Some(&p) => {
                        if chain.contains(&p) || chain.len() > dirs.len() {
                            cycle = true;
                            break Some(d);
                        }
                        chain.push(p);
                        x = p;
                    }
                }
            };
            if let Some(t) = top {
                if cycle {
                    // Cut the loop: drop the entry linking `t`.
                    if let Some(&(pd, blk, off)) = ck.parent_entry.get(&t) {
                        let mut b = self.cache.get(&self.dev, blk)?.to_vec();
                        if le32(&b, off) == t {
                            set_le32(&mut b, off, 0);
                            let pind = self.raw_inode(pd)?;
                            if self.sb.metadata_csum() {
                                self.write_dir_block(&pind, blk, &mut b)?;
                            } else {
                                self.cache.get_new(&self.dev, blk, Kind::Meta)?.copy_from_slice(&b);
                            }
                            ck.sub_ref(t);
                        }
                    }
                    ck.parent.remove(&t);
                }
                if self.move_to_lost_found(ck, t)? {
                    ck.parent.insert(t, ck.lost_found);
                    ck.fix(IssueKind::Unattached, t, "the folder was not linked from any folder; moved to lost+found".into());
                } else {
                    ck.unfixable(IssueKind::Unattached, t, "the folder is not linked from any folder".into());
                }
            }
            for c in chain {
                ok.insert(c);
            }
        }
        // '..' entries, and the references of '.' and '..'.
        let dirs = ck.dirs.clone();
        for d in dirs {
            let Some(&want) = ck.parent.get(&d) else { continue };
            ck.add_ref(d);
            ck.add_ref(want);
            let have = ck.dotdot.get(&d).copied();
            if have.is_some_and(|h| h != want) {
                if have != Some(0) {
                    ck.fix(IssueKind::DotEntry, d, format!("'..' refers to inode {}, should be {}", have.unwrap_or(0), want));
                }
                self.set_dotdot(d, want)?;
            }
        }
        Ok(())
    }

    /// Point a directory's '..' entry at `parent`.
    fn set_dotdot(&mut self, d: u32, parent: u32) -> Result<(), Error> {
        let mut ind = self.read_inode(d)?;
        let crate::extent::Map::Mapped { pblk, .. } = self.map_block(&ind, 0)? else { return Ok(()) };
        let mut b = self.cache.get(&self.dev, pblk)?.to_vec();
        set_le32(&mut b, 12, parent);
        if ind.flags() & FL_INDEX != 0 {
            if self.sb.metadata_csum() {
                let bs = self.bs;
                let limit = le16(&b, 32) as usize;
                let count = le16(&b, 34) as usize;
                let t = 32 + limit * 8;
                if t + 8 <= bs && count <= limit {
                    let seed = ind.csum_seed(self.csum_seed);
                    let c = crc32c_le(seed, &b[..32 + count * 8]);
                    let c = crc32c_le(crc32c_le(c, &b[t..t + 4]), &[0; 4]);
                    set_le32(&mut b, t + 4, c);
                }
            }
            self.cache.get_new(&self.dev, pblk, Kind::Meta)?.copy_from_slice(&b);
        } else if self.sb.metadata_csum() {
            self.write_dir_block(&ind, pblk, &mut b)?;
        } else {
            self.cache.get_new(&self.dev, pblk, Kind::Meta)?.copy_from_slice(&b);
        }
        let _ = &mut ind;
        Ok(())
    }

    /// Find a name for the inodes mentioned in problems that have none yet
    /// (problems found after the directory pass), for the report.
    fn ck_names(&mut self, ck: &mut Ck) -> Result<(), Error> {
        let mut want: BTreeSet<u32> = ck.issues.iter().map(|i| i.ino).filter(|&i| i != 0 && i != ROOT_INO && !ck.names.contains_key(&i)).collect();
        if want.is_empty() {
            return Ok(());
        }
        let lim = self.bs - self.tail_size();
        for d in ck.dirs.clone() {
            let mut ind = self.raw_inode(d)?;
            let w = self.list_blocks(ck, &mut ind)?;
            for l in &w.leaves {
                for i in 0..l.len {
                    let b = self.cache.get(&self.dev, l.pblk + i)?.to_vec();
                    let mut o = 0;
                    while o + 12 <= lim {
                        let ino = le32(&b, o);
                        let rl = self.rec_len_from_disk(le16(&b, o + 4));
                        let nl = b[o + 6] as usize;
                        if rl < 12 || o + 8 + nl > self.bs {
                            break;
                        }
                        let dots = &b[o + 8..o + 8 + nl] == b"." || &b[o + 8..o + 8 + nl] == b"..";
                        if !dots && want.remove(&ino) {
                            ck.names.insert(ino, (d, b[o + 8..o + 8 + nl].to_vec()));
                            if want.is_empty() {
                                return Ok(());
                            }
                        }
                        o += rl;
                    }
                }
            }
        }
        Ok(())
    }

    // ---- pass 4: files without names, link counts ----

    fn ck_links(&mut self, ck: &mut Ck) -> Result<(), Error> {
        let dir_nlink = self.sb.has_ro_compat(RO_COMPAT_DIR_NLINK);
        for ino in 1..=ck.ninodes {
            if !ck.iused.get(ino as u64) || ck.special.contains(&ino) || (ino < ck.first_ino && ino != ROOT_INO) {
                continue;
            }
            let is_dir = ck.idir.get(ino as u64);
            if !is_dir && ck.refs_of(ino) == 0 {
                let mut ind = self.read_inode(ino)?;
                let huge = self.sb.has_ro_compat(RO_COMPAT_HUGE_FILE);
                if ind.size() == 0 && ind.blocks512(self.bs, huge) == 0 {
                    ck.fix(IssueKind::Unattached, 0, format!("inode {} is an empty file without a name; removed", ino));
                    self.release_inode(&mut ind)?;
                    ck.iused.clear(ino as u64);
                    continue;
                }
                if self.move_to_lost_found(ck, ino)? {
                    ck.fix(IssueKind::Unattached, ino, "the file had no name; moved to lost+found".into());
                } else {
                    ck.unfixable(IssueKind::Unattached, ino, "the file has no name".into());
                    continue;
                }
            }
            let counted = ck.refs_of(ino);
            let mut ind = self.read_inode(ino)?;
            let stored = ind.links() as u32;
            let want = if is_dir && dir_nlink && counted > LINK_MAX { 1 } else { counted };
            if stored != want && counted > 0 {
                ck.fix(IssueKind::LinkCount, ino, format!("the link count is {}, should be {}", stored, want));
                ind.set_links(want.min(u16::MAX as u32) as u16);
                self.write_inode(&mut ind)?;
            }
        }
        Ok(())
    }
}
