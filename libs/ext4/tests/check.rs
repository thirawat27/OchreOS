//! The consistency checker against e2fsprogs: images made by mkfs.ext4 are
//! damaged in controlled ways (debugfs, direct byte patches); the check must
//! find problems where `e2fsck -fn` does, the repair must leave a volume
//! that `e2fsck -fn` accepts, with the contents of untouched files intact.
//! Clean volumes must check clean, and random damage must never panic.
//! Skipped if the tools are missing.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use common::*;
use ext4::{CheckOptions, Ext4Fs, IssueKind, Report, check_device};

fn opts(repair: bool) -> CheckOptions {
    CheckOptions { repair, clock }
}

/// Run the checker on an image file (saving it back when repairing).
fn check_img(img: &Path, repair: bool) -> Report {
    let dev = MemDev::load(img);
    let (r, dev) = check_device(dev, &opts(repair)).unwrap_or_else(|e| panic!("check failed: {e}"));
    if repair {
        dev.save(img);
    }
    r
}

/// `e2fsck -fn`: (exit code, output).
fn e2fsck_n(img: &Path) -> (i32, String) {
    e2fsck(img, "-fn")
}

/// Whether `e2fsck -fn` found something: a non-zero exit code, or a
/// question it answered "no" (some problems do not change the exit code).
fn e2fsck_complains(code: i32, text: &str) -> bool {
    code != 0 || text.contains("? no") || text.contains("IGNORED")
}

/// Run debugfs write commands.
fn debugfs_w(img: &Path, cmds: &[String]) {
    let f = img.with_extension("cmds");
    std::fs::write(&f, cmds.join("\n") + "\n").unwrap();
    debugfs_script(img, &f);
}

fn debugfs_text(img: &Path, req: &str) -> String {
    String::from_utf8_lossy(&debugfs(img, req)).into_owned()
}

/// Inode number of a path.
fn ino_of(img: &Path, path: &str) -> u32 {
    let t = debugfs_text(img, &format!("stat \"{path}\""));
    let i = t.find("Inode: ").unwrap_or_else(|| panic!("no inode for {path}: {t}"));
    t[i + 7..].split_whitespace().next().unwrap().parse().unwrap()
}

/// Physical block of logical block `l` of a file.
fn bmap(img: &Path, path: &str, l: u32) -> u64 {
    debugfs_text(img, &format!("bmap \"{path}\" {l}")).trim().parse().unwrap()
}

/// Byte offset of inode `ino` in the image.
fn inode_offset(img: &Path, ino: u32) -> u64 {
    let t = debugfs_text(img, &format!("imap <{ino}>"));
    let i = t.find("located at block ").unwrap();
    let rest = &t[i + 17..];
    let blk: u64 = rest.split(',').next().unwrap().trim().parse().unwrap();
    let off = rest.split("offset 0x").nth(1).unwrap().trim();
    let off = u64::from_str_radix(off.trim_end_matches(|c: char| !c.is_ascii_hexdigit()), 16).unwrap();
    blk * block_size(img) + off
}

fn block_size(img: &Path) -> u64 {
    let d = read_at(img, 1024, 1024);
    1024 << u32::from_le_bytes(d[0x18..0x1C].try_into().unwrap())
}

fn read_at(img: &Path, off: u64, n: usize) -> Vec<u8> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(img).unwrap();
    f.seek(SeekFrom::Start(off)).unwrap();
    let mut b = vec![0u8; n];
    f.read_exact(&mut b).unwrap();
    b
}

fn write_at(img: &Path, off: u64, data: &[u8]) {
    use std::io::{Seek, SeekFrom, Write};
    let mut f = std::fs::OpenOptions::new().write(true).open(img).unwrap();
    f.seek(SeekFrom::Start(off)).unwrap();
    f.write_all(data).unwrap();
}

fn flip(img: &Path, off: u64) {
    let b = read_at(img, off, 1);
    write_at(img, off, &[b[0] ^ 0x5A]);
}

/// Group descriptor `g` field (bytes) location: (byte offset of the descriptor).
fn gd_offset(img: &Path, g: u64) -> u64 {
    let sb = read_at(img, 1024, 1024);
    let bs = block_size(img);
    let first = u32::from_le_bytes(sb[0x14..0x18].try_into().unwrap()) as u64;
    let incompat = u32::from_le_bytes(sb[0x60..0x64].try_into().unwrap());
    let ds = if incompat & 0x80 != 0 { u16::from_le_bytes(sb[0xFE..0x100].try_into().unwrap()) as u64 } else { 32 };
    (first + 1) * bs + g * ds
}

fn gd_u32(img: &Path, g: u64, lo: u64) -> u64 {
    let d = read_at(img, gd_offset(img, g) + lo, 4);
    u32::from_le_bytes(d.try_into().unwrap()) as u64
}

struct Fixture {
    t: TempDir,
    pristine: PathBuf,
    files: BTreeMap<String, Vec<u8>>,
}

/// A populated image: small and large files, a folder with a few hundred
/// entries (several blocks), nested folders, a symbolic link, and a
/// fragmented file (written through the crate) with an extent tree block.
fn fixture(name: &str, extra: &[&str]) -> Fixture {
    let t = TempDir::new(name);
    let st = t.path("st");
    for d in ["Documents/deep/er", "many", "dir2/sub"] {
        std::fs::create_dir_all(st.join(d)).unwrap();
    }
    let mut rng = Rng(11);
    let mut files = BTreeMap::new();
    for (p, n) in [
        ("Documents/welcome.txt", 40usize),
        ("Documents/deep/er/x.bin", 100_000),
        ("big.bin", 3 * MB + 123),
        ("empty", 0),
        ("victim.txt", 300),
        ("victim2.bin", 50_000),
        ("dir2/child.txt", 2000),
        ("dir2/sub/leaf.txt", 70),
    ] {
        let d = rng.bytes(n);
        std::fs::write(st.join(p), &d).unwrap();
        files.insert(p.to_string(), d);
    }
    for i in 0..300 {
        let p = format!("many/file-{i:04}-with-a-longer-name.txt");
        let d = format!("contents of {i}\n").into_bytes();
        std::fs::write(st.join(&p), &d).unwrap();
        files.insert(p, d);
    }
    symlink("Documents/welcome.txt", &st.join("link"));
    let img = t.path("pristine.img");
    mkfs(&img, 64, extra, Some(&st));
    if extra.iter().any(|a| a.contains("^extent")) {
        // The crate only writes extent-mapped files.
        return Fixture { t, pristine: img, files };
    }
    // A fragmented file: 12 separate extents need an extent tree block.
    let mut fs = Ext4Fs::mount(MemDev::load(&img)).unwrap();
    fs.set_clock(clock);
    let root = fs.root();
    let n = fs.create(root, "frag.bin", false).unwrap();
    let bs = fs.block_size() as u64;
    let mut data = vec![0u8; (24 * bs) as usize];
    for i in 0..12u64 {
        let chunk = rng.bytes(bs as usize);
        fs.write(n, 2 * i * bs, &chunk).unwrap();
        data[(2 * i * bs) as usize..(2 * i * bs + bs) as usize].copy_from_slice(&chunk);
    }
    data.truncate((23 * bs) as usize);
    files.insert("frag.bin".into(), data);
    fs.into_inner().save(&img);
    fsck_clean(&img);
    Fixture { t, pristine: img, files }
}

impl Fixture {
    fn copy(&self, name: &str) -> PathBuf {
        let p = self.t.path(&format!("{name}.img"));
        std::fs::copy(&self.pristine, &p).unwrap();
        p
    }
}

/// Damage a copy of the fixture, then require: e2fsck finds problems (if
/// `e2fsck_dirty`), our check finds problems without changing the image,
/// our repair fixes them all, e2fsck is then clean, a second check is clean,
/// untouched files are intact, and the volume still works.
fn scenario(fx: &Fixture, name: &str, touched: &[&str], e2fsck_dirty: bool, damage: impl FnOnce(&Path)) -> Report {
    eprintln!("--- {name}");
    let img = fx.copy(name);
    damage(&img);
    let damaged = std::fs::read(&img).unwrap();
    let (code, text) = e2fsck_n(&img);
    if e2fsck_dirty {
        assert!(e2fsck_complains(code, &text), "{name}: e2fsck found nothing:\n{text}");
    }
    let r = check_img(&img, false);
    eprint!("{}", r.to_text());
    assert!(!r.is_clean(), "{name}: our check found nothing; e2fsck said:\n{text}");
    assert_eq!(std::fs::read(&img).unwrap(), damaged, "{name}: the check changed the image");
    let rr = check_img(&img, true);
    assert_eq!(rr.problems(), r.problems(), "{name}: check and repair disagree:\n{}\n{}", r.to_text(), rr.to_text());
    assert_eq!(rr.fixed(), rr.problems(), "{name}: not everything was repaired:\n{}", rr.to_text());
    let (code, text) = e2fsck_n(&img);
    assert!(!e2fsck_complains(code, &text), "{name}: e2fsck after our repair:\n{text}\nour report:\n{}", rr.to_text());
    let again = check_img(&img, false);
    assert!(again.is_clean(), "{name}: second check is not clean:\n{}", again.to_text());
    for (p, d) in &fx.files {
        if touched.iter().any(|t| p == t || (t.ends_with('/') && p.starts_with(t))) {
            continue;
        }
        let got = debugfs_cat(&img, p);
        assert!(&got == d, "{name}: {p} changed ({} bytes, was {})", got.len(), d.len());
    }
    // The repaired volume is usable.
    let mut fs = Ext4Fs::mount(MemDev::load(&img)).unwrap();
    fs.set_clock(clock);
    assert!(!fs.read_only(), "{name}: {:?}", fs.read_only_reason());
    let root = fs.root();
    let n = fs.create(root, "after-repair.txt", false).unwrap();
    fs.write(n, 0, &vec![9u8; 20000]).unwrap();
    fs.into_inner().save(&img);
    fsck_clean(&img);
    rr
}

fn has(r: &Report, k: IssueKind) -> bool {
    r.issues.iter().any(|i| i.kind == k)
}

#[test]
fn clean_volumes_check_clean() {
    if !have_e2fsprogs() {
        return;
    }
    for (name, args) in [
        ("default", vec![]),
        ("1k", vec!["-b", "1024"]),
        ("no-csum", vec!["-O", "^metadata_csum,uninit_bg"]),
        ("no-csum-no-uninit", vec!["-O", "^metadata_csum,^uninit_bg"]),
        ("orphan-file-seed", vec!["-O", "metadata_csum_seed,orphan_file"]),
        ("no-journal", vec!["-O", "^has_journal"]),
        ("ext2-style", vec!["-O", "^extent,^flex_bg,^64bit"]),
        ("no-resize", vec!["-O", "^resize_inode"]),
    ] {
        eprintln!("variant {name}");
        let fx = fixture(&format!("clean-{name}"), &args);
        let r = check_img(&fx.pristine, false);
        assert!(r.is_clean(), "{name}:\n{}", r.to_text());
        assert!(r.files >= 300 && r.dirs >= 6, "{name}: {}", r.to_text());
        let before = std::fs::read(&fx.pristine).unwrap();
        let r = check_img(&fx.pristine, true);
        assert!(r.is_clean(), "{name}:\n{}", r.to_text());
        assert_eq!(std::fs::read(&fx.pristine).unwrap(), before, "{name}: repairing a clean volume changed it");
    }
}

#[test]
fn indexed_directories_check_clean() {
    if !have_e2fsprogs() {
        return;
    }
    for args in [vec![], vec!["-O", "^metadata_csum"]] {
        let fx = fixture("htree", &args);
        // e2fsck -D builds htree indexes for the multi-block folders.
        let (code, text) = e2fsck(&fx.pristine, "-fyD");
        assert!(code <= 1, "{text}");
        fsck_clean(&fx.pristine);
        assert!(debugfs_text(&fx.pristine, "htree /many").contains("Root node dump"), "no htree made");
        let r = check_img(&fx.pristine, false);
        assert!(r.is_clean(), "{}", r.to_text());
        // A damaged index: the folder becomes a plain one, all entries stay.
        let img = fx.copy("htree-bad");
        let root_blk = bmap(&img, "/many", 0);
        write_at(&img, root_blk * block_size(&img) + 36, &[0xFF, 0xFF, 0, 0]);
        let r = check_img(&img, true);
        assert!(has(&r, IssueKind::DirIndex), "{}", r.to_text());
        fsck_clean(&img);
        assert_eq!(debugfs_text(&img, "ls /many").matches("with-a-longer-name").count(), 300);
    }
}

#[test]
fn many_writes_check_clean() {
    if !have_e2fsprogs() {
        return;
    }
    for (name, args) in [("default", vec![]), ("1k", vec!["-b", "1024"]), ("no-csum", vec!["-O", "^metadata_csum,uninit_bg"])] {
        let t = TempDir::new(&format!("writes-{name}"));
        let img = t.path("img");
        mkfs(&img, 64, &args, None);
        let mut fs = Ext4Fs::mount(MemDev::load(&img)).unwrap();
        fs.set_clock(clock);
        let root = fs.root();
        let mut rng = Rng(3);
        let mut dirs = vec![root];
        for i in 0..400 {
            let d = dirs[rng.below(dirs.len() as u64) as usize];
            match rng.below(10) {
                0 => {
                    if let Ok(n) = fs.create(d, &format!("d{i}"), true) {
                        dirs.push(n);
                    }
                }
                1..=6 => {
                    let n = fs.create(d, &format!("f{i}"), false).unwrap();
                    let len = rng.below(200_000) as usize;
                    let off = rng.below(50_000);
                    fs.write(n, off, &rng.bytes(len)).unwrap();
                }
                7 => {
                    let list = fs.readdir(d).unwrap();
                    if let Some(e) = list.iter().find(|e| !e.meta.is_dir) {
                        fs.remove(d, &e.name).unwrap();
                    }
                }
                8 => {
                    let list = fs.readdir(d).unwrap();
                    if let Some(e) = list.iter().find(|e| !e.meta.is_dir) {
                        fs.truncate(e.node, rng.below(e.meta.size + 1)).unwrap();
                    }
                }
                _ => {
                    let list = fs.readdir(d).unwrap();
                    if let Some(e) = list.iter().find(|e| !e.meta.is_dir) {
                        let to = dirs[rng.below(dirs.len() as u64) as usize];
                        let _ = fs.rename(d, &e.name, to, &format!("r{i}"));
                    }
                }
            }
            if i % 50 == 0 {
                fs.flush().unwrap();
            }
        }
        fs.into_inner().save(&img);
        fsck_clean(&img);
        let r = check_img(&img, false);
        assert!(r.is_clean(), "{name}:\n{}", r.to_text());
    }
}

#[test]
fn bitmaps_and_counts() {
    if !have_e2fsprogs() {
        return;
    }
    let fx = fixture("bitmaps", &[]);
    let r = scenario(&fx, "freeb", &[], true, |img| {
        let b = bmap(img, "/victim2.bin", 0);
        debugfs_w(img, &[format!("freeb {b} 3")]);
    });
    assert!(has(&r, IssueKind::BlockBitmap));
    let r = scenario(&fx, "setb", &[], true, |img| {
        debugfs_w(img, &["setb 15000 7".into()]);
    });
    assert!(has(&r, IssueKind::BlockBitmap));
    let r = scenario(&fx, "zero-block-bitmap", &[], true, |img| {
        let b = gd_u32(img, 0, 0);
        write_at(img, b * block_size(img), &vec![0u8; block_size(img) as usize]);
    });
    assert!(has(&r, IssueKind::BlockBitmap));
    let r = scenario(&fx, "zero-inode-bitmap", &[], true, |img| {
        let b = gd_u32(img, 0, 4);
        write_at(img, b * block_size(img), &vec![0u8; block_size(img) as usize]);
    });
    assert!(has(&r, IssueKind::InodeBitmap));
    let r = scenario(&fx, "group-counts", &[], true, |img| {
        debugfs_w(
            img,
            &["set_bg 1 free_blocks_count 3".into(), "set_bg 1 checksum calc".into(), "set_bg 0 used_dirs_count 1".into(), "set_bg 0 checksum calc".into()],
        );
    });
    assert!(has(&r, IssueKind::FreeCount));
    let r = scenario(&fx, "superblock-counts", &[], false, |img| {
        debugfs_w(img, &["ssv free_blocks_count 1000".into(), "ssv free_inodes_count 77".into()]);
    });
    assert!(has(&r, IssueKind::FreeCount));
}

#[test]
fn checksums() {
    if !have_e2fsprogs() {
        return;
    }
    let fx = fixture("csums", &[]);
    let r = scenario(&fx, "superblock-csum", &[], true, |img| flip(img, 1024 + 0x3FC));
    assert!(has(&r, IssueKind::SuperblockChecksum));
    let r = scenario(&fx, "gd-csum", &[], true, |img| flip(img, gd_offset(img, 0) + 0x1E));
    assert!(has(&r, IssueKind::GroupDescChecksum));
    let r = scenario(&fx, "bitmap-csum", &[], true, |img| {
        // Change the stored checksum, then fix the descriptor checksum.
        flip(img, gd_offset(img, 0) + 0x18);
        debugfs_w(img, &["set_bg 0 checksum calc".into()]);
    });
    assert!(has(&r, IssueKind::BitmapChecksum));
    let r = scenario(&fx, "inode-csum", &[], true, |img| {
        let ino = ino_of(img, "/victim.txt");
        flip(img, inode_offset(img, ino) + 0x7C);
    });
    assert!(has(&r, IssueKind::InodeChecksum));
    let r = scenario(&fx, "dir-csum", &[], true, |img| {
        let b = bmap(img, "/", 0);
        flip(img, (b + 1) * block_size(img) - 1);
    });
    assert!(has(&r, IssueKind::DirChecksum));
    let r = scenario(&fx, "extent-csum", &[], true, |img| {
        let t = debugfs_text(img, "stat /frag.bin");
        let i = t.find("(ETB0):").expect("frag.bin has no extent block");
        let b: u64 = t[i + 7..].split(|c: char| !c.is_ascii_digit()).next().unwrap().parse().unwrap();
        let bs = block_size(img);
        // Tail checksum after 340 entries (4 KiB blocks).
        let max = (bs - 12) / 12;
        flip(img, b * bs + 12 + max * 12);
    });
    assert!(has(&r, IssueKind::ExtentTree));
    // The orphan file (mkfs.ext4 makes one with 4 KiB blocks): a stray entry,
    // then a broken block checksum.
    let compat = u32::from_le_bytes(read_at(&fx.pristine, 1024 + 0x5C, 4).try_into().unwrap());
    if compat & 0x1000 != 0 {
        let r = scenario(&fx, "orphan-file-entry", &[], true, |img| write_at(img, bmap(img, "<12>", 1) * block_size(img), &[5, 0, 0, 0]));
        assert!(has(&r, IssueKind::Orphans));
        let r = scenario(&fx, "orphan-file-csum", &[], true, |img| flip(img, (bmap(img, "<12>", 0) + 1) * block_size(img) - 1));
        assert!(has(&r, IssueKind::Orphans));
    }
}

#[test]
fn inodes_and_links() {
    if !have_e2fsprogs() {
        return;
    }
    let fx = fixture("inodes", &[]);
    let r = scenario(&fx, "link-counts", &[], true, |img| {
        debugfs_w(img, &["sif /victim.txt links_count 7".into(), "sif /dir2 links_count 9".into()]);
    });
    assert!(r.issues.iter().filter(|i| i.kind == IssueKind::LinkCount).count() == 2, "{}", r.to_text());
    let r = scenario(&fx, "links-zero", &["victim.txt"], true, |img| {
        debugfs_w(img, &["sif /victim.txt links_count 0".into()]);
    });
    assert!(has(&r, IssueKind::BadEntry));
    let r = scenario(&fx, "clri-file", &["victim2.bin"], true, |img| {
        debugfs_w(img, &["clri /victim2.bin".into()]);
    });
    assert!(has(&r, IssueKind::BadEntry) && has(&r, IssueKind::BlockBitmap));
    // A cleared folder: its children end up in lost+found.
    let mut sub_ino = 0;
    let mut child_ino = 0;
    let r = scenario(&fx, "clri-dir", &["dir2/"], true, |img| {
        sub_ino = ino_of(img, "/dir2/sub");
        child_ino = ino_of(img, "/dir2/child.txt");
        debugfs_w(img, &["clri /dir2".into()]);
    });
    assert!(has(&r, IssueKind::Unattached), "{}", r.to_text());
    let img = fx.t.path("clri-dir.img");
    assert_eq!(debugfs_cat(&img, &format!("/lost+found/#{child_ino}")), fx.files["dir2/child.txt"]);
    assert_eq!(debugfs_cat(&img, &format!("/lost+found/#{sub_ino}/leaf.txt")), fx.files["dir2/sub/leaf.txt"]);
    // Unlinked without dropping the link: moved to lost+found.
    let mut ino = 0;
    let r = scenario(&fx, "unlink", &["victim.txt"], true, |img| {
        ino = ino_of(img, "/victim.txt");
        debugfs_w(img, &["unlink /victim.txt".into()]);
    });
    assert!(has(&r, IssueKind::Unattached));
    assert_eq!(debugfs_cat(&fx.t.path("unlink.img"), &format!("/lost+found/#{ino}")), fx.files["victim.txt"]);
    // lost+found itself is gone too.
    let r = scenario(&fx, "no-lost-found", &["victim.txt"], true, |img| {
        ino = ino_of(img, "/victim.txt");
        debugfs_w(img, &["rmdir /lost+found".into(), "unlink /victim.txt".into()]);
    });
    assert!(has(&r, IssueKind::LostFound));
    assert_eq!(debugfs_cat(&fx.t.path("no-lost-found.img"), &format!("/lost+found/#{ino}")), fx.files["victim.txt"]);
    // A second link to a folder.
    let r = scenario(&fx, "dir-hard-link", &[], true, |img| {
        debugfs_w(img, &["link /dir2 /dir2-again".into()]);
    });
    assert!(has(&r, IssueKind::BadEntry));
    // The error flag alone (e2fsck -n does not count it as a problem).
    let r = scenario(&fx, "error-state", &[], false, |img| {
        debugfs_w(img, &["ssv state 3".into()]);
    });
    assert!(r.had_errors && has(&r, IssueKind::ErrorState));
    // An orphan list left by an interrupted delete.
    let r = scenario(&fx, "orphan", &["victim2.bin"], false, |img| {
        let ino = ino_of(img, "/victim2.bin");
        debugfs_w(img, &["unlink /victim2.bin".into(), format!("sif <{ino}> links_count 0"), format!("ssv last_orphan {ino}")]);
    });
    assert!(has(&r, IssueKind::Orphans));
}

#[test]
fn blocks_and_extents() {
    if !have_e2fsprogs() {
        return;
    }
    let fx = fixture("extents", &[]);
    let r = scenario(&fx, "out-of-range", &["victim2.bin"], true, |img| {
        debugfs_w(img, &["sif /victim2.bin block[5] 99999999".into()]);
    });
    assert!(has(&r, IssueKind::BadBlock));
    let r = scenario(&fx, "shared-blocks", &["victim.txt"], true, |img| {
        let b = bmap(img, "/victim2.bin", 0);
        debugfs_w(img, &[format!("sif /victim.txt block[5] {b}")]);
    });
    assert!(has(&r, IssueKind::CrossLinked), "{}", r.to_text());
    // victim.txt got its own copy of victim2.bin's first block.
    let img = fx.t.path("shared-blocks.img");
    let bs = block_size(&img) as usize;
    assert_eq!(debugfs_cat(&img, "/victim.txt")[..300], fx.files["victim2.bin"][..300]);
    assert_ne!(bmap(&img, "/victim.txt", 0), bmap(&img, "/victim2.bin", 0));
    let _ = bs;
    let r = scenario(&fx, "extent-header", &["frag.bin"], true, |img| {
        let t = debugfs_text(img, "stat /frag.bin");
        let i = t.find("(ETB0):").unwrap();
        let b: u64 = t[i + 7..].split(|c: char| !c.is_ascii_digit()).next().unwrap().parse().unwrap();
        write_at(img, b * block_size(img), &[0, 0]);
    });
    assert!(has(&r, IssueKind::ExtentTree));
    let r = scenario(&fx, "file-size", &["victim2.bin"], true, |img| {
        debugfs_w(img, &["sif /victim2.bin size 10".into()]);
    });
    assert!(has(&r, IssueKind::InodeSize));
    let r = scenario(&fx, "i-blocks", &[], true, |img| {
        debugfs_w(img, &["sif /big.bin blocks 8".into()]);
    });
    assert!(has(&r, IssueKind::InodeSize));
}

#[test]
fn directories() {
    if !have_e2fsprogs() {
        return;
    }
    let fx = fixture("dirs", &[]);
    // A bad rec_len in the middle of a block of /many.
    let r = scenario(&fx, "bad-rec-len", &["many/"], true, |img| {
        let b = bmap(img, "/many", 1);
        let bs = block_size(img);
        let blk = read_at(img, b * bs, bs as usize);
        // Third entry of the block.
        let mut off = 0usize;
        for _ in 0..2 {
            off += u16::from_le_bytes([blk[off + 4], blk[off + 5]]) as usize;
        }
        write_at(img, b * bs + off as u64 + 4, &5u16.to_le_bytes());
    });
    assert!(has(&r, IssueKind::DirBlock));
    // Every file of /many still exists (some now in lost+found).
    let img = fx.t.path("bad-rec-len.img");
    let in_many = debugfs_text(&img, "ls /many").matches("with-a-longer-name").count();
    assert!((150..300).contains(&in_many), "{in_many}");
    assert_eq!(r.moved as usize, 300 - in_many);
    let r = scenario(&fx, "dot-entry", &[], true, |img| {
        // Overwrite the '..' entry of /dir2/sub with a bogus inode.
        let b = bmap(img, "/dir2/sub", 0);
        write_at(img, b * block_size(img) + 12, &5000u32.to_le_bytes());
    });
    assert!(has(&r, IssueKind::DotEntry));
    let r = scenario(&fx, "bad-file-type", &[], true, |img| {
        let b = bmap(img, "/", 0);
        let bs = block_size(img);
        let blk = read_at(img, b * bs, bs as usize);
        let mut off = 0usize;
        loop {
            let nl = blk[off + 6] as usize;
            if &blk[off + 8..off + 8 + nl] == b"victim.txt" {
                break;
            }
            off += u16::from_le_bytes([blk[off + 4], blk[off + 5]]) as usize;
        }
        write_at(img, b * bs + off as u64 + 7, &[2]);
    });
    assert!(has(&r, IssueKind::BadEntry));
}

#[test]
fn superblock_and_unrepairable() {
    if !have_e2fsprogs() {
        return;
    }
    // 1 KiB blocks: 8 groups, backups in groups 1, 3, 5 and 7.
    let fx = fixture("super", &["-b", "1024"]);
    let r = scenario(&fx, "superblock-zeroed", &[], true, |img| write_at(img, 1024, &[0u8; 1024]));
    assert!(has(&r, IssueKind::Superblock));
    let r = scenario(&fx, "gdt-zeroed", &[], true, |img| {
        let bs = block_size(img);
        write_at(img, gd_offset(img, 0), &vec![0u8; bs as usize]);
    });
    assert!(has(&r, IssueKind::GroupDesc));
    // A destroyed root folder cannot be repaired here: reported, nothing written.
    let img = fx.copy("root-destroyed");
    debugfs_w(&img, &["clri <2>".into()]);
    let before = std::fs::read(&img).unwrap();
    let r = check_img(&img, true);
    assert!(has(&r, IssueKind::RootDir), "{}", r.to_text());
    assert_eq!(r.fixed(), 0);
    assert_eq!(std::fs::read(&img).unwrap(), before);
    // A damaged superblock (the magic number survived) and no backup.
    let img = fx.copy("no-superblock");
    write_at(&img, 1024, &[0u8; 0x30]);
    for g in [1u64, 3, 5, 7] {
        write_at(&img, (g * 8192 + 1) * 1024, &[0u8; 1024]);
    }
    let r = check_img(&img, true);
    assert!(has(&r, IssueKind::Superblock) && r.fixed() == 0, "{}", r.to_text());
    // Nothing that looks like ext4.
    write_at(&img, 1024, &[0u8; 1024]);
    assert_eq!(check_device(MemDev::load(&img), &opts(false)).err(), Some(ext4::Error::Unsupported));
}

#[test]
fn random_damage_never_panics() {
    if !have_e2fsprogs() {
        return;
    }
    let mut rng = Rng(99);
    for args in [vec![], vec!["-b", "1024", "-O", "^metadata_csum"]] {
        let fx = fixture("random", &args);
        let pristine = std::fs::read(&fx.pristine).unwrap();
        let mut clean_after = 0;
        let mut repaired = 0;
        for round in 0..80 {
            let mut v = pristine.clone();
            let flips = 1 + rng.below(30) as usize;
            for _ in 0..flips {
                let at = if rng.below(3) == 0 { rng.below(v.len() as u64) as usize } else { rng.below(2 * MB as u64) as usize };
                v[at] = rng.next() as u8;
            }
            let (r, _) = match check_device(MemDev::from_vec(v.clone()), &opts(false)) {
                Ok(x) => x,
                Err(_) => continue,
            };
            let _ = r.to_text();
            let Ok((rr, dev)) = check_device(MemDev::from_vec(v), &opts(true)) else { continue };
            if rr.fixed() == rr.problems() && rr.problems() > 0 {
                repaired += 1;
                let img = fx.t.path("round.img");
                dev.save(&img);
                if e2fsck_n(&img).0 == 0 {
                    clean_after += 1;
                } else if std::env::var_os("EXT4_TEST_VERBOSE").is_some() {
                    eprintln!("round {round}: e2fsck not clean after repair:\n{}\n{}", rr.to_text(), e2fsck_n(&img).1);
                }
                // The repaired volume checks clean (or at least does not panic).
                let _ = check_device(MemDev::load(&img), &opts(false));
            }
        }
        eprintln!("{args:?}: {repaired} rounds fully repaired, {clean_after} of them e2fsck-clean");
        assert_eq!(clean_after, repaired, "{args:?}: a repair that reported success left problems for e2fsck (EXT4_TEST_VERBOSE=1 shows them)");
    }
}
