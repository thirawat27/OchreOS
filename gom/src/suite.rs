//! `cargo gom suite`: the whole test suite.
//!
//! 1. Host unit tests (`cargo test` of the host-buildable crates).
//! 2. Boot cases: every `tests/cases/*.test` file, on each selected
//!    architecture. The two architectures run in parallel (each has its own
//!    disk images); the cases of one architecture run one after another.
//!
//! A case file is a few `key: value` lines, then an optional `script:`
//! section (the UI script, see `qmp::run_script`) and an optional `post:`
//! section (checks on the host after the guest stopped, see
//! `fixtures::post_check`):
//!
//! ```text
//! about: Notepad saves a file that is still there after a reboot
//! arch: all                       (all | x86_64 | aarch64)
//! fixture: fresh-home, http       (see fixtures::setup)
//! machine: usb-hid, wav           (usb-hid usb-hub wav gic2 acpi-off disk=nvme|ide audio=ac97 net=virtio gpu=std smp=1 boot=recovery)
//! markers: selftest: PASS | net: IPv6 link-local
//! after: edge: PASS               (must appear after the script)
//! forbidden: killed               (must never appear)
//! timeout: 240
//! script:
//! key meta_l
//! post:
//! e2fsck-clean
//! ```
//!
//! Markers are separated by ` | `. `${HOST_IP}` and the variables of the
//! fixtures (`${HTTP_PORT}`, ...) are replaced everywhere.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use crate::qemu::{self, Check, Machine};
use crate::{Arch, Opts, build_dir, fixtures, image, root};

/// One boot test case.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Case {
    pub name: String,
    pub about: String,
    pub arches: Vec<Arch>,
    pub fixtures: Vec<String>,
    pub machine: Vec<String>,
    pub markers: Vec<String>,
    pub after: Vec<String>,
    pub forbidden: Vec<String>,
    pub timeout: Option<u64>,
    pub script: String,
    pub post: Vec<String>,
}

/// Parse a case file. `name` is the file name without `.test`.
pub fn parse_case(name: &str, text: &str) -> Result<Case, String> {
    let mut c = Case { name: name.to_string(), arches: Arch::ALL.to_vec(), ..Case::default() };
    #[derive(PartialEq)]
    enum Part {
        Head,
        Script,
        Post,
    }
    let mut part = Part::Head;
    let list = |v: &str, sep: char| -> Vec<String> { v.split(sep).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect() };
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim();
        match line {
            "script:" => {
                part = Part::Script;
                continue;
            }
            "post:" => {
                part = Part::Post;
                continue;
            }
            _ => {}
        }
        match part {
            Part::Script => {
                c.script.push_str(raw);
                c.script.push('\n');
            }
            Part::Post => {
                if !line.is_empty() && !line.starts_with('#') {
                    c.post.push(line.to_string());
                }
            }
            Part::Head => {
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let (k, v) = line.split_once(':').ok_or_else(|| format!("{name}.test:{}: expected `key: value`", n + 1))?;
                let v = v.trim();
                match k.trim() {
                    "about" => c.about = v.to_string(),
                    "arch" => {
                        c.arches = match v {
                            "all" => Arch::ALL.to_vec(),
                            "x86_64" => vec![Arch::X86_64],
                            "aarch64" => vec![Arch::Aarch64],
                            _ => return Err(format!("{name}.test:{}: arch must be all, x86_64 or aarch64", n + 1)),
                        }
                    }
                    "fixture" => c.fixtures = list(v, ','),
                    "machine" => c.machine = list(v, ','),
                    "markers" => c.markers = list(v, '|'),
                    "after" => c.after = list(v, '|'),
                    "forbidden" => c.forbidden = list(v, '|'),
                    "timeout" => c.timeout = Some(v.parse().map_err(|_| format!("{name}.test:{}: bad timeout", n + 1))?),
                    other => return Err(format!("{name}.test:{}: unknown key `{other}`", n + 1)),
                }
            }
        }
    }
    if c.about.is_empty() {
        return Err(format!("{name}.test: missing `about:`"));
    }
    Ok(c)
}

/// Every case in tests/cases, sorted by name.
pub fn load_cases(dir: &Path) -> Result<Vec<Case>, String> {
    let mut v = Vec::new();
    let rd = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "test") {
            let name = p.file_stem().unwrap().to_string_lossy().to_string();
            let text = fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
            v.push(parse_case(&name, &text)?);
        }
    }
    v.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(v)
}

/// Whether `name` is selected by `--only` / `--skip` (exact names or prefixes ending in `*`).
pub fn selected(name: &str, only: &[String], skip: &[String]) -> bool {
    let hit = |pats: &[String]| pats.iter().any(|p| p.strip_suffix('*').map_or(p == name, |pre| name.starts_with(pre)));
    (only.is_empty() || hit(only)) && !hit(skip)
}

/// Machine and options of a case from its `machine:` line, and script
/// variables it sets (`${FWD_PORT}` for `fwd=`).
#[allow(clippy::type_complexity)]
fn configure(case: &Case, arch: Arch, base: &Opts) -> Result<(Opts, Machine, Option<String>, Option<PathBuf>, Vec<(String, String)>), String> {
    let mut o = Opts { arch, timeout: case.timeout.unwrap_or(base.timeout), ..Opts::default() };
    let mut m = Machine { accel: std::env::var("OCHRE_ACCEL").ok().filter(|v| !v.is_empty()), ..Machine::default() };
    let mut boot = None;
    let mut wav = None;
    let mut vars = Vec::new();
    for item in &case.machine {
        match item.split_once('=') {
            Some(("disk", v)) => o.disk = v.into(),
            Some(("net", v)) => {
                crate::qemu::nic_devices(v, arch)?;
                o.net = v.into();
            }
            Some(("cmdline", v)) => {
                // Words for the kernel command line (e.g. `usbnet=rndis`).
                let ok = !v.is_empty() && v.len() <= 64 && v.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"=._-".contains(&c));
                if !ok {
                    return Err(format!("bad kernel command line word '{v}'"));
                }
                m.cmdline = Some(match m.cmdline.take() {
                    Some(c) => format!("{c} {v}"),
                    None => v.to_string(),
                });
            }
            Some(("gpu", v)) => o.gpu = v.into(),
            Some(("smp", v)) => o.smp = v.parse().map_err(|_| format!("bad smp '{v}'"))?,
            Some(("boot", v)) => boot = Some(v.to_string()),
            Some(("audio", v)) => m.audio_dev = Some(v.into()),
            Some(("fwd", v)) => {
                // `fwd=tcp:GUEST`: a free host port reaches the guest's port; the
                // script sees it as ${FWD_PORT}.
                let guest: u16 = v.strip_prefix("tcp:").and_then(|p| p.parse().ok()).filter(|&p| p != 0).ok_or(format!("bad fwd '{v}' (want tcp:PORT)"))?;
                let host = std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map_err(|e| format!("no free host port: {e}"))?.port();
                m.hostfwd.push(format!("tcp:127.0.0.1:{host}-:{guest}"));
                vars.push(("FWD_PORT".to_string(), host.to_string()));
            }
            Some(("disk2", v)) => {
                // A blank extra disk of this many MiB.
                let mb: u64 = v.parse().map_err(|_| format!("bad disk2 size '{v}'"))?;
                let p = crate::qemu::extra_disk_path(arch);
                let _ = fs::remove_file(&p);
                fs::File::create(&p).and_then(|f| f.set_len(mb << 20)).map_err(|e| format!("{}: {e}", p.display()))?;
                m.extra_disk = Some(p);
            }
            Some(("rng", v)) if v == "on" || v == "slow" => m.rng = Some(v.into()),
            Some(("rng", v)) => return Err(format!("bad rng '{v}' (on or slow)")),
            None if item == "rng" => m.rng = Some("on".into()),
            None if item == "sdcard" => m.sdcard = true,
            None if item == "usb-hid" => m.usb_hid = true,
            None if item == "usb-hub" => m.usb_hub = true,
            None if item == "gic2" => m.gic = Some("2".into()),
            None if item == "acpi-off" => m.acpi = Some("off".into()),
            None if item == "wav" => {
                let p = build_dir().join(format!("sound-{}.wav", arch.name()));
                let _ = fs::remove_file(&p);
                m.audio_wav = Some(p.clone());
                wav = Some(p);
            }
            _ => return Err(format!("unknown machine option '{item}'")),
        }
    }
    Ok((o, m, boot, wav, vars))
}

/// Result of one case on one architecture.
struct CaseResult {
    case: String,
    arch: Arch,
    pass: bool,
    secs: u64,
    why: Vec<String>,
}

fn run_case(case: &Case, arch: Arch, base: &Opts) -> CaseResult {
    let t0 = Instant::now();
    let tag = format!("[{}] {}", arch.name(), case.name);
    println!("{tag}: {} ...", case.about);
    let mut why = Vec::new();
    let result = (|| -> Result<(), String> {
        let (o, m, boot, wav, vars) = configure(case, arch, base)?;
        let mut fx = fixtures::setup(arch, &case.fixtures)?;
        fx.vars.extend(vars);
        if boot.is_some() || m.cmdline.is_some() {
            image::make_boot_image_with(arch, boot.clone(), m.cmdline.as_deref());
        }
        image::make_data_disk(arch, false);
        let check = Check {
            markers: case.markers.iter().map(|s| fx.expand(s)).collect(),
            markers_after: case.after.iter().map(|s| fx.expand(s)).collect(),
            // Every case: the kernel's own report of a sleeping lock taken inside a spin lock.
            forbidden: case.forbidden.iter().map(|s| fx.expand(s)).chain(core::iter::once(String::from("BUG: sleeping lock"))).collect(),
            script: (!case.script.trim().is_empty()).then(|| fx.expand(&case.script)),
            recovery_boot: boot.as_deref() == Some("recovery"),
            install_boot: boot.as_deref() == Some("install"),
            ..Check::default()
        };
        let out = qemu::boot_test(arch, &o, &m, &check);
        if boot.is_some() || m.cmdline.is_some() {
            image::make_boot_image(arch, None); // back to the normal default entry
        }
        // Keep the log of every case for the report.
        let _ = fs::write(build_dir().join(format!("suite-{}-{}.log", arch.name(), case.name)), &out.log);
        why.extend(out.failures);
        drop(fx);
        for p in &case.post {
            if let Err(e) = fixtures::post_check(arch, &fx_free_expand(p), wav.as_deref()) {
                why.push(format!("post check `{p}`: {e}"));
            }
        }
        Ok(())
    })();
    if let Err(e) = result {
        why.push(e);
    }
    let pass = why.is_empty();
    println!("{tag}: {}", if pass { "PASS" } else { "FAIL" });
    for w in &why {
        println!("{tag}:   {w}");
    }
    CaseResult { case: case.name.clone(), arch, pass, secs: t0.elapsed().as_secs(), why }
}

/// Post checks only use `${HOST_IP}` (the servers are gone by then).
fn fx_free_expand(s: &str) -> String {
    s.replace("${HOST_IP}", fixtures::HOST_IP)
}

/// Crates whose tests run on the host.
const HOST_CRATES: [&str; 20] = [
    "abi",
    "gfx",
    "text",
    "image",
    "fat",
    "ext4",
    "gpt",
    "sha256",
    "aml",
    "cmath",
    "archive",
    "pkg",
    "chess-rules",
    "web",
    "tls",
    "usbnet",
    "sdcard",
    "browserdata",
    "hostcmd",
    "gom",
];

fn host_tests() -> CaseResult {
    let t0 = Instant::now();
    println!("[host] unit tests: cargo test {}", HOST_CRATES.join(" "));
    let mut c = Command::new("cargo");
    c.current_dir(root()).arg("test");
    for k in HOST_CRATES {
        c.args(["-p", k]);
    }
    let ok = c.status().is_ok_and(|s| s.success());
    println!("[host] unit tests: {}", if ok { "PASS" } else { "FAIL" });
    CaseResult {
        case: "host-unit-tests".into(),
        arch: Arch::X86_64,
        pass: ok,
        secs: t0.elapsed().as_secs(),
        why: if ok { vec![] } else { vec!["cargo test failed".into()] },
    }
}

/// Run the suite; true if everything passed.
pub fn run(o: &Opts) -> bool {
    let cases = match load_cases(&root().join("tests/cases")) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return false;
        }
    };
    crate::use_suite_images();
    let arches = o.arches();
    let chosen: Vec<&Case> = cases.iter().filter(|c| selected(&c.name, &o.only, &o.skip)).collect();
    if o.list {
        for c in &chosen {
            let a: Vec<&str> = c.arches.iter().map(|a| a.name()).collect();
            println!("{:<22} {:<16} {}", c.name, a.join(","), c.about);
        }
        return true;
    }
    if !hostcmd::wsl_ready() {
        eprintln!("WSL is needed on Windows for the image tools (mtools, xorriso, e2fsprogs): install it with a Debian/Ubuntu distribution");
        return false;
    }
    let t0 = Instant::now();
    let mut results = Vec::new();
    if selected("host-unit-tests", &o.only, &o.skip) {
        results.push(host_tests());
    }
    if !o.no_build {
        for &a in &arches {
            image::build_all(a, o);
        }
    }
    // One thread per architecture.
    let per_arch: Vec<Vec<CaseResult>> = std::thread::scope(|s| {
        let handles: Vec<_> = arches
            .iter()
            .map(|&a| {
                let list: Vec<&Case> = chosen.iter().copied().filter(|c| c.arches.contains(&a)).collect();
                s.spawn(move || list.into_iter().map(|c| run_case(c, a, o)).collect::<Vec<_>>())
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap_or_default()).collect()
    });
    results.extend(per_arch.into_iter().flatten());
    report(&results, t0.elapsed().as_secs())
}

/// Print the summary and write build/suite-report.txt.
fn report(results: &[CaseResult], secs: u64) -> bool {
    let mut s = String::from("Ochre test suite\n\n");
    for r in results {
        let arch = if r.case == "host-unit-tests" { "host" } else { r.arch.name() };
        s.push_str(&format!("{:<4} {:<8} {:<24} {:>4} s\n", if r.pass { "PASS" } else { "FAIL" }, arch, r.case, r.secs));
        for w in &r.why {
            s.push_str(&format!("                                   {w}\n"));
        }
    }
    let failed = results.iter().filter(|r| !r.pass).count();
    s.push_str(&format!("\n{} passed, {} failed, {} min {} s\n", results.len() - failed, failed, secs / 60, secs % 60));
    println!("\n{s}");
    let p = build_dir().join("suite-report.txt");
    let _ = fs::write(&p, &s);
    println!("report: {}", p.display());
    failed == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# a comment
about: Something works
arch: aarch64
fixture: fresh-home, http
machine: usb-hid, disk=nvme
markers: selftest: PASS | net: IPv6 link-local
after: edge: PASS
forbidden: killed
timeout: 300
script:
key meta_l
# comments stay in the script
type terminal
post:
e2fsck-clean
home-file /a.txt hi there
";

    #[test]
    fn parses_a_full_case() {
        let c = parse_case("sample", SAMPLE).unwrap();
        assert_eq!(c.about, "Something works");
        assert_eq!(c.arches, vec![Arch::Aarch64]);
        assert_eq!(c.fixtures, ["fresh-home", "http"]);
        assert_eq!(c.machine, ["usb-hid", "disk=nvme"]);
        assert_eq!(c.markers, ["selftest: PASS", "net: IPv6 link-local"]);
        assert_eq!(c.after, ["edge: PASS"]);
        assert_eq!(c.forbidden, ["killed"]);
        assert_eq!(c.timeout, Some(300));
        assert_eq!(c.script, "key meta_l\n# comments stay in the script\ntype terminal\n");
        assert_eq!(c.post, ["e2fsck-clean", "home-file /a.txt hi there"]);
    }

    #[test]
    fn defaults_and_errors() {
        let c = parse_case("min", "about: x\n").unwrap();
        assert_eq!(c.arches, Arch::ALL.to_vec());
        assert!(c.script.is_empty() && c.post.is_empty() && c.timeout.is_none());
        assert!(parse_case("e", "arch: all\n").unwrap_err().contains("missing `about:`"));
        assert!(parse_case("e", "about: x\narch: riscv\n").unwrap_err().contains("arch must be"));
        assert!(parse_case("e", "about: x\ncolour: red\n").unwrap_err().contains("unknown key"));
        assert!(parse_case("e", "about: x\ntimeout: soon\n").unwrap_err().contains("bad timeout"));
        assert!(parse_case("e", "about x\n").unwrap_err().contains("expected `key: value`"));
    }

    #[test]
    fn selection() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(selected("boot", &[], &[]));
        assert!(selected("tls-terminal", &s(&["tls*"]), &[]));
        assert!(!selected("boot", &s(&["tls*"]), &[]));
        assert!(!selected("usb-hub", &[], &s(&["usb*"])));
        assert!(selected("usb-hub", &s(&["usb-hub"]), &s(&["usb-stick"])));
    }

    #[test]
    fn machine_options() {
        let case = Case { machine: vec!["usb-hub".into(), "gic2".into(), "disk=ahci".into(), "smp=1".into(), "boot=safe".into()], ..Case::default() };
        let (o, m, boot, wav, _) = configure(&case, Arch::Aarch64, &Opts::default()).unwrap();
        assert!(m.usb_hub && !m.usb_hid);
        assert_eq!(m.gic.as_deref(), Some("2"));
        assert_eq!((o.disk.as_str(), o.smp), ("ahci", 1));
        assert_eq!(boot.as_deref(), Some("safe"));
        assert!(wav.is_none());
        let bad = Case { machine: vec!["turbo".into()], ..Case::default() };
        assert!(configure(&bad, Arch::X86_64, &Opts::default()).is_err());
        // A forwarded port: a free host port, given to the script.
        let fwd = Case { machine: vec!["fwd=tcp:8090".into()], ..Case::default() };
        let (_, m, _, _, vars) = configure(&fwd, Arch::X86_64, &Opts::default()).unwrap();
        assert_eq!(vars.len(), 1);
        assert_eq!(vars[0].0, "FWD_PORT");
        let host: u16 = vars[0].1.parse().unwrap();
        assert!(host > 0);
        assert_eq!(m.hostfwd, [format!("tcp:127.0.0.1:{host}-:8090")]);
        for bad in ["fwd=udp:53", "fwd=tcp:0", "fwd=tcp:x", "fwd=tcp:70000", "fwd=8090"] {
            let c = Case { machine: vec![bad.into()], ..Case::default() };
            assert!(configure(&c, Arch::X86_64, &Opts::default()).is_err(), "{bad}");
        }
        // Network cards and kernel command line words.
        let net = Case { machine: vec!["net=e1000+usb".into(), "cmdline=usbnet=rndis".into(), "cmdline=verbose".into()], ..Case::default() };
        let (o, m, _, _, _) = configure(&net, Arch::X86_64, &Opts::default()).unwrap();
        assert_eq!(o.net, "e1000+usb");
        assert_eq!(m.cmdline.as_deref(), Some("usbnet=rndis verbose"));
        for bad in ["net=wifi", "net=usb+", "net=", "net=none+usb", "cmdline=", "cmdline=a b", "cmdline=x;reboot", "cmdline=USBNET", "cmdline=\u{e9}"] {
            let c = Case { machine: vec![bad.into()], ..Case::default() };
            assert!(configure(&c, Arch::Aarch64, &Opts::default()).is_err(), "{bad}");
        }
        let rng = Case { machine: vec!["rng".into()], ..Case::default() };
        assert_eq!(configure(&rng, Arch::X86_64, &Opts::default()).unwrap().1.rng.as_deref(), Some("on"));
        let slow = Case { machine: vec!["rng=slow".into()], ..Case::default() };
        assert_eq!(configure(&slow, Arch::Aarch64, &Opts::default()).unwrap().1.rng.as_deref(), Some("slow"));
        let sd = Case { machine: vec!["sdcard".into()], ..Case::default() };
        assert!(configure(&sd, Arch::Aarch64, &Opts::default()).unwrap().1.sdcard);
        for bad in ["rng=fast", "rng=", "rng=on,max-bytes=1", "sdcard=", "sdcard=ro", "sd-card"] {
            let c = Case { machine: vec![bad.into()], ..Case::default() };
            assert!(configure(&c, Arch::X86_64, &Opts::default()).is_err(), "{bad}");
        }
        let long = Case { machine: vec![format!("cmdline={}", "a".repeat(65))], ..Case::default() };
        assert!(configure(&long, Arch::X86_64, &Opts::default()).is_err());
    }

    #[test]
    fn every_case_file_parses() {
        let dir = root().join("tests/cases");
        let cases = load_cases(&dir).unwrap();
        assert!(!cases.is_empty(), "no cases in {}", dir.display());
        for c in &cases {
            for item in &c.machine {
                assert!(configure(c, Arch::X86_64, &Opts::default()).is_ok(), "{}: machine option {item}", c.name);
            }
        }
    }
}
