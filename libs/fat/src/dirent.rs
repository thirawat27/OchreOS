//! Raw 32-byte directory entries and little-endian helpers.

use crate::time::{self, FatTime};

pub(crate) const ATTR_READ_ONLY: u8 = 0x01;
pub(crate) const ATTR_VOLUME_ID: u8 = 0x08;
pub(crate) const ATTR_DIRECTORY: u8 = 0x10;
pub(crate) const ATTR_ARCHIVE: u8 = 0x20;
/// Attribute value marking a VFAT long-file-name entry.
pub(crate) const ATTR_LFN: u8 = 0x0F;

/// Size of a directory entry in bytes.
pub(crate) const ENTRY_SIZE: usize = 32;
/// First name byte of a deleted entry.
pub(crate) const DELETED: u8 = 0xE5;
/// NT reserved byte flags: base / extension of the short name are lowercase.
pub(crate) const NTRES_LOWER_BASE: u8 = 0x08;
pub(crate) const NTRES_LOWER_EXT: u8 = 0x10;

/// Byte offsets of the 13 UTF-16 characters stored in an LFN entry.
pub(crate) const LFN_OFFSETS: [usize; 13] = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
/// UTF-16 units per LFN entry.
pub(crate) const LFN_CHARS: usize = 13;

pub(crate) const DOT_NAME: [u8; 11] = *b".          ";
pub(crate) const DOTDOT_NAME: [u8; 11] = *b"..         ";

#[inline]
pub(crate) fn rd16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
#[inline]
pub(crate) fn rd32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
#[inline]
pub(crate) fn wr16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}
#[inline]
pub(crate) fn wr32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

/// A raw directory entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RawEnt(pub [u8; ENTRY_SIZE]);

impl RawEnt {
    pub fn zeroed() -> Self {
        RawEnt([0; ENTRY_SIZE])
    }

    pub fn name(&self) -> [u8; 11] {
        let mut n = [0; 11];
        n.copy_from_slice(&self.0[..11]);
        n
    }
    pub fn set_name(&mut self, n: &[u8; 11]) {
        self.0[..11].copy_from_slice(n);
    }
    pub fn attr(&self) -> u8 {
        self.0[11]
    }
    pub fn set_attr(&mut self, a: u8) {
        self.0[11] = a;
    }
    pub fn ntres(&self) -> u8 {
        self.0[12]
    }
    /// Free slot (end-of-directory marker or deleted).
    pub fn is_free(&self) -> bool {
        self.0[0] == 0 || self.0[0] == DELETED
    }
    pub fn is_lfn(&self) -> bool {
        self.attr() & 0x3F == ATTR_LFN
    }
    pub fn is_volume_label(&self) -> bool {
        !self.is_lfn() && self.attr() & ATTR_VOLUME_ID != 0
    }
    pub fn is_dir(&self) -> bool {
        self.attr() & ATTR_DIRECTORY != 0
    }
    pub fn is_dot(&self) -> bool {
        self.0[..11] == DOT_NAME || self.0[..11] == DOTDOT_NAME
    }
    /// A live short entry (file, directory, dot entry or volume label).
    pub fn is_live_short(&self) -> bool {
        !self.is_free() && !self.is_lfn()
    }
    /// First cluster; the high word is only meaningful on FAT32.
    pub fn first_cluster(&self, fat32: bool) -> u32 {
        let lo = rd16(&self.0, 26) as u32;
        if fat32 {
            lo | (rd16(&self.0, 20) as u32) << 16
        } else {
            lo
        }
    }
    pub fn set_first_cluster(&mut self, c: u32) {
        wr16(&mut self.0, 26, c as u16);
        wr16(&mut self.0, 20, (c >> 16) as u16);
    }
    pub fn size(&self) -> u32 {
        rd32(&self.0, 28)
    }
    pub fn set_size(&mut self, s: u32) {
        wr32(&mut self.0, 28, s);
    }
    /// Set the modification (and last-access) timestamp.
    pub fn set_modified(&mut self, t: FatTime) {
        wr16(&mut self.0, 22, t.time);
        wr16(&mut self.0, 24, t.date);
        wr16(&mut self.0, 18, t.date);
    }
    /// Set the creation timestamp.
    pub fn set_created(&mut self, t: FatTime) {
        self.0[13] = t.tenth;
        wr16(&mut self.0, 14, t.time);
        wr16(&mut self.0, 16, t.date);
    }
    /// Modification time in unix seconds.
    pub fn mtime(&self) -> u64 {
        time::from_fat(rd16(&self.0, 24), rd16(&self.0, 22))
    }
}
