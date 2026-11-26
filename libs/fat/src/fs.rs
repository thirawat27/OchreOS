//! Volume geometry, mounting, FAT access, cluster chains and file data I/O.

use alloc::string::String;
use alloc::vec;

use crate::cache::{Cache, Mirror};
use crate::dirent::{ATTR_ARCHIVE, RawEnt, rd16, rd32, wr32};
use crate::time;
use crate::{BlockDev, Error, Meta, Node, SECTOR_SIZE};

const SS: u64 = SECTOR_SIZE as u64;
/// Default cache size in sectors (128 KiB).
pub const DEFAULT_CACHE_SECTORS: usize = 256;
/// Largest file size FAT can represent.
pub(crate) const MAX_FILE_SIZE: u64 = u32::MAX as u64;
/// Transfers of at least this many whole sectors bypass the cache.
const DIRECT_MIN_SECTORS: usize = 16;
/// Read-ahead on cache misses for file data, in sectors.
const PREFETCH_SECTORS: u64 = 32;
/// Read-ahead on cache misses for FAT sectors.
const FAT_PREFETCH: u64 = 8;
/// Number of remembered (chain, index) -> cluster positions.
const POS_SLOTS: usize = 8;
/// Sectors per direct read when scanning the whole FAT.
const FAT_SCAN_CHUNK: u64 = 64;

/// FAT variant of a mounted volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FatType {
    /// 12-bit FAT entries (fewer than 4085 clusters).
    Fat12,
    /// 16-bit FAT entries.
    Fat16,
    /// 28-bit FAT entries; root directory is a cluster chain.
    Fat32,
}

/// Volume layout derived from the BPB.
#[derive(Debug, Clone)]
pub(crate) struct Geometry {
    pub fat_type: FatType,
    /// Sectors per cluster.
    pub spc: u32,
    pub cluster_bytes: u32,
    /// First LBA of the FAT that is read (the active FAT).
    pub fat_start: u64,
    pub fat_sectors: u64,
    /// Fixed root directory (FAT12/16).
    pub root_start: u64,
    pub root_entries: u32,
    /// LBA of cluster 2.
    pub data_start: u64,
    pub cluster_count: u32,
    /// Highest valid cluster number (`cluster_count + 1`).
    pub max_cluster: u32,
    /// Root directory cluster (FAT32).
    pub root_cluster: u32,
    /// FSInfo sector (FAT32).
    pub fsinfo: Option<u64>,
    pub mirror: Option<Mirror>,
}

impl Geometry {
    pub(crate) fn parse(bs: &[u8], dev_sectors: u64) -> Result<Geometry, Error> {
        if rd16(bs, 0x0B) as usize != SECTOR_SIZE {
            return Err(Error::Unsupported);
        }
        let spc = bs[0x0D] as u32;
        if spc == 0 || !spc.is_power_of_two() {
            return Err(Error::Corrupt);
        }
        let rsvd = rd16(bs, 0x0E) as u64;
        let nfats = bs[0x10] as u64;
        if rsvd == 0 || nfats == 0 {
            return Err(Error::Corrupt);
        }
        let root_entries = rd16(bs, 0x11) as u32;
        let total = match rd16(bs, 0x13) {
            0 => rd32(bs, 0x20) as u64,
            n => n as u64,
        };
        let fat16_size = rd16(bs, 0x16) as u64;
        let fat_sectors = if fat16_size != 0 {
            fat16_size
        } else {
            rd32(bs, 0x24) as u64
        };
        if fat_sectors == 0 {
            return Err(Error::Corrupt);
        }
        let is32 = fat16_size == 0;
        if is32 && root_entries != 0 {
            return Err(Error::Corrupt);
        }
        let root_secs = (root_entries as u64 * 32).div_ceil(SS);
        let root_start = rsvd + nfats * fat_sectors;
        let data_start = root_start + root_secs;
        if total > dev_sectors || data_start >= total {
            return Err(Error::Corrupt);
        }
        let clusters = (total - data_start) / spc as u64;
        let fat_type = if is32 {
            FatType::Fat32
        } else if clusters < 4085 {
            FatType::Fat12
        } else {
            FatType::Fat16
        };
        let (bits, type_max) = match fat_type {
            FatType::Fat12 => (12, 0xFF4u64),
            FatType::Fat16 => (16, 0xFFF4),
            FatType::Fat32 => (32, 0x0FFF_FFF4),
        };
        let fat_entries = fat_sectors * SS * 8 / bits;
        if fat_entries < 3 {
            return Err(Error::Corrupt);
        }
        let cluster_count = clusters.min(fat_entries - 2).min(type_max) as u32;
        if cluster_count == 0 {
            return Err(Error::Corrupt);
        }
        let max_cluster = cluster_count + 1;
        let mut g = Geometry {
            fat_type,
            spc,
            cluster_bytes: spc * SECTOR_SIZE as u32,
            fat_start: rsvd,
            fat_sectors,
            root_start,
            root_entries,
            data_start,
            cluster_count,
            max_cluster,
            root_cluster: 0,
            fsinfo: None,
            mirror: (nfats > 1).then_some(Mirror {
                start: rsvd,
                len: fat_sectors,
                copies: nfats as u32 - 1,
            }),
        };
        if is32 {
            if rd16(bs, 0x2A) != 0 {
                return Err(Error::Unsupported);
            }
            let ext_flags = rd16(bs, 0x28);
            if ext_flags & 0x80 != 0 {
                // Mirroring disabled: only the active FAT is used.
                let active = (ext_flags & 0x0F) as u64;
                if active >= nfats {
                    return Err(Error::Corrupt);
                }
                g.fat_start = rsvd + active * fat_sectors;
                g.mirror = None;
            }
            g.root_cluster = rd32(bs, 0x2C);
            if g.root_cluster < 2 || g.root_cluster > max_cluster {
                return Err(Error::Corrupt);
            }
            let fsinfo = rd16(bs, 0x30) as u64;
            if fsinfo != 0 && fsinfo < rsvd {
                g.fsinfo = Some(fsinfo);
            }
        }
        Ok(g)
    }
}

/// Remembered position in a cluster chain.
#[derive(Debug, Clone, Copy, Default)]
struct PosEntry {
    /// First cluster of the chain (0 = unused slot).
    first: u32,
    /// Index of `cluster` within the chain.
    idx: u32,
    cluster: u32,
}

/// Source of data for [`FatFs::write_data`].
#[derive(Clone, Copy)]
pub(crate) enum Src<'a> {
    Data(&'a [u8]),
    Zero(usize),
}

impl Src<'_> {
    fn len(&self) -> usize {
        match self {
            Src::Data(d) => d.len(),
            Src::Zero(n) => *n,
        }
    }
    fn copy_to(&self, from: usize, dst: &mut [u8]) {
        match self {
            Src::Data(d) => dst.copy_from_slice(&d[from..from + dst.len()]),
            Src::Zero(_) => dst.fill(0),
        }
    }
}

fn zero_clock() -> u64 {
    0
}

/// A mounted FAT filesystem.
///
/// All modifications are buffered in a write-back cache; call
/// [`FatFs::flush`] to persist them (also done best-effort by
/// [`FatFs::into_inner`]).
pub struct FatFs<D: BlockDev> {
    pub(crate) dev: D,
    pub(crate) cache: Cache,
    pub(crate) geo: Geometry,
    pub(crate) clock: fn() -> u64,
    pub(crate) label: String,
    /// Exact number of free clusters, once counted.
    pub(crate) free_count: Option<u32>,
    /// Where to start searching for a free cluster.
    pub(crate) next_free: u32,
    /// FAT changed since FSInfo was last written.
    pub(crate) fsinfo_dirty: bool,
    pos: [PosEntry; POS_SLOTS],
    pos_next: usize,
}

impl<D: BlockDev> FatFs<D> {
    /// Mount the FAT volume whose boot sector is at LBA 0 of `dev`.
    pub fn mount(dev: D) -> Result<Self, Error> {
        Self::mount_with_cache(dev, DEFAULT_CACHE_SECTORS)
    }

    /// Like [`FatFs::mount`] with a cache of `cache_sectors` sectors (min 8).
    pub fn mount_with_cache(dev: D, cache_sectors: usize) -> Result<Self, Error> {
        let mut bs = [0u8; SECTOR_SIZE];
        dev.read(0, &mut bs).map_err(|_| Error::Io)?;
        let geo = Geometry::parse(&bs, dev.sectors())?;
        let mut cache = Cache::new(cache_sectors);
        cache.set_mirror(geo.mirror);
        let mut fs = FatFs {
            dev,
            cache,
            geo,
            clock: zero_clock,
            label: String::new(),
            free_count: None,
            next_free: 2,
            fsinfo_dirty: false,
            pos: [PosEntry::default(); POS_SLOTS],
            pos_next: 0,
        };
        if let Some(lba) = fs.geo.fsinfo {
            let slot = fs.cache.get(&fs.dev, lba, 1)?;
            let s = fs.cache.sector(slot);
            if rd32(s, 0) == 0x4161_5252 && rd32(s, 0x1E4) == 0x6141_7272 {
                // The free count is not trusted (it is recounted on demand);
                // the next-free hint is only a search start.
                let hint = rd32(s, 0x1EC);
                if (2..=fs.geo.max_cluster).contains(&hint) {
                    fs.next_free = hint;
                }
            } else {
                fs.geo.fsinfo = None;
            }
        }
        fs.label = fs.read_label(&bs)?;
        Ok(fs)
    }

    /// Set the clock used for timestamps (unix seconds, UTC). The default
    /// clock returns 0, which is stored as 1980-01-01.
    pub fn set_clock(&mut self, f: fn() -> u64) {
        self.clock = f;
    }

    /// The volume label (trimmed; empty if none).
    pub fn label(&self) -> String {
        self.label.clone()
    }

    /// The FAT variant of this volume.
    pub fn fat_type(&self) -> FatType {
        self.geo.fat_type
    }

    /// Cluster size in bytes.
    pub fn cluster_size(&self) -> u32 {
        self.geo.cluster_bytes
    }

    /// Total size of the data area in bytes.
    pub fn total_bytes(&self) -> u64 {
        self.geo.cluster_count as u64 * self.geo.cluster_bytes as u64
    }

    /// The root directory node.
    pub fn root(&self) -> Node {
        Node::ROOT
    }

    /// Borrow the underlying device.
    pub fn device(&self) -> &D {
        &self.dev
    }

    /// Free space in bytes. The first call counts free clusters by scanning
    /// the FAT.
    pub fn free_bytes(&mut self) -> Result<u64, Error> {
        let free = self.free_clusters()?;
        Ok(free as u64 * self.geo.cluster_bytes as u64)
    }

    /// Write back all dirty cached sectors (mirroring FAT sectors to every
    /// FAT copy) and refresh the FSInfo sector.
    pub fn flush(&mut self) -> Result<(), Error> {
        if let (Some(lba), true) = (self.geo.fsinfo, self.fsinfo_dirty) {
            let free = self.free_clusters()?;
            let next = self.next_free;
            let slot = self.cache.get(&self.dev, lba, 1)?;
            let s = self.cache.sector_mut(slot);
            wr32(s, 0x1E8, free);
            wr32(s, 0x1EC, next);
            self.fsinfo_dirty = false;
        }
        self.cache.flush(&self.dev)
    }

    /// Flush (best effort) and return the device. Call [`FatFs::flush`]
    /// first to observe write-back errors.
    pub fn into_inner(mut self) -> D {
        let _ = self.flush();
        self.dev
    }

    pub(crate) fn now(&self) -> time::FatTime {
        time::to_fat((self.clock)())
    }

    pub(crate) fn is_fat32(&self) -> bool {
        self.geo.fat_type == FatType::Fat32
    }

    fn read_label(&mut self, bs: &[u8]) -> Result<String, Error> {
        let mut it = self.dir_iter(self.root_key());
        while let Some((_, e)) = self.dir_next_raw(&mut it)? {
            if e.0[0] == 0 {
                break;
            }
            if e.is_live_short() && e.is_volume_label() {
                return Ok(label_str(&e.0[..11]));
            }
        }
        let (sig, off) = if self.is_fat32() {
            (0x42, 0x47)
        } else {
            (0x26, 0x2B)
        };
        Ok(if bs[sig] == 0x29 {
            label_str(&bs[off..off + 11])
        } else {
            String::new()
        })
    }

    // ----------------------------------------------------------------
    // FAT access
    // ----------------------------------------------------------------

    pub(crate) fn cluster_lba(&self, c: u32) -> u64 {
        self.geo.data_start + (c as u64 - 2) * self.geo.spc as u64
    }

    pub(crate) fn check_cluster(&self, c: u32) -> Result<(), Error> {
        if c < 2 || c > self.geo.max_cluster {
            Err(Error::Corrupt)
        } else {
            Ok(())
        }
    }

    pub(crate) fn eoc_min(&self) -> u32 {
        match self.geo.fat_type {
            FatType::Fat12 => 0xFF8,
            FatType::Fat16 => 0xFFF8,
            FatType::Fat32 => 0x0FFF_FFF8,
        }
    }

    pub(crate) fn eoc(&self) -> u32 {
        match self.geo.fat_type {
            FatType::Fat12 => 0xFFF,
            FatType::Fat16 => 0xFFFF,
            FatType::Fat32 => 0x0FFF_FFFF,
        }
    }

    /// LBA and byte offset of the FAT entry of cluster `c`.
    fn fat_loc(&self, c: u32) -> (u64, usize) {
        let c = c as u64;
        let off = match self.geo.fat_type {
            FatType::Fat12 => c + c / 2,
            FatType::Fat16 => c * 2,
            FatType::Fat32 => c * 4,
        };
        (self.geo.fat_start + off / SS, (off % SS) as usize)
    }

    fn fat_slot(&mut self, lba: u64) -> Result<usize, Error> {
        let pf = (self.geo.fat_start + self.geo.fat_sectors - lba).min(FAT_PREFETCH);
        self.cache.get(&self.dev, lba, pf as u32)
    }

    /// Raw FAT entry of cluster `c` (masked to 28 bits on FAT32).
    pub(crate) fn fat_get(&mut self, c: u32) -> Result<u32, Error> {
        if c > self.geo.max_cluster {
            return Err(Error::Corrupt);
        }
        let (lba, off) = self.fat_loc(c);
        let slot = self.fat_slot(lba)?;
        Ok(match self.geo.fat_type {
            FatType::Fat32 => rd32(self.cache.sector(slot), off) & 0x0FFF_FFFF,
            FatType::Fat16 => rd16(self.cache.sector(slot), off) as u32,
            FatType::Fat12 => {
                let b0 = self.cache.sector(slot)[off] as u32;
                let b1 = if off + 1 < SECTOR_SIZE {
                    self.cache.sector(slot)[off + 1] as u32
                } else {
                    let s2 = self.fat_slot(lba + 1)?;
                    self.cache.sector(s2)[0] as u32
                };
                let v = b0 | b1 << 8;
                if c & 1 != 0 { v >> 4 } else { v & 0xFFF }
            }
        })
    }

    /// Set the FAT entry of cluster `c` (all FAT copies via the cache mirror).
    pub(crate) fn fat_set(&mut self, c: u32, v: u32) -> Result<(), Error> {
        self.check_cluster(c)?;
        self.fat_write(c, v)?;
        self.fsinfo_dirty = true;
        Ok(())
    }

    /// Write FAT entry `c` without range checks (also entries 0 and 1, the
    /// media descriptor and the clean-shutdown flags). Does not mark FSInfo
    /// for refreshing.
    pub(crate) fn fat_write(&mut self, c: u32, v: u32) -> Result<(), Error> {
        if c > self.geo.max_cluster {
            return Err(Error::Corrupt);
        }
        let (lba, off) = self.fat_loc(c);
        let slot = self.fat_slot(lba)?;
        match self.geo.fat_type {
            FatType::Fat32 => {
                let s = self.cache.sector_mut(slot);
                let old = rd32(s, off);
                wr32(s, off, (old & 0xF000_0000) | (v & 0x0FFF_FFFF));
            }
            FatType::Fat16 => {
                self.cache.sector_mut(slot)[off..off + 2]
                    .copy_from_slice(&(v as u16).to_le_bytes());
            }
            FatType::Fat12 => {
                let odd = c & 1 != 0;
                {
                    let s = self.cache.sector_mut(slot);
                    s[off] = if odd {
                        (s[off] & 0x0F) | ((v & 0xF) << 4) as u8
                    } else {
                        v as u8
                    };
                }
                let (l1, o1) = if off + 1 < SECTOR_SIZE {
                    (lba, off + 1)
                } else {
                    (lba + 1, 0)
                };
                let s1 = self.fat_slot(l1)?;
                let s = self.cache.sector_mut(s1);
                s[o1] = if odd {
                    (v >> 4) as u8
                } else {
                    (s[o1] & 0xF0) | ((v >> 8) & 0xF) as u8
                };
            }
        }
        Ok(())
    }

    /// Next cluster in a chain: `None` at end-of-chain, `Corrupt` for free,
    /// reserved, bad or out-of-range links.
    pub(crate) fn next_cluster(&mut self, c: u32) -> Result<Option<u32>, Error> {
        self.check_cluster(c)?;
        let v = self.fat_get(c)?;
        if v >= self.eoc_min() {
            Ok(None)
        } else if v < 2 || v > self.geo.max_cluster {
            Err(Error::Corrupt)
        } else {
            Ok(Some(v))
        }
    }

    /// Find a free cluster, searching from `hint` and wrapping around.
    fn find_free(&mut self, hint: u32) -> Result<Option<u32>, Error> {
        let max = self.geo.max_cluster;
        let start = if (2..=max).contains(&hint) { hint } else { 2 };
        if let Some(c) = self.scan_free(start, max)? {
            return Ok(Some(c));
        }
        if start > 2 {
            self.scan_free(2, start - 1)
        } else {
            Ok(None)
        }
    }

    fn scan_free(&mut self, from: u32, to: u32) -> Result<Option<u32>, Error> {
        let width = match self.geo.fat_type {
            FatType::Fat12 => {
                for c in from..=to {
                    if self.fat_get(c)? == 0 {
                        return Ok(Some(c));
                    }
                }
                return Ok(None);
            }
            FatType::Fat16 => 2,
            FatType::Fat32 => 4,
        };
        let mut c = from;
        while c <= to {
            let (lba, mut off) = self.fat_loc(c);
            let slot = self.fat_slot(lba)?;
            let s = self.cache.sector(slot);
            while off < SECTOR_SIZE && c <= to {
                let v = if width == 4 {
                    rd32(s, off) & 0x0FFF_FFFF
                } else {
                    rd16(s, off) as u32
                };
                if v == 0 {
                    return Ok(Some(c));
                }
                c += 1;
                off += width;
            }
        }
        Ok(None)
    }

    /// Number of free clusters (counted once by scanning the FAT, then
    /// maintained incrementally).
    pub(crate) fn free_clusters(&mut self) -> Result<u32, Error> {
        if let Some(f) = self.free_count {
            return Ok(f);
        }
        let max = self.geo.max_cluster;
        let mut free = 0u32;
        if self.geo.fat_type == FatType::Fat12 {
            for c in 2..=max {
                if self.fat_get(c)? == 0 {
                    free += 1;
                }
            }
        } else {
            let width = if self.is_fat32() { 4u64 } else { 2 };
            let end_byte = (max as u64 + 1) * width;
            let sectors = end_byte.div_ceil(SS);
            let mut buf = vec![0u8; (FAT_SCAN_CHUNK * SS) as usize];
            let mut sec = 0;
            while sec < sectors {
                let n = (sectors - sec).min(FAT_SCAN_CHUNK);
                let b = &mut buf[..(n * SS) as usize];
                let lba = self.geo.fat_start + sec;
                self.dev.read(lba, b).map_err(|_| Error::Io)?;
                self.cache.overlay(lba, b);
                for (i, e) in b.chunks_exact(width as usize).enumerate() {
                    let c = (sec * SS / width) + i as u64;
                    if c < 2 || c > max as u64 {
                        continue;
                    }
                    let v = if width == 4 {
                        u32::from_le_bytes([e[0], e[1], e[2], e[3]]) & 0x0FFF_FFFF
                    } else {
                        u16::from_le_bytes([e[0], e[1]]) as u32
                    };
                    if v == 0 {
                        free += 1;
                    }
                }
                sec += n;
            }
        }
        self.free_count = Some(free);
        Ok(free)
    }

    /// Allocate one cluster (marked end-of-chain), searching from `hint`.
    pub(crate) fn alloc_cluster(&mut self, hint: u32) -> Result<u32, Error> {
        if self.free_count == Some(0) {
            return Err(Error::NoSpace);
        }
        let Some(c) = self.find_free(hint)? else {
            self.free_count = Some(0);
            return Err(Error::NoSpace);
        };
        self.fat_set(c, self.eoc())?;
        if let Some(f) = &mut self.free_count {
            *f = f.saturating_sub(1);
        }
        self.next_free = if c >= self.geo.max_cluster { 2 } else { c + 1 };
        Ok(c)
    }

    /// Allocate a linked chain of `count` clusters. On failure nothing stays
    /// allocated.
    pub(crate) fn alloc_chain(&mut self, count: u32, hint: u32) -> Result<u32, Error> {
        if count == 0 {
            return Err(Error::Corrupt);
        }
        // For big allocations, count free clusters first (once per mount) so
        // that an impossible request fails fast instead of allocating and
        // rolling back cluster by cluster.
        let free = match self.free_count {
            None if count > 64 => Some(self.free_clusters()?),
            f => f,
        };
        if free.is_some_and(|f| f < count) {
            return Err(Error::NoSpace);
        }
        let mut first = 0;
        let mut prev = 0;
        for _ in 0..count {
            let h = if prev != 0 { prev + 1 } else { hint };
            let r = self.alloc_cluster(h).and_then(|c| {
                if prev != 0
                    && let Err(e) = self.fat_set(prev, c)
                {
                    let _ = self.fat_set(c, 0);
                    return Err(e);
                }
                Ok(c)
            });
            match r {
                Ok(c) => {
                    if first == 0 {
                        first = c;
                    }
                    prev = c;
                }
                Err(e) => {
                    if first != 0 {
                        let _ = self.free_chain(first);
                    }
                    // Counts may be off after a partial failure; recount later.
                    self.free_count = None;
                    return Err(e);
                }
            }
        }
        Ok(first)
    }

    /// Forget remembered chain positions (after chains were relinked).
    pub(crate) fn forget_positions(&mut self) {
        self.pos = [PosEntry::default(); POS_SLOTS];
    }

    /// Free the chain starting at `c`.
    pub(crate) fn free_chain(&mut self, mut c: u32) -> Result<(), Error> {
        self.forget_positions();
        let mut n = 0u32;
        loop {
            self.check_cluster(c)?;
            let v = self.fat_get(c)?;
            if v == 0 {
                return Err(Error::Corrupt);
            }
            self.fat_set(c, 0)?;
            if let Some(f) = &mut self.free_count {
                *f = (*f + 1).min(self.geo.cluster_count);
            }
            n += 1;
            if n > self.geo.cluster_count {
                return Err(Error::Corrupt);
            }
            if v >= self.eoc_min() {
                return Ok(());
            }
            c = v;
        }
    }

    /// Write zeros over cluster `c`, bypassing (and updating) the cache.
    pub(crate) fn zero_cluster(&mut self, c: u32) -> Result<(), Error> {
        let lba = self.cluster_lba(c);
        let buf = vec![0u8; self.geo.cluster_bytes as usize];
        self.dev.write(lba, &buf).map_err(|_| Error::Io)?;
        self.cache.absorb(lba, &buf);
        Ok(())
    }

    // ----------------------------------------------------------------
    // Chain walking with a small position cache
    // ----------------------------------------------------------------

    fn pos_find(&self, first: u32, target: Option<u32>) -> (u32, u32) {
        for e in &self.pos {
            if e.first == first && target.is_none_or(|t| e.idx <= t) {
                return (e.idx, e.cluster);
            }
        }
        (0, first)
    }

    fn pos_store(&mut self, first: u32, idx: u32, cluster: u32) {
        if idx == 0 {
            return;
        }
        if let Some(e) = self.pos.iter_mut().find(|e| e.first == first) {
            *e = PosEntry {
                first,
                idx,
                cluster,
            };
            return;
        }
        self.pos[self.pos_next] = PosEntry {
            first,
            idx,
            cluster,
        };
        self.pos_next = (self.pos_next + 1) % POS_SLOTS;
    }

    /// Walk the chain starting at `first` to index `target` (or to its end
    /// if `None`). Returns `(index, cluster, reached)`; when the chain is
    /// shorter than `target`, returns its last cluster with `reached=false`.
    fn walk(&mut self, first: u32, target: Option<u32>) -> Result<(u32, u32, bool), Error> {
        self.check_cluster(first)?;
        let (mut idx, mut c) = self.pos_find(first, target);
        // Brent's cycle detection: compare against a checkpoint that is
        // moved forward at power-of-two step counts.
        let (mut mark, mut power, mut steps) = (c, 1u32, 0u32);
        let reached = loop {
            if Some(idx) == target {
                break true;
            }
            match self.next_cluster(c)? {
                None => break target.is_none(),
                Some(n) => {
                    idx += 1;
                    if idx >= self.geo.cluster_count || n == mark {
                        return Err(Error::Corrupt); // the chain loops
                    }
                    c = n;
                    steps += 1;
                    if steps == power {
                        mark = c;
                        power = power.saturating_mul(2);
                        steps = 0;
                    }
                }
            }
        };
        self.pos_store(first, idx, c);
        Ok((idx, c, reached))
    }

    /// Cluster at index `idx` of the chain starting at `first`, or `None`
    /// if the chain is shorter.
    pub(crate) fn cluster_at(&mut self, first: u32, idx: u32) -> Result<Option<u32>, Error> {
        let (_, c, reached) = self.walk(first, Some(idx))?;
        Ok(reached.then_some(c))
    }

    /// The cluster at index `idx` of the chain plus how many clusters
    /// (at most `max_run`) physically follow it contiguously in the chain.
    fn run_at(&mut self, first: u32, idx: u32, max_run: u32) -> Result<(u32, u32), Error> {
        let c = self.cluster_at(first, idx)?.ok_or(Error::Corrupt)?;
        let mut run = 1;
        while run < max_run {
            match self.next_cluster(c + run - 1)? {
                Some(n) if n == c + run => run += 1,
                _ => break,
            }
        }
        Ok((c, run))
    }

    // ----------------------------------------------------------------
    // File data
    // ----------------------------------------------------------------

    /// Load the entry of a regular file.
    fn load_file(&mut self, n: Node) -> Result<RawEnt, Error> {
        if n.is_root() {
            return Err(Error::IsDir);
        }
        let e = self.load(n)?;
        if e.is_dir() {
            return Err(Error::IsDir);
        }
        Ok(e)
    }

    /// Metadata of a node.
    pub fn meta(&mut self, n: Node) -> Result<Meta, Error> {
        if n.is_root() {
            return Ok(Meta {
                size: 0,
                is_dir: true,
                mtime: 0,
                read_only: false,
            });
        }
        let e = self.load(n)?;
        Ok(meta_of(&e))
    }

    /// Read from `file` at `offset`. Returns the number of bytes read
    /// (0 at or beyond end of file).
    pub fn read(&mut self, file: Node, offset: u64, buf: &mut [u8]) -> Result<usize, Error> {
        let e = self.load_file(file)?;
        let size = e.size() as u64;
        if offset >= size || buf.is_empty() {
            return Ok(0);
        }
        let len = (buf.len() as u64).min(size - offset) as usize;
        let first = e.first_cluster(self.is_fat32());
        self.check_cluster(first)?;
        let cs = self.geo.cluster_bytes as u64;
        let mut done = 0usize;
        let mut pos = offset;
        while done < len {
            let cidx = (pos / cs) as u32;
            let coff = pos % cs;
            let want = (len - done) as u64;
            let look = want.max(PREFETCH_SECTORS * SS).min(size - pos);
            let max_run = (coff + look).div_ceil(cs) as u32;
            let (c, run) = self.run_at(first, cidx, max_run)?;
            let run_bytes = run as u64 * cs - coff;
            let n = run_bytes.min(want) as usize;
            let avail = ((coff % SS) + run_bytes.min(size - pos)).div_ceil(SS);
            let lba = self.cluster_lba(c) + coff / SS;
            self.read_span(lba, (coff % SS) as usize, &mut buf[done..done + n], avail)?;
            let last = ((coff + n as u64 - 1) / cs) as u32;
            self.pos_store(first, cidx + last, c + last);
            done += n;
            pos += n as u64;
        }
        Ok(len)
    }

    /// Read `buf` from physically contiguous sectors starting at byte `off`
    /// of sector `lba`. `avail` sectors from `lba` may be prefetched.
    fn read_span(
        &mut self,
        mut lba: u64,
        mut off: usize,
        buf: &mut [u8],
        avail: u64,
    ) -> Result<(), Error> {
        let end_lba = lba + avail;
        let mut i = 0;
        while i < buf.len() {
            let pf = (end_lba.saturating_sub(lba)).clamp(1, PREFETCH_SECTORS) as u32;
            if off != 0 || buf.len() - i < SECTOR_SIZE {
                let k = (SECTOR_SIZE - off).min(buf.len() - i);
                let slot = self.cache.get(&self.dev, lba, pf)?;
                buf[i..i + k].copy_from_slice(&self.cache.sector(slot)[off..off + k]);
                i += k;
                off = 0;
                lba += 1;
                continue;
            }
            let full = (buf.len() - i) / SECTOR_SIZE;
            if full >= DIRECT_MIN_SECTORS {
                let b = &mut buf[i..i + full * SECTOR_SIZE];
                self.dev.read(lba, b).map_err(|_| Error::Io)?;
                self.cache.overlay(lba, b);
            } else {
                for j in 0..full {
                    let l = lba + j as u64;
                    let pf = (end_lba.saturating_sub(l)).clamp(1, PREFETCH_SECTORS) as u32;
                    let slot = self.cache.get(&self.dev, l, pf)?;
                    buf[i + j * SECTOR_SIZE..][..SECTOR_SIZE]
                        .copy_from_slice(self.cache.sector(slot));
                }
            }
            i += full * SECTOR_SIZE;
            lba += full as u64;
        }
        Ok(())
    }

    /// Write `data` to `file` at `offset`, extending the file (zero-filling
    /// any gap) as needed. Updates size, mtime and the archive bit.
    pub fn write(&mut self, file: Node, offset: u64, data: &[u8]) -> Result<usize, Error> {
        let mut e = self.load_file(file)?;
        if data.is_empty() {
            return Ok(0);
        }
        let end = offset
            .checked_add(data.len() as u64)
            .filter(|&x| x <= MAX_FILE_SIZE)
            .ok_or(Error::NoSpace)?;
        let mut size = e.size() as u64;
        if offset > size {
            let r = self.set_len(&mut e, offset);
            self.store_modified(file, &mut e)?;
            r?;
            size = offset;
        }
        let r = self.ensure_clusters(&mut e, end).and_then(|()| {
            let first = e.first_cluster(self.is_fat32());
            self.write_data(first, offset, Src::Data(data), size)
        });
        if r.is_ok() && end > size {
            e.set_size(end as u32);
        }
        self.store_modified(file, &mut e)?;
        r.map(|()| data.len())
    }

    /// Set the size of `file`: shrinking frees clusters, growing zero-fills.
    pub fn truncate(&mut self, file: Node, size: u64) -> Result<(), Error> {
        let mut e = self.load_file(file)?;
        if size == e.size() as u64 {
            return Ok(());
        }
        let r = self.set_len(&mut e, size);
        self.store_modified(file, &mut e)?;
        r
    }

    fn store_modified(&mut self, n: Node, e: &mut RawEnt) -> Result<(), Error> {
        e.set_modified(self.now());
        e.set_attr(e.attr() | ATTR_ARCHIVE);
        self.write_ent(n.dir, n.index, e)
    }

    /// Change the size recorded in `e`, adjusting its cluster chain.
    fn set_len(&mut self, e: &mut RawEnt, new: u64) -> Result<(), Error> {
        if new > MAX_FILE_SIZE {
            return Err(Error::NoSpace);
        }
        let fat32 = self.is_fat32();
        let old = e.size() as u64;
        let cs = self.geo.cluster_bytes as u64;
        let first = e.first_cluster(fat32);
        if new < old {
            let keep = new.div_ceil(cs) as u32;
            if keep == 0 {
                if first != 0 {
                    e.set_first_cluster(0);
                    e.set_size(0);
                    self.free_chain(first)?;
                }
            } else {
                let c = self.cluster_at(first, keep - 1)?.ok_or(Error::Corrupt)?;
                if let Some(n) = self.next_cluster(c)? {
                    self.fat_set(c, self.eoc())?;
                    self.free_chain(n)?;
                }
            }
            e.set_size(new as u32);
        } else if new > old {
            self.ensure_clusters(e, new)?;
            let first = e.first_cluster(fat32);
            self.write_data(first, old, Src::Zero((new - old) as usize), old)?;
            e.set_size(new as u32);
        }
        Ok(())
    }

    /// Make sure the chain of `e` covers `bytes` bytes, allocating clusters
    /// (and the first cluster) as needed.
    fn ensure_clusters(&mut self, e: &mut RawEnt, bytes: u64) -> Result<(), Error> {
        let needed = bytes.div_ceil(self.geo.cluster_bytes as u64) as u32;
        if needed == 0 {
            return Ok(());
        }
        let first = e.first_cluster(self.is_fat32());
        if first == 0 {
            let c = self.alloc_chain(needed, self.next_free)?;
            e.set_first_cluster(c);
            return Ok(());
        }
        let (idx, last, reached) = self.walk(first, Some(needed - 1))?;
        if reached {
            return Ok(());
        }
        let more = self.alloc_chain(needed - (idx + 1), last + 1)?;
        self.fat_set(last, more)
    }

    /// Write `src` into the (already allocated) chain at byte `pos`. Sectors
    /// lying entirely at or beyond `old_size` are not read from the device.
    pub(crate) fn write_data(
        &mut self,
        first: u32,
        mut pos: u64,
        src: Src<'_>,
        old_size: u64,
    ) -> Result<(), Error> {
        let total = src.len();
        let cs = self.geo.cluster_bytes as u64;
        let mut done = 0usize;
        while done < total {
            let cidx = (pos / cs) as u32;
            let coff = pos % cs;
            let want = (total - done) as u64;
            let max_run = (coff + want).div_ceil(cs) as u32;
            let (c, run) = self.run_at(first, cidx, max_run)?;
            let n = (run as u64 * cs - coff).min(want) as usize;
            let lba = self.cluster_lba(c) + coff / SS;
            self.write_span(lba, (coff % SS) as usize, &src, done, n, pos, old_size)?;
            let last = ((coff + n as u64 - 1) / cs) as u32;
            self.pos_store(first, cidx + last, c + last);
            done += n;
            pos += n as u64;
        }
        Ok(())
    }

    /// Write `n` bytes of `src` (from `src_off`) to contiguous sectors
    /// starting at byte `off` of `lba`; `fpos` is the file offset.
    #[allow(clippy::too_many_arguments)]
    fn write_span(
        &mut self,
        mut lba: u64,
        mut off: usize,
        src: &Src<'_>,
        src_off: usize,
        n: usize,
        mut fpos: u64,
        old_size: u64,
    ) -> Result<(), Error> {
        let mut i = 0;
        while i < n {
            if off != 0 || n - i < SECTOR_SIZE {
                let k = (SECTOR_SIZE - off).min(n - i);
                let sector_start = fpos - off as u64;
                let slot = if sector_start >= old_size {
                    self.cache.get_overwrite(&self.dev, lba)?
                } else {
                    self.cache.get(&self.dev, lba, 1)?
                };
                src.copy_to(src_off + i, &mut self.cache.sector_mut(slot)[off..off + k]);
                i += k;
                fpos += k as u64;
                off = 0;
                lba += 1;
                continue;
            }
            let full = (n - i) / SECTOR_SIZE;
            let bytes = full * SECTOR_SIZE;
            if full >= DIRECT_MIN_SECTORS {
                match src {
                    Src::Data(d) => {
                        let b = &d[src_off + i..src_off + i + bytes];
                        self.dev.write(lba, b).map_err(|_| Error::Io)?;
                        self.cache.absorb(lba, b);
                    }
                    Src::Zero(_) => {
                        let chunk = full.min(256);
                        let zeros = vec![0u8; chunk * SECTOR_SIZE];
                        let mut s = 0;
                        while s < full {
                            let m = (full - s).min(chunk);
                            let b = &zeros[..m * SECTOR_SIZE];
                            self.dev.write(lba + s as u64, b).map_err(|_| Error::Io)?;
                            self.cache.absorb(lba + s as u64, b);
                            s += m;
                        }
                    }
                }
            } else {
                for j in 0..full {
                    let slot = self.cache.get_overwrite(&self.dev, lba + j as u64)?;
                    src.copy_to(src_off + i + j * SECTOR_SIZE, self.cache.sector_mut(slot));
                }
            }
            i += bytes;
            fpos += bytes as u64;
            lba += full as u64;
        }
        Ok(())
    }
}

/// Metadata from a short directory entry.
pub(crate) fn meta_of(e: &RawEnt) -> Meta {
    let is_dir = e.is_dir();
    Meta {
        size: if is_dir { 0 } else { e.size() as u64 },
        is_dir,
        mtime: e.mtime(),
        read_only: e.attr() & crate::dirent::ATTR_READ_ONLY != 0,
    }
}

/// Decode an 11-byte label field (Latin-1), trimmed; "NO NAME" means none.
fn label_str(b: &[u8]) -> String {
    let s: String = b.iter().map(|&c| c as char).collect();
    let t = s.trim_end_matches([' ', '\0']);
    if t == "NO NAME" {
        String::new()
    } else {
        String::from(t)
    }
}
