//! File name handling: validation, 8.3 short names, VFAT long names.

use alloc::string::String;
use alloc::vec::Vec;

use crate::Error;
use crate::dirent::{ENTRY_SIZE, LFN_CHARS, LFN_OFFSETS, NTRES_LOWER_BASE, NTRES_LOWER_EXT, wr16};

/// Maximum long-name length in UTF-16 units.
const MAX_LFN_UNITS: usize = 255;

/// The VFAT checksum of an 11-byte short name, stored in every LFN entry.
pub(crate) fn lfn_checksum(short: &[u8; 11]) -> u8 {
    short.iter().fold(0u8, |sum, &b| {
        (sum >> 1).wrapping_add(sum << 7).wrapping_add(b)
    })
}

/// Characters allowed in a short name (besides bytes >= 0x80, which we never
/// generate).
fn is_short_char(c: u8) -> bool {
    c.is_ascii_uppercase() || c.is_ascii_digit() || b"!#$%&'()-@^_`{}~".contains(&c)
}

/// Human-readable form of a short name (`BASE.EXT`), honouring the NT
/// lowercase flags. Bytes >= 0x80 are interpreted as Latin-1.
pub(crate) fn short_display(name: &[u8; 11], ntres: u8) -> String {
    let base_len = name[..8]
        .iter()
        .rposition(|&b| b != b' ')
        .map_or(0, |p| p + 1);
    let ext_len = name[8..]
        .iter()
        .rposition(|&b| b != b' ')
        .map_or(0, |p| p + 1);
    let mut s = String::with_capacity(12);
    for (i, &b) in name[..base_len].iter().enumerate() {
        let b = if i == 0 && b == 0x05 { 0xE5 } else { b };
        let b = if ntres & NTRES_LOWER_BASE != 0 {
            b.to_ascii_lowercase()
        } else {
            b
        };
        s.push(b as char);
    }
    if ext_len > 0 {
        s.push('.');
        for &b in &name[8..8 + ext_len] {
            let b = if ntres & NTRES_LOWER_EXT != 0 {
                b.to_ascii_lowercase()
            } else {
                b
            };
            s.push(b as char);
        }
    }
    s
}

/// Validate a long file name and return its UTF-16 encoding.
pub(crate) fn validate_long(name: &str) -> Result<Vec<u16>, Error> {
    if name.is_empty() || name == "." || name == ".." || name.ends_with(' ') || name.ends_with('.')
    {
        return Err(Error::InvalidName);
    }
    let bad = |c: char| {
        (c as u32) < 0x20
            || matches!(
                c,
                '"' | '*' | '/' | ':' | '<' | '>' | '?' | '\\' | '|' | '\u{7f}'
            )
    };
    if name.chars().any(bad) {
        return Err(Error::InvalidName);
    }
    let units: Vec<u16> = name.encode_utf16().collect();
    if units.len() > MAX_LFN_UNITS {
        return Err(Error::InvalidName);
    }
    Ok(units)
}

/// If `name` already is a valid upper-case 8.3 name, return its 11-byte form
/// (no long-name entries are needed for it).
pub(crate) fn exact_short(name: &str) -> Option<[u8; 11]> {
    let b = name.as_bytes();
    if b.is_empty() || b.len() > 12 || b[0] == b'.' {
        return None;
    }
    let (base, ext) = match b.iter().position(|&c| c == b'.') {
        Some(p) => (&b[..p], &b[p + 1..]),
        None => (b, &[][..]),
    };
    let dotted = base.len() < b.len();
    if base.is_empty() || base.len() > 8 || ext.len() > 3 || (dotted && ext.is_empty()) {
        return None;
    }
    if !base.iter().chain(ext).all(|&c| is_short_char(c)) {
        return None;
    }
    let mut out = [b' '; 11];
    out[..base.len()].copy_from_slice(base);
    out[8..8 + ext.len()].copy_from_slice(ext);
    Some(out)
}

/// The "basis" short name derived from a long name.
struct Basis {
    base: [u8; 8],
    base_len: usize,
    ext: [u8; 3],
    ext_len: usize,
    /// Information was lost (characters replaced, dropped or truncated).
    lossy: bool,
}

fn basis(name: &str) -> Basis {
    let trimmed = name.trim_start_matches(['.', ' ']);
    let mut lossy = trimmed.len() != name.len();
    let (b, e) = match trimmed.rfind('.') {
        Some(p) => (&trimmed[..p], &trimmed[p + 1..]),
        None => (trimmed, ""),
    };
    let mut conv = |c: char| -> Option<u8> {
        if c == ' ' || c == '.' {
            lossy = true;
            return None;
        }
        if c.is_ascii() {
            let u = (c as u8).to_ascii_uppercase();
            if is_short_char(u) {
                return Some(u);
            }
        }
        lossy = true;
        Some(b'_')
    };
    let mut out = Basis {
        base: [b' '; 8],
        base_len: 0,
        ext: [b' '; 3],
        ext_len: 0,
        lossy: false,
    };
    let mut truncated = false;
    for c in b.chars() {
        if let Some(x) = conv(c) {
            if out.base_len < 8 {
                out.base[out.base_len] = x;
                out.base_len += 1;
            } else {
                truncated = true;
            }
        }
    }
    for c in e.chars() {
        if let Some(x) = conv(c) {
            if out.ext_len < 3 {
                out.ext[out.ext_len] = x;
                out.ext_len += 1;
            } else {
                truncated = true;
            }
        }
    }
    out.lossy = lossy || truncated;
    if out.base_len == 0 {
        out.base[0] = b'_';
        out.base_len = 1;
        out.lossy = true;
    }
    out
}

/// Generate a short name for `name` that does not collide with `existing`.
///
/// Uses the plain basis name when nothing was lost (only the case differs)
/// and it is free, otherwise `BASE~N.EXT` with the smallest free `N`.
pub(crate) fn generate_short(name: &str, existing: &[[u8; 11]]) -> Result<[u8; 11], Error> {
    let b = basis(name);
    let mut cand = [b' '; 11];
    cand[8..8 + b.ext_len].copy_from_slice(&b.ext[..b.ext_len]);
    if !b.lossy {
        cand[..b.base_len].copy_from_slice(&b.base[..b.base_len]);
        if !existing.contains(&cand) {
            return Ok(cand);
        }
    }
    for n in 1..=999_999u32 {
        let mut tail = [0u8; 7];
        let mut digits = [0u8; 6];
        let mut len = 0;
        let mut v = n;
        while v > 0 {
            digits[len] = b'0' + (v % 10) as u8;
            v /= 10;
            len += 1;
        }
        tail[0] = b'~';
        for i in 0..len {
            tail[1 + i] = digits[len - 1 - i];
        }
        let tail_len = len + 1;
        let keep = b.base_len.min(8 - tail_len);
        cand[..8].fill(b' ');
        cand[..keep].copy_from_slice(&b.base[..keep]);
        cand[keep..keep + tail_len].copy_from_slice(&tail[..tail_len]);
        if !existing.contains(&cand) {
            return Ok(cand);
        }
    }
    Err(Error::NoSpace)
}

/// Build the LFN entries for `units`, in on-disk order (highest sequence
/// number first). The short entry follows them.
pub(crate) fn lfn_entries(units: &[u16], checksum: u8) -> Vec<[u8; ENTRY_SIZE]> {
    let n = units.len().div_ceil(LFN_CHARS);
    let mut out = Vec::with_capacity(n);
    for seq in (1..=n).rev() {
        let mut e = [0u8; ENTRY_SIZE];
        e[0] = seq as u8 | if seq == n { 0x40 } else { 0 };
        e[11] = crate::dirent::ATTR_LFN;
        e[13] = checksum;
        for (k, &off) in LFN_OFFSETS.iter().enumerate() {
            let i = (seq - 1) * LFN_CHARS + k;
            let u = match i.cmp(&units.len()) {
                core::cmp::Ordering::Less => units[i],
                core::cmp::Ordering::Equal => 0x0000,
                core::cmp::Ordering::Greater => 0xFFFF,
            };
            wr16(&mut e, off, u);
        }
        out.push(e);
    }
    out
}

/// Decode UTF-16 to a `String`, replacing unpaired surrogates.
pub(crate) fn decode_utf16(units: &[u16]) -> String {
    char::decode_utf16(units.iter().copied())
        .map(|r| r.unwrap_or('\u{FFFD}'))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(n: &[u8; 11]) -> &str {
        core::str::from_utf8(n).unwrap()
    }

    #[test]
    fn exact() {
        assert_eq!(
            exact_short("README.TXT").as_ref().map(s),
            Some("README  TXT")
        );
        assert_eq!(exact_short("A").as_ref().map(s), Some("A          "));
        assert!(exact_short("readme.txt").is_none());
        assert!(exact_short("TOOLONGNAME.TXT").is_none());
        assert!(exact_short("A.B.C").is_none());
        assert!(exact_short(".X").is_none());
        assert!(exact_short("A B").is_none());
        assert!(exact_short("A.TEXT").is_none());
    }

    #[test]
    fn generate() {
        assert_eq!(
            s(&generate_short("Readme.txt", &[]).unwrap()),
            "README  TXT"
        );
        assert_eq!(
            s(&generate_short("Long File Name.text", &[]).unwrap()),
            "LONGFI~1TEX"
        );
        let one = generate_short("Long File Name.text", &[]).unwrap();
        assert_eq!(
            s(&generate_short("Long File Name 2.text", &[one]).unwrap()),
            "LONGFI~2TEX"
        );
        assert_eq!(
            s(&generate_short("เอกสาร.txt", &[]).unwrap()),
            "______~1TXT"
        );
        assert_eq!(s(&generate_short(".bashrc", &[]).unwrap()), "BASHRC~1   ");
        assert_eq!(s(&generate_short("a+b.c", &[]).unwrap()), "A_B~1   C  ");
        let r = *b"README  TXT";
        assert_eq!(
            s(&generate_short("readme.txt", &[r]).unwrap()),
            "README~1TXT"
        );
    }

    #[test]
    fn checksum_and_lfn() {
        // Known value: checksum of "FILENAME TXT" style names is deterministic;
        // verify against a manual computation.
        let n = *b"LONGFI~1TXT";
        let mut sum: u8 = 0;
        for &b in &n {
            sum = (if sum & 1 != 0 { 0x80u8 } else { 0 })
                .wrapping_add(sum >> 1)
                .wrapping_add(b);
        }
        assert_eq!(lfn_checksum(&n), sum);
        let units: Vec<u16> = "abcdefghijklmn".encode_utf16().collect();
        let e = lfn_entries(&units, 7);
        assert_eq!(e.len(), 2);
        assert_eq!(e[0][0], 0x42);
        assert_eq!(e[1][0], 0x01);
        assert_eq!(crate::dirent::rd16(&e[0], 1), 'n' as u16);
        assert_eq!(crate::dirent::rd16(&e[0], 3), 0);
        assert_eq!(crate::dirent::rd16(&e[0], 5), 0xFFFF);
    }

    #[test]
    fn validate() {
        assert!(validate_long("ok name.txt").is_ok());
        assert!(validate_long("เอกสาร.txt").is_ok());
        for bad in ["", ".", "..", "a/b", "a:b", "trail.", "trail ", "a\u{1}"] {
            assert_eq!(validate_long(bad), Err(Error::InvalidName), "{bad:?}");
        }
        let long: String = core::iter::repeat_n('x', 256).collect();
        assert!(validate_long(&long).is_err());
    }
}
