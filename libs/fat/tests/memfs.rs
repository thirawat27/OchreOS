//! In-memory tests using the library's own `format`.

mod common;

use common::{MB, MemDev, Rng};
use fat::{Error, FatFs, FatType, FormatOptions, Node, format, format_with};

fn fresh(bytes: usize, spc: u8) -> FatFs<MemDev> {
    let dev = MemDev::new(bytes);
    format_with(
        &dev,
        "TESTVOL",
        &FormatOptions {
            sectors_per_cluster: spc,
            volume_id: Some(0x1234_5678),
        },
    )
    .unwrap();
    FatFs::mount(dev).unwrap()
}

fn remount(fs: FatFs<MemDev>) -> FatFs<MemDev> {
    let dev = fs.into_inner();
    FatFs::mount(dev).unwrap()
}

fn read_all(fs: &mut FatFs<MemDev>, n: Node) -> Vec<u8> {
    let size = fs.meta(n).unwrap().size as usize;
    let mut buf = vec![0u8; size + 10];
    let got = fs.read(n, 0, &mut buf).unwrap();
    assert_eq!(got, size);
    buf.truncate(size);
    buf
}

fn names(fs: &mut FatFs<MemDev>, dir: Node) -> Vec<String> {
    let mut v: Vec<String> = fs
        .readdir(dir)
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    v.sort();
    v
}

#[test]
fn basic_roundtrip() {
    let mut fs = fresh(48 * MB, 0);
    assert_eq!(fs.fat_type(), FatType::Fat32);
    assert_eq!(fs.label(), "TESTVOL");
    let root = fs.root();
    assert!(fs.meta(root).unwrap().is_dir);
    assert!(fs.readdir(root).unwrap().is_empty());

    let f = fs.create(root, "hello.txt", false).unwrap();
    assert_eq!(fs.write(f, 0, b"Hello, world!").unwrap(), 13);
    let mut buf = [0u8; 64];
    assert_eq!(fs.read(f, 0, &mut buf).unwrap(), 13);
    assert_eq!(&buf[..13], b"Hello, world!");
    assert_eq!(fs.read(f, 7, &mut buf).unwrap(), 6);
    assert_eq!(&buf[..6], b"world!");
    assert_eq!(fs.read(f, 13, &mut buf).unwrap(), 0);
    assert_eq!(fs.read(f, 1000, &mut buf).unwrap(), 0);
    assert_eq!(fs.create(root, "HELLO.TXT", false), Err(Error::Exists));

    let d = fs.create(root, "Docs", true).unwrap();
    let g = fs.create(d, "inner.bin", false).unwrap();
    fs.write(g, 0, &[7u8; 3000]).unwrap();
    assert_eq!(names(&mut fs, root), vec!["Docs", "hello.txt"]);

    let mut fs = remount(fs);
    let root = fs.root();
    assert_eq!(fs.label(), "TESTVOL");
    let f = fs.lookup(root, "HeLLo.TxT").unwrap();
    assert_eq!(read_all(&mut fs, f), b"Hello, world!");
    let d = fs.lookup(root, "docs").unwrap();
    assert!(fs.meta(d).unwrap().is_dir);
    let g = fs.lookup(d, "INNER.BIN").unwrap();
    assert_eq!(read_all(&mut fs, g), vec![7u8; 3000]);
    assert_eq!(fs.lookup(d, ".").unwrap(), d);
    assert_eq!(fs.lookup(d, "..").unwrap(), root);
    assert_eq!(fs.lookup(root, "nope"), Err(Error::NotFound));
    assert_eq!(fs.read(d, 0, &mut buf), Err(Error::IsDir));
    assert_eq!(fs.readdir(g), Err(Error::NotDir));
    assert_eq!(fs.create(g, "x", false), Err(Error::NotDir));
}

#[test]
fn format_default_and_label_sanitize() {
    let dev = MemDev::new(40 * MB);
    format(&dev, "my disk").unwrap();
    let fs = FatFs::mount(&dev).unwrap();
    assert_eq!(fs.label(), "MY DISK");
    drop(fs);
    format(&dev, "").unwrap();
    let fs = FatFs::mount(&dev).unwrap();
    assert_eq!(fs.label(), "");
    // Too small to hold a filesystem.
    let tiny = MemDev::new(16 * 512);
    assert_eq!(format(&tiny, "X"), Err(Error::NoSpace));
}

#[test]
fn large_file_multi_cluster() {
    let mut fs = fresh(64 * MB, 8);
    let root = fs.root();
    let mut rng = Rng(42);
    let data = rng.bytes(3 * MB + 12345);
    let f = fs.create(root, "big.dat", false).unwrap();
    // Write in irregular chunks.
    let mut off = 0;
    let sizes = [1, 511, 512, 513, 4095, 4096, 7777, 100_000, 65536, 300_000];
    let mut i = 0;
    while off < data.len() {
        let n = sizes[i % sizes.len()].min(data.len() - off);
        assert_eq!(fs.write(f, off as u64, &data[off..off + n]).unwrap(), n);
        off += n;
        i += 1;
    }
    assert_eq!(fs.meta(f).unwrap().size, data.len() as u64);
    assert_eq!(read_all(&mut fs, f), data);
    // Irregular reads.
    let mut off = 0;
    let mut got = Vec::new();
    let mut i = 0;
    while off < data.len() {
        let mut buf = vec![0u8; sizes[(i + 3) % sizes.len()]];
        let n = fs.read(f, off as u64, &mut buf).unwrap();
        assert!(n > 0);
        got.extend_from_slice(&buf[..n]);
        off += n;
        i += 1;
    }
    assert_eq!(got, data);
    let mut fs = remount(fs);
    let f = fs.lookup(fs.root(), "big.dat").unwrap();
    assert_eq!(read_all(&mut fs, f), data);

    // Overwrite in the middle, across cluster boundaries.
    let patch = rng.bytes(50_000);
    fs.write(f, 1_000_000, &patch).unwrap();
    let mut expect = data.clone();
    expect[1_000_000..1_050_000].copy_from_slice(&patch);
    let mut fs = remount(fs);
    let f = fs.lookup(fs.root(), "big.dat").unwrap();
    assert_eq!(read_all(&mut fs, f), expect);
}

#[test]
fn gaps_and_truncate() {
    let mut fs = fresh(40 * MB, 1);
    let root = fs.root();
    let f = fs.create(root, "sparse", false).unwrap();
    fs.write(f, 10_000, b"tail").unwrap();
    let all = read_all(&mut fs, f);
    assert_eq!(all.len(), 10_004);
    assert!(all[..10_000].iter().all(|&b| b == 0));
    assert_eq!(&all[10_000..], b"tail");

    fs.write(f, 0, &[0xAA; 10_004]).unwrap();
    fs.truncate(f, 5000).unwrap();
    assert_eq!(fs.meta(f).unwrap().size, 5000);
    // Growing again must expose zeros, not the old contents.
    fs.truncate(f, 20_000).unwrap();
    let all = read_all(&mut fs, f);
    assert!(all[..5000].iter().all(|&b| b == 0xAA));
    assert!(all[5000..].iter().all(|&b| b == 0));
    // Gap write after shrink.
    fs.truncate(f, 100).unwrap();
    fs.write(f, 3000, b"x").unwrap();
    let all = read_all(&mut fs, f);
    assert_eq!(all.len(), 3001);
    assert!(all[100..3000].iter().all(|&b| b == 0));
    fs.truncate(f, 0).unwrap();
    assert_eq!(fs.meta(f).unwrap().size, 0);
    assert_eq!(read_all(&mut fs, f), b"");
    fs.write(f, 0, b"again").unwrap();
    let mut fs = remount(fs);
    let f = fs.lookup(fs.root(), "sparse").unwrap();
    assert_eq!(read_all(&mut fs, f), b"again");
}

#[test]
fn free_space_accounting() {
    let mut fs = fresh(40 * MB, 4);
    let root = fs.root();
    let before = fs.free_bytes().unwrap();
    let d = fs.create(root, "dir", true).unwrap();
    let f = fs.create(d, "file", false).unwrap();
    fs.write(f, 0, &vec![1u8; MB]).unwrap();
    let during = fs.free_bytes().unwrap();
    assert_eq!(before - during, MB as u64 + 2048);
    assert_eq!(fs.remove(root, "dir"), Err(Error::NotEmpty));
    fs.remove(d, "file").unwrap();
    assert_eq!(fs.lookup(d, "file"), Err(Error::NotFound));
    fs.remove(root, "dir").unwrap();
    assert_eq!(fs.free_bytes().unwrap(), before);
    // Recount from scratch after remount (FSInfo is not trusted).
    let mut fs = remount(fs);
    assert_eq!(fs.free_bytes().unwrap(), before);
}

#[test]
fn fill_disk_no_space() {
    let mut fs = fresh(40 * MB, 64);
    let root = fs.root();
    let f = fs.create(root, "fill", false).unwrap();
    let chunk = vec![0x5Au8; MB];
    let mut off = 0u64;
    loop {
        match fs.write(f, off, &chunk) {
            Ok(n) => off += n as u64,
            Err(e) => {
                assert_eq!(e, Error::NoSpace);
                break;
            }
        }
    }
    assert!(off > 30 * MB as u64);
    // Failed write must not leak clusters or change the size.
    assert_eq!(fs.meta(f).unwrap().size, off);
    let free = fs.free_bytes().unwrap();
    assert!(free < MB as u64);
    assert_eq!(fs.create(root, "d", true).is_ok(), free >= 32 * 1024);
    let mut fs = remount(fs);
    assert_eq!(
        fs.free_bytes().unwrap(),
        free - if free >= 32 * 1024 { 32 * 1024 } else { 0 }
    );
    let root = fs.root();
    let _ = fs.remove(root, "d");
    fs.remove(root, "fill").unwrap();
    assert!(fs.free_bytes().unwrap() > 38 * MB as u64);
}

#[test]
fn long_names() {
    let mut fs = fresh(40 * MB, 1);
    let root = fs.root();
    let long255: String = "n".repeat(250) + ".text";
    let list = [
        "เอกสาร.txt",
        "รายงานประจำปี 2567 ฉบับสมบูรณ์.docx",
        "readme.txt",
        "Mixed Case Name.Markdown",
        "a",
        "UPPER.TXT",
        "with  spaces and.dots.tar.gz",
        ".hidden",
        "emoji 😀 file",
        long255.as_str(),
        "Long File Name 1.txt",
        "Long File Name 2.txt",
        "Long File Name 3.txt",
        "Long File Name 4.txt",
        "Long File Name 5.txt",
        "Long File Name 6.txt",
        "Long File Name 7.txt",
        "Long File Name 8.txt",
        "Long File Name 9.txt",
        "Long File Name 10.txt",
        "Long File Name 11.txt",
    ];
    for (i, n) in list.iter().enumerate() {
        let f = fs.create(root, n, false).unwrap();
        fs.write(f, 0, format!("file {i}").as_bytes()).unwrap();
    }
    assert_eq!(fs.create(root, "README.TXT", false), Err(Error::Exists));
    assert_eq!(fs.create(root, "upper.txt", false), Err(Error::Exists));
    for bad in ["", "a/b", "x:y", "q?", "trailing.", "  ", "."] {
        assert_eq!(
            fs.create(root, bad, false),
            Err(Error::InvalidName),
            "{bad:?}"
        );
    }
    assert_eq!(
        fs.create(root, &"x".repeat(256), false),
        Err(Error::InvalidName)
    );

    let mut fs = remount(fs);
    let root = fs.root();
    let mut expect: Vec<String> = list.iter().map(|s| s.to_string()).collect();
    expect.sort();
    assert_eq!(names(&mut fs, root), expect);
    for (i, n) in list.iter().enumerate() {
        let f = fs.lookup(root, n).unwrap();
        assert_eq!(read_all(&mut fs, f), format!("file {i}").as_bytes());
        let f2 = fs.lookup(root, &n.to_uppercase()).unwrap();
        assert_eq!(f, f2);
    }
    // Short-name aliases resolve too.
    let f = fs.lookup(root, "LONGFI~1.TXT").unwrap();
    assert_eq!(read_all(&mut fs, f), b"file 10");
}

#[test]
fn directory_growth_and_slot_reuse() {
    let mut fs = fresh(40 * MB, 1); // 16 entries per cluster
    let root = fs.root();
    let d = fs.create(root, "many", true).unwrap();
    let name = |i: usize| format!("A fairly long file name number {i:04}.dat");
    for i in 0..300 {
        let f = fs.create(d, &name(i), false).unwrap();
        fs.write(f, 0, &(i as u32).to_le_bytes()).unwrap();
    }
    // Also grow the root directory.
    for i in 0..40 {
        fs.create(root, &format!("root entry {i}"), i % 2 == 0)
            .unwrap();
    }
    let mut fs = remount(fs);
    let root = fs.root();
    let d = fs.lookup(root, "MANY").unwrap();
    let list = fs.readdir(d).unwrap();
    assert_eq!(list.len(), 300);
    for i in 0..300 {
        let f = fs.lookup(d, &name(i)).unwrap();
        assert_eq!(read_all(&mut fs, f), (i as u32).to_le_bytes());
    }
    assert_eq!(fs.readdir(root).unwrap().len(), 41);

    // Delete every other file, then create the same number again: the
    // deleted slots must be reused so the directory does not grow.
    for i in (0..300).step_by(2) {
        fs.remove(d, &name(i)).unwrap();
    }
    assert_eq!(fs.readdir(d).unwrap().len(), 150);
    let free = fs.free_bytes().unwrap();
    for i in (0..300).step_by(2) {
        fs.create(
            d,
            &format!("A fairly long file name reused {i:04}.dat"),
            false,
        )
        .unwrap();
    }
    assert_eq!(fs.free_bytes().unwrap(), free);
    assert_eq!(fs.readdir(d).unwrap().len(), 300);
    let mut fs = remount(fs);
    let root = fs.root();
    let d = fs.lookup(root, "many").unwrap();
    assert_eq!(fs.readdir(d).unwrap().len(), 300);
    fs.lookup(d, "a fairly long file name reused 0100.dat")
        .unwrap();
    fs.lookup(d, &name(101)).unwrap();
}

#[test]
fn rename_and_move() {
    let mut fs = fresh(40 * MB, 2);
    let root = fs.root();
    let a = fs.create(root, "a", true).unwrap();
    let b = fs.create(root, "b", true).unwrap();
    let sub = fs.create(a, "sub dir", true).unwrap();
    let f = fs.create(sub, "file.txt", false).unwrap();
    fs.write(f, 0, b"payload").unwrap();
    let g = fs.create(root, "other.txt", false).unwrap();
    fs.write(g, 0, b"other").unwrap();

    // Plain rename in the same directory.
    fs.rename(sub, "file.txt", sub, "ไฟล์.txt").unwrap();
    assert_eq!(fs.lookup(sub, "file.txt"), Err(Error::NotFound));
    let f = fs.lookup(sub, "ไฟล์.txt").unwrap();
    assert_eq!(read_all(&mut fs, f), b"payload");
    // Case-only rename.
    let n = fs
        .rename_node(root, "other.txt", root, "OTHER.TXT")
        .unwrap();
    assert_eq!(names(&mut fs, root), vec!["OTHER.TXT", "a", "b"]);
    assert_eq!(read_all(&mut fs, n), b"other");
    // Target exists.
    assert_eq!(fs.rename(root, "OTHER.TXT", root, "A"), Err(Error::Exists));
    // Move a directory: its children stay valid and ".." is updated.
    let moved = fs.rename_node(a, "sub dir", b, "moved").unwrap();
    assert_eq!(fs.lookup(moved, "..").unwrap(), b);
    assert_eq!(read_all(&mut fs, f), b"payload");
    assert!(fs.readdir(a).unwrap().is_empty());
    // Cannot move a directory into its own subtree.
    assert_eq!(fs.rename(root, "b", moved, "loop"), Err(Error::InvalidName));
    // Move to root.
    let m2 = fs.rename_node(b, "moved", root, "top").unwrap();
    assert_eq!(fs.lookup(m2, "..").unwrap(), root);
    // Move a file across directories.
    fs.rename(root, "OTHER.TXT", a, "o.txt").unwrap();
    let mut fs = remount(fs);
    let root = fs.root();
    assert_eq!(names(&mut fs, root), vec!["a", "b", "top"]);
    let top = fs.lookup(root, "top").unwrap();
    assert_eq!(fs.lookup(top, "..").unwrap(), root);
    let f = fs.lookup(top, "ไฟล์.TXT").unwrap();
    assert_eq!(read_all(&mut fs, f), b"payload");
    let a = fs.lookup(root, "a").unwrap();
    let o = fs.lookup(a, "O.TXT").unwrap();
    assert_eq!(read_all(&mut fs, o), b"other");
    assert_eq!(fs.rename(root, "nope", root, "x"), Err(Error::NotFound));
}

#[test]
fn timestamps() {
    let mut fs = fresh(40 * MB, 1);
    let root = fs.root();
    fs.set_clock(|| 1_700_000_001);
    let f = fs.create(root, "t", false).unwrap();
    assert_eq!(fs.meta(f).unwrap().mtime, 1_700_000_000);
    fs.set_clock(|| 1_800_000_000);
    fs.write(f, 0, b"x").unwrap();
    assert_eq!(fs.meta(f).unwrap().mtime, 1_800_000_000);
    fs.set_clock(|| 0);
    let g = fs.create(root, "u", false).unwrap();
    assert_eq!(fs.meta(g).unwrap().mtime, 315_532_800);
}

#[test]
fn fat_copies_and_fsinfo_updated() {
    let mut fs = fresh(40 * MB, 1);
    let root = fs.root();
    for i in 0..20 {
        let f = fs.create(root, &format!("f{i}"), false).unwrap();
        fs.write(f, 0, &vec![i as u8; 5000 + i * 700]).unwrap();
    }
    fs.remove(root, "f3").unwrap();
    let free = fs.free_bytes().unwrap() / 512;
    fs.flush().unwrap();
    let dev = fs.into_inner();
    let img = dev.data.borrow();
    let rsvd = u16::from_le_bytes([img[14], img[15]]) as usize;
    let fat_sz = u32::from_le_bytes([img[36], img[37], img[38], img[39]]) as usize;
    let fat1 = &img[rsvd * 512..(rsvd + fat_sz) * 512];
    let fat2 = &img[(rsvd + fat_sz) * 512..(rsvd + 2 * fat_sz) * 512];
    assert!(fat1 == fat2, "FAT copies differ");
    let fsi = &img[512..1024];
    assert_eq!(
        u32::from_le_bytes([fsi[0x1E8], fsi[0x1E9], fsi[0x1EA], fsi[0x1EB]]) as u64,
        free
    );
}

#[test]
fn cache_write_back_and_flush() {
    let mut fs = fresh(40 * MB, 8);
    let root = fs.root();
    let f = fs.create(root, "log", false).unwrap();
    fs.flush().unwrap();
    fs.device().reset_counters();
    // Many small appends should be absorbed by the cache.
    for i in 0..1000u32 {
        let size = fs.meta(f).unwrap().size;
        fs.write(f, size, format!("line {i}\n").as_bytes()).unwrap();
    }
    assert!(
        fs.device().writes.get() < 20,
        "writes: {}",
        fs.device().writes.get()
    );
    fs.flush().unwrap();
    let expect: String = (0..1000).map(|i| format!("line {i}\n")).collect();
    let mut fs = remount(fs);
    let f = fs.lookup(fs.root(), "log").unwrap();
    assert_eq!(read_all(&mut fs, f), expect.as_bytes());
}

#[test]
fn sequential_read_uses_large_transfers() {
    let mut fs = fresh(64 * MB, 8);
    let root = fs.root();
    let mut rng = Rng(7);
    let data = rng.bytes(4 * MB);
    let f = fs.create(root, "seq", false).unwrap();
    fs.write(f, 0, &data).unwrap();
    let mut fs = remount(fs);
    let f = fs.lookup(fs.root(), "seq").unwrap();

    // One big read: the contiguous file should take very few device calls.
    fs.device().reset_counters();
    let mut buf = vec![0u8; data.len()];
    assert_eq!(fs.read(f, 0, &mut buf).unwrap(), data.len());
    assert!(buf == data);
    let reads = fs.device().reads.get();
    eprintln!("4 MiB single read: {reads} device reads");
    assert!(reads <= 8, "big read used {reads} device reads");

    // 64 KiB chunks: about one device read per chunk, no FAT re-walks.
    let mut fs = remount(fs);
    let f = fs.lookup(fs.root(), "seq").unwrap();
    fs.device().reset_counters();
    let mut off = 0;
    let mut chunk = vec![0u8; 64 * 1024];
    while off < data.len() {
        let n = fs.read(f, off as u64, &mut chunk).unwrap();
        assert!(chunk[..n] == data[off..off + n]);
        off += n;
    }
    let reads = fs.device().reads.get();
    eprintln!("4 MiB in 64 KiB chunks: {reads} device reads");
    assert!(reads <= 64 + 80, "64K reads used {reads} device reads");

    // Small 512-byte reads are served by read-ahead.
    fs.device().reset_counters();
    let mut small = [0u8; 512];
    for i in 0..2048 {
        fs.read(f, i * 512, &mut small).unwrap();
    }
    let reads = fs.device().reads.get();
    assert!(
        reads <= 2048 / 16 + 40,
        "512B reads used {reads} device reads"
    );
    let sectors = fs.device().sectors_read.get();
    eprintln!("1 MiB in 512 B reads: {reads} device reads, {sectors} sectors");
    assert!(sectors < 2048 + 600, "read {sectors} sectors");
}

#[test]
fn corrupt_chain_loop_detected() {
    let mut fs = fresh(40 * MB, 1);
    let root = fs.root();
    let f = fs.create(root, "loop", false).unwrap();
    fs.write(f, 0, &vec![1u8; 4096]).unwrap();
    fs.flush().unwrap();
    let dev = fs.into_inner();
    {
        // Make the last cluster of the file point back to its first one.
        let mut img = dev.data.borrow_mut();
        let rsvd = u16::from_le_bytes([img[14], img[15]]) as usize;
        let fat = rsvd * 512;
        let mut c = 3usize; // first file cluster after the root (cluster 2)
        loop {
            let v = u32::from_le_bytes(img[fat + c * 4..fat + c * 4 + 4].try_into().unwrap())
                & 0x0FFF_FFFF;
            if v >= 0x0FFF_FFF8 {
                img[fat + c * 4..fat + c * 4 + 4].copy_from_slice(&3u32.to_le_bytes());
                break;
            }
            c = v as usize;
        }
    }
    let mut fs = FatFs::mount(dev).unwrap();
    let root = fs.root();
    let f = fs.lookup(root, "loop").unwrap();
    // Reading within the size works; extending must detect the loop.
    let mut buf = vec![0u8; 4096];
    assert_eq!(fs.read(f, 0, &mut buf).unwrap(), 4096);
    assert_eq!(fs.write(f, 100_000, b"x"), Err(Error::Corrupt));
    assert_eq!(fs.truncate(f, 0), Err(Error::Corrupt));
}

#[test]
fn fuzz_no_panics() {
    // Build a small populated image, then corrupt random metadata bytes and
    // exercise the API. Errors are fine; panics and hangs are not.
    let mut fs = fresh(36 * MB, 1);
    let root = fs.root();
    let d = fs.create(root, "dir with long name", true).unwrap();
    for i in 0..30 {
        let f = fs
            .create(
                if i % 2 == 0 { root } else { d },
                &format!("file number {i}"),
                false,
            )
            .unwrap();
        fs.write(f, 0, &vec![i as u8; 700 * i]).unwrap();
    }
    let base = fs.into_inner().into_vec();
    let rsvd = u16::from_le_bytes([base[14], base[15]]) as usize;
    let fat_sz = u32::from_le_bytes(base[36..40].try_into().unwrap()) as usize;
    let data_start = rsvd + 2 * fat_sz;
    let seed = std::env::var("FAT_FUZZ_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0xDEAD_BEEF);
    let mut rng = Rng(seed);
    let rounds = std::env::var("FAT_FUZZ_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300);
    for round in 0..rounds {
        let mut img = base.clone();
        let flips = 1 + rng.below(40) as usize;
        for _ in 0..flips {
            let region = rng.below(4);
            let pos = match region {
                0 => rng.below(512) as usize,                          // boot sector
                1 => rsvd * 512 + rng.below(4096) as usize,            // FAT start
                _ => data_start * 512 + rng.below(16 * 1024) as usize, // dirs/data
            };
            img[pos] = if round % 3 == 0 {
                rng.next() as u8
            } else {
                img[pos] ^ (1 << rng.below(8))
            };
        }
        let dev = MemDev::from_vec(img);
        let Ok(mut fs) = FatFs::mount_with_cache(dev, 16) else {
            continue;
        };
        let root = fs.root();
        exercise(&mut fs, &mut rng, root, 0);
        let _ = fs.flush();
    }
}

fn exercise(fs: &mut FatFs<MemDev>, rng: &mut Rng, dir: Node, depth: u32) {
    let _ = fs.label();
    let _ = fs.free_bytes();
    let Ok(list) = fs.readdir(dir) else { return };
    for e in list.iter().take(12) {
        let _ = fs.lookup(dir, &e.name);
        let _ = fs.meta(e.node);
        if e.meta.is_dir {
            if depth < 3 {
                exercise(fs, rng, e.node, depth + 1);
            }
        } else {
            let mut buf = vec![0u8; 8192];
            let _ = fs.read(e.node, rng.below(20_000), &mut buf);
            let _ = fs.write(e.node, rng.below(30_000), &buf[..rng.below(8192) as usize]);
            if rng.below(4) == 0 {
                let _ = fs.truncate(e.node, rng.below(10_000));
            }
        }
    }
    let _ = fs
        .create(dir, "new file.txt", false)
        .and_then(|n| fs.write(n, 0, b"hello"));
    let _ = fs.create(dir, "NEWDIR", true);
    if let Some(e) = list.first() {
        let _ = fs.rename(dir, &e.name, dir, "renamed thing");
        let _ = fs.remove(dir, "renamed thing");
    }
    let _ = fs.lookup(dir, "..");
}

#[test]
fn stale_and_bogus_nodes() {
    let mut fs = fresh(40 * MB, 1);
    let root = fs.root();
    let f = fs.create(root, "gone", false).unwrap();
    fs.remove(root, "gone").unwrap();
    assert_eq!(fs.meta(f), Err(Error::NotFound));
    let mut buf = [0u8; 4];
    assert_eq!(fs.read(f, 0, &mut buf), Err(Error::NotFound));
    for id in [
        0u64,
        1,
        u64::MAX - 1,
        (5u64 << 32) | 70000,
        (0xFFFF_FFF0u64 << 32) | 3,
    ] {
        let n = Node::from_id(id);
        let _ = fs.meta(n);
        let _ = fs.read(n, 0, &mut buf);
        let _ = fs.readdir(n);
    }
    assert_eq!(Node::from_id(root.id()), root);
}
