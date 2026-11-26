//! Interoperability tests against mtools (mformat/mcopy/mmd/mdir/mtype) and
//! dosfstools (fsck.fat). Each test is skipped if the tools are missing.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use common::{MB, MemDev, Rng};
use fat::{FatFs, FatType, Node, format};

fn have(tool: &str) -> bool {
    Command::new(tool).arg("--version").output().is_ok()
}

fn mtools_available() -> bool {
    let ok = ["mformat", "mcopy", "mmd", "mdir", "mtype"]
        .iter()
        .all(|t| have(t));
    if !ok {
        eprintln!("mtools not installed; skipping");
    }
    ok
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("fat-test-{}-{name}", std::process::id()));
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

fn mt(tool: &str, img: &Path, args: &[&str]) -> std::process::Output {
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
        "{tool} {args:?} failed: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

/// Recursive bare listing via `mdir -b`, as sorted paths (dirs end in '/').
fn mdir_list(img: &Path, dir: &str) -> Vec<String> {
    let out = mt("mdir", img, &["-b", dir]);
    let mut v: Vec<String> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| l.trim_end().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    v.sort();
    v
}

/// Copy a file out of the image with mcopy and return its contents.
fn mget(img: &Path, tmp: &TempDir, path: &str) -> Vec<u8> {
    let dst = tmp.path("mget.out");
    let _ = std::fs::remove_file(&dst);
    mt("mcopy", img, &["-n", "-o", path, dst.to_str().unwrap()]);
    std::fs::read(&dst).unwrap()
}

fn mput(img: &Path, tmp: &TempDir, path: &str, data: &[u8]) {
    let src = tmp.path("mput.in");
    std::fs::write(&src, data).unwrap();
    mt("mcopy", img, &["-o", src.to_str().unwrap(), path]);
}

/// Run `fsck.fat -n` if available and assert it reports no problems.
fn fsck_clean(img: &Path) {
    if !have("fsck.fat") && Command::new("fsck.fat").arg("-V").output().is_err() {
        eprintln!("fsck.fat not installed; skipping fsck check");
        return;
    }
    let out = Command::new("fsck.fat")
        .arg("-n")
        .arg("-V")
        .arg(img)
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    eprintln!("fsck.fat output:\n{text}");
    assert!(out.status.success(), "fsck.fat reported errors:\n{text}");
    // fsck.fat -n exits 0 even for some warnings; reject anything that
    // looks like a repair suggestion.
    for bad in [
        "differ",
        "Free cluster summary wrong",
        "Dirty bit",
        "Orphan",
        "invalid",
        "Bad",
        "lost",
    ] {
        assert!(!text.contains(bad), "fsck.fat complained ({bad}):\n{text}");
    }
}

fn load(img: &Path) -> MemDev {
    MemDev::from_vec(std::fs::read(img).unwrap())
}

fn store(img: &Path, dev: MemDev) {
    std::fs::write(img, dev.into_vec()).unwrap();
}

fn resolve(fs: &mut FatFs<MemDev>, path: &str) -> Node {
    let mut n = fs.root();
    for part in path.split('/').filter(|p| !p.is_empty()) {
        n = fs
            .lookup(n, part)
            .unwrap_or_else(|e| panic!("lookup {part} in {path}: {e:?}"));
    }
    n
}

fn read_all(fs: &mut FatFs<MemDev>, n: Node) -> Vec<u8> {
    let size = fs.meta(n).unwrap().size as usize;
    let mut buf = vec![0u8; size];
    assert_eq!(fs.read(n, 0, &mut buf).unwrap(), size);
    buf
}

/// Populate an mtools-made image, read it with the library, modify it with
/// the library, and verify the result with mtools.
fn roundtrip(img: &Path, tmp: &TempDir, expect_type: FatType) {
    let mut rng = Rng(99);
    let big = rng.bytes(300_000);
    mt("mmd", img, &["::/Some Directory"]);
    mt("mmd", img, &["::/Some Directory/เอกสาร"]);
    mput(img, tmp, "::/เอกสาร.txt", "สวัสดีครับ\n".as_bytes());
    mput(img, tmp, "::/README.TXT", b"plain short name\n");
    mput(img, tmp, "::/Some Directory/big file.bin", &big);
    mput(
        img,
        tmp,
        "::/Some Directory/เอกสาร/note with a long name.md",
        b"# note\n",
    );
    for i in 0..30 {
        mput(
            img,
            tmp,
            &format!("::/Some Directory/entry number {i}.txt"),
            format!("{i}").as_bytes(),
        );
    }

    // Read with the library.
    let mut fs = FatFs::mount(load(img)).unwrap();
    assert_eq!(fs.fat_type(), expect_type);
    assert_eq!(fs.label(), "INTEROP");
    let n = resolve(&mut fs, "เอกสาร.txt");
    assert_eq!(read_all(&mut fs, n), "สวัสดีครับ\n".as_bytes());
    let n = resolve(&mut fs, "readme.txt");
    assert_eq!(read_all(&mut fs, n), b"plain short name\n");
    let n = resolve(&mut fs, "some directory/BIG FILE.BIN");
    assert!(read_all(&mut fs, n) == big);
    let n = resolve(&mut fs, "Some Directory/เอกสาร/note with a long name.md");
    assert_eq!(read_all(&mut fs, n), b"# note\n");
    let sd = resolve(&mut fs, "Some Directory");
    let mut names: Vec<String> = fs
        .readdir(sd)
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    names.sort();
    assert_eq!(names.len(), 32);
    assert!(names.iter().any(|n| n == "entry number 17.txt"));
    for i in 0..30 {
        let n = fs.lookup(sd, &format!("entry number {i}.txt")).unwrap();
        assert_eq!(read_all(&mut fs, n), format!("{i}").as_bytes());
    }

    // Modify with the library.
    fs.set_clock(|| 1_700_000_000);
    let root = fs.root();
    let d = fs.create(root, "สร้างโดย ochere", true).unwrap();
    let f = fs.create(d, "ข้อความ.txt", false).unwrap();
    fs.write(f, 0, "ภาษาไทย\n".as_bytes()).unwrap();
    let f = fs.create(d, "Mixed Case Long Name.Text", false).unwrap();
    let big2 = rng.bytes(200_000);
    fs.write(f, 0, &big2).unwrap();
    let f = fs.create(d, "SHORT.TXT", false).unwrap();
    fs.write(f, 0, b"short\n").unwrap();
    let f = fs.create(d, "lower.txt", false).unwrap();
    fs.write(f, 0, b"lower\n").unwrap();
    for i in 0..40 {
        let f = fs
            .create(d, &format!("generated file {i}.dat"), false)
            .unwrap();
        fs.write(f, 0, format!("gen {i}").as_bytes()).unwrap();
    }
    // Append to an existing mtools-written file.
    let n = resolve(&mut fs, "readme.txt");
    fs.write(n, 17, b"appended\n").unwrap();
    // Move and delete.
    fs.rename(sd, "big file.bin", d, "moved big.bin").unwrap();
    fs.remove(sd, "entry number 3.txt").unwrap();
    let doc = resolve(&mut fs, "Some Directory/เอกสาร");
    fs.remove(doc, "note with a long name.md").unwrap();
    fs.remove(sd, "เอกสาร").unwrap();
    fs.create(sd, "subdir made by lib", true).unwrap();
    fs.rename(root, "Some Directory", d, "nested dir").unwrap();
    fs.flush().unwrap();
    store(img, fs.into_inner());

    // Verify with mtools.
    let top = mdir_list(img, "::/");
    assert_eq!(
        top,
        vec!["::/README.TXT", "::/สร้างโดย ochere/", "::/เอกสาร.txt"]
    );
    let inner = mdir_list(img, "::/สร้างโดย ochere");
    for want in [
        "::/สร้างโดย ochere/ข้อความ.txt",
        "::/สร้างโดย ochere/Mixed Case Long Name.Text",
        "::/สร้างโดย ochere/SHORT.TXT",
        "::/สร้างโดย ochere/lower.txt",
        "::/สร้างโดย ochere/moved big.bin",
        "::/สร้างโดย ochere/nested dir/",
        "::/สร้างโดย ochere/generated file 39.dat",
    ] {
        assert!(
            inner.iter().any(|l| l == want),
            "missing {want} in {inner:#?}"
        );
    }
    assert_eq!(inner.len(), 46);
    assert_eq!(
        mget(img, tmp, "::/สร้างโดย ochere/ข้อความ.txt"),
        "ภาษาไทย\n".as_bytes()
    );
    assert!(mget(img, tmp, "::/สร้างโดย ochere/Mixed Case Long Name.Text") == big2);
    assert!(mget(img, tmp, "::/สร้างโดย ochere/moved big.bin") == big);
    assert_eq!(mget(img, tmp, "::/สร้างโดย ochere/SHORT.TXT"), b"short\n");
    assert_eq!(mget(img, tmp, "::/สร้างโดย ochere/lower.txt"), b"lower\n");
    assert_eq!(
        mget(img, tmp, "::/README.TXT"),
        b"plain short name\nappended\n"
    );
    for i in 0..40 {
        let p = format!("::/สร้างโดย ochere/generated file {i}.dat");
        assert_eq!(mget(img, tmp, &p), format!("gen {i}").as_bytes());
    }
    let nested = mdir_list(img, "::/สร้างโดย ochere/nested dir");
    assert_eq!(nested.len(), 30, "{nested:#?}");
    assert!(nested.iter().any(|l| l.ends_with("/subdir made by lib/")));
    assert!(!nested.iter().any(|l| l.ends_with("entry number 3.txt")));
    let typed = mt(
        "mtype",
        img,
        &["::/สร้างโดย ochere/nested dir/entry number 7.txt"],
    );
    assert_eq!(typed.stdout, b"7");
    // mtools can still write after our changes.
    mput(
        img,
        tmp,
        "::/สร้างโดย ochere/nested dir/subdir made by lib/from mtools.txt",
        b"mt\n",
    );
    let mut fs = FatFs::mount(load(img)).unwrap();
    let n = resolve(
        &mut fs,
        "สร้างโดย ochere/nested dir/subdir made by lib/from mtools.txt",
    );
    assert_eq!(read_all(&mut fs, n), b"mt\n");
    let nd = resolve(&mut fs, "สร้างโดย ochere/nested dir");
    assert_eq!(
        fs.lookup(nd, "..").unwrap(),
        resolve(&mut fs, "สร้างโดย ochere")
    );
    fsck_clean(img);
}

#[test]
fn mformat_fat32_roundtrip() {
    if !mtools_available() {
        return;
    }
    let tmp = TempDir::new("fat32");
    let img = tmp.path("fat32.img");
    std::fs::write(&img, vec![0u8; 48 * MB]).unwrap();
    mt("mformat", &img, &["-F", "-v", "INTEROP", "::"]);
    roundtrip(&img, &tmp, FatType::Fat32);
}

#[test]
fn mformat_fat32_big_clusters_roundtrip() {
    if !mtools_available() {
        return;
    }
    let tmp = TempDir::new("fat32c");
    let img = tmp.path("fat32c.img");
    std::fs::write(&img, vec![0u8; 64 * MB]).unwrap();
    mt("mformat", &img, &["-F", "-c", "8", "-v", "INTEROP", "::"]);
    roundtrip(&img, &tmp, FatType::Fat32);
}

#[test]
fn mformat_fat16_roundtrip() {
    if !mtools_available() {
        return;
    }
    let tmp = TempDir::new("fat16");
    let img = tmp.path("fat16.img");
    std::fs::write(&img, vec![0u8; 32 * MB]).unwrap();
    mt(
        "mformat",
        &img,
        &["-T", "65536", "-h", "64", "-s", "32", "-v", "INTEROP", "::"],
    );
    roundtrip(&img, &tmp, FatType::Fat16);
}

#[test]
fn mformat_fat12_roundtrip() {
    if !mtools_available() {
        return;
    }
    let tmp = TempDir::new("fat12");
    let img = tmp.path("fat12.img");
    std::fs::write(&img, vec![0u8; 1440 * 1024]).unwrap();
    mt("mformat", &img, &["-f", "1440", "-v", "INTEROP", "::"]);
    roundtrip(&img, &tmp, FatType::Fat12);
}

#[test]
fn own_format_readable_by_mtools() {
    if !mtools_available() {
        return;
    }
    let tmp = TempDir::new("own");
    let img = tmp.path("own.img");
    let dev = MemDev::new(64 * MB);
    format(&dev, "OCHERE").unwrap();
    let mut fs = FatFs::mount(dev).unwrap();
    fs.set_clock(|| 1_700_000_000);
    let root = fs.root();
    let d = fs.create(root, "เอกสาร", true).unwrap();
    let f = fs.create(d, "เอกสาร.txt", false).unwrap();
    fs.write(f, 0, "ข้อมูล\n".as_bytes()).unwrap();
    let mut rng = Rng(5);
    let big = rng.bytes(5 * MB + 3);
    let f = fs.create(root, "Big Binary File.bin", false).unwrap();
    fs.write(f, 0, &big).unwrap();
    for i in 0..100 {
        fs.create(d, &format!("child {i}"), i % 10 == 0).unwrap();
    }
    for i in (0..100).step_by(3) {
        fs.remove(d, &format!("child {i}")).unwrap();
    }
    fs.flush().unwrap();
    store(&img, fs.into_inner());

    let out = mt("mdir", &img, &["::/"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("Volume in drive : is OCHERE"), "{text}");
    let top = mdir_list(&img, "::/");
    assert_eq!(top, vec!["::/Big Binary File.bin", "::/เอกสาร/"]);
    assert!(mget(&img, &tmp, "::/Big Binary File.bin") == big);
    assert_eq!(
        mget(&img, &tmp, "::/เอกสาร/เอกสาร.txt"),
        "ข้อมูล\n".as_bytes()
    );
    let inner = mdir_list(&img, "::/เอกสาร");
    assert_eq!(inner.len(), 1 + 100 - 34);
    // Timestamps as seen by mtools (UTC).
    let out = mt("mdir", &img, &["::/เอกสาร"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("2023-11-14"), "{text}");
    fsck_clean(&img);
}
