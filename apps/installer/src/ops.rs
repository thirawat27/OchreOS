//! What the installer does, without any user interface: which disks can
//! take the system and why not, and the installation itself.
//!
//! An installed disk gets a GUID partition table with
//! 1. an EFI system partition (FAT32, label `OCHRE BOOT`): the boot loader
//!    as `EFI/BOOT/BOOTX64.EFI` (`BOOTAA64.EFI` on ARM), its menu in
//!    `boot/limine/`, the kernel and the system image (`boot/kernel`,
//!    `boot/initrd.tar`), copied from what the boot loader loaded;
//! 2. the rest as ext4 (label `OCHRE HOME`), mounted on `/home`.
//!
//! Everything that can be checked is checked before the first write, so a
//! refused or cancelled installation leaves the disk as it was.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use abi::{boot_file, disk, err, open, seek};
use rt::Disk;
use rt::fs::File;

/// The boot loader's file name in `EFI/BOOT` for this architecture.
#[cfg(target_arch = "x86_64")]
pub const EFI_LOADER: &str = "BOOTX64.EFI";
#[cfg(target_arch = "aarch64")]
pub const EFI_LOADER: &str = "BOOTAA64.EFI";

/// Files in the system image that the installed boot partition needs.
const SYS_BOOT: &str = "/sys/boot";

/// Why a disk cannot be used, or `None` if it can.
pub fn unusable(d: &Disk) -> Option<String> {
    if d.has(disk::BOOT) {
        return Some("it holds the running system".into());
    }
    if d.has(disk::MOUNTED) {
        return Some("it is in use (a volume on it is mounted)".into());
    }
    if gpt::layout(d.sectors).is_err() {
        return Some(format!("it is too small ({}, needs at least {})", size(d.bytes()), size(gpt::min_disk_bytes())));
    }
    None
}

/// Human-readable size.
pub fn size(b: u64) -> String {
    if b >= 10 << 30 {
        format!("{} GiB", b >> 30)
    } else if b >= 1 << 30 {
        format!("{}.{} GiB", b >> 30, ((b >> 20) & 1023) * 10 / 1024)
    } else {
        format!("{} MiB", b >> 20)
    }
}

/// A window of sectors of the open disk, as a block device for the file
/// system libraries.
pub struct Window<'a> {
    pub file: &'a File,
    pub start: u64,
    pub len: u64,
}

impl Window<'_> {
    fn seek(&self, lba: u64) -> Result<(), ()> {
        self.file.seek(((self.start + lba) * 512) as i64, seek::SET).map(|_| ()).map_err(|_| ())
    }
    fn check(&self, lba: u64, len: usize) -> Result<(), ()> {
        if !len.is_multiple_of(512) || lba.checked_add(len as u64 / 512).is_none_or(|e| e > self.len) {
            return Err(());
        }
        Ok(())
    }
    fn read_at(&self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        self.check(lba, buf.len())?;
        self.seek(lba)?;
        let mut done = 0;
        while done < buf.len() {
            match self.file.read(&mut buf[done..]) {
                Ok(0) | Err(_) => return Err(()),
                Ok(n) => done += n,
            }
        }
        Ok(())
    }
    fn write_at(&self, lba: u64, buf: &[u8]) -> Result<(), ()> {
        self.check(lba, buf.len())?;
        self.seek(lba)?;
        self.file.write_all(buf).map_err(|_| ())
    }
}

impl fat::BlockDev for Window<'_> {
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        self.read_at(lba, buf)
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<(), ()> {
        self.write_at(lba, buf)
    }
    fn sectors(&self) -> u64 {
        self.len
    }
}

impl ext4::BlockDev for Window<'_> {
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        self.read_at(lba, buf)
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<(), ()> {
        self.write_at(lba, buf)
    }
    fn sectors(&self) -> u64 {
        self.len
    }
    fn flush(&self) -> Result<(), ()> {
        self.file.sync().map_err(|_| ())
    }
}

fn read_boot_file(which: usize) -> Result<Vec<u8>, String> {
    let what = if which == boot_file::KERNEL { "kernel" } else { "system image" };
    let n = rt::boot_file_size(which).map_err(|e| format!("the boot loader did not load the {what} ({})", err::name(e)))?;
    let mut v = vec![0u8; n];
    let mut off = 0;
    while off < n {
        match rt::boot_file_read(which, off, &mut v[off..]) {
            Ok(0) => return Err(format!("the {what} ends early")),
            Ok(k) => off += k,
            Err(e) => return Err(format!("cannot read the {what}: {}", err::name(e))),
        }
    }
    Ok(v)
}

/// Everything copied to the boot partition: (path, contents).
pub fn system_files() -> Result<Vec<(String, Vec<u8>)>, String> {
    let sys = |name: &str| rt::fs::read(&format!("{SYS_BOOT}/{name}")).map_err(|e| format!("{SYS_BOOT}/{name}: {}", err::name(e)));
    Ok(vec![
        (format!("EFI/BOOT/{EFI_LOADER}"), sys(EFI_LOADER)?),
        ("boot/limine/limine.conf".into(), sys("limine.conf")?),
        ("boot/limine/menu.png".into(), sys("menu.png")?),
        ("boot/kernel".into(), read_boot_file(boot_file::KERNEL)?),
        ("boot/initrd.tar".into(), read_boot_file(boot_file::INITRD)?),
    ])
}

fn random16() -> [u8; 16] {
    let mut g = [0u8; 16];
    rt::random_fill(&mut g);
    // RFC 4122 version 4, variant 1.
    g[7] = (g[7] & 0x0f) | 0x40;
    g[8] = (g[8] & 0x3f) | 0x80;
    g
}

fn fat_err(e: fat::Error) -> String {
    format!("{:?}", e)
}

/// Install on disk `name`. `progress(step, percent)` reports what is going on.
pub fn install(name: &str, progress: &mut dyn FnMut(&str, u32)) -> Result<(), String> {
    // ---- checks (nothing written yet)
    let d = rt::disks().into_iter().find(|d| d.name == name).ok_or_else(|| format!("there is no disk '{name}'"))?;
    if let Some(why) = unusable(&d) {
        return Err(format!("{name} cannot be used: {why}"));
    }
    let l = gpt::layout(d.sectors).map_err(|_| "the disk is too small".to_string())?;
    progress("Reading the system files", 2);
    let files = system_files()?;
    let file = rt::disk_open(name, open::READ | open::WRITE).map_err(|e| match e {
        e if e == -err::EPERM => "installing needs administrator rights".to_string(),
        e if e == -err::EBUSY => format!("{name} is in use"),
        e => format!("cannot open {name}: {}", err::name(e)),
    })?;
    let whole = Window { file: &file, start: 0, len: d.sectors };

    // ---- partition table (old signatures at both ends are cleared first)
    progress("Creating partitions", 5);
    let zero = vec![0u8; 1 << 20];
    let tail = d.sectors - (zero.len() as u64 / 512).min(d.sectors);
    whole.write_at(0, &zero).map_err(|_| "cannot write to the disk".to_string())?;
    whole.write_at(tail, &zero[..((d.sectors - tail) * 512) as usize]).map_err(|_| "cannot write to the disk".to_string())?;
    let parts = [
        gpt::Partition { type_guid: gpt::ESP_TYPE, guid: random16(), first: l.esp.0, last: l.esp.1, name: "EFI system" },
        gpt::Partition { type_guid: gpt::DATA_TYPE, guid: random16(), first: l.home.0, last: l.home.1, name: "Ochre home" },
    ];
    let t = gpt::build(d.sectors, random16(), &parts).map_err(|e| format!("partition table: {:?}", e))?;
    whole.write_at(t.backup_lba, &t.backup).map_err(|_| "cannot write the partition table".to_string())?;
    whole.write_at(0, &t.primary).map_err(|_| "cannot write the partition table".to_string())?;
    // Old file system signatures at the start of the partitions.
    whole.write_at(l.esp.0, &zero).map_err(|_| "cannot write to the disk".to_string())?;
    whole.write_at(l.home.0, &zero).map_err(|_| "cannot write to the disk".to_string())?;

    // ---- boot partition
    progress("Formatting the boot partition", 10);
    let esp = Window { file: &file, start: l.esp.0, len: l.esp.1 - l.esp.0 + 1 };
    fat::format(&esp, "OCHRE BOOT").map_err(|e| format!("formatting the boot partition: {}", fat_err(e)))?;
    let mut fs = fat::FatFs::mount(&esp).map_err(|e| format!("the new boot partition: {}", fat_err(e)))?;
    let total: usize = files.iter().map(|f| f.1.len()).sum();
    let mut copied = 0;
    for (path, data) in &files {
        progress(&format!("Copying {path}"), 15 + (copied * 60 / total.max(1)) as u32);
        let mut dir = fs.root();
        let parts: Vec<&str> = path.split('/').collect();
        for p in &parts[..parts.len() - 1] {
            dir = match fs.lookup(dir, p) {
                Ok(n) => n,
                Err(_) => fs.create(dir, p, true).map_err(|e| format!("{p}: {}", fat_err(e)))?,
            };
        }
        let f = fs.create(dir, parts[parts.len() - 1], false).map_err(|e| format!("{path}: {}", fat_err(e)))?;
        let mut off = 0;
        for chunk in data.chunks(256 * 1024) {
            let n = fs.write(f, off as u64, chunk).map_err(|e| format!("{path}: {}", fat_err(e)))?;
            if n != chunk.len() {
                return Err(format!("{path}: the boot partition is full"));
            }
            off += n;
        }
        copied += data.len();
    }
    fs.flush().map_err(|e| format!("writing the boot partition: {}", fat_err(e)))?;
    // Read everything back through a fresh mount and compare.
    progress("Verifying the copied files", 78);
    drop(fs);
    let mut fs = fat::FatFs::mount(&esp).map_err(|e| format!("verifying the boot partition: {}", fat_err(e)))?;
    for (path, data) in &files {
        let mut n = fs.root();
        for p in path.split('/') {
            n = fs.lookup(n, p).map_err(|_| format!("{path} is missing after copying"))?;
        }
        let mut back = vec![0u8; data.len() + 1];
        let mut off = 0;
        while off < back.len() {
            let k = fs.read(n, off as u64, &mut back[off..]).map_err(|e| format!("{path}: {}", fat_err(e)))?;
            if k == 0 {
                break;
            }
            off += k;
        }
        if off != data.len() || sha256::digest(&back[..off]) != sha256::digest(data) {
            return Err(format!("{path} differs after copying"));
        }
    }
    drop(fs);

    // ---- /home
    progress("Formatting /home", 85);
    let home = Window { file: &file, start: l.home.0, len: l.home.1 - l.home.0 + 1 };
    let opts = ext4::FormatOptions { label: "OCHRE HOME", uuid: random16(), time: (rt::time::now_ms() / 1000) as u32 };
    ext4::format(&home, &opts).map_err(|e| format!("formatting /home: {:?}", e))?;
    // A read-only check of the new volume (the same one run at every mount).
    let (report, _) = ext4::check_device(&home, &ext4::CheckOptions::CHECK).map_err(|e| format!("checking the new /home: {:?}", e))?;
    if !report.issues.is_empty() {
        return Err(format!("the new /home has {} problems", report.issues.len()));
    }
    file.sync().map_err(|e| format!("flushing the disk: {}", err::name(e)))?;
    progress("Done", 100);
    Ok(())
}
