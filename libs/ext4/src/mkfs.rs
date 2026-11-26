//! Making a new, empty ext4 volume ([`format`]).
//!
//! Written from the ext4 on-disk layout description (superblock, group
//! descriptors, bitmaps, inode table, extent tree, directory entries, the
//! jbd2 journal superblock). The volume gets 4 KiB blocks, 256-byte inodes,
//! 32-byte group descriptors and the features `filetype`, `extents`,
//! `sparse_super`, `large_file`, `huge_file`, `dir_nlink`, `extra_isize`,
//! `metadata_csum` and an internal journal (inode 8). Every group's
//! metadata sits at its start (no `flex_bg`); groups other than the first
//! are marked `INODE_UNINIT` with their whole inode table unused, so only a
//! few blocks per group are written and the inode tables need not be
//! zeroed. Root directory (inode 2) and `lost+found` (inode 11) are made.

use alloc::vec;
use alloc::vec::Vec;

use crate::bytes::*;
use crate::crc::crc32c_le;
use crate::sb::*;
use crate::{BlockDev, Error};

/// Parameters of a new volume.
pub struct FormatOptions<'a> {
    /// Volume label (at most 16 bytes are kept).
    pub label: &'a str,
    /// Volume UUID; the caller supplies the randomness.
    pub uuid: [u8; 16],
    /// Creation time (seconds since 1970).
    pub time: u32,
}

const BS: usize = 4096;
const BS64: u64 = BS as u64;
const LOG_BS: u32 = 2; // 1024 << 2
const BPG: u64 = 8 * BS64; // blocks per group (one bitmap block)
const INODE_SIZE: usize = 256;
const BYTES_PER_INODE: u64 = 16384;
const FIRST_INO: u32 = 11;
const JOURNAL_INO: u32 = 8;
const LOST_FOUND_INO: u32 = 11;
const ROOT_INO: u32 = 2;
const DESC: usize = 32;

/// Smallest volume [`format`] accepts (bytes).
pub const MIN_BYTES: u64 = 8 << 20;

const S_IFDIR: u16 = 0o040000;
const S_IFREG: u16 = 0o100000;
const FL_EXTENTS: u32 = 0x80000;
const BG_INODE_UNINIT_FLAG: u16 = 0x1;
const FT_DIR: u8 = 2;
const FT_TAIL: u8 = 0xDE;

/// Journal length in blocks for a volume of `blocks` blocks.
fn journal_blocks(blocks: u64) -> u64 {
    match blocks {
        0..32_768 => 1024,
        32_768..262_144 => 4096,
        262_144..524_288 => 8192,
        524_288..1_048_576 => 16_384,
        _ => 32_768,
    }
}

struct Layout {
    blocks: u64,
    groups: u32,
    ipg: u32,
    gdt_blocks: u64,
    itable_blocks: u64,
}

impl Layout {
    fn new(sectors: u64) -> Result<Layout, Error> {
        let bytes = sectors.checked_mul(512).ok_or(Error::Unsupported)?;
        if bytes < MIN_BYTES {
            return Err(Error::NoSpace);
        }
        let mut blocks = bytes / BS64;
        // 32-bit block numbers (no `64bit` feature): at most 16 TiB.
        if blocks > u32::MAX as u64 {
            return Err(Error::Unsupported);
        }
        let mut groups = blocks.div_ceil(BPG) as u32;
        // Inodes: one per 16 KiB, spread over the groups, whole table blocks.
        let per_block = (BS / INODE_SIZE) as u64;
        let mut ipg = (blocks * BS64 / BYTES_PER_INODE).div_ceil(groups as u64).div_ceil(per_block) * per_block;
        ipg = ipg.clamp(per_block, 8 * BS64);
        let itable_blocks = ipg * INODE_SIZE as u64 / BS64;
        let gdt_blocks = (groups as u64 * DESC as u64).div_ceil(BS64);
        // A last group too small for its own metadata (plus some room) is dropped.
        let last = blocks - (groups as u64 - 1) * BPG;
        let overhead = 1 + gdt_blocks + 2 + itable_blocks;
        if last < overhead + 64 {
            if groups == 1 {
                return Err(Error::NoSpace);
            }
            groups -= 1;
            blocks = groups as u64 * BPG;
        }
        Ok(Layout { blocks, groups, ipg: ipg as u32, gdt_blocks, itable_blocks })
    }

    fn group_start(&self, g: u32) -> u64 {
        g as u64 * BPG
    }

    fn group_len(&self, g: u32) -> u64 {
        (self.blocks - self.group_start(g)).min(BPG)
    }

    /// Block bitmap, inode bitmap, inode table and first data block of group `g`.
    fn meta(&self, sb: &Superblock, g: u32) -> (u64, u64, u64, u64) {
        let mut b = self.group_start(g);
        if group_has_super(sb, g) {
            b += 1 + self.gdt_blocks;
        }
        (b, b + 1, b + 2, b + 2 + self.itable_blocks)
    }
}

fn set_bit(b: &mut [u8], i: usize) {
    b[i / 8] |= 1 << (i % 8);
}

fn write_block<D: BlockDev>(dev: &D, blk: u64, data: &[u8]) -> Result<(), Error> {
    dev.write(blk * (BS64 / 512), data).map_err(|_| Error::Io)
}

/// Inode record with the fields every inode here shares.
fn new_inode(mode: u16, links: u16, time: u32, data_blocks: u64, extents: &[(u32, u64, u16)]) -> Vec<u8> {
    let mut r = vec![0u8; INODE_SIZE];
    set_le16(&mut r, 0x0, mode);
    let size = data_blocks * BS64;
    set_le32(&mut r, 0x4, size as u32);
    set_le32(&mut r, 0x6C, (size >> 32) as u32);
    for off in [0x8, 0xC, 0x10, 0x90] {
        set_le32(&mut r, off, time);
    }
    set_le16(&mut r, 0x1A, links);
    set_le32(&mut r, 0x1C, (data_blocks * (BS64 / 512)) as u32);
    set_le32(&mut r, 0x20, FL_EXTENTS);
    // Extent header and leaf entries in i_block.
    set_le16(&mut r, 0x28, 0xF30A);
    set_le16(&mut r, 0x2A, extents.len() as u16);
    set_le16(&mut r, 0x2C, 4);
    set_le16(&mut r, 0x2E, 0);
    for (i, &(logical, start, len)) in extents.iter().enumerate() {
        let e = 0x28 + 12 + i * 12;
        set_le32(&mut r, e, logical);
        set_le16(&mut r, e + 4, len);
        set_le16(&mut r, e + 6, (start >> 32) as u16);
        set_le32(&mut r, e + 8, start as u32);
    }
    set_le16(&mut r, 0x80, 32); // extra_isize
    r
}

fn inode_checksum(seed: u32, ino: u32, r: &mut [u8]) {
    set_le16(r, 0x7C, 0);
    set_le16(r, 0x82, 0);
    let s = crc32c_le(crc32c_le(seed, &ino.to_le_bytes()), &le32(r, 0x64).to_le_bytes());
    let c = crc32c_le(s, r);
    set_le16(r, 0x7C, c as u16);
    set_le16(r, 0x82, (c >> 16) as u16);
}

fn dirent(b: &mut [u8], off: usize, ino: u32, rec_len: usize, name: &[u8], ftype: u8) {
    set_le32(b, off, ino);
    set_le16(b, off + 4, rec_len as u16);
    b[off + 6] = name.len() as u8;
    b[off + 7] = ftype;
    b[off + 8..off + 8 + name.len()].copy_from_slice(name);
}

/// A directory block with the given entries (the last one takes the rest
/// of the block) and the checksum tail.
fn dir_block(seed: u32, ino: u32, ents: &[(u32, &[u8])]) -> Vec<u8> {
    let mut b = vec![0u8; BS];
    let end = BS - 12;
    let mut off = 0;
    for (i, &(e, name)) in ents.iter().enumerate() {
        let len = if i + 1 == ents.len() { end - off } else { (8 + name.len()).next_multiple_of(4) };
        dirent(&mut b, off, e, len, name, FT_DIR);
        off += len;
    }
    // Tail: inode 0, rec_len 12, name_len 0, type 0xDE, checksum.
    set_le16(&mut b, end + 4, 12);
    b[end + 7] = FT_TAIL;
    let s = crc32c_le(crc32c_le(seed, &ino.to_le_bytes()), &0u32.to_le_bytes());
    let c = crc32c_le(s, &b[..end]);
    set_le32(&mut b, end + 8, c);
    b
}

/// Make a new ext4 volume on all of `dev`. Fails with [`Error::NoSpace`] if
/// the device is smaller than [`MIN_BYTES`], [`Error::Unsupported`] if it is
/// larger than 16 TiB, and [`Error::Io`] if a write fails.
pub fn format<D: BlockDev>(dev: &D, opts: &FormatOptions) -> Result<(), Error> {
    let l = Layout::new(dev.sectors())?;

    // ---- superblock (group numbers and checksums are set per copy)
    let mut sb = Superblock::from_bytes(&[0u8; 1024]);
    let r = &mut sb.raw;
    let inodes = l.ipg as u64 * l.groups as u64;
    set_le32(r, 0x00, inodes as u32);
    set_le32(r, 0x04, l.blocks as u32);
    set_le32(r, 0x14, 0); // first data block
    set_le32(r, 0x18, LOG_BS);
    set_le32(r, 0x1C, LOG_BS);
    set_le32(r, 0x20, BPG as u32);
    set_le32(r, 0x24, BPG as u32);
    set_le32(r, 0x28, l.ipg);
    set_le32(r, 0x30, opts.time);
    set_le16(r, 0x36, 0xFFFF); // no forced checks by mount count
    set_le16(r, 0x38, EXT4_MAGIC);
    set_le16(r, 0x3A, STATE_VALID);
    set_le16(r, 0x3C, 1); // on errors: continue
    set_le32(r, 0x40, opts.time);
    set_le32(r, 0x4C, 1); // dynamic revision
    set_le32(r, 0x54, FIRST_INO);
    set_le16(r, 0x58, INODE_SIZE as u16);
    set_le32(r, 0x5C, COMPAT_HAS_JOURNAL);
    set_le32(r, 0x60, INCOMPAT_FILETYPE | INCOMPAT_EXTENTS);
    set_le32(
        r,
        0x64,
        RO_COMPAT_SPARSE_SUPER | RO_COMPAT_LARGE_FILE | RO_COMPAT_HUGE_FILE | RO_COMPAT_DIR_NLINK | RO_COMPAT_EXTRA_ISIZE | RO_COMPAT_METADATA_CSUM,
    );
    r[0x68..0x78].copy_from_slice(&opts.uuid);
    let lb = opts.label.as_bytes();
    let n = lb.len().min(16);
    r[0x78..0x78 + n].copy_from_slice(&lb[..n]);
    set_le32(r, 0xE0, JOURNAL_INO);
    r[0xFD] = 1; // s_jnl_blocks holds a copy of the journal inode's blocks
    set_le32(r, 0x108, opts.time);
    set_le16(r, 0x15C, 32); // min_extra_isize
    set_le16(r, 0x15E, 32); // want_extra_isize
    r[0x175] = 1; // checksum type: crc32c
    let seed = crc32c_le(!0, &opts.uuid);

    // ---- where the journal goes: data blocks right after group 0's metadata,
    // continuing in the following groups (one extent per run).
    let jlen = journal_blocks(l.blocks); // at least 1024, the jbd2 minimum
    let mut extents: Vec<(u32, u64, u16)> = Vec::new();
    let mut used_in_group = vec![0u64; l.groups as usize]; // data blocks taken
    // Root and lost+found directory blocks come first in group 0.
    let (_, _, _, data0) = l.meta(&sb, 0);
    let root_blk = data0;
    let lf_blk = data0 + 1;
    used_in_group[0] = 2;
    let mut left = jlen;
    let mut logical = 0u32;
    for g in 0..l.groups {
        if left == 0 {
            break;
        }
        let (_, _, _, data) = l.meta(&sb, g);
        let start = data + used_in_group[g as usize];
        let end = l.group_start(g) + l.group_len(g);
        let mut s = start;
        while left > 0 && s < end {
            let n = (end - s).min(left).min(32_768);
            if extents.len() == 4 {
                return Err(Error::NoSpace);
            }
            extents.push((logical, s, n as u16));
            logical += n as u32;
            left -= n;
            s += n;
            used_in_group[g as usize] += n;
        }
    }
    if left != 0 {
        return Err(Error::NoSpace);
    }

    // ---- group descriptors and bitmaps
    let mut gdt = vec![0u8; l.gdt_blocks as usize * BS];
    let mut free_blocks_total = 0u64;
    for g in 0..l.groups {
        let (bb, ib, it, data) = l.meta(&sb, g);
        let start = l.group_start(g);
        let len = l.group_len(g);
        let used = (data - start) + used_in_group[g as usize];
        let mut bbm = vec![0u8; BS];
        for i in 0..used as usize {
            set_bit(&mut bbm, i);
        }
        for i in len as usize..BS * 8 {
            set_bit(&mut bbm, i);
        }
        let mut ibm = vec![0u8; BS];
        let used_inodes = if g == 0 { FIRST_INO } else { 0 };
        for i in 0..used_inodes as usize {
            set_bit(&mut ibm, i);
        }
        for i in l.ipg as usize..BS * 8 {
            set_bit(&mut ibm, i);
        }
        write_block(dev, bb, &bbm)?;
        write_block(dev, ib, &ibm)?;
        let free = len - used;
        free_blocks_total += free;
        let mut gd = GroupDesc::new(&[0u8; DESC]);
        set_le32(&mut gd.raw, 0x0, bb as u32);
        set_le32(&mut gd.raw, 0x4, ib as u32);
        set_le32(&mut gd.raw, 0x8, it as u32);
        gd.set_free_blocks(free as u32);
        gd.set_free_inodes(l.ipg - used_inodes);
        gd.set_used_dirs(if g == 0 { 2 } else { 0 });
        gd.set_flags(if g == 0 { 0 } else { BG_INODE_UNINIT_FLAG });
        gd.set_itable_unused(l.ipg - used_inodes);
        gd.set_block_bitmap_csum(crc32c_le(seed, &bbm[..(BPG / 8) as usize]));
        gd.set_inode_bitmap_csum(crc32c_le(seed, &ibm[..l.ipg as usize / 8]));
        gd.update_checksum(&sb, g);
        gdt[g as usize * DESC..(g as usize + 1) * DESC].copy_from_slice(&gd.raw);
    }
    set_le32(&mut sb.raw, 0x0C, free_blocks_total as u32);
    set_le32(&mut sb.raw, 0x10, (inodes - FIRST_INO as u64) as u32);

    // ---- inodes 1..=16 of group 0 (the first inode table block)
    let (_, _, it0, _) = l.meta(&sb, 0);
    let mut itb = vec![0u8; BS];
    let mut put = |ino: u32, mut rec: Vec<u8>| {
        inode_checksum(seed, ino, &mut rec);
        let off = (ino as usize - 1) * INODE_SIZE;
        itb[off..off + INODE_SIZE].copy_from_slice(&rec);
    };
    put(ROOT_INO, new_inode(S_IFDIR | 0o755, 3, opts.time, 1, &[(0, root_blk, 1)]));
    put(LOST_FOUND_INO, new_inode(S_IFDIR | 0o700, 2, opts.time, 1, &[(0, lf_blk, 1)]));
    let jrec = new_inode(S_IFREG | 0o600, 1, opts.time, jlen, &extents);
    // Copy of the journal inode's block map in the superblock.
    for i in 0..15 {
        let v = le32(&jrec, 0x28 + i * 4);
        set_le32(&mut sb.raw, 0x10C + i * 4, v);
    }
    set_le32(&mut sb.raw, 0x10C + 15 * 4, le32(&jrec, 0x6C));
    set_le32(&mut sb.raw, 0x10C + 16 * 4, le32(&jrec, 0x4));
    put(JOURNAL_INO, jrec);
    write_block(dev, it0, &itb)?;

    // ---- directories
    write_block(dev, root_blk, &dir_block(seed, ROOT_INO, &[(ROOT_INO, b"."), (ROOT_INO, b".."), (LOST_FOUND_INO, b"lost+found")]))?;
    write_block(dev, lf_blk, &dir_block(seed, LOST_FOUND_INO, &[(LOST_FOUND_INO, b"."), (ROOT_INO, b"..")]))?;

    // ---- journal superblock (jbd2, big endian); the log is empty
    let mut j = vec![0u8; BS];
    set_be32(&mut j, 0x0, 0xC03B_3998);
    set_be32(&mut j, 0x4, 4); // superblock v2
    set_be32(&mut j, 0xC, BS as u32);
    set_be32(&mut j, 0x10, jlen as u32);
    set_be32(&mut j, 0x14, 1); // first log block
    set_be32(&mut j, 0x18, 1); // sequence
    j[0x30..0x40].copy_from_slice(&opts.uuid);
    set_be32(&mut j, 0x40, 1); // users
    j[0x100..0x110].copy_from_slice(&opts.uuid);
    write_block(dev, extents[0].1, &j)?;

    // ---- superblock and descriptor copies (primary last)
    for g in (0..l.groups).rev() {
        if !group_has_super(&sb, g) {
            continue;
        }
        let start = l.group_start(g);
        let mut copy = sb.clone();
        copy.set_block_group_nr(g as u16);
        copy.update_checksum();
        write_block(dev, start + 1, &gdt)?;
        // The primary superblock is at byte 1024 of the volume; with 4 KiB
        // blocks a backup starts its group's first block.
        let mut b0 = vec![0u8; BS];
        let at = if g == 0 { 1024 } else { 0 };
        b0[at..at + 1024].copy_from_slice(&copy.raw);
        if g == 0 {
            dev.flush().map_err(|_| Error::Io)?;
        }
        write_block(dev, start, &b0)?;
    }
    dev.flush().map_err(|_| Error::Io)?;
    Ok(())
}
