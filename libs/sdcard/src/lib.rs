//! SD memory cards, the parts that need no hardware: how commands are
//! encoded for an SD host controller, and how the card's answers and
//! registers are decoded. Written from the SD Association's simplified
//! specifications: Physical Layer 9.00 (commands, responses, OCR, CSD, card
//! status) and SD Host Controller 4.20 (the Command and Clock Control
//! registers, where responses land in the Response registers).
//!
//! Everything the card reports is checked before use: a CSD with an unknown
//! structure or a capacity of zero, an OCR without a voltage the host can
//! give, card status error bits, and block numbers whose byte address does
//! not fit a standard-capacity card's 32-bit argument are refused.
#![cfg_attr(not(test), no_std)]

/// Response types (Physical Layer 4.9).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resp {
    None,
    /// Normal response: card status.
    R1,
    /// R1 with busy signalled on DAT0.
    R1b,
    /// CID or CSD register (136 bits).
    R2,
    /// OCR register (no CRC, no command index).
    R3,
    /// Published RCA.
    R6,
    /// Card interface condition.
    R7,
}

/// The host controller's Command register (offset 0Eh): response type
/// (bits 1:0), CRC check (3), index check (4), data present (5), index (13:8).
pub fn command_register(index: u8, resp: Resp, data: bool) -> u16 {
    let (kind, crc, idx) = match resp {
        Resp::None => (0b00, false, false),
        Resp::R2 => (0b01, true, false),
        Resp::R3 => (0b10, false, false),
        Resp::R1 | Resp::R6 | Resp::R7 => (0b10, true, true),
        Resp::R1b => (0b11, true, true),
    };
    ((index as u16 & 0x3f) << 8) | (data as u16) << 5 | (idx as u16) << 4 | (crc as u16) << 3 | kind
}

/// Commands used by the driver (Physical Layer 4.7.4).
pub mod cmd {
    pub const GO_IDLE_STATE: u8 = 0;
    pub const ALL_SEND_CID: u8 = 2;
    pub const SEND_RELATIVE_ADDR: u8 = 3;
    pub const SELECT_CARD: u8 = 7;
    pub const SEND_IF_COND: u8 = 8;
    pub const SEND_CSD: u8 = 9;
    pub const STOP_TRANSMISSION: u8 = 12;
    pub const SEND_STATUS: u8 = 13;
    pub const SET_BLOCKLEN: u8 = 16;
    pub const READ_MULTIPLE_BLOCK: u8 = 18;
    pub const WRITE_MULTIPLE_BLOCK: u8 = 25;
    pub const APP_CMD: u8 = 55;
    /// Application commands (after APP_CMD).
    pub const SET_BUS_WIDTH: u8 = 6;
    pub const SD_SEND_OP_COND: u8 = 41;
}

/// SEND_IF_COND argument: 2.7-3.6 V and the check pattern AAh.
pub const IF_COND_ARG: u32 = 0x1aa;

/// Whether an R7 answer to [`IF_COND_ARG`] echoes the voltage and pattern.
pub fn if_cond_ok(r7: u32) -> bool {
    r7 & 0xfff == IF_COND_ARG
}

/// ACMD41 argument: host capacity support (HCS, bit 30) when the card
/// answered SEND_IF_COND, and the 3.2-3.4 V window the host supplies.
pub fn op_cond_arg(v2: bool) -> u32 {
    (if v2 { 1 << 30 } else { 0 }) | OCR_3V3
}

/// OCR bits 20 and 21: 3.2-3.3 V and 3.3-3.4 V.
pub const OCR_3V3: u32 = 0x0030_0000;

/// A decoded OCR (R3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ocr {
    /// Power-up finished (bit 31); until then the card is still busy.
    pub ready: bool,
    /// Card capacity status (bit 30): a high or extended capacity card,
    /// addressed in 512-byte blocks.
    pub high_capacity: bool,
    /// The card works at 3.3 V.
    pub voltage_ok: bool,
}

impl Ocr {
    pub fn parse(r3: u32) -> Ocr {
        Ocr { ready: r3 & (1 << 31) != 0, high_capacity: r3 & (1 << 30) != 0, voltage_ok: r3 & OCR_3V3 != 0 }
    }
}

/// Card status bits that report an error (Physical Layer 4.10.1, table
/// 4-42: OUT_OF_RANGE .. CSD_OVERWRITE, WP_ERASE_SKIP, AKE_SEQ_ERROR).
pub const STATUS_ERRORS: u32 = 0xfff9_8008;
/// READY_FOR_DATA.
pub const STATUS_READY: u32 = 1 << 8;

/// CURRENT_STATE of an R1 card status (bits 12:9): 4 is `tran`.
pub fn current_state(r1: u32) -> u8 {
    ((r1 >> 9) & 0xf) as u8
}
pub const STATE_TRAN: u8 = 4;

/// The relative card address from an R6 answer, if the status part
/// (bits 15:0, a shortened card status) reports no error.
pub fn rca_from_r6(r6: u32) -> Option<u16> {
    // R6 status bits 15, 14 and 13 are COM_CRC_ERROR, ILLEGAL_COMMAND and ERROR.
    let rca = (r6 >> 16) as u16;
    if r6 & 0xe000 != 0 || rca == 0 { None } else { Some(rca) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CsdError {
    /// CSD_STRUCTURE 2 or 3 (reserved for SD memory cards).
    UnknownStructure(u8),
    /// The fields give a capacity of zero or one too large to be real.
    BadCapacity,
}

/// What the driver needs from the CSD register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Csd {
    /// 0: standard capacity (CSD 1.0), 1: high/extended capacity (CSD 2.0).
    pub version: u8,
    /// Capacity in bytes.
    pub bytes: u64,
    /// PERM_WRITE_PROTECT or TMP_WRITE_PROTECT.
    pub write_protected: bool,
}

impl Csd {
    /// Decode a CSD from the host controller's four Response registers
    /// (Response 0 first). The controller drops the CRC byte, so register
    /// bit `n` holds CSD bit `n + 8`.
    pub fn parse(resp: [u32; 4]) -> Result<Csd, CsdError> {
        let r = resp[0] as u128 | (resp[1] as u128) << 32 | (resp[2] as u128) << 64 | (resp[3] as u128) << 96;
        let bits = |hi: u32, lo: u32| -> u64 { ((r >> (lo - 8)) & ((1u128 << (hi - lo + 1)) - 1)) as u64 };
        let version = bits(127, 126) as u8;
        let bytes = match version {
            0 => {
                let c_size = bits(73, 62);
                let mult = bits(49, 47);
                let read_bl_len = bits(83, 80);
                // READ_BL_LEN is 9, 10 or 11 (512 to 2048 bytes) on real cards.
                if !(9..=11).contains(&read_bl_len) {
                    return Err(CsdError::BadCapacity);
                }
                (c_size + 1) << (mult + 2 + read_bl_len)
            }
            1 => {
                let c_size = bits(69, 48);
                (c_size + 1) * 512 * 1024
            }
            v => return Err(CsdError::UnknownStructure(v)),
        };
        // SDUC cards (CSD 2.0 with more C_SIZE bits) are not supported; 2 TiB
        // is the most CSD 2.0 can describe.
        if bytes == 0 || bytes > 2 << 40 {
            return Err(CsdError::BadCapacity);
        }
        Ok(Csd { version, bytes, write_protected: bits(13, 12) != 0 })
    }
}

/// The product name (PNM, CID bits 103:64, five ASCII characters) from the
/// Response registers holding the CID; other bytes become `?`.
pub fn cid_product(resp: [u32; 4]) -> [u8; 5] {
    let r = resp[0] as u128 | (resp[1] as u128) << 32 | (resp[2] as u128) << 64 | (resp[3] as u128) << 96;
    let mut out = [0u8; 5];
    for (i, o) in out.iter_mut().enumerate() {
        let c = (r >> (103 - 8 * i as u32 - 7 - 8)) as u8;
        *o = if c.is_ascii_graphic() || c == b' ' { c } else { b'?' };
    }
    out
}

/// The address argument of a read or write of the 512-byte block `lba`:
/// the block number on high-capacity cards, the byte offset on
/// standard-capacity ones. `None` when it does not fit 32 bits.
pub fn block_address(lba: u64, high_capacity: bool) -> Option<u32> {
    let a = if high_capacity { lba } else { lba.checked_mul(512)? };
    u32::try_from(a).ok()
}

/// The Clock Control register's frequency select bits for at most
/// `target_hz` from a base clock of `base_hz`: a power-of-two divisor up
/// to 256 for controllers of version 2.00 and older (bits 15:8), any even
/// divisor up to 2046 in the 10-bit divided clock mode of version 3.00
/// (bits 15:8 low, 7:6 high). Returns (register bits, resulting Hz).
pub fn clock_divider(base_hz: u32, target_hz: u32, v3: bool) -> (u16, u32) {
    if target_hz == 0 || base_hz <= target_hz {
        return (0, base_hz);
    }
    if v3 {
        // SDCLK = base / (2 * m), m in 1..=1023.
        let m = base_hz.div_ceil(2 * target_hz).clamp(1, 1023);
        let bits = ((m & 0xff) << 8) as u16 | (((m >> 8) & 3) << 6) as u16;
        (bits, base_hz / (2 * m))
    } else {
        let mut div = 2u32;
        while div < 256 && base_hz / div > target_hz {
            div *= 2;
        }
        (((div / 2) << 8) as u16, base_hz / div)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Put CSD fields into Response register form (CSD bit n at bit n - 8).
    fn csd(fields: &[(u32, u32, u128)]) -> [u32; 4] {
        let mut r = 0u128;
        for &(hi, lo, v) in fields {
            assert!(v < 1 << (hi - lo + 1));
            r |= v << (lo - 8);
        }
        [r as u32, (r >> 32) as u32, (r >> 64) as u32, (r >> 96) as u32]
    }

    #[test]
    fn command_encoding() {
        assert_eq!(command_register(0, Resp::None, false), 0x0000);
        assert_eq!(command_register(8, Resp::R7, false), 0x081a);
        assert_eq!(command_register(41, Resp::R3, false), 0x2902);
        assert_eq!(command_register(2, Resp::R2, false), 0x0209);
        assert_eq!(command_register(7, Resp::R1b, false), 0x071b);
        assert_eq!(command_register(18, Resp::R1, true), 0x123a);
        // Indices are 6 bits; nothing spills into other fields.
        assert_eq!(command_register(0x7f, Resp::None, false), 0x3f00);
    }

    #[test]
    fn standard_capacity_csd() {
        // 64 MiB: READ_BL_LEN 9, C_SIZE 4095, C_SIZE_MULT 3 -> 4096 * 32 * 512.
        let c = Csd::parse(csd(&[(127, 126, 0), (83, 80, 9), (73, 62, 4095), (49, 47, 3)])).unwrap();
        assert_eq!(c, Csd { version: 0, bytes: 64 << 20, write_protected: false });
        // 2 GiB with 1024-byte blocks.
        let c = Csd::parse(csd(&[(83, 80, 10), (73, 62, 4095), (49, 47, 7)])).unwrap();
        assert_eq!(c.bytes, 2 << 30);
        // Write protection, permanent or temporary.
        assert!(Csd::parse(csd(&[(83, 80, 9), (73, 62, 10), (13, 13, 1)])).unwrap().write_protected);
        assert!(Csd::parse(csd(&[(83, 80, 9), (73, 62, 10), (12, 12, 1)])).unwrap().write_protected);
    }

    #[test]
    fn high_capacity_csd() {
        // C_SIZE 7579 -> 7580 * 512 KiB (a "4 GB" card).
        let c = Csd::parse(csd(&[(127, 126, 1), (69, 48, 7579)])).unwrap();
        assert_eq!(c, Csd { version: 1, bytes: 7580 * 512 * 1024, write_protected: false });
        let c = Csd::parse(csd(&[(127, 126, 1), (69, 48, (1 << 22) - 1)])).unwrap();
        assert_eq!(c.bytes, 2 << 40);
    }

    #[test]
    fn bad_csds_are_refused() {
        assert_eq!(Csd::parse(csd(&[(127, 126, 2)])), Err(CsdError::UnknownStructure(2)));
        assert_eq!(Csd::parse(csd(&[(127, 126, 3), (69, 48, 100)])), Err(CsdError::UnknownStructure(3)));
        // READ_BL_LEN 0 and 15 are not block lengths of an SD card.
        assert_eq!(Csd::parse(csd(&[(83, 80, 0), (73, 62, 4095)])), Err(CsdError::BadCapacity));
        assert_eq!(Csd::parse(csd(&[(83, 80, 15), (73, 62, 4095), (49, 47, 7)])), Err(CsdError::BadCapacity));
        // All ones: structure 3.
        assert!(Csd::parse([u32::MAX; 4]).is_err());
        // All zeros: CSD 1.0 with READ_BL_LEN 0.
        assert!(Csd::parse([0; 4]).is_err());
    }

    #[test]
    fn ocr_and_if_cond() {
        assert!(if_cond_ok(0x1aa));
        assert!(if_cond_ok(0xff00_01aa));
        assert!(!if_cond_ok(0x1ab));
        assert!(!if_cond_ok(0x2aa));
        assert!(!if_cond_ok(0));
        assert_eq!(op_cond_arg(true), 0x4030_0000);
        assert_eq!(op_cond_arg(false), 0x0030_0000);
        assert_eq!(Ocr::parse(0xc0ff_8000), Ocr { ready: true, high_capacity: true, voltage_ok: true });
        assert_eq!(Ocr::parse(0x00ff_8000), Ocr { ready: false, high_capacity: false, voltage_ok: true });
        assert!(!Ocr::parse(0x8000_0080).voltage_ok);
    }

    #[test]
    fn card_status() {
        assert_eq!(current_state(0x0900), STATE_TRAN);
        assert_eq!(current_state(0x0700), 3);
        assert_eq!(0x0900 & STATUS_ERRORS, 0);
        // OUT_OF_RANGE, ADDRESS_ERROR, WP_VIOLATION, ILLEGAL_COMMAND, ERROR.
        for bit in [31, 30, 26, 22, 19] {
            assert_ne!((1u32 << bit) & STATUS_ERRORS, 0, "bit {bit}");
        }
        // READY_FOR_DATA and APP_CMD are not errors.
        assert_eq!((STATUS_READY | 1 << 5) & STATUS_ERRORS, 0);
        assert_eq!(rca_from_r6(0x1234_0500), Some(0x1234));
        assert_eq!(rca_from_r6(0x1234_8500), None);
        assert_eq!(rca_from_r6(0x1234_4000), None);
        assert_eq!(rca_from_r6(0x0000_0500), None);
    }

    #[test]
    fn product_name() {
        let mut fields = Vec::new();
        for (i, c) in b"QEMU!".iter().enumerate() {
            let hi = 103 - 8 * i as u32;
            fields.push((hi, hi - 7, *c as u128));
        }
        assert_eq!(&cid_product(csd(&fields)), b"QEMU!");
        assert_eq!(&cid_product(csd(&[(103, 96, 0x07), (95, 88, 0xff), (87, 80, b'a' as u128)])), b"??a??");
    }

    #[test]
    fn addresses() {
        assert_eq!(block_address(3, false), Some(1536));
        assert_eq!(block_address(3, true), Some(3));
        // A 4 GiB offset does not fit a standard-capacity card's argument.
        assert_eq!(block_address(1 << 23, false), None);
        assert_eq!(block_address((1 << 23) - 1, false), Some(u32::MAX - 511));
        assert_eq!(block_address(u32::MAX as u64, true), Some(u32::MAX));
        assert_eq!(block_address(1 << 32, true), None);
        assert_eq!(block_address(u64::MAX, false), None);
    }

    #[test]
    fn clocks() {
        // QEMU's controller: 52 MHz base. 400 kHz for identification.
        assert_eq!(clock_divider(52_000_000, 400_000, false), (0x8000, 203_125));
        assert_eq!(clock_divider(52_000_000, 25_000_000, false), (0x0200, 13_000_000));
        let (bits, hz) = clock_divider(52_000_000, 400_000, true);
        assert!(hz <= 400_000 && hz > 390_000, "{hz}");
        assert_eq!(bits, (65 << 8) as u16);
        assert_eq!(clock_divider(200_000_000, 100_000, true).0, ((1000 & 0xff) << 8 | (1000 >> 8) << 6) as u16);
        // Too slow a target is clamped to the largest divisor, never 0 (no division).
        assert_eq!(clock_divider(52_000_000, 1, false).1, 52_000_000 / 256);
        assert_eq!(clock_divider(52_000_000, 1, true).1, 52_000_000 / 2046);
        assert_eq!(clock_divider(10_000_000, 25_000_000, false), (0, 10_000_000));
        assert_eq!(clock_divider(10_000_000, 0, true), (0, 10_000_000));
    }
}
