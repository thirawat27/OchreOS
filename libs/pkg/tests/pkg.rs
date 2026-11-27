//! Packages, indexes and signatures: what is accepted, and the refusals a
//! repository on the network needs (tampering, wrong keys, wrong
//! architecture, odd names, unsafe archive members, sizes).

use pkg::*;

const SEED: [u8; 32] = [7; 32];
const OTHER_SEED: [u8; 32] = [9; 32];

/// The smallest ELF header `is_program_for` accepts, plus some bytes.
fn elf(machine: u16) -> Vec<u8> {
    let mut v = vec![0u8; 200];
    v[..4].copy_from_slice(b"\x7fELF");
    v[4] = 2;
    v[5] = 1;
    v[16..18].copy_from_slice(&2u16.to_le_bytes());
    v[18..20].copy_from_slice(&machine.to_le_bytes());
    for (i, b) in v[64..].iter_mut().enumerate() {
        *b = i as u8;
    }
    v
}

fn manifest(name: &str, version: &str, arch: &str) -> Manifest {
    Manifest {
        name: name.into(),
        version: Version::parse(version).unwrap(),
        arch: arch.into(),
        title: "Unit Converter".into(),
        title_th: Some("แปลงหน่วย".into()),
        summary: "Length, mass, temperature and more".into(),
        summary_th: None,
        category: "utilities".into(),
    }
}

fn repo(entries: &[(&Manifest, &[u8])]) -> (String, String) {
    let idx = Index { origin: "Test repository".into(), entries: entries.iter().map(|(m, f)| entry_for(m, f)).collect() };
    let text = idx.to_text();
    let sig = sign_index(&SEED, text.as_bytes());
    (text, sig)
}

#[test]
fn names() {
    for ok in ["a", "units", "sudoku-2", "a1-b2", &"x".repeat(32)] {
        assert_eq!(check_name(ok), Ok(()), "{ok}");
    }
    for bad in ["", "1abc", "-a", "a-", "a--b", "Units", "a_b", "a.b", "a/b", "..", "a b", "ก", &"x".repeat(33)] {
        assert!(check_name(bad).is_err(), "{bad:?} accepted");
    }
}

#[test]
fn versions() {
    let v = |s: &str| Version::parse(s).unwrap();
    assert!(v("1.10") > v("1.9"));
    assert!(v("2") > v("1.99.99"));
    assert_eq!(v("1.2"), v("1.2.0"));
    assert_eq!(v("0.1.0").to_string(), "0.1.0");
    for bad in ["", ".", "1.", ".1", "1..2", "01", "1.02", "1.2.3.4.5", "123456", "-1", "1a", "1.2-beta", " 1"] {
        assert!(Version::parse(bad).is_err(), "{bad:?} accepted");
    }
    assert_eq!(action(None, &v("1")), Action::Install);
    assert_eq!(action(Some(&v("1.0")), &v("1.0.1")), Action::Upgrade);
    assert_eq!(action(Some(&v("1.0")), &v("1")), Action::UpToDate);
    assert_eq!(action(Some(&v("2")), &v("1.9")), Action::Downgrade);
}

fn t_with(m: &Manifest, title_th: &str) -> String {
    let mut m = m.clone();
    m.title_th = Some(title_th.into());
    m.to_text()
}

#[test]
fn manifest_round_trip_and_refusals() {
    let m = manifest("units", "1.2.0", "x86_64");
    assert_eq!(parse_manifest(&m.to_text()), Ok(m.clone()));
    assert_eq!(m.title_in("th"), "แปลงหน่วย");
    assert_eq!(m.summary_in("th"), m.summary);
    // Thai text is counted in characters, not bytes.
    let long_th = t_with(&m, &"ก".repeat(200));
    assert!(parse_manifest(&long_th).is_ok());
    // Unknown keys are ignored; comments and blank lines too.
    assert!(parse_manifest(&format!("# made by hand\n\n{}homepage: x\n", m.to_text())).is_ok());
    let t = m.to_text();
    let cases = [
        t.replace("name: units", "name: ../units"),
        t.replace("version: 1.2.0", "version: 1.2.x"),
        t.replace("arch: x86_64", "arch: riscv64"),
        t.replace("category: utilities", "category: malware"),
        t.replace("title: Unit Converter\n", ""),
        t.replace("title: Unit Converter", "title: Unit\u{7}Converter"),
        format!("{t}name: other\n"),
        format!("{t}no colon here\n"),
        t.replace("title: Unit Converter", &format!("title: {}", "x".repeat(201))),
        t.replace("title: Unit Converter", &format!("title: {}", "ก".repeat(201))),
        "x".repeat(20_000),
    ];
    for (i, c) in cases.iter().enumerate() {
        assert!(parse_manifest(c).is_err(), "case {i} accepted");
    }
}

#[test]
fn signed_index_accepted_and_tampering_refused() {
    let m = manifest("units", "1.0.0", "x86_64");
    let file = build_package(&m, &elf(62), None).unwrap();
    let (text, sig) = repo(&[(&m, &file)]);
    let key = parse_key(&key_text(&public_key(&SEED))).unwrap();
    let idx = verify_index(text.as_bytes(), sig.as_bytes(), &[key]).unwrap();
    assert_eq!(idx.origin, "Test repository");
    assert_eq!(idx.find("units", "x86_64").unwrap().manifest, m);
    assert!(idx.find("units", "aarch64").is_none());
    // One character changed anywhere in the index.
    for i in (0..text.len()).step_by(7) {
        let mut t = text.clone().into_bytes();
        t[i] ^= 1;
        assert_eq!(verify_index(&t, sig.as_bytes(), &[key]).map(|_| ()), Err(Error::BadSignature), "byte {i}");
    }
    // Another key, no key, a damaged or truncated signature, garbage.
    let other = public_key(&OTHER_SEED);
    assert_eq!(verify_index(text.as_bytes(), sig.as_bytes(), &[other]).map(|_| ()), Err(Error::BadSignature));
    assert_eq!(verify_index(text.as_bytes(), sig.as_bytes(), &[]).map(|_| ()), Err(Error::BadSignature));
    let mut bad = sig.clone().into_bytes();
    bad[3] = if bad[3] == b'0' { b'1' } else { b'0' };
    assert!(verify_index(text.as_bytes(), &bad, &[key]).is_err());
    assert!(verify_index(text.as_bytes(), &sig.as_bytes()[..100], &[key]).is_err());
    assert!(verify_index(text.as_bytes(), b"", &[key]).is_err());
    assert!(verify_index(text.as_bytes(), &[0xff; 129], &[key]).is_err());
    // An all-zero signature (small-order points) with an all-zero key.
    let zero = "0".repeat(128);
    assert!(verify_index(text.as_bytes(), zero.as_bytes(), &[[0; 32]]).is_err());
    // Signed by the trusted key but too large.
    let huge = format!("{}{}", text, "#".repeat(MAX_INDEX));
    let hsig = sign_index(&SEED, huge.as_bytes());
    assert_eq!(verify_index(huge.as_bytes(), hsig.as_bytes(), &[key]).map(|_| ()), Err(Error::TooLarge("index")));
    // Key files.
    assert!(parse_key("# comment\n").is_err());
    assert!(parse_key("abcd").is_err());
    assert!(parse_key(&"zz".repeat(32)).is_err());
}

#[test]
fn index_refusals() {
    let m = manifest("units", "1.0.0", "x86_64");
    let file = build_package(&m, &elf(62), None).unwrap();
    let (text, _) = repo(&[(&m, &file)]);
    assert!(parse_index(&text).is_ok());
    let cases = [
        text.replace(INDEX_MAGIC, "ochre-index 2"),
        text.replace("origin: Test repository\n", ""),
        text.replace("file: units-1.0.0-x86_64.opk", "file: ../../etc/units.opk"),
        text.replace("file: units-1.0.0-x86_64.opk", "file: units-9.0.0-x86_64.opk"),
        text.replace(&format!("size: {}", file.len()), "size: 0"),
        text.replace(&format!("size: {}", file.len()), "size: 999999999999"),
        text.replace(&format!("size: {}", file.len()), "size: -5"),
        text.replace("sha256: ", "sha256: 00"),
        {
            let at = text.find("sha256: ").unwrap() + 8;
            format!("{}{}{}", &text[..at], "g".repeat(64), &text[at + 64..])
        },
        // The same package twice.
        format!("{text}\n{}", text.split_once("\n\n").unwrap().1),
        "".into(),
        "not an index".into(),
    ];
    for (i, c) in cases.iter().enumerate() {
        assert!(parse_index(c).is_err(), "case {i} accepted:\n{c}");
    }
    // Two versions of one package are a duplicate too (one entry per name and arch)...
    let m2 = manifest("units", "1.1.0", "x86_64");
    let f2 = build_package(&m2, &elf(62), None).unwrap();
    let (t2, _) = repo(&[(&m, &file), (&m2, &f2)]);
    assert!(matches!(parse_index(&t2), Err(Error::Duplicate(_))));
    // ...but one per architecture is fine.
    let ma = manifest("units", "1.0.0", "aarch64");
    let fa = build_package(&ma, &elf(183), None).unwrap();
    let (t3, _) = repo(&[(&m, &file), (&ma, &fa)]);
    assert_eq!(parse_index(&t3).unwrap().entries.len(), 2);
    // Too many entries.
    let mut big = String::from("ochre-index 1\norigin: x\n");
    for i in 0..=MAX_ENTRIES {
        let mut mm = manifest(&format!("p{i}"), "1", "x86_64");
        mm.title_th = None;
        big.push('\n');
        big.push_str(&mm.to_text());
        big.push_str(&format!("file: {}\nsize: 1\nsha256: {}\n", mm.file_name(), "ab".repeat(32)));
    }
    assert!(parse_index(&big).is_err());
}

#[test]
fn packages_round_trip() {
    let m = manifest("units", "1.0.0", "x86_64");
    let app = elf(62);
    let file = build_package(&m, &app, Some(b"\x89PNG fake")).unwrap();
    let e = entry_for(&m, &file);
    let p = open_package(&file, Some(&e), "x86_64").unwrap();
    assert_eq!(p.manifest, m);
    assert_eq!(p.app, app);
    assert_eq!(p.icon.as_deref(), Some(&b"\x89PNG fake"[..]));
    // A local file without an index entry.
    assert!(open_package(&file, None, "x86_64").is_ok());
}

#[test]
fn package_refusals() {
    let m = manifest("units", "1.0.0", "x86_64");
    let app = elf(62);
    let file = build_package(&m, &app, None).unwrap();
    let e = entry_for(&m, &file);
    // Tampered bytes, truncated, extended.
    let mut t = file.clone();
    let n = t.len() / 2;
    t[n] ^= 0x40;
    assert_eq!(open_package(&t, Some(&e), "x86_64"), Err(Error::HashMismatch));
    assert_eq!(open_package(&file[..file.len() - 1], Some(&e), "x86_64"), Err(Error::HashMismatch));
    let mut longer = file.clone();
    longer.push(0);
    assert_eq!(open_package(&longer, Some(&e), "x86_64"), Err(Error::HashMismatch));
    // Damaged without an entry: an error, never a panic.
    for i in (0..file.len()).step_by(11) {
        let mut d = file.clone();
        d[i] ^= 0xff;
        let _ = open_package(&d, None, "x86_64");
    }
    for len in 0..file.len().min(400) {
        assert!(open_package(&file[..len], None, "x86_64").is_err());
    }
    // Wrong architecture for the device.
    assert!(matches!(open_package(&file, Some(&e), "aarch64"), Err(Error::WrongArch(_))));
    // An index entry for a different version than the package holds.
    let mut e2 = e.clone();
    e2.manifest.version = Version::parse("2.0").unwrap();
    assert_eq!(open_package(&file, Some(&e2), "x86_64"), Err(Error::ManifestMismatch("version")));
    let mut e3 = e.clone();
    e3.manifest.name = "other".into();
    assert_eq!(open_package(&file, Some(&e3), "x86_64"), Err(Error::ManifestMismatch("name")));
    // Programs that are not ELF executables for the arch: refused when building...
    assert_eq!(build_package(&m, &elf(183), None), Err(Error::NotAProgram));
    assert_eq!(build_package(&m, b"#!/bin/sh\nrm -rf /\n", None), Err(Error::NotAProgram));
    // ...and when opening a hand-made archive.
    let hand = |items: &[(&str, &[u8])]| {
        let es: Vec<archive::NewEntry> = items.iter().map(|(n, d)| archive::NewEntry { name: n, data: d, is_dir: false, mtime: 0, mode: 0o644 }).collect();
        archive::gzip(&archive::write_tar(&es).unwrap())
    };
    let text = m.to_text();
    assert_eq!(open_package(&hand(&[("PACKAGE", text.as_bytes()), ("app", &elf(183))]), None, "x86_64"), Err(Error::NotAProgram));
    assert!(matches!(open_package(&hand(&[("PACKAGE", text.as_bytes()), ("app", &app), ("lib.so", b"x")]), None, "x86_64"), Err(Error::UnexpectedMember(_))));
    assert!(matches!(open_package(&hand(&[("PACKAGE", text.as_bytes()), ("app", &app), ("app", &app)]), None, "x86_64"), Err(Error::UnexpectedMember(_))));
    assert!(matches!(open_package(&hand(&[("PACKAGE", text.as_bytes()), ("sub/app", &app)]), None, "x86_64"), Err(Error::UnexpectedMember(_))));
    assert_eq!(open_package(&hand(&[("app", &app)]), None, "x86_64"), Err(Error::Missing("PACKAGE")));
    assert_eq!(open_package(&hand(&[("PACKAGE", text.as_bytes())]), None, "x86_64"), Err(Error::Missing("app")));
    assert!(open_package(&hand(&[("PACKAGE", b"\xff\xfe"), ("app", &app)]), None, "x86_64").is_err());
    let big_icon = vec![0u8; MAX_ICON as usize + 1];
    assert_eq!(open_package(&hand(&[("PACKAGE", text.as_bytes()), ("app", &app), ("icon.png", &big_icon)]), None, "x86_64"), Err(Error::TooLarge("icon")));
    // A path outside the package (refused by the archive reader itself).
    let mut evil = archive::write_tar(&[archive::NewEntry { name: "app", data: &app, is_dir: false, mtime: 0, mode: 0o644 }]).unwrap();
    evil[..3].copy_from_slice(b"../");
    let _ = open_package(&archive::gzip(&evil), None, "x86_64").map(|_| panic!("../ accepted"));
    // A plain tar, a zip, a single gzip file.
    assert!(
        open_package(
            &archive::write_tar(&[archive::NewEntry { name: "PACKAGE", data: text.as_bytes(), is_dir: false, mtime: 0, mode: 0 }]).unwrap(),
            None,
            "x86_64"
        )
        .is_err()
    );
    assert!(open_package(&archive::gzip(b"just a file"), None, "x86_64").is_err());
    assert!(open_package(&vec![0u8; (MAX_PACKAGE + 1) as usize], None, "x86_64").is_err());
}
