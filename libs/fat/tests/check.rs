//! Tests of the consistency checker: images are built with mtools (or the
//! library's own formatter), corrupted byte by byte, repaired, and the
//! result is verified with `fsck.fat -n` (dosfstools). Tests that need
//! mtools are skipped if it is missing.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use common::{MB, MemDev};
use fat::{CheckOptions, FatFs, IssueKind, LostAction, Node, Report, check_device, format};

// ---------------------------------------------------------------------------
// Tool helpers
// ---------------------------------------------------------------------------

fn have(tool: &str) -> bool {
    Command::new(tool).arg("--version").output().is_ok()
}

fn tools() -> bool {
    let ok = ["mformat", "mcopy", "mmd"].iter().all(|t| have(t));
    if !ok {
        eprintln!("mtools not installed; skipping");
    }
    ok
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("fat-check-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
    fn path(&self, f: &str) -> PathBuf {
        self.0.join(f)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn mt(tool: &str, img: &Path, args: &[&str]) {
    let out = Command::new(tool)
        .env("MTOOLS_SKIP_CHECK", "1")
        .env("LC_ALL", "C.UTF-8")
        .env("MTOOLSRC", "/dev/null")
        .arg("-i")
        .arg(img)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{tool} {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn mput(img: &Path, tmp: &TempDir, path: &str, data: &[u8]) {
    let src = tmp.path("put.bin");
    std::fs::write(&src, data).unwrap();
    mt("mcopy", img, &["-o", src.to_str().unwrap(), path]);
}

/// `fsck.fat -n` output and whether it found nothing to complain about.
fn fsck(img: &Path) -> Option<(bool, String)> {
    let out = Command::new("fsck.fat").arg("-n").arg(img).output().ok()?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    // Apart from the banner and the summary line, any output is a finding.
    let findings = text
        .lines()
        .filter(|l| !l.starts_with("fsck.fat ") && !l.contains(" files, ") && !l.trim().is_empty())
        .count();
    Some((out.status.success() && findings == 0, text))
}

fn assert_fsck_clean(img: &Path) {
    if let Some((ok, text)) = fsck(img) {
        assert!(ok, "fsck.fat is not happy:\n{text}");
    } else {
        eprintln!("fsck.fat not installed; skipping fsck check");
    }
}

fn assert_fsck_finds(img: &Path) {
    if let Some((ok, text)) = fsck(img) {
        assert!(!ok, "fsck.fat found nothing in a corrupted image:\n{text}");
    }
}

// ---------------------------------------------------------------------------
// Raw image access
// ---------------------------------------------------------------------------

/// A volume image with just enough FAT knowledge to corrupt it.
struct Img {
    d: Vec<u8>,
    spc: usize,
    rsvd: usize,
    nfats: usize,
    fat_secs: usize,
    root_entries: usize,
    bits: u32,
    root_cluster: u32,
}

impl Img {
    fn load(p: &Path) -> Img {
        let d = std::fs::read(p).unwrap();
        let rd16 = |o: usize| u16::from_le_bytes([d[o], d[o + 1]]) as usize;
        let rd32 = |o: usize| u32::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]]) as usize;
        let spc = d[13] as usize;
        let rsvd = rd16(14);
        let nfats = d[16] as usize;
        let root_entries = rd16(17);
        let total = if rd16(19) != 0 { rd16(19) } else { rd32(32) };
        let fat16 = rd16(22);
        let fat_secs = if fat16 != 0 { fat16 } else { rd32(36) };
        let data = rsvd + nfats * fat_secs + (root_entries * 32).div_ceil(512);
        let clusters = (total - data) / spc;
        let bits = if fat16 == 0 {
            32
        } else if clusters < 4085 {
            12
        } else {
            16
        };
        let root_cluster = if bits == 32 { rd32(44) as u32 } else { 0 };
        Img {
            d,
            spc,
            rsvd,
            nfats,
            fat_secs,
            root_entries,
            bits,
            root_cluster,
        }
    }
    fn save(&self, p: &Path) {
        std::fs::write(p, &self.d).unwrap();
    }
    fn data_start(&self) -> usize {
        (self.rsvd + self.nfats * self.fat_secs + (self.root_entries * 32).div_ceil(512)) * 512
    }
    fn cluster_off(&self, c: u32) -> usize {
        self.data_start() + (c as usize - 2) * self.spc * 512
    }
    fn cluster_bytes(&self) -> usize {
        self.spc * 512
    }
    fn fat_off(&self, copy: usize) -> usize {
        (self.rsvd + copy * self.fat_secs) * 512
    }
    fn fat_get_copy(&self, copy: usize, c: u32) -> u32 {
        let b = self.fat_off(copy);
        let c = c as usize;
        match self.bits {
            32 => u32::from_le_bytes(self.d[b + c * 4..b + c * 4 + 4].try_into().unwrap()) & 0x0FFF_FFFF,
            16 => u16::from_le_bytes([self.d[b + c * 2], self.d[b + c * 2 + 1]]) as u32,
            _ => {
                let o = b + c + c / 2;
                let v = self.d[o] as u32 | (self.d[o + 1] as u32) << 8;
                if c & 1 != 0 { v >> 4 } else { v & 0xFFF }
            }
        }
    }
    fn fat_get(&self, c: u32) -> u32 {
        self.fat_get_copy(0, c)
    }
    fn fat_set_copy(&mut self, copy: usize, c: u32, v: u32) {
        let b = self.fat_off(copy);
        let c = c as usize;
        match self.bits {
            32 => {
                let old = u32::from_le_bytes(self.d[b + c * 4..b + c * 4 + 4].try_into().unwrap());
                let nv = (old & 0xF000_0000) | (v & 0x0FFF_FFFF);
                self.d[b + c * 4..b + c * 4 + 4].copy_from_slice(&nv.to_le_bytes());
            }
            16 => self.d[b + c * 2..b + c * 2 + 2].copy_from_slice(&(v as u16).to_le_bytes()),
            _ => {
                let o = b + c + c / 2;
                if c & 1 != 0 {
                    self.d[o] = (self.d[o] & 0x0F) | ((v & 0xF) << 4) as u8;
                    self.d[o + 1] = (v >> 4) as u8;
                } else {
                    self.d[o] = v as u8;
                    self.d[o + 1] = (self.d[o + 1] & 0xF0) | ((v >> 8) & 0xF) as u8;
                }
            }
        }
    }
    fn fat_set(&mut self, c: u32, v: u32) {
        for k in 0..self.nfats {
            self.fat_set_copy(k, c, v);
        }
    }
    fn eoc(&self) -> u32 {
        match self.bits {
            32 => 0x0FFF_FFFF,
            16 => 0xFFFF,
            _ => 0xFFF,
        }
    }
    fn is_eoc(&self, v: u32) -> bool {
        v >= self.eoc() - 7
    }
    fn chain(&self, first: u32) -> Vec<u32> {
        let mut v = vec![];
        let mut c = first;
        while c >= 2 && v.len() < 1_000_000 {
            v.push(c);
            let n = self.fat_get(c);
            if self.is_eoc(n) || n < 2 {
                break;
            }
            c = n;
        }
        v
    }
    /// Byte offsets of the 32-byte entries of a directory (key 0 = root).
    fn dir_entries(&self, key: u32) -> Vec<usize> {
        if key == 0 && self.bits != 32 {
            let start = (self.rsvd + self.nfats * self.fat_secs) * 512;
            return (0..self.root_entries).map(|i| start + i * 32).collect();
        }
        let key = if key == 0 { self.root_cluster } else { key };
        let per = self.cluster_bytes() / 32;
        self.chain(key)
            .iter()
            .flat_map(|&c| (0..per).map(move |i| (c, i)))
            .map(|(c, i)| self.cluster_off(c) + i * 32)
            .collect()
    }
    /// Offset of the short entry named `name11` in directory `key`.
    fn find(&self, key: u32, name11: &str) -> usize {
        let n = name11.as_bytes();
        assert_eq!(n.len(), 11);
        self.dir_entries(key)
            .into_iter()
            .find(|&o| &self.d[o..o + 11] == n && self.d[o + 11] != 0x0F)
            .unwrap_or_else(|| panic!("{name11} not found"))
    }
    fn first_cluster(&self, ent: usize) -> u32 {
        let lo = u16::from_le_bytes([self.d[ent + 26], self.d[ent + 27]]) as u32;
        let hi = u16::from_le_bytes([self.d[ent + 20], self.d[ent + 21]]) as u32;
        if self.bits == 32 { lo | hi << 16 } else { lo }
    }
    fn set_first_cluster(&mut self, ent: usize, c: u32) {
        self.d[ent + 26..ent + 28].copy_from_slice(&(c as u16).to_le_bytes());
        if self.bits == 32 {
            self.d[ent + 20..ent + 22].copy_from_slice(&((c >> 16) as u16).to_le_bytes());
        }
    }
    fn size(&self, ent: usize) -> u32 {
        u32::from_le_bytes(self.d[ent + 28..ent + 32].try_into().unwrap())
    }
    fn set_size(&mut self, ent: usize, s: u32) {
        self.d[ent + 28..ent + 32].copy_from_slice(&s.to_le_bytes());
    }
    /// A free cluster (scanning down from the end of the volume).
    fn free_cluster(&self) -> u32 {
        let fat_entries = (self.fat_secs * 512 * 8) as u32 / self.bits;
        let total = (self.d.len() - self.data_start()) / self.cluster_bytes() + 1;
        let max = (total as u32).min(fat_entries - 1);
        (2..=max).rev().find(|&c| self.fat_get(c) == 0).unwrap()
    }
}

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

fn lfn_checksum(n: &[u8; 11]) -> u8 {
    n.iter().fold(0u8, |s, &b| (s >> 1).wrapping_add(s << 7).wrapping_add(b))
}

fn pattern(n: usize, seed: u8) -> Vec<u8> {
    (0..n).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
}

/// A populated mtools image: FAT32 (`-F`), FAT16 or FAT12 by `kind`.
/// Contents:
/// * /BIG.BIN (20 KiB), /SMALL.TXT (100 bytes), /EMPTY.TXT (0 bytes)
/// * /Long file name.txt (3000 bytes, LFN)
/// * /DIR/INNER.BIN (5000 bytes), /DIR/SUB/DEEP.TXT (10 bytes)
fn make_image(tmp: &TempDir, kind: &str) -> PathBuf {
    let img = tmp.path(&format!("{kind}.img"));
    let (size, args): (usize, &[&str]) = match kind {
        "fat32" => (40 * MB, &["-F", "-v", "TESTVOL", "::"]),
        "fat16" => (16 * MB, &["-v", "TESTVOL", "::"]),
        _ => (1440 * 1024, &["-f", "1440", "-v", "TESTVOL", "::"]),
    };
    std::fs::write(&img, vec![0u8; size]).unwrap();
    if kind == "fat16" {
        mt("mformat", &img, &["-T", &(size / 512).to_string(), "-h", "16", "-s", "32", "-v", "TESTVOL", "::"]);
    } else {
        mt("mformat", &img, args);
    }
    mput(&img, tmp, "::/BIG.BIN", &pattern(20 * 1024, 1));
    mput(&img, tmp, "::/SMALL.TXT", &pattern(100, 2));
    mput(&img, tmp, "::/EMPTY.TXT", b"");
    mput(&img, tmp, "::/Long file name.txt", &pattern(3000, 3));
    mt("mmd", &img, &["::/DIR"]);
    mt("mmd", &img, &["::/DIR/SUB"]);
    mput(&img, tmp, "::/DIR/INNER.BIN", &pattern(5000, 4));
    mput(&img, tmp, "::/DIR/SUB/DEEP.TXT", &pattern(10, 5));
    let ty = Img::load(&img).bits;
    let want = match kind {
        "fat32" => 32,
        "fat16" => 16,
        _ => 12,
    };
    assert_eq!(ty, want, "mformat made the wrong FAT type");
    assert_fsck_clean(&img);
    img
}

fn run_check(img: &Path, opts: &CheckOptions) -> Report {
    let dev = MemDev::from_vec(std::fs::read(img).unwrap());
    let (r, dev) = check_device(dev, opts).unwrap();
    std::fs::write(img, dev.into_vec()).unwrap();
    eprintln!("{}", r.to_text());
    r
}

fn repair(img: &Path) -> Report {
    run_check(img, &CheckOptions::REPAIR)
}

fn repair_free(img: &Path) -> Report {
    run_check(
        img,
        &CheckOptions {
            repair: true,
            lost: LostAction::Free,
        },
    )
}

fn kinds(r: &Report) -> Vec<IssueKind> {
    r.issues.iter().map(|i| i.kind).collect()
}

fn read_path(img: &Path, path: &str) -> Vec<u8> {
    let dev = MemDev::from_vec(std::fs::read(img).unwrap());
    let mut fs = FatFs::mount(dev).unwrap();
    let mut n: Node = fs.root();
    for part in path.split('/').filter(|p| !p.is_empty()) {
        n = fs.lookup(n, part).unwrap();
    }
    let size = fs.meta(n).unwrap().size as usize;
    let mut buf = vec![0u8; size];
    assert_eq!(fs.read(n, 0, &mut buf).unwrap(), size);
    buf
}

/// After a repair: fsck.fat agrees, a second check finds nothing and
/// does not change a byte.
fn assert_repaired(img: &Path, r: &Report) {
    assert!(!r.is_clean(), "nothing was found");
    assert_eq!(r.fixed(), r.problems(), "not everything was fixed");
    assert_fsck_clean(img);
    let before = std::fs::read(img).unwrap();
    let again = repair(img);
    assert!(again.is_clean(), "second check still finds: {:?}", again.issues);
    assert_eq!(before, std::fs::read(img).unwrap(), "second check changed the image");
}

// ---------------------------------------------------------------------------
// Healthy volumes are left alone
// ---------------------------------------------------------------------------

#[test]
fn clean_images_untouched_byte_for_byte() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("clean");
    for kind in ["fat32", "fat16", "fat12"] {
        let img = make_image(&tmp, kind);
        let before = std::fs::read(&img).unwrap();
        let r = repair(&img);
        assert!(r.is_clean(), "{kind}: {:?}", r.issues);
        assert!(!r.was_dirty);
        assert_eq!(r.files, 6, "{kind}");
        assert_eq!(r.dirs, 3, "{kind}");
        assert_eq!(before, std::fs::read(&img).unwrap(), "{kind}: repair modified a clean image");
    }
}

#[test]
fn own_format_clean_and_untouched() {
    let dev = MemDev::new(48 * MB);
    format(&dev, "OCHRE HOME").unwrap();
    let mut fs = FatFs::mount(&dev).unwrap();
    let root = fs.root();
    let d = fs.create(root, "Documents", true).unwrap();
    for i in 0..30 {
        let f = fs.create(d, &format!("A rather long file name {i}.txt"), false).unwrap();
        fs.write(f, 0, &pattern(i * 1500, i as u8)).unwrap();
    }
    fs.flush().unwrap();
    drop(fs);
    let before = dev.data.borrow().clone();
    let mut fs = FatFs::mount(&dev).unwrap();
    let r = fs.check(&CheckOptions::REPAIR).unwrap();
    assert!(r.is_clean(), "{:?}", r.issues);
    assert_eq!(r.files, 30);
    drop(fs);
    assert_eq!(before, *dev.data.borrow());
}

#[test]
fn check_only_never_writes() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("ro");
    let img = make_image(&tmp, "fat32");
    let mut im = Img::load(&img);
    let e = im.find(0, "BIG     BIN");
    let c = im.first_cluster(e);
    im.fat_set(c, 0x0FFF_FFF0); // reserved value
    let lost = im.free_cluster();
    im.fat_set(lost, im.eoc());
    im.fat_set_copy(1, 3, 0x1234);
    im.save(&img);
    let before = std::fs::read(&img).unwrap();
    let r = run_check(&img, &CheckOptions::CHECK);
    assert!(r.problems() >= 3, "{:?}", r.issues);
    assert_eq!(r.fixed(), 0);
    assert_eq!(before, std::fs::read(&img).unwrap());
}

// ---------------------------------------------------------------------------
// Dirty flag
// ---------------------------------------------------------------------------

#[test]
fn dirty_flag_detected_and_cleared() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("dirty");
    let img = make_image(&tmp, "fat32");
    let clean = std::fs::read(&img).unwrap();
    // Mark it in use the way the kernel does while mounted.
    let dev = MemDev::from_vec(clean.clone());
    let mut fs = FatFs::mount(&dev).unwrap();
    assert!(!fs.is_marked_dirty().unwrap());
    fs.set_dirty_mark(true).unwrap();
    assert!(fs.is_marked_dirty().unwrap());
    drop(fs);
    std::fs::write(&img, dev.into_vec()).unwrap();
    assert_fsck_finds(&img);
    let r = repair(&img);
    assert!(r.was_dirty);
    assert!(r.is_clean());
    assert_eq!(clean, std::fs::read(&img).unwrap(), "clearing the mark must restore the image");
    assert_fsck_clean(&img);
    // Linux-style mark in the boot sector state byte.
    let mut im = Img::load(&img);
    im.d[0x41] |= 1;
    im.save(&img);
    assert!(repair(&img).was_dirty);
    assert_eq!(clean, std::fs::read(&img).unwrap());
}

#[test]
fn dirty_flag_fat16_and_fat12() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("dirty16");
    for kind in ["fat16", "fat12"] {
        let img = make_image(&tmp, kind);
        let clean = std::fs::read(&img).unwrap();
        let dev = MemDev::from_vec(clean.clone());
        let mut fs = FatFs::mount(&dev).unwrap();
        fs.set_dirty_mark(true).unwrap();
        assert!(fs.is_marked_dirty().unwrap());
        fs.set_dirty_mark(false).unwrap();
        assert!(!fs.is_marked_dirty().unwrap());
        drop(fs);
        assert_eq!(clean, dev.into_vec(), "{kind}");
    }
}

// ---------------------------------------------------------------------------
// Boot sector, FSInfo, FAT copies
// ---------------------------------------------------------------------------

#[test]
fn boot_sector_restored_from_backup() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("boot");
    let img = make_image(&tmp, "fat32");
    let clean = std::fs::read(&img).unwrap();
    let mut im = Img::load(&img);
    im.d[..512].fill(0);
    im.save(&img);
    assert!(FatFs::mount(MemDev::from_vec(im.d.clone())).is_err());
    let r = repair(&img);
    assert_eq!(kinds(&r), [IssueKind::BootSector]);
    assert_repaired(&img, &r);
    assert_eq!(clean, std::fs::read(&img).unwrap());
    assert_eq!(read_path(&img, "/DIR/INNER.BIN"), pattern(5000, 4));
}

#[test]
fn backup_boot_sector_and_signature() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("bkboot");
    let img = make_image(&tmp, "fat32");
    let mut im = Img::load(&img);
    im.d[6 * 512 + 0x47] = b'X'; // label in the backup copy
    im.save(&img);
    assert_fsck_finds(&img);
    let r = repair(&img);
    assert_eq!(kinds(&r), [IssueKind::BackupBootSector]);
    assert_repaired(&img, &r);
    let mut im = Img::load(&img);
    im.d[510] = 0;
    im.save(&img);
    let r = repair(&img);
    assert_eq!(kinds(&r), [IssueKind::BootSector]);
    assert_repaired(&img, &r);
}

#[test]
fn fsinfo_free_count_and_signature() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("fsinfo");
    let img = make_image(&tmp, "fat32");
    let mut im = Img::load(&img);
    let fi = 512;
    im.d[fi + 0x1E8..fi + 0x1EC].copy_from_slice(&12345u32.to_le_bytes());
    im.save(&img);
    assert_fsck_finds(&img);
    let r = repair(&img);
    assert_eq!(kinds(&r), [IssueKind::FreeCount]);
    assert_repaired(&img, &r);
    let mut im = Img::load(&img);
    im.d[fi..fi + 4].fill(0);
    im.save(&img);
    let r = repair(&img);
    assert_eq!(kinds(&r), [IssueKind::FsInfo]);
    assert_repaired(&img, &r);
}

#[test]
fn fat_copies_repaired_from_good_copy() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("fatcopy");
    for kind in ["fat32", "fat16", "fat12"] {
        let img = make_image(&tmp, kind);
        let clean = std::fs::read(&img).unwrap();
        // The second copy is damaged: the primary is right.
        let mut im = Img::load(&img);
        let e = im.find(0, "BIG     BIN");
        let c = im.first_cluster(e);
        im.fat_set_copy(1, c, 0);
        im.save(&img);
        assert_fsck_finds(&img);
        let r = repair(&img);
        assert_eq!(kinds(&r), [IssueKind::FatCopies], "{kind}");
        assert_repaired(&img, &r);
        assert_eq!(clean, std::fs::read(&img).unwrap(), "{kind}");
        // The primary copy is damaged (an impossible link): copy 2 wins.
        let mut im = Img::load(&img);
        let bad = im.eoc() - 12; // above any cluster number, below "bad"
        im.fat_set_copy(0, c, bad);
        im.save(&img);
        let r = repair(&img);
        assert_eq!(kinds(&r), [IssueKind::FatCopies], "{kind}");
        assert!(r.issues[0].detail.contains("copy 2 was used"), "{}", r.issues[0].detail);
        assert_repaired(&img, &r);
        assert_eq!(clean, std::fs::read(&img).unwrap(), "{kind}");
    }
}

#[test]
fn media_descriptor_in_fat0() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("media");
    let img = make_image(&tmp, "fat16");
    let mut im = Img::load(&img);
    im.fat_set(0, 0xFF00);
    im.save(&img);
    let r = repair(&img);
    assert_eq!(kinds(&r), [IssueKind::FatMedia]);
    assert_repaired(&img, &r);
}

// ---------------------------------------------------------------------------
// Cluster chains
// ---------------------------------------------------------------------------

#[test]
fn bad_link_truncates_file() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("badlink");
    for kind in ["fat32", "fat16", "fat12"] {
        let img = make_image(&tmp, kind);
        let mut im = Img::load(&img);
        let e = im.find(0, "BIG     BIN");
        let chain = im.chain(im.first_cluster(e));
        assert!(chain.len() >= 3);
        let bad = im.eoc() - 12;
        im.fat_set(chain[1], bad);
        im.save(&img);
        assert_fsck_finds(&img);
        let r = repair_free(&img);
        assert_eq!(kinds(&r), [IssueKind::BadLink, IssueKind::ChainTooShort, IssueKind::LostClusters], "{kind}");
        assert_repaired(&img, &r);
        let data = read_path(&img, "/BIG.BIN");
        let keep = 2 * Img::load(&img).cluster_bytes();
        assert_eq!(data.len(), keep, "{kind}");
        assert_eq!(data, pattern(20 * 1024, 1)[..keep], "{kind}");
    }
}

#[test]
fn link_to_free_cluster() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("freelink");
    let img = make_image(&tmp, "fat32");
    let mut im = Img::load(&img);
    let e = im.find(0, "BIG     BIN");
    let chain = im.chain(im.first_cluster(e));
    let free = im.free_cluster();
    im.fat_set(chain[0], free);
    im.save(&img);
    let r = repair(&img);
    // The rest of the old chain is lost and gets saved.
    assert_eq!(kinds(&r), [IssueKind::BadLink, IssueKind::ChainTooShort, IssueKind::LostClusters]);
    assert_repaired(&img, &r);
    let cs = Img::load(&img).cluster_bytes();
    assert_eq!(read_path(&img, "/BIG.BIN").len(), cs);
    let saved = read_path(&img, "/FOUND.000/FILE0000.CHK");
    assert_eq!(saved, pattern(20 * 1024, 1)[cs..cs + saved.len()]);
}

#[test]
fn chain_loop_is_cut() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("loop");
    for kind in ["fat32", "fat12"] {
        let img = make_image(&tmp, kind);
        let mut im = Img::load(&img);
        let e = im.find(0, "BIG     BIN");
        let chain = im.chain(im.first_cluster(e));
        im.fat_set(chain[3], chain[1]);
        im.save(&img);
        assert_fsck_finds(&img);
        let r = repair_free(&img);
        assert_eq!(kinds(&r)[0], IssueKind::ChainLoop, "{kind}");
        assert_repaired(&img, &r);
        let cs = Img::load(&img).cluster_bytes();
        assert_eq!(read_path(&img, "/BIG.BIN"), pattern(20 * 1024, 1)[..4 * cs], "{kind}");
    }
}

#[test]
fn directory_chain_loop() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("dirloop");
    let img = make_image(&tmp, "fat32");
    let mut im = Img::load(&img);
    let root = im.root_cluster;
    im.fat_set(root, root);
    im.save(&img);
    let r = repair(&img);
    assert_eq!(kinds(&r), [IssueKind::ChainLoop]);
    assert_repaired(&img, &r);
    assert_eq!(read_path(&img, "/DIR/SUB/DEEP.TXT"), pattern(10, 5));
}

#[test]
fn cross_linked_files_get_a_copy() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("cross");
    for kind in ["fat32", "fat16"] {
        let img = make_image(&tmp, kind);
        let mut im = Img::load(&img);
        let big = im.find(0, "BIG     BIN");
        let small = im.find(0, "SMALL   TXT");
        let sc = im.first_cluster(small);
        // SMALL.TXT now starts inside BIG.BIN's chain; its own cluster is lost.
        let bc = im.chain(im.first_cluster(big));
        im.set_first_cluster(small, bc[2]);
        im.set_size(small, 3000);
        im.save(&img);
        assert_fsck_finds(&img);
        let r = repair_free(&img);
        assert_eq!(kinds(&r), [IssueKind::CrossLinked, IssueKind::LostClusters], "{kind}");
        assert_repaired(&img, &r);
        let cs = Img::load(&img).cluster_bytes();
        let full = pattern(20 * 1024, 1);
        assert_eq!(read_path(&img, "/BIG.BIN"), full, "{kind}");
        assert_eq!(read_path(&img, "/SMALL.TXT"), full[2 * cs..2 * cs + 3000], "{kind}");
        let im = Img::load(&img);
        let small = im.find(0, "SMALL   TXT");
        assert!(!bc.contains(&im.first_cluster(small)));
        assert_eq!(im.fat_get(sc), 0, "the orphaned cluster was freed");
    }
}

#[test]
fn cross_link_in_the_middle_of_a_chain() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("crossmid");
    let img = make_image(&tmp, "fat32");
    let mut im = Img::load(&img);
    let big = im.find(0, "BIG     BIN");
    let long = im.find(0, "LONGFI~1TXT");
    let bc = im.chain(im.first_cluster(big));
    let lc = im.chain(im.first_cluster(long));
    assert!(lc.len() >= 2, "need a 2-cluster file (cluster size {})", im.cluster_bytes());
    let orphan = lc[1];
    im.fat_set(lc[0], bc[1]);
    im.save(&img);
    let r = repair_free(&img);
    assert_eq!(kinds(&r), [IssueKind::CrossLinked, IssueKind::LostClusters]);
    assert_repaired(&img, &r);
    let cs = Img::load(&img).cluster_bytes();
    let mut want = pattern(3000, 3)[..cs].to_vec();
    want.extend_from_slice(&pattern(20 * 1024, 1)[cs..cs + (3000 - cs)]);
    assert_eq!(read_path(&img, "/Long file name.txt"), want);
    assert_eq!(read_path(&img, "/BIG.BIN"), pattern(20 * 1024, 1));
    assert_eq!(Img::load(&img).fat_get(orphan), 0);
}

#[test]
fn chain_longer_than_file() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("long");
    let img = make_image(&tmp, "fat32");
    let mut im = Img::load(&img);
    let big = im.find(0, "BIG     BIN");
    let cs = im.cluster_bytes();
    let chain = im.chain(im.first_cluster(big));
    im.set_size(big, (cs + 10) as u32);
    im.save(&img);
    assert_fsck_finds(&img);
    let r = repair(&img);
    assert_eq!(kinds(&r), [IssueKind::ChainTooLong, IssueKind::LostClusters]);
    assert_repaired(&img, &r);
    assert_eq!(read_path(&img, "/BIG.BIN"), pattern(20 * 1024, 1)[..cs + 10]);
    let im = Img::load(&img);
    assert!(im.is_eoc(im.fat_get(chain[1])));
    // The cut-off tail is kept as a .CHK file.
    assert_eq!(read_path(&img, "/FOUND.000/FILE0000.CHK"), pattern(20 * 1024, 1)[2 * cs..]);
}

#[test]
fn chain_shorter_than_file() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("short");
    let img = make_image(&tmp, "fat16");
    let mut im = Img::load(&img);
    let s = im.find(0, "SMALL   TXT");
    im.set_size(s, 1_000_000);
    im.save(&img);
    assert_fsck_finds(&img);
    let r = repair(&img);
    assert_eq!(kinds(&r), [IssueKind::ChainTooShort]);
    assert_repaired(&img, &r);
    let cs = Img::load(&img).cluster_bytes();
    let data = read_path(&img, "/SMALL.TXT");
    assert_eq!(data.len(), cs);
    assert_eq!(data[..100], pattern(100, 2)[..]);
}

#[test]
fn empty_file_with_clusters_and_size_without_clusters() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("empty");
    let img = make_image(&tmp, "fat32");
    let mut im = Img::load(&img);
    let s = im.find(0, "SMALL   TXT");
    im.set_size(s, 0);
    let e = im.find(0, "EMPTY   TXT");
    im.set_size(e, 77);
    im.save(&img);
    let r = repair(&img);
    assert_eq!(kinds(&r), [IssueKind::ChainTooLong, IssueKind::ChainTooShort, IssueKind::LostClusters]);
    assert_repaired(&img, &r);
    assert_eq!(read_path(&img, "/SMALL.TXT"), b"");
    assert_eq!(read_path(&img, "/EMPTY.TXT"), b"");
    assert_eq!(read_path(&img, "/FOUND.000/FILE0000.CHK")[..100], pattern(100, 2)[..]);
}

#[test]
fn bad_first_cluster() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("first");
    let img = make_image(&tmp, "fat32");
    let mut im = Img::load(&img);
    let s = im.find(0, "SMALL   TXT");
    im.set_first_cluster(s, 0x0FFF_0000);
    im.save(&img);
    assert_fsck_finds(&img);
    let r = repair_free(&img);
    assert_eq!(kinds(&r), [IssueKind::BadFirstCluster, IssueKind::LostClusters]);
    assert_repaired(&img, &r);
    assert_eq!(read_path(&img, "/SMALL.TXT"), b"");
}

// ---------------------------------------------------------------------------
// Lost clusters
// ---------------------------------------------------------------------------

#[test]
fn lost_clusters_saved_as_chk() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("lost");
    for kind in ["fat32", "fat16", "fat12"] {
        let img = make_image(&tmp, kind);
        let mut im = Img::load(&img);
        // Two lost chains: a single cluster and a 2-cluster chain.
        let a = im.free_cluster();
        im.fat_set(a, im.eoc());
        let b = im.free_cluster();
        let c = b - 1;
        assert_eq!(im.fat_get(c), 0);
        im.fat_set(c, b);
        im.fat_set(b, im.eoc());
        let cs = im.cluster_bytes();
        let off = im.cluster_off(a);
        im.d[off..off + 5].copy_from_slice(b"HELLO");
        im.save(&img);
        assert_fsck_finds(&img);
        let r = repair(&img);
        assert_eq!(kinds(&r), [IssueKind::LostClusters], "{kind}");
        assert_eq!(r.lost_clusters, 3);
        assert_repaired(&img, &r);
        let f0 = read_path(&img, "/FOUND.000/FILE0000.CHK");
        let f1 = read_path(&img, "/FOUND.000/FILE0001.CHK");
        let (one, two) = if f0.len() == cs { (f0, f1) } else { (f1, f0) };
        assert_eq!(&one[..5], b"HELLO", "{kind}");
        assert_eq!(two.len(), 2 * cs, "{kind}");
    }
}

#[test]
fn lost_clusters_freed_and_cycles() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("lostfree");
    let img = make_image(&tmp, "fat32");
    let clean = std::fs::read(&img).unwrap();
    let mut im = Img::load(&img);
    let a = im.free_cluster();
    let b = a - 1;
    im.fat_set(a, b);
    im.fat_set(b, a); // a lost cycle
    let c = a - 2;
    im.fat_set(c, 0x0FFF_FFF0); // lost cluster with a garbage link
    im.save(&img);
    let r = repair_free(&img);
    assert_eq!(kinds(&r), [IssueKind::LostClusters]);
    assert_repaired(&img, &r);
    assert_eq!(clean, std::fs::read(&img).unwrap());
}

// ---------------------------------------------------------------------------
// Directory entries
// ---------------------------------------------------------------------------

#[test]
fn invalid_and_duplicate_names_renamed() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("names");
    let img = make_image(&tmp, "fat32");
    let mut im = Img::load(&img);
    let s = im.find(0, "SMALL   TXT");
    im.d[s + 2] = b'?';
    im.d[s + 3] = 0x01;
    let e = im.find(0, "EMPTY   TXT");
    im.d[e..e + 11].copy_from_slice(b"BIG     BIN");
    // The short name behind a long name gets an invalid char too (with
    // matching LFN checksums, as a buggy driver would write it): the long
    // name must survive the rename (checksums are updated).
    let l = im.find(0, "LONGFI~1TXT");
    im.d[l + 1] = b'*';
    let mut name = [0u8; 11];
    name.copy_from_slice(&im.d[l..l + 11]);
    let sum = lfn_checksum(&name);
    im.d[l - 32 + 13] = sum;
    im.d[l - 64 + 13] = sum;
    im.save(&img);
    assert_fsck_finds(&img);
    let r = repair(&img);
    assert_eq!(kinds(&r), [IssueKind::BadName, IssueKind::DuplicateName, IssueKind::BadName]);
    assert_repaired(&img, &r);
    assert_eq!(read_path(&img, "/SM__L.TXT"), pattern(100, 2));
    assert_eq!(read_path(&img, "/BIG~1.BIN"), b"");
    assert_eq!(read_path(&img, "/Long file name.txt"), pattern(3000, 3));
}

#[test]
fn dot_entries_fixed() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("dots");
    for kind in ["fat32", "fat16"] {
        let img = make_image(&tmp, kind);
        let mut im = Img::load(&img);
        let dir = im.find(0, "DIR        ");
        let dk = im.first_cluster(dir);
        let sub = im.find(dk, "SUB        ");
        let sk = im.first_cluster(sub);
        let dot = im.dir_entries(sk)[0];
        let dotdot = im.dir_entries(sk)[1];
        im.set_first_cluster(dot, 1234);
        im.set_first_cluster(dotdot, 0);
        im.save(&img);
        assert_fsck_finds(&img);
        let r = repair(&img);
        assert_eq!(kinds(&r), [IssueKind::DotEntry, IssueKind::DotEntry], "{kind}");
        assert_repaired(&img, &r);
        let im = Img::load(&img);
        assert_eq!(im.first_cluster(im.dir_entries(sk)[0]), sk);
        assert_eq!(im.first_cluster(im.dir_entries(sk)[1]), dk);
    }
}

#[test]
fn orphaned_long_name_entries_removed() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("lfn");
    let img = make_image(&tmp, "fat32");
    let mut im = Img::load(&img);
    // Delete the short entry only: its LFN entries become orphans and the
    // file's clusters are lost.
    let l = im.find(0, "LONGFI~1TXT");
    im.d[l] = 0xE5;
    // Break the checksum of nothing else; also add a stray LFN entry with a
    // bad sequence number in DIR.
    im.save(&img);
    assert_fsck_finds(&img);
    let r = repair_free(&img);
    assert_eq!(kinds(&r), [IssueKind::OrphanLfn, IssueKind::LostClusters]);
    assert_repaired(&img, &r);
    let im = Img::load(&img);
    for o in im.dir_entries(0) {
        if im.d[o] != 0 && im.d[o] != 0xE5 {
            assert_ne!(im.d[o + 11], 0x0F, "an LFN entry is left at {o:#x}");
        }
    }
}

#[test]
fn lfn_with_wrong_checksum() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("lfnsum");
    let img = make_image(&tmp, "fat16");
    let mut im = Img::load(&img);
    let l = im.find(0, "LONGFI~1TXT");
    im.d[l - 32 + 13] ^= 0x55; // the LFN entry right before the short one
    im.save(&img);
    assert_fsck_finds(&img);
    let r = repair(&img);
    assert_eq!(kinds(&r), [IssueKind::OrphanLfn]);
    assert_repaired(&img, &r);
    // The file is still there under its short name.
    assert_eq!(read_path(&img, "/LONGFI~1.TXT"), pattern(3000, 3));
}

#[test]
fn directory_problems() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("dirs");
    let img = make_image(&tmp, "fat32");
    let mut im = Img::load(&img);
    let dir = im.find(0, "DIR        ");
    im.set_size(dir, 4096);
    im.save(&img);
    let r = repair(&img);
    assert_eq!(kinds(&r), [IssueKind::DirSize]);
    assert_repaired(&img, &r);
    // A folder pointing at an unallocated cluster is dropped; its contents
    // become lost clusters.
    let mut im = Img::load(&img);
    let dir = im.find(0, "DIR        ");
    let dk = im.first_cluster(dir);
    let sub = im.find(dk, "SUB        ");
    im.set_first_cluster(sub, 0x0FFF_0000);
    im.save(&img);
    assert_fsck_finds(&img);
    let r = repair(&img);
    assert_eq!(kinds(&r), [IssueKind::BadFirstCluster, IssueKind::LostClusters]);
    assert_repaired(&img, &r);
    assert_eq!(read_path(&img, "/DIR/INNER.BIN"), pattern(5000, 4));
}

#[test]
fn many_problems_at_once_fat12() {
    if !tools() {
        return;
    }
    let tmp = TempDir::new("many");
    let img = make_image(&tmp, "fat12");
    let mut im = Img::load(&img);
    let big = im.find(0, "BIG     BIN");
    let chain = im.chain(im.first_cluster(big));
    im.fat_set(chain[2], chain[0]);
    let s = im.find(0, "SMALL   TXT");
    im.set_size(s, 99_999);
    let a = im.free_cluster();
    im.fat_set(a, im.eoc());
    im.fat_set_copy(1, 2, 0xFF0);
    im.save(&img);
    let r = repair(&img);
    assert!(r.problems() >= 4, "{:?}", r.issues);
    assert_repaired(&img, &r);
}
