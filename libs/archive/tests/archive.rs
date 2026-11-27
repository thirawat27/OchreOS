//! Archives made by other tools (zip, tar, gzip, Python's zipfile) read
//! correctly; archives we write are accepted by those tools; and hostile or
//! damaged archives give errors, never a panic or an unbounded allocation.

use archive::*;
use std::path::{Path, PathBuf};
use std::process::Command;

fn have(tool: &str) -> bool {
    Command::new("sh").arg("-c").arg(format!("command -v {tool}")).output().is_ok_and(|o| o.status.success())
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("archive-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A small tree: text, binary, an empty file, a nested folder, a Thai name.
fn make_tree(root: &Path) {
    std::fs::create_dir_all(root.join("docs/deep")).unwrap();
    std::fs::write(root.join("hello.txt"), "hello world\n".repeat(50)).unwrap();
    std::fs::write(root.join("docs/deep/bytes.bin"), (0..20000u32).map(|i| (i * 7 % 251) as u8).collect::<Vec<_>>()).unwrap();
    std::fs::write(root.join("empty"), b"").unwrap();
    std::fs::write(root.join("docs/ไทย.txt"), "สวัสดี").unwrap();
}

fn files_of(o: &Opened) -> Vec<(String, Vec<u8>)> {
    let mut v: Vec<(String, Vec<u8>)> = o.entries().iter().enumerate().filter(|(_, e)| !e.is_dir).map(|(i, e)| (e.name.clone(), o.read(i).unwrap())).collect();
    v.sort();
    v
}

fn check_tree(o: &Opened) {
    let f = files_of(o);
    let names: Vec<&str> = f.iter().map(|x| x.0.as_str()).collect();
    for want in ["docs/deep/bytes.bin", "docs/ไทย.txt", "empty", "hello.txt"] {
        assert!(names.iter().any(|n| n.ends_with(want)), "{want} missing from {names:?}");
    }
    let hello = f.iter().find(|x| x.0.ends_with("hello.txt")).unwrap();
    assert_eq!(hello.1, "hello world\n".repeat(50).as_bytes());
    let bin = f.iter().find(|x| x.0.ends_with("bytes.bin")).unwrap();
    assert_eq!(bin.1.len(), 20000);
    assert_eq!(bin.1[9999], (9999 * 7 % 251) as u8);
}

#[test]
fn reads_what_other_tools_write() {
    let d = tmp("read");
    make_tree(&d.join("t"));
    let run = |cmd: &str| assert!(Command::new("sh").arg("-c").arg(cmd).current_dir(&d).status().unwrap().success(), "{cmd}");
    if have("zip") {
        run("zip -qr a.zip t");
        let data = std::fs::read(d.join("a.zip")).unwrap();
        let o = open(&data, "a.zip", Limits::default()).unwrap();
        assert_eq!(o.kind(), Kind::Zip);
        check_tree(&o);
        assert!(o.entries().iter().any(|e| e.is_dir && e.name == "t/docs"));
        // Stored (no compression) too.
        run("zip -q0r s.zip t");
        check_tree(&open(&std::fs::read(d.join("s.zip")).unwrap(), "s.zip", Limits::default()).unwrap());
    }
    if have("tar") {
        run("tar cf a.tar t");
        let data = std::fs::read(d.join("a.tar")).unwrap();
        let o = open(&data, "a.tar", Limits::default()).unwrap();
        assert_eq!(o.kind(), Kind::Tar);
        check_tree(&o);
        run("tar czf a.tgz t");
        let data = std::fs::read(d.join("a.tgz")).unwrap();
        let o = open(&data, "a.tgz", Limits::default()).unwrap();
        assert_eq!(o.kind(), Kind::TarGz);
        check_tree(&o);
        // Long names (pax or GNU, whichever this tar writes).
        let long = "x".repeat(150);
        std::fs::create_dir_all(d.join("l")).unwrap();
        std::fs::write(d.join("l").join(&long), b"long").unwrap();
        run("tar cf l.tar l");
        let data = std::fs::read(d.join("l.tar")).unwrap();
        let o = open(&data, "l.tar", Limits::default()).unwrap();
        assert!(o.entries().iter().any(|e| e.name == format!("l/{long}")), "{:?}", o.entries());
    }
    if have("gzip") {
        run("cp t/hello.txt h.txt && gzip -9 h.txt");
        let data = std::fs::read(d.join("h.txt.gz")).unwrap();
        let o = open(&data, "h.txt.gz", Limits::default()).unwrap();
        assert_eq!(o.kind(), Kind::Gz);
        assert_eq!(o.entries()[0].name, "h.txt");
        assert_eq!(o.read(0).unwrap(), "hello world\n".repeat(50).as_bytes());
    }
    let _ = std::fs::remove_dir_all(&d);
}

fn sample() -> Vec<(String, Vec<u8>, bool)> {
    vec![
        ("dir".into(), vec![], true),
        ("dir/a.txt".into(), b"alpha\n".repeat(100), false),
        ("dir/sub/b.bin".into(), (0..5000u32).map(|i| (i % 13) as u8).collect(), false),
        ("empty.txt".into(), vec![], false),
        ("ไทย/ไฟล์.txt".into(), "ภาษาไทย".as_bytes().to_vec(), false),
        (format!("{}/n.txt", "long".repeat(40)), b"n".to_vec(), false),
    ]
}

fn new_entries(s: &[(String, Vec<u8>, bool)]) -> Vec<NewEntry<'_>> {
    s.iter().map(|(n, d, dir)| NewEntry { name: n, data: d, is_dir: *dir, mtime: 1_700_000_000, mode: 0 }).collect()
}

#[test]
fn others_read_what_we_write() {
    let s = sample();
    let items = new_entries(&s);
    let zip = write_zip(&items).unwrap();
    let tar = write_tar(&items).unwrap();
    let tgz = gzip(&tar);
    // Round trip through our own reader.
    for (data, name) in [(&zip, "x.zip"), (&tar, "x.tar"), (&tgz, "x.tar.gz")] {
        let o = open(data, name, Limits::default()).unwrap();
        for (n, d, dir) in &s {
            let i = o.entries().iter().position(|e| &e.name == n).unwrap_or_else(|| panic!("{n} missing in {name}"));
            assert_eq!(o.entries()[i].is_dir, *dir);
            assert_eq!(&o.read(i).unwrap(), d, "{n} in {name}");
        }
        // Times survive (zip keeps even seconds in local DOS time; we write UTC).
        let f = o.entries().iter().find(|e| e.name == "empty.txt").unwrap();
        assert!(f.mtime.abs_diff(1_700_000_000) <= 2, "{name}: {}", f.mtime);
    }
    let d = tmp("write");
    std::fs::write(d.join("x.zip"), &zip).unwrap();
    std::fs::write(d.join("x.tar"), &tar).unwrap();
    std::fs::write(d.join("x.tar.gz"), &tgz).unwrap();
    let ok = |cmd: &str| {
        let o = Command::new("sh").arg("-c").arg(cmd).current_dir(&d).output().unwrap();
        assert!(o.status.success(), "{cmd}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).to_string()
    };
    if have("unzip") {
        ok("unzip -tq x.zip");
        ok("mkdir uz && cd uz && unzip -q ../x.zip");
        assert_eq!(std::fs::read(d.join("uz/dir/sub/b.bin")).unwrap(), s[2].1);
        assert_eq!(std::fs::read_to_string(d.join("uz/ไทย/ไฟล์.txt")).unwrap(), "ภาษาไทย");
    }
    if have("tar") {
        let list = ok("tar tf x.tar");
        assert!(list.contains("dir/sub/b.bin") && list.contains(&"long".repeat(40)), "{list}");
        ok("mkdir ut && tar xzf x.tar.gz -C ut");
        assert_eq!(std::fs::read(d.join("ut/dir/a.txt")).unwrap(), s[1].1);
    }
    if have("gzip") {
        ok("gzip -t x.tar.gz");
    }
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn unsafe_names_are_refused() {
    for bad in ["../evil", "a/../../evil", "/etc/passwd", "\\\\server\\x", "C:\\Windows\\x", "c:x", "", ".", "./", "a/\0b", "..", "a\\..\\..\\b", "x/\n"] {
        assert!(matches!(safe_path(bad), Err(Error::UnsafePath(_))), "{bad:?}");
    }
    assert!(matches!(safe_path(&"a".repeat(256)), Err(Error::UnsafePath(_))));
    assert_eq!(safe_path("./a//b/./c.txt").unwrap(), "a/b/c.txt");
    assert_eq!(safe_path("a\\b").unwrap(), "a/b");
    assert_eq!(safe_path("ไทย/ข.txt").unwrap(), "ไทย/ข.txt");
    // Writers refuse them too.
    let e = [NewEntry { name: "../x", data: b"x", is_dir: false, mtime: 0, mode: 0 }];
    assert!(write_zip(&e).is_err() && write_tar(&e).is_err());
    // An archive with a "../" entry (Python writes the name as given).
    if have("python3") {
        let d = tmp("evil");
        let py = "import zipfile,tarfile,io\n\
                  z=zipfile.ZipFile('e.zip','w'); z.writestr('ok.txt','fine'); z.writestr('../../evil.txt','x'); z.close()\n\
                  z=zipfile.ZipFile('abs.zip','w'); z.writestr('/abs.txt','x'); z.close()\n\
                  t=tarfile.open('e.tar','w'); i=tarfile.TarInfo('../evil'); i.size=1; t.addfile(i, io.BytesIO(b'x')); t.close()\n";
        assert!(Command::new("python3").arg("-I").arg("-c").arg(py).current_dir(&d).status().unwrap().success());
        for f in ["e.zip", "abs.zip", "e.tar"] {
            let data = std::fs::read(d.join(f)).unwrap();
            assert!(matches!(open(&data, f, Limits::default()), Err(Error::UnsafePath(_))), "{f}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[test]
fn limits_and_damage() {
    // A bomb: 50 MB of zeros compresses to a few kB.
    let zeros = vec![0u8; 50 << 20];
    let bomb = write_zip(&[NewEntry { name: "z", data: &zeros, is_dir: false, mtime: 0, mode: 0 }]).unwrap();
    assert!(bomb.len() < 200_000);
    let small = Limits { max_total: 1 << 20, max_entries: 10 };
    assert_eq!(open(&bomb, "b.zip", small).err(), Some(Error::TooLarge));
    let gz = gzip(&zeros);
    assert_eq!(open(&gz, "b.gz", small).err(), Some(Error::TooLarge));
    // Too many entries.
    let s: Vec<String> = (0..20).map(|i| format!("f{i}")).collect();
    let many: Vec<NewEntry> = s.iter().map(|n| NewEntry { name: n, data: b"", is_dir: false, mtime: 0, mode: 0 }).collect();
    assert_eq!(open(&write_zip(&many).unwrap(), "m.zip", small).err(), Some(Error::TooLarge));
    assert_eq!(open(&write_tar(&many).unwrap(), "m.tar", small).err(), Some(Error::TooLarge));
    // Unknown data.
    assert_eq!(open(b"hello, not an archive", "x", Limits::default()).err(), Some(Error::UnknownFormat));
    assert_eq!(open(b"", "x", Limits::default()).err(), Some(Error::UnknownFormat));
    // A changed byte in compressed data or in a checksum is noticed.
    let smp = sample();
    let items = new_entries(&smp);
    let zip = write_zip(&items).unwrap();
    let mut z = zip.clone();
    let at = z.windows(4).position(|w| w == b"PK\x03\x04").unwrap() + 14; // CRC of the first entry
    z[at] ^= 1;
    let o = open(&z, "z.zip", Limits::default()).unwrap();
    // The central directory still has the right CRC; the data is checked against it.
    let _ = o.read(0);
    let tar = write_tar(&items).unwrap();
    let mut t = tar.clone();
    t[512 + 10] ^= 1; // a name byte of the second header: its checksum fails
    assert_eq!(open(&t, "t.tar", Limits::default()).err(), Some(Error::Checksum));
    // A damaged first header cannot even be recognised as tar.
    let mut t0 = tar.clone();
    t0[10] ^= 1;
    assert_eq!(open(&t0, "t.tar", Limits::default()).err(), Some(Error::UnknownFormat));
    let mut g = gzip(b"some text to compress, some text to compress");
    let n = g.len();
    g[n - 6] ^= 0x55; // CRC
    assert_eq!(gunzip(&g, 1 << 20).err(), Some(Error::Checksum));
    // Every truncation and many single-byte changes: errors or data, no panic.
    let tgz = gzip(&tar);
    for data in [&zip, &tar, &tgz] {
        for cut in (0..data.len()).step_by(7) {
            if let Ok(o) = open(&data[..cut], "x", Limits::default()) {
                for i in 0..o.entries().len() {
                    let _ = o.read(i);
                }
            }
        }
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        for _ in 0..3000 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let mut m = data.clone();
            let i = (seed as usize) % m.len();
            m[i] = (seed >> 32) as u8;
            if let Ok(o) = open(&m, "x", Limits::default()) {
                for k in 0..o.entries().len() {
                    let _ = o.read(k);
                }
            }
        }
    }
    // Encrypted zip entries are refused.
    let mut enc = write_zip(&items[1..2]).unwrap();
    let cd = enc.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    enc[cd + 8] |= 1;
    assert_eq!(open(&enc, "e.zip", Limits::default()).err(), Some(Error::Unsupported("encrypted entries")));
}

#[test]
fn crc32_check_value() {
    assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
}
