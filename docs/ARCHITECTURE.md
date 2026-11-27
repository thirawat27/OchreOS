# Ochre OS — architecture

How the pieces fit together, for people and agents changing the system. Paths are
relative to the repository root. Testing is described in [TESTING.md](TESTING.md).

## System boundary

```mermaid
flowchart LR
    subgraph Host["Build host (Linux, macOS or Windows)"]
        gom["gom (cargo gom)"] -->|cargo| bins["kernel + apps (ELF)"]
        gom -->|hostcmd| tools["mtools · xorriso · e2fsprogs · cc<br/>(through WSL on Windows)"]
        gom --> qemu["QEMU + UEFI firmware"]
        gom --> fixtures["test fixtures<br/>(Python servers, disk images)"]
    end
    subgraph Guest["Ochre (in QEMU or on a PC)"]
        limine["Limine"] --> kernel["kernel"]
        kernel --> apps["apps (user processes)"]
    end
    bins --> img["boot image + initrd"] --> limine
    qemu -->|serial log, QMP| gom
```

Everything inside the guest is this repository. Outside it: Limine (vendored in
`third_party/limine`), the UEFI firmware and QEMU on the host, and the Rust crates
listed in `Cargo.lock`.

## Repository map

| Path | Role |
|---|---|
| `kernel/` | Monolithic kernel: architecture code, memory, scheduler, VFS, drivers, network, audio, window server |
| `libs/abi` | System call numbers and the `#[repr(C)]` structures shared by kernel and apps |
| `libs/rt` | App runtime: entry point, heap, threads, files, windows, sockets, HTTP(S), audio, settings |
| `libs/ui` | Widgets, dialogs, theme, the `App::run` event loop |
| `libs/gfx` | 64-bit canvas, blending, glass, shapes, icons, wallpapers, software 3D (`g3d`) |
| `libs/text` | Glyph rasterizer (TrueType and CFF outlines read on demand), font fallback (Latin/Greek/Cyrillic, Thai, CJK loaded on first use), Thai shaping, dictionary word break |
| `libs/image` | PNG (8/16-bit, interlaced) and BMP decoders, PNG encoders, scaling |
| `libs/fat` | FAT12/16/32 with long names, formatter, checker/repairer |
| `libs/ext4` | ext4 with extents, `metadata_csum`, jbd2 journal, checker/repairer, formatter (`format`) |
| `libs/gpt` | GUID partition tables (UEFI specification) and the installer's disk layout |
| `libs/libc` | The C library (`libc.a` and the headers in `include/`), written from C11 and POSIX on top of `rt`; see [C.md](C.md) |
| `libs/cmath` | The C library's mathematics: plain `no_std` functions, tested on the host against its C library |
| `libs/tls` | TLS 1.3/1.2 client (rustls with a pure-Rust RustCrypto provider) |
| `libs/sha256` | SHA-256 (system file manifest) |
| `apps/` | One crate per program (desktop shell, Files, Terminal, Browser, ..., `selftest`) |
| `capps/` | Programs written in C, one folder each (`ctest`: the C library's test) |
| `gom/` | Build, run and test tool (`cargo gom`) |
| `tools/hostcmd` | Runs the Linux image tools natively, or through WSL on Windows |
| `tools/boot`, `tools/icons` | Generators for the boot artwork and the icon PNGs (Python) |
| `tests/` | Boot test cases and their fixtures |
| `assets/` | Fonts, dictionary, translations, icons, wallpapers, sounds (packed into the initrd) |

The `libs/*` crates are `no_std` (+ `alloc`) and do not depend on each other except
`ui → rt, gfx, text, image`, `text → gfx`, `rt → abi, tls`, `libc → rt, cmath`. The file system and image
libraries know nothing about the kernel; the kernel adapts them (`kernel/src/fs`).

## Boot

Limine (protocol revision 3) loads `kernel` and `initrd.tar` and hands over the
higher-half direct map, the memory map, the framebuffer, RSDP or device tree, the
modules and the other CPUs (`kernel/src/boot/limine.rs`).

`kmain` (`kernel/src/main.rs`) then sets up, in order: console and log ring, frame
allocator, heap, kernel page tables (W^X per section), architecture (GDT/IDT/APIC or
VBAR/GIC), timers, ACPI or device tree, PCI and drivers, the VFS mounts, the scheduler,
the other CPUs, the window server, and finally `init`: the self-test, then the desktop
(or, with the `recovery` boot entry, the Repair & Recovery app; with `install`, the installer).

The boot menu (press a key within 2 s) offers verbose, safe mode (one CPU),
recovery and, on the boot medium only, install. `gom` writes the Limine configuration
(`gom/src/image.rs`).

**Installing** (`apps/installer`): the kernel lists whole disks (`DISK_LIST`: size,
removable, *boot* = the disk Limine loaded the kernel from by its GPT disk GUID or MBR
signature, or one holding the boot volume, *mounted*) and gives root raw access to a disk
that is neither (`DISK_OPEN`, one writer at a time, whole sectors). The installer reads
the kernel and the initrd exactly as Limine loaded them (`BOOT_FILE`) and the boot
loader, its menu (without the install entry) and artwork from `/sys/boot`, checks
everything it can before the first write, then writes a GPT (`libs/gpt`), formats a
128 MiB FAT32 EFI system partition (`OCHRE BOOT`), copies and reads back the files, and
formats the rest as ext4 (`OCHRE HOME`, `ext4::format`). At the next start the boot volume
is recognised and not mounted, and the ext4 volume becomes `/home`. Only UEFI starts an
installed disk; there is no legacy BIOS boot code on it.

## Hardware abstraction

Architecture code sits behind small traits in `kernel/src/hal.rs` (`Cpu`, `Mmu`,
`Timer`, `IrqController`, `Context`, `Platform`), one implementation per architecture:

| | x86_64 (`arch/x86_64`) | AArch64 (`arch/aarch64`) |
|---|---|---|
| Interrupts | xAPIC + IOAPIC, MSI / MSI-X | GICv3 or GICv2, legacy INTx for PCI |
| Timer | TSC (calibrated), LAPIC timer | generic timer |
| System calls | `syscall` / `sysret` | `svc #0` |
| Per-CPU data | `gs` base | `tpidr_el1` |
| Power | ACPI S5, reset | PSCI |
| Protection | NX, SMEP, SMAP, UMIP | PXN, UXN, PAN, WXN |
| Platform discovery | ACPI | ACPI or device tree (`dtb.rs`, AArch64 only) |

The four-level page-table walker is shared (`kernel/src/mm/paging.rs`).

## Memory

- **Frames** (`mm/frame.rs`): a bitmap over the usable memory map.
- **Heap** (`mm/heap.rs`): per-CPU slab caches in front of a multi-region allocator.
- **Kernel virtual area** (`mm/kvm.rs`, from `0xffff_c000_0000_0000`): guard-paged kernel
  stacks, MMIO, window buffers.
- **User address spaces** (`mm/vmm.rs`): areas (`Vma`) are anonymous (zero-filled on
  first touch) or shared (window buffers). Every page is writable or executable, never
  both. `munmap` and `mprotect` act on exactly the pages they name, splitting areas;
  lengths are checked for overflow before any arithmetic.
- **User memory access** (`mm/user.rs`): the kernel never dereferences a user pointer.
  Each page is checked against the areas, faulted in if needed, translated and copied
  through the direct map; SMAP/PAN stay on. A bad pointer is `EFAULT` and kills the
  caller; a string that is not UTF-8 or too long is `EINVAL` and does not.

User layout (`libs/abi`, `layout`): programs from `0x40_0000`, `mmap` area from
`0x1000_0000_0000`, stacks below `0x7fff_ff00_0000`, user space ends at
`0x8000_0000_0000`.

## Processes and scheduling

- `kernel/src/proc.rs`: processes own an address space, file descriptors (up to 64:
  files, sockets, pipes, audio streams), a working directory and threads. A reaper
  thread finalises exited processes: descriptors, windows, timers, audio streams and
  futex state are released there.
- `kernel/src/sched.rs`: preemptive, a run queue per CPU (high / normal), a boost for
  the focused app and input wake-ups, wake-up IPIs and work stealing. Wait queues, a
  sleeping mutex, timed sleeps (deadlines saturate instead of overflowing).
- `kernel/src/futex.rs`: futexes keyed by (pid, address), dropped when the process ends.
- `kernel/src/pipe.rs`: 64 KiB pipes with end-of-file and broken-pipe semantics.
- `kernel/src/poll.rs`: `POLL` over pipes, sockets, files and audio streams (Linux event
  values). Pipes and the network thread call `poll::notify` on every change; pollers
  re-check under the wait-queue lock, so no change is missed. Up to 256 entries; a signal
  ends the wait with `EINTR`.
- A crashing app (fault or Rust panic) gets a crash dialog and a report in
  `/home/logs`; the rest of the system continues (`kernel/src/recovery.rs`).
- `kernel/src/signal.rs`: POSIX signals (Linux numbering). Handlers and pending
  signals per process, a blocked set per thread. Delivery happens on the way back
  to user mode: registers and FPU state go into a frame on the user stack and the
  handler returns through a restorer stub in `rt` that calls `SIG_RETURN`, which
  validates the frame (magic, user addresses only, privileged bits forced to user
  values, MXCSR masked). A CPU fault becomes `SEGV`/`ILL`/`FPE` when the process
  handles it; otherwise, or when it faults again inside that handler, the process
  ends with a crash report. `SLEEP` and `WAIT` end early with `EINTR`. Stop
  signals are not supported (`ENOSYS`). Ctrl+C in the Terminal sends `SIGINT`.
- `kernel/src/acpi_ns.rs` with `libs/aml`: the ACPI namespace. At start the DSDT and
  SSDTs are loaded by the AML interpreter (bounded: a step budget, a nesting limit and size
  limits, so a broken table gives an error). It supplies `\_S5` and runs `\_PTS` for
  power-off, finds power buttons, batteries, AC adapters, lids and Generic Event Devices,
  and answers `POWER_INFO`. Power-button interrupts (the SCI fixed event on x86, the GED
  interrupt on hardware-reduced ARM) only set a flag; a kernel thread runs `_EVT` and
  shuts down cleanly. A level-triggered GED interrupt stays masked until `_EVT` served it.
- `kernel/src/shm.rs`: shared memory objects (`SHM_CREATE`, a set of zeroed frames held
  by descriptors and mappings, freed when the last goes) and `MMAP_FD` (an object is
  mapped shared; a file is copied into a private area).
- `kernel/src/local.rs`: local stream sockets. A connection is two pipes, so end of file,
  `EPIPE`, non-blocking mode, `POLL` and `EINTR` behave as on pipes. Names (at most 108
  bytes) live in a kernel table, not in the file system, and are freed when the listener
  closes. `LOCAL_PEER` gives the pid at the other end.
- `kernel/src/pty.rs`: pseudo-terminals. Keys written to the master pass the line
  discipline (canonical editing, echo, Ctrl+C/Ctrl+\ as signals to the foreground
  process, Ctrl+D as an end of file kept at its place in the input); the slave's output
  gets CR LF. Raw mode, a window size (`SIGWINCH`), and `SIGHUP` to the foreground
  process when the master closes. The Terminal app runs every program on one.

## System call interface

Defined once in `libs/abi` and used verbatim by both sides. x86_64: `syscall`, number in
`rax`, arguments in `rdi rsi rdx r10 r8 r9`. AArch64: `svc #0`, number in `x8`, arguments
in `x0..x5`. Results are `isize`; negative values are `-errno`. Dispatch is in
`kernel/src/syscall.rs`, with the window, network and audio groups delegated to their
subsystems.

| Group | Calls |
|---|---|
| process | `EXIT` 1, `SPAWN` 2, `KILL` 3, `WAIT` 4, `GETPID` 5, `YIELD` 6, `SLEEP` 7, `THREAD_CREATE` 8, `THREAD_EXIT` 9, `PS` 10, `FUTEX_WAIT` 11, `FUTEX_WAKE` 12, `GETARGS` 13, `GETTID` 14, `PROC_FLAGS` 15, `SPAWN_EX` 16, `SIG_ACTION` 17, `SIG_MASK` 18, `SIG_RETURN` 19 |
| memory | `MMAP` 20, `MUNMAP` 21, `MPROTECT` 22 |
| files | `OPEN` 30, `READ` 31, `WRITE` 32, `CLOSE` 33, `SEEK` 34, `READDIR` 35, `MKDIR` 36, `UNLINK` 37, `RENAME` 38, `STAT` 39, `FSYNC` 40, `MOUNTS` 41, `PIPE` 42, `DUP2` 43, `POLL` 44, `DUP` 45, `FCNTL` 46, `FTRUNCATE` 47, `FSTAT` 48, `CHDIR` 49, and `GETCWD` 105, `SYMLINK` 106, `READLINK` 107, `LSTAT` 108, `SHM_CREATE` 109, `MMAP_FD` 110 |
| local sockets, terminals | `LOCAL_LISTEN` 111, `LOCAL_CONNECT` 112, `LOCAL_ACCEPT` 113, `SOCKETPAIR` 114, `LOCAL_PEER` 115, `PTY_OPEN` 116, `PTY_CTL` 117 |
| users | `GETUID` 118, `GETGID` 119, `SETUID` 120, `SETGID` 121, `CHMOD` 122, `CHOWN` 123, `ELEVATE` 124, `PASSWD` 125, `USER_NAME` 126 |
| power | `POWER_INFO` 130 |
| windows | `WIN_CREATE` 50 … `TIMER_SET` 63 |
| network | `SOCKET` 70 … `NET_INFO6` 78 |
| audio | `AUDIO_OPEN` 80 … `AUDIO_VOLUME` 83 |
| system | `TIME` 90 … `BOOT_MODE` 103 (time, uptime, info, power, log, settings, CPU statistics, random, disk check), `SIG_SEND` 104, `GETCWD` 105 |

The C library (`libs/libc`, details in [C.md](C.md)) maps POSIX onto these calls:
`open` flags to `OPEN` flags (mode bits through `CHMOD` after creating), `posix_spawn`
to `SPAWN_EX` (descriptors 0..2 and the working directory; there is no `fork`),
`waitpid` statuses from exit codes (`-signal` and `-(100 + fault)` become
`WIFSIGNALED`), `sigaction` to `SIG_ACTION` with `rt`'s restorer, streams on
`READ`/`WRITE` (or the kernel log when a program has no descriptor 1). It is written in
Rust (C variadic functions such as `printf` are stable Rust since 1.99) and reads
`long double` arguments by the ABI's rules (x87 80-bit on x86_64, binary128 on AArch64).

Structures copied to user space have no hidden padding (every byte is a named field;
`libs/abi` tests check the sizes), so no kernel memory leaks through them.

Users and permissions (`kernel/src/users.rs`): every process has a uid and gid,
inherited by its children; the kernel starts the desktop as `user` (uid 1000) and the boot
self-test and boot-menu recovery as root. File permission checks happen at the system-call
layer (`fs::*_as`): directories on a path must be searchable, opening needs read/write
permission, creating, removing and renaming need write permission on the directory, and in a
sticky directory (`/tmp`, `/home`) only an entry's owner may remove or rename it. Running a
program needs an execute bit (root too). Root passes every other check. Signals and kills
go only to one's own processes unless root. `CHOWN` is root-only, `CHMOD` owner-only.
Passwords (PBKDF2-HMAC-SHA256, root-only `/home/.ochre/passwd`) are needed only to become
root (`ELEVATE`, used by `sudo`); a wrong one costs a second. The kernel's own file calls are
unchecked; what it creates in `/home` belongs to the desktop's account. Shutting down,
settings and screen capture remain open to every process.

## File systems

A small VFS (`kernel/src/fs/mod.rs`) with mount points. Paths are lexical (`..` resolved
textually); symbolic links are followed during lookup (at most 40, then `ELOOP`), and the VFS
never calls into a file system while holding its mount-table spin lock.

| Mount | Contents |
|---|---|
| `/sys` | read-only initrd (tar): apps, fonts, dictionary, translations, icons, wallpapers, `manifest.txt` |
| `/home` | ext4 volume labelled `OCHRE HOME` on a fixed disk (RAM-backed if there is none) |
| `/usb` | FAT32 or ext4 on removable USB storage, mounted and unmounted on hot-plug |
| `/tmp` | RAM file system |

Partitions (MBR or GPT) are probed by content: an ext4 superblock first, then a FAT boot
sector.

- **ext4** (`libs/ext4`, adapted in `kernel/src/fs/ext4.rs`): extent trees of any depth,
  64bit, flex_bg, sparse_super, `metadata_csum`; htree folders are read linearly and
  turned into linear folders on first change. Writes are jbd2 transactions in ordered
  mode: the flusher syncs every 3 s, the journal is replayed at mount, and a volume with
  recorded errors is checked and repaired before it is mounted. Volumes with features
  the crate does not support are mounted read-only.
- **FAT** (`libs/fat`, `kernel/src/fs/fat.rs`): FAT12/16/32 with long names, a
  write-back cache and the "in use" mark; a volume that was not unmounted cleanly is
  checked and repaired at mount.
- The **Repair & Recovery** app checks and repairs volumes (`DISK_CHECK`), verifies
  `/sys` against the SHA-256 manifest, resets settings and shows crash reports.

## Drivers

PCI via ECAM (ACPI MCFG or device tree), MSI/MSI-X on x86, INTx through the GIC on ARM.
A device whose interrupt cannot be set up is polled.

| Area | Drivers (`kernel/src/drivers`) |
|---|---|
| Storage | virtio-blk, AHCI, NVMe, parallel ATA / IDE (PIO, LBA28/48, x86 I/O ports), USB mass storage, SD cards in SD host controllers (`sdhci.rs`: programmed I/O, card detect and removal polled, standard and high capacity; removable, so a FAT card mounts on `/usb`); every request is range-checked by the block layer (`block::in_range`), and each disk is probed with out-of-range reads when it is registered |
| USB | xHCI, hubs (nested), HID keyboard / mouse / tablet (report-descriptor driven), network adapters (CDC-ECM and RNDIS, i.e. phone tethering; framing in the host-tested `libs/usbnet`), hot-plug |
| Input | PS/2, virtio-input, USB HID |
| Display | virtio-gpu (2D, hardware cursor, mode setting), Bochs/QEMU standard VGA (mode setting), or the firmware framebuffer |
| Network | e1000, Realtek RTL8139 and RTL8168/8111, virtio-net, USB (CDC-ECM, RNDIS); TCP/IP by smoltcp (DHCP, DNS, TCP, UDP, ICMP, SNTP, IPv6 SLAAC). One card is in use: the first with a link; the others are spares that take over when it is unplugged or has had no link for 3 s (`net/device.rs`); a change of card starts a new interface (sockets closed, DHCP again) |
| Audio | Intel HDA, AC'97 (x86), virtio-sound; a mixer thread resamples and mixes up to 16 streams |
| Entropy | virtio-rng: 64 bytes at start-up, 32 more every minute, mixed into the ChaCha20 generator's key (`random::add_seed`: combined with the secret key and run through ChaCha20, so a device's bytes can add but never weaken); besides it the generator uses RDSEED/RDRAND or RNDR, timer jitter and interrupt timestamps |
| Guest integration | VirtualBox VMMDev (`vbox.rs`): absolute mouse and display-size hints from the host; QEMU has no VMMDev, so it is untested |

## Window server

The compositor counts its work (`WM_STATS`: frames, time composing, of it the time
converting to the display format and handing frames over, pixels, areas a window hid);
Task Manager shows frames per second and milliseconds per frame. For each damaged
rectangle it starts at the topmost opaque window that covers it (no wallpaper or windows
under it are drawn). Pixels are converted to the display's 32-bit format with SSE2/NEON.

Runs in the kernel as a thread (`kernel/src/wm`). Apps create windows (`WIN_CREATE`),
draw into a shared 64-bit-per-pixel buffer and call `WIN_PRESENT` for the changed
rectangle; the compositor redraws damaged areas at up to 60 Hz, only while something
changes. Application rectangles are clipped with saturating arithmetic; window sizes
are clamped to 4096 pixels per side; a process has at most 64 timers.

| File | Role |
|---|---|
| `mod.rs` | windows, focus, input routing, timers, dock and tray state, compositor, system calls |
| `draw.rs` | frames, dock, tray, pointer |
| `anim.rs`, `switcher.rs` | 3D open/close/minimise transitions, Alt+Tab carousel |
| `display.rs` | firmware framebuffer / virtio-gpu, dithering to the scan-out format |
| `wallpaper.rs`, `bootscreen.rs` | wallpapers and the blurred backdrop; boot and power screens |

Colour is `0xAAAA_RRRR_GGGG_BBBB` (16 bits per channel, straight alpha) everywhere;
only the final step to the display reduces depth, with 4×4 ordered dithering.

## Networking and HTTPS

`kernel/src/net` runs smoltcp in a thread and exposes sockets as descriptors. In user
space, `rt::http` speaks HTTP/1.1 (redirects, `Content-Length`, chunked, gzip; bodies
are capped at 16 MiB and every size from the server is checked before arithmetic) and
`rt::net::tls_connect` runs `libs/tls` over a socket. Certificates are always
verified against Mozilla's roots plus `*.pem` / `*.crt` in `/sys/certs` and
`/home/certs`.

## Build tool

`gom` (`cargo gom ...`, see `gom/src/main.rs` for every command and variable):

| Module | Role |
|---|---|
| `main.rs` | command line, `Opts`, locating the repository and Cargo's target directory |
| `image.rs` | kernel, apps, initrd (with SHA-256 manifest), boot images (ISO for x86_64, GPT+FAT for AArch64, SD image for the Raspberry Pi 4), ext4 data disk, `put` / `cat` |
| `qemu.rs` | QEMU and firmware discovery, the `Machine` and `Check` descriptions, `run`, the boot test |
| `qmp.rs` | QMP client over TCP and the UI script language |
| `suite.rs` | the test suite runner |
| `fixtures.rs` | test servers, prepared and damaged disks, checks after a run |
| `cc.rs` | C programs: clang and ld.lld against `libc.a` (`capps/`, `cargo gom cc`) |
| `tar.rs` | ustar writer |

Image tools go through `tools/hostcmd`: on Linux and macOS they run directly, on
Windows inside WSL with paths translated (`D:\x` → `/mnt/d/x`). Cargo, QEMU and Python
always run natively.

## Known technical debt

Recorded, not yet acted on (each needs its own change):

| Item | Evidence | Impact | Direction |
|---|---|---|---|
| Large modules | `kernel/src/wm/mod.rs` (~2 100 lines: windows, input, dock, timers, compositor, syscalls), `libs/ext4/src/check.rs` (~2 650), `kernel/src/drivers/usb/xhci.rs` (~1 600), `libs/ui/src/widgets.rs` (~1 430) | every change touches a large file; review is harder | split along the existing responsibilities (e.g. `wm/syscall.rs`, `wm/input.rs`, `wm/dock.rs`), one move at a time, with the suite as the safety net |
| Window-server lock held across user copies | `kernel/src/wm/mod.rs` `syscall`: `WM.lock()` is held while reading `WinCreate` / titles from user memory | latency for every app while one app's page is faulted in | copy arguments in before taking the lock |
| Bootloader memory not reclaimed | the kernel never returns Limine's reclaimable regions to the frame allocator | a few MiB unused | reclaim once nothing references Limine's responses |
| Exit codes kept for the last 128 processes | `kernel/src/proc.rs` `EXITED` | a parent that waits after more than 128 other processes have ended gets `ECHILD` instead of the code | keep the code with the parent until it waits (zombie entry) |
