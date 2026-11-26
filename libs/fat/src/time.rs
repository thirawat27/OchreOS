//! Conversion between unix time and FAT date/time fields (UTC).

/// 1980-01-01 00:00:00 UTC, the earliest representable FAT timestamp.
const FAT_EPOCH: u64 = 315_532_800;

/// A timestamp in FAT on-disk encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FatTime {
    /// `(year-1980) << 9 | month << 5 | day`.
    pub date: u16,
    /// `hour << 11 | minute << 5 | second/2`.
    pub time: u16,
    /// Creation-time refinement in units of 10 ms (0..=199).
    pub tenth: u8,
}

/// Days since 1970-01-01 to (year, month, day). (H. Hinnant's algorithm.)
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// (year, month, day) to days since 1970-01-01.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Encode unix seconds, clamped to the FAT range 1980..=2107.
pub(crate) fn to_fat(unix: u64) -> FatTime {
    let t = unix.max(FAT_EPOCH);
    let days = (t / 86_400) as i64;
    let secs = t % 86_400;
    let (y, m, d) = civil_from_days(days);
    if y > 2107 {
        return FatTime {
            date: (127 << 9) | (12 << 5) | 31,
            time: (23 << 11) | (59 << 5) | 29,
            tenth: 100,
        };
    }
    let (h, mi, s) = (secs / 3600, (secs / 60) % 60, secs % 60);
    FatTime {
        date: (((y - 1980) as u16) << 9) | ((m as u16) << 5) | d as u16,
        time: ((h as u16) << 11) | ((mi as u16) << 5) | (s / 2) as u16,
        tenth: ((s % 2) * 100) as u8,
    }
}

/// Decode FAT date/time to unix seconds (0 if the date field is unset).
/// Out-of-range fields are clamped rather than rejected.
pub(crate) fn from_fat(date: u16, time: u16) -> u64 {
    if date == 0 {
        return 0;
    }
    let y = 1980 + (date >> 9) as i64;
    let m = ((date >> 5) & 0xF).clamp(1, 12) as u32;
    let d = (date & 0x1F).max(1) as u32;
    let h = (time >> 11).min(23) as u64;
    let mi = ((time >> 5) & 0x3F).min(59) as u64;
    let s = ((time & 0x1F) * 2).min(59) as u64;
    let days = days_from_civil(y, m, d);
    days as u64 * 86_400 + h * 3600 + mi * 60 + s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        for &t in &[
            FAT_EPOCH,
            1_000_000_000,
            1_700_000_000,
            1_795_000_001,
            4_000_000_000,
        ] {
            let f = to_fat(t);
            assert_eq!(from_fat(f.date, f.time), t - t % 2);
        }
        assert_eq!(from_fat(to_fat(0).date, to_fat(0).time), FAT_EPOCH);
        let f = to_fat(1_700_000_000); // 2023-11-14 22:13:20 UTC
        assert_eq!(f.date, ((2023 - 1980) << 9) | (11 << 5) | 14);
        assert_eq!(f.time, (22 << 11) | (13 << 5) | 10);
        let max = to_fat(u64::MAX);
        assert_eq!(max.date >> 9, 127);
    }
}
