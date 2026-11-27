//! Partition tables: structure and checksums, the installer's layout and its
//! refusals, and (when util-linux `sfdisk` is installed) that another
//! implementation reads the table the same way.

use gpt::*;

const MIB: u64 = 1 << 20;

fn disk_guid() -> [u8; 16] {
    [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xF0, 0x01]
}

fn table_for(bytes: u64) -> (Table, Layout) {
    let sectors = bytes / SECTOR;
    let l = layout(sectors).unwrap();
    let parts = [
        Partition { type_guid: ESP_TYPE, guid: [1; 16], first: l.esp.0, last: l.esp.1, name: "EFI system" },
        Partition { type_guid: DATA_TYPE, guid: [2; 16], first: l.home.0, last: l.home.1, name: "Ochre home" },
    ];
    (build(sectors, disk_guid(), &parts).unwrap(), l)
}

#[test]
fn crc32_check_value() {
    assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    assert_eq!(crc32(b""), 0);
}

#[test]
fn headers_entries_and_mbr() {
    for bytes in [min_disk_bytes(), 512 * MIB, 4096 * MIB + 7 * 512, 3 << 40] {
        let sectors = bytes / SECTOR;
        let (t, l) = table_for(bytes);
        assert_eq!(t.primary.len(), 34 * 512);
        assert_eq!(t.backup.len(), 33 * 512);
        assert_eq!(t.backup_lba, sectors - 33);
        // Protective MBR.
        let m = &t.primary[..512];
        assert_eq!((m[510], m[511], m[446 + 4]), (0x55, 0xAA, 0xEE));
        assert_eq!(u32::from_le_bytes(m[454..458].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(m[458..462].try_into().unwrap()) as u64, (sectors - 1).min(u32::MAX as u64));
        // Both headers verify and point at each other.
        let p = parse_header(&t.primary[512..1024]).expect("primary header");
        let b = parse_header(&t.backup[32 * 512..]).expect("backup header");
        assert_eq!((p.my_lba, p.alternate_lba, p.entries_lba), (1, sectors - 1, 2));
        assert_eq!((b.my_lba, b.alternate_lba, b.entries_lba), (sectors - 1, 1, sectors - 33));
        assert_eq!((p.first_usable, p.last_usable), (34, sectors - 34));
        assert_eq!(p.disk_guid, disk_guid());
        assert_eq!(crc32(&t.primary[1024..]), p.entries_crc);
        assert_eq!(&t.primary[1024..], &t.backup[..32 * 512]);
        // Entries.
        let e = &t.primary[1024..];
        assert_eq!(&e[0..16], &ESP_TYPE);
        assert_eq!(u64::from_le_bytes(e[32..40].try_into().unwrap()), 2048);
        assert_eq!(&e[128..144], &DATA_TYPE);
        assert_eq!(u64::from_le_bytes(e[128 + 40..128 + 48].try_into().unwrap()), l.home.1);
        assert_eq!(e[56], b'E');
        assert!(e[256..].iter().all(|&x| x == 0));
        // Layout: aligned, inside the usable area, ESP of 128 MiB.
        assert_eq!(l.esp, (2048, 2048 + 128 * 2048 - 1));
        assert_eq!(l.home.0 % 2048, 0);
        assert_eq!((l.home.1 + 1) % 2048, 0);
        assert!(l.home.1 <= sectors - 34);
        assert!((l.home.1 + 1 - l.home.0) * 512 >= MIN_HOME_BYTES);
    }
}

#[test]
fn a_damaged_header_is_rejected() {
    let (t, _) = table_for(512 * MIB);
    for i in 0..92 {
        let mut h = t.primary[512..1024].to_vec();
        h[i] ^= 0x40;
        assert!(parse_header(&h).is_none(), "byte {i} changed but the header still verifies");
    }
    assert!(parse_header(&[0u8; 10]).is_none());
    let mut big = t.primary[512..1024].to_vec();
    big[12..16].copy_from_slice(&4096u32.to_le_bytes());
    assert!(parse_header(&big).is_none());
}

#[test]
fn refusals() {
    // Too small for the installer, by one MiB and by a lot.
    for bytes in [0, 512, 64 * MIB, min_disk_bytes() - MIB] {
        assert_eq!(layout(bytes / SECTOR), Err(Error::TooSmall { need: min_disk_bytes() }), "{bytes}");
    }
    assert!(layout(min_disk_bytes() / SECTOR).is_ok());
    let s = 512 * MIB / SECTOR;
    let p = |first, last| Partition { type_guid: DATA_TYPE, guid: [3; 16], first, last, name: "x" };
    // Before the first usable sector, past the last, empty, reversed, overlapping.
    for parts in [vec![p(33, 100)], vec![p(2048, s - 33)], vec![p(2048, 2047)], vec![p(4096, 2048)], vec![p(2048, 4096), p(4096, 8192)]] {
        assert_eq!(build(s, disk_guid(), &parts).err(), Some(Error::BadPartition));
    }
    let long = "a".repeat(37);
    assert_eq!(build(s, disk_guid(), &[Partition { name: &long, ..p(2048, 4096) }]).err(), Some(Error::TooMany));
    let many = vec![p(2048, 2048); 129];
    assert_eq!(build(s, disk_guid(), &many).err(), Some(Error::TooMany));
    assert!(matches!(build(10, disk_guid(), &[]), Err(Error::TooSmall { .. })));
}

#[test]
fn sfdisk_reads_the_table() {
    let ok = std::process::Command::new("sfdisk").arg("--version").output().is_ok_and(|o| o.status.success());
    if !ok {
        eprintln!("sfdisk missing; skipped");
        return;
    }
    let bytes = 600 * MIB;
    let (t, l) = table_for(bytes);
    let mut img = vec![0u8; bytes as usize];
    img[..t.primary.len()].copy_from_slice(&t.primary);
    let at = t.backup_lba as usize * 512;
    img[at..at + t.backup.len()].copy_from_slice(&t.backup);
    let path = std::env::temp_dir().join(format!("gpt-test-{}.img", std::process::id()));
    std::fs::write(&path, &img).unwrap();
    let out = std::process::Command::new("sfdisk").arg("--dump").arg(&path).output().unwrap();
    let _ = std::fs::remove_file(&path);
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("label: gpt"), "{text}");
    // Lines like `img1 : start= 2048, size= 262144, type=C12A..., uuid=..., name="..."`.
    let parts: Vec<(u64, u64, String)> = text
        .lines()
        .filter(|l| l.contains("start="))
        .map(|line| {
            let field =
                |k: &str| line.split(',').find_map(|f| f.split_once('=').filter(|(a, _)| a.trim().ends_with(k)).map(|(_, v)| v.trim().to_string())).unwrap();
            (field("start").parse().unwrap(), field("size").parse().unwrap(), field("type"))
        })
        .collect();
    assert_eq!(parts.len(), 2, "{text}");
    assert_eq!(parts[0], (l.esp.0, l.esp.1 - l.esp.0 + 1, "C12A7328-F81F-11D2-BA4B-00A0C93EC93B".to_string()), "{text}");
    assert_eq!(parts[1], (l.home.0, l.home.1 - l.home.0 + 1, "0FC63DAF-8483-4772-8E79-3D69D8477DE4".to_string()), "{text}");
    assert!(text.contains("name=\"Ochre home\""), "{text}");
    assert!(!text.to_lowercase().contains("corrupt") && !text.to_lowercase().contains("invalid"), "{text}");
}
