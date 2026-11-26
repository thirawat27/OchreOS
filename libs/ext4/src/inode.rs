//! Inodes: raw on-disk inode records with typed accessors, loading and
//! storing them through the block cache (with checksums), timestamps.

use alloc::vec::Vec;

use crate::bytes::*;
use crate::cache::Kind;
use crate::crc::crc32c_le;
use crate::fs::Ext4Fs;
use crate::{BlockDev, Error, FileKind, Node};

pub const S_IFMT: u16 = 0o170000;
pub const S_IFREG: u16 = 0o100000;
pub const S_IFDIR: u16 = 0o040000;
pub const S_IFLNK: u16 = 0o120000;

pub const FL_INDEX: u32 = 0x1000;
pub const FL_HUGE_FILE: u32 = 0x40000;
pub const FL_EXTENTS: u32 = 0x80000;
pub const FL_INLINE_DATA: u32 = 0x1000_0000;

/// Root directory inode number.
pub const ROOT_INO: u32 = 2;

/// Size of the classic (rev 0) inode.
const GOOD_OLD_SIZE: usize = 128;

/// An inode record (`inode_size` bytes) and its number.
#[derive(Clone)]
pub struct Inode {
    pub ino: u32,
    pub raw: Vec<u8>,
}

impl Inode {
    pub fn mode(&self) -> u16 {
        le16(&self.raw, 0x0)
    }
    pub fn set_mode(&mut self, m: u16) {
        set_le16(&mut self.raw, 0x0, m)
    }
    /// Owner: low 16 bits at 0x02, high 16 bits in `osd2` at 0x78.
    pub fn uid(&self) -> u32 {
        le16(&self.raw, 0x2) as u32 | (le16(&self.raw, 0x78) as u32) << 16
    }
    pub fn set_uid(&mut self, u: u32) {
        set_le16(&mut self.raw, 0x2, u as u16);
        set_le16(&mut self.raw, 0x78, (u >> 16) as u16);
    }
    /// Group: low 16 bits at 0x18, high 16 bits in `osd2` at 0x7A.
    pub fn gid(&self) -> u32 {
        le16(&self.raw, 0x18) as u32 | (le16(&self.raw, 0x7A) as u32) << 16
    }
    pub fn set_gid(&mut self, g: u32) {
        set_le16(&mut self.raw, 0x18, g as u16);
        set_le16(&mut self.raw, 0x7A, (g >> 16) as u16);
    }
    pub fn kind(&self) -> FileKind {
        match self.mode() & S_IFMT {
            S_IFREG => FileKind::File,
            S_IFDIR => FileKind::Dir,
            S_IFLNK => FileKind::Symlink,
            _ => FileKind::Other,
        }
    }
    pub fn is_dir(&self) -> bool {
        self.mode() & S_IFMT == S_IFDIR
    }
    pub fn size(&self) -> u64 {
        le32(&self.raw, 0x4) as u64 | (le32(&self.raw, 0x6C) as u64) << 32
    }
    pub fn set_size(&mut self, s: u64) {
        set_le32(&mut self.raw, 0x4, s as u32);
        set_le32(&mut self.raw, 0x6C, (s >> 32) as u32);
    }
    pub fn links(&self) -> u16 {
        le16(&self.raw, 0x1A)
    }
    pub fn set_links(&mut self, n: u16) {
        set_le16(&mut self.raw, 0x1A, n)
    }
    pub fn flags(&self) -> u32 {
        le32(&self.raw, 0x20)
    }
    pub fn set_flags(&mut self, f: u32) {
        set_le32(&mut self.raw, 0x20, f)
    }
    pub fn generation(&self) -> u32 {
        le32(&self.raw, 0x64)
    }
    pub fn set_dtime(&mut self, t: u32) {
        set_le32(&mut self.raw, 0x14, t)
    }
    pub fn dtime(&self) -> u32 {
        le32(&self.raw, 0x14)
    }
    pub fn file_acl(&self) -> u64 {
        le32(&self.raw, 0x68) as u64 | (le16(&self.raw, 0x76) as u64) << 32
    }
    pub fn set_file_acl(&mut self, b: u64) {
        set_le32(&mut self.raw, 0x68, b as u32);
        set_le16(&mut self.raw, 0x76, (b >> 32) as u16);
    }
    /// The 60-byte `i_block` area (extent root, block map or symlink text).
    pub fn i_block(&self) -> &[u8] {
        &self.raw[0x28..0x64]
    }
    pub fn i_block_mut(&mut self) -> &mut [u8] {
        &mut self.raw[0x28..0x64]
    }
    pub fn has_extents(&self) -> bool {
        self.flags() & FL_EXTENTS != 0
    }
    pub fn node(&self) -> Node {
        Node { ino: self.ino, generation: self.generation() }
    }

    /// `i_extra_isize` (0 for 128-byte inodes).
    pub fn extra_isize(&self) -> usize {
        if self.raw.len() > GOOD_OLD_SIZE { le16(&self.raw, 0x80) as usize } else { 0 }
    }

    /// Whether the extra field ending at `end` (absolute offset) exists.
    fn has_extra(&self, end: usize) -> bool {
        end <= GOOD_OLD_SIZE + self.extra_isize() && end <= self.raw.len()
    }

    /// Allocated space in 512-byte units (`i_blocks`).
    pub fn blocks512(&self, bs: usize, huge_file: bool) -> u64 {
        let lo = le32(&self.raw, 0x1C) as u64;
        let hi = if huge_file { le16(&self.raw, 0x74) as u64 } else { 0 };
        let v = lo | hi << 32;
        if huge_file && self.flags() & FL_HUGE_FILE != 0 { v * (bs as u64 / 512) } else { v }
    }

    pub fn set_blocks512(&mut self, v: u64, bs: usize, huge_file: bool) {
        let mut v = v;
        let mut f = self.flags() & !FL_HUGE_FILE;
        if v >> 32 != 0 && (!huge_file || v >> 48 != 0) {
            // Too large for 512-byte units: count file system blocks.
            f |= FL_HUGE_FILE;
            v /= bs as u64 / 512;
        }
        self.set_flags(f);
        set_le32(&mut self.raw, 0x1C, v as u32);
        if huge_file {
            set_le16(&mut self.raw, 0x74, (v >> 32) as u16);
        }
    }

    fn time(&self, base: usize, extra: usize) -> i64 {
        let lo = le32(&self.raw, base) as i32 as i64;
        if self.has_extra(extra + 4) {
            let e = le32(&self.raw, extra);
            lo + (((e & 3) as i64) << 32)
        } else {
            lo
        }
    }

    fn set_time(&mut self, base: usize, extra: usize, t: i64) {
        set_le32(&mut self.raw, base, t as u32);
        if self.has_extra(extra + 4) {
            let epoch = ((t - (t as i32 as i64)) >> 32) as u32 & 3;
            set_le32(&mut self.raw, extra, epoch);
        }
    }

    pub fn atime(&self) -> i64 {
        self.time(0x8, 0x8C)
    }
    pub fn ctime(&self) -> i64 {
        self.time(0xC, 0x84)
    }
    pub fn mtime(&self) -> i64 {
        self.time(0x10, 0x88)
    }
    pub fn crtime(&self) -> i64 {
        if self.has_extra(0x94) { self.time(0x90, 0x94) } else { 0 }
    }
    pub fn set_atime(&mut self, t: i64) {
        self.set_time(0x8, 0x8C, t)
    }
    pub fn set_ctime(&mut self, t: i64) {
        self.set_time(0xC, 0x84, t)
    }
    pub fn set_mtime(&mut self, t: i64) {
        self.set_time(0x10, 0x88, t)
    }
    pub fn set_crtime(&mut self, t: i64) {
        if self.has_extra(0x94) {
            self.set_time(0x90, 0x94, t)
        }
    }

    /// Checksum seed of this inode (also used for its extent and directory
    /// blocks).
    pub fn csum_seed(&self, fs_seed: u32) -> u32 {
        let c = crc32c_le(fs_seed, &self.ino.to_le_bytes());
        crc32c_le(c, &self.generation().to_le_bytes())
    }

    fn compute_checksum(&self, fs_seed: u32) -> u32 {
        let mut r = self.raw.clone();
        set_le16(&mut r, 0x7C, 0);
        if self.has_extra(0x84) {
            set_le16(&mut r, 0x82, 0);
        }
        crc32c_le(self.csum_seed(fs_seed), &r)
    }

    pub(crate) fn checksum_ok(&self, fs_seed: u32) -> bool {
        let c = self.compute_checksum(fs_seed);
        let lo = le16(&self.raw, 0x7C) as u32;
        if self.has_extra(0x84) {
            let hi = le16(&self.raw, 0x82) as u32;
            lo | hi << 16 == c
        } else {
            lo == c & 0xFFFF
        }
    }

    pub(crate) fn update_checksum(&mut self, fs_seed: u32) {
        let c = self.compute_checksum(fs_seed);
        set_le16(&mut self.raw, 0x7C, c as u16);
        if self.has_extra(0x84) {
            set_le16(&mut self.raw, 0x82, (c >> 16) as u16);
        }
    }
}

impl<D: BlockDev> Ext4Fs<D> {
    /// Block and byte offset of inode `ino` in the inode table.
    pub(crate) fn inode_location(&self, ino: u32) -> Result<(u64, usize), Error> {
        if ino == 0 || ino > self.sb.inodes_count() {
            return Err(Error::Corrupt);
        }
        let ipg = self.sb.inodes_per_group();
        let g = (ino - 1) / ipg;
        let idx = ((ino - 1) % ipg) as u64;
        let table = self.groups.get(g as usize).ok_or(Error::Corrupt)?.inode_table();
        let isz = self.inode_size as u64;
        let byte = idx * isz;
        let blk = table + byte / self.bs as u64;
        if blk >= self.sb.blocks_count() {
            return Err(Error::Corrupt);
        }
        Ok((blk, (byte % self.bs as u64) as usize))
    }

    /// Load an inode record, verifying its checksum.
    pub(crate) fn read_inode(&mut self, ino: u32) -> Result<Inode, Error> {
        let (blk, off) = self.inode_location(ino)?;
        let isz = self.inode_size;
        let b = self.cache.get(&self.dev, blk)?;
        let ind = Inode { ino, raw: b[off..off + isz].to_vec() };
        if self.sb.metadata_csum() && !ind.checksum_ok(self.csum_seed) && ind.raw.iter().any(|&x| x != 0) {
            return Err(Error::Corrupt);
        }
        Ok(ind)
    }

    /// Load the inode a node refers to; fails with `NotFound` if it was
    /// deleted (or reused).
    pub(crate) fn node_inode(&mut self, n: Node) -> Result<Inode, Error> {
        let ind = self.read_inode(n.ino)?;
        if ind.links() == 0 || ind.mode() == 0 || ind.generation() != n.generation {
            return Err(Error::NotFound);
        }
        Ok(ind)
    }

    /// Store an inode record (updating its checksum) in the cache.
    pub(crate) fn write_inode(&mut self, ind: &mut Inode) -> Result<(), Error> {
        self.check_writable()?;
        if self.sb.metadata_csum() {
            ind.update_checksum(self.csum_seed);
        }
        let (blk, off) = self.inode_location(ind.ino)?;
        let isz = self.inode_size;
        let b = self.cache.get_mut(&self.dev, blk, Kind::Meta)?;
        b[off..off + isz].copy_from_slice(&ind.raw);
        Ok(())
    }

    /// A fresh in-memory inode record for a new file or directory.
    pub(crate) fn new_inode_record(&mut self, ino: u32, mode: u16, now: i64) -> Inode {
        let mut ind = Inode { ino, raw: alloc::vec![0u8; self.inode_size] };
        ind.set_mode(mode);
        if self.inode_size > GOOD_OLD_SIZE {
            let want = (self.sb.want_extra_isize() as usize).max(32).min(self.inode_size - GOOD_OLD_SIZE);
            set_le16(&mut ind.raw, 0x80, want as u16);
        }
        ind.set_atime(now);
        ind.set_ctime(now);
        ind.set_mtime(now);
        ind.set_crtime(now);
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        set_le32(&mut ind.raw, 0x64, self.rng as u32);
        ind
    }
}
