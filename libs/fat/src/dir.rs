//! Directory traversal and namespace operations (lookup, readdir, create,
//! remove, rename).
//!
//! A directory is identified by its *key*: its first cluster, or 0 for the
//! fixed root directory region of FAT12/16 volumes. On FAT32 the root key is
//! the root cluster. ".." entries pointing at the root store cluster 0.

use alloc::string::String;
use alloc::vec::Vec;

use crate::dirent::*;
use crate::fs::meta_of;
use crate::name;
use crate::time::FatTime;
use crate::{BlockDev, DirEntryInfo, Error, FatFs, Node, SECTOR_SIZE};

/// Maximum number of 32-byte entries in a directory (FAT specification).
pub(crate) const MAX_DIR_ENTRIES: u32 = 65536;
/// Maximum directory depth followed when walking ".." links.
const MAX_DEPTH: u32 = 4096;
/// Entries per sector.
const EPS: u32 = (SECTOR_SIZE / ENTRY_SIZE) as u32;

/// Sequential iterator over the raw entries of a directory.
pub(crate) struct DirIter {
    index: u32,
    cluster: u32,
    /// Last cluster visited (for growing the directory).
    last_cluster: u32,
    fixed: bool,
    done: bool,
}

/// Long-name assembly state while iterating.
struct LfnState {
    buf: [u16; 20 * LFN_CHARS],
    expect: u8,
    csum: u8,
    total: u8,
    start: u32,
    active: bool,
}

impl LfnState {
    fn new() -> Self {
        LfnState {
            buf: [0; 20 * LFN_CHARS],
            expect: 0,
            csum: 0,
            total: 0,
            start: 0,
            active: false,
        }
    }

    fn store(&mut self, seq: u8, e: &RawEnt) {
        let base = (seq as usize - 1) * LFN_CHARS;
        for (k, &off) in LFN_OFFSETS.iter().enumerate() {
            self.buf[base + k] = rd16(&e.0, off);
        }
    }

    fn feed(&mut self, idx: u32, e: &RawEnt) {
        let ord = e.0[0];
        let seq = ord & 0x1F;
        if ord & 0x40 != 0 {
            if seq == 0 || seq > 20 {
                self.active = false;
                return;
            }
            self.active = true;
            self.total = seq;
            self.expect = seq - 1;
            self.csum = e.0[13];
            self.start = idx;
            self.store(seq, e);
        } else if self.active && seq != 0 && seq == self.expect && e.0[13] == self.csum {
            self.store(seq, e);
            self.expect -= 1;
        } else {
            self.active = false;
        }
    }

    /// The long name for the short entry `e`, if a complete matching LFN
    /// sequence precedes it.
    fn take(&mut self, e: &RawEnt) -> Option<String> {
        if !self.active || self.expect != 0 || self.csum != name::lfn_checksum(&e.name()) {
            self.active = false;
            return None;
        }
        self.active = false;
        let len = self.total as usize * LFN_CHARS;
        let units = &self.buf[..len];
        let end = units.iter().position(|&u| u == 0).unwrap_or(len);
        (end > 0).then(|| name::decode_utf16(&units[..end]))
    }
}

/// A live short entry found while iterating.
pub(crate) struct Found {
    /// Index of the short entry.
    pub index: u32,
    /// Index of the first slot belonging to it (first LFN entry).
    pub first: u32,
    pub ent: RawEnt,
    pub long: Option<String>,
}

impl Found {
    fn short_name(&self) -> String {
        name::short_display(&self.ent.name(), self.ent.ntres())
    }
    fn display(&self) -> String {
        self.long.clone().unwrap_or_else(|| self.short_name())
    }
    fn matches(&self, n: &str) -> bool {
        self.long
            .as_deref()
            .is_some_and(|l| l.eq_ignore_ascii_case(n))
            || self.short_name().eq_ignore_ascii_case(n)
    }
    /// Entries a directory listing should hide.
    fn hidden(&self) -> bool {
        self.ent.is_volume_label() || self.ent.is_dot()
    }
}

/// Slots reserved for a new entry plus its names.
struct Prepared {
    start: u32,
    short: [u8; 11],
    lfn: Vec<[u8; ENTRY_SIZE]>,
}

impl<D: BlockDev> FatFs<D> {
    pub(crate) fn root_key(&self) -> u32 {
        if self.is_fat32() {
            self.geo.root_cluster
        } else {
            0
        }
    }

    /// Directory key from a ".." cluster field (0 = root).
    fn norm_key(&self, c: u32) -> Result<u32, Error> {
        if c == 0 {
            return Ok(self.root_key());
        }
        self.check_cluster(c)?;
        Ok(c)
    }

    pub(crate) fn dir_iter(&self, key: u32) -> DirIter {
        let fixed = key == 0 && !self.is_fat32();
        DirIter {
            index: 0,
            cluster: key,
            last_cluster: key,
            fixed,
            done: false,
        }
    }

    /// Next raw entry (including free ones); `None` past the allocated end.
    pub(crate) fn dir_next_raw(
        &mut self,
        it: &mut DirIter,
    ) -> Result<Option<(u32, RawEnt)>, Error> {
        if it.done {
            return Ok(None);
        }
        let (lba, pf) = if it.fixed {
            if it.index >= self.geo.root_entries {
                it.done = true;
                return Ok(None);
            }
            let root_end =
                self.geo.root_start + (self.geo.root_entries as u64).div_ceil(EPS as u64);
            let lba = self.geo.root_start + (it.index / EPS) as u64;
            (lba, (root_end - lba).min(8))
        } else {
            if it.index >= MAX_DIR_ENTRIES {
                it.done = true;
                return Ok(None);
            }
            let epc = self.geo.cluster_bytes / ENTRY_SIZE as u32;
            if it.index == 0 {
                self.check_cluster(it.cluster)?;
            } else if it.index.is_multiple_of(epc) {
                match self.next_cluster(it.cluster)? {
                    None => {
                        it.done = true;
                        return Ok(None);
                    }
                    Some(c) => {
                        it.cluster = c;
                        it.last_cluster = c;
                    }
                }
            }
            let sec = (it.index % epc) / EPS;
            (
                self.cluster_lba(it.cluster) + sec as u64,
                (self.geo.spc - sec).min(8) as u64,
            )
        };
        let off = (it.index % EPS) as usize * ENTRY_SIZE;
        let slot = self.cache.get(&self.dev, lba, pf as u32)?;
        let mut e = RawEnt::zeroed();
        e.0.copy_from_slice(&self.cache.sector(slot)[off..off + ENTRY_SIZE]);
        let idx = it.index;
        it.index += 1;
        Ok(Some((idx, e)))
    }

    /// Next live short entry (with its long name), stopping at the
    /// end-of-directory marker.
    fn dir_next(&mut self, it: &mut DirIter, st: &mut LfnState) -> Result<Option<Found>, Error> {
        loop {
            let Some((idx, e)) = self.dir_next_raw(it)? else {
                return Ok(None);
            };
            if e.0[0] == 0 {
                it.done = true;
                return Ok(None);
            }
            if e.0[0] == DELETED {
                st.active = false;
                continue;
            }
            if e.is_lfn() {
                st.feed(idx, &e);
                continue;
            }
            let long = st.take(&e);
            let first = if long.is_some() { st.start } else { idx };
            return Ok(Some(Found {
                index: idx,
                first,
                ent: e,
                long,
            }));
        }
    }

    /// LBA and byte offset of entry `index` of directory `key`.
    fn entry_loc(&mut self, key: u32, index: u32) -> Result<(u64, usize), Error> {
        if index >= MAX_DIR_ENTRIES {
            return Err(Error::NotFound);
        }
        let off = (index % EPS) as usize * ENTRY_SIZE;
        if key == 0 {
            if self.is_fat32() || index >= self.geo.root_entries {
                return Err(Error::NotFound);
            }
            return Ok((self.geo.root_start + (index / EPS) as u64, off));
        }
        if key < 2 || key > self.geo.max_cluster {
            return Err(Error::NotFound);
        }
        let epc = self.geo.cluster_bytes / ENTRY_SIZE as u32;
        let c = self.cluster_at(key, index / epc)?.ok_or(Error::NotFound)?;
        Ok((self.cluster_lba(c) + ((index % epc) / EPS) as u64, off))
    }

    pub(crate) fn read_ent(&mut self, key: u32, index: u32) -> Result<RawEnt, Error> {
        let (lba, off) = self.entry_loc(key, index)?;
        let slot = self.cache.get(&self.dev, lba, 1)?;
        let mut e = RawEnt::zeroed();
        e.0.copy_from_slice(&self.cache.sector(slot)[off..off + ENTRY_SIZE]);
        Ok(e)
    }

    pub(crate) fn write_ent(&mut self, key: u32, index: u32, e: &RawEnt) -> Result<(), Error> {
        let (lba, off) = self.entry_loc(key, index)?;
        let slot = self.cache.get(&self.dev, lba, 1)?;
        self.cache.sector_mut(slot)[off..off + ENTRY_SIZE].copy_from_slice(&e.0);
        Ok(())
    }

    /// The short entry a (non-root) node refers to.
    pub(crate) fn load(&mut self, n: Node) -> Result<RawEnt, Error> {
        if n.is_root() {
            return Err(Error::IsDir);
        }
        let e = self.read_ent(n.dir, n.index)?;
        if !e.is_live_short() || e.is_volume_label() {
            return Err(Error::NotFound);
        }
        Ok(e)
    }

    /// Directory key of a directory node.
    fn dir_key(&mut self, n: Node) -> Result<u32, Error> {
        if n.is_root() {
            return Ok(self.root_key());
        }
        let e = self.load(n)?;
        if !e.is_dir() {
            return Err(Error::NotDir);
        }
        let c = e.first_cluster(self.is_fat32());
        self.check_cluster(c)?;
        Ok(c)
    }

    fn find(&mut self, key: u32, name: &str) -> Result<Option<Found>, Error> {
        let mut it = self.dir_iter(key);
        let mut st = LfnState::new();
        while let Some(f) = self.dir_next(&mut it, &mut st)? {
            if !f.hidden() && f.matches(name) {
                return Ok(Some(f));
            }
        }
        Ok(None)
    }

    /// Look up `name` in directory `dir` (ASCII case-insensitive, matching
    /// the long or the short name). "." and ".." are supported.
    pub fn lookup(&mut self, dir: Node, name: &str) -> Result<Node, Error> {
        let key = self.dir_key(dir)?;
        match name {
            "" => return Err(Error::InvalidName),
            "." => return Ok(dir),
            ".." => {
                let pk = self.parent_key(key)?;
                return self.node_of_dir(pk);
            }
            _ => {}
        }
        if name.contains(['/', '\\']) {
            return Err(Error::InvalidName);
        }
        match self.find(key, name)? {
            Some(f) => Ok(Node {
                dir: key,
                index: f.index,
            }),
            None => Err(Error::NotFound),
        }
    }

    /// List a directory, skipping ".", "..", the volume label and deleted
    /// entries.
    pub fn readdir(&mut self, dir: Node) -> Result<Vec<DirEntryInfo>, Error> {
        let key = self.dir_key(dir)?;
        let mut out = Vec::new();
        let mut it = self.dir_iter(key);
        let mut st = LfnState::new();
        while let Some(f) = self.dir_next(&mut it, &mut st)? {
            if f.hidden() {
                continue;
            }
            out.push(DirEntryInfo {
                name: f.display(),
                node: Node {
                    dir: key,
                    index: f.index,
                },
                meta: meta_of(&f.ent),
            });
        }
        Ok(out)
    }

    /// Create a file or directory named `name` in `dir`. Directories get "."
    /// and ".." entries. Fails with `Exists` if the name is taken.
    pub fn create(&mut self, dir: Node, name: &str, is_dir: bool) -> Result<Node, Error> {
        let key = self.dir_key(dir)?;
        let prep = self.prepare_insert(key, name, None)?;
        let now = self.now();
        let mut ent = RawEnt::zeroed();
        ent.set_attr(if is_dir { ATTR_DIRECTORY } else { ATTR_ARCHIVE });
        ent.set_created(now);
        ent.set_modified(now);
        if is_dir {
            let c = self.alloc_cluster(self.next_free)?;
            if let Err(e) = self.init_dir_cluster(c, key, now) {
                let _ = self.free_chain(c);
                return Err(e);
            }
            ent.set_first_cluster(c);
        }
        let index = self.commit_insert(key, &prep, &mut ent)?;
        Ok(Node { dir: key, index })
    }

    /// Remove the file or (empty) directory `name` from `dir`, freeing its
    /// clusters.
    pub fn remove(&mut self, dir: Node, name: &str) -> Result<(), Error> {
        let key = self.dir_key(dir)?;
        if name == "." || name == ".." {
            return Err(Error::InvalidName);
        }
        let f = self.find(key, name)?.ok_or(Error::NotFound)?;
        let c = f.ent.first_cluster(self.is_fat32());
        if f.ent.is_dir() {
            if c == 0 || c == self.root_key() {
                return Err(Error::Corrupt);
            }
            self.check_cluster(c)?;
            if !self.dir_is_empty(c)? {
                return Err(Error::NotEmpty);
            }
        } else if c != 0 {
            self.check_cluster(c)?;
        }
        self.delete_slots(key, f.first, f.index)?;
        if c != 0 {
            self.free_chain(c)?;
        }
        Ok(())
    }

    /// Rename/move `old` in `dir` to `new` in `new_dir`. Moving a directory
    /// updates its ".." entry. Fails with `Exists` if the target exists.
    pub fn rename(&mut self, dir: Node, old: &str, new_dir: Node, new: &str) -> Result<(), Error> {
        self.rename_node(dir, old, new_dir, new).map(|_| ())
    }

    /// Like [`FatFs::rename`], returning the node of the renamed entry (the
    /// old node becomes invalid).
    pub fn rename_node(
        &mut self,
        dir: Node,
        old: &str,
        new_dir: Node,
        new: &str,
    ) -> Result<Node, Error> {
        let key = self.dir_key(dir)?;
        let nkey = self.dir_key(new_dir)?;
        if [old, new].iter().any(|n| *n == "." || *n == "..") {
            return Err(Error::InvalidName);
        }
        let f = self.find(key, old)?.ok_or(Error::NotFound)?;
        if key == nkey && f.display() == new {
            return Ok(Node {
                dir: key,
                index: f.index,
            });
        }
        let fat32 = self.is_fat32();
        let c = f.ent.first_cluster(fat32);
        let is_dir = f.ent.is_dir();
        let moved_dir = is_dir && key != nkey;
        if moved_dir {
            self.check_cluster(c)?;
            // Refuse to move a directory into itself or a descendant.
            let mut k = nkey;
            let mut reached_root = false;
            for _ in 0..MAX_DEPTH {
                if k == c {
                    return Err(Error::InvalidName);
                }
                if k == self.root_key() {
                    reached_root = true;
                    break;
                }
                k = self.parent_key(k)?;
            }
            if !reached_root {
                return Err(Error::Corrupt);
            }
        }
        let allow = (key == nkey).then_some(f.index);
        let prep = self.prepare_insert(nkey, new, allow)?;
        let mut ent = f.ent;
        ent.0[12] &= !(NTRES_LOWER_BASE | NTRES_LOWER_EXT);
        let idx = self.commit_insert(nkey, &prep, &mut ent)?;
        self.delete_slots(key, f.first, f.index)?;
        if moved_dir {
            let parent = if nkey == self.root_key() { 0 } else { nkey };
            for i in 0..2 {
                let mut e = self.read_ent(c, i)?;
                if e.0[..11] == DOTDOT_NAME {
                    e.set_first_cluster(parent);
                    self.write_ent(c, i, &e)?;
                    break;
                }
            }
        }
        Ok(Node {
            dir: nkey,
            index: idx,
        })
    }

    // ----------------------------------------------------------------
    // helpers
    // ----------------------------------------------------------------

    /// Key of the parent of directory `key` (from its ".." entry).
    fn parent_key(&mut self, key: u32) -> Result<u32, Error> {
        if key == self.root_key() {
            return Ok(key);
        }
        for i in 0..2 {
            let e = self.read_ent(key, i)?;
            if e.0[..11] == DOTDOT_NAME {
                return self.norm_key(e.first_cluster(self.is_fat32()));
            }
        }
        Err(Error::Corrupt)
    }

    /// Node of the directory with key `key` (found in its parent).
    fn node_of_dir(&mut self, key: u32) -> Result<Node, Error> {
        if key == self.root_key() {
            return Ok(Node::ROOT);
        }
        let pk = self.parent_key(key)?;
        let fat32 = self.is_fat32();
        let mut it = self.dir_iter(pk);
        let mut st = LfnState::new();
        while let Some(f) = self.dir_next(&mut it, &mut st)? {
            if !f.hidden() && f.ent.is_dir() && f.ent.first_cluster(fat32) == key {
                return Ok(Node {
                    dir: pk,
                    index: f.index,
                });
            }
        }
        Err(Error::Corrupt)
    }

    fn dir_is_empty(&mut self, key: u32) -> Result<bool, Error> {
        let mut it = self.dir_iter(key);
        let mut st = LfnState::new();
        while let Some(f) = self.dir_next(&mut it, &mut st)? {
            if !f.hidden() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Zero a new directory cluster and write its "." and ".." entries.
    fn init_dir_cluster(&mut self, c: u32, parent_key: u32, now: FatTime) -> Result<(), Error> {
        self.zero_cluster(c)?;
        let mut dot = RawEnt::zeroed();
        dot.set_name(&DOT_NAME);
        dot.set_attr(ATTR_DIRECTORY);
        dot.set_created(now);
        dot.set_modified(now);
        dot.set_first_cluster(c);
        let mut dotdot = dot;
        dotdot.set_name(&DOTDOT_NAME);
        dotdot.set_first_cluster(if parent_key == self.root_key() {
            0
        } else {
            parent_key
        });
        let slot = self.cache.get_overwrite(&self.dev, self.cluster_lba(c))?;
        let s = self.cache.sector_mut(slot);
        s[..ENTRY_SIZE].copy_from_slice(&dot.0);
        s[ENTRY_SIZE..2 * ENTRY_SIZE].copy_from_slice(&dotdot.0);
        Ok(())
    }

    /// Validate `name`, check it does not exist in `key` (ignoring the entry
    /// at `allow`), choose a short name and reserve directory slots.
    fn prepare_insert(
        &mut self,
        key: u32,
        name: &str,
        allow: Option<u32>,
    ) -> Result<Prepared, Error> {
        let units = name::validate_long(name)?;
        let mut shorts = Vec::new();
        let mut it = self.dir_iter(key);
        let mut st = LfnState::new();
        while let Some(f) = self.dir_next(&mut it, &mut st)? {
            if f.hidden() || Some(f.index) == allow {
                continue;
            }
            if f.matches(name) {
                return Err(Error::Exists);
            }
            shorts.push(f.ent.name());
        }
        let (short, lfn) = match name::exact_short(name) {
            Some(s) => (s, Vec::new()),
            None => {
                let s = name::generate_short(name, &shorts)?;
                let l = name::lfn_entries(&units, name::lfn_checksum(&s));
                (s, l)
            }
        };
        let start = self.alloc_slots(key, lfn.len() as u32 + 1)?;
        Ok(Prepared { start, short, lfn })
    }

    /// Write the LFN entries and the short entry `ent` (named
    /// `prep.short`); returns the index of the short entry.
    fn commit_insert(&mut self, key: u32, prep: &Prepared, ent: &mut RawEnt) -> Result<u32, Error> {
        ent.set_name(&prep.short);
        for (i, l) in prep.lfn.iter().enumerate() {
            self.write_ent(key, prep.start + i as u32, &RawEnt(*l))?;
        }
        let idx = prep.start + prep.lfn.len() as u32;
        self.write_ent(key, idx, ent)?;
        Ok(idx)
    }

    /// Find `n` consecutive free slots in directory `key`, reusing deleted
    /// entries and growing the directory if necessary. Returns the first
    /// slot index.
    fn alloc_slots(&mut self, key: u32, n: u32) -> Result<u32, Error> {
        let mut it = self.dir_iter(key);
        let mut run_start = 0;
        let mut run_len = 0;
        let mut after_end = false;
        let mut total = 0;
        while let Some((idx, e)) = self.dir_next_raw(&mut it)? {
            total = idx + 1;
            if e.0[0] == 0 {
                after_end = true;
            }
            if after_end || e.0[0] == DELETED {
                if run_len == 0 {
                    run_start = idx;
                }
                run_len += 1;
                if run_len == n {
                    // Keep the end-of-directory marker intact after our run:
                    // anything past the first 0x00 entry is garbage.
                    if after_end
                        && let Some((next, ne)) = self.dir_next_raw(&mut it)?
                        && ne.0[0] != 0
                    {
                        self.write_ent(key, next, &RawEnt::zeroed())?;
                    }
                    return Ok(run_start);
                }
            } else {
                run_len = 0;
            }
        }
        if it.fixed {
            return Err(Error::NoSpace);
        }
        if run_len == 0 {
            run_start = total;
        }
        if run_start + n > MAX_DIR_ENTRIES {
            return Err(Error::NoSpace);
        }
        let epc = self.geo.cluster_bytes / ENTRY_SIZE as u32;
        let clusters = (n - run_len).div_ceil(epc);
        self.extend_dir(it.last_cluster, clusters)?;
        Ok(run_start)
    }

    /// Append `count` zeroed clusters after `last`.
    fn extend_dir(&mut self, mut last: u32, count: u32) -> Result<(), Error> {
        for _ in 0..count {
            let c = self.alloc_cluster(last + 1)?;
            if let Err(e) = self.zero_cluster(c) {
                let _ = self.free_chain(c);
                return Err(e);
            }
            self.fat_set(last, c)?;
            last = c;
        }
        Ok(())
    }

    /// Mark entries `from..=to` deleted.
    fn delete_slots(&mut self, key: u32, from: u32, to: u32) -> Result<(), Error> {
        for i in from..=to {
            let mut e = self.read_ent(key, i)?;
            e.0[0] = DELETED;
            self.write_ent(key, i, &e)?;
        }
        Ok(())
    }
}
