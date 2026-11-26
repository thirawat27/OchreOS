# Ochre OS

**A modern desktop operating system written in Rust** — a monolithic kernel with its own
glass-style window server, 64-bit-per-pixel colour pipeline, Thai-first text rendering,
a set of native apps, and drivers for real PC hardware. Runs on **x86_64** and **AArch64**.

![Desktop](docs/screenshots/desktop.jpg)

| | |
|---|---|
| ![Windows](docs/screenshots/windows.jpg) | ![Window switcher](docs/screenshots/switcher.jpg) |
| ![Start menu](docs/screenshots/launcher.jpg) | ![Quick settings](docs/screenshots/quick.jpg) |
| ![3D Studio](docs/screenshots/3d.jpg) | |

> Status: an actively developed hobby OS. Everything below is verified in **QEMU**
> (x86_64 q35 + OVMF, AArch64 virt + AAVMF). Real-hardware testing is still to come;
> see [Status and limitations](#status-and-limitations).

## Highlights

- **64-bit colour everywhere** — `0xAAAA_RRRR_GGGG_BBBB` (16 bits per channel) from wallpapers
  to app buffers to screenshots (16-bit PNG). Blending uses SSE2 / NEON; output to 8-bit
  displays is dithered, so gradients don't band.
- **Glass UI** — frosted, blurred panels, floating dock and tray, soft shadows, light/dark
  themes with accent colours, window animations rendered as perspective 3D cards, a
  cover-flow **Alt+Tab** switcher, macOS-style dock magnification, edge snapping.
- **Thai done properly** — Noto Sans Thai with correct vowel / tone-mark placement, dictionary
  word-break (51 k words) for wrapping, Kedmanee keyboard (toggle with <kbd>~</kbd>), full
  Thai UI translation, Buddhist-era dates.
- **Apps are separate processes** talking to the kernel through a small syscall ABI
  (`libs/abi`), with a `no_std` runtime (`libs/rt`) and UI toolkit (`libs/ui`).
- **Real drivers**: virtio (blk, gpu, net, input, sound), AHCI, NVMe, xHCI USB (keyboard,
  mouse, tablet, mass storage, USB 2/3 hubs incl. nested hubs, hot-plug), e1000, Intel HDA,
  PS/2, PCI/ECAM + MSI/MSI-X.
- **Networking** with smoltcp: DHCP, DNS, TCP, UDP, ICMP ping, SNTP, **IPv6** (link-local,
  SLAAC, `ping6`, dual-stack connect) and **HTTPS** (TLS 1.3 / 1.2 with certificate checks).
- **Repairs itself**: FAT volumes left dirty by a crash are checked and repaired at mount, the
  ext4 journal is replayed, a **Repair & Recovery** app checks disks, verifies system files
  against a SHA-256 manifest, resets settings and keeps crash reports, and a *recovery* boot
  entry starts it instead of the desktop.
- **ext4** persistent home (`/home`: extents, metadata checksums, jbd2 journal replayed after a
  crash), FAT32 USB sticks on `/usb`, read-only initrd on `/sys`, RAM-backed `/tmp`.
- **Runs static Linux programs** (musl / glibc C, Rust std, busybox) through a Linux syscall
  personality: type their name in the Terminal; output is live and typed lines go to stdin.
  Try `tests/linux/build.sh` to put test programs on the data disk.
- **Runs simple Windows programs**: `winrun` loads 64-bit console `.exe` files (and their
  message boxes) on x86_64; see [Windows programs](#windows-programs-winrun).
- **SMP** with per-core run queues, preemption, work stealing, futexes and threads.
- **Security**: NX / W^X, SMEP + SMAP (x86), PAN + PXN/UXN (ARM), guard-paged kernel stacks.
- **Stable Rust 1.100** only (pinned in `rust-toolchain.toml`).

## Apps

| App | What it does |
|---|---|
| **Files** | Folders, sidebar, breadcrumbs, search, copy / cut / paste, rename, delete, USB drives |
| **Notepad** | Menus, undo / redo, find, zoom, word wrap (Thai-aware), status bar |
| **Terminal** | Shell with `help ps kill run ls cat mem uptime echo clear dmesg ip ping http theme lang tz res …` (`http get` speaks HTTPS) |
| **Browser** | Text-mode HTML browser over HTTP and HTTPS (TLS 1.3 / 1.2, verified certificates, lock in the address bar), links, history |
| **Photos** | PNG / BMP viewer with zoom, pan, next / previous |
| **Paint** | Pencil, brush, shapes, fill, picker, 16 colours, undo, PNG save |
| **Music** | WAV player (8/16/24/32-bit, any rate) with level meter |
| **Settings** | Appearance, wallpaper, display, sound, network, time zone, language, mouse, about |
| **Task Manager** | Per-process CPU / memory, End task, per-core graphs |
| **Calculator**, **Mines**, **Snake** | |
| **Screenshot** | <kbd>PrintScreen</kbd> → 16-bit PNG in `/home/Pictures`, with a toast |
| **3D Studio** | Software 3D renderer (z-buffer, Blinn-Phong): torus knot, planet, cubes |
| **Repair & Recovery** | Startup repair report, check / repair disks, verify system files, reset settings, crash reports |
| **winrun** | Runs simple 64-bit Windows console programs (`.exe`) in a console window, and their message boxes; see below |
| **DOOM** | [doomgeneric](https://github.com/ozkl/doomgeneric) port with its own small libc, sound effects and a friendly "WAD not found" screen (you supply the WAD, see below) |

Keyboard: <kbd>Win</kbd> Start · <kbd>Alt</kbd>+<kbd>Tab</kbd> switcher · <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Del</kbd>
Task Manager · <kbd>Win</kbd>+<kbd>↑</kbd> maximise · <kbd>~</kbd> Thai / English · <kbd>PrintScreen</kbd> screenshot.

## Build and run

### Requirements (Linux host)

```sh
# Debian / Ubuntu
sudo apt-get install qemu-system-x86 qemu-system-arm qemu-utils ovmf qemu-efi-aarch64 \
                     xorriso mtools dosfstools e2fsprogs clang lld
```

Rust is installed by `rustup` from `rust-toolchain.toml` (stable 1.100.0 plus the
`x86_64-unknown-none`, `aarch64-unknown-none(-softfloat)` and `x86_64-unknown-linux-musl` targets).

### Commands

```sh
cargo gom build  --arch x86_64      # kernel + apps + initrd + bootable image
cargo gom run    --arch aarch64     # build and start QEMU
cargo gom run    --arch x86_64 --smp 4 --mem 1G
cargo gom test   --arch all         # headless smoke tests (serial markers + screenshot)
cargo gom debug  --arch x86_64      # QEMU with a GDB stub on :1234, CPU halted
cargo gom image  --arch x86_64      # only rebuild the boot image
cargo gom disk   --arch x86_64 --force   # recreate the ext4 /home data disk (mkfs.ext4)
cargo gom put    --arch x86_64 a.txt /Documents/   # copy host files into /home (debugfs)
cargo gom cat    --arch x86_64 /Documents/a.txt    # print a file from /home
cargo gom new-app hello             # scaffold a new app (see SDK below)
```

Useful options for `run` / `test`:

| Option | Meaning |
|---|---|
| `--gpu std\|virtio` | Display device (virtio-gpu is the default on AArch64) |
| `--disk virtio\|ahci\|nvme` | Bus of the `/home` data disk |
| `--net e1000\|virtio` | Network card |
| `--headless` | No window (CI) |
| `OCHRE_USB_HID=1` | Attach a USB keyboard and tablet through xHCI |
| `OCHRE_AUDIO_DEV=hda\|virtio\|none` | Pick the emulated sound card |
| `OCHRE_AUDIO_WAV=path.wav` | Record the sound output to a file |
| `OCHRE_TEST_MARKERS="a,b"` | Extra serial markers `test` must see before the script starts |
| `OCHRE_TEST_MARKERS_AFTER="a"` | Markers that must appear after the script ran |
| `OCHRE_BOOT_SHOTS="800,wm: desktop is up@200"` | Screenshots during boot (`build/boot-<n>.ppm`): at a time in ms, or a delay after a serial log line |
| `OCHRE_TEST_SCRIPT=file` | Scripted UI input (`move`, `click`, `type`, `key`, `shot`, `sleep`, `qmp`) |

QEMU without KVM is slow (software emulation); the 3D app especially. With KVM on an x86 host
everything is much faster.

### DOOM

DOOM is GPL-2.0 and is built as a separate program; no game data is shipped. Put a WAD
(`doom1.wad`, `freedoom1.wad`, `doom.wad`, …) in `/home/Games` (or `/home`, `/usb`), or run
`OCHRE_DOOM_WAD=/path/to/doom1.wad cargo gom disk --force` to copy one onto the data disk.
On Debian / Ubuntu, `sudo apt-get install doom-wad-shareware` (or `freedoom`) provides one that
`gom` picks up automatically.

### Boot

The boot is quiet: the firmware logo, then the Ochre splash with a spinner, then the desktop
fades in. **Press any key within 2 seconds of the bootloader starting** to open the boot menu:
*verbose boot* (shows the kernel log instead of the splash) and *safe mode* (one CPU).
Shutting down or restarting shows the same screen with a status line. The artwork is
`assets/boot/{splash,menu}.png`, made by `tools/boot/gen_splash.py`.

### Windows programs (winrun)

`winrun <program.exe> [args]` (or double-clicking an `.exe` in Files) runs 64-bit (x86-64)
Windows console programs on the x86_64 build. It maps the PE32+ image itself, relocates it,
and links its imports against small kernel32 / msvcrt (and Universal CRT) / user32 shims
written in Rust (`apps/winrun/src/win`). Sections get W^X permissions with `mprotect`;
`gs:`-relative TEB reads in the program's code are redirected to an emulated TEB. The
program's output appears in a console window (colours, input line for `ReadFile` / `fgets` /
`_getch`) that stays open after the program exits and shows the exit code;
`MessageBoxA/W` become Ochre dialogs. Paths map `C:\` to `/` and `D:\` to `/usb`.

What works: C programs built with MinGW-w64 against msvcrt (printf family incl. floats,
scanf, stdio files, malloc, qsort, time, math, command line and environment,
`CreateFile`/`ReadFile`/`WriteFile`/`FindFirstFile`, heaps, `VirtualAlloc`, threads,
events, critical sections, TLS, console API). Imports without a shim resolve to a stub
that logs `DLL!name` and returns 0, so programs fail gracefully.
Not supported: windows and GDI (anything beyond message boxes), COM, .NET, DirectX,
C++ exceptions and SEH (no unwinder), 32-bit x86 and ARM programs, programs without a
relocation table. On AArch64, winrun explains that Windows programs need an x86-64 PC.

Test programs: `tests/win/*.c`, built with `sh tests/win/build.sh --install`
(`apt install gcc-mingw-w64-x86-64 e2fsprogs`; copies them with `cargo gom put` to `/home/win` on the x86_64 data
disk; `DISK=build/home-aarch64.img` for the AArch64 disk), checked by `tests/win-*-x86_64.txt`
and `tests/win-files-aarch64.txt` (double-click in Files shows the x86-64 explanation).

### Real hardware

`cargo gom image --arch x86_64` produces a hybrid BIOS/UEFI ISO (Limine). Write it to a USB
stick with `dd` and boot an x86-64 PC with UEFI. **Back up your data and use a spare
machine** — this is a young OS.

**Raspberry Pi 4** (experimental, untested on a real board): `cargo gom image --board rpi4`
writes `build/ochre-rpi4.img` (FAT32 boot partition with Limine, kernel and initrd) and a
`README-RPI4.txt` explaining how to add the [pftf/RPi4 UEFI firmware](https://github.com/pftf/RPi4/releases)
(not included). The kernel boots from ACPI or a device tree, supports the GIC-400 (GICv2),
PL011 console and PSCI over `smc`; it is exercised in QEMU with `cargo gom test --board rpi4`
and the `OCHRE_GIC=2` / `OCHRE_ACPI=off` switches. The Pi's USB 3 controller, Ethernet and SD
card have no drivers yet, so there is no persistent `/home` there.

## Writing an app (SDK)

```sh
cargo gom new-app hello
cargo gom build --arch aarch64
```

An app is a `no_std` crate using `rt` (runtime), `ui` (widgets) and `gfx` (drawing):

```rust
#![no_std]
#![no_main]
extern crate alloc;
rt::entry!(main);

fn main() -> i32 {
    let mut win = ui::Window::new("Hello", 360, 220);
    ui::App::run(&mut win, |win, _e| {
        let t = win.theme;
        win.clear();
        let mut c = win.canvas();
        ui::text(&mut c, 24, 24, "Hello, Ochre!", t.text);
        true
    })
}
```

`cargo gom build` packs every crate under `apps/` into `/sys/apps`. To install an app on a
running system instead, put its ELF on a USB stick and copy it into `/home/apps` (with Files, or
`cp /usb/hello /home/apps/hello` in the Terminal); the Start menu rescans that folder within a
couple of seconds:

```sh
# the ELF: target/aarch64-unknown-none/release/hello (or x86_64-unknown-linux-musl/release/hello)
truncate -s 64M build/usb-aarch64.img && mkfs.fat -F 32 -n OCHREUSB build/usb-aarch64.img
mcopy -i build/usb-aarch64.img target/aarch64-unknown-none/release/hello ::/hello
cargo gom run --arch aarch64        # build/usb-<arch>.img is attached as a USB stick
```

## Repository layout

```
kernel/        Kernel: arch (x86_64, aarch64), mm, sched, VFS, window server (wm/), drivers, net, audio
libs/abi       Syscall numbers and structs shared by kernel and apps
libs/rt        App runtime: syscalls, heap, threads, files, windows, sockets, audio
libs/ui        Widgets, dialogs, theming
libs/gfx       64-bit canvas, blending, glass, icons, 3D (g3d), wallpapers
libs/text      Font rendering, Thai shaping and word break
libs/image     PNG (8/16-bit) and BMP codecs
libs/fat       FAT12/16/32 with long file names
libs/ext4      ext4 (extents, metadata_csum, htree, jbd2 journal), host-tested against e2fsprogs
apps/          The applications
assets/        Fonts, dictionary, translations, icons (PNG), wallpapers (16-bit PNG), sounds
art/icons      SVG sources of the icons (tools/icons/gen.py renders them)
third_party/   Limine bootloader (and other vendored code with its own licence)
gom/           Build tool: `cargo gom` (images, QEMU, tests, new apps)
tests/         Scripted UI acceptance tests (OCHRE_TEST_SCRIPT)
docs/          Architecture notes and screenshots
```

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for how it fits together.

## Acceptance tests

Each milestone of the design plan has a check that boots QEMU and drives the UI through QMP
(scripts in `tests/`, run with `OCHRE_TEST_SCRIPT=tests/<file> cargo gom test --arch aarch64`).
Results on QEMU (AArch64 unless noted):

| Milestone | Check | Result |
|---|---|---|
| M0–M6 | boots, self-test (preemption, NX, bad pointers, W^X, FPU, threads), desktop, apps, clipboard | ✓ x86_64 + AArch64 (CI smoke test) |
| M7 | `ps` shows apps on all 4 cores; stress test (8 threads, mmap, futexes, 2 children/s spawned and killed) | ✓ 25 s on both archs (CI); 10 min run below |
| M8 | Notepad → Save → reboot → `cat` shows the file; on the host `debugfs` reads it from the ext4 disk image and `e2fsck -fn` is clean | ✓ `m8-notepad-save.txt` + `m8-after-reboot.txt` (keyboard-only for x86_64: `m8-*-kbd.txt`) |
| M9 | PrintScreen → `/home/Pictures/Screenshot ….png` (16-bit RGB, opens on Linux), toast opens it in Photos | ✓ `m9-screenshot.txt` |
| M10 | USB keyboard, tablet and flash drive on `qemu-xhci`, hot-plug | ✓ both archs (`OCHRE_USB_HID=1`) |
| M11 | `cargo gom new-app hello`, ELF on a USB stick → `cp` to `/home/apps` → appears in Start, runs | ✓ `m11-install-from-usb.txt` |
| M12 | Typing ปี่ ฝ้าย น้ำ กตัญญู ผู้ใหญ่ ปฏิบัติ with the Kedmanee layout in Notepad: no stacked marks; UI switches to Thai | ✓ `thai-kedmanee.txt` |
| M13 | DHCP, `ping`, `http get` | ✓ against QEMU's host (10.0.2.2); the internet is not reachable from the test sandbox |
| M14 | WAV / game sound (440 Hz capture), virtio-gpu 1280×800, shutdown / restart, settings survive reboot | ✓ (no KVM here, so frame rates were not measured) |
| M15 | Browser opens a page and follows a link | ✓ `m15-browser-link.txt` with a local `python3 -m http.server` |
| HTTPS | Terminal `http get https://…` and Browser against local TLS 1.2-only and 1.3-only servers; untrusted, expired and wrong-name certificates are refused | ✓ `tls-terminal.txt`, `tls-browser.txt` with `tests/tls/` (both archs) |
| M16 | DOOM shareware: title, demo, new game, firing, automap, sound effects | ✓ both archs |

## Status and limitations

Verified in QEMU on both architectures: boot, SMP, preemption, W^X / SMEP / SMAP, ext4
persistence (settings survive a reboot, `e2fsck -fn` clean afterwards), USB HID and storage with hot-plug, networking
(DHCP, ping, HTTP against a local server), audio (clean 440 Hz capture), virtio-gpu with
hardware cursor and run-time resolution change, all apps, DOOM (shareware WAD).

Not done or not verified yet:

- Real hardware (xHCI, HDA and AHCI quirks, ACPI on arbitrary PCs) — QEMU only so far.
- Raspberry Pi 4 is only exercised in QEMU (no ECAM PCIe, USB, Ethernet or SD drivers for it yet).
- Wi-Fi and Bluetooth (QEMU cannot emulate them, so there is nothing to test against).
- IPv6: one SLAAC prefix, no DHCPv6, DNS over the IPv4 resolver only.
- Disk repair covers FAT only; ext4 relies on its journal (no ext4 fsck inside Ochre yet).
- Windows programs: x86_64 console programs and message boxes only (no GDI windows, COM,
  .NET, DirectX, C++ exceptions / SEH, 32-bit or ARM programs).
- HTTPS was tested against local servers only (no internet in the sandbox); no OCSP / CRL
  revocation checks, no session resumption, no client certificates.
- DNS / NTP against the real internet could not be tested from the development sandbox
  (they work against local servers).
- Audio, GPU and USB code paths were tested with QEMU's emulated devices only.
- Linux programs: static console programs only — no dynamic linking, `fork`/`exec`, signal
  handlers, sockets or GUI (see docs/ARCHITECTURE.md, "Linux compatibility").

## Licence

Ochre OS is released under the **MIT licence** (see [LICENSE](LICENSE)). Third-party
components keep their own licences: Limine (BSD-2-Clause, `third_party/limine`),
Noto fonts (SIL OFL, `assets/fonts`), the Thai word list derived from hunspell-th (LGPL,
`assets/dict/COPYING`), and Rust crates such as smoltcp, fontdue, ttf-parser,
miniz_oxide, rustls and the RustCrypto crates under their respective permissive licences
(Mozilla's root certificate list comes from `webpki-roots`, CDLA-Permissive-2.0). DOOM (when included) is GPL-2.0
and ships as a separate program.

---

## สรุปภาษาไทย

**Ochre OS** คือระบบปฏิบัติการเดสก์ท็อปสมัยใหม่ที่เขียนด้วย Rust ทั้งหมด ทำงานบน x86_64 และ
AArch64 มีหน้าตาแบบกระจกฝ้า (glassmorphism) พร้อมแถบ Dock ลอย ใช้สี 64 บิตทั้งระบบ
และรองรับภาษาไทยอย่างถูกต้อง ทั้งการวางสระ วรรณยุกต์ การตัดคำด้วยพจนานุกรม และแป้นพิมพ์เกษมณี
(กดปุ่ม <kbd>~</kbd> เพื่อสลับภาษา)

- **แอปในตัว**: ไฟล์ แผ่นจดบันทึก เทอร์มินัล เบราว์เซอร์ รูปภาพ วาดภาพ เพลง ตัวจัดการงาน
  ตั้งค่า เครื่องคิดเลข เกม 3D Studio และ DOOM
- **ไดรเวอร์**: virtio, AHCI, NVMe, USB (xHCI และ USB hub), เครือข่าย (e1000/virtio-net), เสียง (Intel HDA)
- **ระบบไฟล์**: `/home` เป็น ext4 (มี journal กู้คืนหลังเครื่องค้าง), แฟลชไดรฟ์และพาร์ทิชันบูตเป็น FAT32
- **อินเทอร์เน็ต**: HTTPS (TLS 1.3/1.2 ตรวจใบรับรอง) ใน Browser และ Terminal, IPv6
- **ซ่อมตัวเอง**: ซ่อมดิสก์ FAT อัตโนมัติตอนบูต, แอป Repair & Recovery, เมนูบูต Recovery, ตรวจไฟล์ระบบ, บันทึกตอนแอปล่ม
- **รันโปรแกรมของระบบอื่น**: โปรแกรม Linux แบบ static (x86_64 และ AArch64) และโปรแกรม console ของ Windows 64-bit (เฉพาะ x86_64)
- **เอฟเฟกต์**: หน้าต่างเปิด/ปิด/ย่อเป็นการ์ด 3D, สลับหน้าต่างด้วย Alt+Tab แบบ 3D, Dock ขยายตามเมาส์
- **ทดลองรัน**: `cargo gom run --arch aarch64` (ต้องมี QEMU, ดูหัวข้อ Build and run ด้านบน)
- **ทดสอบแล้ว (บน QEMU)**: ทุก milestone M0–M16 มีสคริปต์ทดสอบอัตโนมัติใน `tests/` เช่น
  พิมพ์ไทยด้วยแป้นเกษมณีใน Notepad, บันทึกไฟล์แล้วรีบูตไฟล์ยังอยู่, ติดตั้งแอปจาก USB,
  เบราว์เซอร์กดลิงก์ได้ และ stress test หลายคอร์ (ดูตาราง Acceptance tests ด้านบน)
- **ข้อจำกัด**: ยังไม่ได้ทดสอบบนเครื่องจริง, Raspberry Pi 4 ทดสอบได้เฉพาะใน QEMU,
  HTTPS ทดสอบกับเซิร์ฟเวอร์ในเครื่องเท่านั้น, ยังไม่มี Wi-Fi/Bluetooth,
  โปรแกรม Linux ยังไม่รองรับ dynamic link และ fork/exec, โปรแกรม Windows ยังไม่มีหน้าต่างกราฟิก
- **ทดสอบทั้งระบบ**: `tests/regress.sh` เตรียมทุกอย่างเองแล้วรันทุกชุดทดสอบบนทั้งสองสถาปัตยกรรม
- **เครื่องมือ build**: `cargo gom` (เช่น `cargo gom run --arch aarch64`)

ใบอนุญาต: MIT (ส่วนประกอบของผู้อื่นใช้ใบอนุญาตของตัวเอง)
