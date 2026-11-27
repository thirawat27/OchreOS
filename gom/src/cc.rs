//! C programs for Ochre: compiled with clang and linked with ld.lld against
//! the C library (`libs/libc`: `libc.a`, built by Cargo like the apps, and
//! the headers in `libs/libc/include`). See docs/C.md.
//!
//! Every folder `capps/<name>/` holding `.c` files becomes the program
//! `/sys/apps/<name>`. `cargo gom cc` compiles programs of one's own.
//! Without clang and ld.lld on the host (in WSL on Windows) the C programs
//! are left out of the build with a warning.

use std::fs;
use std::path::{Path, PathBuf};

use crate::image::profile;
use crate::{Arch, build_dir, root, target_dir};

/// clang's name for the target: bare-metal ELF with the C calling
/// convention of each architecture (the same one the Rust code uses).
fn clang_target(arch: Arch) -> &'static str {
    match arch {
        Arch::X86_64 => "x86_64-unknown-elf",
        Arch::Aarch64 => "aarch64-unknown-elf",
    }
}

/// Whether clang and ld.lld can be run.
pub fn available() -> bool {
    hostcmd::available("clang") && hostcmd::available("ld.lld")
}

pub fn include_dir() -> PathBuf {
    root().join("libs/libc/include")
}

pub fn libc_archive(arch: Arch, release: bool) -> PathBuf {
    target_dir().join(arch.user_target()).join(profile(release)).join("libc.a")
}

/// The compiler options every C file gets.
pub fn cflags(arch: Arch) -> Vec<String> {
    let mut v: Vec<String> = [
        &format!("--target={}", clang_target(arch)),
        "-O2",
        "-std=gnu17",
        "-fno-pic",
        "-fno-pie",
        "-ffunction-sections",
        "-fdata-sections",
        "-fno-stack-protector",
        "-fno-omit-frame-pointer",
        // math.h reports errors in errno (math_errhandling is MATH_ERRNO);
        // clang's default for bare-metal targets assumes it does not.
        "-fmath-errno",
        "-nostdlibinc",
        "-D__ochre__",
        "-Wall",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    v.push("-isystem".into());
    v.push(hostcmd::path(&include_dir()));
    // Source paths in programs (`assert` messages) relative to the repository,
    // not the build machine's folders.
    v.push(format!("-ffile-prefix-map={}/=", hostcmd::path(&root())));
    v
}

/// Compile `sources` (C files; `.o` and `.a` files are linked as they are)
/// into the program `out`. `extra`: more compiler options.
pub fn build(arch: Arch, release: bool, sources: &[PathBuf], out: &Path, extra: &[String]) -> Result<(), String> {
    let libc = libc_archive(arch, release);
    if !libc.exists() {
        return Err(format!("{} is missing (cargo gom build builds it)", libc.display()));
    }
    // Objects under build/, whatever `out` is.
    let objdir = build_dir().join(format!("c-{}", arch.name())).join("obj").join(out.file_name().unwrap_or_default());
    fs::create_dir_all(&objdir).map_err(|e| format!("{}: {e}", objdir.display()))?;
    let mut objs = Vec::new();
    for src in sources {
        let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("");
        if ext == "o" || ext == "a" {
            objs.push(src.clone());
            continue;
        }
        let obj = objdir.join(format!("{}.o", src.file_stem().and_then(|s| s.to_str()).unwrap_or("x")));
        let mut c = hostcmd::command("clang");
        c.args(cflags(arch)).args(extra).arg("-c").arg(hostcmd::path(src)).arg("-o").arg(hostcmd::path(&obj));
        let st = c.status().map_err(|e| format!("cannot run clang: {e}"))?;
        if !st.success() {
            return Err(format!("clang failed on {}", src.display()));
        }
        objs.push(obj);
    }
    let ld = root().join(format!("libs/rt/link-{}.ld", arch.name()));
    let mut c = hostcmd::command("ld.lld");
    c.args(["-static", "-nostdlib", "--gc-sections", "-z", "noexecstack"]).arg(format!("-T{}", hostcmd::path(&ld))).arg("-o").arg(hostcmd::path(out));
    for o in &objs {
        c.arg(hostcmd::path(o));
    }
    c.arg(hostcmd::path(&libc));
    let st = c.status().map_err(|e| format!("cannot run ld.lld: {e}"))?;
    if !st.success() {
        return Err(format!("linking {} failed", out.display()));
    }
    Ok(())
}

/// The C sources of `dir`, sorted.
fn sources(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> =
        fs::read_dir(dir).map(|r| r.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "c")).collect()).unwrap_or_default();
    v.sort();
    v
}

/// Build every program in `capps/`; returns (name, binary).
pub fn build_programs(arch: Arch, release: bool) -> Vec<(String, PathBuf)> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(root().join("capps")).map(|r| r.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()).unwrap_or_default();
    dirs.sort();
    dirs.retain(|d| !sources(d).is_empty());
    if dirs.is_empty() {
        return vec![];
    }
    if !available() {
        eprintln!("warning: clang and ld.lld are not installed: the C programs ({}) are left out", dirs.len());
        return vec![];
    }
    let outdir = build_dir().join(format!("c-{}", arch.name()));
    let _ = fs::create_dir_all(&outdir);
    let mut built = Vec::new();
    for d in dirs {
        let name = d.file_name().unwrap().to_string_lossy().to_string();
        let out = outdir.join(&name);
        if let Err(e) = build(arch, release, &sources(&d), &out, &[]) {
            eprintln!("C program {name}: {e}");
            std::process::exit(1);
        }
        built.push((name, out));
    }
    built
}
