//! Linux syscall numbers.
//!
//! x86_64 has its own historic table; AArch64 uses the asm-generic table,
//! which lacks the old path-based calls (`open`, `stat`, `pipe`, ...): libc
//! uses the `*at` variants there. Both are decoded into one [`Sys`] enum so
//! the implementation is shared.

macro_rules! syscalls {
    ($($name:ident = $x86:expr, $arm:expr;)*) => {
        /// A Linux system call, independent of the architecture's numbering.
        #[allow(non_camel_case_types)]
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub enum Sys { $($name,)* }

        impl Sys {
            pub fn name(self) -> &'static str {
                match self { $(Sys::$name => stringify!($name),)* }
            }
        }

        /// Decode a syscall number of this architecture (`-1` marks calls
        /// that do not exist on it).
        pub fn decode(num: usize) -> Option<Sys> {
            if num > 1024 {
                return None;
            }
            let n = num as isize;
            $(
                #[cfg(target_arch = "x86_64")]
                if n == $x86 { return Some(Sys::$name); }
                #[cfg(target_arch = "aarch64")]
                if n == $arm { return Some(Sys::$name); }
            )*
            None
        }
    };
}

syscalls! {
    read = 0, 63;
    write = 1, 64;
    open = 2, -1;
    close = 3, 57;
    stat = 4, -1;
    fstat = 5, 80;
    lstat = 6, -1;
    poll = 7, -1;
    lseek = 8, 62;
    mmap = 9, 222;
    mprotect = 10, 226;
    munmap = 11, 215;
    brk = 12, 214;
    rt_sigaction = 13, 134;
    rt_sigprocmask = 14, 135;
    rt_sigreturn = 15, 139;
    ioctl = 16, 29;
    pread64 = 17, 67;
    pwrite64 = 18, 68;
    readv = 19, 65;
    writev = 20, 66;
    access = 21, -1;
    pipe = 22, -1;
    select = 23, -1;
    sched_yield = 24, 124;
    mremap = 25, 216;
    msync = 26, 227;
    mincore = 27, 232;
    madvise = 28, 233;
    dup = 32, 23;
    dup2 = 33, -1;
    pause = 34, -1;
    nanosleep = 35, 101;
    getitimer = 36, 102;
    alarm = 37, -1;
    setitimer = 38, 103;
    getpid = 39, 172;
    sendfile = 40, 71;
    socket = 41, 198;
    connect = 42, 203;
    clone = 56, 220;
    fork = 57, -1;
    vfork = 58, -1;
    execve = 59, 221;
    exit = 60, 93;
    wait4 = 61, 260;
    kill = 62, 129;
    uname = 63, 160;
    fcntl = 72, 25;
    flock = 73, 32;
    fsync = 74, 82;
    fdatasync = 75, 83;
    truncate = 76, 45;
    ftruncate = 77, 46;
    getdents = 78, -1;
    getcwd = 79, 17;
    chdir = 80, 49;
    fchdir = 81, 50;
    rename = 82, -1;
    mkdir = 83, -1;
    rmdir = 84, -1;
    creat = 85, -1;
    link = 86, -1;
    unlink = 87, -1;
    symlink = 88, -1;
    readlink = 89, -1;
    chmod = 90, -1;
    fchmod = 91, 52;
    chown = 92, -1;
    fchown = 93, 55;
    lchown = 94, -1;
    umask = 95, 166;
    gettimeofday = 96, 169;
    getrlimit = 97, 163;
    getrusage = 98, 165;
    sysinfo = 99, 179;
    times = 100, 153;
    getuid = 102, 174;
    getgid = 104, 176;
    setuid = 105, 146;
    setgid = 106, 144;
    geteuid = 107, 175;
    getegid = 108, 177;
    setpgid = 109, 154;
    getppid = 110, 173;
    getpgrp = 111, -1;
    setsid = 112, 157;
    getgroups = 115, 158;
    getpgid = 121, 155;
    getsid = 124, 156;
    sigaltstack = 131, 132;
    mknod = 133, -1;
    statfs = 137, 43;
    fstatfs = 138, 44;
    getpriority = 140, 141;
    setpriority = 141, 140;
    mlock = 149, 228;
    munlock = 150, 229;
    prctl = 157, 167;
    arch_prctl = 158, -1;
    setrlimit = 160, 164;
    sync = 162, 81;
    gettid = 186, 178;
    tkill = 200, 130;
    time = 201, -1;
    futex = 202, 98;
    sched_setaffinity = 203, 122;
    sched_getaffinity = 204, 123;
    getdents64 = 217, 61;
    set_tid_address = 218, 96;
    fadvise64 = 221, 223;
    clock_gettime = 228, 113;
    clock_getres = 229, 114;
    clock_nanosleep = 230, 115;
    exit_group = 231, 94;
    tgkill = 234, 131;
    utimes = 235, -1;
    waitid = 247, 95;
    openat = 257, 56;
    mkdirat = 258, 34;
    mknodat = 259, 33;
    fchownat = 260, 54;
    newfstatat = 262, 79;
    unlinkat = 263, 35;
    renameat = 264, 38;
    linkat = 265, 37;
    symlinkat = 266, 36;
    readlinkat = 267, 78;
    fchmodat = 268, 53;
    faccessat = 269, 48;
    pselect6 = 270, 72;
    ppoll = 271, 73;
    set_robust_list = 273, 99;
    get_robust_list = 274, 100;
    utimensat = 280, 88;
    epoll_pwait = 281, 22;
    fallocate = 285, 47;
    eventfd2 = 290, 19;
    epoll_create1 = 291, 20;
    dup3 = 292, 24;
    pipe2 = 293, 59;
    prlimit64 = 302, 261;
    getcpu = 309, 168;
    renameat2 = 316, 276;
    getrandom = 318, 278;
    memfd_create = 319, 279;
    membarrier = 324, 283;
    copy_file_range = 326, 285;
    statx = 332, 291;
    rseq = 334, 293;
    clone3 = 435, 435;
    close_range = 436, 436;
    faccessat2 = 439, 439;
}
