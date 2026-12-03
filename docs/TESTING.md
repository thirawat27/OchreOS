# Testing Ochre OS

Two layers, both run by one command:

```sh
cargo gom suite --arch all
```

1. **Host tests**: `cargo test` of the crates that build on the host (`abi`, `gfx`,
   `text`, `image`, `fat`, `ext4`, `sha256`, `tls`, `js`, `web`, `usbnet`, `sdcard`, `browserdata`, `hostcmd`, `gom`).
2. **Boot cases**: every file in `tests/cases/` boots Ochre headless in QEMU, drives
   it through QMP (keyboard, mouse, raw QMP commands), and checks the serial log, a
   screenshot and, after the guest stops, the disk images.

The suite uses its own writable images (`build/suite-home-<arch>.img`, `suite-usb-…`,
`suite-*vars.fd`), so a machine started with `cargo gom run` can stay open meanwhile.
Every case also fails on the kernel line `BUG: sleeping lock` (a sleeping lock waited on
with interrupts off). The two architectures run in parallel (each has its own disk images); a summary is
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
| `boot` | core | boots to the desktop; the self-test passes (with the C library test); `/home` mounts; IPv6 link-local; no crash report is written (the self-test's deliberate crashes are marked as expected) |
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
| `browser-css` | core | a page with inline and linked CSS and PNG, JPEG (progressive, EXIF-rotated), GIF (interlaced, transparent) and `data:` URL images is rendered and a link in it is followed; a missing style sheet and a file that is not an image are skipped |
| `browser-js` | core | JavaScript in the Browser: an external and inline scripts change the page, a click runs a handler (text and background change), a timer changes the title; a hostile page (endless loop, throwing script, runaway recursion) is contained and later scripts still run |
| `browser-hostile` | security | 20000 nested elements, unclosed tags, a 5000-selector rule and an unterminated CSS string: the Browser lays the page out and still opens the next one |
| `screenshot` | core | PrintScreen saves a PNG |
| `app-crash` | incident | an app writing through a null pointer is stopped with a crash report; the system goes on |
| `recovery-boot` | core | the recovery boot entry starts Repair & Recovery |
| `safe-mode` | core | the safe-mode entry runs on one CPU |
| `disk-nvme`, `disk-ahci` | compatibility | `/home` on NVMe and SATA; virtio-net; firmware framebuffer |
| `arm-gicv2-dt` | compatibility | AArch64 with GICv2 and a device tree (like a Raspberry Pi 4) |
| `disk-repair-mounted` | incident | the Recovery app's check and repair of the mounted `/home`, twice (it used to deadlock the machine and damage the journal); `/tmp` gives an error; `e2fsck` clean afterwards |
| `poll-net` | core | `POLL` on a TCP socket: writable after connecting, readable when the reply arrives, `IN`+`HUP` when the server closes |
| `signals` | core | Ctrl+C sends SIGINT to the Terminal's foreground program; `kill` with a missing pid, pid 0, a stop signal or an unknown signal gives an error |
| `display-mode` | core | the resolution changes on QEMU's standard VGA; 1366×768, 9000×9000, 0×0, −5×−5 and text are refused |
| `power-button` | core | QEMU's power button (`system_powerdown`) shuts the system down cleanly: the ACPI fixed event on x86, the Generic Event Device on ARM |
| `users` | core | `sudo` refused without a password; `passwd` sets one; a wrong password refused, the right one runs `id` as root; `passwd` removes it; passwords never shown |
| `terminal-pty` | core | programs run by the Terminal see a terminal of the window's size and are its foreground process; raw keys (a, ↑ as `ESC [ A`, Ctrl+C as `03`), then line mode again |
| `gpu-virtio` | core | x86_64 on the paravirtual GPU (the default display): hardware cursor, 1280×800, 1920×1080 and back to 1600×900; 9000×9000 and 0×0 are refused |
| `net-rtl8139` | compatibility | DHCP, IPv6, HTTP and ping through a Realtek RTL8139; a 404 and a closed port give errors |
| `net-usb` | compatibility | QEMU's USB network adapter (CDC-ECM) as the only card: DHCP, IPv6 SLAAC, HTTP (a 404 too) and ping; the USB keyboard and tablet beside it are not taken for network cards, no frame is dropped |
| `net-usb-rndis` | compatibility | the same adapter through RNDIS (Android tethering's protocol, chosen with the kernel word `usbnet=rndis`): initialise, MAC query, packet filter, DHCP, SLAAC, HTTP; a closed port gives an error |
| `net-usb-unplug` | incident | the adapter is unplugged while in use: the network goes down cleanly and a request gets an error; another adapter plugged in gets DHCP and serves HTTP |
| `sd-card` | compatibility | a 64 MiB SD card (standard capacity, byte addressing) in an SD host controller: identified, mounted on `/usb`, a file reads back, a file written from the Terminal is on the card after a clean shutdown (`fsck.fat` clean) |
| `sd-card-hc` | compatibility | the same with a 4 GiB high-capacity card (CSD 2.0, block addressing) |
| `sd-empty` | compatibility | a controller with an empty slot: `no card inserted`, no block device, boot and self-test as usual |
| `sd-eject` | incident | the card pulled while mounted (QMP `eject`): the volume goes away, reading it fails cleanly; a card put back in (`blockdev-change-medium`) is identified again as `sd1` and reads back |
| `rng-virtio` | compatibility | a virtio entropy device is found and 64 bytes are mixed into the kernel's random generator; the self-test's `getrandom` check passes |
| `rng-slow` | compatibility | a rate-limited entropy device (8 bytes per 2 s): the short answer is mixed in and reported, nothing waits for the rest |
| `net-usb-spare` | core | a PCI card and the USB adapter: the PCI card (link up) stays in use and the adapter is a spare; with the PCI cable pulled the adapter takes over and serves HTTP; when it is unplugged the PCI card (cable back) is used again |
| `audio-capture` | core | the self-test's tone reaches the sound card (recorded to a WAV file) |
| `disk-ide` | compatibility | `/home` on a parallel ATA disk (PIIX3, x86_64); reads past the end, with an overflowing LBA or of a partial sector are refused (every boot checks this on each disk: `range checks FAILED` fails a case) |
| `install` | core | the installer (boot entry *install*) on a blank 512 MiB disk; that disk then starts by itself through UEFI and passes the self-test |
| `install-refusals` | core | a 64 MiB disk is too small and the /home disk is in use, so nothing can be chosen; Esc goes on to the desktop; the small disk is untouched |
| `install-cancel` | core | answering No to "Erase everything" writes nothing |
| `audio-ac97` | compatibility | the self-test's tone through an AC'97 controller (x86_64) reaches the recorded output |
| `graphics-perf` | core | windows open, maximise and switch with Alt+Tab; `selftest wmstats` logs the compositor's frames and time per frame (drawing, present, flush), pixels and hidden areas; the self-test checks that the vector pixel conversion equals the per-pixel formula |
| `everyday-apps` | core | the command-line modes of Clock, Calendar, Archives, System Log, Disks, Characters and Help: valid input works, and impossible times and dates, events without text, missing events, non-archives, files that already exist, unmounted volumes, surrogate code points and empty searches are refused; a Clock timer runs out on screen |
| `settings-pages` | core | Settings: the Accounts page refuses two different new passwords (and the password stays as it was), then Storage, Default apps, Power and Date & time are opened with the mouse (USB tablet); the self-test refuses bad switch values, odd text settings and default apps that do not handle the kind |
| `store` | core | `pkg` installs Unit Converter from the built-in repository and runs it; refuses unknown and malformed names, removing a system program, non-HTTP sources, an index changed after signing, one signed by an untrusted key, a package whose SHA-256 differs from its index; upgrades from an HTTP source, removes; Unit Converter refuses mass→length, non-numbers and temperatures below absolute zero; Sudoku solves a puzzle, refuses a contradictory and a short grid, makes a hard puzzle with one solution; the App Store window |
| `chess` | core | Chess from the App Store: perft counts of both games, Fool's mate, illegal moves, empty boards and castling in makruk refused, unknown games, levels and move limits refused; the engine finds a mate in one and wins a hanging ruea; engine-against-engine games run; a move with the mouse, the computer's reply, and AI vs AI changing the board between screenshots |
| `std` | core | a program built with Rust's standard library: arguments, collections, clocks, files and folders, working directory, and the file system's refusals as `std::io::ErrorKind`s (each check logged) |
| `idle` | core | with Task Manager open, once a second for 20 s: CPU busy time of every CPU, free memory and which processes used CPU (`selftest idle`); the log shows what keeps an idle system busy (about 1 % with Task Manager drawing its graphs) |
| `window-drag` | core | the pointer appears in screenshots where it moved; dragging the Terminal by its title bar moves it (gliding after the pointer, settling where it was left); compositor time per frame before and after |
| `window-resize` | core | the Terminal's left edge and bottom-right corner dragged: the window grows that way; the pointer shows the resize arrows |
| `window-menu` | core | a right click on a title bar opens the window menu (Escape closes it, Maximize maximizes); a middle click on a title bar sends the window back; a middle click on a dock icon opens another window |
| `text-select` | core | in Notepad a double click selects a word (replaced by typing) and a triple click a line; the saved file shows both |
| `context-menu` | core | Notepad's right-click menu: Select all, Copy and Paste double the text (checked in the saved file); a menu at the screen's bottom-right corner opens above-left; the Browser's address field menu pastes |
| `app-menus` | core | right-click menus of the desktop (Open Terminal), the Terminal (Clear) and a Files folder (New folder) |
| `tooltip` | core | resting on the Browser's Forward button shows "Forward"; moving straight onto Back shows "Back"; a click hides it |
| `caption-buttons` | core | a right click on a window's Close button opens the window menu and the window stays open |
| `menu-events` | core | the Terminal notices a program that ended while its right-click menu was open, and runs commands again |
| `browser-async` | core | while an image takes 6 s the page's text shows and the address bar takes typing; Esc stops an 8 s page, which never shows up after another page was opened |
| `browser-tabs` | core | a middle click opens a link in a new tab; Ctrl+T, Ctrl+Tab, Ctrl+W; the address bar follows the active tab; closing the last tab leaves a new-tab page |
| `browser-text` | core | drag-select and Ctrl+C (pasted and searched), Ctrl+F finds a word, a link still opens after zooming to 125 % |
| `browser-history` | core | history and a bookmark survive closing and reopening the Browser; Ctrl+H lists the page; the bookmarks bar opens it; `history.tsv` checked on the disk |
| `browser-suggest` | core | typing part of a visited address shows it under the address bar; Down and Enter open it |
| `browser-download` | core | an attachment is saved in /home/Downloads; a name with `../../` stays inside it |
| `browser-late` | core | an image and a style sheet a script adds are loaded; pages redirecting to each other stop |
| `switcher` | core | four windows, Alt held while Tab moves the selection six times: the switcher's picture changes and the compositor's time per frame is logged before and after |
| `std-net` | core | `std::net::TcpStream` from a std program against the test HTTP server; UDP against the fixture's echo service (send_to / recv_from, connected sockets, datagrams cut to the buffer, read timeouts, non-blocking reads); TCP read time limits, non-blocking reads and shutdown (reading after `shutdown(Write)`); listeners on free ports; refused: a closed port, port 0, unknown and empty host names, oversized datagrams, zero timeouts, ports in use, send on an unconnected socket |
| `std-server` | core | a `std::net::TcpListener` in the guest answers two connections from the host through a forwarded port (`fwd=tcp:8090`) |
| `no-network` | incident | a machine without a network card boots, the self-test passes (socket checks skipped) and the Browser says there is no network connection |
| `home-owners` | core | a `/home` whose files belong to uid 1001 (as `mkfs.ext4 -d` leaves it on CI runners) is given to the desktop's account on first boot and the self-test's owner checks pass |
| `libc` | core | the C library's test program passes (`ctest: PASS`, about 260 checks); a C program run from the Terminal sees a terminal on stdin and stdout, reads a typed line and reports through `syslog` (`%m` included, filtered priorities dropped) |

| `start-menu` | core | the Start menu's app grid scrolls with the wheel (a wheel turned down scrolls down with USB and virtio mice too), the arrow keys choose an app and Enter opens it, a right click pins an app to the desktop and its icon appears, a right click on the icon removes it |
| `store-apps` | core | the twelve newer App Store apps install from the built-in repository and work from the Terminal (2048, Falling Blocks, Reversi, Memory, To-do, Focus Timer, Password Maker, Colour Picker, Hex Viewer, Markdown Reader, Maths Practice, Typing Practice), bad input is refused; Falling Blocks and 2048 take keys on screen |
| `notifications` | core | notifications are refused when empty or too long, listed and removed, limited to 10 a minute per program; a toast appears and a click on it opens the Calculator; Do Not Disturb keeps a post without a toast |
| `lock-screen` | security | Win+L locks over the session; nothing of the windows shows and keys reach no window; three wrong passwords are refused (each delayed), the right one unlocks; the password is removed again |
### What the self-test covers

`apps/selftest` runs at every boot and prints `selftest: PASS` only if all of these hold:
two processes interleave (preemption); executing a data page, passing a kernel pointer,
writing through a null pointer and writing to code each kill only the offending process;
W+X mappings are refused; FPU state is per process; threads and futex mutexes;
`mprotect` RW→RX; `getrandom`; pipes as a child's standard I/O; audio plays in real time;
signals (`apps/selftest/src/signals.rs`): a handler runs, integer and FPU registers are
identical with and without a signal in the middle of a computation, a blocked signal waits
for unblocking, a null write reaches a `SIGSEGV` handler, `SIGTERM` ends a process, an
ignored signal is dropped, `SLEEP` ends with `EINTR`, `SIGCHLD` reaches the parent; and the
negative cases: `SIGKILL`/stop signals and out-of-range numbers refused, kernel-address
handlers refused, no such process, `SIG_RETURN` without a frame ends the caller, a forged
frame with a kernel program counter ends the caller, and a forged frame asking for IOPL 3 /
EL1 and an invalid MXCSR resumes in user mode;
`POLL` (`apps/selftest/src/polls.rs`): pipe readiness, `HUP`/`ERR` after the other end
closes, a poll sleeping until another thread writes (also with a timeout near 2^64 ms), the
time limit, `EINTR` from a signal, and the negative cases: unopened descriptors give `NVAL`,
negative ones are skipped, more than 256 entries or a count near 2^64 give `EINVAL`, and a
kernel-address array ends the caller;
file calls (`apps/selftest/src/files.rs`): `DUP`, `FCNTL` (`DUPFD`, `GETFL`), `FTRUNCATE`
shrinking and growing with zeros and `FSTAT` on `/tmp` and on ext4 `/home`, `CHDIR`/`GETCWD`
with relative paths; and the negative cases: unopened descriptors, a full descriptor table
(`EMFILE`), `DUPFD` past the table, sizes of 2^62 and 2^64, a read-only file, a pipe, `CHDIR`
to a file or a missing directory, a too-small `GETCWD` buffer (nothing written) and a path
that is not UTF-8; symbolic links on `/tmp` and ext4 (relative, absolute, chained, loops give
`ELOOP`, an empty target given as a dangling pointer is `EINVAL`, not a kill);
shared memory (`apps/selftest/src/shm.rs`): an object shared with a child, kept while mapped
and freed after, a file mapping is a private copy; and the negative cases: past the end,
misaligned offsets, W+X, a pipe, a write-only file, sizes of 0, 2^40 and more than memory;
local sockets (`apps/selftest/src/locals.rs`): a pair both ways, a client process talking to
a server (each sees the other's pid), data before a close then end of file and `EPIPE`, names
taken (`EADDRINUSE`) and freed when the listener closes (a waiting client reads end of file),
a full queue gives `EAGAIN`, `POLL` readiness, a signal ends a blocking accept or read with
`EINTR`; and 17 refusals (empty, too long or NUL names, backlog 0 or too big, unknown flags,
accept on a pipe or a connected socket, reading a listener, nobody listening);
pseudo-terminals (`apps/selftest/src/ptys.rs`): lines and echo, Backspace (a whole UTF-8
character), Ctrl+U, nothing readable before Enter, an end of file between two lines stays
between them, raw mode (keys unechoed, Ctrl+C as a byte), CR LF output, Ctrl+C and a resize
reaching a child as `SIGINT`/`SIGWINCH`, closing the master ending the child with `SIGHUP`;
and the negative cases: an over-long line is cut at 4096 bytes, a flood of keys never blocks
the typist, `ENOTTY` on a pipe, bad sizes, modes, commands and pids;
users and permissions (`apps/selftest/src/perms.rs`, run as root, with children that switch
to an ordinary user): account names, root's `chmod`/`chown`, and what another user is refused:
reading a private file, writing a public one, creating, removing, renaming or linking in a
directory not theirs, searching or listing a private folder, changing others' files, running
a file without execute permission (root too), removing or renaming root's file in sticky
`/tmp`; signals and kills to root's processes; `ELEVATE` with a wrong password (after a
wait) and over-long input, `PASSWD` refusals, the account file unreadable; `/home` owners.
It never sets a password: the `users` boot case does that on the test disk.
Disks for the installer (`apps/selftest/src/disks.rs`): the disk list; `DISK_OPEN` refuses
an empty, over-long or non-UTF-8 name, bad flags, an unknown disk, the disk with `/home`
and the boot disk (`EBUSY`), and every disk to an ordinary user (`EPERM`); on a free disk
(only read, never written) partial sectors and unaligned offsets give `EINVAL`, the end
gives 0 bytes, a read-only descriptor cannot write, a second writer gets `EBUSY`; the boot
files (`BOOT_FILE`): the kernel starts with the ELF magic, reads at or past the end give
nothing, unknown files `EINVAL`. The kernel also probes every disk when it appears: reads
past the end, with an overflowing LBA or of a partial sector must fail (`range checks ok`).

Fonts (`apps/selftest/src/fonts.rs`): text in Cyrillic, Greek, Vietnamese, Thai, Chinese,
Japanese and Korean has a glyph for every character and draws ink in regular and bold;
unassigned (U+0378, U+10FFFF) and private-use characters have none, and drawing them or
empty text does no harm.

The C library (`capps/ctest/ctest.c`, built when clang is installed; without it the
self-test says `no C programs in this build`): about 260 checks in twelve groups, each
reported (`ctest: memory ok`): strings and character classes (also outside `unsigned
char`); `strtol`/`strtod` with overflow (`ERANGE`), bad bases (`EINVAL`) and no digits;
`malloc` of impossible sizes and alignments (`ENOMEM`, `EINVAL`, the old block kept by a
failed `realloc`); `printf` conversions (exact `%f`, `%e`, `%g`, `%a`, `long double`,
truncation, a 99999999-wide field gives `EOVERFLOW`, a NULL format `EINVAL`) and `scanf`
(scan sets, `%n`, EOF on empty input, partial matches); streams (wrong modes `EINVAL`,
missing files `ENOENT`, writing a read stream sets the error, foreign `FILE` pointers
`EBADF`); POSIX files (descriptors that are not open, unknown flags, seeks before the start
or past 2^63, `O_EXCL`, `ENOTDIR`, `EISDIR`, `ENOTEMPTY`, `ERANGE` from a small `getcwd`
buffer, links and `realpath`); time (the calendar around 1970 and leap days, `strftime`
that does not fit, bad `nanosleep` and clock ids); mathematics (`EDOM`, `ERANGE` with
arguments the compiler cannot fold); `setjmp`, `sigsetjmp` and signals (handlers, blocked
and then delivered, `SIGKILL` and bad numbers refused); the environment, the "C" locale
and `getopt`; and `posix_spawn` with exit statuses, a pipe as the child's stdout, children
that crash (`SIGSEGV`), abort or fail an `assert` (`SIGABRT`), `ECHILD`, `ENOENT`, and
`fork`/`exec`/`system` refused with `ENOSYS`.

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
| a write at offset 2^62, 2^63−1 or 1 TiB in `/tmp` (and past ext4's limit in `/home`) gives `ENOSPC`; the file stays usable | the RAM file system resizing without checks: one write panicked the kernel |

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
| `sd-card` | a 64 MiB FAT32 SD card image with `/hello.txt` (`hello-from-sd`), used by the `sdcard` machine option | `SD_IMG_JSON` (its path, escaped for QMP JSON) |
| `sd-card-hc` | the same as a 4 GiB (sparse) high-capacity card | `SD_IMG_JSON` |
| `home-errors` | `/home` with the error flag set and a data block freed in the bitmap | |
| `pkg-repo` | a static HTTP server (`static_server.py`) with package repositories made from the built-in one: `good/` (Unit Converter 1.1.0), `badsig/` (index changed after signing), `otherkey/` (signed with an untrusted key), `badhash/` (Sudoku 2.0.0 whose file differs from the index) | `${HTTP_PORT}` |
| `foreign-owners` | a fresh `/home` whose files belong to uid/gid 1001 (what `mkfs.ext4 -d` leaves when the build runs as an ordinary user, as on CI runners) | |

**Machine options**: `usb-hid`, `usb-hub`, `wav` (record sound), `gic2`, `acpi-off`,
`disk=virtio|ahci|nvme|ide`, `net=none` or cards joined by `+` (`e1000`, `virtio`, `rtl8139`,
`usb` for QEMU's `usb-net`, `user` for the architecture's default PCI card; e.g. `net=user+usb`;
each card has its own user network, the devices are `nic0`, `nic1`, ... and `usbnet<N>`),
`gpu=std|virtio`, `smp=N`, `audio=hda|ac97|virtio|none`, `rng` (a virtio entropy device) or
`rng=slow` (rate-limited to 8 bytes per 2 s), `sdcard` (an SD host controller, `sdhci-pci`, with
the `sd-card` fixture's image in its slot as `sdcard0` when there is one),
`boot=normal|verbose|safe|recovery|install`, `cmdline=<word>` (added to the kernel command
line of every boot entry; lower-case letters, digits and `=._-`), `disk2=<MiB>` (a blank
extra virtio disk), `fwd=tcp:PORT` (a free host port reaches the guest's PORT on the first
card; the script gets it as `${FWD_PORT}`, e.g. for a `host` step that connects to a server
in the guest). The `http` fixture also runs a UDP echo service (`${UDP_PORT}`). Interactive
runs can forward ports with `OCHRE_HOSTFWD=tcp:127.0.0.1:8080-:80` (several separated by `;`).

**Script steps** (`gom/src/qmp.rs`): `key a` / `key ctrl+s` (QEMU qcodes), `type text`,
`move x y`, `rel dx dy`, `screen w h`, `click` / `dclick` (or `click x y`: move, then
click), `rclick` / `mclick` (right / middle button, optionally `x y`), `wheel n` /
`hwheel n` (n steps; positive down or right), `down`, `up`, `device id`,
`press key` / `release key` (hold a key, e.g. Alt for the switcher), `sleep ms`, `wait text` (30 s, fails the case if it never appears), `waitn n text`
(until it appears n times, e.g. after a reboot), `shot name`, `changed a b x y w h`
(fails unless that area differs between screenshots `a` and `b`: catches windows that
stop repainting), `qmp {json}`, `host command` (a shell command on the host with
`$OCHRE_HOME_IMG` set; in WSL on Windows). Pointer moves are absolute: a case that
clicks needs `machine: usb-hid` (the USB tablet; x86_64's PS/2 mouse is relative). A step
with wrong arguments (`move 10`, `sleep soon`, `click 5`) fails the case instead of being
skipped.

**Post checks**: `e2fsck-clean`, `home-file PATH TEXT`, `usb-fsck-clean`, `sd-fsck-clean`,
`sd-file PATH TEXT` (the file on the SD card image contains TEXT), `wav-sound`,
`disk2-blank` (the extra disk is still all zeros), `installed-boots` (QEMU starts again from
the extra disk alone, without the boot medium and the /home disk, and must reach the
self-test's PASS with `/home` on that disk; log in `build/suite-<arch>-installed-boot.log`).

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
- `libs/aml`: AML encoded by hand from the specification's grammar: sleep packages,
  methods with loops and arithmetic, name resolution (scopes, `^`, `\`), I/O and index
  fields, `Notify` from `_EVT`, devices by `_HID`, buffers and buffer fields, `_OSI`; and
  hostile tables: endless loops and recursion, 2000-deep nesting, huge buffers and
  packages, fields outside their region, every truncation and single-byte change of a
  table, 3000 random tables, looping aliases. None may panic.
- `libs/sha256`: FIPS 180-4 vectors, HMAC (RFC 4231) and PBKDF2 (RFC 7914) vectors.
- `libs/ext4` also checks owners and modes against `debugfs` (ids above 65535, sticky
  bits, `chmod`/`chown` refusals).
- `gom`: command line, case files, QMP JSON escaping, screenshot and WAV analysis.
- `tools/hostcmd`: Windows → WSL path translation.
- `libs/sdcard`: SD command register encoding, CSD 1.0 and 2.0 capacities (64 MiB to 2 TiB),
  write protection, CSD structures 2 and 3, impossible block lengths and all-zero/all-one
  registers refused; OCR and SEND_IF_COND checks, card status error bits, R6 addresses with
  error bits refused, byte addresses past 32 bits refused, clock dividers for 2.00 and 3.00
  controllers (never a zero divisor), the CID product name with non-ASCII bytes replaced.
- `libs/usbnet`: CDC-ECM and RNDIS functions found in configuration descriptors (the three
  RNDIS class codes, a data interface without a union descriptor); ACM modems, mass
  storage, HID and vendor interfaces, missing or wrong-class data interfaces, interrupt
  pipes instead of bulk ones and zero packet sizes are refused; every truncation and
  single-byte change of a descriptor never panics; RNDIS messages built and parsed,
  responses with short or oversized lengths and data offsets outside the message refused;
  packet messages with MessageLength 0, data outside the message or overflowing offsets
  end the transfer, frames under 14 or over 1514 bytes are dropped; MAC address strings
  (not hex, too short, multicast); ECM notifications; how frames end with a short packet.
- `libs/archive`: zip, tar, tar.gz and gzip written by `zip`, `tar` and `gzip` read
  back; ours accepted by `unzip -t`, `tar` and `gzip -t`; names with `..`, absolute
  paths and drive letters refused (also from archives made by Python's zipfile and
  tarfile); a 50 MB zip bomb and too many entries stop at the limits; every
  truncation and 3000 single-byte changes of each kind give errors, never a panic;
  bad CRCs and header sums; encrypted entries refused.
- `libs/cmath`: every function of `math.h` against the host's C library over 200 000
  arguments each (spread over all binades, huge arguments for the trigonometric
  functions), worst error at most 1–3 ulps; the special values of C11 Annex F (signed
  zeros, infinities, NaN, poles); reference values for `erf`, `erfc`, `tgamma`,
  `lgamma`; series that must end for every argument (`erf(0)` used to loop); exact
  `fmod`, `floor`, `rint`, `scalbn`; `long double` conversions.

Tests that need a tool that is not installed print `skipping` and pass.
