//! The jbd2 journal: replay on mount and metadata transactions on commit.
//!
//! All jbd2 structures are big endian. The log lives in the blocks of the
//! journal inode (normally inode 8); block 0 of it is the journal
//! superblock.
//!
//! Writing: a commit writes every dirty metadata block as one transaction
//! (descriptor blocks with tags, the block copies, a commit block), makes it
//! durable, then writes the blocks to their home locations (checkpoint) and
//! marks the log empty again. File data is written before the transaction
//! (ordered mode). The superblock's `needs_recovery` flag is set while a
//! transaction may be live and cleared when the log is empty, so between
//! commits the volume is clean. Because each transaction is checkpointed
//! before the next begins, revoke records are never needed for our own
//! transactions (they are honoured when replaying other writers' logs).

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

use crate::bytes::*;
use crate::crc::crc32c_le;
use crate::fs::Ext4Fs;
use crate::sb::{INCOMPAT_RECOVER, Superblock};
use crate::{BlockDev, Error};

const JBD2_MAGIC: u32 = 0xC03B_3998;
const BT_DESCRIPTOR: u32 = 1;
const BT_COMMIT: u32 = 2;
const BT_SB_V1: u32 = 3;
const BT_SB_V2: u32 = 4;
const BT_REVOKE: u32 = 5;

const COMPAT_CHECKSUM: u32 = 0x1;
const INCOMPAT_REVOKE: u32 = 0x1;
const INCOMPAT_64BIT: u32 = 0x2;
const INCOMPAT_ASYNC_COMMIT: u32 = 0x4;
const INCOMPAT_CSUM_V2: u32 = 0x8;
const INCOMPAT_CSUM_V3: u32 = 0x10;
const INCOMPAT_FAST_COMMIT: u32 = 0x20;
const INCOMPAT_KNOWN: u32 =
    INCOMPAT_REVOKE | INCOMPAT_64BIT | INCOMPAT_ASYNC_COMMIT | INCOMPAT_CSUM_V2 | INCOMPAT_CSUM_V3 | INCOMPAT_FAST_COMMIT;

const FLAG_ESCAPE: u32 = 1;
const FLAG_SAME_UUID: u32 = 2;
const FLAG_LAST_TAG: u32 = 8;

const CSUM_TYPE_CRC32C: u8 = 4;

// Journal superblock offsets.
const JS_BLOCKSIZE: usize = 0xC;
const JS_MAXLEN: usize = 0x10;
const JS_FIRST: usize = 0x14;
const JS_SEQUENCE: usize = 0x18;
const JS_START: usize = 0x1C;
const JS_COMPAT: usize = 0x24;
const JS_INCOMPAT: usize = 0x28;
const JS_UUID: usize = 0x30;
const JS_CSUM_TYPE: usize = 0x50;
const JS_NUM_FC: usize = 0x54;
const JS_CHECKSUM: usize = 0xFC;

/// State of the journal of a mounted volume.
pub struct Journal {
    /// Journal inode extents: (logical, physical, length).
    map: Vec<(u32, u64, u32)>,
    /// Raw journal superblock (1024 bytes).
    jsb: Vec<u8>,
    /// First log block and end of the log area (exclusive).
    first: u32,
    end: u32,
    /// Set once the file system is mounted read-write (features updated
    /// lazily on the first commit).
    pub mounted: bool,
    features_set: bool,
}

impl Journal {
    fn incompat(&self) -> u32 {
        be32(&self.jsb, JS_INCOMPAT)
    }
    fn csum_version(&self) -> u8 {
        let f = self.incompat();
        if f & INCOMPAT_CSUM_V3 != 0 {
            3
        } else if f & INCOMPAT_CSUM_V2 != 0 {
            2
        } else {
            0
        }
    }
    fn is64(&self) -> bool {
        self.incompat() & INCOMPAT_64BIT != 0
    }
    fn tag_bytes(&self) -> usize {
        if self.csum_version() == 3 {
            return 16;
        }
        let mut sz = 12;
        if self.csum_version() == 2 {
            sz += 2;
        }
        if self.is64() { sz } else { sz - 4 }
    }
    fn tail_bytes(&self) -> usize {
        if self.csum_version() != 0 { 4 } else { 0 }
    }
    fn seed(&self) -> u32 {
        crc32c_le(!0, &self.jsb[JS_UUID..JS_UUID + 16])
    }
    fn pblk(&self, j: u32) -> Option<u64> {
        let i = self.map.partition_point(|e| e.0 <= j);
        let (l, p, n) = *self.map.get(i.checked_sub(1)?)?;
        if j - l < n { Some(p + (j - l) as u64) } else { None }
    }
    fn next(&self, j: u32) -> u32 {
        if j + 1 >= self.end { self.first } else { j + 1 }
    }
    fn update_checksum(&mut self) {
        if self.csum_version() != 0 {
            self.jsb[JS_CSUM_TYPE] = CSUM_TYPE_CRC32C;
            set_be32(&mut self.jsb, JS_CHECKSUM, 0);
            let c = crc32c_le(!0, &self.jsb);
            set_be32(&mut self.jsb, JS_CHECKSUM, c);
        }
    }
    fn checksum_ok(&self) -> bool {
        if self.csum_version() == 0 {
            return true;
        }
        let mut j = self.jsb.clone();
        set_be32(&mut j, JS_CHECKSUM, 0);
        crc32c_le(!0, &j) == be32(&self.jsb, JS_CHECKSUM)
    }
    /// Largest number of metadata blocks one transaction can carry.
    pub fn max_transaction_blocks(&self) -> usize {
        let len = (self.end - self.first) as usize;
        len.saturating_sub(len / 16 + 4)
    }

    /// Verify a descriptor/revoke block tail checksum.
    fn block_tail_ok(&self, b: &[u8]) -> bool {
        if self.csum_version() == 0 {
            return true;
        }
        let t = b.len() - 4;
        let mut c = b.to_vec();
        set_be32(&mut c, t, 0);
        crc32c_le(self.seed(), &c) == be32(b, t)
    }

    fn commit_ok(&self, b: &[u8]) -> bool {
        if self.csum_version() == 0 {
            return true;
        }
        let mut c = b.to_vec();
        set_be32(&mut c, 16, 0);
        crc32c_le(self.seed(), &c) == be32(b, 16)
    }

    fn data_csum(&self, seq: u32, data: &[u8]) -> u32 {
        let c = crc32c_le(self.seed(), &seq.to_be_bytes());
        crc32c_le(c, data)
    }
}

/// A tag parsed from a descriptor block.
struct Tag {
    target: u64,
    flags: u32,
    csum: u32,
}

impl<D: BlockDev> Ext4Fs<D> {
    fn jread(&mut self, j: u32) -> Result<Vec<u8>, Error> {
        let jr = self.journal.as_ref().ok_or(Error::Corrupt)?;
        let p = jr.pblk(j).ok_or(Error::Corrupt)?;
        let mut b = vec![0u8; self.bs];
        self.cache.dev_read(&self.dev, p, &mut b)?;
        Ok(b)
    }

    fn jwrite(&mut self, j: u32, b: &[u8]) -> Result<(), Error> {
        let jr = self.journal.as_ref().ok_or(Error::Corrupt)?;
        let p = jr.pblk(j).ok_or(Error::Corrupt)?;
        self.cache.dev_write(&self.dev, p, b)
    }

    fn write_jsb(&mut self) -> Result<(), Error> {
        let j = self.journal.as_mut().ok_or(Error::Corrupt)?;
        j.update_checksum();
        let mut b = self.jread(0)?;
        let j = self.journal.as_ref().ok_or(Error::Corrupt)?;
        b[..1024].copy_from_slice(&j.jsb);
        self.jwrite(0, &b)
    }

    /// Load the journal inode's block map and the journal superblock.
    pub(crate) fn journal_open(&mut self) -> Result<(), Error> {
        let ino = self.sb.journal_inum();
        let ind = self.read_inode(ino)?;
        let nblocks = ind.size() / self.bs as u64;
        if nblocks < 4 || nblocks > u32::MAX as u64 {
            return Err(Error::Corrupt);
        }
        let mut map: Vec<(u32, u64, u32)> = Vec::new();
        if ind.has_extents() {
            for (l, p, n, _) in self.extent_list(&ind)? {
                map.push((l, p, n));
            }
        } else {
            for l in 0..nblocks as u32 {
                if let crate::extent::Map::Mapped { pblk, .. } = self.map_block(&ind, l)? {
                    match map.last_mut() {
                        Some(e) if e.0 + e.2 == l && e.1 + e.2 as u64 == pblk => e.2 += 1,
                        _ => map.push((l, pblk, 1)),
                    }
                }
            }
        }
        for &(_, p, n) in &map {
            if p + n as u64 > self.sb.blocks_count() {
                return Err(Error::Corrupt);
            }
        }
        let mut j = Journal { map, jsb: vec![0; 1024], first: 1, end: 2, mounted: false, features_set: false };
        let p0 = j.pblk(0).ok_or(Error::Corrupt)?;
        let mut b = vec![0u8; self.bs];
        self.cache.dev_read(&self.dev, p0, &mut b)?;
        j.jsb.copy_from_slice(&b[..1024]);
        let bt = be32(&j.jsb, 4);
        if be32(&j.jsb, 0) != JBD2_MAGIC || (bt != BT_SB_V1 && bt != BT_SB_V2) {
            return Err(Error::Corrupt);
        }
        if be32(&j.jsb, JS_BLOCKSIZE) as usize != self.bs {
            return Err(Error::Unsupported);
        }
        if bt == BT_SB_V1 {
            // v1 superblocks have no feature fields.
            j.jsb[JS_COMPAT..JS_COMPAT + 12].fill(0);
        }
        if j.incompat() & !INCOMPAT_KNOWN != 0 || !j.checksum_ok() {
            return Err(Error::Unsupported);
        }
        let maxlen = be32(&j.jsb, JS_MAXLEN);
        let first = be32(&j.jsb, JS_FIRST);
        let fc = if j.incompat() & INCOMPAT_FAST_COMMIT != 0 { be32(&j.jsb, JS_NUM_FC).max(256) } else { 0 };
        let end = maxlen.saturating_sub(fc);
        if maxlen as u64 > nblocks || first == 0 || first + 4 > end {
            return Err(Error::Corrupt);
        }
        j.first = first;
        j.end = end;
        // Every log block must be mapped.
        for x in [first, end - 1] {
            j.pblk(x).ok_or(Error::Corrupt)?;
        }
        self.journal = Some(j);
        Ok(())
    }

    fn parse_tags(&self, j: &Journal, b: &[u8]) -> Vec<Tag> {
        let ts = j.tag_bytes();
        let end = self.bs - j.tail_bytes();
        let mut off = 12;
        let mut v = Vec::new();
        while off + ts <= end {
            let lo = be32(b, off) as u64;
            let (flags, hi, csum) = if j.csum_version() == 3 {
                (be32(b, off + 4), be32(b, off + 8), be32(b, off + 12))
            } else {
                let flags = u16::from_be_bytes([b[off + 6], b[off + 7]]) as u32;
                let csum = u16::from_be_bytes([b[off + 4], b[off + 5]]) as u32;
                (flags, if j.is64() { be32(b, off + 8) } else { 0 }, csum)
            };
            let hi = if j.is64() { hi as u64 } else { 0 };
            v.push(Tag { target: lo | hi << 32, flags, csum });
            off += ts;
            if flags & FLAG_SAME_UUID == 0 {
                off += 16;
            }
            if flags & FLAG_LAST_TAG != 0 {
                break;
            }
        }
        v
    }

    /// Replay a journal that needs recovery, then mark it empty and clear
    /// `needs_recovery`.
    pub(crate) fn journal_replay(&mut self) -> Result<(), Error> {
        let j = self.journal.as_ref().ok_or(Error::Corrupt)?;
        let start = be32(&j.jsb, JS_START);
        let mut seq = be32(&j.jsb, JS_SEQUENCE);
        let (first, end) = (j.first, j.end);
        let mut stats = crate::ReplayStats::default();
        if start != 0 {
            if start < first || start >= end {
                return Err(Error::Corrupt);
            }
            // Pass 1: find the committed transactions and their revokes.
            struct Txn {
                seq: u32,
                blocks: Vec<(u64, u32, u32, u32)>, // target, log block, flags, csum
            }
            let mut txns: Vec<Txn> = Vec::new();
            let mut revoked: BTreeMap<u64, u32> = BTreeMap::new();
            let mut cur = Txn { seq, blocks: Vec::new() };
            let mut cur_revokes: Vec<u64> = Vec::new();
            let mut pos = start;
            let mut steps = 0u64;
            let limit = (end - first) as u64 * 2;
            while steps < limit {
                let b = self.jread(pos)?;
                let j = self.journal.as_ref().ok_or(Error::Corrupt)?;
                if be32(&b, 0) != JBD2_MAGIC || be32(&b, 8) != seq {
                    break;
                }
                match be32(&b, 4) {
                    BT_DESCRIPTOR => {
                        if !j.block_tail_ok(&b) {
                            break;
                        }
                        let tags = self.parse_tags(j, &b);
                        let mut p = pos;
                        for t in tags {
                            p = j.next(p);
                            steps += 1;
                            cur.blocks.push((t.target, p, t.flags, t.csum));
                        }
                        pos = j.next(p);
                        steps += 1;
                    }
                    BT_COMMIT => {
                        if !j.commit_ok(&b) {
                            break;
                        }
                        for r in cur_revokes.drain(..) {
                            let e = revoked.entry(r).or_insert(seq);
                            if *e < seq {
                                *e = seq;
                            }
                        }
                        let done = core::mem::replace(&mut cur, Txn { seq: seq.wrapping_add(1), blocks: Vec::new() });
                        txns.push(done);
                        seq = seq.wrapping_add(1);
                        pos = j.next(pos);
                        steps += 1;
                    }
                    BT_REVOKE => {
                        if !j.block_tail_ok(&b) {
                            break;
                        }
                        let count = (be32(&b, 12) as usize).min(self.bs - j.tail_bytes());
                        let rs = if j.is64() { 8 } else { 4 };
                        let mut off = 16;
                        while off + rs <= count {
                            let r = if rs == 8 { (be32(&b, off) as u64) << 32 | be32(&b, off + 4) as u64 } else { be32(&b, off) as u64 };
                            cur_revokes.push(r);
                            off += rs;
                        }
                        pos = j.next(pos);
                        steps += 1;
                    }
                    _ => break,
                }
            }
            // Pass 2: write the blocks of committed transactions in order.
            for t in &txns {
                stats.transactions += 1;
                for &(target, lb, flags, csum) in &t.blocks {
                    if revoked.get(&target).is_some_and(|&rs| rs >= t.seq) {
                        stats.blocks_revoked += 1;
                        continue;
                    }
                    if target >= self.sb.blocks_count() {
                        continue;
                    }
                    let mut data = self.jread(lb)?;
                    let j = self.journal.as_ref().ok_or(Error::Corrupt)?;
                    let ok = match j.csum_version() {
                        3 => j.data_csum(t.seq, &data) == csum,
                        2 => (j.data_csum(t.seq, &data) & 0xFFFF) == csum,
                        _ => true,
                    };
                    if !ok {
                        continue;
                    }
                    if flags & FLAG_ESCAPE != 0 {
                        set_be32(&mut data, 0, JBD2_MAGIC);
                    }
                    self.cache.dev_write(&self.dev, target, &data)?;
                    stats.blocks_replayed += 1;
                }
            }
            self.dev.flush().map_err(|_| Error::Io)?;
        }
        // Mark the log empty.
        let j = self.journal.as_mut().ok_or(Error::Corrupt)?;
        set_be32(&mut j.jsb, JS_START, 0);
        set_be32(&mut j.jsb, JS_SEQUENCE, seq);
        self.write_jsb()?;
        // The superblock itself may have been replayed: reload it.
        self.cache.clear();
        let mut raw = vec![0u8; 1024];
        self.dev.read(2, &mut raw).map_err(|_| Error::Io)?;
        let sb = Superblock::from_bytes(&raw);
        if sb.magic() != crate::sb::EXT4_MAGIC {
            return Err(Error::Corrupt);
        }
        self.sb = sb;
        let f = self.sb.feature_incompat() & !INCOMPAT_RECOVER;
        self.sb.set_feature_incompat(f);
        self.write_superblock_direct()?;
        self.dev.flush().map_err(|_| Error::Io)?;
        self.replay = stats;
        Ok(())
    }

    /// Set the journal features this writer uses: 64-bit block numbers on
    /// 64bit volumes and checksum v3 with `metadata_csum` (like Linux).
    fn journal_set_features(&mut self) -> Result<(), Error> {
        let is64 = self.sb.is_64bit();
        let csum = self.sb.metadata_csum();
        let j = self.journal.as_mut().ok_or(Error::Corrupt)?;
        if j.features_set {
            return Ok(());
        }
        j.features_set = true;
        let mut inc = j.incompat() & !(INCOMPAT_ASYNC_COMMIT | INCOMPAT_CSUM_V2);
        if is64 {
            inc |= INCOMPAT_64BIT;
        }
        if csum {
            inc |= INCOMPAT_CSUM_V3;
        }
        let compat = be32(&j.jsb, JS_COMPAT) & !COMPAT_CHECKSUM;
        if be32(&j.jsb, 4) == BT_SB_V1 {
            set_be32(&mut j.jsb, 4, BT_SB_V2);
        }
        set_be32(&mut j.jsb, JS_INCOMPAT, inc);
        set_be32(&mut j.jsb, JS_COMPAT, compat);
        if csum {
            j.jsb[JS_CSUM_TYPE] = CSUM_TYPE_CRC32C;
        }
        self.write_jsb()
    }

    /// Write `blocks` (dirty metadata, sorted) as journal transactions and
    /// checkpoint them. The in-memory superblock is staged with
    /// `needs_recovery` set; it is cleared on disk once the log is empty.
    pub(crate) fn journal_commit(&mut self, blocks: &[u64]) -> Result<(), Error> {
        self.journal_set_features()?;
        let (max, tag_bytes, tail, first) = {
            let j = self.journal.as_ref().ok_or(Error::Corrupt)?;
            (j.max_transaction_blocks().max(1), j.tag_bytes(), j.tail_bytes(), j.first)
        };
        let bs = self.bs;
        let space = bs - 12 - tail;
        for chunk in blocks.chunks(max) {
            let (seq, v3, csumv, seed_uuid) = {
                let j = self.journal.as_ref().ok_or(Error::Corrupt)?;
                let mut u = [0u8; 16];
                u.copy_from_slice(&j.jsb[JS_UUID..JS_UUID + 16]);
                (be32(&j.jsb, JS_SEQUENCE), j.csum_version() == 3, j.csum_version(), u)
            };
            let is64 = self.journal.as_ref().is_some_and(|j| j.is64());
            // Log layout: [desc, data...]+ commit, starting at `first`.
            let mut pos = first;
            let mut i = 0;
            while i < chunk.len() {
                let mut desc = vec![0u8; bs];
                set_be32(&mut desc, 0, JBD2_MAGIC);
                set_be32(&mut desc, 4, BT_DESCRIPTOR);
                set_be32(&mut desc, 8, seq);
                let desc_pos = pos;
                pos += 1;
                let mut off = 12;
                let mut first_tag = true;
                let mut last_tag_off = 0;
                let mut last_flags = 0u32;
                while i < chunk.len() {
                    let need = tag_bytes + if first_tag { 16 } else { 0 };
                    if off + need > 12 + space {
                        break;
                    }
                    let blk = chunk[i];
                    let mut data = self.cache.peek(blk).ok_or(Error::Corrupt)?.to_vec();
                    let mut flags = if first_tag { 0 } else { FLAG_SAME_UUID };
                    if be32(&data, 0) == JBD2_MAGIC {
                        set_be32(&mut data, 0, 0);
                        flags |= FLAG_ESCAPE;
                    }
                    let j = self.journal.as_ref().ok_or(Error::Corrupt)?;
                    let c = if csumv != 0 { j.data_csum(seq, &data) } else { 0 };
                    set_be32(&mut desc, off, blk as u32);
                    if v3 {
                        set_be32(&mut desc, off + 4, flags);
                        set_be32(&mut desc, off + 8, (blk >> 32) as u32);
                        set_be32(&mut desc, off + 12, c);
                    } else {
                        let mut o = off + 4;
                        if csumv == 2 {
                            desc[o..o + 2].copy_from_slice(&(c as u16).to_be_bytes());
                        }
                        o = off + 6;
                        desc[o..o + 2].copy_from_slice(&(flags as u16).to_be_bytes());
                        if is64 {
                            set_be32(&mut desc, off + 8, (blk >> 32) as u32);
                        }
                    }
                    last_tag_off = off;
                    last_flags = flags;
                    off += tag_bytes;
                    if first_tag {
                        desc[off..off + 16].copy_from_slice(&seed_uuid);
                        off += 16;
                        first_tag = false;
                    }
                    self.jwrite(pos, &data)?;
                    pos += 1;
                    i += 1;
                }
                let lf = last_flags | FLAG_LAST_TAG;
                if v3 {
                    set_be32(&mut desc, last_tag_off + 4, lf);
                } else {
                    desc[last_tag_off + 6..last_tag_off + 8].copy_from_slice(&(lf as u16).to_be_bytes());
                }
                if tail != 0 {
                    let j = self.journal.as_ref().ok_or(Error::Corrupt)?;
                    let c = crc32c_le(j.seed(), &desc);
                    set_be32(&mut desc, bs - 4, c);
                }
                self.jwrite(desc_pos, &desc)?;
            }
            // Log start, then needs_recovery, then the commit block.
            {
                let j = self.journal.as_mut().ok_or(Error::Corrupt)?;
                set_be32(&mut j.jsb, JS_START, first);
            }
            self.write_jsb()?;
            let f = self.sb.feature_incompat() | INCOMPAT_RECOVER;
            self.sb.set_feature_incompat(f);
            self.write_superblock_direct()?;
            self.dev.flush().map_err(|_| Error::Io)?;
            let mut cb = vec![0u8; bs];
            set_be32(&mut cb, 0, JBD2_MAGIC);
            set_be32(&mut cb, 4, BT_COMMIT);
            set_be32(&mut cb, 8, seq);
            let now = self.now().max(0) as u64;
            set_be64(&mut cb, 48, now);
            if csumv != 0 {
                let j = self.journal.as_ref().ok_or(Error::Corrupt)?;
                let c = crc32c_le(j.seed(), &cb);
                set_be32(&mut cb, 16, c);
            }
            self.jwrite(pos, &cb)?;
            self.dev.flush().map_err(|_| Error::Io)?;
            if self.crash_after_commit {
                return Ok(());
            }
            // Checkpoint.
            self.cache.write_back(&self.dev, chunk)?;
            self.dev.flush().map_err(|_| Error::Io)?;
            {
                let j = self.journal.as_mut().ok_or(Error::Corrupt)?;
                set_be32(&mut j.jsb, JS_START, 0);
                set_be32(&mut j.jsb, JS_SEQUENCE, seq.wrapping_add(1));
            }
            self.write_jsb()?;
        }
        let f = self.sb.feature_incompat() & !INCOMPAT_RECOVER;
        self.sb.set_feature_incompat(f);
        self.write_superblock_direct()?;
        self.dev.flush().map_err(|_| Error::Io)
    }
}
