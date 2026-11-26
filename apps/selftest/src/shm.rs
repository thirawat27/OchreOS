//! Shared memory (`SHM_CREATE`, `MMAP_FD`) and private file mappings, and
//! what they must refuse.

use rt::abi::{err, mmap, open};
use rt::{fs, proc, shm, sys};

const PAGE: usize = 4096;

fn check_all(name: &str, checks: &[bool]) -> bool {
    match checks.iter().position(|ok| !ok) {
        None => true,
        Some(i) => {
            rt::println!("selftest: {}: check {} failed", name, i);
            false
        }
    }
}

/// Every check: (name, passed).
pub fn checks() -> [(&'static str, bool); 5] {
    [
        ("shm shared with a child", shared_with_child()),
        ("shm outlives close, then freed", lifetime()),
        ("file mapping is a private copy", file_copy()),
        ("shm / mmap_fd refusals", refusals()),
        ("shm absurd sizes refused", huge_sizes()),
    ]
}

/// The child (`selftest shm-child`) maps its stdin (an object), checks the
/// parent's bytes, and answers in the second page.
pub fn child() -> i32 {
    let Ok(p) = shm::map(0, 2 * PAGE, mmap::READ | mmap::WRITE, 0) else { return 2 };
    let b = unsafe { core::slice::from_raw_parts_mut(p as *mut u8, 2 * PAGE) };
    if &b[..5] != b"hello" || b[PAGE - 1] != 0x5a {
        return 3;
    }
    b[PAGE..PAGE + 5].copy_from_slice(b"world");
    0
}

fn shared_with_child() -> bool {
    let Ok(fd) = shm::create(2 * PAGE) else { return false };
    let Ok(p) = shm::map(fd, 2 * PAGE, mmap::READ | mmap::WRITE, 0) else { return false };
    let b = unsafe { core::slice::from_raw_parts_mut(p as *mut u8, 2 * PAGE) };
    let zeroed = b.iter().all(|&x| x == 0);
    b[..5].copy_from_slice(b"hello");
    b[PAGE - 1] = 0x5a;
    let child = proc::spawn_ex("/sys/apps/selftest", &["shm-child"], "", [fd as i32, -1, -1]);
    let code = child.map(|pid| proc::wait(pid).unwrap_or(-1000));
    let answered = &b[PAGE..PAGE + 5] == b"world";
    // A second mapping of the same object, at an offset, sees the same bytes.
    let second = shm::map(fd, PAGE, mmap::READ, PAGE).is_ok_and(|q| unsafe { core::slice::from_raw_parts(q as *const u8, 5) } == b"world");
    fs::close_fd(fd);
    rt::heap::munmap(p, 2 * PAGE);
    check_all("shm child", &[zeroed, code == Ok(0), answered, second])
}

fn free_kb() -> u64 {
    rt::sysinfo().free_mem / 1024
}

/// The object stays while mapped after its descriptor is closed; once the
/// mapping goes too, its memory comes back.
fn lifetime() -> bool {
    const SIZE: usize = 8 << 20;
    let before = free_kb();
    let Ok(fd) = shm::create(SIZE) else { return false };
    let Ok(p) = shm::map(fd, SIZE, mmap::READ | mmap::WRITE, 0) else { return false };
    fs::close_fd(fd);
    let b = unsafe { core::slice::from_raw_parts_mut(p as *mut u8, SIZE) };
    b[SIZE - 1] = 7;
    let still = b[SIZE - 1] == 7;
    let while_mapped = free_kb();
    rt::heap::munmap(p, SIZE);
    let after = free_kb();
    let taken = before.saturating_sub(while_mapped) >= (SIZE as u64 / 1024) * 9 / 10;
    let returned = after + 1024 >= before;
    if !(taken && returned) {
        rt::println!("selftest: shm lifetime: free {} -> {} -> {} KiB", before, while_mapped, after);
    }
    check_all("shm lifetime", &[still, taken, returned])
}

fn file_copy() -> bool {
    let path = "/tmp/.selftest-mapped";
    let mut content = alloc::vec![0u8; PAGE + 100];
    for (i, x) in content.iter_mut().enumerate() {
        *x = (i % 251) as u8;
    }
    let _ = fs::write(path, &content);
    let Ok(f) = fs::File::open(path, open::READ) else { return false };
    let Ok(p) = shm::map(f.fd(), 2 * PAGE, mmap::READ | mmap::WRITE, 0) else { return false };
    let m = unsafe { core::slice::from_raw_parts_mut(p as *mut u8, 2 * PAGE) };
    let same = m[..content.len()] == content[..] && m[content.len()..].iter().all(|&x| x == 0);
    m[0] = 0xff;
    let file_untouched = fs::read(path).is_ok_and(|d| d[0] == 0);
    let from_offset = shm::map(f.fd(), PAGE, mmap::READ, PAGE).is_ok_and(|q| unsafe { *(q as *const u8) } == content[PAGE]);
    drop(f);
    let _ = fs::remove(path);
    check_all("file mapping", &[same, file_untouched, from_offset])
}

fn refusals() -> bool {
    let fd = shm::create(PAGE).unwrap_or(999);
    let rw = mmap::READ | mmap::WRITE;
    let (pr, pw) = proc::pipe(0).unwrap_or((998, 997));
    let _ = fs::write("/tmp/.selftest-wo", b"abc");
    let wo = fs::File::open("/tmp/.selftest-wo", open::WRITE);
    let wo_fd = wo.as_ref().map(|f| f.fd()).unwrap_or(996);
    let ok = [
        shm::map(fd, 2 * PAGE, rw, 0) == Err(-err::EINVAL),                    // past the end
        shm::map(fd, PAGE, rw, PAGE) == Err(-err::EINVAL),                     // offset at the end
        shm::map(fd, PAGE, rw, 100) == Err(-err::EINVAL),                      // misaligned offset
        shm::map(fd, PAGE, rw, usize::MAX & !(PAGE - 1)) == Err(-err::EINVAL), // offset overflow
        shm::map(fd, 0, rw, 0) == Err(-err::EINVAL),                           // empty
        shm::map(fd, PAGE, mmap::WRITE | mmap::EXEC, 0) == Err(-err::EINVAL),  // W^X
        shm::map(pr, PAGE, rw, 0) == Err(-err::ENODEV),                        // a pipe
        shm::map(wo_fd, PAGE, mmap::READ, 0) == Err(-err::EACCES),             // not readable
        shm::map(999, PAGE, rw, 0) == Err(-err::EBADF),
        fs::read_fd(fd, &mut [0u8; 4]) == Err(-err::EINVAL), // not a stream
        sys::call2(sys::FTRUNCATE, fd, 0) == -err::EINVAL,
    ];
    drop(wo);
    let _ = fs::remove("/tmp/.selftest-wo");
    for x in [fd, pr, pw] {
        fs::close_fd(x);
    }
    check_all("shm refusals", &ok)
}

fn huge_sizes() -> bool {
    check_all(
        "shm sizes",
        &[
            shm::create(0) == Err(-err::EINVAL),
            shm::create(usize::MAX) == Err(-err::ENOMEM),
            shm::create(1 << 40) == Err(-err::ENOMEM),
            // More than the machine can spare.
            shm::create((rt::sysinfo().total_mem as usize).max(1 << 30)) == Err(-err::ENOMEM),
        ],
    )
}
