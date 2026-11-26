//! Compile doomgeneric (third_party/doomgeneric/src) and the small C library
//! in libc/ with clang into a static library that is linked into the app.

use std::env;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let target = env::var("TARGET").unwrap();
    let doom_src = manifest.join("../../third_party/doomgeneric/src");
    let libc_dir = manifest.join("libc");

    let triple = if target.starts_with("x86_64") {
        "x86_64-unknown-none-elf"
    } else if target.starts_with("aarch64") {
        "aarch64-unknown-none-elf"
    } else {
        panic!("doom: unsupported target {target}");
    };

    let mut sources: Vec<PathBuf> = std::fs::read_dir(&doom_src)
        .expect("third_party/doomgeneric/src missing")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "c"))
        .collect();
    sources.sort();
    sources.push(libc_dir.join("libc.c"));
    sources.push(manifest.join("c/i_ochresound.c"));

    println!("cargo:rerun-if-changed={}", doom_src.display());
    println!("cargo:rerun-if-changed={}", libc_dir.display());
    println!("cargo:rerun-if-changed={}", manifest.join("c").display());
    for s in &sources {
        println!("cargo:rerun-if-changed={}", s.display());
    }
    if let Ok(rd) = std::fs::read_dir(&doom_src) {
        for e in rd.flatten() {
            println!("cargo:rerun-if-changed={}", e.path().display());
        }
    }
    println!("cargo:rerun-if-changed={}", libc_dir.join("include").display());
    println!("cargo:rerun-if-env-changed=CC_DOOM");

    let cc = env::var("CC_DOOM").unwrap_or_else(|_| "clang".into());
    let mut flags: Vec<String> = [
        "-target",
        triple,
        "-O2",
        "-std=gnu11",
        "-nostdlibinc",
        "-fno-stack-protector",
        "-fno-pic",
        "-fno-pie",
        "-fcommon",
        "-fwrapv",
        "-fno-strict-aliasing",
        "-fno-omit-frame-pointer",
        "-ffunction-sections",
        "-fdata-sections",
        "-fno-asynchronous-unwind-tables",
        "-w",
        "-DDOOMGENERIC_RESX=320",
        "-DDOOMGENERIC_RESY=200",
        "-D_OCHRE",
        "-DFEATURE_SOUND",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    flags.push(format!("-I{}", libc_dir.join("include").display()));
    flags.push(format!("-I{}", doom_src.display()));
    if triple.starts_with("aarch64") {
        flags.push("-march=armv8-a+simd".into());
    } else {
        flags.push("-march=x86-64".into());
        flags.push("-mno-red-zone".into());
    }

    // Compile in parallel, but stay within the job budget cargo gives us.
    let jobs: usize = env::var("NUM_JOBS").ok().and_then(|s| s.parse().ok()).unwrap_or(2).max(1);
    let mut objs = Vec::new();
    let mut running: Vec<(Child, PathBuf)> = Vec::new();
    let wait_one = |running: &mut Vec<(Child, PathBuf)>| {
        let (mut ch, src) = running.remove(0);
        let st = ch.wait().expect("waiting for clang");
        if !st.success() {
            panic!("clang failed on {}", src.display());
        }
    };
    for src in &sources {
        let obj = out.join(format!("{}.o", src.file_stem().unwrap().to_string_lossy()));
        if running.len() >= jobs {
            wait_one(&mut running);
        }
        let ch = Command::new(&cc)
            .args(&flags)
            .arg("-c")
            .arg(src)
            .arg("-o")
            .arg(&obj)
            .spawn()
            .unwrap_or_else(|e| panic!("cannot run {cc}: {e} (install clang)"));
        running.push((ch, src.clone()));
        objs.push(obj);
    }
    while !running.is_empty() {
        wait_one(&mut running);
    }

    let lib = out.join("libdoomgeneric.a");
    let _ = std::fs::remove_file(&lib);
    archive(&lib, &objs);
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=doomgeneric");
}

fn archive(lib: &Path, objs: &[PathBuf]) {
    for ar in ["llvm-ar", "llvm-ar-18", "ar"] {
        let ok = Command::new(ar).arg("crs").arg(lib).args(objs).status().map(|s| s.success()).unwrap_or(false);
        if ok {
            return;
        }
    }
    panic!("no working ar (llvm-ar / ar) found");
}
