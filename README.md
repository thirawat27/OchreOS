# Ochre OS

A desktop operating system written in Rust: a monolithic kernel with its own
compositing window server, 16-bit-per-channel colour, Thai-first text, a set of native
apps, and drivers for PC hardware. It runs on **x86_64** and **AArch64**.

![Desktop](docs/screenshots/desktop.jpg)

| | |
|---|---|
| ![Windows](docs/screenshots/windows.jpg) | ![Window switcher](docs/screenshots/switcher.jpg) |
| ![Start menu](docs/screenshots/launcher.jpg) | ![Quick settings](docs/screenshots/quick.jpg) |

> **Status:** a hobby OS under active development. Everything described here is
> tested in QEMU (x86_64 q35 + OVMF, AArch64 virt + AAVMF). It has not been tested on
> real hardware; see [Limitations](#limitations).

## What it has

- **Kernel**: SMP with per-CPU run queues and preemption, processes and threads,
  futexes, pipes, W^X everywhere, SMEP/SMAP (x86) and PAN/PXN/UXN (ARM), guard-paged
  kernel stacks, a crash in one app never takes the system down.
- **Window server** in the kernel: glass panels, shadows, light and dark themes, 3D
  window animations, an Alt+Tab carousel, dock magnification, edge snapping,
  notifications (toasts that open their app, a list in Quick Settings, Do Not Disturb),
  a lock screen (<kbd>Win</kbd>+<kbd>L</kbd>). Colour is 16 bits per channel end to end,
  dithered for 8-bit displays.
- **Thai**: Noto Sans Thai with correct mark placement, dictionary word break, the
  Kedmanee layout (<kbd>~</kbd> switches), Thai UI, Buddhist-era dates.
- **Other scripts**: Latin, Greek, Cyrillic and Vietnamese (Noto Sans), Chinese,
  Japanese and Korean (Noto Sans CJK), drawn by the system's own glyph rasterizer.
- **Storage**: `/home` on **ext4** (extents, metadata checksums, jbd2 journal replayed
  after a crash), USB sticks on **FAT32** or ext4, a read-only system image, RAM `/tmp`.
  Damaged volumes are checked and repaired at mount.
- **Network**: DHCP, DNS, TCP, UDP, ping, NTP, IPv6 (SLAAC), and **HTTPS** (TLS 1.3 / 1.2
  with certificate verification).
- **Drivers**: virtio (block, GPU, net, input, sound, entropy), AHCI, NVMe, parallel ATA (IDE),
  SD card readers (SDHCI),
  xHCI USB (keyboard, mouse, tablet, storage, network adapters and phone tethering
  through CDC-ECM / RNDIS, nested hubs, hot-plug), e1000, Realtek
  RTL8139 and RTL8168, Bochs/QEMU VGA mode setting, Intel HDA, AC'97, PS/2, VirtualBox
  guest integration (mouse, display size).
- **C programs**: a C library written from the C standard and POSIX (`stdio`,
  `stdlib`, `string`, `math`, `time`, `setjmp`, `signal`, files, directories,
  `posix_spawn`, ...); C programs build with clang (`cargo gom cc`). See
  [docs/C.md](docs/C.md).
- **Self-repair**: a Repair & Recovery app (disk check and repair, system file
  verification, settings reset, crash reports) and a recovery boot entry.

## Apps

| App | |
|---|---|
| Files | folders, search, copy / cut / paste, rename, delete, USB drives |
| Notepad | menus, undo / redo, find, zoom, Thai-aware word wrap |
| Terminal | shell (`help` lists the commands; `sudo`, `passwd`, `chmod`, `chown`, `ls -l` for users and permissions); a program typed by name runs in the foreground with live output and input (<kbd>Ctrl</kbd>+<kbd>D</kbd> ends input, <kbd>Ctrl</kbd>+<kbd>C</kbd> stops it), `http get` speaks HTTPS |
| Browser | HTML, CSS, images and JavaScript over HTTP and HTTPS; tabs, pages that load in the background (Stop, progress), select and copy text, find in page, zoom, back / forward, history, bookmarks, suggestions while typing an address, downloads to /home/Downloads |
| Photos, Paint, Music | PNG/BMP viewer, paint with PNG save, WAV player |
| Settings, Task Manager | appearance, display, sound, network, time, language; per-process CPU and memory |
| Calculator, Mines, Snake, 3D Studio | |
| Screenshot | <kbd>PrintScreen</kbd> saves a 16-bit PNG to `/home/Pictures` |
| Repair & Recovery | see above |
| Clock, Calendar | time and date (Buddhist era in Thai), world clocks, alarm, stopwatch, timer; month view with events |
| Archives | zip, tar, tar.gz: list, extract into a new folder, pack a folder |
| Disks, System Log | disks and volumes with a check; the kernel log and crash reports with a filter |
| Characters, Help | every character of a Unicode block, copy one; help pages with search (English and Thai) |
| App Store, `pkg` | install, update and remove apps from signed repositories (the one built into the system, or `http://` / `https://` sources); fifteen apps come from it: 2048, Falling Blocks, Reversi, Memory, Sudoku, Chess (games), To-do, Markdown Reader (office), Focus Timer, Password Maker, Unit Converter (utilities), Colour Picker (graphics), Hex Viewer (development), Maths Practice, Typing Practice (education) |
| Chess | Thai chess (makruk) and international chess: against the computer (three levels), two players, or computer against computer |

Keys: <kbd>Win</kbd> Start (type to search, arrow keys choose, <kbd>Enter</kbd> opens) ·
<kbd>Win</kbd>+<kbd>L</kbd> lock · <kbd>Alt</kbd>+<kbd>Tab</kbd> switcher ·
<kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Del</kbd> Task Manager · <kbd>Win</kbd>+<kbd>↑</kbd>
maximise · <kbd>~</kbd> Thai / English.

Start and the desktop: the app grid scrolls (wheel, scroll bar); a right click on an app
pins it to the desktop, a right click on a desktop icon removes it.

Mouse: windows resize from every edge and corner, and the pointer changes to show what
a press will do (resize, text, link). A right click opens a menu almost everywhere: the
desktop, text fields (cut, copy, paste, select all), Notepad, the Terminal, Files, the
Browser, Photos, and a window's title bar (minimise, maximise, always on top, close). A
double click selects a word (Thai words by the dictionary), a triple click a line. A
middle click on a title bar sends the window to the back; on a dock icon it opens another
window of the app. Icon buttons show a tooltip when the pointer rests on them.

## Build and run

Rust is installed by `rustup` from `rust-toolchain.toml` (stable 1.100.0 with the
bare-metal targets). Everything else is driven by `cargo gom`.

### Linux

```sh
sudo apt-get install qemu-system-x86 qemu-system-arm ovmf qemu-efi-aarch64 \
                     xorriso mtools dosfstools e2fsprogs clang lld python3-cryptography
cargo gom run --arch x86_64        # build, then start QEMU with a window
```

### Windows

Cargo and QEMU run natively; the Linux disk-image tools run inside WSL.

1. Install [QEMU for Windows](https://qemu.weilnetz.de/) (the default folder
   `C:\Program Files\qemu` is found automatically; otherwise set `OCHRE_QEMU_DIR`).
2. Install WSL with Debian or Ubuntu, and in it the image tools:

   ```powershell
   wsl -e sudo apt-get install -y mtools dosfstools xorriso e2fsprogs gcc clang lld
   ```

3. For the TLS tests: `python -m pip install cryptography`.

```powershell
cargo gom run --arch aarch64
```

### Commands

```sh
cargo gom build  --arch all              # kernel + apps + initrd + boot images
cargo gom run    --arch x86_64 --smp 4 --mem 1G
cargo gom test   --arch all              # one headless boot test
cargo gom suite  --arch all              # the whole test suite (see docs/TESTING.md)
cargo gom lint                           # rustfmt and kernel clippy, as CI checks them
cargo gom debug  --arch x86_64           # QEMU waits for GDB on :1234
cargo gom disk   --arch x86_64 --force   # recreate the ext4 /home disk
cargo gom put    --arch x86_64 a.txt /Documents/   # copy files into /home
cargo gom cat    --arch x86_64 /Documents/a.txt
cargo gom image  --board rpi4            # Raspberry Pi 4 SD image (experimental)
cargo gom new-app hello                  # scaffold an app
cargo gom cc     --arch x86_64 hello.c   # compile a C program (docs/C.md)
```

Options for `run` / `test`: `--gpu std|virtio`, `--disk virtio|ahci|nvme|ide`,
`--net none` or cards joined by `+` (`e1000`, `virtio`, `rtl8139`, `usb`; e.g. `--net usb`), `--audio hda|ac97|virtio|none`, `--headless`, `--timeout <s>`. Environment variables such as
`OCHRE_USB_HID=1`, `OCHRE_ACCEL=auto|kvm|whpx|hvf|tcg` and the boot-test variables are listed in
`gom/src/main.rs`.

Hardware acceleration is used by default when the guest has the host's
architecture: KVM on Linux (if `/dev/kvm` can be opened) and HVF on macOS, falling
back to software emulation (TCG) when the accelerator cannot start. Windows uses TCG:
QEMU's Windows Hypervisor Platform accelerator stops inside the UEFI firmware
("WHPX: Failed to emulate MMIO access") before the system loads; `OCHRE_ACCEL=kvm` (or `whpx`, `hvf`) names one and `OCHRE_ACCEL=tcg`
forces emulation (the CI suite uses it so results do not depend on the runner). CI
boots the system under KVM on every push. Task Manager's Performance tab shows the display's frames per second and time per
frame.

### Boot menu

Press a key within 2 seconds of the bootloader starting: *verbose boot* (kernel log
instead of the splash), *safe mode* (one CPU), *recovery* (Repair & Recovery instead of
the desktop) or *Install Ochre OS on a disk*.

### Installing

The *Install* entry starts the installer instead of the desktop. It lists the disks
(the one the system started from, disks in use and disks under 258 MiB cannot be
chosen), asks before erasing the chosen one, and then writes a GUID partition table
with a 128 MiB EFI system partition (Limine, the kernel and the system image) and
an ext4 `/home` on the rest. The installed disk starts with **UEFI** firmware (not
legacy BIOS). Cancel or <kbd>Esc</kbd> goes on to the live desktop without touching any
disk. From a terminal as root: `installer --list`, `installer --install <disk> --yes`.

Try it in QEMU: `cargo gom suite --only install` installs on a blank disk and then
starts that disk on its own.

### Real hardware

`cargo gom build --arch x86_64` produces `build/ochre-x86_64.iso`, a hybrid BIOS/UEFI
image that can be written to a USB stick. Use a spare machine and back up your data:
this has not been tried on real PCs.

## Writing an app

```sh
cargo gom new-app hello
cargo gom build --arch aarch64     # packs every crate under apps/ into /sys/apps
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

To install an app on a running system, copy its ELF into `/home/apps` (for example from
a USB stick with Files); the Start menu picks it up within a few seconds.

To offer an app through the App Store instead, add to its Cargo.toml:

```toml
[package.metadata.ochre]
store = true
version = "1.0.0"
title = "Hello"
title-th = "สวัสดี"
summary = "Says hello"
category = "utilities"   # games, utilities, education, graphics, office, development, other
```

The build then packs it as `hello-1.0.0-<arch>.opk` into the repository it ships in
`/sys/pkg/repo` (and leaves `build/repo-<arch>/` to serve over HTTP) instead of `/sys/apps`.
Packages and indexes: `libs/pkg`. The index is signed with Ed25519; the key is
`build/pkg-signing.seed` (made on the first build; `OCHRE_PKG_KEY=<file>` uses another),
and the system trusts the public keys in `/sys/pkg/keys`. On the device:
`pkg list | install NAME | remove NAME | upgrade | source add URL`.

Programs can also use Rust's standard library: put a crate in `stdapps/` (an ordinary
`fn main` with `std::fs`, `std::collections`, `println!`, ...); `cargo gom build` builds
it for `<arch>-unknown-ochre`, Ochre's own platform in std (`libs/std-ochre`): files,
threads and locks, channels, thread-locals, environment variables, child processes and
TCP connections (`std::net::TcpStream`) work; listening sockets and UDP do not yet.

Programs can also be written in C: `cargo gom cc --arch x86_64 hello.c` builds one
against Ochre's C library, and folders under `capps/` are built into the system image.
What the library has and where it differs from other systems (programs start with
`posix_spawn`, there is no `fork`): [docs/C.md](docs/C.md).

## Testing

`cargo gom suite --arch all` runs the host unit tests and 21 boot cases (20 on
x86_64, all 21 on AArch64): boot and self-test (including system-call edge cases), stress, file
persistence across reboot, power cut during writes, repair of damaged ext4 and FAT
volumes, USB storage and hubs, HTTP, HTTPS with bad certificates, a hostile HTTP
server, app crashes, recovery and safe-mode boots, alternative disks and an RPi4-like
ARM machine. See [docs/TESTING.md](docs/TESTING.md).

## Repository layout

```
kernel/       kernel: arch, memory, scheduler, VFS, drivers, network, audio, window server
libs/         abi, rt, ui, gfx, text, image, fat, ext4, gpt, aml, tls, sha256,
              libc (the C library) and cmath (its mathematics)
capps/        programs written in C
apps/         the programs
gom/          the build / run / test tool (cargo gom)
tools/        hostcmd (Linux tools natively or through WSL), icon and boot-art generators
tests/        boot test cases and their fixtures
assets/       fonts, dictionary, translations, icons, wallpapers, sounds
third_party/  Limine
docs/         architecture, testing, screenshots
```

How it fits together: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Limitations

- Tested in QEMU only; real PCs, their ACPI tables and device quirks are untested.
- Raspberry Pi 4: boots in a QEMU machine shaped like it; no drivers for its USB,
  Ethernet or SD card.
- No Wi-Fi or Bluetooth. IPv6: one SLAAC prefix, no DHCPv6.
- The ext4 repair handles common damage but not everything `e2fsck` does; inline-data,
  quota, bigalloc and encrypted volumes are mounted read-only.
- HTTPS: no revocation checks, session resumption or client certificates.
- A single-user system: processes are isolated from each other's memory, but any
  program may end another, change settings or shut down.
- Only programs built for Ochre run (Rust with `rt`, or C with Ochre's C library);
  the C library has no threads, sockets or wide characters yet, and Rust programs
  cannot use `std` yet.

## Licence

MIT (see [LICENSE](LICENSE)). Third-party parts keep their own licences: Limine
(BSD-2-Clause), Noto fonts (SIL OFL), the Thai word list from hunspell-th (LGPL,
`assets/dict/COPYING`), Rust crates under their licences (Mozilla's root list via
`webpki-roots`, CDLA-Permissive-2.0).

