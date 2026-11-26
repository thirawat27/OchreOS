//! Directories: entry parsing, lookup, insertion (growing the directory),
//! removal, and the conversion of htree-indexed directories to linear ones
//! before they are modified.
//!
//! Lookups scan every block linearly. That also works for `dir_index`
//! directories: the htree root block looks like a block holding `.` and a
//! `..` entry that spans the index data, and interior index blocks look
//! like a block holding one empty entry.

use alloc::vec::Vec;

use crate::bytes::*;
use crate::cache::Kind;
use crate::crc::crc32c_le;
use crate::extent::Map;
use crate::fs::Ext4Fs;
use crate::inode::{FL_INDEX, Inode, S_IFDIR, S_IFLNK, S_IFMT, S_IFREG};
use crate::{BlockDev, Error};

/// File type codes stored in directory entries (`filetype` feature).
pub const FT_REG: u8 = 1;
pub const FT_DIR: u8 = 2;
pub const FT_TAIL: u8 = 0xDE;

/// Directory entry file type for an inode mode.
pub fn ftype_of_mode(mode: u16) -> u8 {
    match mode & S_IFMT {
        S_IFREG => FT_REG,
        S_IFDIR => FT_DIR,
        0o020000 => 3,
        0o060000 => 4,
        0o010000 => 5,
        0o140000 => 6,
        S_IFLNK => 7,
        _ => 0,
    }
}

/// Space an entry with a name of `n` bytes needs.
fn entry_size(n: usize) -> usize {
    (8 + n + 3) & !3
}

/// A parsed directory entry inside a block.
#[derive(Clone, Copy, Debug)]
struct Raw {
    off: usize,
    ino: u32,
    rec_len: usize,
    name_len: usize,
    ftype: u8,
}

impl<D: BlockDev> Ext4Fs<D> {
    pub(crate) fn tail_size(&self) -> usize {
        if self.sb.metadata_csum() { 12 } else { 0 }
    }

    pub(crate) fn rec_len_from_disk(&self, v: u16) -> usize {
        if self.bs >= 65536 && (v == 0 || v == 65535) { self.bs } else { v as usize }
    }

    pub(crate) fn rec_len_to_disk(&self, len: usize) -> u16 {
        if len >= 65536 { 65535 } else { len as u16 }
    }

    /// Parse the entries of one directory block (the checksum tail is not
    /// returned).
    fn parse_block(&self, b: &[u8]) -> Result<Vec<Raw>, Error> {
        let mut v = Vec::new();
        let mut off = 0;
        let bs = self.bs;
        while off < bs {
            if off + 8 > bs {
                return Err(Error::Corrupt);
            }
            let ino = le32(b, off);
            let rec_len = self.rec_len_from_disk(le16(b, off + 4));
            let name_len = b[off + 6] as usize;
            let ftype = b[off + 7];
            if rec_len < 8 || !rec_len.is_multiple_of(4) || off + rec_len > bs || (ino != 0 && 8 + name_len > rec_len) {
                return Err(Error::Corrupt);
            }
            let is_tail = ino == 0 && rec_len == 12 && name_len == 0 && ftype == FT_TAIL && off + 12 == bs;
            if !is_tail {
                v.push(Raw { off, ino, rec_len, name_len, ftype });
            }
            off += rec_len;
        }
        Ok(v)
    }

    /// Physical blocks of a directory, in logical order (holes skipped).
    fn dir_block_list(&mut self, dir: &Inode) -> Result<Vec<(u32, u64)>, Error> {
        let n = dir.size().div_ceil(self.bs as u64);
        // No sane directory has millions of blocks; refuse instead of
        // building a huge block list from a corrupt size.
        if n > 1 << 22 {
            return Err(Error::Corrupt);
        }
        let mut out = Vec::new();
        let mut l = 0u32;
        while (l as u64) < n {
            match self.map_block(dir, l)? {
                Map::Mapped { pblk, len, .. } => {
                    let k = (len as u64).min(n - l as u64) as u32;
                    for i in 0..k {
                        out.push((l + i, pblk + i as u64));
                    }
                    l += k;
                }
                Map::Hole { len } => l = l.saturating_add(len.max(1)),
            }
        }
        Ok(out)
    }

    fn read_block_vec(&mut self, blk: u64) -> Result<Vec<u8>, Error> {
        if blk >= self.sb.blocks_count() {
            return Err(Error::Corrupt);
        }
        Ok(self.cache.get(&self.dev, blk)?.to_vec())
    }

    /// Write a directory block, setting its checksum tail.
    pub(crate) fn write_dir_block(&mut self, dir: &Inode, blk: u64, b: &mut [u8]) -> Result<(), Error> {
        if self.sb.metadata_csum() {
            let bs = self.bs;
            let t = bs - 12;
            set_le32(b, t, 0);
            set_le16(b, t + 4, 12);
            b[t + 6] = 0;
            b[t + 7] = FT_TAIL;
            let c = crc32c_le(dir.csum_seed(self.csum_seed), &b[..t]);
            set_le32(b, t + 8, c);
        }
        self.cache.get_new(&self.dev, blk, Kind::Meta)?.copy_from_slice(b);
        Ok(())
    }

    /// Make sure a block read for modification has room for the checksum
    /// tail (blocks written before `metadata_csum` was enabled may not).
    fn ensure_tail(&self, b: &mut [u8], ents: &[Raw]) -> Result<(), Error> {
        let ts = self.tail_size();
        if ts == 0 {
            return Ok(());
        }
        let Some(last) = ents.last() else { return Err(Error::Corrupt) };
        if last.off + last.rec_len <= self.bs - ts {
            return Ok(());
        }
        let used = if last.ino == 0 { 8 } else { entry_size(last.name_len) };
        if last.rec_len < used + ts {
            return Err(Error::NoSpace);
        }
        let nl = self.rec_len_to_disk(last.rec_len - ts);
        set_le16(b, last.off + 4, nl);
        Ok(())
    }

    /// Find `name` in a directory: `(inode, file type)`.
    pub(crate) fn dir_lookup(&mut self, dir: &Inode, name: &[u8]) -> Result<Option<(u32, u8)>, Error> {
        for (_, blk) in self.dir_block_list(dir)? {
            let b = self.read_block_vec(blk)?;
            for e in self.parse_block(&b)? {
                if e.ino != 0 && e.name_len == name.len() && &b[e.off + 8..e.off + 8 + e.name_len] == name {
                    return Ok(Some((e.ino, e.ftype)));
                }
            }
        }
        Ok(None)
    }

    /// All entries (including `.` and `..`): `(name, inode, file type)`.
    pub(crate) fn dir_entries(&mut self, dir: &Inode) -> Result<Vec<(Vec<u8>, u32, u8)>, Error> {
        let mut out = Vec::new();
        for (_, blk) in self.dir_block_list(dir)? {
            let b = self.read_block_vec(blk)?;
            for e in self.parse_block(&b)? {
                if e.ino != 0 {
                    out.push((b[e.off + 8..e.off + 8 + e.name_len].to_vec(), e.ino, e.ftype));
                }
            }
        }
        Ok(out)
    }

    /// Whether the directory holds nothing but `.` and `..`.
    pub(crate) fn dir_is_empty(&mut self, dir: &Inode) -> Result<bool, Error> {
        Ok(self.dir_entries(dir)?.iter().all(|(n, _, _)| n == b"." || n == b".."))
    }

    /// Turn an htree-indexed directory into a plain linear one: the index
    /// root becomes a block holding `.` and `..`, interior index blocks
    /// become empty leaf blocks, and the index flag is cleared.
    pub(crate) fn dir_unindex(&mut self, dir: &mut Inode) -> Result<(), Error> {
        if dir.flags() & FL_INDEX == 0 {
            return Ok(());
        }
        let ts = self.tail_size();
        let bs = self.bs;
        for (l, blk) in self.dir_block_list(dir)? {
            let mut b = self.read_block_vec(blk)?;
            if l == 0 {
                // '.' (12 bytes) then '..'
                if le32(&b, 0) == 0 || self.rec_len_from_disk(le16(&b, 4)) != 12 || le32(&b, 12) == 0 {
                    return Err(Error::Corrupt);
                }
                let dl = self.rec_len_to_disk(bs - ts - 12);
                set_le16(&mut b, 16, dl);
                b[24..].fill(0);
                self.write_dir_block(dir, blk, &mut b)?;
            } else if le32(&b, 0) == 0 && self.rec_len_from_disk(le16(&b, 4)) == bs {
                b.fill(0);
                let rl = self.rec_len_to_disk(bs - ts);
                set_le16(&mut b, 4, rl);
                self.write_dir_block(dir, blk, &mut b)?;
            }
        }
        let f = dir.flags() & !FL_INDEX;
        dir.set_flags(f);
        Ok(())
    }

    fn put_entry(&self, b: &mut [u8], off: usize, rec_len: usize, ino: u32, name: &[u8], ftype: u8) {
        set_le32(b, off, ino);
        let rl = self.rec_len_to_disk(rec_len);
        set_le16(b, off + 4, rl);
        b[off + 6] = name.len() as u8;
        b[off + 7] = if self.sb.has_incompat(crate::sb::INCOMPAT_FILETYPE) { ftype } else { 0 };
        b[off + 8..off + 8 + name.len()].copy_from_slice(name);
        let pad_end = off + entry_size(name.len()).min(rec_len);
        b[off + 8 + name.len()..pad_end].fill(0);
    }

    /// Add an entry (the name must not exist). May grow the directory;
    /// the caller writes the directory inode afterwards.
    pub(crate) fn dir_add(&mut self, dir: &mut Inode, name: &[u8], ino: u32, ftype: u8) -> Result<(), Error> {
        self.dir_unindex(dir)?;
        let need = entry_size(name.len());
        let ts = self.tail_size();
        let blocks = self.dir_block_list(dir)?;
        for &(_, blk) in &blocks {
            let mut b = self.read_block_vec(blk)?;
            let ents = self.parse_block(&b)?;
            for e in &ents {
                let used = if e.ino == 0 { 0 } else { entry_size(e.name_len) };
                // Never place an entry into the space reserved for the tail.
                let avail_end = (e.off + e.rec_len).min(self.bs - ts);
                if avail_end < e.off + used + need {
                    continue;
                }
                self.ensure_tail(&mut b, &ents)?;
                let ents = self.parse_block(&b)?;
                let e = *ents.iter().find(|x| x.off == e.off).ok_or(Error::Corrupt)?;
                if e.ino == 0 {
                    self.put_entry(&mut b, e.off, e.rec_len, ino, name, ftype);
                } else {
                    let rl = self.rec_len_to_disk(used);
                    set_le16(&mut b, e.off + 4, rl);
                    self.put_entry(&mut b, e.off + used, e.rec_len - used, ino, name, ftype);
                }
                return self.write_dir_block(dir, blk, &mut b);
            }
        }
        // Grow by one block.
        let size = dir.size();
        let lblk = size.div_ceil(self.bs as u64);
        if lblk >= u32::MAX as u64 {
            return Err(Error::NoSpace);
        }
        let goal = blocks.last().map(|&(_, p)| p + 1).unwrap_or_else(|| self.inode_goal(dir.ino));
        let nb = self.alloc_block(goal)?;
        if let Err(e) = self.extent_insert(dir, lblk as u32, nb, 1) {
            let _ = self.free_blocks(nb, 1);
            return Err(e);
        }
        self.add_inode_blocks(dir, 1);
        let mut b = alloc::vec![0u8; self.bs];
        self.put_entry(&mut b, 0, self.bs - ts, ino, name, ftype);
        self.write_dir_block(dir, nb, &mut b)?;
        dir.set_size((lblk + 1) * self.bs as u64);
        Ok(())
    }

    /// Remove the entry `name`; returns its inode number.
    pub(crate) fn dir_remove(&mut self, dir: &mut Inode, name: &[u8]) -> Result<u32, Error> {
        self.dir_unindex(dir)?;
        for (_, blk) in self.dir_block_list(dir)? {
            let mut b = self.read_block_vec(blk)?;
            let ents = self.parse_block(&b)?;
            for (i, e) in ents.iter().enumerate() {
                if e.ino == 0 || e.name_len != name.len() || &b[e.off + 8..e.off + 8 + e.name_len] != name {
                    continue;
                }
                if i > 0 && ents[i - 1].off + ents[i - 1].rec_len == e.off {
                    let p = ents[i - 1];
                    let rl = self.rec_len_to_disk(p.rec_len + e.rec_len);
                    set_le16(&mut b, p.off + 4, rl);
                    b[e.off..e.off + 8].fill(0);
                } else {
                    set_le32(&mut b, e.off, 0);
                }
                let after = self.parse_block(&b)?;
                self.ensure_tail(&mut b, &after)?;
                self.write_dir_block(dir, blk, &mut b)?;
                return Ok(e.ino);
            }
        }
        Err(Error::NotFound)
    }

    /// Point the existing entry `name` at another inode.
    pub(crate) fn dir_set_entry(&mut self, dir: &mut Inode, name: &[u8], ino: u32, ftype: u8) -> Result<(), Error> {
        self.dir_unindex(dir)?;
        let ft = self.sb.has_incompat(crate::sb::INCOMPAT_FILETYPE);
        for (_, blk) in self.dir_block_list(dir)? {
            let mut b = self.read_block_vec(blk)?;
            let ents = self.parse_block(&b)?;
            for e in &ents {
                if e.ino != 0 && e.name_len == name.len() && &b[e.off + 8..e.off + 8 + e.name_len] == name {
                    set_le32(&mut b, e.off, ino);
                    b[e.off + 7] = if ft { ftype } else { 0 };
                    self.ensure_tail(&mut b, &ents)?;
                    return self.write_dir_block(dir, blk, &mut b);
                }
            }
        }
        Err(Error::NotFound)
    }

    /// Initialise a new directory's first block with `.` and `..`.
    pub(crate) fn dir_init(&mut self, dir: &mut Inode, parent: u32) -> Result<(), Error> {
        let goal = self.inode_goal(dir.ino);
        let nb = self.alloc_block(goal)?;
        if let Err(e) = self.extent_insert(dir, 0, nb, 1) {
            let _ = self.free_blocks(nb, 1);
            return Err(e);
        }
        self.add_inode_blocks(dir, 1);
        let ts = self.tail_size();
        let mut b = alloc::vec![0u8; self.bs];
        self.put_entry(&mut b, 0, 12, dir.ino, b".", FT_DIR);
        self.put_entry(&mut b, 12, self.bs - ts - 12, parent, b"..", FT_DIR);
        self.write_dir_block(dir, nb, &mut b)?;
        dir.set_size(self.bs as u64);
        Ok(())
    }

    /// Inode number stored in a directory's `..` entry.
    pub(crate) fn dir_parent(&mut self, dir: &Inode) -> Result<u32, Error> {
        self.dir_lookup(dir, b"..")?.map(|(i, _)| i).ok_or(Error::Corrupt)
    }
}
