//! Build tooling for Ochre: `cargo gom <command>`.
//!
//! Commands:
//!   build   [--arch A] [--debug]            kernel + apps + initrd + boot image
//!   run     [--arch A] [--smp N] [--mem M] [--headless] [--gpu std|virtio] [--disk virtio|ahci|nvme]
//!           (--gpu defaults to virtio on aarch64, std on x86_64)
//!   debug   [--arch A]                      like run, with a GDB stub on :1234, CPU halted
//!   test    [--arch A|all] [--gpu ...]      headless smoke test (serial markers + screenshot)
//!           [--board rpi4]                  ...or boot the RPi4 SD image on an RPi4-like QEMU virt
//!   image   [--arch A] [--board rpi4]       only (re)build the boot image; `--board rpi4`
//!                                           makes a Raspberry Pi 4 SD-card image (build/ochre-rpi4.img)
//!   disk    [--arch A] [--force]            create the ext4 /home data disk
//!   put     [--arch A] FILE... DEST         copy host files into /home on the data disk
//!                                           (DEST is a path in /home, e.g. /certs/ca.pem)
//!   cat     [--arch A] PATH                 print a file from /home on the data disk
//!   new-app NAME                            scaffold an application crate
//!   clean
//!
//! Environment: OCHRE_GIC=2|3, OCHRE_ACPI=off, OCHRE_CPU=<model> (aarch64 QEMU machine),
//! OCHRE_USB_HID=1, OCHRE_AUDIO=<backend>, OCHRE_AUDIO_DEV=hda|virtio|none,
//! OCHRE_AUDIO_WAV=<file>, OCHRE_TEST_MARKERS=a,b, OCHRE_TEST_SCRIPT=<file>,
//! OCHRE_RPI4_FIRMWARE=<dir with the extracted pftf/RPi4 UEFI release>,
//! OCHRE_BOOT_ENTRY=normal|verbose|safe|recovery (default Limine menu entry of the boot image).

mod image;
mod qemu;
mod tar;

use std::path::PathBuf;
use std::process::{Command, exit};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Arch {
    X86_64,
    Aarch64,
}

impl Arch {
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
                eprintln!("unknown arch '{s}' (use x86_64 or aarch64)");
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
    pub force: bool,
    pub net: String,
    pub board: String,
    pub extra: Vec<String>,
    pub positional: Vec<String>,
    pub timeout: u64,
}

pub fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

pub fn build_dir() -> PathBuf {
    let d = root().join("build");
    std::fs::create_dir_all(&d).unwrap();
    d
}

pub fn run_cmd(cmd: &mut Command) {
    let status = cmd.status().unwrap_or_else(|e| {
        eprintln!("failed to run {:?}: {e}", cmd.get_program());
        exit(1)
    });
    if !status.success() {
        eprintln!("command failed: {:?}", cmd);
        exit(1);
    }
}

fn parse_opts(args: &[String]) -> Opts {
    let mut o = Opts {
        arch: Arch::X86_64,
        all_arch: false,
        release: true,
        smp: 4,
        mem: "1G".into(),
        headless: false,
        gpu: String::new(), // per-arch default, see qemu_args
        disk: String::new(),
        force: false,
        net: "user".into(),
        board: String::new(),
        extra: vec![],
        positional: vec![],
        timeout: 120,
    };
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
            "--net" => o.net = val(),
            "--board" => o.board = val(),
            "--force" => o.force = true,
            "--timeout" => o.timeout = val().parse().unwrap_or(120),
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
    o
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().cloned() else {
        println!("usage: cargo gom <build|run|debug|test|image|disk|put|cat|new-app|clean> [options]");
        println!("see gom/src/main.rs for options");
        exit(0)
    };
    let opts = parse_opts(&args[1..]);
    match cmd.as_str() {
        "build" => {
            for a in arches(&opts) {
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
            for a in arches(&opts) {
                image::make_boot_image(a);
            }
        }
        "disk" => {
            for a in arches(&opts) {
                image::make_data_disk(a, opts.force);
            }
        }
        "put" => {
            let Some((dst, srcs)) = opts.positional.split_last().filter(|(_, s)| !s.is_empty()) else {
                eprintln!("usage: cargo gom put [--arch A] FILE... DEST");
                exit(2)
            };
            let srcs: Vec<PathBuf> = srcs.iter().map(PathBuf::from).collect();
            for a in arches(&opts) {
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
        "run" => {
            image::build_all(opts.arch, &opts);
            image::make_data_disk(opts.arch, false);
            qemu::run(opts.arch, &opts, false);
        }
        "debug" => {
            image::build_all(opts.arch, &opts);
            image::make_data_disk(opts.arch, false);
            qemu::run(opts.arch, &opts, true);
        }
        "test" => {
            let mut ok = true;
            let list = if opts.all_arch || opts.positional.iter().any(|p| p == "all") { vec![Arch::X86_64, Arch::Aarch64] } else { vec![opts.arch] };
            if opts.board == "rpi4" {
                image::build_all(Arch::Aarch64, &opts);
                image::make_rpi4_image(&opts);
                ok &= qemu::smoke_test(Arch::Aarch64, &opts);
            } else {
                for a in list {
                    image::build_all(a, &opts);
                    image::make_data_disk(a, false);
                    ok &= qemu::smoke_test(a, &opts);
                }
            }
            if !ok {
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

fn arches(o: &Opts) -> Vec<Arch> {
    if o.all_arch { vec![Arch::X86_64, Arch::Aarch64] } else { vec![o.arch] }
}
