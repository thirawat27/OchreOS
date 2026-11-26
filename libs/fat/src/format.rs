//! Creating fresh FAT32 volumes.

use alloc::vec;

use crate::dirent::{ATTR_VOLUME_ID, RawEnt, wr16, wr32};
use crate::{BlockDev, Error, SECTOR_SIZE};

const SS: u64 = SECTOR_SIZE as u64;
const RESERVED_SECTORS: u64 = 32;
const NUM_FATS: u64 = 2;
const FSINFO_SECTOR: u16 = 1;
const BACKUP_BOOT_SECTOR: u16 = 6;
/// Largest cluster count usable on FAT32.
const MAX_CLUSTERS: u64 = 0x0FFF_FFF4;
/// Smallest cluster count we are willing to create.
const MIN_CLUSTERS: u64 = 16;
/// Clusters below which spec-conforming drivers would treat a volume as FAT16.
const FAT32_MIN_CLUSTERS: u64 = 65_525;
/// Sectors written per call while zeroing metadata.
const ZERO_CHUNK: u64 = 128;

/// Options for [`format_with`].
#[derive(Debug, Clone, Copy, Default)]
pub struct FormatOptions {
    /// Sectors per cluster (power of two, 1..=128); 0 selects automatically
    /// from the volume size (Microsoft's FAT32 defaults).
    pub sectors_per_cluster: u8,
    /// Volume serial number; derived from the label and size if `None`.
    pub volume_id: Option<u32>,
}

struct Layout {
    spc: u64,
    rsvd: u64,
    fat_sectors: u64,
    clusters: u64,
}

fn layout(total: u64, spc: u64) -> Option<Layout> {
    let mut fat = 1u64;
    loop {
        let data_start = RESERVED_SECTORS + NUM_FATS * fat;
        if data_start >= total {
            return None;
        }
        let clusters = ((total - data_start) / spc).min(MAX_CLUSTERS);
        let need = ((clusters + 2) * 4).div_ceil(SS);
        if need <= fat {
            break;
        }
        fat = need;
    }
    // Align the data area to a cluster boundary (helps flash media).
    let unaligned = RESERVED_SECTORS + NUM_FATS * fat;
    let rsvd = RESERVED_SECTORS + (spc - unaligned % spc) % spc;
    let data_start = rsvd + NUM_FATS * fat;
    if data_start >= total {
        return None;
    }
    let clusters = ((total - data_start) / spc).min(MAX_CLUSTERS);
    (clusters >= MIN_CLUSTERS).then_some(Layout {
        spc,
        rsvd,
        fat_sectors: fat,
        clusters,
    })
}

fn auto_spc(total: u64) -> u64 {
    // (upper bound in sectors, sectors per cluster)
    const TABLE: [(u64, u64); 4] = [
        (532_480, 1),
        (16_777_216, 8),
        (33_554_432, 16),
        (67_108_864, 32),
    ];
    let mut spc = TABLE
        .iter()
        .find(|&&(max, _)| total <= max)
        .map_or(64, |&(_, spc)| spc);
    while spc > 1 {
        if layout(total, spc).is_some_and(|l| l.clusters >= FAT32_MIN_CLUSTERS) {
            break;
        }
        spc /= 2;
    }
    spc
}

/// Upper-case, sanitized 11-byte label; `None` if empty.
fn label_bytes(label: &str) -> Option<[u8; 11]> {
    let mut out = [b' '; 11];
    for (n, c) in label.chars().take(11).enumerate() {
        let b = if c.is_ascii() {
            (c as u8).to_ascii_uppercase()
        } else {
            b'_'
        };
        let ok = b.is_ascii_uppercase() || b.is_ascii_digit() || b" !#$%&'()-@^_`{}~".contains(&b);
        out[n] = if ok { b } else { b'_' };
    }
    let used = out.iter().rposition(|&b| b != b' ').map_or(0, |p| p + 1);
    (used > 0).then_some(out)
}

/// Create a fresh FAT32 filesystem on the whole device with the given
/// volume label (sanitized to 11 upper-case ASCII characters).
pub fn format<D: BlockDev>(dev: &D, label: &str) -> Result<(), Error> {
    format_with(dev, label, &FormatOptions::default())
}

/// [`format`] with explicit options.
pub fn format_with<D: BlockDev>(dev: &D, label: &str, opts: &FormatOptions) -> Result<(), Error> {
    let total = dev.sectors().min(u32::MAX as u64);
    let spc = match opts.sectors_per_cluster {
        0 => auto_spc(total),
        n if n.is_power_of_two() && n <= 128 => n as u64,
        _ => return Err(Error::Unsupported),
    };
    let l = layout(total, spc).ok_or(Error::NoSpace)?;
    let label11 = label_bytes(label);
    let vol_id = opts.volume_id.unwrap_or_else(|| {
        // FNV-1a over the label and the size.
        let mut h: u32 = 0x811C_9DC5;
        for &b in label.as_bytes().iter().chain(&total.to_le_bytes()) {
            h = (h ^ b as u32).wrapping_mul(0x0100_0193);
        }
        h
    });

    // Zero reserved sectors, both FATs and the root directory cluster.
    let data_start = l.rsvd + NUM_FATS * l.fat_sectors;
    let zero_end = data_start + l.spc;
    let zeros = vec![0u8; (ZERO_CHUNK * SS) as usize];
    let mut lba = 0;
    while lba < zero_end {
        let n = (zero_end - lba).min(ZERO_CHUNK);
        dev.write(lba, &zeros[..(n * SS) as usize])
            .map_err(|_| Error::Io)?;
        lba += n;
    }

    // Boot sector.
    let mut bs = [0u8; SECTOR_SIZE];
    bs[0..3].copy_from_slice(&[0xEB, 0x58, 0x90]);
    bs[3..11].copy_from_slice(b"MSWIN4.1");
    wr16(&mut bs, 0x0B, SECTOR_SIZE as u16);
    bs[0x0D] = l.spc as u8;
    wr16(&mut bs, 0x0E, l.rsvd as u16);
    bs[0x10] = NUM_FATS as u8;
    bs[0x15] = 0xF8; // fixed media
    wr16(&mut bs, 0x18, 63); // sectors per track
    wr16(&mut bs, 0x1A, 255); // heads
    wr32(&mut bs, 0x20, total as u32);
    wr32(&mut bs, 0x24, l.fat_sectors as u32);
    wr32(&mut bs, 0x2C, 2); // root cluster
    wr16(&mut bs, 0x30, FSINFO_SECTOR);
    wr16(&mut bs, 0x32, BACKUP_BOOT_SECTOR);
    bs[0x40] = 0x80; // drive number
    bs[0x42] = 0x29; // extended boot signature
    wr32(&mut bs, 0x43, vol_id);
    bs[0x47..0x52].copy_from_slice(label11.as_ref().unwrap_or(b"NO NAME    "));
    bs[0x52..0x5A].copy_from_slice(b"FAT32   ");
    bs[0x5A..0x5D].copy_from_slice(&[0xF4, 0xEB, 0xFD]); // hlt; jmp $-1
    bs[510] = 0x55;
    bs[511] = 0xAA;

    // FSInfo.
    let mut fsi = [0u8; SECTOR_SIZE];
    wr32(&mut fsi, 0, 0x4161_5252);
    wr32(&mut fsi, 0x1E4, 0x6141_7272);
    wr32(&mut fsi, 0x1E8, (l.clusters - 1) as u32);
    wr32(&mut fsi, 0x1EC, 3);
    wr32(&mut fsi, 0x1FC, 0xAA55_0000);

    let w = |lba: u64, b: &[u8]| dev.write(lba, b).map_err(|_| Error::Io);
    w(0, &bs)?;
    w(FSINFO_SECTOR as u64, &fsi)?;
    w(BACKUP_BOOT_SECTOR as u64, &bs)?;
    w(BACKUP_BOOT_SECTOR as u64 + 1, &fsi)?;

    // FAT[0] = media, FAT[1] = clean/no-error EOC, FAT[2] = root (EOC).
    let mut fat0 = [0u8; SECTOR_SIZE];
    wr32(&mut fat0, 0, 0x0FFF_FFF8);
    wr32(&mut fat0, 4, 0x0FFF_FFFF);
    wr32(&mut fat0, 8, 0x0FFF_FFFF);
    for k in 0..NUM_FATS {
        w(l.rsvd + k * l.fat_sectors, &fat0)?;
    }

    // Volume label entry in the root directory.
    if let Some(lb) = label11 {
        let mut root = [0u8; SECTOR_SIZE];
        let mut e = RawEnt::zeroed();
        e.set_name(&lb);
        e.set_attr(ATTR_VOLUME_ID);
        e.set_modified(crate::time::to_fat(0));
        root[..32].copy_from_slice(&e.0);
        w(data_start, &root)?;
    }
    Ok(())
}
