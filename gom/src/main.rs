//! Build tooling for Ochre: `cargo gom <command>`.
//!
//! Commands:
//!   build   [--arch A|all] [--debug]         kernel + apps + initrd + boot image
//!   run     [--arch A] [--smp N] [--mem M] [--headless] [--gpu std|virtio] [--disk virtio|ahci|nvme|ide]
//!           [--net none|CARD[+CARD..]] (CARD: e1000|virtio|rtl8139|usb) [--audio hda|ac97|virtio|none]
//!   debug   [--arch A]                       like run, with a GDB stub on :1234, CPU halted
//!   test    [--arch A|all] [--board rpi4]    one headless boot test (serial markers + screenshot)
//!   suite   [--arch A|all] [--only a,b] [--skip a,b] [--list] [--no-build]
//!                                            the full test suite (host tests + every boot case)
//!   image   [--arch A] [--board rpi4]        only (re)build the boot image
//!   disk    [--arch A] [--force]             create the ext4 /home data disk
//!   put     [--arch A] FILE... DEST          copy host files into /home on the data disk
//!   cat     [--arch A] PATH                  print a file from /home on the data disk
//!   new-app NAME                             scaffold an application crate
//!   lint                                     what CI checks before building: rustfmt, clippy on the kernel (both arches)
//!   cc      [--arch A] [-o OUT] FILE.c... [-- clang options]
//!                                            compile a C program for Ochre (docs/C.md)
//!   clean
//!
//! Environment for `run` / `test` (see `qemu::Machine` and `qemu::Check`):
//! OCHRE_QEMU_DIR, OCHRE_ACCEL, OCHRE_GIC=2|3, OCHRE_ACPI=off, OCHRE_CPU,
//! OCHRE_USB_HID=1, OCHRE_USB_HUB=1, OCHRE_NETDEV, OCHRE_RNG=on|slow, OCHRE_SDCARD=1, OCHRE_AUDIO, OCHRE_AUDIO_DEV,
//! OCHRE_AUDIO_WAV, OCHRE_TEST_MARKERS, OCHRE_TEST_MARKERS_AFTER,
//! OCHRE_TEST_SCRIPT, OCHRE_BOOT_SHOTS, OCHRE_HANG_DUMP, OCHRE_BOOT_ENTRY
//! (normal|verbose|safe|recovery), OCHRE_RPI4_FIRMWARE.
//!
//! On Windows the Linux image tools (mtools, xorriso, e2fsprogs, cc) run in
//! WSL; cargo and QEMU run natively (see `tools/hostcmd`).

mod cc;
mod fixtures;
mod image;
mod qemu;
mod qmp;
mod repo;
mod stdport;
mod suite;
mod tar;

use std::path::PathBuf;
use std::process::{Command, exit};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Arch {
    X86_64,
    Aarch64,
}

impl Arch {
    pub const ALL: [Arch; 2] = [Arch::X86_64, Arch::Aarch64];

    pub fn name(self) -> &'static str {
        match self {
            Arch::X86_64 => "x86_64",
            Arch::Aarch64 => "aarch64",
        }
    }
    pub fn kernel_target(self) -> &'static str {
        match self {
            Arch::X86_64 => "x86_64-unknown-none",
            Arch::Aarch64 => "aarch64-unknown-none-softfloat",
        }
    }
    /// Target triple used for applications. x86_64 apps use the prebuilt
    /// `x86_64-unknown-linux-musl` core/alloc (SSE2 ABI, stable toolchain)
    /// as `no_std` binaries linked with our own script — no Linux involved.
    pub fn user_target(self) -> &'static str {
        match self {
            Arch::X86_64 => "x86_64-unknown-linux-musl",
            Arch::Aarch64 => "aarch64-unknown-none",
        }
    }
    fn parse(s: &str) -> Arch {
        match s {
            "x86_64" | "x86" | "amd64" => Arch::X86_64,
            "aarch64" | "arm64" | "arm" => Arch::Aarch64,
            _ => {
                eprintln!("unknown arch '{s}' (use x86_64, aarch64 or all)");
                exit(2)
            }
        }
    }
}

pub struct Opts {
    pub arch: Arch,
    pub all_arch: bool,
    pub release: bool,
    pub smp: u32,
    pub mem: String,
    pub headless: bool,
    pub gpu: String,
    pub disk: String,
    /// Sound card (`hda`, `ac97`, `virtio`, `none`); empty: `OCHRE_AUDIO_DEV` or the default.
    pub audio: String,
    pub force: bool,
    pub net: String,
    pub board: String,
    pub extra: Vec<String>,
    pub positional: Vec<String>,
    /// Seconds a boot test waits for its markers.
    pub timeout: u64,
    /// `suite`: run only / skip these cases (names or prefixes).
    pub only: Vec<String>,
    pub skip: Vec<String>,
    /// `suite`: list the cases instead of running them.
    pub list: bool,
    /// `suite`: use the images already in build/.
    pub no_build: bool,
    /// `cc`: the program to write.
    pub out: String,
}

impl Default for Opts {
    fn default() -> Opts {
        Opts {
            arch: Arch::X86_64,
            all_arch: false,
            release: true,
            smp: 4,
            mem: "1G".into(),
            headless: false,
            gpu: String::new(), // virtio-gpu unless `--gpu std`, see qemu::qemu_args
            disk: String::new(),
            audio: String::new(),
            force: false,
            net: "user".into(),
            board: String::new(),
            extra: vec![],
            positional: vec![],
            timeout: 120,
            only: vec![],
            skip: vec![],
            list: false,
            no_build: false,
            out: String::new(),
        }
    }
}

impl Opts {
    /// The architectures selected with `--arch` (`all` = both).
    pub fn arches(&self) -> Vec<Arch> {
        if self.all_arch { Arch::ALL.to_vec() } else { vec![self.arch] }
    }
}

pub fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

/// Cargo's target directory, as Cargo itself resolves it (`CARGO_TARGET_DIR`
/// or `build.target-dir` in any Cargo config file can move it away from
/// `target/`).
pub fn target_dir() -> PathBuf {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let out = Command::new("cargo").args(["metadata", "--format-version", "1", "--no-deps"]).current_dir(root()).output();
        out.ok()
            .and_then(|o| json_string_field(&String::from_utf8_lossy(&o.stdout), "target_directory"))
            .map(PathBuf::from)
            .unwrap_or_else(|| root().join("target"))
    })
    .clone()
}

/// The value of the first `"key":"string"` in a JSON text (enough for
/// `cargo metadata`, without a JSON library).
fn json_string_field(json: &str, key: &str) -> Option<String> {
    let start = json.find(&format!("\"{key}\":\""))? + key.len() + 4;
    let mut out = String::new();
    let mut chars = json[start..].chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                }
                other => out.push(other), // \" \\ \/
            },
            c => out.push(c),
        }
    }
    None
}

static SUITE_IMAGES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The test suite uses its own writable images (`suite-…`), so a machine
/// started with `cargo gom run` can stay open while the suite runs: two QEMUs
/// writing one ext4 image corrupt it.
pub fn use_suite_images() {
    SUITE_IMAGES.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// A writable image in build/: `name` as given, or `suite-name` during the suite.
pub fn image_path(name: &str) -> PathBuf {
    let prefix = if SUITE_IMAGES.load(std::sync::atomic::Ordering::Relaxed) { "suite-" } else { "" };
    build_dir().join(format!("{prefix}{name}"))
}

pub fn build_dir() -> PathBuf {
    let d = root().join("build");
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Run a command; exit with an error message if it cannot start or fails.
/// `cargo gom lint`: the checks CI runs before anything is built, so a push
/// does not fail on them.
fn lint() {
    let mut c = Command::new("cargo");
    c.current_dir(root()).args(["fmt", "--all", "--check"]);
    run_cmd(&mut c);
    for a in Arch::ALL {
        let mut c = Command::new("cargo");
        c.current_dir(root()).args(["clippy", "-p", "kernel", "--target", a.kernel_target(), "--release", "--", "-D", "warnings"]);
        run_cmd(&mut c);
    }
    println!("lint: ok (rustfmt, clippy on the kernel for x86_64 and aarch64)");
}

/// `cargo gom cc`: build the C library, then compile and link the files.
fn cc_command(o: &Opts) {
    if o.positional.is_empty() {
        eprintln!("usage: cargo gom cc [--arch A] [-o OUT] FILE.c... [-- clang options]");
        exit(2);
    }
    if !cc::available() {
        eprintln!("clang and ld.lld are needed (on Windows: inside WSL)");
        exit(1);
    }
    let srcs: Vec<PathBuf> = o.positional.iter().map(PathBuf::from).collect();
    for a in o.arches() {
        let mut c = Command::new("cargo");
        c.current_dir(root()).args(["build", "-p", "clib", "--target", a.user_target()]);
        if o.release {
            c.arg("--release");
        }
        c.env("RUSTFLAGS", image::user_rustflags(a));
        run_cmd(&mut c);
        let stem = srcs[0].file_stem().and_then(|s| s.to_str()).unwrap_or("a.out").to_string();
        let out = if o.out.is_empty() {
            build_dir().join(format!("c-{}", a.name())).join(stem)
        } else if o.all_arch {
            PathBuf::from(format!("{}-{}", o.out, a.name()))
        } else {
            PathBuf::from(&o.out)
        };
        if let Some(d) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
            let _ = std::fs::create_dir_all(d);
        }
        if let Err(e) = cc::build(a, o.release, &srcs, &out, &o.extra) {
            eprintln!("{e}");
            exit(1);
        }
        println!("built {} ({}); copy it to /home/apps with: cargo gom put --arch {} {} /apps/", out.display(), a.name(), a.name(), out.display());
    }
}

pub fn run_cmd(cmd: &mut Command) {
    let status = cmd.status().unwrap_or_else(|e| {
        eprintln!("failed to run {:?}: {e}", cmd.get_program());
        exit(1)
    });
    if !status.success() {
        eprintln!("command failed: {cmd:?}");
        exit(1);
    }
}

fn split_list(v: &str) -> Vec<String> {
    v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

fn parse_opts(args: &[String]) -> Opts {
    let mut o = Opts::default();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        let mut val = || {
            i += 1;
            args.get(i).cloned().unwrap_or_else(|| {
                eprintln!("missing value for {a}");
                exit(2)
            })
        };
        match a.as_str() {
            "--arch" => {
                let v = val();
                if v == "all" {
                    o.all_arch = true;
                } else {
                    o.arch = Arch::parse(&v);
                }
            }
            "--debug" => o.release = false,
            "--release" => o.release = true,
            "--smp" => o.smp = val().parse().unwrap_or(4),
            "--mem" => o.mem = val(),
            "--headless" => o.headless = true,
            "--gpu" => o.gpu = val(),
            "--disk" => o.disk = val(),
            "--audio" => o.audio = val(),
            "--net" => o.net = val(),
            "--board" => o.board = val(),
            "--force" => o.force = true,
            "--timeout" => o.timeout = val().parse().unwrap_or(120),
            "--only" => o.only = split_list(&val()),
            "--skip" => o.skip = split_list(&val()),
            "--list" => o.list = true,
            "--no-build" => o.no_build = true,
            "-o" | "--out" => o.out = val(),
            "--" => {
                o.extra = args[i + 1..].to_vec();
                break;
            }
            _ if a.starts_with("--") => {
                eprintln!("unknown option {a}");
                exit(2)
            }
            _ => o.positional.push(a.clone()),
        }
        i += 1;
    }
    if o.positional.iter().any(|p| p == "all") {
        o.all_arch = true;
    }
    o
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().cloned() else {
        println!("usage: cargo gom <build|run|debug|test|suite|lint|image|disk|put|cat|cc|new-app|clean> [options]");
        println!("see gom/src/main.rs for options");
        exit(0)
    };
    let opts = parse_opts(&args[1..]);
    match cmd.as_str() {
        "build" => {
            for a in opts.arches() {
                image::build_all(a, &opts);
            }
        }
        "image" if opts.board == "rpi4" => {
            image::make_rpi4_image(&opts);
        }
        "image" => {
            if !opts.board.is_empty() {
                eprintln!("unknown board '{}' (supported: rpi4)", opts.board);
                exit(2);
            }
            for a in opts.arches() {
                image::make_boot_image(a, image::boot_entry_from_env());
            }
        }
        "disk" => {
            for a in opts.arches() {
                image::make_data_disk(a, opts.force);
            }
        }
        "cc" => cc_command(&opts),
        "std" => {
            for a in opts.arches() {
                for (n, p) in stdport::build(a, opts.release) {
                    println!("built {n} for {} ({})", a.name(), p.display());
                }
            }
        }
        "lint" => lint(),
        "put" => {
            let Some((dst, srcs)) = opts.positional.split_last().filter(|(_, s)| !s.is_empty()) else {
                eprintln!("usage: cargo gom put [--arch A] FILE... DEST");
                exit(2)
            };
            let srcs: Vec<PathBuf> = srcs.iter().map(PathBuf::from).collect();
            for a in opts.arches() {
                image::make_data_disk(a, false);
                image::put_files(a, &srcs, dst);
            }
        }
        "cat" => {
            let Some(p) = opts.positional.first() else {
                eprintln!("usage: cargo gom cat [--arch A] PATH");
                exit(2)
            };
            if !image::cat_file(opts.arch, p) {
                exit(1);
            }
        }
        "run" if opts.board == "rpi4" => {
            image::build_all(Arch::Aarch64, &opts);
            image::make_rpi4_image(&opts);
            qemu::run(Arch::Aarch64, &opts, false);
        }
        "run" | "debug" => {
            image::build_all(opts.arch, &opts);
            image::make_data_disk(opts.arch, false);
            qemu::run(opts.arch, &opts, cmd == "debug");
        }
        "test" => {
            let mut ok = true;
            if opts.board == "rpi4" {
                image::build_all(Arch::Aarch64, &opts);
                image::make_rpi4_image(&opts);
                ok &= qemu::smoke_test(Arch::Aarch64, &opts);
            } else {
                for a in opts.arches() {
                    image::build_all(a, &opts);
                    image::make_data_disk(a, false);
                    ok &= qemu::smoke_test(a, &opts);
                }
            }
            if !ok {
                exit(1);
            }
        }
        "suite" => {
            if !suite::run(&opts) {
                exit(1);
            }
        }
        "new-app" => {
            let Some(name) = opts.positional.first() else {
                eprintln!("usage: cargo gom new-app NAME");
                exit(2)
            };
            image::new_app(name);
        }
        "clean" => {
            let _ = std::fs::remove_dir_all(root().join("build"));
            run_cmd(Command::new("cargo").arg("clean").current_dir(root()));
        }
        _ => {
            eprintln!("unknown command {cmd}");
            exit(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(args: &[&str]) -> Opts {
        parse_opts(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn parses_common_options() {
        let o = opts(&["--arch", "arm64", "--smp", "2", "--mem", "2G", "--headless", "--timeout", "300", "--", "-d", "int"]);
        assert_eq!(o.arch, Arch::Aarch64);
        assert_eq!(o.smp, 2);
        assert_eq!(o.mem, "2G");
        assert!(o.headless);
        assert_eq!(o.timeout, 300);
        assert_eq!(o.extra, ["-d", "int"]);
    }

    #[test]
    fn arch_all_and_lists() {
        let o = opts(&["--arch", "all", "--only", "boot, tls-terminal,", "--skip", "stress"]);
        assert_eq!(o.arches(), Arch::ALL.to_vec());
        assert_eq!(o.only, ["boot", "tls-terminal"]);
        assert_eq!(o.skip, ["stress"]);
        assert!(opts(&["all"]).all_arch);
        assert_eq!(opts(&[]).arches(), vec![Arch::X86_64]);
    }

    #[test]
    fn json_field() {
        let j = r#"{"packages":[],"target_directory":"C:\\Users\\a\\cargo-target","version":1}"#;
        assert_eq!(json_string_field(j, "target_directory").as_deref(), Some(r"C:\Users\a\cargo-target"));
        assert_eq!(json_string_field(r#"{"k":"a\"b\u0041"}"#, "k").as_deref(), Some("a\"bA"));
        assert_eq!(json_string_field(r#"{"k":"unterminated"#, "k"), None);
        assert_eq!(json_string_field("{}", "k"), None);
        assert!(target_dir().is_absolute());
    }

    #[test]
    fn bad_numbers_fall_back_to_defaults() {
        let o = opts(&["--smp", "many", "--timeout", "-1"]);
        assert_eq!(o.smp, 4);
        assert_eq!(o.timeout, 120);
    }
}
