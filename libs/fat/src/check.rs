//! Consistency check and repair ("fsck") of FAT volumes.
//!
//! [`FatFs::check`] verifies a mounted volume and, with
//! [`CheckOptions::repair`], fixes what it finds:
//!
//! * boot sector signature and the FAT32 backup boot sector,
//! * the FSInfo sector (signatures, free-cluster count, next-free hint),
//! * consistency of the FAT copies (differing sectors are taken from the
//!   copy with fewer invalid entries),
//! * the media descriptor in FAT entry 0,
//! * cluster chains: links to free, reserved or out-of-range clusters,
//!   loops, cross-linked files (the second file gets its own copy of the
//!   shared clusters), chains longer than the file (truncated) or shorter
//!   (the size is reduced),
//! * directory entries: invalid or duplicate short names (renamed), bad first
//!   clusters, "." / ".." entries, orphaned long-file-name entries,
//!   directories with a size, misplaced volume labels,
//! * lost clusters (allocated but not part of any file): freed, or saved as
//!   `/FOUND.000/FILE0000.CHK` files.
//!
//! [`check_device`] additionally restores a broken primary boot sector from
//! the FAT32 backup and clears the "not cleanly unmounted" flag.
//!
//! The checker only writes when it found a problem and repair was requested,
//! so a healthy volume is never modified. Every finding is listed in the
//! returned [`Report`].

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::dirent::*;
use crate::fs::{FatType, Geometry};
use crate::name;
use crate::{BlockDev, Error, FatFs, SECTOR_SIZE};

const SS: usize = SECTOR_SIZE;
/// Largest volume (in clusters) the checker accepts; its bitmaps then use
/// at most 4 MiB.
const MAX_CHECK_CLUSTERS: u32 = 1 << 24;
/// Sectors compared per step when comparing FAT copies.
const FAT_CMP_CHUNK: u64 = 64;
/// Directory nesting followed before giving up (deeper trees are cut).
const MAX_DEPTH: usize = 256;
/// Lost chains saved as files at most (the rest is freed).
const MAX_SAVED_CHAINS: u32 = 10_000;
/// Offset of the FAT32 "clean shutdown" flag in FAT entry 1.
const FAT32_CLEAN: u32 = 0x0800_0000;
/// Offset of the FAT16 "clean shutdown" flag in FAT entry 1.
const FAT16_CLEAN: u32 = 0x8000;

/// What to do with lost clusters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LostAction {
    /// Mark them free.
    Free,
    /// Keep their data as `/FOUND.000/FILEnnnn.CHK` files.
    Save,
}

/// Options for [`FatFs::check`].
#[derive(Debug, Clone, Copy)]
pub struct CheckOptions {
    /// Fix the problems found (otherwise the volume is only read).
    pub repair: bool,
    /// How lost clusters are repaired.
    pub lost: LostAction,
}

impl CheckOptions {
    /// Only check, never write.
    pub const CHECK: CheckOptions = CheckOptions {
        repair: false,
        lost: LostAction::Save,
    };
    /// Check and repair, saving lost data as `.CHK` files.
    pub const REPAIR: CheckOptions = CheckOptions {
        repair: true,
        lost: LostAction::Save,
    };
}

/// The kind of a problem found by the checker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueKind {
    /// The primary boot sector is damaged (bad signature, unreadable BPB).
    BootSector,
    /// The FAT32 backup boot sector differs from the primary one.
    BackupBootSector,
    /// The FSInfo sector has bad signatures or a bad next-free hint.
    FsInfo,
    /// The free-cluster count in FSInfo is wrong.
    FreeCount,
    /// The FAT copies differ.
    FatCopies,
    /// FAT entry 0 does not hold the media descriptor.
    FatMedia,
    /// A cluster chain links to a free, reserved or out-of-range cluster.
    BadLink,
    /// A cluster chain loops back onto itself.
    ChainLoop,
    /// Two files or directories share clusters.
    CrossLinked,
    /// A cluster chain is longer than the file size needs.
    ChainTooLong,
    /// The file size is larger than its cluster chain.
    ChainTooShort,
    /// The first cluster of an entry is invalid.
    BadFirstCluster,
    /// Clusters are allocated but belong to no file.
    LostClusters,
    /// A short name contains invalid characters.
    BadName,
    /// Two entries of a directory have the same short name.
    DuplicateName,
    /// A "." or ".." entry is missing, wrong or misplaced.
    DotEntry,
    /// Long-file-name entries that belong to no short entry.
    OrphanLfn,
    /// A directory entry records a non-zero size.
    DirSize,
    /// An entry that must not be there (e.g. a volume label in a folder).
    BadEntry,
}

impl IssueKind {
    /// A stable identifier (used in [`Report::to_text`]).
    pub fn id(self) -> &'static str {
        match self {
            IssueKind::BootSector => "boot-sector",
            IssueKind::BackupBootSector => "backup-boot-sector",
            IssueKind::FsInfo => "fsinfo",
            IssueKind::FreeCount => "free-count",
            IssueKind::FatCopies => "fat-copies",
            IssueKind::FatMedia => "fat-media",
            IssueKind::BadLink => "bad-link",
            IssueKind::ChainLoop => "chain-loop",
            IssueKind::CrossLinked => "cross-linked",
            IssueKind::ChainTooLong => "chain-too-long",
            IssueKind::ChainTooShort => "chain-too-short",
            IssueKind::BadFirstCluster => "bad-first-cluster",
            IssueKind::LostClusters => "lost-clusters",
            IssueKind::BadName => "bad-name",
            IssueKind::DuplicateName => "duplicate-name",
            IssueKind::DotEntry => "dot-entry",
            IssueKind::OrphanLfn => "orphan-lfn",
            IssueKind::DirSize => "dir-size",
            IssueKind::BadEntry => "bad-entry",
        }
    }
}

/// One problem found by the checker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    /// What is wrong.
    pub kind: IssueKind,
    /// Path of the affected file or directory ("/" for volume structures).
    pub path: String,
    /// Human-readable details (English).
    pub detail: String,
    /// Whether the problem was repaired.
    pub fixed: bool,
}

/// Result of [`FatFs::check`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// Every problem found, in the order found.
    pub issues: Vec<Issue>,
    /// Whether repairs were requested.
    pub repair: bool,
    /// The volume was marked as not cleanly unmounted.
    pub was_dirty: bool,
    /// Regular files seen.
    pub files: u32,
    /// Directories seen (including the root).
    pub dirs: u32,
    /// Data clusters on the volume.
    pub total_clusters: u32,
    /// Free clusters (after repairs).
    pub free_clusters: u32,
    /// Clusters marked bad.
    pub bad_clusters: u32,
    /// Lost clusters found.
    pub lost_clusters: u32,
    /// Cluster size in bytes.
    pub cluster_size: u32,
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

    /// Serialise as text: a `summary` line with `key=value` fields, then
    /// one `issue` line per problem with tab-separated kind, fixed (0/1),
    /// path and detail.
    pub fn to_text(&self) -> String {
        let mut s = format!(
            "summary\tmode={}\tfiles={}\tdirs={}\tclusters={}\tfree={}\tbad={}\tlost={}\tcluster_size={}\tdirty={}\tproblems={}\tfixed={}\n",
            if self.repair { "repair" } else { "check" },
            self.files,
            self.dirs,
            self.total_clusters,
            self.free_clusters,
            self.bad_clusters,
            self.lost_clusters,
            self.cluster_size,
            self.was_dirty as u8,
            self.problems(),
            self.fixed()
        );
        for i in &self.issues {
            let clean = |t: &str| t.replace(['\t', '\n'], " ");
            s.push_str(&format!(
                "issue\t{}\t{}\t{}\t{}\n",
                i.kind.id(),
                i.fixed as u8,
                clean(&i.path),
                clean(&i.detail)
            ));
        }
        s
    }
}

/// A plain bitmap over cluster numbers.
struct Bits(Vec<u64>);

impl Bits {
    fn new(n: u32) -> Bits {
        Bits(vec![0; (n as usize).div_ceil(64) + 1])
    }
    fn get(&self, i: u32) -> bool {
        self.0[(i / 64) as usize] & (1 << (i % 64)) != 0
    }
    fn set(&mut self, i: u32) {
        self.0[(i / 64) as usize] |= 1 << (i % 64);
    }
    fn clear(&mut self, i: u32) {
        self.0[(i / 64) as usize] &= !(1 << (i % 64));
    }
}

/// Where the entries of a directory live.
struct DirLoc {
    /// The fixed FAT12/16 root directory region.
    fixed: bool,
    /// Directory key (first cluster, 0 for the fixed root).
    key: u32,
    /// The (validated) cluster chain of the directory.
    clusters: Vec<u32>,
}

/// A directory waiting to be scanned.
struct PendingDir {
    loc: DirLoc,
    path: String,
    /// Key that ".." must hold (0 = the root).
    parent: u32,
    depth: usize,
}

/// Long-file-name entries collected before a short entry.
struct LfnRun {
    /// Index of the first entry of the run.
    start: u32,
    /// Number of entries collected.
    count: u32,
    /// Next expected sequence number (0 = complete).
    expect: u8,
    /// Total entries announced by the first (0x40) entry.
    total: u8,
    csum: u8,
    units: [u16; 20 * LFN_CHARS],
}

/// State of a running check.
struct Ck {
    opts: CheckOptions,
    report: Report,
    /// Clusters owned by a file or directory.
    used: Bits,
    /// Clusters of the chain being walked.
    cur: Bits,
    /// The checker modified the FAT.
    fat_changed: bool,
}

impl Ck {
    fn issue(&mut self, kind: IssueKind, path: &str, detail: String) {
        let fixed = self.opts.repair;
        self.report.issues.push(Issue {
            kind,
            path: path.to_string(),
            detail,
            fixed,
        });
    }

    fn issue_unfixed(&mut self, kind: IssueKind, path: &str, detail: String) {
        self.report.issues.push(Issue {
            kind,
            path: path.to_string(),
            detail,
            fixed: false,
        });
    }
}

/// Result of walking one cluster chain.
struct Walk {
    clusters: Vec<u32>,
    /// The chain was cut short because it ran into another chain (only
    /// reported, in check mode).
    cross_unfixed: bool,
}

fn join(dir: &str, name: &str) -> String {
    if dir == "/" {
        format!("/{name}")
    } else {
        format!("{dir}/{name}")
    }
}

/// Characters never allowed in a short name (dosfstools' list).
fn bad_short_char(b: u8) -> bool {
    b < 0x20 || b == 0x7F || b"*?<>|\"\\/:".contains(&b)
}

/// Whether an 11-byte short name is invalid.
fn bad_short_name(n: &[u8; 11]) -> bool {
    if n[0] == b' ' {
        return true;
    }
    n.iter()
        .enumerate()
        .any(|(i, &b)| !(i == 0 && b == 0x05) && bad_short_char(b))
}

/// Replace invalid characters of a short name and make it unique among
/// `taken` (by appending `~N` to the base name).
fn fix_short_name(n: &[u8; 11], taken: &BTreeSet<[u8; 11]>) -> [u8; 11] {
    let mut out = *n;
    for (i, b) in out.iter_mut().enumerate() {
        if !(i == 0 && *b == 0x05) && (bad_short_char(*b) || *b == b'.') {
            *b = b'_';
        }
    }
    if out[0] == b' ' {
        out[0] = b'_';
    }
    if !taken.contains(&out) {
        return out;
    }
    let base_len = out[..8]
        .iter()
        .rposition(|&b| b != b' ')
        .map_or(0, |p| p + 1);
    for k in 1..1_000_000u32 {
        let tail = format!("~{k}");
        let keep = base_len.min(8 - tail.len());
        let mut cand = out;
        cand[keep..8].fill(b' ');
        cand[keep..keep + tail.len()].copy_from_slice(tail.as_bytes());
        if !taken.contains(&cand) {
            return cand;
        }
    }
    out
}

/// Show a short name for reports.
fn short_str(n: &[u8; 11]) -> String {
    name::short_display(n, 0)
}

impl<D: BlockDev> FatFs<D> {
    /// Check the volume and (with `opts.repair`) repair it. See the
    /// [module documentation](crate::check) for what is verified.
    ///
    /// Pending changes are flushed first. Volumes with more than 16 M
    /// clusters are refused with [`Error::Unsupported`].
    pub fn check(&mut self, opts: &CheckOptions) -> Result<Report, Error> {
        if self.geo.cluster_count > MAX_CHECK_CLUSTERS {
            return Err(Error::Unsupported);
        }
        self.flush()?;
        self.forget_positions();
        let n = self.geo.max_cluster + 1;
        let mut ck = Ck {
            opts: *opts,
            report: Report {
                repair: opts.repair,
                total_clusters: self.geo.cluster_count,
                cluster_size: self.geo.cluster_bytes,
                ..Report::default()
            },
            used: Bits::new(n),
            cur: Bits::new(n),
            fat_changed: false,
        };
        ck.report.was_dirty = self.is_marked_dirty()?;
        self.ck_boot_sector(&mut ck)?;
        self.ck_fat_copies(&mut ck)?;
        self.ck_media(&mut ck)?;
        self.ck_tree(&mut ck)?;
        self.ck_lost(&mut ck)?;
        self.ck_fsinfo(&mut ck)?;
        if ck.fat_changed {
            self.free_count = None;
            self.fsinfo_dirty = true;
            self.forget_positions();
        }
        if opts.repair {
            self.flush()?;
        }
        Ok(ck.report)
    }

    // ----------------------------------------------------------------
    // Clean-shutdown flag
    // ----------------------------------------------------------------

    /// Offset of the "state" byte in the boot sector (bit 0 = dirty, as
    /// used by Linux).
    fn state_offset(&self) -> usize {
        if self.is_fat32() { 0x41 } else { 0x25 }
    }

    /// The "clean shutdown" flag in FAT entry 1 (FAT16/32 only).
    fn clean_bit(&self) -> Option<u32> {
        match self.geo.fat_type {
            FatType::Fat12 => None,
            FatType::Fat16 => Some(FAT16_CLEAN),
            FatType::Fat32 => Some(FAT32_CLEAN),
        }
    }

    /// Whether the volume is marked as in use / not cleanly unmounted:
    /// the clean flag in FAT entry 1 is cleared, or bit 0 of the boot
    /// sector state byte is set.
    pub fn is_marked_dirty(&mut self) -> Result<bool, Error> {
        let mut bs = [0u8; SS];
        self.dev.read(0, &mut bs).map_err(|_| Error::Io)?;
        if bs[self.state_offset()] & 1 != 0 {
            return Ok(true);
        }
        Ok(match self.clean_bit() {
            Some(bit) => self.fat_get(1)? & bit == 0,
            None => false,
        })
    }

    /// Mark the volume as in use (`true`, done while it is mounted
    /// read-write) or cleanly unmounted (`false`). The mark is written to
    /// the device immediately, together with any other pending changes.
    ///
    /// FAT16/32 use the clean flag in FAT entry 1 (like Windows); FAT12,
    /// which has none, uses bit 0 of the boot sector state byte (like
    /// Linux). Clearing the mark also clears that state bit.
    pub fn set_dirty_mark(&mut self, dirty: bool) -> Result<(), Error> {
        let mut use_state = self.clean_bit().is_none();
        if let Some(bit) = self.clean_bit() {
            let v = self.fat_get(1)?;
            let nv = if dirty { v & !bit } else { v | bit };
            if nv != v {
                self.fat_write(1, nv)?;
            }
        }
        if !dirty {
            use_state = true;
        }
        if use_state {
            let mut bs = [0u8; SS];
            self.dev.read(0, &mut bs).map_err(|_| Error::Io)?;
            let off = self.state_offset();
            let nb = if dirty { bs[off] | 1 } else { bs[off] & !1 };
            if nb != bs[off] {
                bs[off] = nb;
                self.dev.write(0, &bs).map_err(|_| Error::Io)?;
                self.cache.absorb(0, &bs);
            }
        }
        self.flush()
    }

    // ----------------------------------------------------------------
    // Boot sector, FSInfo, FAT copies
    // ----------------------------------------------------------------

    fn read_raw(&mut self, lba: u64) -> Result<[u8; SS], Error> {
        let mut b = [0u8; SS];
        self.dev.read(lba, &mut b).map_err(|_| Error::Io)?;
        self.cache.overlay(lba, &mut b);
        Ok(b)
    }

    fn write_raw(&mut self, lba: u64, b: &[u8; SS]) -> Result<(), Error> {
        self.dev.write(lba, b).map_err(|_| Error::Io)?;
        self.cache.absorb(lba, b);
        Ok(())
    }

    fn ck_boot_sector(&mut self, ck: &mut Ck) -> Result<(), Error> {
        let mut bs = self.read_raw(0)?;
        if bs[510] != 0x55 || bs[511] != 0xAA {
            ck.issue(
                IssueKind::BootSector,
                "/",
                "boot sector signature 0x55AA is missing".into(),
            );
            if ck.opts.repair {
                bs[510] = 0x55;
                bs[511] = 0xAA;
                self.write_raw(0, &bs)?;
            }
        }
        if !self.is_fat32() {
            return Ok(());
        }
        let rsvd = rd16(&bs, 0x0E) as u64;
        let backup = rd16(&bs, 0x32) as u64;
        if backup == 0 || backup == 0xFFFF || backup >= rsvd {
            return Ok(());
        }
        let bk = self.read_raw(backup)?;
        let so = self.state_offset();
        let differs = (0..SS).any(|i| i != so && bs[i] != bk[i]);
        if differs {
            let n = (0..SS).filter(|&i| i != so && bs[i] != bk[i]).count();
            ck.issue(
                IssueKind::BackupBootSector,
                "/",
                format!("backup boot sector differs from the primary in {n} bytes; rewritten from the primary"),
            );
            if ck.opts.repair {
                let mut nb = bs;
                nb[so] = bk[so];
                self.write_raw(backup, &nb)?;
            }
        }
        Ok(())
    }

    /// FSInfo signatures, hint and free count. Runs last, after the FAT has
    /// been repaired.
    fn ck_fsinfo(&mut self, ck: &mut Ck) -> Result<(), Error> {
        // Free and bad clusters, as the FAT now stands.
        let mut free = 0u32;
        let mut bad = 0u32;
        let bad_mark = self.eoc_min() - 1;
        for c in 2..=self.geo.max_cluster {
            match self.fat_get(c)? {
                0 => free += 1,
                v if v == bad_mark => bad += 1,
                _ => {}
            }
        }
        ck.report.free_clusters = free;
        ck.report.bad_clusters = bad;
        if !self.is_fat32() {
            return Ok(());
        }
        let bs = self.read_raw(0)?;
        let lba = rd16(&bs, 0x30) as u64;
        let rsvd = rd16(&bs, 0x0E) as u64;
        if lba == 0 || lba == 0xFFFF || lba >= rsvd {
            return Ok(());
        }
        let mut fi = self.read_raw(lba)?;
        let sig_ok = rd32(&fi, 0) == 0x4161_5252
            && rd32(&fi, 0x1E4) == 0x6141_7272
            && rd32(&fi, 0x1FC) == 0xAA55_0000;
        let mut write = false;
        if !sig_ok {
            ck.issue(
                IssueKind::FsInfo,
                "/",
                "FSInfo sector signatures are invalid; rebuilt".into(),
            );
            fi = [0u8; SS];
            wr32(&mut fi, 0, 0x4161_5252);
            wr32(&mut fi, 0x1E4, 0x6141_7272);
            wr32(&mut fi, 0x1FC, 0xAA55_0000);
            wr32(&mut fi, 0x1E8, free);
            wr32(&mut fi, 0x1EC, 0xFFFF_FFFF);
            write = true;
        } else {
            let stored = rd32(&fi, 0x1E8);
            if stored != 0xFFFF_FFFF && stored != free && ck.fat_changed {
                // A consequence of the repairs above, not a separate problem.
                wr32(&mut fi, 0x1E8, free);
                write = true;
            } else if stored != 0xFFFF_FFFF && stored != free {
                ck.issue(
                    IssueKind::FreeCount,
                    "/",
                    format!("free cluster count is {stored}, actually {free}"),
                );
                wr32(&mut fi, 0x1E8, free);
                write = true;
            }
            let hint = rd32(&fi, 0x1EC);
            if hint != 0xFFFF_FFFF && (hint < 2 || hint > self.geo.max_cluster) {
                ck.issue(
                    IssueKind::FsInfo,
                    "/",
                    format!("next free cluster hint {hint} is out of range"),
                );
                wr32(&mut fi, 0x1EC, 0xFFFF_FFFF);
                write = true;
            }
        }
        if write && ck.opts.repair {
            self.write_raw(lba, &fi)?;
            self.geo.fsinfo = Some(lba);
            self.free_count = Some(free);
        }
        Ok(())
    }

    /// Number of entries in a FAT buffer that cannot be valid: links to
    /// reserved or out-of-range clusters. `first` is the entry number of
    /// the first entry in `buf` (FAT16/32 only).
    fn invalid_entries(&self, buf: &[u8], first: u64) -> u32 {
        let width = if self.is_fat32() { 4 } else { 2 };
        let max = self.geo.max_cluster as u64;
        let bad_mark = (self.eoc_min() - 1) as u64;
        let mut n = 0;
        for (i, e) in buf.chunks_exact(width).enumerate() {
            let c = first + i as u64;
            if c < 2 || c > max {
                continue;
            }
            let v = if width == 4 {
                (rd32(e, 0) & 0x0FFF_FFFF) as u64
            } else {
                rd16(e, 0) as u64
            };
            if v == 1 || (v > max && v < bad_mark) || v == c {
                n += 1;
            }
        }
        n
    }

    /// Invalid entries of a whole FAT12 table read into `buf`.
    fn invalid_entries12(&self, buf: &[u8]) -> u32 {
        let max = self.geo.max_cluster;
        let mut n = 0;
        for c in 2..=max {
            let off = (c + c / 2) as usize;
            if off + 1 >= buf.len() {
                break;
            }
            let v = buf[off] as u32 | (buf[off + 1] as u32) << 8;
            let v = if c & 1 != 0 { v >> 4 } else { v & 0xFFF };
            if v == 1 || (v > max && v < 0xFF7) || v == c {
                n += 1;
            }
        }
        n
    }

    fn ck_fat_copies(&mut self, ck: &mut Ck) -> Result<(), Error> {
        let Some(m) = self.geo.mirror else {
            return Ok(());
        };
        let copies = m.copies as u64 + 1;
        let len = m.len;
        let fat12 = self.geo.fat_type == FatType::Fat12;
        // Sectors (relative to the FAT start) that differ, and a score per
        // copy (number of invalid entries in those sectors).
        let mut diff: Vec<u64> = Vec::new();
        let mut score = vec![0u32; copies as usize];
        let mut bufs: Vec<Vec<u8>> = (0..copies)
            .map(|_| vec![0u8; FAT_CMP_CHUNK as usize * SS])
            .collect();
        let mut off = 0;
        while off < len {
            let n = (len - off).min(FAT_CMP_CHUNK);
            let bytes = n as usize * SS;
            for k in 0..copies {
                let lba = m.start + k * len + off;
                let b = &mut bufs[k as usize][..bytes];
                self.dev.read(lba, b).map_err(|_| Error::Io)?;
                if k == 0 {
                    self.cache.overlay(lba, b);
                }
            }
            for i in 0..n as usize {
                let s0 = &bufs[0][i * SS..(i + 1) * SS];
                if (1..copies as usize).any(|k| bufs[k][i * SS..(i + 1) * SS] != *s0) {
                    diff.push(off + i as u64);
                    if !fat12 {
                        let per = (SS / if self.is_fat32() { 4 } else { 2 }) as u64;
                        let first = (off + i as u64) * per;
                        for (k, sc) in score.iter_mut().enumerate() {
                            *sc += self.invalid_entries(&bufs[k][i * SS..(i + 1) * SS], first);
                        }
                    }
                }
            }
            off += n;
        }
        if diff.is_empty() {
            return Ok(());
        }
        if fat12 {
            // FAT12 tables are tiny: score the whole table of each copy.
            let used = ((self.geo.max_cluster as u64 + 1) * 3 / 2 + 1).div_ceil(SS as u64);
            let n = used.min(len);
            for (k, sc) in score.iter_mut().enumerate() {
                let mut b = vec![0u8; n as usize * SS];
                let lba = m.start + k as u64 * len;
                self.dev.read(lba, &mut b).map_err(|_| Error::Io)?;
                if k == 0 {
                    self.cache.overlay(lba, &mut b);
                }
                *sc = self.invalid_entries12(&b);
            }
        }
        // The copy with the fewest invalid entries wins; ties go to the
        // primary FAT.
        let best = (0..copies as usize).min_by_key(|&k| (score[k], k)).unwrap_or(0);
        ck.issue(
            IssueKind::FatCopies,
            "/",
            format!(
                "the {} FAT copies differ in {} sectors; copy {} was used (invalid entries per copy: {:?})",
                copies,
                diff.len(),
                best + 1,
                score
            ),
        );
        if !ck.opts.repair {
            return Ok(());
        }
        // Write the chosen sectors into the primary FAT through the cache;
        // the cache mirrors them onto every other copy when flushing.
        for &s in &diff {
            let mut b = [0u8; SS];
            let src = m.start + best as u64 * len + s;
            self.dev.read(src, &mut b).map_err(|_| Error::Io)?;
            if best == 0 {
                self.cache.overlay(src, &mut b);
            }
            let slot = self.cache.get_overwrite(&self.dev, m.start + s)?;
            self.cache.sector_mut(slot).copy_from_slice(&b);
        }
        self.cache.flush(&self.dev)?;
        ck.fat_changed = true;
        Ok(())
    }

    fn ck_media(&mut self, ck: &mut Ck) -> Result<(), Error> {
        let bs = self.read_raw(0)?;
        let media = bs[0x15] as u32;
        let want = match self.geo.fat_type {
            FatType::Fat12 => 0xF00 | media,
            FatType::Fat16 => 0xFF00 | media,
            FatType::Fat32 => 0x0FFF_FF00 | media,
        };
        let v = self.fat_get(0)?;
        if v != want {
            ck.issue(
                IssueKind::FatMedia,
                "/",
                format!("FAT entry 0 is {v:#x}, expected {want:#x}"),
            );
            if ck.opts.repair {
                self.fat_write(0, want)?;
            }
        }
        Ok(())
    }

    // ----------------------------------------------------------------
    // Chains
    // ----------------------------------------------------------------

    /// The value FAT entry `c` must get to cut a chain after it.
    fn ck_cut(&mut self, ck: &mut Ck, c: u32) -> Result<(), Error> {
        if ck.opts.repair {
            let eoc = self.eoc();
            self.fat_set(c, eoc)?;
            ck.fat_changed = true;
        }
        Ok(())
    }

    /// Whether `c` can start a chain: in range, not free, not bad.
    fn ck_startable(&mut self, c: u32) -> Result<bool, Error> {
        if c < 2 || c > self.geo.max_cluster {
            return Ok(false);
        }
        let v = self.fat_get(c)?;
        Ok(v != 0 && v != self.eoc_min() - 1 && v != 1)
    }

    /// Walk and claim the chain starting at `first` (valid, unclaimed).
    /// `expect` is the cluster count a file needs (`None` for directories).
    /// Bad links, loops and too-long chains are cut; a chain that runs into
    /// clusters owned by another file gets copies of the shared clusters.
    fn ck_walk(
        &mut self,
        ck: &mut Ck,
        first: u32,
        expect: Option<u32>,
        path: &str,
    ) -> Result<Walk, Error> {
        let mut list = Vec::new();
        let mut cross_unfixed = false;
        let mut c = first;
        loop {
            ck.used.set(c);
            ck.cur.set(c);
            list.push(c);
            let v = self.fat_get(c)?;
            let is_end = v >= self.eoc_min();
            if expect == Some(list.len() as u32) {
                if !is_end {
                    ck.issue(
                        IssueKind::ChainTooLong,
                        path,
                        format!("cluster chain is longer than the file size needs ({} clusters); truncated", list.len()),
                    );
                    self.ck_cut(ck, c)?;
                }
                break;
            }
            if is_end {
                break;
            }
            if v < 2 || v > self.geo.max_cluster {
                ck.issue(
                    IssueKind::BadLink,
                    path,
                    format!("cluster {c} links to invalid cluster {v:#x}; chain ends there"),
                );
                self.ck_cut(ck, c)?;
                break;
            }
            if !self.ck_startable(v)? {
                ck.issue(
                    IssueKind::BadLink,
                    path,
                    format!("cluster {c} links to cluster {v}, which is free or bad; chain ends there"),
                );
                self.ck_cut(ck, c)?;
                break;
            }
            if ck.cur.get(v) {
                ck.issue(
                    IssueKind::ChainLoop,
                    path,
                    format!("cluster chain loops (cluster {c} links back to {v}); cut"),
                );
                self.ck_cut(ck, c)?;
                break;
            }
            if ck.used.get(v) {
                let need = expect.map(|e| e - list.len() as u32);
                match self.ck_cross(ck, path, Some(c), v, need)? {
                    Some(copies) => list.extend(copies),
                    None => cross_unfixed = !ck.opts.repair,
                }
                break;
            }
            c = v;
        }
        for &x in &list {
            ck.cur.clear(x);
        }
        Ok(Walk {
            clusters: list,
            cross_unfixed,
        })
    }

    /// A chain (after `prev`, or from the directory entry if `prev` is
    /// `None`) continues into `shared`, which another file owns. With
    /// repair, files get copies of up to `need` shared clusters (linked
    /// after `prev`; the caller links a copied first cluster); directories
    /// (`need == None`) and files on a full volume are cut instead.
    /// Returns the copied clusters, if any.
    fn ck_cross(
        &mut self,
        ck: &mut Ck,
        path: &str,
        prev: Option<u32>,
        shared: u32,
        need: Option<u32>,
    ) -> Result<Option<Vec<u32>>, Error> {
        // The shared part as the other owner sees it.
        let mut src = Vec::new();
        if let Some(need) = need {
            let mut seen = BTreeSet::new();
            let mut c = shared;
            while (src.len() as u32) < need {
                src.push(c);
                seen.insert(c);
                match self.fat_get(c)? {
                    v if v >= 2 && v <= self.geo.max_cluster && !seen.contains(&v) => c = v,
                    _ => break,
                }
            }
        }
        if !ck.opts.repair || src.is_empty() {
            ck.issue(
                IssueKind::CrossLinked,
                path,
                format!("shares cluster {shared} with another file; {}", if src.is_empty() { "chain cut" } else { "the shared clusters are copied" }),
            );
            if let Some(p) = prev {
                self.ck_cut(ck, p)?;
            }
            return Ok(None);
        }
        let hint = self.next_free;
        let copies = match self.alloc_chain(src.len() as u32, hint) {
            Ok(first) => {
                let mut v = Vec::with_capacity(src.len());
                let mut c = first;
                loop {
                    v.push(c);
                    match self.fat_get(c)? {
                        x if x >= self.eoc_min() => break,
                        x => c = x,
                    }
                }
                v
            }
            Err(Error::NoSpace) => {
                ck.issue(
                    IssueKind::CrossLinked,
                    path,
                    format!("shares cluster {shared} with another file; no space to copy it, so the file was truncated"),
                );
                if let Some(p) = prev {
                    self.ck_cut(ck, p)?;
                }
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        ck.fat_changed = true;
        let mut buf = vec![0u8; self.geo.cluster_bytes as usize];
        for (s, d) in src.iter().zip(&copies) {
            let sl = self.cluster_lba(*s);
            self.dev.read(sl, &mut buf).map_err(|_| Error::Io)?;
            self.cache.overlay(sl, &mut buf);
            let dl = self.cluster_lba(*d);
            self.dev.write(dl, &buf).map_err(|_| Error::Io)?;
            self.cache.absorb(dl, &buf);
            ck.used.set(*d);
        }
        if let Some(p) = prev {
            self.fat_set(p, copies[0])?;
        }
        ck.issue(
            IssueKind::CrossLinked,
            path,
            format!("shared {} clusters (from cluster {shared}) with another file; gave it its own copy", copies.len()),
        );
        Ok(Some(copies))
    }

    // ----------------------------------------------------------------
    // Directory tree
    // ----------------------------------------------------------------

    fn epc(&self) -> u32 {
        self.geo.cluster_bytes / ENTRY_SIZE as u32
    }

    fn loc_entries(&self, loc: &DirLoc) -> u32 {
        if loc.fixed {
            self.geo.root_entries
        } else {
            (loc.clusters.len() as u32).saturating_mul(self.epc()).min(65536)
        }
    }

    fn loc_lba(&self, loc: &DirLoc, idx: u32) -> (u64, usize) {
        let eps = (SS / ENTRY_SIZE) as u32;
        let off = (idx % eps) as usize * ENTRY_SIZE;
        if loc.fixed {
            return (self.geo.root_start + (idx / eps) as u64, off);
        }
        let epc = self.epc();
        let c = loc.clusters[(idx / epc) as usize];
        (self.cluster_lba(c) + ((idx % epc) / eps) as u64, off)
    }

    fn loc_read(&mut self, loc: &DirLoc, idx: u32) -> Result<RawEnt, Error> {
        let (lba, off) = self.loc_lba(loc, idx);
        let slot = self.cache.get(&self.dev, lba, 1)?;
        let mut e = RawEnt::zeroed();
        e.0.copy_from_slice(&self.cache.sector(slot)[off..off + ENTRY_SIZE]);
        Ok(e)
    }

    fn loc_write(&mut self, ck: &Ck, loc: &DirLoc, idx: u32, e: &RawEnt) -> Result<(), Error> {
        if !ck.opts.repair {
            return Ok(());
        }
        let (lba, off) = self.loc_lba(loc, idx);
        let slot = self.cache.get(&self.dev, lba, 1)?;
        self.cache.sector_mut(slot)[off..off + ENTRY_SIZE].copy_from_slice(&e.0);
        Ok(())
    }

    /// Mark entries `from..=to` deleted.
    fn loc_delete(&mut self, ck: &Ck, loc: &DirLoc, from: u32, to: u32) -> Result<(), Error> {
        for i in from..=to {
            let mut e = self.loc_read(loc, i)?;
            e.0[0] = DELETED;
            self.loc_write(ck, loc, i, &e)?;
        }
        Ok(())
    }

    fn ck_tree(&mut self, ck: &mut Ck) -> Result<(), Error> {
        let root = if self.is_fat32() {
            let rc = self.geo.root_cluster;
            if !self.ck_startable(rc)? {
                // The root cluster is marked free/bad in the FAT: claim it.
                ck.issue(
                    IssueKind::BadLink,
                    "/",
                    format!("root directory cluster {rc} is not allocated in the FAT"),
                );
                if ck.opts.repair {
                    let eoc = self.eoc();
                    self.fat_set(rc, eoc)?;
                    ck.fat_changed = true;
                } else {
                    // Nothing more can be checked reliably.
                    ck.used.set(rc);
                    ck.report.dirs = 1;
                    return Ok(());
                }
            }
            let w = self.ck_walk(ck, rc, None, "/")?;
            DirLoc {
                fixed: false,
                key: rc,
                clusters: w.clusters,
            }
        } else {
            DirLoc {
                fixed: true,
                key: 0,
                clusters: Vec::new(),
            }
        };
        let mut stack = vec![PendingDir {
            loc: root,
            path: "/".into(),
            parent: 0,
            depth: 0,
        }];
        while let Some(d) = stack.pop() {
            ck.report.dirs += 1;
            self.ck_dir(ck, d, &mut stack)?;
        }
        Ok(())
    }

    /// Finish a run of LFN entries that has no matching short entry.
    fn ck_orphans(&mut self, ck: &mut Ck, loc: &DirLoc, run: &mut Option<LfnRun>, path: &str) -> Result<(), Error> {
        if let Some(r) = run.take() {
            ck.issue(
                IssueKind::OrphanLfn,
                path,
                format!("{} long-name entries (from entry {}) belong to no file; removed", r.count, r.start),
            );
            self.loc_delete(ck, loc, r.start, r.start + r.count - 1)?;
        }
        Ok(())
    }

    fn ck_dir(&mut self, ck: &mut Ck, d: PendingDir, stack: &mut Vec<PendingDir>) -> Result<(), Error> {
        let loc = d.loc;
        let is_root = d.depth == 0;
        let fat32 = self.is_fat32();
        let total = self.loc_entries(&loc);
        let mut run: Option<LfnRun> = None;
        let mut names: BTreeSet<[u8; 11]> = BTreeSet::new();
        let mut have_dot = is_root;
        let mut have_dotdot = is_root;
        let mut label_seen = false;
        for idx in 0..total {
            let mut e = self.loc_read(&loc, idx)?;
            if e.0[0] == 0 {
                break;
            }
            if e.0[0] == DELETED {
                self.ck_orphans(ck, &loc, &mut run, &d.path)?;
                continue;
            }
            if e.is_lfn() {
                let ord = e.0[0];
                let seq = ord & 0x1F;
                let valid_entry = e.0[12] == 0 && rd16(&e.0, 26) == 0;
                if ord & 0x40 != 0 {
                    self.ck_orphans(ck, &loc, &mut run, &d.path)?;
                    let mut r = LfnRun {
                        start: idx,
                        count: 1,
                        expect: seq.wrapping_sub(1),
                        total: seq,
                        csum: e.0[13],
                        units: [0; 20 * LFN_CHARS],
                    };
                    if seq == 0 || seq > 20 || !valid_entry {
                        // Not a usable start: an orphan on its own.
                        r.expect = 0xFF;
                    } else {
                        store_lfn(&mut r, seq, &e);
                    }
                    run = Some(r);
                    if run.as_ref().is_some_and(|r| r.expect == 0xFF) {
                        self.ck_orphans(ck, &loc, &mut run, &d.path)?;
                    }
                } else if let Some(r) = run.as_mut().filter(|r| {
                    r.expect != 0 && seq == r.expect && e.0[13] == r.csum && valid_entry
                }) {
                    store_lfn(r, seq, &e);
                    r.count += 1;
                    r.expect -= 1;
                } else {
                    // A broken continuation: it and the run before it go.
                    match run.as_mut() {
                        Some(r) if r.start + r.count == idx => r.count += 1,
                        _ => {
                            self.ck_orphans(ck, &loc, &mut run, &d.path)?;
                            run = Some(LfnRun {
                                start: idx,
                                count: 1,
                                expect: 0xFF,
                                total: 0,
                                csum: 0,
                                units: [0; 20 * LFN_CHARS],
                            });
                        }
                    }
                    self.ck_orphans(ck, &loc, &mut run, &d.path)?;
                }
                continue;
            }
            // A short entry: does the pending LFN run belong to it?
            let mut long: Option<String> = None;
            let mut lfn_start = idx;
            if let Some(r) = run.as_ref() {
                if r.expect == 0 && r.csum == name::lfn_checksum(&e.name()) {
                    let len = r.total as usize * LFN_CHARS;
                    let units = &r.units[..len];
                    let end = units.iter().position(|&u| u == 0).unwrap_or(len);
                    long = Some(name::decode_utf16(&units[..end]));
                    lfn_start = r.start;
                    run = None;
                } else {
                    self.ck_orphans(ck, &loc, &mut run, &d.path)?;
                }
            }
            let short = e.name();
            let shown = long.clone().unwrap_or_else(|| short_str(&short));
            let path = join(&d.path, &shown);

            if e.is_volume_label() {
                if is_root && !label_seen && lfn_start == idx {
                    label_seen = true;
                } else {
                    ck.issue(
                        IssueKind::BadEntry,
                        &path,
                        "volume label entry outside the root directory (or a second one); removed".into(),
                    );
                    self.loc_delete(ck, &loc, lfn_start, idx)?;
                }
                continue;
            }
            if e.is_dot() {
                let want_idx = if short == DOT_NAME { 0 } else { 1 };
                if is_root || idx != want_idx || lfn_start != idx {
                    ck.issue(
                        IssueKind::DotEntry,
                        &d.path,
                        format!("misplaced \"{}\" entry (entry {idx}); removed", short_str(&short)),
                    );
                    self.loc_delete(ck, &loc, lfn_start, idx)?;
                    continue;
                }
                let want = if want_idx == 0 { loc.key } else { d.parent };
                if want_idx == 0 {
                    have_dot = true;
                } else {
                    have_dotdot = true;
                }
                let cur = e.first_cluster(fat32);
                // ".." of a top-level folder may also name the FAT32 root cluster.
                let root_alias = want_idx == 1 && want == 0 && fat32 && cur == self.geo.root_cluster;
                if (cur != want && !root_alias) || !e.is_dir() {
                    ck.issue(
                        IssueKind::DotEntry,
                        &d.path,
                        format!("\"{}\" points to cluster {cur} instead of {want}; fixed", short_str(&short)),
                    );
                    e.set_first_cluster(want);
                    e.set_attr(e.attr() | ATTR_DIRECTORY);
                    self.loc_write(ck, &loc, idx, &e)?;
                }
                continue;
            }
            // Names.
            if bad_short_name(&short) || names.contains(&short) {
                let dup = !bad_short_name(&short);
                let fixed = fix_short_name(&short, &names);
                ck.issue(
                    if dup { IssueKind::DuplicateName } else { IssueKind::BadName },
                    &path,
                    format!(
                        "{} short name \"{}\"; renamed to \"{}\"",
                        if dup { "duplicate" } else { "invalid" },
                        short_str(&short).escape_debug(),
                        short_str(&fixed)
                    ),
                );
                e.set_name(&fixed);
                self.loc_write(ck, &loc, idx, &e)?;
                // Keep the long name: its entries carry the short name's checksum.
                let sum = name::lfn_checksum(&fixed);
                for i in lfn_start..idx {
                    let mut l = self.loc_read(&loc, i)?;
                    l.0[13] = sum;
                    self.loc_write(ck, &loc, i, &l)?;
                }
                names.insert(fixed);
            } else {
                names.insert(short);
            }
            let first = e.first_cluster(fat32);
            if e.is_dir() {
                let ok = first != 0
                    && first != self.root_key()
                    && self.ck_startable(first)?
                    && !ck.used.get(first);
                if !ok {
                    let why = if first != 0 && first <= self.geo.max_cluster && ck.used.get(first) {
                        format!("folder shares cluster {first} with another folder or file; entry removed")
                    } else {
                        format!("folder has an invalid first cluster {first}; entry removed")
                    };
                    ck.issue(
                        if first > 1 && first <= self.geo.max_cluster && ck.used.get(first) { IssueKind::CrossLinked } else { IssueKind::BadFirstCluster },
                        &path,
                        why,
                    );
                    self.loc_delete(ck, &loc, lfn_start, idx)?;
                    continue;
                }
                if e.size() != 0 {
                    ck.issue(
                        IssueKind::DirSize,
                        &path,
                        format!("folder entry records a size of {} bytes; set to 0", e.size()),
                    );
                    e.set_size(0);
                    self.loc_write(ck, &loc, idx, &e)?;
                }
                let w = self.ck_walk(ck, first, None, &path)?;
                if d.depth + 1 >= MAX_DEPTH {
                    ck.issue_unfixed(
                        IssueKind::BadEntry,
                        &path,
                        "folders are nested too deeply to be checked".into(),
                    );
                    continue;
                }
                stack.push(PendingDir {
                    loc: DirLoc {
                        fixed: false,
                        key: first,
                        clusters: w.clusters,
                    },
                    path,
                    parent: if is_root { 0 } else { loc.key },
                    depth: d.depth + 1,
                });
                continue;
            }
            // A regular file.
            ck.report.files += 1;
            self.ck_file(ck, &loc, idx, &mut e, &path)?;
        }
        self.ck_orphans(ck, &loc, &mut run, &d.path)?;
        if !have_dot || !have_dotdot {
            ck.issue_unfixed(
                IssueKind::DotEntry,
                &d.path,
                format!("folder has no \"{}\" entry", if !have_dot { "." } else { ".." }),
            );
        }
        Ok(())
    }

    /// Check the chain of the file whose entry `e` is at `idx` of `loc`.
    fn ck_file(&mut self, ck: &mut Ck, loc: &DirLoc, idx: u32, e: &mut RawEnt, path: &str) -> Result<(), Error> {
        let fat32 = self.is_fat32();
        let cs = self.geo.cluster_bytes as u64;
        let first = e.first_cluster(fat32);
        let size = e.size() as u64;
        let need = size.div_ceil(cs) as u32;
        if first == 0 {
            if size != 0 {
                ck.issue(
                    IssueKind::ChainTooShort,
                    path,
                    format!("file size is {size} bytes but it has no clusters; size set to 0"),
                );
                e.set_size(0);
                self.loc_write(ck, loc, idx, e)?;
            }
            return Ok(());
        }
        if !self.ck_startable(first)? {
            ck.issue(
                IssueKind::BadFirstCluster,
                path,
                format!("file starts at invalid cluster {first}; emptied"),
            );
            e.set_first_cluster(0);
            e.set_size(0);
            return self.loc_write(ck, loc, idx, e);
        }
        if need == 0 {
            ck.issue(
                IssueKind::ChainTooLong,
                path,
                "empty file has clusters; they are released".into(),
            );
            e.set_first_cluster(0);
            return self.loc_write(ck, loc, idx, e);
        }
        let have = if ck.used.get(first) {
            // Cross-linked at the very first cluster.
            match self.ck_cross(ck, path, None, first, Some(need))? {
                Some(copies) => {
                    e.set_first_cluster(copies[0]);
                    self.loc_write(ck, loc, idx, e)?;
                    copies.len() as u32
                }
                None => {
                    if ck.opts.repair {
                        e.set_first_cluster(0);
                        e.set_size(0);
                        return self.loc_write(ck, loc, idx, e);
                    }
                    return Ok(());
                }
            }
        } else {
            let w = self.ck_walk(ck, first, Some(need), path)?;
            if w.cross_unfixed {
                return Ok(());
            }
            w.clusters.len() as u32
        };
        if have < need {
            let new = have as u64 * cs;
            ck.issue(
                IssueKind::ChainTooShort,
                path,
                format!("file size is {size} bytes but its clusters hold only {new}; size reduced"),
            );
            e.set_size(new as u32);
            self.loc_write(ck, loc, idx, e)?;
        }
        Ok(())
    }

    // ----------------------------------------------------------------
    // Lost clusters
    // ----------------------------------------------------------------

    fn ck_lost(&mut self, ck: &mut Ck) -> Result<(), Error> {
        let max = self.geo.max_cluster;
        let bad_mark = self.eoc_min() - 1;
        let mut lost = Bits::new(max + 1);
        let mut count = 0u32;
        for c in 2..=max {
            let v = self.fat_get(c)?;
            if v != 0 && v != bad_mark && !ck.used.get(c) {
                lost.set(c);
                count += 1;
            }
        }
        if count == 0 {
            return Ok(());
        }
        ck.report.lost_clusters = count;
        // Chains: heads are lost clusters no other lost cluster links to.
        let mut pointed = Bits::new(max + 1);
        for c in 2..=max {
            if lost.get(c) {
                let v = self.fat_get(c)?;
                if (2..=max).contains(&v) && lost.get(v) && v != c {
                    pointed.set(v);
                }
            }
        }
        let mut chains: Vec<Vec<u32>> = Vec::new();
        let mut seen = Bits::new(max + 1);
        // First real heads, then whatever is left (pure cycles).
        for pass in 0..2 {
            for c in 2..=max {
                if !lost.get(c) || seen.get(c) || (pass == 0 && pointed.get(c)) {
                    continue;
                }
                let mut chain = Vec::new();
                let mut x = c;
                loop {
                    seen.set(x);
                    chain.push(x);
                    let v = self.fat_get(x)?;
                    if v >= self.eoc_min() {
                        break;
                    }
                    if !(2..=max).contains(&v) || !lost.get(v) || seen.get(v) {
                        // Ends in garbage, in a cycle or in another chain.
                        self.ck_cut(ck, x)?;
                        break;
                    }
                    x = v;
                }
                chains.push(chain);
            }
        }
        let save = ck.opts.lost == LostAction::Save;
        let detail = format!(
            "{count} lost clusters in {} chains{}",
            chains.len(),
            match (ck.opts.repair, save) {
                (_, true) => " saved as /FOUND.000/FILEnnnn.CHK",
                (_, false) => " freed",
            }
        );
        ck.issue(IssueKind::LostClusters, "/", detail);
        if !ck.opts.repair {
            return Ok(());
        }
        ck.fat_changed = true;
        let mut saved = 0;
        if save {
            self.free_count = None;
            self.forget_positions();
            match self.ck_save_chains(&chains, &mut saved) {
                Ok(()) => {}
                // No room for the folder or its entries: free the rest.
                Err(Error::NoSpace) => {
                    if let Some(i) = ck.report.issues.last_mut() {
                        i.detail.push_str(" (no room for all of them; the rest was freed)");
                    }
                }
                Err(e) => return Err(e),
            }
        }
        for chain in &chains[saved..] {
            for &c in chain {
                self.fat_set(c, 0)?;
            }
        }
        Ok(())
    }

    /// Create `/FOUND.nnn` (reusing `FOUND.000` if it is a folder) and one
    /// `FILEnnnn.CHK` per chain; `saved` counts the chains that got a file.
    fn ck_save_chains(&mut self, chains: &[Vec<u32>], saved: &mut usize) -> Result<(), Error> {
        let root = self.root();
        let mut dir = None;
        for k in 0..1000 {
            let n = format!("FOUND.{k:03}");
            match self.lookup(root, &n) {
                Ok(node) if self.meta(node)?.is_dir => {
                    dir = Some(node);
                    break;
                }
                Ok(_) => continue,
                Err(Error::NotFound) => {
                    dir = Some(self.create(root, &n, true)?);
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        let dir = dir.ok_or(Error::NoSpace)?;
        let cs = self.geo.cluster_bytes as u64;
        let mut next = 0u32;
        for chain in chains.iter().take(MAX_SAVED_CHAINS as usize) {
            let name = loop {
                if next > 9_999 {
                    return Err(Error::NoSpace);
                }
                let n = format!("FILE{next:04}.CHK");
                next += 1;
                match self.lookup(dir, &n) {
                    Err(Error::NotFound) => break n,
                    Err(e) => return Err(e),
                    Ok(_) => {}
                }
            };
            let node = self.create(dir, &name, false)?;
            let mut e = self.load(node)?;
            e.set_first_cluster(chain[0]);
            let bytes = (chain.len() as u64 * cs).min(crate::fs::MAX_FILE_SIZE);
            e.set_size(bytes as u32);
            self.write_ent(node.dir, node.index, &e)?;
            *saved += 1;
        }
        Ok(())
    }
}

fn store_lfn(r: &mut LfnRun, seq: u8, e: &RawEnt) {
    let base = (seq as usize - 1) * LFN_CHARS;
    for (k, &off) in LFN_OFFSETS.iter().enumerate() {
        r.units[base + k] = rd16(&e.0, off);
    }
}

/// Check a volume that is not mounted: restore a damaged primary boot
/// sector from the FAT32 backup, mount, run [`FatFs::check`] and (when
/// repairing) clear the not-cleanly-unmounted mark. Returns the report and
/// the device.
pub fn check_device<D: BlockDev>(dev: D, opts: &CheckOptions) -> Result<(Report, D), Error> {
    let boot = restore_boot_sector(&dev, opts.repair)?;
    let mut fs = match FatFs::mount(&dev) {
        Ok(fs) => fs,
        Err(e) => return Err(if boot.is_some() { Error::Corrupt } else { e }),
    };
    let mut r = fs.check(opts)?;
    if let Some(i) = boot {
        r.issues.insert(0, i);
    }
    if opts.repair && r.was_dirty {
        fs.set_dirty_mark(false)?;
    }
    fs.flush()?;
    drop(fs);
    Ok((r, dev))
}

/// If the primary boot sector of `dev` cannot be used but the FAT32 backup
/// copy (sector 6) can, report it and (with `repair`) copy the backup boot
/// sector and FSInfo back. Returns `Ok(None)` if the primary is usable and
/// `Err(Corrupt)` if neither is.
pub fn restore_boot_sector<D: BlockDev>(dev: &D, repair: bool) -> Result<Option<Issue>, Error> {
    let mut bs = [0u8; SS];
    dev.read(0, &mut bs).map_err(|_| Error::Io)?;
    let usable = |b: &[u8; SS]| Geometry::parse(b, dev.sectors()).is_ok();
    if usable(&bs) {
        return Ok(None);
    }
    const BACKUP: u64 = 6;
    if dev.sectors() <= BACKUP + 1 {
        return Err(Error::Corrupt);
    }
    let mut bk = [0u8; SS];
    dev.read(BACKUP, &mut bk).map_err(|_| Error::Io)?;
    let is_fat32 = rd16(&bk, 0x16) == 0 && &bk[0x52..0x57] == b"FAT32";
    if !usable(&bk) || !is_fat32 || bk[510] != 0x55 || bk[511] != 0xAA || rd16(&bk, 0x32) != BACKUP as u16 {
        return Err(Error::Corrupt);
    }
    if repair {
        dev.write(0, &bk).map_err(|_| Error::Io)?;
        // The backup FSInfo follows the backup boot sector.
        let fsinfo = rd16(&bk, 0x30) as u64;
        if fsinfo != 0 && fsinfo < BACKUP {
            let mut fi = [0u8; SS];
            dev.read(fsinfo, &mut fi).map_err(|_| Error::Io)?;
            if rd32(&fi, 0) != 0x4161_5252 {
                let mut bfi = [0u8; SS];
                dev.read(BACKUP + 1, &mut bfi).map_err(|_| Error::Io)?;
                if rd32(&bfi, 0) == 0x4161_5252 {
                    dev.write(fsinfo, &bfi).map_err(|_| Error::Io)?;
                }
            }
        }
    }
    Ok(Some(Issue {
        kind: IssueKind::BootSector,
        path: "/".into(),
        detail: "the primary boot sector is damaged; restored from the backup copy".into(),
        fixed: repair,
    }))
}
