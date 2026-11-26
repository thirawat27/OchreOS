//! `ext4::format`: volumes it makes must be clean for `e2fsck -fn`, mount in
//! the crate (with a working journal), take files in many groups, stay clean
//! after that, and read back through debugfs. Too small devices are refused.

mod common;

use common::*;
use ext4::{Error, Ext4Fs, FormatOptions, format};

const UUID: [u8; 16] = [0x6c, 0x6f, 0x6f, 0x70, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];

fn make(mb: usize) -> MemDev {
    let dev = MemDev::from_vec(vec![0xA5u8; mb * MB]); // stale bytes must not matter
    format(&dev, &FormatOptions { label: "OCHRE HOME", uuid: UUID, time: 1_750_000_000 }).expect("format");
    dev
}

#[test]
fn formatted_volumes_are_clean_and_usable() {
    if !have_e2fsprogs() {
        eprintln!("e2fsprogs missing; skipped");
        return;
    }
    let t = TempDir::new("mkfs");
    // One group, a short last group, many groups (sparse backups in 1, 3, 5, 7, 9).
    for mb in [8usize, 130, 300, 1200] {
        let img = t.path(&format!("v{mb}.img"));
        let dev = make(mb);
        dev.save(&img);
        let (code, text) = e2fsck(&img, "-fn");
        assert_eq!(code, 0, "{mb} MiB: e2fsck after format:\n{text}");

        let mut fs = Ext4Fs::mount(MemDev::load(&img)).expect("mount");
        fs.set_clock(clock);
        assert_eq!(fs.label(), "OCHRE HOME");
        assert!(fs.has_journal(), "{mb} MiB: journal not used");
        assert!(fs.read_only_reason().is_none(), "{mb} MiB: read-only: {:?}", fs.read_only_reason());
        let root = fs.root();
        assert!(fs.lookup(root, "lost+found").is_ok());
        // Enough files and data to reach groups whose inode tables were never written.
        let d = fs.create(root, "docs", true).unwrap();
        let big = vec![0x5Au8; 3 * MB];
        for i in 0..60 {
            let n = fs.create(d, &format!("f{i}"), false).unwrap();
            let data: &[u8] = if i % 20 == 0 && mb > 100 { &big } else { b"hello ochre" };
            assert_eq!(fs.write(n, 0, data).unwrap(), data.len());
        }
        for i in 0..40 {
            fs.create(root, &format!("dir{i}"), true).unwrap();
        }
        fs.flush().unwrap();
        let dev = fs.into_inner();
        dev.save(&img);
        let (code, text) = e2fsck(&img, "-fn");
        assert_eq!(code, 0, "{mb} MiB: e2fsck after use:\n{text}");
        assert_eq!(debugfs_cat(&img, "/docs/f7"), b"hello ochre");
    }
}

#[test]
fn too_small_devices_are_refused() {
    for bytes in [0usize, 512, 1 << 20, (8 << 20) - 512] {
        let dev = MemDev::from_vec(vec![0u8; bytes]);
        let r = format(&dev, &FormatOptions { label: "X", uuid: UUID, time: 0 });
        assert_eq!(r.err(), Some(Error::NoSpace), "{bytes} bytes");
        assert!(dev.data.borrow().iter().all(|&b| b == 0), "{bytes} bytes: written although refused");
    }
}

/// A device whose writes fail: an error, never a panic.
struct Broken(MemDev);

impl ext4::BlockDev for Broken {
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        self.0.read(lba, buf)
    }
    fn write(&self, _: u64, _: &[u8]) -> Result<(), ()> {
        Err(())
    }
    fn sectors(&self) -> u64 {
        self.0.sectors()
    }
}

#[test]
fn write_errors_are_reported() {
    let dev = Broken(MemDev::from_vec(vec![0u8; 16 * MB]));
    assert_eq!(format(&dev, &FormatOptions { label: "X", uuid: UUID, time: 0 }).err(), Some(Error::Io));
}
