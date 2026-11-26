//! Linux compatibility layer: runs static Linux executables.
//!
//! A program whose ELF image looks like a Linux executable (see
//! [`is_linux_elf`]) gets the Linux personality: it is loaded with a Linux
//! initial stack (argc / argv / envp / auxv), and every `syscall` / `svc #0`
//! it makes is decoded with the Linux numbering of the CPU ([`nr`]) and
//! served here on top of the Ochre kernel objects: the VFS for files, pipes,
//! address spaces, futexes and threads. The program sees Ochre's file system
//! directly (`/home`, `/sys`, `/tmp`, `/usb`).
//!
//! What works: static console programs (musl or glibc, static or static-pie)
//! that do file I/O, use threads (`clone` with `CLONE_VM|CLONE_THREAD`),
//! futexes, time and memory calls, and read stdin / write stdout.
//! What does not: dynamically linked programs (no `ld.so`), `fork` / `exec`,
//! asynchronous signals (handlers are remembered but never run), sockets,
//! and anything graphical (X11 / Wayland).

mod fs;
mod mm;
pub mod nr;
mod task;

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::elf;
use crate::hal::TrapFrame;
use crate::mm::paging::flags;
use crate::mm::vmm::{AddressSpace, VmaKind};
use crate::mm::{PAGE_SIZE, align_down, align_up};
use crate::proc::Process;
use crate::sync::SpinLock;
use abi::{err, layout};
use nr::Sys;

/// Linux error numbers that Ochre's `abi::err` does not define.
pub mod lerr {
    pub const EACCES: isize = 13;
    pub const ENOTTY: isize = 25;
    pub const EOPNOTSUPP: isize = 95;
}

/// Size of a Linux main thread stack (mapped lazily).
const STACK_SIZE: usize = 8 << 20;
/// Load bias for position-independent (static-pie) executables.
const PIE_BASE: usize = 0x0000_0040_0000_0000;

const PT_DYNAMIC: u32 = 2;
const PT_NOTE: u32 = 4;
const PT_TLS: u32 = 7;
const PT_GNU_EH_FRAME: u32 = 0x6474_e550;
const PT_GNU_STACK: u32 = 0x6474_e551;
const PT_GNU_RELRO: u32 = 0x6474_e552;
const PT_GNU_PROPERTY: u32 = 0x6474_e553;
const ELFOSABI_NONE: u8 = 0;
const ELFOSABI_LINUX: u8 = 3;

/// Program break of a Linux process.
pub struct Brk {
    pub start: usize,
    pub cur: usize,
    /// End of the mapped break area (page aligned).
    pub mapped: usize,
}

/// Remembered signal state (no asynchronous delivery).
pub struct Signals {
    /// Raw `struct k_sigaction` per signal: handler, flags, restorer, mask.
    pub actions: [[u64; 4]; 65],
    pub mask: u64,
    /// `stack_t`: sp, flags, size.
    pub altstack: (u64, u32, u64),
}

/// Per-process state of a Linux program.
pub struct LinuxProc {
    pub brk: SpinLock<Brk>,
    pub sig: SpinLock<Signals>,
    pub umask: AtomicU32,
}

/// Whether `image` is a Linux executable rather than a native Ochre app.
///
/// Ochre apps are linked with `libs/rt/link-*.ld`, which emits exactly the
/// listed `PT_LOAD` segments and nothing else. Linux toolchains always add
/// some of `PT_GNU_STACK`, `PT_NOTE`, `PT_TLS`, `PT_PHDR`, `PT_GNU_RELRO`...
/// and glibc marks its binaries with `ELFOSABI_LINUX`.
pub fn is_linux_elf(image: &[u8]) -> bool {
    let Ok((etype, ..)) = elf::header(image) else { return false };
    let osabi = image[7];
    if osabi != ELFOSABI_NONE && osabi != ELFOSABI_LINUX {
        return false;
    }
    if osabi == ELFOSABI_LINUX || etype == elf::ET_DYN {
        return true;
    }
    elf::segment_types(image).iter().any(|t| {
        matches!(
            *t,
            elf::PT_INTERP | PT_DYNAMIC | PT_NOTE | elf::PT_PHDR | PT_TLS | PT_GNU_EH_FRAME | PT_GNU_STACK | PT_GNU_RELRO | PT_GNU_PROPERTY
        )
    })
}

/// Load a Linux executable and build its initial stack. Returns the entry
/// point, the initial stack pointer and the per-process Linux state.
pub fn load(image: &[u8], aspace: &mut AddressSpace, path: &str, args: &[String], cwd: &str) -> Result<(usize, usize, LinuxProc), isize> {
    if elf::segment_types(image).contains(&elf::PT_INTERP) {
        klog!("linux: {} is dynamically linked; only static programs can run", path);
        return Err(-err::ENOEXEC);
    }
    let info = elf::load_ex(image, aspace, PIE_BASE, true)?;
    let stack_base = layout::STACK_TOP - STACK_SIZE;
    aspace.add_vma(stack_base, STACK_SIZE, flags::WRITE, VmaKind::Anon).map_err(|_| -err::ENOMEM)?;
    let sp = build_stack(aspace, &info, path, args, cwd)?;
    let brk_start = info.end;
    let lx = LinuxProc {
        brk: SpinLock::named("linux-brk", Brk { start: brk_start, cur: brk_start, mapped: brk_start }),
        sig: SpinLock::named("linux-sig", Signals { actions: [[0; 4]; 65], mask: 0, altstack: (0, 2, 0) }),
        umask: AtomicU32::new(0o022),
    };
    Ok((info.entry, sp, lx))
}

/// `TZ` for the system time zone offset in POSIX form, e.g. `<+07>-7`.
fn tz_env() -> String {
    let m = crate::time::TZ_OFFSET_MIN.load(Ordering::Relaxed);
    let (sign, posix_sign, a) = if m < 0 { ('-', '+', -m) } else { ('+', '-', m) };
    if a % 60 == 0 {
        alloc::format!("TZ=<{}{:02}>{}{}", sign, a / 60, posix_sign, a / 60)
    } else {
        alloc::format!("TZ=<{}{:02}{:02}>{}{}:{:02}", sign, a / 60, a % 60, posix_sign, a / 60, a % 60)
    }
}

// Auxiliary vector keys.
const AT_NULL: usize = 0;
const AT_PHDR: usize = 3;
const AT_PHENT: usize = 4;
const AT_PHNUM: usize = 5;
const AT_PAGESZ: usize = 6;
const AT_BASE: usize = 7;
const AT_FLAGS: usize = 8;
const AT_ENTRY: usize = 9;
const AT_UID: usize = 11;
const AT_EUID: usize = 12;
const AT_GID: usize = 13;
const AT_EGID: usize = 14;
const AT_PLATFORM: usize = 15;
const AT_HWCAP: usize = 16;
const AT_CLKTCK: usize = 17;
const AT_SECURE: usize = 23;
const AT_RANDOM: usize = 25;
const AT_HWCAP2: usize = 26;
const AT_EXECFN: usize = 31;

/// Lay out argc, argv, envp, auxv and the strings they point to at the top
/// of the stack, the way the Linux kernel does. Returns the stack pointer.
fn build_stack(aspace: &mut AddressSpace, info: &elf::LoadInfo, path: &str, args: &[String], cwd: &str) -> Result<usize, isize> {
    let top = layout::STACK_TOP;
    let mut strings: Vec<u8> = Vec::new();
    let mut push = |s: &str| -> usize {
        let o = strings.len();
        strings.extend_from_slice(s.as_bytes());
        strings.push(0);
        o
    };
    let mut argv = Vec::new();
    argv.push(push(path));
    for a in args {
        argv.push(push(a));
    }
    let env = [
        String::from("HOME=/home"),
        String::from("PATH=/home/linux:/home/bin"),
        alloc::format!("PWD={}", cwd),
        String::from("TERM=dumb"),
        String::from("LANG=C.UTF-8"),
        String::from("USER=user"),
        String::from("LOGNAME=user"),
        tz_env(),
    ];
    let envp: Vec<usize> = env.iter().map(|e| push(e)).collect();
    let platform = push(crate::arch::NAME);
    let execfn = argv[0];
    let random = strings.len();
    let mut rnd = [0u8; 16];
    crate::random::fill(&mut rnd);
    strings.extend_from_slice(&rnd);

    if strings.len() > 128 * 1024 {
        return Err(-err::E2BIG);
    }
    let strings_base = top - align_up(strings.len() + 16, 16);
    let at = |o: usize| (strings_base + o) as u64;

    let mut words: Vec<u64> = Vec::new();
    words.push(argv.len() as u64);
    words.extend(argv.iter().map(|&o| at(o)));
    words.push(0);
    words.extend(envp.iter().map(|&o| at(o)));
    words.push(0);
    let aux: [(usize, u64); 17] = [
        (AT_PHDR, info.phdr as u64),
        (AT_PHENT, info.phent as u64),
        (AT_PHNUM, info.phnum as u64),
        (AT_PAGESZ, PAGE_SIZE as u64),
        (AT_BASE, 0),
        (AT_FLAGS, 0),
        (AT_ENTRY, info.entry as u64),
        (AT_UID, 0),
        (AT_EUID, 0),
        (AT_GID, 0),
        (AT_EGID, 0),
        (AT_SECURE, 0),
        (AT_HWCAP, crate::arch::linux_hwcap() as u64),
        (AT_HWCAP2, 0),
        (AT_CLKTCK, 100),
        (AT_RANDOM, at(random)),
        (AT_PLATFORM, at(platform)),
    ];
    for (k, v) in aux {
        words.push(k as u64);
        words.push(v);
    }
    words.push(AT_EXECFN as u64);
    words.push(at(execfn));
    words.push(AT_NULL as u64);
    words.push(0);

    let sp = align_down(strings_base - words.len() * 8, 16);
    let mut img = alloc::vec![0u8; top - sp];
    for (i, w) in words.iter().enumerate() {
        img[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
    }
    let so = strings_base - sp;
    img[so..so + strings.len()].copy_from_slice(&strings);
    let page = align_down(sp, PAGE_SIZE);
    aspace.populate(page, top - page, &img, sp - page).map_err(|_| -err::ENOMEM)?;
    Ok(sp)
}

/// Bitmap of syscall numbers already reported as unimplemented.
static LOGGED: [AtomicU64; 17] = [const { AtomicU64::new(0) }; 17];

/// Log a missing feature once per syscall number.
fn unimplemented(p: &Process, num: usize, s: Option<Sys>, why: &str) {
    let (w, b) = (num / 64, num % 64);
    if w < LOGGED.len() && LOGGED[w].fetch_or(1 << b, Ordering::Relaxed) & (1 << b) != 0 {
        return;
    }
    match s {
        Some(s) => klog!("linux: {} ({}) not supported{} [pid {} {}]", s.name(), num, why, p.pid, p.name),
        None => klog!("linux: unknown syscall {} [pid {} {}]", num, p.pid, p.name),
    }
}

/// Returned by a group of handlers for calls it does not serve.
const UNHANDLED: isize = isize::MIN;

/// Features already reported by [`note_once`].
static NOTED: SpinLock<Vec<&'static str>> = SpinLock::named("linux-noted", Vec::new());

/// Log a limitation of the compatibility layer once per boot.
pub fn note_once(what: &'static str, why: &str) {
    {
        let mut n = NOTED.lock();
        if n.contains(&what) {
            return;
        }
        n.push(what);
    }
    klog!("linux: {}: {}", what, why);
}

/// Entry point for every system call of a Linux process.
pub fn syscall(p: &Arc<Process>, num: usize, a: [usize; 6], f: &mut TrapFrame) -> isize {
    let Some(s) = nr::decode(num) else {
        unimplemented(p, num, None, "");
        return -err::ENOSYS;
    };
    let lx = p.linux.as_deref().expect("linux syscall without linux state");
    let mut r = fs::dispatch(p, s, a);
    if r == Err(UNHANDLED) {
        r = mm::dispatch(p, lx, s, a);
    }
    if r == Err(UNHANDLED) {
        r = task::dispatch(p, lx, s, a, f);
    }
    if r == Err(UNHANDLED) {
        unimplemented(p, num, Some(s), "");
        r = Err(-err::ENOSYS);
    }
    match r {
        Ok(v) => v,
        Err(e) => e,
    }
}

/// Read a NUL-terminated string (a path) from user memory.
pub fn read_cstr(ptr: usize) -> Result<String, isize> {
    if ptr == 0 {
        return Err(-err::EFAULT);
    }
    let mut out: Vec<u8> = Vec::new();
    let mut va = ptr;
    loop {
        let n = PAGE_SIZE - (va % PAGE_SIZE);
        let mut chunk = alloc::vec![0u8; n.min(256)];
        crate::mm::user::copy_from_user(va, &mut chunk)?;
        if let Some(z) = chunk.iter().position(|&c| c == 0) {
            out.extend_from_slice(&chunk[..z]);
            break;
        }
        out.extend_from_slice(&chunk);
        va += chunk.len();
        if out.len() > 4096 {
            return Err(-err::ENAMETOOLONG);
        }
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}
