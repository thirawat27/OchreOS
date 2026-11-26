//! GUID partition tables, written from the UEFI specification (chapter 5,
//! "GUID Partition Table (GPT) Disk Layout"): a protective MBR in LBA 0,
//! the primary header in LBA 1 followed by 128 entries of 128 bytes, and the
//! backup entries and header at the end of the disk, both with CRC32
//! checksums. Also the layout the installer gives a disk ([`layout`]): an
//! EFI system partition for the boot loader and the system, and the rest
//! for `/home`.
#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;

/// Bytes per sector.
pub const SECTOR: u64 = 512;
/// Partition entries in a table (the minimum the specification allows
/// for the entry array, 16 KiB).
pub const ENTRIES: usize = 128;
/// Bytes per entry.
pub const ENTRY_SIZE: usize = 128;
const ENTRY_SECTORS: u64 = (ENTRIES * ENTRY_SIZE) as u64 / SECTOR;
/// First sector a partition may use.
pub const FIRST_USABLE: u64 = 2 + ENTRY_SECTORS;

/// EFI system partition (C12A7328-F81F-11D2-BA4B-00A0C93EC93B, on-disk byte order).
pub const ESP_TYPE: [u8; 16] = [0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B];
/// Generic file system data (0FC63DAF-8483-4772-8E79-3D69D8477DE4), as used for ext4.
pub const DATA_TYPE: [u8; 16] = [0xAF, 0x3D, 0xC6, 0x0F, 0x83, 0x84, 0x72, 0x47, 0x8E, 0x79, 0x3D, 0x69, 0xD8, 0x47, 0x7D, 0xE4];

/// Partitions start on 1 MiB boundaries.
pub const ALIGN: u64 = 2048;
/// Size of the EFI system partition the installer makes.
pub const ESP_BYTES: u64 = 128 << 20;
/// Smallest `/home` partition the installer accepts.
pub const MIN_HOME_BYTES: u64 = 128 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The disk cannot hold the layout; `need` is the smallest size in bytes.
    TooSmall { need: u64 },
    /// A partition is empty, outside the usable sectors or overlaps another.
    BadPartition,
    /// More partitions than entries, or a name longer than 36 UTF-16 units.
    TooMany,
}

/// One partition to write.
#[derive(Debug, Clone, Copy)]
pub struct Partition<'a> {
    pub type_guid: [u8; 16],
    pub guid: [u8; 16],
    /// First and last sector (inclusive).
    pub first: u64,
    pub last: u64,
    pub name: &'a str,
}

/// A partition table ready to write: `primary` at sector 0 (protective MBR,
/// header, entries) and `backup` at sector `backup_lba` (entries, header).
pub struct Table {
    pub primary: Vec<u8>,
    pub backup: Vec<u8>,
    pub backup_lba: u64,
}

/// CRC-32 as the specification uses it (IEEE 802.3, reflected, 0x04C11DB7).
pub fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
        }
    }
    !c
}

fn put32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}

/// Last sector a partition may use on a disk of `sectors` sectors.
pub fn last_usable(sectors: u64) -> u64 {
    sectors.saturating_sub(2 + ENTRY_SECTORS)
}

/// Build a table for a disk of `sectors` sectors.
pub fn build(sectors: u64, disk_guid: [u8; 16], parts: &[Partition]) -> Result<Table, Error> {
    if parts.len() > ENTRIES {
        return Err(Error::TooMany);
    }
    if sectors < FIRST_USABLE * 2 + 1 {
        return Err(Error::TooSmall { need: (FIRST_USABLE * 2 + 1) * SECTOR });
    }
    let last_ok = last_usable(sectors);
    for (i, p) in parts.iter().enumerate() {
        if p.first < FIRST_USABLE || p.last < p.first || p.last > last_ok {
            return Err(Error::BadPartition);
        }
        if parts[..i].iter().any(|q| p.first <= q.last && q.first <= p.last) {
            return Err(Error::BadPartition);
        }
        if p.name.encode_utf16().count() > 36 {
            return Err(Error::TooMany);
        }
    }
    // Entry array.
    let mut entries = vec![0u8; ENTRIES * ENTRY_SIZE];
    for (i, p) in parts.iter().enumerate() {
        let e = &mut entries[i * ENTRY_SIZE..(i + 1) * ENTRY_SIZE];
        e[0..16].copy_from_slice(&p.type_guid);
        e[16..32].copy_from_slice(&p.guid);
        put64(e, 32, p.first);
        put64(e, 40, p.last);
        for (j, u) in p.name.encode_utf16().enumerate() {
            e[56 + j * 2..58 + j * 2].copy_from_slice(&u.to_le_bytes());
        }
    }
    let entries_crc = crc32(&entries);
    let backup_hdr = sectors - 1;
    let backup_entries = sectors - 1 - ENTRY_SECTORS;
    let header = |my: u64, alt: u64, entries_at: u64| {
        let mut h = vec![0u8; SECTOR as usize];
        h[0..8].copy_from_slice(b"EFI PART");
        put32(&mut h, 8, 0x0001_0000);
        put32(&mut h, 12, 92);
        put64(&mut h, 24, my);
        put64(&mut h, 32, alt);
        put64(&mut h, 40, FIRST_USABLE);
        put64(&mut h, 48, last_ok);
        h[56..72].copy_from_slice(&disk_guid);
        put64(&mut h, 72, entries_at);
        put32(&mut h, 80, ENTRIES as u32);
        put32(&mut h, 84, ENTRY_SIZE as u32);
        put32(&mut h, 88, entries_crc);
        let c = crc32(&h[..92]);
        put32(&mut h, 16, c);
        h
    };
    // Protective MBR: one partition of type 0xEE covering the disk.
    let mut mbr = vec![0u8; SECTOR as usize];
    let e = &mut mbr[446..462];
    e[1..4].copy_from_slice(&[0x00, 0x02, 0x00]);
    e[4] = 0xEE;
    e[5..8].copy_from_slice(&[0xFF, 0xFF, 0xFF]);
    put32(e, 8, 1);
    put32(e, 12, (sectors - 1).min(u32::MAX as u64) as u32);
    mbr[510] = 0x55;
    mbr[511] = 0xAA;

    let mut primary = mbr;
    primary.extend_from_slice(&header(1, backup_hdr, 2));
    primary.extend_from_slice(&entries);
    let mut backup = entries;
    backup.extend_from_slice(&header(backup_hdr, 1, backup_entries));
    Ok(Table { primary, backup, backup_lba: backup_entries })
}

/// Where the installer puts its two partitions (first and last sectors).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub esp: (u64, u64),
    pub home: (u64, u64),
}

/// Smallest disk [`layout`] accepts, in bytes.
pub fn min_disk_bytes() -> u64 {
    (ALIGN + (ESP_BYTES + MIN_HOME_BYTES) / SECTOR + ALIGN) * SECTOR
}

/// The installer's layout for a disk of `sectors` sectors: a 128 MiB EFI
/// system partition at 1 MiB, then `/home` up to the last whole MiB before
/// the backup table.
pub fn layout(sectors: u64) -> Result<Layout, Error> {
    let too_small = Error::TooSmall { need: min_disk_bytes() };
    let esp_first = ALIGN;
    let esp_last = esp_first + ESP_BYTES / SECTOR - 1;
    let home_first = esp_last + 1;
    let end = (last_usable(sectors) + 1) / ALIGN * ALIGN; // exclusive, aligned
    if end < home_first + MIN_HOME_BYTES / SECTOR {
        return Err(too_small);
    }
    Ok(Layout { esp: (esp_first, esp_last), home: (home_first, end - 1) })
}

/// A parsed header (for checks and tests).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub my_lba: u64,
    pub alternate_lba: u64,
    pub first_usable: u64,
    pub last_usable: u64,
    pub disk_guid: [u8; 16],
    pub entries_lba: u64,
    pub entries: u32,
    pub entry_size: u32,
    pub entries_crc: u32,
}

/// Parse and verify a header sector (signature, size, CRC).
pub fn parse_header(s: &[u8]) -> Option<Header> {
    if s.len() < 92 || &s[0..8] != b"EFI PART" {
        return None;
    }
    let u32_at = |o: usize| u32::from_le_bytes(s[o..o + 4].try_into().unwrap());
    let u64_at = |o: usize| u64::from_le_bytes(s[o..o + 8].try_into().unwrap());
    let size = u32_at(12) as usize;
    if !(92..=s.len()).contains(&size) {
        return None;
    }
    let mut h = s[..size].to_vec();
    h[16..20].fill(0);
    if crc32(&h) != u32_at(16) {
        return None;
    }
    Some(Header {
        my_lba: u64_at(24),
        alternate_lba: u64_at(32),
        first_usable: u64_at(40),
        last_usable: u64_at(48),
        disk_guid: s[56..72].try_into().unwrap(),
        entries_lba: u64_at(72),
        entries: u32_at(80),
        entry_size: u32_at(84),
        entries_crc: u32_at(88),
    })
}
