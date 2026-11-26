//! Write-back block cache.
//!
//! Every metadata access and small data transfer goes through the cache.
//! Blocks are tagged as *metadata* or *data* when dirtied:
//!
//! * dirty data blocks may be written back at any time (ordered mode only
//!   requires them to reach the disk before the metadata that refers to
//!   them, and they are never reused while a free is uncommitted);
//! * dirty metadata blocks are pinned until the next journal commit, so the
//!   cache can temporarily grow beyond its capacity.
//!
//! Large transfers bypass the cache; [`Cache::overlay`] / [`Cache::absorb`]
//! keep both paths coherent (the cache is authoritative).

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

use crate::{BlockDev, Error, SECTOR_SIZE};

/// Smallest supported cache size, in blocks.
const MIN_CAPACITY: usize = 16;
/// Largest number of bytes coalesced into one device write.
const MAX_RUN_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Data,
    Meta,
}

struct Slot {
    blk: u64,
    used: u64,
    dirty: Option<Kind>,
    data: Vec<u8>,
}

pub struct Cache {
    bs: usize,
    capacity: usize,
    slots: Vec<Slot>,
    map: BTreeMap<u64, usize>,
    free: Vec<usize>,
    tick: u64,
    dirty_meta: usize,
}

impl Cache {
    pub fn new(bs: usize, capacity: usize) -> Cache {
        Cache {
            bs,
            capacity: capacity.max(MIN_CAPACITY),
            slots: Vec::new(),
            map: BTreeMap::new(),
            free: Vec::new(),
            tick: 0,
            dirty_meta: 0,
        }
    }

    /// Number of dirty metadata blocks (waiting for the next commit).
    pub fn dirty_meta_count(&self) -> usize {
        self.dirty_meta
    }

    fn spb(&self) -> u64 {
        (self.bs / SECTOR_SIZE) as u64
    }

    fn touch(&mut self, s: usize) {
        self.tick += 1;
        self.slots[s].used = self.tick;
    }

    /// Write `buf` (whole blocks) at block `blk` straight to the device.
    pub fn dev_write<D: BlockDev>(&self, dev: &D, blk: u64, buf: &[u8]) -> Result<(), Error> {
        dev.write(blk * self.spb(), buf).map_err(|_| Error::Io)
    }

    /// Read whole blocks at `blk` straight from the device.
    pub fn dev_read<D: BlockDev>(&self, dev: &D, blk: u64, buf: &mut [u8]) -> Result<(), Error> {
        dev.read(blk * self.spb(), buf).map_err(|_| Error::Io)
    }

    /// A slot to put a new block in: a free one, a new one while below
    /// capacity, or the least recently used block that is not dirty
    /// metadata (dirty data victims are written back first).
    fn take_slot<D: BlockDev>(&mut self, dev: &D) -> Result<usize, Error> {
        if let Some(s) = self.free.pop() {
            return Ok(s);
        }
        if self.slots.len() < self.capacity || self.dirty_meta * 2 >= self.slots.len() {
            self.slots.push(Slot { blk: u64::MAX, used: 0, dirty: None, data: vec![0; self.bs] });
            return Ok(self.slots.len() - 1);
        }
        let mut victim = usize::MAX;
        let mut best = u64::MAX;
        for (i, s) in self.slots.iter().enumerate() {
            if s.dirty != Some(Kind::Meta) && s.used < best {
                best = s.used;
                victim = i;
            }
        }
        if victim == usize::MAX {
            self.slots.push(Slot { blk: u64::MAX, used: 0, dirty: None, data: vec![0; self.bs] });
            return Ok(self.slots.len() - 1);
        }
        if self.slots[victim].dirty == Some(Kind::Data) {
            // Write back all dirty data at once (coalesced).
            self.write_data(dev)?;
        }
        let b = self.slots[victim].blk;
        self.map.remove(&b);
        Ok(victim)
    }

    fn install(&mut self, s: usize, blk: u64) {
        self.slots[s].blk = blk;
        self.slots[s].dirty = None;
        self.map.insert(blk, s);
        self.touch(s);
    }

    fn lookup_or_read<D: BlockDev>(&mut self, dev: &D, blk: u64, read: bool) -> Result<usize, Error> {
        if let Some(&s) = self.map.get(&blk) {
            self.touch(s);
            return Ok(s);
        }
        let s = self.take_slot(dev)?;
        if read {
            let spb = self.spb();
            if dev.read(blk * spb, &mut self.slots[s].data).is_err() {
                self.free.push(s);
                return Err(Error::Io);
            }
        } else {
            self.slots[s].data.fill(0);
        }
        self.install(s, blk);
        Ok(s)
    }

    /// Contents of block `blk` (read from the device on a miss).
    pub fn get<D: BlockDev>(&mut self, dev: &D, blk: u64) -> Result<&[u8], Error> {
        let s = self.lookup_or_read(dev, blk, true)?;
        Ok(&self.slots[s].data)
    }

    fn mark(&mut self, s: usize, kind: Kind) {
        match (self.slots[s].dirty, kind) {
            (Some(Kind::Meta), _) => {}
            (_, Kind::Meta) => {
                self.slots[s].dirty = Some(Kind::Meta);
                self.dirty_meta += 1;
            }
            (_, Kind::Data) => self.slots[s].dirty = Some(Kind::Data),
        }
    }

    /// Mutable contents of block `blk`, marked dirty as `kind`.
    pub fn get_mut<D: BlockDev>(&mut self, dev: &D, blk: u64, kind: Kind) -> Result<&mut [u8], Error> {
        let s = self.lookup_or_read(dev, blk, true)?;
        self.mark(s, kind);
        Ok(&mut self.slots[s].data)
    }

    /// Like [`Cache::get_mut`] for a block the caller overwrites completely:
    /// no device read on a miss (the block starts zero-filled).
    pub fn get_new<D: BlockDev>(&mut self, dev: &D, blk: u64, kind: Kind) -> Result<&mut [u8], Error> {
        let s = self.lookup_or_read(dev, blk, false)?;
        self.mark(s, kind);
        Ok(&mut self.slots[s].data)
    }

    /// Drop cached copies of `count` blocks at `blk` (they were freed),
    /// discarding any unwritten changes.
    pub fn discard(&mut self, blk: u64, count: u64) {
        let keys: Vec<(u64, usize)> = self.map.range(blk..blk.saturating_add(count)).map(|(&b, &s)| (b, s)).collect();
        for (b, s) in keys {
            if self.slots[s].dirty == Some(Kind::Meta) {
                self.dirty_meta -= 1;
            }
            self.slots[s].dirty = None;
            self.slots[s].blk = u64::MAX;
            self.map.remove(&b);
            self.free.push(s);
        }
    }

    /// After a direct device read of whole blocks at `blk`, copy cached (and
    /// therefore newer or equal) blocks over `buf`.
    pub fn overlay(&self, blk: u64, buf: &mut [u8]) {
        let n = (buf.len() / self.bs) as u64;
        for (&b, &s) in self.map.range(blk..blk + n) {
            let off = (b - blk) as usize * self.bs;
            buf[off..off + self.bs].copy_from_slice(&self.slots[s].data);
        }
    }

    /// After a direct device write of whole blocks at `blk`, refresh cached
    /// copies (they become clean, unless they are dirty metadata).
    pub fn absorb(&mut self, blk: u64, buf: &[u8]) {
        let n = (buf.len() / self.bs) as u64;
        let keys: Vec<usize> = self.map.range(blk..blk + n).map(|(_, &s)| s).collect();
        for s in keys {
            let off = (self.slots[s].blk - blk) as usize * self.bs;
            self.slots[s].data.copy_from_slice(&buf[off..off + self.bs]);
            if self.slots[s].dirty == Some(Kind::Data) {
                self.slots[s].dirty = None;
            }
        }
    }

    /// Sorted list of dirty blocks of `kind`.
    pub fn dirty_blocks(&self, kind: Kind) -> Vec<u64> {
        self.map.iter().filter(|&(_, &s)| self.slots[s].dirty == Some(kind)).map(|(&b, _)| b).collect()
    }

    /// Contents of a cached block (must be present).
    pub fn peek(&self, blk: u64) -> Option<&[u8]> {
        self.map.get(&blk).map(|&s| &self.slots[s].data[..])
    }

    /// Write the given cached blocks to their home locations, coalescing
    /// consecutive block numbers, and mark them clean.
    pub fn write_back<D: BlockDev>(&mut self, dev: &D, blocks: &[u64]) -> Result<(), Error> {
        let max_run = (MAX_RUN_BYTES / self.bs).max(1);
        let mut buf = Vec::new();
        let mut i = 0;
        while i < blocks.len() {
            let mut j = i + 1;
            while j < blocks.len() && blocks[j] == blocks[j - 1] + 1 && j - i < max_run {
                j += 1;
            }
            buf.clear();
            for &b in &blocks[i..j] {
                if let Some(&s) = self.map.get(&b) {
                    buf.extend_from_slice(&self.slots[s].data);
                }
            }
            if buf.len() == (j - i) * self.bs {
                self.dev_write(dev, blocks[i], &buf)?;
            } else {
                // A block vanished from the cache: write individually.
                for &b in &blocks[i..j] {
                    if let Some(&s) = self.map.get(&b) {
                        self.dev_write(dev, b, &self.slots[s].data)?;
                    }
                }
            }
            for &b in &blocks[i..j] {
                if let Some(&s) = self.map.get(&b) {
                    if self.slots[s].dirty == Some(Kind::Meta) {
                        self.dirty_meta -= 1;
                    }
                    self.slots[s].dirty = None;
                }
            }
            i = j;
        }
        Ok(())
    }

    /// Write back all dirty data blocks.
    pub fn write_data<D: BlockDev>(&mut self, dev: &D) -> Result<(), Error> {
        let d = self.dirty_blocks(Kind::Data);
        self.write_back(dev, &d)
    }

    /// Shrink the cache back to its capacity after a commit (drops clean
    /// least recently used blocks).
    pub fn trim(&mut self) {
        while self.map.len() > self.capacity {
            let mut victim = usize::MAX;
            let mut best = u64::MAX;
            for (&_b, &s) in self.map.iter() {
                if self.slots[s].dirty.is_none() && self.slots[s].used < best {
                    best = self.slots[s].used;
                    victim = s;
                }
            }
            if victim == usize::MAX {
                return;
            }
            let b = self.slots[victim].blk;
            self.map.remove(&b);
            self.slots[victim].blk = u64::MAX;
            self.free.push(victim);
        }
        // Release memory of surplus free slots.
        if self.slots.len() > self.capacity && self.map.len() <= self.capacity {
            let mut live: Vec<Slot> = Vec::with_capacity(self.map.len());
            let old = core::mem::take(&mut self.slots);
            self.map.clear();
            for s in old {
                if s.blk != u64::MAX {
                    self.map.insert(s.blk, live.len());
                    live.push(s);
                }
            }
            self.slots = live;
            self.free.clear();
        }
    }

    /// Forget every cached block (after a journal replay rewrote the disk).
    pub fn clear(&mut self) {
        self.slots.clear();
        self.map.clear();
        self.free.clear();
        self.dirty_meta = 0;
    }
}
