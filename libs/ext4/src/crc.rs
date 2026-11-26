//! Checksums used by ext4 and jbd2.
//!
//! ext4 uses CRC32C (Castagnoli) *without* the customary final inversion:
//! every on-disk checksum is `crc32c_le(seed, data)` where the running value
//! is passed through unchanged (like the Linux `crc32c()` helper). Group
//! descriptors of file systems with `gdt_csum` (but not `metadata_csum`) use
//! CRC16 (poly 0x8005, reflected).

const fn crc32c_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0x82F6_3B78 } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

/// Slicing-by-8 tables (8 x 256 entries).
const fn crc32c_tables8() -> [[u32; 256]; 8] {
    let base = crc32c_table();
    let mut t = [[0u32; 256]; 8];
    t[0] = base;
    let mut i = 0;
    while i < 256 {
        let mut k = 1;
        while k < 8 {
            let prev = t[k - 1][i];
            t[k][i] = (prev >> 8) ^ base[(prev & 0xff) as usize];
            k += 1;
        }
        i += 1;
    }
    t
}

static CRC32C: [[u32; 256]; 8] = crc32c_tables8();

/// Raw CRC32C update (no pre/post inversion), as used by ext4/jbd2.
pub fn crc32c_le(mut crc: u32, data: &[u8]) -> u32 {
    let t = &CRC32C;
    let mut chunks = data.chunks_exact(8);
    for c in &mut chunks {
        let lo = crc ^ u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
        let hi = u32::from_le_bytes([c[4], c[5], c[6], c[7]]);
        crc = t[7][(lo & 0xff) as usize]
            ^ t[6][((lo >> 8) & 0xff) as usize]
            ^ t[5][((lo >> 16) & 0xff) as usize]
            ^ t[4][(lo >> 24) as usize]
            ^ t[3][(hi & 0xff) as usize]
            ^ t[2][((hi >> 8) & 0xff) as usize]
            ^ t[1][((hi >> 16) & 0xff) as usize]
            ^ t[0][(hi >> 24) as usize];
    }
    for &b in chunks.remainder() {
        crc = (crc >> 8) ^ t[0][((crc ^ b as u32) & 0xff) as usize];
    }
    crc
}

const fn crc16_table() -> [u16; 256] {
    let mut t = [0u16; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u16;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xA001 } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

static CRC16: [u16; 256] = crc16_table();

/// CRC16 (ANSI, reflected) update as used for `gdt_csum` group descriptors.
pub fn crc16(mut crc: u16, data: &[u8]) -> u16 {
    for &b in data {
        crc = (crc >> 8) ^ CRC16[((crc ^ b as u16) & 0xff) as usize];
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32c_known_value() {
        // Standard CRC32C("123456789") = 0xE3069283 (with inversions).
        assert_eq!(!crc32c_le(!0, b"123456789"), 0xE306_9283);
        // Slicing path and byte path agree.
        let data: Vec<u8> = (0..1000u32).map(|i| (i * 7 + 3) as u8).collect();
        let mut byte = !0u32;
        for &b in &data {
            byte = crc32c_le(byte, &[b]);
        }
        assert_eq!(byte, crc32c_le(!0, &data));
    }

    #[test]
    fn crc16_known_value() {
        // CRC-16/ARC("123456789") = 0xBB3D.
        assert_eq!(crc16(0, b"123456789"), 0xBB3D);
    }
}
