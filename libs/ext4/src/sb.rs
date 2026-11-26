//! Superblock and group descriptors.
//!
//! Both are kept as raw byte buffers (so unknown fields are preserved) with
//! typed accessors for the fields this library uses.

use alloc::vec::Vec;

use crate::bytes::*;
use crate::crc::{crc16, crc32c_le};

pub const EXT4_MAGIC: u16 = 0xEF53;

// s_feature_compat
pub const COMPAT_HAS_JOURNAL: u32 = 0x4;
pub const COMPAT_RESIZE_INODE: u32 = 0x10;
pub const COMPAT_SPARSE_SUPER2: u32 = 0x200;
pub const COMPAT_ORPHAN_FILE: u32 = 0x1000;

// s_feature_incompat
pub const INCOMPAT_FILETYPE: u32 = 0x2;
pub const INCOMPAT_RECOVER: u32 = 0x4;
pub const INCOMPAT_META_BG: u32 = 0x10;
pub const INCOMPAT_EXTENTS: u32 = 0x40;
pub const INCOMPAT_64BIT: u32 = 0x80;
pub const INCOMPAT_MMP: u32 = 0x100;
pub const INCOMPAT_FLEX_BG: u32 = 0x200;
pub const INCOMPAT_EA_INODE: u32 = 0x400;
pub const INCOMPAT_CSUM_SEED: u32 = 0x2000;
pub const INCOMPAT_LARGEDIR: u32 = 0x4000;
pub const INCOMPAT_INLINE_DATA: u32 = 0x8000;
pub const INCOMPAT_ENCRYPT: u32 = 0x10000;
pub const INCOMPAT_CASEFOLD: u32 = 0x20000;

/// Incompat features that can be read.
pub const INCOMPAT_READ: u32 = INCOMPAT_FILETYPE
    | INCOMPAT_RECOVER
    | INCOMPAT_EXTENTS
    | INCOMPAT_64BIT
    | INCOMPAT_MMP
    | INCOMPAT_FLEX_BG
    | INCOMPAT_EA_INODE
    | INCOMPAT_CSUM_SEED
    | INCOMPAT_LARGEDIR
    | INCOMPAT_INLINE_DATA
    | INCOMPAT_ENCRYPT
    | INCOMPAT_CASEFOLD;
/// Incompat features that can also be written.
pub const INCOMPAT_WRITE: u32 = INCOMPAT_FILETYPE
    | INCOMPAT_RECOVER
    | INCOMPAT_EXTENTS
    | INCOMPAT_64BIT
    | INCOMPAT_FLEX_BG
    | INCOMPAT_CSUM_SEED
    | INCOMPAT_LARGEDIR;

// s_feature_ro_compat
pub const RO_COMPAT_SPARSE_SUPER: u32 = 0x1;
pub const RO_COMPAT_LARGE_FILE: u32 = 0x2;
pub const RO_COMPAT_BTREE_DIR: u32 = 0x4;
pub const RO_COMPAT_HUGE_FILE: u32 = 0x8;
pub const RO_COMPAT_GDT_CSUM: u32 = 0x10;
pub const RO_COMPAT_DIR_NLINK: u32 = 0x20;
pub const RO_COMPAT_EXTRA_ISIZE: u32 = 0x40;
pub const RO_COMPAT_METADATA_CSUM: u32 = 0x400;
/// Read-only compat features that can be written.
pub const RO_COMPAT_WRITE: u32 = RO_COMPAT_SPARSE_SUPER
    | RO_COMPAT_LARGE_FILE
    | RO_COMPAT_BTREE_DIR
    | RO_COMPAT_HUGE_FILE
    | RO_COMPAT_GDT_CSUM
    | RO_COMPAT_DIR_NLINK
    | RO_COMPAT_EXTRA_ISIZE
    | RO_COMPAT_METADATA_CSUM;

// bg_flags
pub const BG_INODE_UNINIT: u16 = 0x1;
pub const BG_BLOCK_UNINIT: u16 = 0x2;

// s_state
pub const STATE_VALID: u16 = 0x1;
pub const STATE_ERROR: u16 = 0x2;

/// The 1024-byte superblock.
#[derive(Clone)]
pub struct Superblock {
    pub raw: Vec<u8>,
}

macro_rules! field32 {
    ($get:ident, $set:ident, $off:expr) => {
        #[allow(dead_code)]
        pub fn $get(&self) -> u32 {
            le32(&self.raw, $off)
        }
        #[allow(dead_code)]
        pub fn $set(&mut self, v: u32) {
            set_le32(&mut self.raw, $off, v)
        }
    };
}

macro_rules! field16 {
    ($get:ident, $off:expr) => {
        pub fn $get(&self) -> u16 {
            le16(&self.raw, $off)
        }
    };
}

impl Superblock {
    pub fn from_bytes(b: &[u8]) -> Superblock {
        Superblock { raw: b[..1024].to_vec() }
    }

    field32!(inodes_count, set_inodes_count, 0x0);
    field32!(free_inodes, set_free_inodes, 0x10);
    field32!(first_data_block, set_first_data_block, 0x14);
    field32!(log_block_size, set_log_block_size, 0x18);
    field32!(log_cluster_size, set_log_cluster_size, 0x1C);
    field32!(blocks_per_group, set_blocks_per_group, 0x20);
    field32!(clusters_per_group, set_clusters_per_group, 0x24);
    field32!(inodes_per_group, set_inodes_per_group, 0x28);
    field32!(mtime, set_mtime, 0x2C);
    field32!(wtime, set_wtime, 0x30);
    field32!(rev_level, set_rev_level, 0x4C);
    field32!(first_ino_raw, set_first_ino, 0x54);
    field32!(feature_compat, set_feature_compat, 0x5C);
    field32!(feature_incompat, set_feature_incompat, 0x60);
    field32!(feature_ro_compat, set_feature_ro_compat, 0x64);
    field32!(journal_inum, set_journal_inum, 0xE0);
    field32!(last_orphan, set_last_orphan, 0xE8);
    field32!(checksum_seed, set_checksum_seed, 0x270);
    field32!(lastcheck, set_lastcheck, 0x40);
    field32!(r_blocks_count_lo, set_r_blocks_count_lo, 0x8);
    field32!(usr_quota_inum, set_usr_quota_inum, 0x240);
    field32!(grp_quota_inum, set_grp_quota_inum, 0x244);
    field32!(prj_quota_inum, set_prj_quota_inum, 0x26C);
    field32!(orphan_file_inum, set_orphan_file_inum, 0x280);
    field16!(magic, 0x38);
    field16!(inode_size_raw, 0x58);
    field16!(reserved_gdt_blocks, 0xCE);
    field16!(desc_size_raw, 0xFE);
    field16!(want_extra_isize, 0x15E);

    pub fn blocks_count(&self) -> u64 {
        let hi = if self.is_64bit() { le32(&self.raw, 0x150) as u64 } else { 0 };
        le32(&self.raw, 0x4) as u64 | hi << 32
    }

    pub fn free_blocks(&self) -> u64 {
        let hi = if self.is_64bit() { le32(&self.raw, 0x158) as u64 } else { 0 };
        le32(&self.raw, 0xC) as u64 | hi << 32
    }

    pub fn set_free_blocks(&mut self, v: u64) {
        set_le32(&mut self.raw, 0xC, v as u32);
        if self.is_64bit() {
            set_le32(&mut self.raw, 0x158, (v >> 32) as u32);
        }
    }

    pub fn mnt_count(&self) -> u16 {
        le16(&self.raw, 0x34)
    }

    pub fn set_mnt_count(&mut self, v: u16) {
        set_le16(&mut self.raw, 0x34, v);
    }

    /// `s_state` (valid / error bits).
    pub fn state(&self) -> u16 {
        le16(&self.raw, 0x3A)
    }

    pub fn set_state(&mut self, v: u16) {
        set_le16(&mut self.raw, 0x3A, v);
    }

    /// `s_block_group_nr`: the group a backup copy lives in (0 for the primary).
    pub fn set_block_group_nr(&mut self, v: u16) {
        set_le16(&mut self.raw, 0x5A, v);
    }

    /// Forget the recorded errors (`s_error_count` .. `s_last_error_func`), as
    /// `e2fsck` does after a successful check.
    pub fn clear_error_info(&mut self) {
        self.raw[0x194..0x200].fill(0);
    }

    /// The two backup groups of `sparse_super2`.
    pub fn backup_bgs(&self) -> [u32; 2] {
        [le32(&self.raw, 0x24C), le32(&self.raw, 0x250)]
    }

    pub fn uuid(&self) -> [u8; 16] {
        let mut u = [0; 16];
        u.copy_from_slice(&self.raw[0x68..0x78]);
        u
    }

    pub fn label(&self) -> alloc::string::String {
        let l = &self.raw[0x78..0x88];
        let end = l.iter().position(|&b| b == 0).unwrap_or(16);
        alloc::string::String::from_utf8_lossy(&l[..end]).into_owned()
    }

    pub fn is_64bit(&self) -> bool {
        self.feature_incompat() & INCOMPAT_64BIT != 0
    }

    pub fn has_incompat(&self, f: u32) -> bool {
        self.feature_incompat() & f != 0
    }

    pub fn has_ro_compat(&self, f: u32) -> bool {
        self.feature_ro_compat() & f != 0
    }

    pub fn has_compat(&self, f: u32) -> bool {
        self.feature_compat() & f != 0
    }

    pub fn metadata_csum(&self) -> bool {
        self.has_ro_compat(RO_COMPAT_METADATA_CSUM)
    }

    pub fn inode_size(&self) -> usize {
        if self.rev_level() == 0 { 128 } else { self.inode_size_raw() as usize }
    }

    pub fn first_ino(&self) -> u32 {
        if self.rev_level() == 0 { 11 } else { self.first_ino_raw() }
    }

    pub fn desc_size(&self) -> usize {
        if self.is_64bit() { (self.desc_size_raw() as usize).max(32) } else { 32 }
    }

    /// Seed for all metadata checksums except the superblock's own.
    pub fn csum_seed(&self) -> u32 {
        if self.has_incompat(INCOMPAT_CSUM_SEED) {
            self.checksum_seed()
        } else {
            crc32c_le(!0, &self.uuid())
        }
    }

    pub fn compute_checksum(&self) -> u32 {
        crc32c_le(!0, &self.raw[..0x3FC])
    }

    pub fn checksum_ok(&self) -> bool {
        !self.metadata_csum() || le32(&self.raw, 0x3FC) == self.compute_checksum()
    }

    pub fn update_checksum(&mut self) {
        if self.metadata_csum() {
            let c = self.compute_checksum();
            set_le32(&mut self.raw, 0x3FC, c);
        }
    }
}

/// One block group descriptor (32 or 64 bytes).
#[derive(Clone)]
pub struct GroupDesc {
    pub raw: Vec<u8>,
}

impl GroupDesc {
    pub fn new(b: &[u8]) -> GroupDesc {
        GroupDesc { raw: b.to_vec() }
    }

    fn wide(&self) -> bool {
        self.raw.len() >= 64
    }

    fn lohi32(&self, lo: usize, hi: usize) -> u64 {
        let h = if self.wide() { le32(&self.raw, hi) as u64 } else { 0 };
        le32(&self.raw, lo) as u64 | h << 32
    }

    fn lohi16(&self, lo: usize, hi: usize) -> u32 {
        let h = if self.wide() { le16(&self.raw, hi) as u32 } else { 0 };
        le16(&self.raw, lo) as u32 | h << 16
    }

    fn set_lohi16(&mut self, lo: usize, hi: usize, v: u32) {
        set_le16(&mut self.raw, lo, v as u16);
        if self.wide() {
            set_le16(&mut self.raw, hi, (v >> 16) as u16);
        }
    }

    pub fn block_bitmap(&self) -> u64 {
        self.lohi32(0x0, 0x20)
    }
    pub fn inode_bitmap(&self) -> u64 {
        self.lohi32(0x4, 0x24)
    }
    pub fn inode_table(&self) -> u64 {
        self.lohi32(0x8, 0x28)
    }
    pub fn free_blocks(&self) -> u32 {
        self.lohi16(0xC, 0x2C)
    }
    pub fn set_free_blocks(&mut self, v: u32) {
        self.set_lohi16(0xC, 0x2C, v)
    }
    pub fn free_inodes(&self) -> u32 {
        self.lohi16(0xE, 0x2E)
    }
    pub fn set_free_inodes(&mut self, v: u32) {
        self.set_lohi16(0xE, 0x2E, v)
    }
    pub fn used_dirs(&self) -> u32 {
        self.lohi16(0x10, 0x30)
    }
    pub fn set_used_dirs(&mut self, v: u32) {
        self.set_lohi16(0x10, 0x30, v)
    }
    pub fn flags(&self) -> u16 {
        le16(&self.raw, 0x12)
    }
    pub fn set_flags(&mut self, v: u16) {
        set_le16(&mut self.raw, 0x12, v)
    }
    pub fn itable_unused(&self) -> u32 {
        self.lohi16(0x1C, 0x32)
    }
    pub fn set_itable_unused(&mut self, v: u32) {
        self.set_lohi16(0x1C, 0x32, v)
    }
    pub fn set_block_bitmap_csum(&mut self, c: u32) {
        set_le16(&mut self.raw, 0x18, c as u16);
        if self.raw.len() >= 0x3A {
            set_le16(&mut self.raw, 0x38, (c >> 16) as u16);
        }
    }
    /// Stored block bitmap checksum (16 bits on 32-byte descriptors).
    pub fn block_bitmap_csum(&self) -> u32 {
        let hi = if self.raw.len() >= 0x3A { le16(&self.raw, 0x38) as u32 } else { 0 };
        le16(&self.raw, 0x18) as u32 | hi << 16
    }
    /// Stored inode bitmap checksum (16 bits on 32-byte descriptors).
    pub fn inode_bitmap_csum(&self) -> u32 {
        let hi = if self.raw.len() >= 0x3C { le16(&self.raw, 0x3A) as u32 } else { 0 };
        le16(&self.raw, 0x1A) as u32 | hi << 16
    }
    /// Bytes of a bitmap checksum stored in a descriptor of this size.
    pub fn csum_mask(&self) -> u32 {
        if self.raw.len() >= 0x3C { u32::MAX } else { 0xFFFF }
    }
    pub fn set_inode_bitmap_csum(&mut self, c: u32) {
        set_le16(&mut self.raw, 0x1A, c as u16);
        if self.raw.len() >= 0x3C {
            set_le16(&mut self.raw, 0x3A, (c >> 16) as u16);
        }
    }

    /// Descriptor checksum (`metadata_csum`: CRC32C, `gdt_csum`: CRC16).
    pub fn compute_checksum(&self, sb: &Superblock, group: u32) -> u16 {
        if sb.metadata_csum() {
            let mut d = self.raw.clone();
            set_le16(&mut d, 0x1E, 0);
            let c = crc32c_le(sb.csum_seed(), &group.to_le_bytes());
            (crc32c_le(c, &d) & 0xFFFF) as u16
        } else {
            let mut c = crc16(!0, &sb.uuid());
            c = crc16(c, &group.to_le_bytes());
            c = crc16(c, &self.raw[..0x1E]);
            if self.raw.len() > 0x20 {
                c = crc16(c, &self.raw[0x20..]);
            }
            c
        }
    }

    pub fn has_checksum(sb: &Superblock) -> bool {
        sb.metadata_csum() || sb.has_ro_compat(RO_COMPAT_GDT_CSUM)
    }

    pub fn checksum_ok(&self, sb: &Superblock, group: u32) -> bool {
        !Self::has_checksum(sb) || le16(&self.raw, 0x1E) == self.compute_checksum(sb, group)
    }

    pub fn update_checksum(&mut self, sb: &Superblock, group: u32) {
        if Self::has_checksum(sb) {
            let c = self.compute_checksum(sb, group);
            set_le16(&mut self.raw, 0x1E, c);
        }
    }
}

/// Whether group `g` holds a superblock backup (and GDT copy).
pub fn group_has_super(sb: &Superblock, g: u32) -> bool {
    if g == 0 {
        return true;
    }
    if sb.has_compat(COMPAT_SPARSE_SUPER2) {
        return sb.backup_bgs().contains(&g);
    }
    if g == 1 || !sb.has_ro_compat(RO_COMPAT_SPARSE_SUPER) {
        return true;
    }
    if g.is_multiple_of(2) {
        return false;
    }
    let is_pow = |mut n: u32, b: u32| {
        while n.is_multiple_of(b) {
            n /= b;
        }
        n == 1
    };
    is_pow(g, 3) || is_pow(g, 5) || is_pow(g, 7)
}
