//! Zip, tar and gzip archives: listing, extracting and creating.
//!
//! Written from PKWARE's .ZIP File Format Specification (APPNOTE 6.3), the
//! POSIX ustar format with pax extended headers and GNU long names, and
//! RFC 1952 (gzip) / RFC 1951 (deflate, through `miniz_oxide`).
//!
//! Archives come from anywhere, so reading is defensive: every offset and
//! size is checked against the data, checksums are verified, decompression
//! stops at a size limit (no "zip bombs"), and every name goes through
//! [`safe_path`], which refuses absolute paths and `..` so nothing can be
//! written outside the folder an archive is extracted to.
#![no_std]

extern crate alloc;

use alloc::string::{String, ToString};
use alloc::vec::Vec;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Not an archive of a known kind.
    UnknownFormat,
    /// The data ends early or a structure points outside it.
    Truncated,
    /// A checksum (CRC-32, tar header sum) does not match.
    Checksum,
    /// A feature this reader does not handle (encryption, zip64, an
    /// unknown compression method); the text says which.
    Unsupported(&'static str),
    /// An entry name that is absolute, has `..`, or is otherwise unusable.
    UnsafePath(String),
    /// Unpacking would pass the size limit.
    TooLarge,
    /// Damaged compressed data.
    Corrupt,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match self {
            Error::UnknownFormat => write!(f, "not a zip, tar or gzip archive"),
            Error::Truncated => write!(f, "the archive is cut short or damaged"),
            Error::Checksum => write!(f, "a checksum does not match (the archive is damaged)"),
            Error::Unsupported(what) => write!(f, "not supported: {what}"),
            Error::UnsafePath(p) => write!(f, "unsafe file name in the archive: {p}"),
            Error::TooLarge => write!(f, "the contents are larger than allowed"),
            Error::Corrupt => write!(f, "the compressed data is damaged"),
        }
    }
}

pub type Result<T> = core::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Zip,
    Tar,
    TarGz,
    Gz,
}

impl Kind {
    /// Guess from the first bytes (and, for plain tar, the header sum).
    pub fn detect(data: &[u8]) -> Option<Kind> {
        if data.starts_with(b"PK\x03\x04") || data.starts_with(b"PK\x05\x06") {
            Some(Kind::Zip)
        } else if data.starts_with(&[0x1f, 0x8b]) {
            Some(Kind::Gz)
        } else if data.len() >= 512 && tar_checksum_ok(&data[..512]) {
            Some(Kind::Tar)
        } else {
            None
        }
    }
}

/// One file or folder in an archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Relative path with `/` separators (already checked by [`safe_path`]).
    pub name: String,
    pub is_dir: bool,
    /// Uncompressed size.
    pub size: u64,
    /// Unix time, 0 if unknown.
    pub mtime: u64,
    /// Permission bits, 0 if unknown.
    pub mode: u32,
    /// Symbolic links and other special entries are listed but have no data.
    pub special: bool,
}

/// Limits for reading untrusted archives.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Total uncompressed bytes.
    pub max_total: u64,
    pub max_entries: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits { max_total: 1 << 30, max_entries: 100_000 }
    }
}

// ---- names ---------------------------------------------------------------------

/// The relative path an entry named `name` is extracted to, or
/// `UnsafePath`: absolute names (`/x`, `C:x`, `\\x`), `..` anywhere, NUL or
/// other control characters, and names that are empty once `.` parts are
/// removed are refused. Backslashes count as separators.
pub fn safe_path(name: &str) -> Result<String> {
    let bad = || Error::UnsafePath(name.chars().filter(|c| !c.is_control()).collect());
    if name.is_empty() || name.chars().any(|c| c.is_control()) {
        return Err(bad());
    }
    let n = name.replace('\\', "/");
    let b = n.as_bytes();
    if n.starts_with('/') || (b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic()) {
        return Err(bad());
    }
    let mut parts = Vec::new();
    for p in n.split('/') {
        match p {
            "" | "." => {}
            ".." => return Err(bad()),
            p if p.len() > 255 => return Err(bad()),
            p => parts.push(p),
        }
    }
    if parts.is_empty() {
        return Err(bad());
    }
    Ok(parts.join("/"))
}

// ---- CRC-32 (IEEE 802.3, as zip and gzip use) -------------------------------------

const CRC_TABLE: [u32; 256] = {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
};

pub fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c = CRC_TABLE[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8);
    }
    !c
}

// ---- little helpers -------------------------------------------------------------------

fn le16(d: &[u8], at: usize) -> Result<u16> {
    d.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]])).ok_or(Error::Truncated)
}

fn le32(d: &[u8], at: usize) -> Result<u32> {
    d.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok_or(Error::Truncated)
}

fn slice(d: &[u8], at: usize, len: usize) -> Result<&[u8]> {
    at.checked_add(len).and_then(|end| d.get(at..end)).ok_or(Error::Truncated)
}

/// Inflate raw deflate data, refusing output past `limit` bytes.
fn inflate(data: &[u8], limit: usize) -> Result<Vec<u8>> {
    miniz_oxide::inflate::decompress_to_vec_with_limit(data, limit).map_err(|e| match e.status {
        miniz_oxide::inflate::TINFLStatus::HasMoreOutput => Error::TooLarge,
        _ => Error::Corrupt,
    })
}

fn deflate(data: &[u8]) -> Vec<u8> {
    miniz_oxide::deflate::compress_to_vec(data, 6)
}

/// DOS date and time (zip) to Unix time; 0 when not a valid date.
fn dos_to_unix(date: u16, time: u16) -> u64 {
    let (y, m, d) = (1980 + (date >> 9) as i64, ((date >> 5) & 15) as i64, (date & 31) as i64);
    let (h, mi, s) = ((time >> 11) as i64, ((time >> 5) & 63) as i64, ((time & 31) * 2) as i64);
    if !(1..=12).contains(&m) || d == 0 {
        return 0;
    }
    let days = days_from_civil(y, m, d);
    (days * 86400 + h * 3600 + mi * 60 + s).max(0) as u64
}

fn unix_to_dos(t: u64) -> (u16, u16) {
    let days = (t / 86400) as i64;
    let (y, m, d) = civil_from_days(days);
    if y < 1980 {
        return (0x21, 0); // 1980-01-01
    }
    let s = t % 86400;
    let date = (((y - 1980).min(127) as u16) << 9) | ((m as u16) << 5) | d as u16;
    let time = (((s / 3600) as u16) << 11) | ((((s / 60) % 60) as u16) << 5) | ((s % 60) / 2) as u16;
    (date, time)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { yoe + era * 400 + 1 } else { yoe + era * 400 }, m, d)
}

// ---- reading ------------------------------------------------------------------------------

/// An opened archive: its entries and, for each, a way to get the data.
pub struct Archive<'a> {
    pub kind: Kind,
    pub entries: Vec<Entry>,
    data: Vec<Source<'a>>,
    limits: Limits,
}

enum Source<'a> {
    None,
    /// Stored bytes.
    Raw(&'a [u8]),
    /// Bytes owned by the archive (a decompressed tar.gz).
    Owned(usize, usize),
    /// Zip entry: compressed bytes, method, CRC, uncompressed size.
    Zip(&'a [u8], u16, u32, u64),
}

/// Inflated tar.gz contents kept alive for `Source::Owned`.
pub struct Opened<'a> {
    archive: Archive<'a>,
    owned: Vec<u8>,
}

impl<'a> Opened<'a> {
    pub fn archive(&self) -> &Archive<'a> {
        &self.archive
    }
    pub fn entries(&self) -> &[Entry] {
        &self.archive.entries
    }
    pub fn kind(&self) -> Kind {
        self.archive.kind
    }
    /// The contents of entry `i` (empty for folders and special entries).
    pub fn read(&self, i: usize) -> Result<Vec<u8>> {
        match self.archive.data.get(i).ok_or(Error::Truncated)? {
            Source::Owned(at, len) => Ok(self.owned[*at..*at + *len].to_vec()),
            _ => self.archive.read(i),
        }
    }
}

impl<'a> Archive<'a> {
    /// The contents of entry `i` (empty for folders and special entries).
    pub fn read(&self, i: usize) -> Result<Vec<u8>> {
        match self.data.get(i).ok_or(Error::Truncated)? {
            Source::None => Ok(Vec::new()),
            Source::Raw(d) => Ok(d.to_vec()),
            Source::Owned(..) => Err(Error::Truncated),
            Source::Zip(d, method, crc, size) => {
                let limit = (*size).min(self.limits.max_total) as usize;
                if *size > self.limits.max_total {
                    return Err(Error::TooLarge);
                }
                let out = match method {
                    0 => d.to_vec(),
                    8 => inflate(d, limit)?,
                    _ => return Err(Error::Unsupported("compression method")),
                };
                if out.len() as u64 != *size {
                    return Err(Error::Corrupt);
                }
                if crc32(&out) != *crc {
                    return Err(Error::Checksum);
                }
                Ok(out)
            }
        }
    }
}

/// Open any supported archive (`.zip`, `.tar`, `.tar.gz`/`.tgz`, or a single
/// gzip-compressed file, listed as one entry named `name` without `.gz`).
pub fn open<'a>(data: &'a [u8], name: &str, limits: Limits) -> Result<Opened<'a>> {
    match Kind::detect(data).ok_or(Error::UnknownFormat)? {
        Kind::Zip => Ok(Opened { archive: read_zip(data, limits)?, owned: Vec::new() }),
        Kind::Tar => Ok(Opened { archive: read_tar(data, limits, Kind::Tar)?, owned: Vec::new() }),
        _ => {
            let raw = gunzip(data, limits.max_total)?;
            if raw.len() >= 512 && tar_checksum_ok(&raw[..512]) {
                // Entries point into `raw`, which moves into the result.
                let owned = raw;
                let (entries, data) = {
                    let Archive { entries, data: srcs, .. } = read_tar(&owned, limits, Kind::TarGz)?;
                    let base = owned.as_ptr() as usize;
                    let data: Vec<Source<'a>> = srcs
                        .iter()
                        .map(|s| match s {
                            Source::Raw(d) => Source::Owned(d.as_ptr() as usize - base, d.len()),
                            _ => Source::None,
                        })
                        .collect();
                    (entries, data)
                };
                let archive = Archive { kind: Kind::TarGz, entries, data, limits };
                return Ok(Opened { archive, owned });
            }
            let base = name.rsplit('/').next().unwrap_or(name);
            let inner = base.strip_suffix(".gz").filter(|s| !s.is_empty()).unwrap_or("data");
            let entry = Entry { name: safe_path(inner)?, is_dir: false, size: raw.len() as u64, mtime: 0, mode: 0, special: false };
            let archive = Archive { kind: Kind::Gz, entries: alloc::vec![entry], data: alloc::vec![Source::Owned(0, raw.len())], limits };
            Ok(Opened { archive, owned: raw })
        }
    }
}

// ---- zip -------------------------------------------------------------------------------------

fn read_zip(d: &[u8], limits: Limits) -> Result<Archive<'_>> {
    // End of central directory: 22 bytes plus a comment of up to 65535.
    let start = d.len().saturating_sub(22 + 65535);
    let eocd = (start..d.len().saturating_sub(21)).rev().find(|&i| d[i..].starts_with(b"PK\x05\x06")).ok_or(Error::Truncated)?;
    let count = le16(d, eocd + 10)? as usize;
    let cd_size = le32(d, eocd + 12)? as usize;
    let cd_off = le32(d, eocd + 16)? as usize;
    if count == 0xffff || cd_off == 0xffff_ffff || cd_size == 0xffff_ffff {
        return Err(Error::Unsupported("zip64"));
    }
    if count > limits.max_entries {
        return Err(Error::TooLarge);
    }
    slice(d, cd_off, cd_size)?;
    let (mut entries, mut data) = (Vec::new(), Vec::new());
    let mut p = cd_off;
    let mut total = 0u64;
    for _ in 0..count {
        if le32(d, p)? != 0x0201_4b50 {
            return Err(Error::Truncated);
        }
        let flags = le16(d, p + 8)?;
        let method = le16(d, p + 10)?;
        let (time, date) = (le16(d, p + 12)?, le16(d, p + 14)?);
        let crc = le32(d, p + 16)?;
        let csize = le32(d, p + 20)? as u64;
        let usize_ = le32(d, p + 24)? as u64;
        let (nlen, xlen, clen) = (le16(d, p + 28)? as usize, le16(d, p + 30)? as usize, le16(d, p + 32)? as usize);
        let ext_attr = le32(d, p + 38)?;
        let local = le32(d, p + 42)? as usize;
        let raw_name = slice(d, p + 46, nlen)?;
        p = p + 46 + nlen + xlen + clen;
        if csize == 0xffff_ffff || usize_ == 0xffff_ffff || local == 0xffff_ffff {
            return Err(Error::Unsupported("zip64"));
        }
        if flags & 1 != 0 {
            return Err(Error::Unsupported("encrypted entries"));
        }
        // Names are UTF-8 (flag bit 11) or code page 437; non-UTF-8 bytes are replaced.
        let name = String::from_utf8_lossy(raw_name).to_string();
        let is_dir = name.ends_with('/');
        let name = safe_path(&name)?;
        let mode = ext_attr >> 16;
        let special = mode & 0o170000 == 0o120000;
        total = total.saturating_add(usize_);
        if total > limits.max_total {
            return Err(Error::TooLarge);
        }
        // The local header has its own (possibly different) name and extra lengths.
        if le32(d, local)? != 0x0403_4b50 {
            return Err(Error::Truncated);
        }
        let lskip = 30 + le16(d, local + 26)? as usize + le16(d, local + 28)? as usize;
        let body = slice(d, local + lskip, csize as usize)?;
        if method != 0 && method != 8 {
            return Err(Error::Unsupported("compression method"));
        }
        entries.push(Entry { name, is_dir, size: usize_, mtime: dos_to_unix(date, time), mode: mode & 0o7777, special });
        data.push(if is_dir || special { Source::None } else { Source::Zip(body, method, crc, usize_) });
    }
    Ok(Archive { kind: Kind::Zip, entries, data, limits })
}

// ---- tar --------------------------------------------------------------------------------------

fn tar_checksum_ok(h: &[u8]) -> bool {
    let want = octal(&h[148..156]);
    let sum: u64 = h.iter().enumerate().map(|(i, &b)| if (148..156).contains(&i) { b' ' as u64 } else { b as u64 }).sum();
    want == Some(sum)
}

/// An octal field (NUL or space ended), or a GNU base-256 number.
fn octal(f: &[u8]) -> Option<u64> {
    if f.first().is_some_and(|&b| b & 0x80 != 0) {
        let mut v: u64 = (f[0] & 0x7f) as u64;
        for &b in &f[1..] {
            v = v.checked_mul(256)?.checked_add(b as u64)?;
        }
        return Some(v);
    }
    let s: &[u8] = &f[f.iter().position(|&b| b != b' ').unwrap_or(f.len())..];
    let end = s.iter().position(|&b| b == 0 || b == b' ').unwrap_or(s.len());
    let mut v: u64 = 0;
    for &b in &s[..end] {
        if !(b'0'..=b'7').contains(&b) {
            return None;
        }
        v = v.checked_mul(8)?.checked_add((b - b'0') as u64)?;
    }
    Some(v)
}

fn cstr(b: &[u8]) -> String {
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..n]).to_string()
}

/// `path=...` from a pax extended header ("length key=value\n" records).
fn pax_path(rec: &[u8]) -> Option<String> {
    let mut p = 0;
    while p < rec.len() {
        let sp = rec[p..].iter().position(|&b| b == b' ')? + p;
        let len: usize = core::str::from_utf8(&rec[p..sp]).ok()?.parse().ok()?;
        let end = p.checked_add(len).filter(|&e| e <= rec.len() && e > sp)?;
        let kv = &rec[sp + 1..end - 1];
        if let Some(v) = kv.strip_prefix(b"path=") {
            return Some(String::from_utf8_lossy(v).to_string());
        }
        p = end;
    }
    None
}

fn read_tar(d: &[u8], limits: Limits, kind: Kind) -> Result<Archive<'_>> {
    let (mut entries, mut data) = (Vec::new(), Vec::new());
    let mut p = 0usize;
    let mut long_name: Option<String> = None;
    let mut total = 0u64;
    loop {
        let h = slice(d, p, 512)?;
        if h.iter().all(|&b| b == 0) {
            break;
        }
        if !tar_checksum_ok(h) {
            return Err(Error::Checksum);
        }
        let size = octal(&h[124..136]).ok_or(Error::Corrupt)?;
        let body_at = p + 512;
        let body = slice(d, body_at, usize::try_from(size).map_err(|_| Error::TooLarge)?)?;
        p = body_at.checked_add((size as usize).div_ceil(512) * 512).ok_or(Error::Truncated)?;
        let typ = h[156];
        match typ {
            b'L' => {
                long_name = Some(cstr(body));
                continue;
            }
            b'x' => {
                if let Some(n) = pax_path(body) {
                    long_name = Some(n);
                }
                continue;
            }
            b'g' => continue,
            _ => {}
        }
        let name = match long_name.take() {
            Some(n) => n,
            None => {
                let base = cstr(&h[0..100]);
                let prefix = if &h[257..262] == b"ustar" { cstr(&h[345..500]) } else { String::new() };
                if prefix.is_empty() { base } else { alloc::format!("{prefix}/{base}") }
            }
        };
        let is_dir = typ == b'5' || (name.ends_with('/') && (typ == b'0' || typ == 0));
        let special = !matches!(typ, b'0' | 0 | b'5' | b'7');
        let name = safe_path(&name)?;
        if entries.len() >= limits.max_entries {
            return Err(Error::TooLarge);
        }
        total = total.saturating_add(size);
        if total > limits.max_total {
            return Err(Error::TooLarge);
        }
        let mode = octal(&h[100..108]).unwrap_or(0) as u32 & 0o7777;
        let mtime = octal(&h[136..148]).unwrap_or(0);
        entries.push(Entry { name, is_dir, size: if is_dir || special { 0 } else { size }, mtime, mode, special });
        data.push(if is_dir || special { Source::None } else { Source::Raw(body) });
    }
    Ok(Archive { kind, entries, data, limits })
}

// ---- gzip --------------------------------------------------------------------------------------

/// Decompress a gzip file (the first member), checking its CRC and size.
pub fn gunzip(d: &[u8], limit: u64) -> Result<Vec<u8>> {
    if d.len() < 18 || d[0] != 0x1f || d[1] != 0x8b {
        return Err(Error::UnknownFormat);
    }
    if d[2] != 8 {
        return Err(Error::Unsupported("gzip compression method"));
    }
    let flg = d[3];
    if flg & 0xe0 != 0 {
        return Err(Error::Corrupt);
    }
    let mut p = 10usize;
    if flg & 4 != 0 {
        let xlen = le16(d, p)? as usize;
        p = p.checked_add(2 + xlen).ok_or(Error::Truncated)?;
    }
    for bit in [8u8, 16] {
        if flg & bit != 0 {
            let z = d.get(p..).ok_or(Error::Truncated)?.iter().position(|&b| b == 0).ok_or(Error::Truncated)?;
            p += z + 1;
        }
    }
    if flg & 2 != 0 {
        p += 2;
    }
    if p + 8 > d.len() {
        return Err(Error::Truncated);
    }
    let body = &d[p..d.len() - 8];
    let crc = le32(d, d.len() - 8)?;
    let isize_ = le32(d, d.len() - 4)?;
    let out = inflate(body, usize::try_from(limit).unwrap_or(usize::MAX).min(isize::MAX as usize))?;
    if crc32(&out) != crc || out.len() as u32 != isize_ {
        return Err(Error::Checksum);
    }
    Ok(out)
}

pub fn gzip(data: &[u8]) -> Vec<u8> {
    let mut out = alloc::vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];
    out.extend_from_slice(&deflate(data));
    out.extend_from_slice(&crc32(data).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out
}

// ---- writing -------------------------------------------------------------------------------------

/// A file or folder to put in a new archive.
pub struct NewEntry<'a> {
    /// Relative path (checked with [`safe_path`]); folders without data.
    pub name: &'a str,
    pub data: &'a [u8],
    pub is_dir: bool,
    pub mtime: u64,
    pub mode: u32,
}

/// A zip archive; each file is deflated unless storing it is smaller.
pub fn write_zip(items: &[NewEntry]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for it in items {
        let mut name = safe_path(it.name)?;
        if it.is_dir {
            name.push('/');
        }
        if out.len() > 0xffff_0000 || it.data.len() > 0xffff_0000 {
            return Err(Error::Unsupported("archives over 4 GiB (zip64)"));
        }
        let crc = crc32(it.data);
        let packed = deflate(it.data);
        let (method, body): (u16, &[u8]) = if it.is_dir || packed.len() >= it.data.len() { (0, it.data) } else { (8, &packed) };
        let (date, time) = unix_to_dos(it.mtime);
        let offset = out.len() as u32;
        let common = |v: &mut Vec<u8>| {
            v.extend_from_slice(&20u16.to_le_bytes()); // version needed
            v.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 names
            v.extend_from_slice(&method.to_le_bytes());
            v.extend_from_slice(&time.to_le_bytes());
            v.extend_from_slice(&date.to_le_bytes());
            v.extend_from_slice(&crc.to_le_bytes());
            v.extend_from_slice(&(body.len() as u32).to_le_bytes());
            v.extend_from_slice(&(it.data.len() as u32).to_le_bytes());
            v.extend_from_slice(&(name.len() as u16).to_le_bytes());
            v.extend_from_slice(&0u16.to_le_bytes()); // extra
        };
        out.extend_from_slice(b"PK\x03\x04");
        common(&mut out);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(body);
        central.extend_from_slice(b"PK\x01\x02");
        central.extend_from_slice(&((3u16 << 8) | 20).to_le_bytes()); // made by: Unix
        common(&mut central);
        central.extend_from_slice(&0u16.to_le_bytes()); // comment
        central.extend_from_slice(&0u16.to_le_bytes()); // disk
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attributes
        let kind = if it.is_dir { 0o040000 } else { 0o100000 };
        let mode = if it.mode == 0 { if it.is_dir { 0o755 } else { 0o644 } } else { it.mode & 0o7777 };
        central.extend_from_slice(&(((kind | mode) << 16) | if it.is_dir { 0x10 } else { 0 }).to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let cd_off = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&(items.len() as u16).to_le_bytes());
    out.extend_from_slice(&(items.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    if items.len() > 0xfffe {
        return Err(Error::Unsupported("more than 65534 entries (zip64)"));
    }
    Ok(out)
}

/// A ustar archive (names over 100 bytes use the prefix field or a GNU
/// long-name entry).
pub fn write_tar(items: &[NewEntry]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for it in items {
        let mut name = safe_path(it.name)?;
        if it.is_dir {
            name.push('/');
        }
        if name.len() > 100 {
            let mut long = name.clone().into_bytes();
            long.push(0);
            tar_header(&mut out, "././@LongLink", long.len() as u64, b'L', 0, 0);
            out.extend_from_slice(&long);
            pad512(&mut out);
        }
        let short: String = name.chars().take(100).collect();
        let short = if short.len() > 100 { String::from("long") } else { short };
        let mode = if it.mode == 0 { if it.is_dir { 0o755 } else { 0o644 } } else { it.mode & 0o7777 };
        tar_header(&mut out, &short, if it.is_dir { 0 } else { it.data.len() as u64 }, if it.is_dir { b'5' } else { b'0' }, mode, it.mtime);
        if !it.is_dir {
            out.extend_from_slice(it.data);
            pad512(&mut out);
        }
    }
    out.resize(out.len() + 1024, 0);
    Ok(out)
}

fn pad512(v: &mut Vec<u8>) {
    let n = v.len().div_ceil(512) * 512;
    v.resize(n, 0);
}

fn tar_header(out: &mut Vec<u8>, name: &str, size: u64, typ: u8, mode: u32, mtime: u64) {
    let mut h = [0u8; 512];
    let nb = name.as_bytes();
    let n = nb.len().min(100);
    h[..n].copy_from_slice(&nb[..n]);
    let put = |h: &mut [u8; 512], at: usize, len: usize, v: u64| {
        let s = alloc::format!("{:0width$o}", v, width = len - 1);
        let b = s.as_bytes();
        let b = &b[b.len().saturating_sub(len - 1)..];
        h[at..at + b.len()].copy_from_slice(b);
    };
    put(&mut h, 100, 8, mode as u64);
    put(&mut h, 108, 8, 0);
    put(&mut h, 116, 8, 0);
    put(&mut h, 124, 12, size);
    put(&mut h, 136, 12, mtime);
    h[156] = typ;
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    h[148..156].copy_from_slice(b"        ");
    let sum: u32 = h.iter().map(|&b| b as u32).sum();
    let s = alloc::format!("{:06o}\0 ", sum);
    h[148..156].copy_from_slice(s.as_bytes());
    out.extend_from_slice(&h);
}
