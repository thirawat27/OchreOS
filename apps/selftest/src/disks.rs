//! Raw disk access for the installer (`DISK_LIST`, `DISK_OPEN`) and the boot
//! files (`BOOT_FILE`): mostly refusals. Nothing here writes to a disk: a
//! disk that is free is only opened, read and closed.

use rt::abi::{boot_file, disk, err, open, seek};
use rt::sys;
use rt::{proc, user};

fn check_all(name: &str, checks: &[bool]) -> bool {
    match checks.iter().position(|ok| !ok) {
        None => true,
        Some(i) => {
            rt::println!("selftest: {}: check {} failed", name, i);
            false
        }
    }
}

fn open_raw(name: &[u8], flags: usize) -> isize {
    let r = sys::call3(sys::DISK_OPEN, name.as_ptr() as usize, name.len(), flags);
    if r >= 0 {
        sys::call1(sys::CLOSE, r as usize);
        return 0;
    }
    r
}

/// Every check: (name, passed).
pub fn checks() -> [(&'static str, bool); 4] {
    [
        ("disk: list and refusals", refusals()),
        ("disk: only root opens disks", crate::run(&["disk-user"]) == 0),
        ("disk: raw reads of a free disk", free_disk()),
        ("disk: boot files", boot_files()),
    ]
}

fn refusals() -> bool {
    let disks = rt::disks();
    let mut small = [0u8; 4];
    let full = sys::call2(sys::DISK_LIST, small.as_mut_ptr() as usize, small.len());
    let mounted = disks.iter().find(|d| d.has(disk::MOUNTED));
    let boot = disks.iter().find(|d| d.has(disk::BOOT));
    let rw = open::READ | open::WRITE;
    check_all(
        "disk refusals",
        &[
            // The list is longer than a tiny buffer and says so.
            full > small.len() as isize || disks.is_empty(),
            open_raw(b"", open::READ) == -err::EINVAL,
            open_raw(&[b'a'; 65], open::READ) == -err::EINVAL,
            open_raw(&[0xff, 0xfe], open::READ) == -err::EINVAL,
            open_raw(b"vda", 0) == -err::EINVAL,
            open_raw(b"vda", open::READ | open::CREATE) == -err::EINVAL,
            open_raw(b"no-such-disk", open::READ) == -err::ENOENT,
            // The disk with /home on it, and the one the system started from.
            mounted.is_none_or(|d| open_raw(d.name.as_bytes(), rw) == -err::EBUSY),
            mounted.is_none_or(|d| open_raw(d.name.as_bytes(), open::READ) == -err::EBUSY),
            boot.is_none_or(|d| open_raw(d.name.as_bytes(), rw) == -err::EBUSY),
        ],
    )
}

/// Child `selftest disk-user`: an ordinary user may list disks but not open one.
pub fn user_child() -> i32 {
    if !(user::set_gid(2000).is_ok() && user::set_uid(2000).is_ok()) {
        return 9;
    }
    let ok = [
        !rt::disks().is_empty(),
        open_raw(b"no-such-disk", open::READ) == -err::EPERM,
        rt::disks().iter().all(|d| open_raw(d.name.as_bytes(), open::READ) == -err::EPERM),
    ];
    ok.iter().position(|x| !x).map_or(0, |i| 10 + i as i32)
}

/// Reads of a disk nothing uses (only when there is one, e.g. a blank disk
/// in the installer's test): whole sectors only, the end gives 0 bytes,
/// read-only descriptors cannot write, one writer at a time.
fn free_disk() -> bool {
    let Some(d) = rt::disks().into_iter().find(|d| !d.has(disk::MOUNTED) && !d.has(disk::BOOT)) else { return true };
    let Ok(f) = rt::disk_open(&d.name, open::READ) else { return false };
    let mut sec = [0u8; 512];
    let mut odd = [0u8; 100];
    let end = (d.sectors * 512) as i64;
    let w = rt::disk_open(&d.name, open::READ | open::WRITE);
    let w_ok = w.is_ok();
    let second = rt::disk_open(&d.name, open::WRITE).map(|_| ());
    drop(w);
    let after = rt::disk_open(&d.name, open::WRITE).map(|_| ());
    check_all(
        "free disk",
        &[
            f.stat().is_ok_and(|s| s.size == d.sectors * 512),
            f.read(&mut sec) == Ok(512),
            f.read(&mut odd) == Err(-err::EINVAL),
            f.seek(1, seek::SET).is_ok() && f.read(&mut sec) == Err(-err::EINVAL),
            f.seek(end, seek::SET).is_ok() && f.read(&mut sec) == Ok(0),
            f.seek(end + (1 << 20), seek::SET).is_ok() && f.read(&mut sec) == Ok(0),
            f.seek(0, seek::SET).is_ok() && f.write(&sec) == Err(-err::EBADF),
            w_ok,
            second == Err(-err::EBUSY),
            after.is_ok(),
        ],
    )
}

fn boot_files() -> bool {
    let k = rt::boot_file_size(boot_file::KERNEL);
    let i = rt::boot_file_size(boot_file::INITRD);
    let mut head = [0u8; 4];
    let mut tail = [0u8; 16];
    check_all(
        "boot files",
        &[
            k.is_ok_and(|n| n > 4096),
            rt::boot_file_read(boot_file::KERNEL, 0, &mut head) == Ok(4) && head == *b"\x7fELF",
            i.is_ok_and(|n| n > 4096),
            // At and past the end: nothing.
            i.is_ok_and(|n| rt::boot_file_read(boot_file::INITRD, n, &mut tail) == Ok(0)),
            i.is_ok_and(|n| rt::boot_file_read(boot_file::INITRD, n - 3, &mut tail) == Ok(3)),
            rt::boot_file_read(boot_file::INITRD, usize::MAX, &mut tail) == Ok(0),
            rt::boot_file_size(7) == Err(-err::EINVAL),
            rt::boot_file_size(usize::MAX) == Err(-err::EINVAL),
            proc::getpid() > 0,
        ],
    )
}
