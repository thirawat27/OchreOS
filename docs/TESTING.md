# Testing Ochre OS

Two layers, both run by one command:

```sh
cargo gom suite --arch all
```

1. **Host tests**: `cargo test` of the crates that build on the host (`abi`, `gfx`,
   `text`, `image`, `fat`, `ext4`, `sha256`, `tls`, `hostcmd`, `gom`).
2. **Boot cases**: every file in `tests/cases/` boots Ochre headless in QEMU, drives
   it through QMP (keyboard, mouse, raw QMP commands), and checks the serial log, a
   screenshot and, after the guest stops, the disk images.

The two architectures run in parallel (each has its own disk images); a summary is
printed and written to `build/suite-report.txt`, and each case's serial log is kept as
`build/suite-<arch>-<case>.log`.

## Running

| | |
|---|---|
| `cargo gom suite --arch all` | everything |
| `cargo gom suite --arch aarch64 --only tls,http*` | some cases (names; `*` matches a prefix) |
| `cargo gom suite --arch all --skip host-unit-tests,stress` | leave some out |
| `cargo gom suite --list` | list the cases |
| `cargo gom suite --arch x86_64 --no-build` | reuse the images in `build/` |
| `cargo gom test --arch x86_64` | one plain boot test, configured with `OCHRE_*` variables |
| `cargo test -p fat -p ext4` | only the file-system tests |

### On Windows

Everything above works from PowerShell or any shell:

- Cargo builds the kernel and the apps natively.
- QEMU for Windows runs the guest (`C:\Program Files\qemu`, or `OCHRE_QEMU_DIR`); its
  bundled edk2 firmware is used. QMP runs over TCP on 127.0.0.1.
- The Linux tools (mtools, xorriso, mkfs.ext4, debugfs, e2fsck, fsck.fat, a C compiler
  for Limine's installer) run inside WSL through `tools/hostcmd`, which translates
  paths (`D:\OchreOS\build\x.img` → `/mnt/d/OchreOS/build/x.img`). The ext4 and FAT
  library tests use the same route, so they check against the real e2fsprogs and
  mtools on Windows too.
- The fixture servers are Python scripts run natively (the TLS one needs
  `cryptography`).

With `OCHRE_ACCEL=whpx` (Windows Hypervisor Platform) or `kvm` (Linux) x86_64 guests
can run faster; by default QEMU emulates the CPU in software, which is fast enough for
the whole suite.

## The boot cases

| Case | Kind | What it shows |
|---|---|---|
| `boot` | core | boots to the desktop; the self-test passes; `/home` mounts; IPv6 link-local |
| `edge-runtime` | edge | the system-call edge cases again while the desktop is running |
| `stress` | core | 25 s of 8 threads (heap, mmap, futexes, FP, files) plus children spawned and killed |
| `persist-reboot` | core | a file written in `/home` survives a clean reboot; `e2fsck` is clean |
| `power-cut` | incident | hard reset right after a write: synced data survives, ext4 stays consistent |
| `home-repair` | incident | `/home` with errors and a wrong block bitmap is repaired before mounting |
| `usb-stick` | core | a FAT32 stick on xHCI mounts on `/usb` and reads back |
| `usb-repair` | incident | a stick left dirty with a lost cluster is repaired at mount |
| `usb-hub` | core | keyboard, tablet and stick behind two nested hubs |
| `http` | core | plain, chunked, gzip and redirected HTTP; IPv6 SLAAC |
| `http-hostile` | security | a 2^64−1 chunk size and a broken status line give errors, not hangs or crashes |
| `tls` | security | TLS 1.3 and 1.2 succeed; expired, wrong-name and self-signed certificates are refused |
| `browser` | core | the Browser loads a page |
| `screenshot` | core | PrintScreen saves a PNG |
| `app-crash` | incident | an app writing through a null pointer is stopped with a crash report; the system goes on |
| `recovery-boot` | core | the recovery boot entry starts Repair & Recovery |
| `safe-mode` | core | the safe-mode entry runs on one CPU |
| `disk-nvme`, `disk-ahci` | compatibility | `/home` on NVMe and SATA; virtio-net; firmware framebuffer |
| `arm-gicv2-dt` | compatibility | AArch64 with GICv2 and a device tree (like a Raspberry Pi 4) |
| `audio-capture` | core | the self-test's tone reaches the sound card (recorded to a WAV file) |

### What the self-test covers

`apps/selftest` runs at every boot and prints `selftest: PASS` only if all of these hold:
two processes interleave (preemption); executing a data page, passing a kernel pointer,
writing through a null pointer and writing to code each kill only the offending process;
W+X mappings are refused; FPU state is per process; threads and futex mutexes;
`mprotect` RW→RX; `getrandom`; pipes as a child's standard I/O; audio plays in real time.

And the system-call edge cases (`apps/selftest/src/edge.rs`, also `selftest edge`):

| Check | Guards against |
|---|---|
| a path that is not UTF-8 gives `EINVAL` and the caller lives | treating bad text like a bad pointer and killing the app |
| a spawn argument list over 4 KiB gives `E2BIG` | silently cutting arguments |
| unmapping one page in the middle of an area keeps the others | `munmap` removing the whole area |
| touching the unmapped page faults | stale mappings |
| `munmap` / `mprotect` with a length near 2^64 give `EINVAL` and change nothing | address arithmetic overflow |
| `munmap` of nothing, misaligned or empty gives `EINVAL` | |
| a futex wait with a timeout near 2^64 ms waits and is woken | deadline overflow (an immediate time-out) |
| waiting for a process with a timeout near 2^64 ms waits until it ends | the same, in `WAIT` |
| a process cannot create unlimited timers | unbounded kernel memory per process |

## Writing a case

A case is a text file `tests/cases/<name>.test`:

```text
about: One line saying what the case shows
arch: all                               # all | x86_64 | aarch64
fixture: fresh-home, http               # set up before the boot
machine: usb-hid, disk=nvme             # QEMU devices and boot entry
markers: selftest: PASS | on /home      # serial text before the script starts
after: expect: ok /home/x.txt           # serial text after the script
forbidden: killed                       # serial text that must never appear
timeout: 300                            # seconds (default 120)
script:
key meta_l
type terminal
key ret
wait apps/terminal
type run selftest expect /home/x.txt hello
key ret
post:
e2fsck-clean
```

Markers are separated by ` | `. `${HOST_IP}` (10.0.2.2, the host as the guest sees it)
and the fixture variables (`${HTTP_PORT}`, `${TLS13_PORT}`, ...) are replaced
everywhere. A kernel panic, a blank screen, a missing marker, a failed script step or a
failed post check fails the case.

**Fixtures** (`gom/src/fixtures.rs`):

| Fixture | Effect | Variables |
|---|---|---|
| `fresh-home` | a new ext4 `/home` | |
| `http` | `tests/fixtures/http_server.py` on the host | `HTTP_PORT` |
| `tls` | `tests/fixtures/tls_server.py` (makes a test CA and certificates); the CA is copied to `/home/certs` | `TLS13_PORT`, `TLS12_PORT`, `EXPIRED_PORT`, `WRONGNAME_PORT`, `SELFSIGNED_PORT` |
| `usb-stick` | a FAT32 stick with `/hello.txt` (`hello-from-usb`) | |
| `usb-stick-dirty` | the same, damaged by `tests/fixtures/damage_fat.py` | |
| `home-errors` | `/home` with the error flag set and a data block freed in the bitmap | |

**Machine options**: `usb-hid`, `usb-hub`, `wav` (record sound), `gic2`, `acpi-off`,
`disk=virtio|ahci|nvme`, `net=e1000|virtio|none`, `gpu=std|virtio`, `smp=N`,
`audio=hda|virtio|none`, `boot=normal|verbose|safe|recovery`.

**Script steps** (`gom/src/qmp.rs`): `key a` / `key ctrl+s` (QEMU qcodes), `type text`,
`move x y`, `rel dx dy`, `screen w h`, `click`, `dclick`, `down`, `up`, `device id`,
`sleep ms`, `wait text` (30 s, fails the case if it never appears), `waitn n text`
(until it appears n times, e.g. after a reboot), `shot name`, `qmp {json}`,
`host command` (a shell command on the host with `$OCHRE_HOME_IMG` set; in WSL on
Windows).

**Post checks**: `e2fsck-clean`, `home-file PATH TEXT`, `usb-fsck-clean`, `wav-sound`.

Tips:

- Prefer the keyboard to coordinates: <kbd>Win</kbd>, type an app's name, <kbd>Enter</kbd>
  opens it, and `wait apps/<name>` waits for the kernel's `proc: started` line.
- The Terminal's `run <program>` starts a program in the background; its output goes to
  the serial log, so `run selftest expect <file> <text>` turns a file check into a
  marker (`expect: ok <file>`).
- A failed case leaves `build/hang-<arch>.txt` (every CPU's registers, twice) and the
  last 60 serial lines in the output.

## Host test details

- `libs/ext4`: images made by `mkfs.ext4`, changed through the crate, then `e2fsck -fn`
  must be clean and `debugfs` must read the same data; journal replay against logs
  written by `debugfs` and by a simulated crash; random damage must never panic and the
  checker must repair what `e2fsck` complains about.
- `libs/fat`: interoperability with mtools and `fsck.fat`, an in-memory file system
  model, and corruption/repair of the checker.
- `libs/image`: round trips, every truncation of valid files, and mutated inputs must
  not panic.
- `libs/abi`: structure sizes (no hidden padding), saturating rectangle arithmetic.
- `gom`: command line, case files, QMP JSON escaping, screenshot and WAV analysis.
- `tools/hostcmd`: Windows → WSL path translation.

Tests that need a tool that is not installed print `skipping` and pass.
