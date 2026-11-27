# C programs on Ochre

Ochre has a C library, so programs written in C (C11/C17 with the usual POSIX
calls) compile for it and run on it. The library is written from the C
standard and POSIX.1-2017 on top of Ochre's runtime (`libs/rt`) and system
calls; nothing is taken from another C library.

| Part | Where |
|---|---|
| The library (`libc.a`) | `libs/libc` (Rust, `no_std`, built by Cargo like the apps) |
| Headers | `libs/libc/include` |
| Mathematics (`math.h`) | `libs/cmath` (plain functions, tested on the host against its C library) |
| Build glue | `gom/src/cc.rs` |
| C programs in the system image | `capps/<name>/*.c` → `/sys/apps/<name>` |
| Test program | `capps/ctest/ctest.c`, run by the boot self-test |

## Building a C program

The compiler is clang and the linker ld.lld (`apt install clang lld`; on
Windows inside WSL). They compile for both architectures with no other
cross tools.

```sh
cargo gom cc --arch x86_64 hello.c              # -> build/c-x86_64/hello
cargo gom cc --arch aarch64 -o hello hello.c util.c -- -DDEBUG -O0
cargo gom put --arch x86_64 build/c-x86_64/hello /apps/   # into /home/apps on the data disk
```

Then `hello` runs from the Terminal like any other program. Options after
`--` go to clang. Programs placed in `capps/<name>/` are built by
`cargo gom build` and become part of the system (`/sys/apps/<name>`).
Without clang and ld.lld the build leaves the C programs out with a
warning; the boot self-test then says that the C library was not checked.

Under the hood a C file is compiled with
`clang --target=x86_64-unknown-elf` (or `aarch64-unknown-elf`) `-O2
-std=gnu17 -fno-pic -fno-pie -ffunction-sections -fdata-sections
-fmath-errno -nostdlibinc -isystem libs/libc/include -D__ochre__` and linked with
`ld.lld -static -nostdlib --gc-sections -T libs/rt/link-<arch>.ld ...
libc.a`. Programs are static ELF files, like the Rust ones; `_start` is in
the library and calls `main(argc, argv, environ)`.

The compiler's own freestanding headers (`stddef.h`, `stdint.h`,
`stdarg.h`, `stdbool.h`, `float.h`, `stdalign.h`, `stdnoreturn.h`,
`iso646.h`, `stdatomic.h`) are used as they are; `limits.h` adds the POSIX
limits to the compiler's.

## What is there

- `stdio.h`: buffered streams (`fopen`, `fdopen`, `freopen`, `fread`,
  `fgets`, `getline`, `ungetc`, `fseek`/`ftell`, `setvbuf`, `tmpfile`, ...),
  the whole `printf` family (also `snprintf`, `asprintf`, `dprintf`, `%a`,
  `%n`, `*` widths, `long double`) and the `scanf` family (also `%[...]`,
  `%n`, `*`). A program started without a descriptor 1 (from the desktop,
  or by another program without one) has its `stdout`/`stderr` in the
  kernel log, line by line, as Rust programs' `println!` does.
- `stdlib.h`: `malloc` and friends (`calloc`, `realloc`, `aligned_alloc`,
  `posix_memalign`), `strtol`/`strtoul`/`strtod` families (correctly
  rounded decimal conversion, hexadecimal floats, `ERANGE`), `qsort`,
  `bsearch`, `rand` (the C standard's example generator), `atexit`, `exit`,
  `abort`, `getenv`/`setenv`/`unsetenv`/`putenv`, `mkstemp`, `mkdtemp`,
  `realpath`.
- `string.h`, `strings.h`, `ctype.h` (the "C" locale), `errno.h`,
  `assert.h`, `locale.h` (the "C" locale), `inttypes.h`, `limits.h`.
- `math.h`: every C99 function in `double` and `float` (and `long double`
  through `double`), with `errno` set for domain errors, poles, overflow and
  underflow (`math_errhandling` is `MATH_ERRNO`). The elementary functions
  are within 1 ulp (exp, log, log2, log10, sin, cos, asin, acos, cbrt, pow
  within 2) and the others within 3 ulps of the correctly rounded result,
  also for huge arguments of `sin`/`cos`/`tan` (Payne-Hanek reduction);
  `erf`, `erfc`, `tgamma`, `lgamma` to about 1e-14.
- `time.h`, `sys/time.h`: `time`, `clock`, `clock_gettime` (realtime,
  monotonic, CPU time), `nanosleep`, `gmtime`, `localtime` (UTC plus the
  offset set in Settings), `mktime`, `timegm`, `strftime` (all C and POSIX
  conversions), `asctime`, `ctime`.
- `setjmp.h` (`setjmp`/`longjmp`, `sigsetjmp`/`siglongjmp`), `signal.h`
  (`signal`, `sigaction`, `sigprocmask`, `raise`, `kill`, signal sets).
- POSIX files and processes: `unistd.h`, `fcntl.h`, `sys/stat.h`,
  `dirent.h`, `poll.h`, `sys/uio.h`, `sys/wait.h`, `spawn.h`, `libgen.h`,
  `sys/utsname.h`, `getopt`, `sys/random.h`, `syslog.h` (to the kernel log).
- `ochre.h`, Ochre's own calls: `ochre_expect_crash()` marks a program that may
  crash on purpose (a test), so the desktop shows no crash dialog for it.

## Differences from other systems

- **Programs are started with `posix_spawn`**, Ochre's way of starting
  programs. `fork`, `vfork` and the `exec` family fail with `ENOSYS`;
  `system` has no command interpreter (`system(NULL)` is 0, any command
  fails with `ENOSYS`); `popen` fails the same way. A spawned program gets
  descriptors 0, 1 and 2 (after the file actions `adddup2`, `addclose`,
  `addopen`, which may only target those three) and the working
  directory. `waitpid(-1, ...)` waits for the children this program
  started.
- **No environment between programs.** Every program starts with `HOME`,
  `PATH`, `TMPDIR`, `USER` and `LOGNAME`; `envp` of `posix_spawn` is not
  passed on.
- **Exit statuses** are 0..255; a program ended by a signal or a fault has
  `WIFSIGNALED` with the signal (`SIGSEGV` for memory faults, `SIGILL`,
  `SIGFPE`, `SIGABRT` for a crash of the runtime).
- **Files:** there are no hard links (`link` fails with `EPERM`); `st_ino`
  is derived from the path; access and change times are the modification
  time; `O_CLOEXEC`/`FD_CLOEXEC` change nothing (only descriptors 0..2
  reach a new program anyway); `F_SETFL` cannot change `O_NONBLOCK` or
  `O_APPEND`. `O_EXCL` is checked before the file is created, not
  atomically.
- **Signals:** `sa_mask` and the `SA_*` flags are ignored (the handled
  signal is blocked while its handler runs); there is no `alarm` timer and
  no job control.
- **Single-threaded:** `errno`, the streams and the rest of the library
  state are not protected for threads, and there is no `pthread` yet.
- **Not there yet:** threads (`pthread.h`), BSD sockets (`sys/socket.h`,
  `netdb.h`), wide characters and multibyte conversion (`wchar.h`,
  `wctype.h`, `uchar.h`), `termios.h`, `fenv.h`, `complex.h`, locales
  other than "C". `long double` arithmetic is the compiler's (80-bit x87
  on x86_64, 128-bit software on AArch64); the library's `long double`
  functions compute in `double`.

## Tests

- `capps/ctest/ctest.c` (about 260 checks) runs at every boot from the
  self-test (`selftest: C library (ctest) ok`): strings, conversions with
  overflow and bad bases, memory with impossible sizes and alignments,
  formatting and scanning, streams, POSIX files and directories with
  refused calls (`EBADF`, `EINVAL`, `ENOENT`, `EEXIST`, `ENOTDIR`, ...),
  time, mathematics with `EDOM`/`ERANGE`, `setjmp`, signals, the
  environment, `getopt`, and child programs that exit, crash, abort or
  fail an assertion. `tests/cases/libc.test` checks its result on both
  architectures.
- `cargo test -p cmath` measures the mathematics against the host's C
  library over millions of arguments and checks the special values of C11
  Annex F.
