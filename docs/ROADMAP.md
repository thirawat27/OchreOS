# Ochre OS — roadmap to a complete core

What the core system still lacks, in the order it is being built. Each item lands
as its own change with boot cases, including negative cases (bad input must give
an error, never a crash or a hang). Everything is written from hardware
datasheets and public standards (PCI, ACPI, POSIX, QEMU/Bochs documentation).

Status: ✅ done · 🔨 in progress · ⬜ not started

## Core system

| # | Item | Status | Notes |
|---|---|---|---|
| 0a | Display mode setting on Bochs/QEMU std VGA | ✅ | `kernel/src/drivers/bga.rs`; `tests/cases/display-mode.test` |
| 0b | Browser address bar search (Google, script-free fallback) | ✅ | `apps/browser/src/search.rs` (host tests inside) |
| 1 | Realtek network cards: RTL8139, RTL8168/8111 | ✅ | `drivers/rtl8139.rs` (`tests/cases/net-rtl8139.test`, both arches); `drivers/rtl8168.rs` is untested: QEMU has no RTL8168, needs a real PC |
| 2 | POSIX signals: handlers, masks, SIGINT/SIGTERM/SIGCHLD/SIGSEGV, sigreturn | ✅ | `kernel/src/signal.rs`, `rt::signal`; self-test (positive and forged-frame cases) and `tests/cases/signals.test`. Pipe and local socket reads/writes, `LOCAL_ACCEPT`, `SLEEP`, `POLL` and `WAIT` end with `EINTR` on a signal. Not yet: stop/continue (job control); `FUTEX_WAIT` and network socket calls are not interrupted |
| 3 | `poll` over files, pipes and sockets | ✅ | `kernel/src/poll.rs`, `rt::fs::poll`; self-test checks and `tests/cases/poll-net.test` |
| 4 | Users and permissions: uid/gid, mode bits, chmod/chown, login, privilege escalation | ✅ | `kernel/src/users.rs`, `rt::user`: per-process uid/gid (inherited; `SETUID`/`SETGID` root only), owners and mode bits on ext4 (`libs/ext4` `create_as`/`set_attr`, e2fsprogs interop test), `/tmp` and the system image (FAT: the desktop user's), checks on open, create, remove, rename, links, search, `chdir`, listing and running programs, sticky directories, `CHMOD`/`CHOWN`, signals only to one's own processes. Accounts `root` and `user` (the desktop's, an administrator); passwords as PBKDF2-HMAC-SHA256 in root-only `/home/.ochre/passwd` (`libs/sha256` HMAC/PBKDF2 with RFC test vectors); `ELEVATE` with a deliberate wait after a wrong password. Tools in `apps/usertools`: `sudo`, `passwd`, `chmod`, `chown`, `id`, `whoami`; Terminal `ls -l`, password prompts masked. A `/home` from before is set up once at mount (root-owned, sticky; Ochre's files given to the user). Self-test `apps/selftest/src/perms.rs` (6 groups, about 50 checks, most of them refusals) and `tests/cases/users.test`. Not yet: a login screen, more accounts from a UI, groups beyond one per user, disk repair limited to root |
| 5 | File calls: `chdir`/`getcwd`, `dup`, `fcntl`, `ftruncate`, `fstat`, symlinks | ✅ | `apps/selftest/src/files.rs`; symlinks on ext4 (`libs/ext4` `symlink`/`read_link`, e2fsprogs interop test) and `/tmp`, followed by the VFS (40 hops, then `ELOOP`), `SYMLINK`/`READLINK`/`LSTAT`, Terminal `ln -s`/`readlink`, `tests/cases/symlinks.test`. FAT has no links (`EPERM`). Found and fixed on the way: a huge write in `/tmp` panicked the kernel; `remove_all`/`copy` would have followed links (deleting the targets' contents) |
| 6 | Shared memory and file-backed `mmap` | ✅ | `kernel/src/shm.rs`, `rt::shm`: `SHM_CREATE` objects shared with children (freed when the last descriptor or mapping goes), `MMAP_FD` of a file gives a private copy; self-test `apps/selftest/src/shm.rs` (sharing, lifetime, refusals: past the end, misaligned, W+X, pipes, write-only files, absurd sizes). Not yet: writable shared file mappings (`MAP_SHARED` of a file) |
| 7 | Local (Unix-domain) sockets | ✅ | `kernel/src/local.rs`, `rt::local`: stream sockets found by name (`LOCAL_LISTEN`/`CONNECT`/`ACCEPT`, names are their own space, freed when the listener closes), `SOCKETPAIR`, `LOCAL_PEER` (pid of the other end); built on pipes, so end of file, `EPIPE`, non-blocking mode, `POLL` and signals work as on pipes. Self-test `apps/selftest/src/locals.rs` (client/server processes, closed ends, names, full queue, poll, `EINTR`, 17 refusals). Not yet: passing descriptors over a socket, datagram sockets |
| 8 | Pseudo-terminals | ✅ | `kernel/src/pty.rs`, `rt::pty`: `PTY_OPEN`/`PTY_CTL`; line discipline (canonical editing with UTF-8-aware Backspace, Ctrl+U, Ctrl+D end of file kept in order, echo, Ctrl+C/Ctrl+\ as `SIGINT`/`SIGQUIT` to the foreground process, CR/LF translation), raw mode, window size with `SIGWINCH`, `SIGHUP` when the terminal closes. The Terminal app runs programs on one (raw keys forwarded as escape sequences). Self-test `apps/selftest/src/ptys.rs` (8 checks incl. 14 refusals) and `tests/cases/terminal-pty.test`. Not yet: process groups and job control |
| 9 | ACPI AML interpreter: shutdown, power button, battery, lid | ✅ | `libs/aml` (host-tested, written from the AML grammar of the ACPI specification): loads the DSDT and SSDTs into a namespace and runs methods (control flow, arithmetic, packages, buffers, buffer fields, I/O, memory, PCI and embedded-controller fields, index and bank fields, `Notify`, `_OSI`), with a step budget, a nesting limit and size limits so a bad table returns an error. 14 tests, among them endless loops, endless recursion, 2000-deep nesting, huge buffers, every truncation and single-byte change of a table, and 3000 random tables. `kernel/src/acpi_ns.rs`: `\_S5` from the namespace (the byte scan stays as fallback), `\_PTS(5)` before power-off, the power button (x86: fixed event through the SCI; ARM: Generic Event Device `_EVT` notifying the button) shuts down cleanly, batteries (`_BST`, `_BIF`/`_BIX`), AC adapter and lid through `POWER_INFO` and Terminal `power`. `tests/cases/power-button.test` on both architectures. Not yet: sleep (S3), thermal zones, GPE-driven devices, an embedded controller driver, battery in the tray |
| 10 | Drivers: IDE/PATA, AC97, VirtualBox guest integration | ⬜ | |
| 11 | C library and Rust `std` for applications | ⬜ | needs 2–8 |

## Bugs found and fixed along the way

| Bug | Effect | Fix | Test |
|---|---|---|---|
| RAM file system grew files without checks | one write at a huge offset in `/tmp` panicked the kernel | `fs/ramfs.rs` `grow`: overflow-checked, at most half of free memory, fallible allocation | self-test "huge /tmp write -> ENOSPC" |
| VFS called into file systems while holding the mount-table spin lock | Repair & Recovery's *Repair* on the mounted `/home` froze the whole machine (deadlock) | `fs/mod.rs` `lookup`, `RootDir::lookup`, `unmount` release the lock first; the kernel now logs `BUG: sleeping lock …` if a sleeping lock ever waits with interrupts off, and every boot case fails on that line | `tests/cases/disk-repair-mounted.test` |
| Settings drew the "Transparency & animation effects" row 4 px lower on every redraw | the row slid down and vanished; its switch could not be reached | the row's place is computed once (`effects_row`); drawing never moves layout | — (checked by hand; the suite cannot assert UI positions yet) |
| The panic console kept the boot mode's width and stride after a mode change | a kernel panic after changing the resolution showed smeared, unreadable text | `console::set_fb` takes the whole geometry | — (nothing may panic the kernel on purpose) |
| The suite and `cargo gom run` shared one `/home` image and UEFI variables | two QEMUs wrote one ext4 image | the suite uses `build/suite-*` images | — |
| `WaitQueue::wait_until_timeout` registered the timeout after marking the thread blocked, with interrupts on in between | a preemption in that window left the thread blocked with no timeout: it never woke. Rare before; common once `SLEEP` became a timed wait (to end early on a signal): threads hung in safe mode (one CPU) and under stress | the timeout is registered in the same critical section (`sched.rs`) | `safe-mode`, `stress` |
| `SIG_ACTION` answered `EFAULT` for a bad handler address | the caller was killed instead of getting an error | `EINVAL` | self-test "bad signal calls refused" |
| A self-test meant to check refusals could set a real password: after a failed switch to another user it went on as the desktop's account, where an empty current password is accepted | the boot self-test would have given the user's account a password on the first boot | every child stops if it cannot switch users; no check passes a password that could be accepted; the success path runs only in the `users` boot case on the test disk | self-test `perm:` checks; `users` case |
| The Terminal showed typed passwords: it draws its own input line and had turned the terminal's echo off for every program, so programs could not hide input | `sudo`/`passwd` prompts would have shown the password on screen | programs start with echo on (typed lines come back through it); with echo off the input line shows dots and nothing is printed | `users` case screenshot |
| User-memory checks refused an empty range whose address was outside user space | Rust passes a dangling pointer for `""` and empty slices, so an empty argument (e.g. `symlink("", …)`) was taken for a bad pointer and killed the program; whether it happened depended on where the compiler placed `""` | an empty range is never checked (`mm/user.rs`) | self-test "symlink refusals and loops" (an empty target at address 1) |

## After the core

| Item | Status | Notes |
|---|---|---|
| Browser: a real HTML/CSS engine | ⬜ | needs 11 |
| Smoothness: hardware acceleration (WHPX/KVM) by default, refresh rate from the display | ⬜ | |
| 16:9 default resolution | ✅ | 1600×900 (boot loader, virtio-gpu, QEMU device); Settings offers 1024×768 … 2560×1440, widths that the standard VGA accepts |
| Paravirtual GPU by default on x86_64 too | ✅ | QEMU runs give virtio-gpu (driver mode setting, hardware cursor, follows the window size) instead of standard VGA; `--gpu std` keeps VGA. `tests/cases/gpu-virtio.test` |
| Native drivers for real graphics chips (Intel, AMD) | ⬜ | on a real PC the display is the UEFI framebuffer at the firmware's mode, with no hardware acceleration. A modesetting driver for Intel integrated graphics is the first candidate; it needs real hardware to test (QEMU does not emulate these chips) |
| Fonts for Cyrillic, Greek, CJK | ⬜ | pages in those scripts show blanks today |
| Installer started from the boot menu (BIOS/UEFI): pick a disk, partition it (GPT, EFI system partition + ext4 `/home`), copy the system, install the boot loader | ⬜ | today the ISO is a live system; it can be written to a USB stick and booted |
| Package manager | ⬜ | |
| Profiling: per-frame compositor time, syscall and lock-wait counters, so slow spots are measured before they are optimised | ⬜ | |
