//! Logical to physical block mapping: extent trees (any depth, with leaf and
//! index splitting and tree growth) and, for reading and freeing only, the
//! classic ext2/3 indirect block maps.

use alloc::vec::Vec;

use crate::bytes::*;
use crate::cache::Kind;
use crate::crc::crc32c_le;
use crate::fs::Ext4Fs;
use crate::inode::Inode;
use crate::{BlockDev, Error};

const EXT_MAGIC: u16 = 0xF30A;
/// Longest initialised extent.
pub const MAX_INIT_LEN: u32 = 32768;
/// Deepest tree accepted when reading.
const MAX_DEPTH: u16 = 5;

/// Result of mapping one logical block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Map {
    /// `len` blocks starting at the requested one are stored contiguously
    /// at `pblk`. Unwritten extents read as zeros.
    Mapped { pblk: u64, len: u32, unwritten: bool },
    /// `len` blocks starting at the requested one are not allocated
    /// (`u32::MAX`: up to the end of the address space).
    Hole { len: u32 },
}

/// An extent (leaf) or index entry.
#[derive(Debug, Clone, Copy)]
struct Ent {
    lblk: u32,
    /// Raw `ee_len` (leaf only; > 32768 means unwritten).
    raw_len: u16,
    /// Physical start (leaf) or child block (index).
    pblk: u64,
}

impl Ent {
    fn len(&self) -> u32 {
        let l = self.raw_len as u32;
        if l > MAX_INIT_LEN { l - MAX_INIT_LEN } else { l }
    }
    fn unwritten(&self) -> bool {
        self.raw_len as u32 > MAX_INIT_LEN
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Loc {
    Root,
    Block(u64),
}

struct NodeBuf {
    depth: u16,
    max: u16,
    ents: Vec<Ent>,
}

fn parse_node(b: &[u8]) -> Result<NodeBuf, Error> {
    if le16(b, 0) != EXT_MAGIC {
        return Err(Error::Corrupt);
    }
    let entries = le16(b, 2);
    let max = le16(b, 4);
    let depth = le16(b, 6);
    if entries > max || 12 + max as usize * 12 > b.len() || depth > MAX_DEPTH {
        return Err(Error::Corrupt);
    }
    let mut ents = Vec::with_capacity(entries as usize + 1);
    for i in 0..entries as usize {
        let o = 12 + i * 12;
        let e = if depth == 0 {
            Ent { lblk: le32(b, o), raw_len: le16(b, o + 4), pblk: le32(b, o + 8) as u64 | (le16(b, o + 6) as u64) << 32 }
        } else {
            Ent { lblk: le32(b, o), raw_len: 0, pblk: le32(b, o + 4) as u64 | (le16(b, o + 8) as u64) << 32 }
        };
        ents.push(e);
    }
    Ok(NodeBuf { depth, max, ents })
}

fn encode_node(n: &NodeBuf, b: &mut [u8]) {
    b.fill(0);
    set_le16(b, 0, EXT_MAGIC);
    set_le16(b, 2, n.ents.len() as u16);
    set_le16(b, 4, n.max);
    set_le16(b, 6, n.depth);
    for (i, e) in n.ents.iter().enumerate() {
        let o = 12 + i * 12;
        set_le32(b, o, e.lblk);
        if n.depth == 0 {
            set_le16(b, o + 4, e.raw_len);
            set_le16(b, o + 6, (e.pblk >> 32) as u16);
            set_le32(b, o + 8, e.pblk as u32);
        } else {
            set_le32(b, o + 4, e.pblk as u32);
            set_le16(b, o + 8, (e.pblk >> 32) as u16);
        }
    }
}

/// Initialise an empty extent root in an inode's `i_block`.
pub fn init_root(ind: &mut Inode) {
    let n = NodeBuf { depth: 0, max: 4, ents: Vec::new() };
    encode_node(&n, ind.i_block_mut());
}

struct InsRes {
    first: u32,
    split: Option<Ent>,
}

impl<D: BlockDev> Ext4Fs<D> {
    fn block_node_max(&self) -> u16 {
        ((self.bs - 12) / 12) as u16
    }

    fn load_node(&mut self, ind: &Inode, loc: Loc, want_depth: Option<u16>) -> Result<NodeBuf, Error> {
        let n = match loc {
            Loc::Root => parse_node(ind.i_block())?,
            Loc::Block(b) => {
                if b < self.sb.first_data_block() as u64 || b >= self.sb.blocks_count() {
                    return Err(Error::Corrupt);
                }
                let max = self.block_node_max();
                let n = parse_node(self.cache.get(&self.dev, b)?)?;
                if n.max > max {
                    return Err(Error::Corrupt);
                }
                n
            }
        };
        if want_depth.is_some_and(|d| d != n.depth) {
            return Err(Error::Corrupt);
        }
        Ok(n)
    }

    fn store_node(&mut self, ind: &mut Inode, loc: Loc, n: &NodeBuf) -> Result<(), Error> {
        match loc {
            Loc::Root => {
                encode_node(n, ind.i_block_mut());
                Ok(())
            }
            Loc::Block(b) => {
                let csum = self.sb.metadata_csum().then(|| ind.csum_seed(self.csum_seed));
                let buf = self.cache.get_new(&self.dev, b, Kind::Meta)?;
                encode_node(n, buf);
                if let Some(seed) = csum {
                    let t = 12 + n.max as usize * 12;
                    let c = crc32c_le(seed, &buf[..t]);
                    set_le32(buf, t, c);
                }
                Ok(())
            }
        }
    }

    pub(crate) fn add_inode_blocks(&mut self, ind: &mut Inode, blocks: i64) {
        let huge = self.sb.has_ro_compat(crate::sb::RO_COMPAT_HUGE_FILE);
        let cur = ind.blocks512(self.bs, huge) as i64;
        let v = (cur + blocks * (self.bs as i64 / 512)).max(0) as u64;
        ind.set_blocks512(v, self.bs, huge);
    }

    /// Map logical block `lblk` of a file.
    pub(crate) fn map_block(&mut self, ind: &Inode, lblk: u32) -> Result<Map, Error> {
        if !ind.has_extents() {
            return self.map_indirect(ind, lblk);
        }
        let mut node = self.load_node(ind, Loc::Root, None)?;
        let mut bound = u64::from(u32::MAX) + 1;
        loop {
            if node.depth == 0 {
                let pos = node.ents.partition_point(|e| e.lblk <= lblk);
                if pos > 0 {
                    let e = node.ents[pos - 1];
                    let off = lblk - e.lblk;
                    if off < e.len() {
                        return Ok(Map::Mapped { pblk: e.pblk + off as u64, len: e.len() - off, unwritten: e.unwritten() });
                    }
                }
                let next = node.ents.get(pos).map(|e| e.lblk as u64).unwrap_or(bound).min(bound);
                let len = next.saturating_sub(lblk as u64).min(u32::MAX as u64) as u32;
                return Ok(Map::Hole { len: len.max(1) });
            }
            if node.ents.is_empty() {
                return Ok(Map::Hole { len: (bound - lblk as u64).min(u32::MAX as u64) as u32 });
            }
            let pos = node.ents.partition_point(|e| e.lblk <= lblk);
            if pos == 0 {
                return Ok(Map::Hole { len: (node.ents[0].lblk - lblk).max(1) });
            }
            if let Some(n) = node.ents.get(pos) {
                bound = bound.min(n.lblk as u64);
            }
            let child = node.ents[pos - 1].pblk;
            node = self.load_node(ind, Loc::Block(child), Some(node.depth - 1))?;
        }
    }

    /// Map `len` blocks at `lblk` to `pblk` (the range must be unmapped).
    pub(crate) fn extent_insert(&mut self, ind: &mut Inode, lblk: u32, pblk: u64, len: u32) -> Result<(), Error> {
        let mut l = lblk;
        let mut p = pblk;
        let mut rem = len;
        while rem > 0 {
            let n = rem.min(MAX_INIT_LEN);
            let e = Ent { lblk: l, raw_len: n as u16, pblk: p };
            let root = self.load_node(ind, Loc::Root, None)?;
            self.insert_rec(ind, Loc::Root, root, e)?;
            l += n;
            p += n as u64;
            rem -= n;
        }
        Ok(())
    }

    fn insert_rec(&mut self, ind: &mut Inode, loc: Loc, mut node: NodeBuf, e: Ent) -> Result<InsRes, Error> {
        let pos;
        if node.depth == 0 {
            pos = node.ents.partition_point(|x| x.lblk < e.lblk);
            if pos > 0 {
                let p = &mut node.ents[pos - 1];
                if !p.unwritten()
                    && p.lblk as u64 + p.len() as u64 == e.lblk as u64
                    && p.pblk + p.len() as u64 == e.pblk
                    && p.len() + e.len() <= MAX_INIT_LEN
                {
                    p.raw_len = (p.len() + e.len()) as u16;
                    self.store_node(ind, loc, &node)?;
                    return Ok(InsRes { first: node.ents[0].lblk, split: None });
                }
            }
            if pos < node.ents.len() {
                let q = &mut node.ents[pos];
                if !q.unwritten()
                    && e.lblk as u64 + e.len() as u64 == q.lblk as u64
                    && e.pblk + e.len() as u64 == q.pblk
                    && q.len() + e.len() <= MAX_INIT_LEN
                {
                    q.raw_len = (q.len() + e.len()) as u16;
                    q.lblk = e.lblk;
                    q.pblk = e.pblk;
                    self.store_node(ind, loc, &node)?;
                    return Ok(InsRes { first: node.ents[0].lblk, split: None });
                }
            }
            node.ents.insert(pos, e);
        } else {
            if node.ents.is_empty() {
                return Err(Error::Corrupt);
            }
            let ci = node.ents.partition_point(|x| x.lblk <= e.lblk).saturating_sub(1);
            let child_blk = node.ents[ci].pblk;
            let child = self.load_node(ind, Loc::Block(child_blk), Some(node.depth - 1))?;
            let r = self.insert_rec(ind, Loc::Block(child_blk), child, e)?;
            node.ents[ci].lblk = r.first;
            match r.split {
                None => {
                    self.store_node(ind, loc, &node)?;
                    return Ok(InsRes { first: node.ents[0].lblk, split: None });
                }
                Some(s) => {
                    node.ents.insert(ci + 1, s);
                    pos = ci + 1;
                }
            }
        }
        if node.ents.len() <= node.max as usize {
            self.store_node(ind, loc, &node)?;
            return Ok(InsRes { first: node.ents[0].lblk, split: None });
        }
        // Overflow.
        let goal = e.pblk;
        let nb = self.alloc_block(goal)?;
        self.add_inode_blocks(ind, 1);
        let bmax = self.block_node_max();
        if loc == Loc::Root {
            // Grow the tree: move the root's entries into a new block.
            let child = NodeBuf { depth: node.depth, max: bmax, ents: core::mem::take(&mut node.ents) };
            self.store_node(ind, Loc::Block(nb), &child)?;
            let root = NodeBuf { depth: node.depth + 1, max: node.max, ents: alloc::vec![Ent { lblk: child.ents[0].lblk, raw_len: 0, pblk: nb }] };
            self.store_node(ind, Loc::Root, &root)?;
            return Ok(InsRes { first: root.ents[0].lblk, split: None });
        }
        // Split: appending moves only the new entry, otherwise split in half.
        let k = if pos == node.ents.len() - 1 { pos } else { node.ents.len() / 2 };
        let right = NodeBuf { depth: node.depth, max: bmax, ents: node.ents.split_off(k) };
        self.store_node(ind, Loc::Block(nb), &right)?;
        self.store_node(ind, loc, &node)?;
        Ok(InsRes { first: node.ents[0].lblk, split: Some(Ent { lblk: right.ents[0].lblk, raw_len: 0, pblk: nb }) })
    }

    /// Mark the extent containing `lblk` as written (initialised).
    pub(crate) fn extent_mark_written(&mut self, ind: &mut Inode, lblk: u32) -> Result<(), Error> {
        let mut loc = Loc::Root;
        let mut node = self.load_node(ind, loc, None)?;
        loop {
            let pos = node.ents.partition_point(|e| e.lblk <= lblk);
            if pos == 0 {
                return Err(Error::Corrupt);
            }
            if node.depth == 0 {
                let e = &mut node.ents[pos - 1];
                e.raw_len = e.len() as u16;
                return self.store_node(ind, loc, &node);
            }
            loc = Loc::Block(node.ents[pos - 1].pblk);
            node = self.load_node(ind, loc, Some(node.depth - 1))?;
        }
    }

    /// Every extent of the file as `(lblk, pblk, len, unwritten)`.
    pub(crate) fn extent_list(&mut self, ind: &Inode) -> Result<Vec<(u32, u64, u32, bool)>, Error> {
        let mut out = Vec::new();
        let root = self.load_node(ind, Loc::Root, None)?;
        self.list_rec(ind, root, &mut out, 0)?;
        Ok(out)
    }

    fn list_rec(&mut self, ind: &Inode, node: NodeBuf, out: &mut Vec<(u32, u64, u32, bool)>, guard: u32) -> Result<(), Error> {
        if guard > MAX_DEPTH as u32 {
            return Err(Error::Corrupt);
        }
        if node.depth == 0 {
            for e in node.ents {
                out.push((e.lblk, e.pblk, e.len(), e.unwritten()));
            }
            return Ok(());
        }
        for e in node.ents {
            let child = self.load_node(ind, Loc::Block(e.pblk), Some(node.depth - 1))?;
            self.list_rec(ind, child, out, guard + 1)?;
        }
        Ok(())
    }

    /// Free every block mapped at or after logical block `from` (extent
    /// files) and the tree blocks that become empty.
    pub(crate) fn extent_truncate(&mut self, ind: &mut Inode, from: u32) -> Result<(), Error> {
        let root = self.load_node(ind, Loc::Root, None)?;
        self.remove_rec(ind, Loc::Root, root, from)?;
        Ok(())
    }

    /// Returns whether the node became empty (non-root empty nodes are not
    /// stored; the caller frees them).
    fn remove_rec(&mut self, ind: &mut Inode, loc: Loc, mut node: NodeBuf, from: u32) -> Result<bool, Error> {
        let mut changed = false;
        if node.depth == 0 {
            while let Some(e) = node.ents.last_mut() {
                let end = e.lblk as u64 + e.len() as u64;
                if end <= from as u64 {
                    break;
                }
                changed = true;
                if e.lblk >= from {
                    let (p, l) = (e.pblk, e.len());
                    node.ents.pop();
                    self.free_blocks(p, l as u64)?;
                    self.add_inode_blocks(ind, -(l as i64));
                } else {
                    let keep = from - e.lblk;
                    let (p, l) = (e.pblk + keep as u64, e.len() - keep);
                    let uw = e.unwritten();
                    e.raw_len = (keep + if uw { MAX_INIT_LEN } else { 0 }) as u16;
                    self.free_blocks(p, l as u64)?;
                    self.add_inode_blocks(ind, -(l as i64));
                    break;
                }
            }
        } else {
            while let Some(&e) = node.ents.last() {
                let child = self.load_node(ind, Loc::Block(e.pblk), Some(node.depth - 1))?;
                let whole = e.lblk >= from;
                let empty = if whole {
                    self.free_subtree(ind, child)?;
                    true
                } else {
                    self.remove_rec(ind, Loc::Block(e.pblk), child, from)?
                };
                if empty {
                    changed = true;
                    node.ents.pop();
                    self.free_blocks(e.pblk, 1)?;
                    self.add_inode_blocks(ind, -1);
                }
                if !whole {
                    break;
                }
            }
        }
        if node.ents.is_empty() {
            if loc == Loc::Root {
                node.depth = 0;
                node.max = 4;
                self.store_node(ind, loc, &node)?;
                return Ok(true);
            }
            return Ok(true);
        }
        if changed {
            self.store_node(ind, loc, &node)?;
        }
        Ok(false)
    }

    fn free_subtree(&mut self, ind: &mut Inode, node: NodeBuf) -> Result<(), Error> {
        for e in node.ents {
            if node.depth == 0 {
                self.free_blocks(e.pblk, e.len() as u64)?;
                self.add_inode_blocks(ind, -(e.len() as i64));
            } else {
                let child = self.load_node(ind, Loc::Block(e.pblk), Some(node.depth - 1))?;
                self.free_subtree(ind, child)?;
                self.free_blocks(e.pblk, 1)?;
                self.add_inode_blocks(ind, -1);
            }
        }
        Ok(())
    }

    // ---- indirect block maps (ext2/3 files) ---------------------------------------

    fn indirect_entry(&mut self, blk: u64, idx: usize) -> Result<u64, Error> {
        if blk >= self.sb.blocks_count() {
            return Err(Error::Corrupt);
        }
        let b = self.cache.get(&self.dev, blk)?;
        Ok(le32(b, idx * 4) as u64)
    }

    fn map_indirect(&mut self, ind: &Inode, lblk: u32) -> Result<Map, Error> {
        let per = (self.bs / 4) as u64;
        let l = lblk as u64;
        let ib = ind.i_block();
        let ptr = |i: usize| le32(ib, i * 4) as u64;
        let (mut cur, path): (u64, Vec<usize>) = if l < 12 {
            (ptr(l as usize), Vec::new())
        } else if l < 12 + per {
            (ptr(12), alloc::vec![(l - 12) as usize])
        } else if l < 12 + per + per * per {
            let r = l - 12 - per;
            (ptr(13), alloc::vec![(r / per) as usize, (r % per) as usize])
        } else {
            let r = l - 12 - per - per * per;
            if r >= per * per * per {
                return Ok(Map::Hole { len: 1 });
            }
            (ptr(14), alloc::vec![(r / (per * per)) as usize, ((r / per) % per) as usize, (r % per) as usize])
        };
        for idx in path {
            if cur == 0 {
                break;
            }
            cur = self.indirect_entry(cur, idx)?;
        }
        if cur == 0 {
            Ok(Map::Hole { len: 1 })
        } else if cur >= self.sb.blocks_count() {
            Err(Error::Corrupt)
        } else {
            Ok(Map::Mapped { pblk: cur, len: 1, unwritten: false })
        }
    }

    /// Free all blocks of an indirect-mapped file.
    pub(crate) fn indirect_free_all(&mut self, ind: &mut Inode) -> Result<(), Error> {
        let ib = ind.i_block().to_vec();
        for i in 0..15 {
            let b = le32(&ib, i * 4) as u64;
            if b == 0 {
                continue;
            }
            let level = i.saturating_sub(11);
            self.free_indirect_rec(b, level as u32)?;
        }
        ind.i_block_mut().fill(0);
        let huge = self.sb.has_ro_compat(crate::sb::RO_COMPAT_HUGE_FILE);
        ind.set_blocks512(0, self.bs, huge);
        Ok(())
    }

    fn free_indirect_rec(&mut self, blk: u64, level: u32) -> Result<(), Error> {
        if blk >= self.sb.blocks_count() || level > 3 {
            return Err(Error::Corrupt);
        }
        if level > 0 {
            let ptrs: Vec<u64> = {
                let b = self.cache.get(&self.dev, blk)?;
                (0..self.bs / 4).map(|i| le32(b, i * 4) as u64).filter(|&p| p != 0).collect()
            };
            for p in ptrs {
                self.free_indirect_rec(p, level - 1)?;
            }
        }
        self.free_blocks(blk, 1)
    }
}
