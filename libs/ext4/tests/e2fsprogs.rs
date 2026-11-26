//! Interoperability tests against e2fsprogs: images are made with
//! mkfs.ext4, modified through the crate, then checked with `e2fsck -fn`
//! (must be clean) and read back with debugfs. Skipped if the tools are
//! missing.

mod common;

use std::collections::BTreeMap;
use std::path::Path;

use common::*;
use ext4::{Error, Ext4Fs, Node};

type Fs = Ext4Fs<MemDev>;

fn mount(img: &Path) -> Fs {
    let mut fs = Ext4Fs::mount(MemDev::load(img)).expect("mount");
    fs.set_clock(clock);
    fs
}

fn unmount(fs: Fs, img: &Path) {
    let dev = fs.into_inner();
    dev.save(img);
}

fn read_all(fs: &mut Fs, n: Node) -> Vec<u8> {
    let size = fs.meta(n).unwrap().size as usize;
    let mut v = vec![0u8; size + 17];
    let mut off = 0;
    loop {
        let k = fs.read(n, off as u64, &mut v[off..]).unwrap();
        if k == 0 {
            break;
        }
        off += k;
    }
    v.truncate(off);
    v
}

fn write_file(fs: &mut Fs, dir: Node, name: &str, data: &[u8]) -> Node {
    let n = match fs.lookup(dir, name) {
        Ok(n) => n,
        Err(_) => fs.create(dir, name, false).unwrap(),
    };
    fs.truncate(n, 0).unwrap();
    assert_eq!(fs.write(n, 0, data).unwrap(), data.len());
    n
}

#[test]
fn reads_mkfs_populated_image() {
    if !have_e2fsprogs() {
        return;
    }
    let t = TempDir::new("populated");
    let st = t.path("staging");
    std::fs::create_dir_all(st.join("Documents/deep/er/still")).unwrap();
    std::fs::create_dir_all(st.join("many")).unwrap();
    let mut rng = Rng(7);
    let mut expect: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for (p, n) in [("Documents/welcome.txt", 30usize), ("Documents/deep/er/still/x.bin", 100_000), ("big.bin", 3 * MB + 123), ("empty", 0)] {
        let d = rng.bytes(n);
        std::fs::write(st.join(p), &d).unwrap();
        expect.insert(p.to_string(), d);
    }
    for i in 0..600 {
        let p = format!("many/file-{i:04}-with-a-longer-name.txt");
        let d = format!("contents of {i}\n").into_bytes();
        std::fs::write(st.join(&p), &d).unwrap();
        expect.insert(p, d);
    }
    let img = t.path("img");
    mkfs(&img, 64, &[], Some(&st));
    let mut fs = mount(&img);
    assert_eq!(fs.label(), "TEST");
    assert!(!fs.read_only(), "{:?}", fs.read_only_reason());
    for (p, d) in &expect {
        let n = fs.lookup_path(p).unwrap_or_else(|e| panic!("{p}: {e}"));
        assert_eq!(&read_all(&mut fs, n), d, "{p}");
    }
    let many = fs.lookup_path("many").unwrap();
    assert_eq!(fs.readdir(many).unwrap().len(), 600);
    let root = fs.root();
    let names: Vec<String> = fs.readdir(root).unwrap().into_iter().map(|e| e.name).collect();
    for n in ["Documents", "many", "big.bin", "empty", "lost+found"] {
        assert!(names.iter().any(|x| x == n), "{n} missing in {names:?}");
    }
    assert_eq!(fs.lookup(root, "nope"), Err(Error::NotFound));
    drop(fs);
    fsck_clean(&img);
}

#[test]
fn many_operations_stay_consistent() {
    if !have_e2fsprogs() {
        return;
    }
    for (name, args) in [
        ("default", vec![]),
        ("1k-blocks", vec!["-b", "1024"]),
        ("csum-seed-orphan-file", vec!["-O", "metadata_csum_seed,orphan_file"]),
        ("no-csum", vec!["-O", "^metadata_csum,uninit_bg"]),
    ] {
        eprintln!("variant {name}");
        many_ops_variant(name, &args);
    }
}

fn many_ops_variant(name: &str, args: &[&str]) {
    let t = TempDir::new(&format!("ops-{name}"));
    let img = t.path("img");
    mkfs(&img, 128, args, None);
    let mut fs = mount(&img);
    let root = fs.root();
    let mut rng = Rng(42);
    let mut expect: BTreeMap<String, Vec<u8>> = BTreeMap::new();

    // Files of various sizes, appends, overwrites, sparse writes.
    let docs = fs.create(root, "Documents", true).unwrap();
    for i in 0..40 {
        let n = (rng.below(200_000) + 1) as usize;
        let d = rng.bytes(n);
        write_file(&mut fs, docs, &format!("f{i}.bin"), &d);
        expect.insert(format!("Documents/f{i}.bin"), d);
    }
    // append
    let f = fs.lookup(docs, "f3.bin").unwrap();
    let extra = rng.bytes(12_345);
    let size = fs.meta(f).unwrap().size;
    fs.write(f, size, &extra).unwrap();
    expect.get_mut("Documents/f3.bin").unwrap().extend_from_slice(&extra);
    // overwrite in the middle
    let f = fs.lookup(docs, "f4.bin").unwrap();
    let patch = rng.bytes(5000);
    let e = expect.get_mut("Documents/f4.bin").unwrap();
    let at = e.len() / 3;
    fs.write(f, at as u64, &patch).unwrap();
    let end = (at + patch.len()).max(e.len());
    e.resize(end, 0);
    e[at..at + patch.len()].copy_from_slice(&patch);
    // sparse: write far beyond EOF
    let f = fs.create(docs, "sparse", false).unwrap();
    fs.write(f, 10 * MB as u64 + 7, b"tail").unwrap();
    let mut sp = vec![0u8; 10 * MB + 7];
    sp.extend_from_slice(b"tail");
    expect.insert("Documents/sparse".into(), sp);
    // truncate down (not block aligned), then grow again
    let f = fs.lookup(docs, "f5.bin").unwrap();
    let e = expect.get_mut("Documents/f5.bin").unwrap();
    let keep = e.len() / 2 + 1;
    fs.truncate(f, keep as u64).unwrap();
    e.truncate(keep);
    fs.truncate(f, keep as u64 + 9000).unwrap();
    e.resize(keep + 9000, 0);
    // truncate to zero
    let f = fs.lookup(docs, "f6.bin").unwrap();
    fs.truncate(f, 0).unwrap();
    expect.insert("Documents/f6.bin".into(), vec![]);

    // Deep directories.
    let mut d = root;
    let mut path = String::new();
    for i in 0..40 {
        let nm = format!("level{i}");
        d = fs.create(d, &nm, true).unwrap();
        path.push_str(&nm);
        path.push('/');
    }
    let data = b"deep down".to_vec();
    write_file(&mut fs, d, "leaf.txt", &data);
    expect.insert(format!("{path}leaf.txt"), data);

    // A directory with 2000 entries; remove every third, rename some.
    let big = fs.create(root, "big", true).unwrap();
    for i in 0..2000 {
        let nm = format!("entry-number-{i:05}");
        let d = format!("{i}").into_bytes();
        write_file(&mut fs, big, &nm, &d);
        expect.insert(format!("big/{nm}"), d);
    }
    for i in (0..2000).step_by(3) {
        let nm = format!("entry-number-{i:05}");
        fs.remove(big, &nm).unwrap();
        expect.remove(&format!("big/{nm}"));
    }
    for i in (1..2000).step_by(7) {
        let nm = format!("entry-number-{i:05}");
        if let Some(v) = expect.remove(&format!("big/{nm}")) {
            let nn = format!("renamed-{i}");
            fs.rename(big, &nm, docs, &nn).unwrap();
            expect.insert(format!("Documents/{nn}"), v);
        }
    }
    assert_eq!(fs.readdir(big).unwrap().len(), expect.keys().filter(|k| k.starts_with("big/")).count());

    // Rename over an existing file, rename a directory to a new parent.
    let a = expect.remove("Documents/f7.bin").unwrap();
    fs.rename(docs, "f7.bin", docs, "f8.bin").unwrap();
    expect.insert("Documents/f8.bin".into(), a);
    fs.rename(root, "level0", docs, "moved").unwrap();
    let moved: Vec<(String, Vec<u8>)> = expect.iter().filter(|(k, _)| k.starts_with("level0/")).map(|(k, v)| (k.clone(), v.clone())).collect();
    for (k, v) in moved {
        expect.remove(&k);
        expect.insert(format!("Documents/moved/{}", &k["level0/".len()..]), v);
    }
    // Errors.
    assert_eq!(fs.remove(root, "Documents"), Err(Error::NotEmpty));
    assert_eq!(fs.create(docs, "f8.bin", false), Err(Error::Exists));
    let moved = fs.lookup(docs, "moved").unwrap();
    assert_eq!(fs.rename(docs, "moved", moved, "x"), Err(Error::InvalidName));
    assert_eq!(fs.create(root, "a/b", false), Err(Error::InvalidName));
    // Empty dir removal.
    fs.create(root, "gone", true).unwrap();
    fs.remove(root, "gone").unwrap();
    // Delete some files.
    for i in 10..20 {
        fs.remove(docs, &format!("f{i}.bin")).unwrap();
        expect.remove(&format!("Documents/f{i}.bin"));
    }

    // Verify through the crate, then flush and check with e2fsprogs.
    for (p, d) in &expect {
        let n = fs.lookup_path(p).unwrap_or_else(|e| panic!("{p}: {e}"));
        assert!(read_all(&mut fs, n) == *d, "{p} differs");
    }
    unmount(fs, &img);
    fsck_clean(&img);
    for (i, (p, d)) in expect.iter().enumerate() {
        if i % 25 == 0 || d.len() > 100_000 {
            assert!(debugfs_cat(&img, p) == *d, "debugfs {p} differs");
        }
    }
    // Remount and verify again.
    let mut fs = mount(&img);
    for (p, d) in &expect {
        let n = fs.lookup_path(p).unwrap();
        assert!(read_all(&mut fs, n) == *d, "{p} differs after remount");
    }
    let n = fs.lookup_path("Documents/f8.bin").unwrap();
    let m = fs.meta(n).unwrap();
    assert_eq!(m.mtime, clock() as i64);
    drop(fs);
}

#[test]
fn fragmented_50mib_file_builds_deep_extent_tree() {
    if !have_e2fsprogs() {
        return;
    }
    let t = TempDir::new("big");
    let img = t.path("img");
    mkfs(&img, 160, &[], None);
    let mut fs = mount(&img);
    let root = fs.root();
    let f = fs.create(root, "big.bin", false).unwrap();
    let bs = fs.block_size();
    let nblk = 50 * MB / bs;
    let mut rng = Rng(99);
    let content = rng.bytes(nblk * bs);
    // Even blocks first (each becomes its own extent), then odd ones.
    for pass in 0..2 {
        for b in (pass..nblk).step_by(2) {
            fs.write(f, (b * bs) as u64, &content[b * bs..(b + 1) * bs]).unwrap();
        }
    }
    assert_eq!(read_all(&mut fs, f), content);
    unmount(fs, &img);
    fsck_clean(&img);
    let stat = String::from_utf8_lossy(&debugfs(&img, "ex big.bin")).into_owned();
    let levels = stat.lines().filter_map(|l| l.split_whitespace().next()).filter_map(|w| w.split('/').next()?.parse::<u32>().ok()).max();
    assert!(levels.unwrap_or(0) >= 2, "expected a depth >= 2 tree:\n{}", &stat[..stat.len().min(2000)]);
    assert!(debugfs_cat(&img, "big.bin") == content);
    // Partial truncate, then delete.
    let mut fs = mount(&img);
    let f = fs.lookup(fs.root(), "big.bin").unwrap();
    fs.truncate(f, (20 * MB + 5) as u64).unwrap();
    unmount(fs, &img);
    fsck_clean(&img);
    assert!(debugfs_cat(&img, "big.bin") == content[..20 * MB + 5]);
    let mut fs = mount(&img);
    let free_before = fs.free_bytes();
    let root = fs.root();
    fs.remove(root, "big.bin").unwrap();
    assert!(fs.free_bytes() > free_before + 19 * MB as u64);
    unmount(fs, &img);
    fsck_clean(&img);
}

#[test]
fn htree_directories_are_read_and_unindexed_on_write() {
    if !have_e2fsprogs() {
        return;
    }
    let t = TempDir::new("htree");
    let img = t.path("img");
    mkfs(&img, 64, &[], None);
    let mut fs = mount(&img);
    let root = fs.root();
    let d = fs.create(root, "dir", true).unwrap();
    for i in 0..3000 {
        fs.create(d, &format!("name-{i}"), false).unwrap();
    }
    unmount(fs, &img);
    // Let e2fsck build the htree index.
    let (code, text) = e2fsck(&img, "-fyD");
    assert!(code <= 1, "{text}");
    fsck_clean(&img);
    let stat = String::from_utf8_lossy(&debugfs(&img, "stat dir")).into_owned();
    assert!(stat.contains("Flags: 0x81000") || stat.contains("Flags: 0x1000"), "dir not indexed:\n{stat}");
    let mut fs = mount(&img);
    let d = fs.lookup(fs.root(), "dir").unwrap();
    assert_eq!(fs.readdir(d).unwrap().len(), 3000);
    for i in (0..3000).step_by(97) {
        fs.lookup(d, &format!("name-{i}")).unwrap();
    }
    for i in 0..100 {
        fs.remove(d, &format!("name-{i}")).unwrap();
    }
    fs.create(d, "new-one", false).unwrap();
    unmount(fs, &img);
    fsck_clean(&img);
    let ls = String::from_utf8_lossy(&debugfs(&img, "ls -l dir")).into_owned();
    assert!(ls.contains("new-one") && !ls.contains("name-5 ") && ls.contains("name-2999"));
}

#[test]
fn unsupported_features_mount_read_only() {
    if !have_e2fsprogs() {
        return;
    }
    let t = TempDir::new("ro");
    let img = t.path("img");
    mkfs(&img, 32, &["-O", "inline_data"], None);
    let mut fs = mount(&img);
    assert!(fs.read_only());
    let root = fs.root();
    assert_eq!(fs.create(root, "x", false), Err(Error::ReadOnly));
    assert!(fs.readdir(root).is_ok());
    mkfs(&img, 32, &["-O", "quota"], None);
    let fs = mount(&img);
    assert!(fs.read_only(), "quota is not maintained, must be read-only");
}

/// Symbolic links: created by the crate (inline "fast" targets under 60
/// bytes, longer ones in a data block) they pass e2fsck and read back through
/// debugfs; created by mkfs they read back through the crate; removing them
/// frees everything; bad targets and non-links are refused.
#[test]
fn symlinks_interoperate() {
    if !have_e2fsprogs() {
        return;
    }
    let t = TempDir::new("symlinks");
    let st = t.path("staging");
    std::fs::create_dir_all(st.join("Documents")).unwrap();
    std::fs::write(st.join("Documents/a.txt"), b"aaa").unwrap();
    symlink("Documents/a.txt", &st.join("tool-link"));
    let img = t.path("img");
    mkfs(&img, 16, &[], Some(&st));
    let long_target = format!("/home/{}", "x/".repeat(100)); // 206 bytes: a block, not the inode
    let mut fs = mount(&img);
    let root = fs.root();
    // Made by mkfs.
    let tl = fs.lookup(root, "tool-link").unwrap();
    assert_eq!(fs.meta(tl).unwrap().kind, ext4::FileKind::Symlink);
    assert_eq!(fs.read_link(tl).unwrap(), "Documents/a.txt");
    // Made by the crate.
    let short = fs.symlink(root, "short", "Documents/a.txt").unwrap();
    let long = fs.symlink(root, "long", &long_target).unwrap();
    assert_eq!(fs.read_link(short).unwrap(), "Documents/a.txt");
    assert_eq!(fs.read_link(long).unwrap(), long_target);
    assert_eq!(fs.meta(long).unwrap().size, long_target.len() as u64);
    // Refused.
    assert_eq!(fs.symlink(root, "short", "elsewhere"), Err(Error::Exists));
    assert_eq!(fs.symlink(root, "empty", ""), Err(Error::InvalidName));
    assert_eq!(fs.symlink(root, "nul", "a\0b"), Err(Error::InvalidName));
    assert_eq!(fs.symlink(root, "huge", &"y".repeat(5000)), Err(Error::NoSpace));
    assert_eq!(fs.symlink(root, "bad/name", "t"), Err(Error::InvalidName));
    let file = fs.lookup_path("Documents/a.txt").unwrap();
    assert_eq!(fs.symlink(file, "inside-a-file", "t"), Err(Error::NotDir));
    assert_eq!(fs.read_link(file), Err(Error::InvalidName));
    assert_eq!(fs.read_link(root), Err(Error::InvalidName));
    // Writing through a link node is not allowed (the VFS follows links first).
    assert!(fs.write(short, 0, b"zz").is_err());
    unmount(fs, &img);
    fsck_clean(&img);
    let stat = String::from_utf8_lossy(&debugfs(&img, "stat /short")).into_owned();
    assert!(stat.contains("Fast link dest: \"Documents/a.txt\""), "{stat}");
    assert_eq!(debugfs_cat(&img, "/long"), long_target.as_bytes());
    // Remove both; e2fsck must find nothing left behind.
    let mut fs = mount(&img);
    let root = fs.root();
    fs.remove(root, "short").unwrap();
    fs.remove(root, "long").unwrap();
    assert_eq!(fs.lookup(root, "long"), Err(Error::NotFound));
    unmount(fs, &img);
    fsck_clean(&img);
    assert!(String::from_utf8_lossy(&debugfs(&img, "ls /")).find("short").is_none());
}

#[test]
fn owners_and_modes_interoperate() {
    if !have_e2fsprogs() {
        return;
    }
    let t = TempDir::new("owners");
    let img = t.path("img");
    mkfs(&img, 16, &["-E", "root_owner=1000:1000"], None);
    let mut fs = mount(&img);
    let root = fs.root();
    let rm = fs.meta(root).unwrap();
    assert_eq!((rm.uid, rm.gid), (1000, 1000));
    // Inherited from the directory, default permissions.
    let plain = fs.create(root, "plain", false).unwrap();
    let m = fs.meta(plain).unwrap();
    assert_eq!((m.uid, m.gid, m.mode & 0o7777), (1000, 1000, 0o644));
    // Explicit owner above 65535 (both halves of the id are stored).
    let big = ext4::Owner { uid: 70_000, gid: 70_001, perm: 0o600 };
    let secret = fs.create_as(root, "secret", false, Some(big)).unwrap();
    let dir = fs.create_as(root, "shared", true, Some(ext4::Owner { uid: 0, gid: 0, perm: 0o1777 })).unwrap();
    let link = fs.symlink_as(root, "ln", "plain", Some((1234, 5678))).unwrap();
    // chmod / chown.
    fs.set_attr(plain, Some(0o750), None).unwrap();
    fs.set_attr(plain, None, Some((2000, 3000))).unwrap();
    // Refused: bits outside 0o7777, a deleted node.
    assert_eq!(fs.set_attr(plain, Some(0o170644), None), Err(Error::InvalidName));
    assert_eq!(fs.create_as(root, "bad", false, Some(ext4::Owner { uid: 0, gid: 0, perm: 0o10000 })), Err(Error::InvalidName));
    let gone = fs.create(root, "gone", false).unwrap();
    fs.remove(root, "gone").unwrap();
    assert!(fs.set_attr(gone, Some(0o644), None).is_err());
    let m = fs.meta(plain).unwrap();
    assert_eq!((m.uid, m.gid, m.mode & 0o7777, m.kind), (2000, 3000, 0o750, ext4::FileKind::File));
    let _ = (secret, dir, link);
    unmount(fs, &img);
    fsck_clean(&img);
    // e2fsprogs sees the same owners and modes.
    let stat = |p: &str| String::from_utf8_lossy(&debugfs(&img, &format!("stat {p}"))).into_owned();
    let s = stat("/secret");
    assert!(s.contains("User: 70000") && s.contains("Group: 70001") && s.contains("Mode:  0600"), "{s}");
    let s = stat("/shared");
    assert!(s.contains("User:     0") && s.contains("Mode:  01777"), "{s}");
    let s = stat("/plain");
    assert!(s.contains("User:  2000") && s.contains("Group:  3000") && s.contains("Mode:  0750"), "{s}");
    let s = stat("/ln");
    assert!(s.contains("User:  1234") && s.contains("Group:  5678"), "{s}");
}
