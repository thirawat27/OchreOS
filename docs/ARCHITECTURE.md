# Ochre OS architecture

This document describes how the pieces fit together. Paths are relative to the repository root.

## Boot

Limine (v10, protocol revision 3) loads the kernel and an `initrd.tar` and hands over:
higher-half direct map (HHDM), memory map, framebuffer (GOP), RSDP / DTB, the modules and,
on SMP machines, the other CPUs. Requests live in `kernel/src/boot/limine.rs`.

`kernel/src/main.rs` (`kmain`) then runs, in order: console and log ring (`dmesg`), frame
allocator, heap, paging and the kernel virtual area, architecture setup (GDT/IDT/APIC or
VBAR/GIC), timers, ACPI, PCI, drivers, VFS mounts, the scheduler, the other cores, the
window server, and finally spawns `init` (the self-test, then the desktop).

## Hardware abstraction (`kernel/src/hal.rs`)

Everything architecture-specific sits behind small traits (`Cpu`, `Mmu`, `Timer`,
`IrqController`, `Context`, `Platform`) with an implementation per architecture:

| | x86_64 (`arch/x86_64`) | AArch64 (`arch/aarch64`) |
|---|---|---|
| Interrupts | xAPIC + IOAPIC, MSI / MSI-X | GICv3 (GICv2 path), SPI/PPI |
| Timer | TSC (calibrated with HPET/PIT), LAPIC timer | generic timer (virtual, PPI 27) |
| System calls | `syscall` / `sysret` | `svc #0` |
| Per-CPU data | `gs` base | `tpidr_el1` |
| Power | ACPI S5 / reset | PSCI (`hvc`) |
| Protection | NX, SMEP, SMAP, UMIP | PXN, UXN, PAN, WXN |

The 4-level page-table walker is shared by both (`kernel/src/mm/paging.rs`).

## Memory (`kernel/src/mm`)

- **Frames**: a bitmap allocator over the usable memory map.
- **Heap**: a global allocator with per-CPU slab caches in front of a multi-region heap.
- **Kernel virtual area** (`0xffff_c000_0000_0000`): guard-paged kernel stacks, MMIO mappings,
  shared window buffers.
- **User address spaces** (`vmm.rs`): lazy anonymous mappings, W^X enforced, `mmap`/`munmap`.
  Kernel access to user memory goes through `copy_from_user` / `copy_to_user`, which translate
  pages explicitly — SMAP / PAN stay enabled at all times.

## Scheduling (`kernel/src/sched.rs`)

Preemptive, with a run queue per CPU (high / normal priority), a boost for the focused
application and for threads woken by input, wake-up IPIs and work stealing. Primitives:
wait queues, a sleeping mutex, futexes (`futex.rs`). Processes own threads; a reaper thread
frees exited processes. A crashing app produces a dialog in the window server and a log entry
instead of taking the system down.

## Syscall ABI (`libs/abi`)

Shared verbatim by kernel and apps. Convention: x86_64 `syscall` with number in `rax`,
arguments in `rdi rsi rdx r10 r8 r9`; AArch64 `svc #0` with number in `x8`, arguments in
`x0..x5`. Results are `isize`; negative values are `-errno`.

| Group | Calls (number) |
|---|---|
| process | `EXIT` 1, `SPAWN` 2, `KILL` 3, `WAIT` 4, `GETPID` 5, `YIELD` 6, `SLEEP` 7, `THREAD_CREATE` 8, `THREAD_EXIT` 9, `PS` 10, `FUTEX_WAIT` 11, `FUTEX_WAKE` 12, `GETARGS` 13, `GETTID` 14, `PROC_FLAGS` 15, `SPAWN_EX` 16 |
| memory | `MMAP` 20, `MUNMAP` 21 |
| files | `OPEN` 30, `READ` 31, `WRITE` 32, `CLOSE` 33, `SEEK` 34, `READDIR` 35, `MKDIR` 36, `UNLINK` 37, `RENAME` 38, `STAT` 39, `FSYNC` 40, `MOUNTS` 41, `PIPE` 42, `DUP2` 43 |
| windows | `WIN_CREATE` 50, `WIN_PRESENT` 51, `WIN_DESTROY` 52, `EVENT_WAIT` 53, `WIN_SET_TITLE` 54, `WIN_MOVE` 55, `CLIP_SET` 56, `CLIP_GET` 57, `SCREEN_INFO` 58, `SCREEN_CAPTURE` 59, `WIN_RESIZE` 60, `WM_CONFIG` 61, `WIN_INFO` 62, `TIMER_SET` 63 |
| network | `SOCKET` 70, `CONNECT` 71, `SEND` 72, `RECV` 73, `RESOLVE` 74, `NET_INFO` 75, `PING` 76 |
| audio | `AUDIO_OPEN` 80, `AUDIO_WRITE` 81, `AUDIO_INFO` 82, `AUDIO_VOLUME` 83 |
| system | `TIME` 90, `UPTIME` 91, `SYSINFO` 92, `SHUTDOWN` 93, `REBOOT` 94, `DMESG` 95, `LOG` 96, `SET_TIME` 97, `CONFIG_GET` 98, `CONFIG_SET` 99, `CPU_STATS` 100 |

Files, sockets and audio streams are file descriptors, so `READ` / `WRITE` / `CLOSE` work on
all of them. `CONFIG_GET/SET` carries the system settings (language, theme and accent,
wallpaper, resolution, time zone, keyboard layout, volume, mouse speed, effects); the
Settings app persists them in `/home/settings.ini`, which the desktop re-applies at login.

Pipes (`kernel/src/pipe.rs`) are descriptors too: a 64 KiB queue whose read end blocks until
data arrives or every write end is closed (end of file); either end can be non-blocking.
`SPAWN_EX` starts a program with three of the caller's descriptors as its 0, 1 and 2 and a
working directory, and reports whether the program got the Linux personality.

## Linux compatibility (`kernel/src/linux`)

Static Linux executables run unmodified next to Ochre apps. An ELF is treated as a Linux
program when it carries `ELFOSABI_LINUX`, is position independent (static-pie), or has any
program header a Linux toolchain emits (`PT_GNU_STACK`, `PT_NOTE`, `PT_TLS`, `PT_PHDR`, ...);
Ochre apps are linked by `libs/rt/link-*.ld` with exactly three `PT_LOAD` headers. Dynamically
linked programs (`PT_INTERP`) are refused with `ENOEXEC`.

- **Loading** (`elf::load_ex`, `linux::load`): fixed or static-pie (bias 0x40_0000_0000)
  images, segments that share a page, an 8 MiB lazily mapped stack and the Linux initial
  stack: argc, argv, envp (`HOME PATH PWD TERM LANG USER LOGNAME TZ`), auxv (`AT_PHDR`,
  `AT_PHENT`, `AT_PHNUM`, `AT_PAGESZ`, `AT_ENTRY`, `AT_RANDOM` from the kernel CSPRNG,
  `AT_HWCAP` from CPUID / the ID registers, `AT_PLATFORM`, `AT_EXECFN`, ids, ...).
- **Dispatch**: a process with the Linux personality has its `syscall` / `svc #0` decoded with
  the Linux numbering of the CPU (`linux/nr.rs`: x86_64's own table, the generic table on
  AArch64) and served by `linux/fs.rs`, `mm.rs` and `task.rs`. Calls that are not implemented
  return `ENOSYS` and are logged once (`linux: rseq (334) not supported`).
- **Threads and TLS**: `clone` with `CLONE_VM | CLONE_THREAD` (new stack, `CLONE_SETTLS`,
  parent/child tid, `CLONE_CHILD_CLEARTID` cleared and futex-woken at thread exit). The user
  thread pointer (FS base set by `arch_prctl`, or TPIDR_EL0 written by the program) is saved
  and restored by the scheduler. Linux futexes (`WAIT`, `WAKE`, bitset variants, requeue as
  wake-all) map onto the kernel futex.
- **Files**: the program sees the Ochre VFS directly (`/home`, `/sys`, `/tmp`, `/usb`), plus
  `/dev/null|zero|random|urandom|tty`, generated `/proc/meminfo|mounts|cpuinfo|uptime|loadavg|version|self/cmdline`
  and `readlink /proc/self/exe`. `stat`/`statx` synthesise modes (the VFS has no permissions:
  files are 0755, read-only volumes 0555), inode numbers are path hashes.
- **Memory**: `brk`, anonymous `mmap` (hints, `MAP_FIXED`, `PROT_NONE` reservations),
  private copies of file mappings, exact `munmap`, `mprotect` across areas, `MADV_DONTNEED`.
  W^X stays enforced: a write+execute mapping fails with `EACCES`.
- **Terminal I/O**: descriptors 0-2 default to a console device whose output goes to the
  kernel log. The Terminal instead passes pipes created with `abi::pipe::TTY`, which Linux
  programs see as a terminal (`TCGETS`, `TIOCGWINSZ` 80x24), so stdio is line buffered and
  output appears live. Writing to a pipe without readers ends the program as `SIGPIPE` would.
- **Signals** are bookkeeping only: `rt_sigaction`, `rt_sigprocmask` and `sigaltstack` are
  remembered, `kill`/`tgkill` with a default-fatal signal ends the target (exit status
  128 + signal), handlers never run.

Works: static console programs built with musl or glibc (C, Rust std, busybox applets such
as `ls`, `cat`, `cp`, `mv`, `rm`, `mkdir -p`, `find`, `du`, `df`, `free`, `date`, `md5sum`,
`hexdump`, `sort`, `grep`, `tr`, `sh -c` with builtins). Does not work: dynamically linked
programs (no `ld.so`), `fork` / `vfork` / `execve` (so a shell cannot start other programs),
asynchronous signals and signal handlers, sockets, `/proc` beyond the files above, X11 /
Wayland or any graphical Linux program.

## Filesystems (`kernel/src/fs`)

A small VFS with mount points:

| Mount | Contents |
|---|---|
| `/sys` | read-only initrd (tar): apps, fonts, dictionary, translations, icons, wallpapers |
| `/home` | ext4 volume labelled `OCHRE HOME` on a fixed disk (RAM-backed fallback if none) |
| `/usb` | FAT32 (or ext4) on removable USB storage, mounted and unmounted on hot-plug |
| `/tmp` | RAM filesystem |

Partitions are probed by content, not partition type: an ext4 superblock (magic `0xEF53` at
byte 1080) first, then a FAT boot sector. The data disk made by `cargo gom disk` has one MBR
partition (type 0x83) at 1 MiB, formatted by the host's `mkfs.ext4 -d` from a staging directory;
`cargo gom put` / `cat` copy files in and out with debugfs. FAT32 stays for the boot / EFI
volume and USB sticks.

The ext4 implementation (`libs/ext4`, `no_std` + `alloc`, adapted to the VFS in
`kernel/src/fs/ext4.rs`) reads and writes the features `mke2fs` enables by default: extent
trees of any depth (leaf and index splits, tree growth, unwritten extents read as zeros),
64bit, flex_bg and uninitialised groups, sparse_super, filetype, huge_file, dir_nlink,
extra_isize timestamps and metadata_csum (superblock, group descriptors, bitmaps, inodes, extent
blocks, directory blocks; also metadata_csum_seed, gdt_csum). htree (`dir_index`) directories
are read by a linear scan; the first change to one turns it into a valid linear directory and
clears its index flag, as Linux allows. Volumes with other incompatible or read-only-compatible
features (inline_data, quota, bigalloc, ...) are mounted read-only with the reason in the log.

Journal: on mount a dirty jbd2 log is replayed (descriptor, commit and revoke blocks, 32/64-bit
tags, checksum v2/v3, escaped blocks). Writes are real jbd2 transactions in ordered mode: on each
sync (the flusher runs every 3 s, and early when many metadata blocks are dirty) file data is
written first, then all dirty metadata blocks as one transaction (descriptor + copies + commit
block, with `needs_recovery` set), then the blocks are checkpointed to their home locations and
the log is marked empty again. Blocks freed in a transaction are not reused before it commits.
Between syncs the volume is therefore clean; a crash during a sync is recovered by the next
mount (or by Linux / `e2fsck`). Each transaction is checkpointed before the next one starts, so
no revoke records are needed for our own logs.

The FAT implementation (`libs/fat`) supports FAT12/16/32 with long names and a write-back
cache; a flusher thread syncs dirty volumes.

## Drivers (`kernel/src/drivers`)

PCI via ACPI MCFG (ECAM) with MSI / MSI-X (x86) and INTx through the GIC (ARM). Block devices
register with the block layer, which reads MBR / GPT and mounts ext4 and FAT volumes. Network cards
register with `net`, audio devices with `audio`.

| Area | Drivers |
|---|---|
| Storage | virtio-blk, AHCI (SATA), NVMe, USB mass storage |
| USB | xHCI controller, HID (keyboard / mouse / tablet, report-descriptor driven), mass storage |
| Input | PS/2, virtio-input, USB HID |
| Display | virtio-gpu (2D, hardware cursor, mode setting) or the firmware framebuffer |
| Network | e1000 (82540EM and relatives), virtio-net; TCP/IP by smoltcp (DHCP, DNS, TCP, UDP, ICMP, SNTP) |
| Audio | Intel HDA, virtio-sound; a mixer thread resamples and mixes up to 16 streams |

## Window server (`kernel/src/wm`)

Runs inside the kernel as a thread. Apps create windows (`WIN_CREATE`) and draw into a shared
64-bit-per-pixel buffer, then call `WIN_PRESENT` for the changed rectangle.

- `mod.rs` — windows, focus, input routing, timers, dock and tray state, the compositor.
- `draw.rs` — window frames, the floating dock and tray, the pointer.
- `anim.rs` — open / close / minimise / restore / maximise transitions as perspective cards
  (`gfx::g3d::textured_quad`), dock magnification and launch bounce.
- `switcher.rs` — the 3D Alt+Tab carousel.
- `display.rs` — the `Display` trait (firmware framebuffer, virtio-gpu); 64-bit pixels are
  dithered down to the scan-out format.
- `wallpaper.rs` — loads wallpaper images (16-bit PNG), builds the blurred "mica" backdrop
  that glass panels sample.

Frames are composed from damage rectangles at up to 60 Hz and only while something changes.
Apps double-buffer privately (`libs/ui`), so the compositor never shows half-drawn frames.

## Libraries

| Crate | Role |
|---|---|
| `abi` | syscall numbers, structs, window flags, events, key codes, config keys |
| `rt` | app runtime: entry macro, heap, threads, files, windows, sockets, audio, settings |
| `ui` | `Window`, `App::run` event loop, widgets (buttons, text boxes, lists, menus, sliders…), dialogs, theme |
| `gfx` | 64-bit `Canvas`, SIMD blending, glass, shadows, SDF shapes, icon registry, wallpapers, `g3d` |
| `text` | font fallback (Noto Sans / Thai / Mono), Thai shaping, dictionary word-break |
| `image` | PNG (8 / 16-bit, interlaced) and BMP decoders, PNG encoders |
| `fat` | FAT filesystem |
| `ext4` | ext4 filesystem with jbd2 journal (host tests run mkfs.ext4 / e2fsck / debugfs) |
| `tls` | TLS 1.3 / 1.2 client: rustls with a pure-Rust (RustCrypto) crypto provider, Mozilla roots from `webpki-roots` |

### HTTPS

`libs/tls` is OS-independent (`no_std` + `alloc`): the caller passes random bytes and the wall
clock (`tls::Platform`) and a byte stream (`tls::Transport`). `rt::net::tls_connect` runs it
over a kernel TCP socket and `rt::http::get` adds HTTP/1.1 (redirects, including http → https,
`Content-Length`, chunked, gzip). Certificates are always verified: the chain must end at a
trusted root, the leaf must match the host name or IP address, and every certificate must be
valid at the current time (`rt::time`). The trusted roots are Mozilla's set plus every `*.pem`
/ `*.crt` file in `/sys/certs` and `/home/certs` (to trust a private CA, copy its certificate
there). Supported: TLS 1.3 (AES-GCM, ChaCha20-Poly1305), TLS 1.2 ECDHE-ECDSA / ECDHE-RSA with
the same ciphers, X25519 / P-256 / P-384, ECDSA, Ed25519, RSA PKCS#1 and PSS signatures.

### Colour

`Px = u64` laid out as `0xAAAA_RRRR_GGGG_BBBB` with straight alpha. All compositing is done in
16 bits per channel; only the final step to the display reduces depth, using ordered 4×4
Bayer dithering. Screenshots are written as 16-bit-per-channel PNG.

### Icons and wallpapers

Static artwork is stored as images, not drawn by code: icons are designed as SVG
(`art/icons`), rendered by `tools/icons/gen.py` to `assets/icons/<name>-<size>.png`, and
blitted from a cache (`gfx::icons`). Wallpapers are rendered offline by
`cargo run --release -p gfx --example wallpapers` into `assets/wallpapers/*.png` (16-bit).

### Thai text

`text/thai.rs` selects the right Noto Sans Thai glyph variants (narrow / small / low forms
of vowels and tone marks), decomposes SARA AM, and positions combining marks;
`text/wordbreak.rs` does dictionary-based maximal matching for line breaking.

## Security

W^X on all mappings, NX stacks and heap, SMEP / SMAP (x86) or PXN / UXN / PAN (ARM), guard
pages under kernel stacks, user pointers only through checked copies, per-process address
spaces with ASIDs on ARM.

## Testing

- Host unit tests: `cargo test -p abi -p gfx -p text -p image -p fat -p ext4` (the ext4 tests
  need e2fsprogs: they format images with mkfs.ext4, change them through the crate, require
  `e2fsck -fn` to be clean and compare contents with `debugfs cat`; journal replay is tested
  against logs written by debugfs and by a simulated crash, cross-checked with e2fsck).
- `cargo gom test --arch all`: boots QEMU headless, waits for the serial markers
  (`Ochre boot OK`, `desktop: ready`, `selftest: PASS`, plus `OCHRE_TEST_MARKERS`), takes a
  screenshot through QMP and fails on a kernel panic or blank screen.
- `apps/selftest` checks preemption, NX, bad pointers, W^X, FPU isolation, threads, futexes
  and (if a sound device exists) audio output.
- `selftest stress [seconds]` runs 8 worker threads (heap churn with verification, mmap, futex
  contention, FP, file I/O) while spawning and killing child processes; `tests/stress-*.txt`
  start it from the Terminal and CI requires `stress: PASS`.
- HTTPS: `tests/tls/make-certs.sh <dir>` creates a test CA and good / expired / wrong-name /
  self-signed server certificates, `tests/tls/server.py` serves them on 127.0.0.1 (TLS 1.2 only,
  1.3 only or both); copy `ca.pem` to `/home/certs` on the data disk (`cargo gom put`) and run
  `tests/tls-terminal.txt` / `tests/tls-browser.txt` (see the comments in those scripts).
- Scripted UI tests (`OCHRE_TEST_SCRIPT`) drive the mouse and keyboard through QMP and take
  screenshots; CI runs the smoke test on both architectures (`.github/workflows/ci.yml`).
