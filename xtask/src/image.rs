//! Building the kernel, applications, initrd and disk images.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::tar::Tar;
use crate::{Arch, Opts, build_dir, root, run_cmd};

pub fn profile(release: bool) -> &'static str {
    if release { "release" } else { "debug" }
}

pub fn build_kernel(arch: Arch, release: bool) -> PathBuf {
    let mut c = Command::new("cargo");
    c.current_dir(root()).args(["build", "-p", "kernel", "--target", arch.kernel_target()]);
    if release {
        c.arg("--release");
    } else {
        c.args(["--features", "kernel/debug-checks"]);
    }
    run_cmd(&mut c);
    root().join("target").join(arch.kernel_target()).join(profile(release)).join("kernel")
}

/// All application crates under `apps/`.
pub fn app_names() -> Vec<String> {
    let mut v = Vec::new();
    if let Ok(rd) = fs::read_dir(root().join("apps")) {
        for e in rd.flatten() {
            if e.path().join("Cargo.toml").exists() {
                v.push(e.file_name().to_string_lossy().to_string());
            }
        }
    }
    v.sort();
    v
}

pub fn build_apps(arch: Arch, release: bool) -> Vec<(String, PathBuf)> {
    let names = app_names();
    if names.is_empty() {
        return vec![];
    }
    let r = root();
    let target = arch.user_target();
    let ld = r.join(format!("libs/rt/link-{}.ld", arch.name()));
    let mut c = Command::new("cargo");
    c.current_dir(&r).arg("build").arg("--target").arg(&target);
    if release {
        c.arg("--release");
    }
    for n in &names {
        c.arg("-p").arg(n);
    }
    let mut flags = format!("-C link-arg=-T{} -C relocation-model=static -C force-frame-pointers=yes", ld.display());
    match arch {
        Arch::X86_64 => flags.push_str(
            " -C target-feature=+crt-static -C linker=rust-lld -C linker-flavor=ld.lld -C link-arg=-nostdlib -C link-self-contained=no",
        ),
        Arch::Aarch64 => flags.push_str(" -C target-feature=+neon"),
    }
    c.env("RUSTFLAGS", flags);
    run_cmd(&mut c);
    let out = r.join("target").join(target).join(profile(release));
    names.into_iter().map(|n| (n.clone(), out.join(&n))).collect()
}

fn add_tree(tar: &mut Tar, src: &Path, prefix: &str) {
    let mut entries: Vec<_> = fs::read_dir(src).map(|r| r.flatten().collect()).unwrap_or_default();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let path = format!("{}/{}", prefix, name);
        if e.path().is_dir() {
            tar.add_dir(&path);
            add_tree(tar, &e.path(), &path);
        } else {
            tar.add_file(&path, &fs::read(e.path()).unwrap());
        }
    }
}

/// Strip debug info from an app (they are ~10x smaller without it). Uses
/// rust-objcopy/llvm-objcopy if available; returns None otherwise.
fn strip(path: &Path) -> Option<Vec<u8>> {
    let out = path.with_extension("stripped");
    for tool in ["rust-objcopy", "llvm-objcopy", "objcopy"] {
        let ok = Command::new(tool).arg("--strip-debug").arg(path).arg(&out).stderr(std::process::Stdio::null()).status().map(|s| s.success()).unwrap_or(false);
        if ok {
            return fs::read(&out).ok();
        }
    }
    None
}

pub fn build_initrd(arch: Arch, apps: &[(String, PathBuf)]) -> PathBuf {
    let mut tar = Tar::new();
    tar.add_dir("apps");
    for (name, path) in apps {
        if name == "doom" && !path.exists() {
            continue;
        }
        let data = strip(path).unwrap_or_else(|| fs::read(path).unwrap_or_else(|e| panic!("missing app binary {}: {e}", path.display())));
        tar.add_file(&format!("apps/{name}"), &data);
    }
    // Static assets (fonts, icons, sounds, dictionaries, translations).
    add_tree(&mut tar, &root().join("assets"), "");
    tar.add_file("version.txt", format!("Ochre 0.1 ({})\n", arch.name()).as_bytes());
    let out = build_dir().join(format!("initrd-{}.tar", arch.name()));
    fs::write(&out, tar.finish()).unwrap();
    out
}

const LIMINE_CONF: &str = "timeout: 1
interface_branding: Ochre OS
interface_branding_colour: 6

/Ochre OS
    protocol: limine
    path: boot():/boot/kernel
    module_path: boot():/boot/initrd.tar
    module_cmdline: initrd
    resolution: 1280x800x32

/Ochre OS (safe mode: 1 CPU)
    protocol: limine
    path: boot():/boot/kernel
    cmdline: nosmp
    module_path: boot():/boot/initrd.tar
    module_cmdline: initrd
    resolution: 1280x800x32
";

fn limine_dir() -> PathBuf {
    root().join("third_party/limine")
}

fn limine_tool() -> PathBuf {
    let out = build_dir().join("limine-tool");
    if !out.exists() {
        run_cmd(Command::new("cc").args(["-O2", "-std=c99", "-o"]).arg(&out).arg(limine_dir().join("limine.c")).current_dir(limine_dir()));
    }
    out
}

pub fn make_boot_image(arch: Arch) -> PathBuf {
    let b = build_dir();
    let kernel = b.join(format!("kernel-{}", arch.name()));
    let initrd = b.join(format!("initrd-{}.tar", arch.name()));
    match arch {
        Arch::X86_64 => {
            let iso_root = b.join("iso-x86_64");
            let _ = fs::remove_dir_all(&iso_root);
            fs::create_dir_all(iso_root.join("boot/limine")).unwrap();
            fs::create_dir_all(iso_root.join("EFI/BOOT")).unwrap();
            fs::copy(&kernel, iso_root.join("boot/kernel")).unwrap();
            fs::copy(&initrd, iso_root.join("boot/initrd.tar")).unwrap();
            fs::write(iso_root.join("boot/limine/limine.conf"), LIMINE_CONF).unwrap();
            for f in ["limine-bios.sys", "limine-bios-cd.bin", "limine-uefi-cd.bin"] {
                fs::copy(limine_dir().join(f), iso_root.join("boot/limine").join(f)).unwrap();
            }
            fs::copy(limine_dir().join("BOOTX64.EFI"), iso_root.join("EFI/BOOT/BOOTX64.EFI")).unwrap();
            let iso = b.join("ochre-x86_64.iso");
            run_cmd(
                Command::new("xorriso")
                    .args(["-as", "mkisofs", "-quiet", "-R", "-r", "-J", "-b", "boot/limine/limine-bios-cd.bin"])
                    .args(["-no-emul-boot", "-boot-load-size", "4", "-boot-info-table", "-hfsplus"])
                    .args(["-apm-block-size", "2048", "--efi-boot", "boot/limine/limine-uefi-cd.bin"])
                    .args(["-efi-boot-part", "--efi-boot-image", "--protective-msdos-label"])
                    .arg(&iso_root)
                    .arg("-o")
                    .arg(&iso),
            );
            run_cmd(Command::new(limine_tool()).arg("bios-install").arg(&iso).stdout(std::process::Stdio::null()));
            iso
        }
        Arch::Aarch64 => {
            let img = b.join("ochre-aarch64.img");
            let size_mb = 64 + (fs::metadata(&initrd).map(|m| m.len()).unwrap_or(0) / (1 << 20)) * 2;
            let size = size_mb << 20;
            gpt_image(&img, size, true);
            let part = "@@1048576";
            let spec = format!("{}{}", img.display(), part);
            let sectors = (size - (1 << 20) - 34 * 512) / 512;
            mtools("mformat", &["-i", &spec, "-F", "-v", "OCHRE BOOT", "-T", &sectors.to_string(), "-h", "64", "-s", "32", "::"]);
            for d in ["::/EFI", "::/EFI/BOOT", "::/boot", "::/boot/limine"] {
                mtools("mmd", &["-i", &spec, d]);
            }
            mcopy(&spec, &limine_dir().join("BOOTAA64.EFI"), "::/EFI/BOOT/BOOTAA64.EFI");
            mcopy(&spec, &kernel, "::/boot/kernel");
            mcopy(&spec, &initrd, "::/boot/initrd.tar");
            let conf = b.join("limine.conf");
            fs::write(&conf, LIMINE_CONF).unwrap();
            mcopy(&spec, &conf, "::/boot/limine/limine.conf");
            img
        }
    }
}

fn mtools(tool: &str, args: &[&str]) {
    run_cmd(Command::new(tool).args(args).env("MTOOLS_SKIP_CHECK", "1"));
}

fn mcopy(spec: &str, src: &Path, dst: &str) {
    run_cmd(Command::new("mcopy").arg("-o").arg("-i").arg(spec).arg(src).arg(dst).env("MTOOLS_SKIP_CHECK", "1"));
}

pub fn build_all(arch: Arch, o: &Opts) {
    let k = build_kernel(arch, o.release);
    let apps = build_apps(arch, o.release);
    let b = build_dir();
    fs::copy(&k, b.join(format!("kernel-{}", arch.name()))).unwrap();
    build_initrd(arch, &apps);
    let img = make_boot_image(arch);
    println!("built {} ({} apps)", img.display(), apps.len());
}

// ---- partition tables ------------------------------------------------------------

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn guid(s: &str) -> [u8; 16] {
    // "xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx" in mixed-endian GPT order
    let h: Vec<u8> = s.split('-').flat_map(|p| (0..p.len()).step_by(2).map(move |i| u8::from_str_radix(&p[i..i + 2], 16).unwrap())).collect();
    let mut g = [0u8; 16];
    g[0..4].copy_from_slice(&[h[3], h[2], h[1], h[0]]);
    g[4..6].copy_from_slice(&[h[5], h[4]]);
    g[6..8].copy_from_slice(&[h[7], h[6]]);
    g[8..16].copy_from_slice(&h[8..16]);
    g
}

/// Write a GPT disk with one partition starting at 1 MiB filling the disk.
fn gpt_image(path: &Path, size: u64, esp: bool) {
    let sectors = size / 512;
    let mut d = vec![0u8; size as usize];
    // Protective MBR
    d[446 + 4] = 0xee;
    d[446 + 1] = 0;
    d[446 + 2] = 2;
    d[446 + 8..446 + 12].copy_from_slice(&1u32.to_le_bytes());
    d[446 + 12..446 + 16].copy_from_slice(&((sectors - 1).min(0xffff_ffff) as u32).to_le_bytes());
    d[510] = 0x55;
    d[511] = 0xaa;
    let first = 2048u64;
    let last = sectors - 34;
    // Partition entry array (128 entries * 128 bytes)
    let mut entries = vec![0u8; 128 * 128];
    let ptype = if esp { guid("C12A7328-F81F-11D2-BA4B-00A0C93EC93B") } else { guid("EBD0A0A2-B9E5-4433-87C0-68B6B72699C7") };
    entries[0..16].copy_from_slice(&ptype);
    entries[16..32].copy_from_slice(&guid("4F434852-4520-4F53-8042-4F4F54303031"));
    entries[32..40].copy_from_slice(&first.to_le_bytes());
    entries[40..48].copy_from_slice(&last.to_le_bytes());
    let name: Vec<u16> = (if esp { "EFI System" } else { "Ochre Data" }).encode_utf16().collect();
    for (i, c) in name.iter().enumerate() {
        entries[56 + i * 2..58 + i * 2].copy_from_slice(&c.to_le_bytes());
    }
    let ecrc = crc32(&entries);
    let mk_header = |my: u64, alt: u64, ent_lba: u64| {
        let mut h = vec![0u8; 92];
        h[0..8].copy_from_slice(b"EFI PART");
        h[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
        h[12..16].copy_from_slice(&92u32.to_le_bytes());
        h[24..32].copy_from_slice(&my.to_le_bytes());
        h[32..40].copy_from_slice(&alt.to_le_bytes());
        h[40..48].copy_from_slice(&first.to_le_bytes());
        h[48..56].copy_from_slice(&last.to_le_bytes());
        h[56..72].copy_from_slice(&guid("0C4E5245-0000-4000-8000-4F4348524530"));
        h[72..80].copy_from_slice(&ent_lba.to_le_bytes());
        h[80..84].copy_from_slice(&128u32.to_le_bytes());
        h[84..88].copy_from_slice(&128u32.to_le_bytes());
        h[88..92].copy_from_slice(&ecrc.to_le_bytes());
        let c = crc32(&h);
        h[16..20].copy_from_slice(&c.to_le_bytes());
        h
    };
    let primary = mk_header(1, sectors - 1, 2);
    let backup = mk_header(sectors - 1, 1, sectors - 33);
    d[512..512 + 92].copy_from_slice(&primary);
    d[1024..1024 + entries.len()].copy_from_slice(&entries);
    let be = ((sectors - 33) * 512) as usize;
    d[be..be + entries.len()].copy_from_slice(&entries);
    let bh = ((sectors - 1) * 512) as usize;
    d[bh..bh + 92].copy_from_slice(&backup);
    fs::write(path, d).unwrap();
}

/// Disk with an MBR and one FAT32 partition (type 0x0C) at 1 MiB.
fn mbr_image(path: &Path, size: u64) {
    let sectors = size / 512;
    let mut f = fs::File::create(path).unwrap();
    use std::io::{Seek, SeekFrom, Write};
    let mut mbr = [0u8; 512];
    let e = 446;
    mbr[e + 4] = 0x0c;
    mbr[e + 1] = 0xfe;
    mbr[e + 2] = 0xff;
    mbr[e + 3] = 0xff;
    mbr[e + 5] = 0xfe;
    mbr[e + 6] = 0xff;
    mbr[e + 7] = 0xff;
    mbr[e + 8..e + 12].copy_from_slice(&2048u32.to_le_bytes());
    mbr[e + 12..e + 16].copy_from_slice(&((sectors - 2048) as u32).to_le_bytes());
    mbr[440..444].copy_from_slice(&0x4f43_4852u32.to_le_bytes());
    mbr[510] = 0x55;
    mbr[511] = 0xaa;
    f.write_all(&mbr).unwrap();
    f.seek(SeekFrom::Start(size - 1)).unwrap();
    f.write_all(&[0]).unwrap();
}

pub fn data_disk_path(arch: Arch) -> PathBuf {
    build_dir().join(format!("home-{}.img", arch.name()))
}

pub fn make_data_disk(arch: Arch, force: bool) {
    let p = data_disk_path(arch);
    if p.exists() && !force {
        install_doom_wad(&p);
        return;
    }
    let size: u64 = 256 << 20;
    mbr_image(&p, size);
    let spec = format!("{}@@1048576", p.display());
    let sectors = (size - (1 << 20)) / 512;
    mtools("mformat", &["-i", &spec, "-F", "-v", "OCHRE HOME", "-T", &sectors.to_string(), "-h", "64", "-s", "32", "-H", "2048", "::"]);
    for d in ["::/Documents", "::/Pictures", "::/apps", "::/Music"] {
        mtools("mmd", &["-i", &spec, d]);
    }
    let readme = build_dir().join("welcome.txt");
    fs::write(
        &readme,
        "Welcome to Ochre OS!\r\n\r\nFiles in /home are stored on disk and survive a reboot.\r\nยินดีต้อนรับสู่ Ochre OS\r\n",
    )
    .unwrap();
    mcopy(&spec, &readme, "::/Documents/welcome.txt");
    let wav = root().join("assets/sounds/chime.wav");
    if wav.exists() {
        mcopy(&spec, &wav, "::/Music/chime.wav");
    }
    install_doom_wad(&p);
    println!("created data disk {}", p.display());
}

/// The DOOM IWAD to put on the data disk: `$OCHRE_DOOM_WAD`, `build/doom1.wad`
/// or one installed by the host's package manager (doom-wad-shareware,
/// freedoom). WADs are never committed and never go into the initrd.
fn doom_wad() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("OCHRE_DOOM_WAD").filter(|p| !p.is_empty()) {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
        eprintln!("warning: OCHRE_DOOM_WAD={} does not exist", p.display());
        return None;
    }
    let local = build_dir().join("doom1.wad");
    if local.is_file() {
        return Some(local);
    }
    let sys = Path::new("/usr/share/games/doom");
    let mut found: Vec<PathBuf> = fs::read_dir(sys)
        .map(|r| r.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("wad")) && p.is_file()).collect())
        .unwrap_or_default();
    let rank = |p: &PathBuf| {
        let n = p.file_name().unwrap().to_string_lossy().to_ascii_lowercase();
        ["doom1.wad", "freedoom1.wad", "freedoom2.wad", "doom.wad", "doom2.wad"].iter().position(|w| *w == n).unwrap_or(99)
    };
    found.sort_by_key(|p| (rank(p), p.clone()));
    found.into_iter().next()
}

/// Copy the DOOM WAD (if one is available) to /Games on the data disk.
fn install_doom_wad(disk: &Path) {
    let Some(wad) = doom_wad() else { return };
    let name = wad.file_name().unwrap().to_string_lossy().to_ascii_lowercase();
    let spec = format!("{}@@1048576", disk.display());
    let dst = format!("::/Games/{name}");
    let quiet = |tool: &str, args: &[&str]| {
        Command::new(tool).args(args).env("MTOOLS_SKIP_CHECK", "1").stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().map(|s| s.success()).unwrap_or(false)
    };
    if quiet("mdir", &["-b", "-i", &spec, &dst]) {
        return;
    }
    quiet("mmd", &["-i", &spec, "::/Games"]);
    mcopy(&spec, &wad, &dst);
    println!("copied {} to /home/Games on {}", wad.display(), disk.display());
}

pub fn new_app(name: &str) {
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        eprintln!("invalid app name");
        std::process::exit(2);
    }
    let dir = root().join("apps").join(name);
    if dir.exists() {
        eprintln!("apps/{name} already exists");
        std::process::exit(1);
    }
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\nlicense = \"MIT\"\n\n[[bin]]\nname = \"{name}\"\npath = \"src/main.rs\"\ntest = false\nbench = false\n\n[dependencies]\nrt = {{ path = \"../../libs/rt\" }}\nui = {{ path = \"../../libs/ui\" }}\n"
        ),
    )
    .unwrap();
    fs::write(
        dir.join("src/main.rs"),
        format!(
            r#"#![no_std]
#![no_main]

extern crate alloc;

use ui::{{App, Button, Label, Window}};

rt::entry!(main);

fn main() -> i32 {{
    let mut win = Window::new("{name}", 320, 160);
    let mut label = Label::new(16, 16, "Hello from {name}!");
    let mut button = Button::new(16, 60, 120, 28, "Click me");
    let mut clicks = 0;
    App::run(&mut win, |win, ev| {{
        if button.event(ev) {{
            clicks += 1;
            label.set_text(&alloc::format!("Clicked {{}} times", clicks));
        }}
        win.clear();
        label.draw(win);
        button.draw(win);
        true
    }})
}}
"#
        ),
    )
    .unwrap();
    println!("created apps/{name}. Build with `cargo xtask build`, then copy");
    println!("target/<arch-target>/release/{name} to /home/apps on the Ochre disk or a USB stick.");
}
