//! Test fixtures: what a suite case needs around the guest (servers on the
//! host, prepared or damaged disk images) and the host-side checks that run
//! after the guest has stopped.
//!
//! Servers are Python scripts in `tests/fixtures/` and run natively; disk
//! preparation uses the Linux tools through `hostcmd` (WSL on Windows).

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use crate::image::{data_disk_path, ext4_spec, make_data_disk};
use crate::qemu::{sd_card_path, usb_stick_path};
use crate::{Arch, build_dir, root};

/// Address of the host as the guest sees it (QEMU user networking).
pub const HOST_IP: &str = "10.0.2.2";

/// Python on this host.
fn python() -> &'static str {
    if cfg!(windows) { "python" } else { "python3" }
}

fn fixture_script(name: &str) -> PathBuf {
    root().join("tests/fixtures").join(name)
}

/// Fixtures set up for one case; servers stop when this is dropped.
#[derive(Default)]
pub struct Active {
    servers: Vec<Child>,
    /// `${NAME}` substitutions for the case's script, markers and checks.
    pub vars: BTreeMap<String, String>,
}

impl Drop for Active {
    fn drop(&mut self) {
        for c in &mut self.servers {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Active {
    /// Replace `${NAME}` with the fixture variables.
    pub fn expand(&self, s: &str) -> String {
        let mut out = s.to_string();
        for (k, v) in &self.vars {
            out = out.replace(&format!("${{{k}}}"), v);
        }
        out
    }

    /// Start a server script and wait for the `ready` line it prints once
    /// every socket listens. Lines of the form `NAME=value` before it become
    /// variables.
    fn start_server(&mut self, script: &str, args: &[String]) -> Result<(), String> {
        let mut child = Command::new(python())
            .arg(fixture_script(script))
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("cannot start {script}: {e}"))?;
        let out = child.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        self.servers.push(child);
        loop {
            match rx.recv_timeout(Duration::from_secs(60)) {
                Ok(l) if l.trim() == "ready" => return Ok(()),
                Ok(l) => {
                    if let Some((k, v)) = l.trim().split_once('=') {
                        self.vars.insert(k.to_string(), v.to_string());
                    }
                }
                Err(_) => return Err(format!("{script} did not become ready")),
            }
        }
    }
}

/// Set up `names` (a case's `fixture:` line) for `arch`.
pub fn setup(arch: Arch, names: &[String]) -> Result<Active, String> {
    let mut a = Active::default();
    a.vars.insert("HOST_IP".into(), HOST_IP.into());
    // A stick or card from an earlier case must not leak into this one.
    let _ = fs::remove_file(usb_stick_path(arch));
    let _ = fs::remove_file(sd_card_path(arch));
    for n in names {
        match n.as_str() {
            "fresh-home" => make_data_disk(arch, true),
            "http" => a.start_server("http_server.py", &[])?,
            "tls" => {
                let dir = build_dir().join("tls");
                a.start_server("tls_server.py", &["--certs".into(), dir.display().to_string()])?;
                make_data_disk(arch, false);
                crate::image::put_files(arch, &[dir.join("ca.pem")], "/certs/ochre-test-ca.pem");
            }
            "usb-stick" => usb_stick(arch, false)?,
            "usb-stick-dirty" => usb_stick(arch, true)?,
            "sd-card" | "sd-card-hc" => {
                let img = sd_card_path(arch);
                // 64 MiB is a standard-capacity card (byte addresses), 4 GiB
                // (sparse) a high-capacity one (block addresses).
                let mb = if n == "sd-card" { SD_CARD_MB } else { SD_CARD_HC_MB };
                fat_image(&img, mb, "OCHRESD", "hello-from-sd")?;
                // For QMP's blockdev-change-medium (a JSON string).
                a.vars.insert("SD_IMG_JSON".into(), img.display().to_string().replace('\\', "\\\\"));
            }
            "home-errors" => damage_home(arch)?,
            "foreign-owners" => foreign_owners(arch)?,
            "pkg-repo" => {
                let dir = pkg_repos(arch)?;
                a.start_server("static_server.py", &[dir.display().to_string()])?;
            }
            other => return Err(format!("unknown fixture '{other}'")),
        }
    }
    Ok(a)
}

/// Size of the test USB stick.
const USB_STICK_MB: u64 = 64;

/// Size of the test SD card (QEMU wants a power of two).
const SD_CARD_MB: u64 = 64;
const SD_CARD_HC_MB: u64 = 4096;

/// A FAT32 image of `mb` MiB labelled `label` with `/hello.txt` holding `text`.
fn fat_image(img: &Path, mb: u64, label: &str, text: &str) -> Result<(), String> {
    let f = fs::File::create(img).map_err(|e| e.to_string())?;
    f.set_len(mb << 20).map_err(|e| e.to_string())?;
    drop(f);
    host_ok(hostcmd::command("mkfs.fat").args(["-F", "32", "-n", label]).arg(hostcmd::path(img)), "mkfs.fat")?;
    let hello = img.with_extension("hello.txt");
    fs::write(&hello, format!("{text}\n")).map_err(|e| e.to_string())?;
    let mut c = hostcmd::command("mcopy");
    c.arg("-i").arg(hostcmd::path(img)).arg(hostcmd::path(&hello)).arg("::/hello.txt");
    hostcmd::env(&mut c, "MTOOLS_SKIP_CHECK", "1");
    host_ok(&mut c, "mcopy")
}

/// A FAT32 USB stick with `/hello.txt`; `dirty`: as left by a crash (the
/// clean-shutdown bit cleared and a lost cluster chain), which the kernel
/// must repair when it mounts the stick.
fn usb_stick(arch: Arch, dirty: bool) -> Result<(), String> {
    let img = usb_stick_path(arch);
    let f = fs::File::create(&img).map_err(|e| e.to_string())?;
    f.set_len(USB_STICK_MB << 20).map_err(|e| e.to_string())?;
    drop(f);
    host_ok(hostcmd::command("mkfs.fat").args(["-F", "32", "-n", "OCHREUSB"]).arg(hostcmd::path(&img)), "mkfs.fat")?;
    let hello = build_dir().join(format!("hello-{}.txt", arch.name()));
    fs::write(&hello, "hello-from-usb\n").map_err(|e| e.to_string())?;
    let mut c = hostcmd::command("mcopy");
    c.arg("-i").arg(hostcmd::path(&img)).arg(hostcmd::path(&hello)).arg("::/hello.txt");
    hostcmd::env(&mut c, "MTOOLS_SKIP_CHECK", "1");
    host_ok(&mut c, "mcopy")?;
    if dirty {
        let ok = Command::new(python()).arg(fixture_script("damage_fat.py")).arg(&img).status().is_ok_and(|s| s.success());
        if !ok {
            return Err("damage_fat.py failed".into());
        }
    }
    Ok(())
}

/// Damage the ext4 /home like a crash with errors would: the error state is
/// set and a block bitmap no longer matches the files. The kernel must check
/// and repair it before mounting.
fn damage_home(arch: Arch) -> Result<(), String> {
    make_data_disk(arch, true);
    let spec = ext4_spec(&data_disk_path(arch));
    // The data block of a file that stays in use.
    let out = hostcmd::command("debugfs").args(["-R", "blocks /Documents/welcome.txt"]).arg(&spec).output().map_err(|e| e.to_string())?;
    let block: u64 =
        String::from_utf8_lossy(&out.stdout).split_whitespace().next().and_then(|b| b.parse().ok()).ok_or("cannot find the blocks of welcome.txt")?;
    // Mark the file system as having errors, and free that block in the bitmap
    // while the file still uses it.
    for req in ["ssv state 2".to_string(), "ssv errors_count 1".to_string(), format!("freeb {block}")] {
        host_ok(hostcmd::command("debugfs").args(["-w", "-R", &req]).arg(&spec), "debugfs")?;
    }
    Ok(())
}

/// A fresh /home whose files belong to an account Ochre does not have, as
/// `mkfs.ext4 -d` leaves them when the build runs as an ordinary user (uid
/// 1001 on GitHub's runners).
fn foreign_owners(arch: Arch) -> Result<(), String> {
    make_data_disk(arch, true);
    let spec = ext4_spec(&data_disk_path(arch));
    for path in ["/", "/Documents", "/Documents/welcome.txt", "/Pictures", "/Music", "/apps"] {
        for field in ["uid", "gid"] {
            host_ok(hostcmd::command("debugfs").args(["-w", "-R", &format!("sif {path} {field} 1001")]).arg(&spec), "debugfs")?;
        }
    }
    Ok(())
}

/// Package repositories served to the guest (with the `pkg-repo` fixture),
/// made from the built-in one of the last build:
/// - `good/`: Unit Converter 1.1.0 (an upgrade of the built-in 1.0.0);
/// - `badsig/`: an index changed after it was signed;
/// - `otherkey/`: an index signed with a key the system does not trust;
/// - `badhash/`: Sudoku 2.0.0 whose file is not the one the index lists.
fn pkg_repos(arch: Arch) -> Result<PathBuf, String> {
    let builtin = crate::repo::builtin_repo_dir(arch);
    let seed = crate::repo::signing_seed();
    let index = fs::read_to_string(builtin.join("index")).map_err(|e| format!("no built-in repository (build first): {e}"))?;
    let idx = pkg::parse_index(&index).map_err(|e| e.to_string())?;
    let program = |name: &str| -> Result<(pkg::Manifest, Vec<u8>), String> {
        let e = idx.find(name, arch.name()).ok_or(format!("{name} is not in the built-in repository"))?;
        let data = fs::read(builtin.join(&e.file)).map_err(|e| e.to_string())?;
        let p = pkg::open_package(&data, Some(e), arch.name()).map_err(|e| e.to_string())?;
        Ok((p.manifest, p.app))
    };
    let (mut units, units_app) = program("units")?;
    let (mut sudoku, sudoku_app) = program("sudoku")?;
    units.version = pkg::Version::parse("1.1.0").unwrap();
    sudoku.version = pkg::Version::parse("2.0.0").unwrap();
    let root = build_dir().join(format!("pkg-fixture-{}", arch.name()));
    let _ = fs::remove_dir_all(&root);
    crate::repo::write_repo(&root.join("good"), "Test repository", &[(units.clone(), units_app.clone())], &seed);
    // Changed after signing.
    let d = root.join("badsig");
    crate::repo::write_repo(&d, "Test repository", &[(units.clone(), units_app.clone())], &seed);
    let t = fs::read_to_string(d.join("index")).unwrap().replace("summary: ", "summary: Free money! ");
    fs::write(d.join("index"), t).unwrap();
    // Signed, but not by a trusted key.
    crate::repo::write_repo(&root.join("otherkey"), "Test repository", &[(units, units_app)], &[0x5a; 32]);
    // The index lists one package file, the server has another.
    let d = root.join("badhash");
    crate::repo::write_repo(&d, "Test repository", &[(sudoku.clone(), sudoku_app.clone())], &seed);
    let f = d.join(sudoku.file_name());
    let mut data = fs::read(&f).unwrap();
    let n = data.len() - 100;
    data[n] ^= 0x55;
    fs::write(&f, data).unwrap();
    Ok(root)
}

fn host_ok(c: &mut Command, what: &str) -> Result<(), String> {
    let out = c.stdin(Stdio::null()).output().map_err(|e| format!("{what}: {e}"))?;
    if out.status.success() { Ok(()) } else { Err(format!("{what} failed: {}", String::from_utf8_lossy(&out.stderr).trim())) }
}

// ---- checks after the guest stopped ---------------------------------------------------

/// Run one `post:` check of a case. Checks:
/// - `e2fsck-clean`: e2fsck finds nothing to fix on /home
/// - `home-file PATH TEXT`: the file in /home contains TEXT
/// - `usb-fsck-clean`: fsck.fat finds nothing to fix on the USB stick
/// - `sd-fsck-clean`: the same for the SD card
/// - `sd-file PATH TEXT`: the file on the SD card contains TEXT
/// - `wav-sound`: the recorded sound output is not silent
/// - `disk2-blank`: the extra disk (`disk2=`) is still all zeros
/// - `installed-boots`: the system installed on the extra disk starts from
///   it alone (UEFI), with `/home` on it, and passes its self-test
pub fn post_check(arch: Arch, check: &str, wav: Option<&Path>) -> Result<(), String> {
    let (name, rest) = check.split_once(' ').unwrap_or((check, ""));
    match name {
        "e2fsck-clean" => {
            let out = hostcmd::command("e2fsck").arg("-fn").arg(ext4_spec(&data_disk_path(arch))).output().map_err(|e| e.to_string())?;
            if out.status.success() {
                Ok(())
            } else {
                Err(format!("e2fsck: {}", String::from_utf8_lossy(&out.stdout).lines().take(8).collect::<Vec<_>>().join(" / ")))
            }
        }
        "home-file" => {
            let (path, text) = rest.split_once(' ').ok_or("usage: home-file PATH TEXT")?;
            let out = hostcmd::command("debugfs")
                .arg("-R")
                .arg(format!("cat \"{path}\""))
                .arg(ext4_spec(&data_disk_path(arch)))
                .output()
                .map_err(|e| e.to_string())?;
            let body = String::from_utf8_lossy(&out.stdout);
            if body.contains(text) { Ok(()) } else { Err(format!("{path} does not contain '{text}' (got {:?})", body.chars().take(80).collect::<String>())) }
        }
        "usb-fsck-clean" => {
            let out = hostcmd::command("fsck.fat").arg("-n").arg(hostcmd::path(&usb_stick_path(arch))).output().map_err(|e| e.to_string())?;
            if out.status.success() { Ok(()) } else { Err(format!("fsck.fat: {}", String::from_utf8_lossy(&out.stdout).trim())) }
        }
        "sd-fsck-clean" => {
            let out = hostcmd::command("fsck.fat").arg("-n").arg(hostcmd::path(&sd_card_path(arch))).output().map_err(|e| e.to_string())?;
            if out.status.success() { Ok(()) } else { Err(format!("fsck.fat: {}", String::from_utf8_lossy(&out.stdout).trim())) }
        }
        "sd-file" => {
            let (path, text) = rest.split_once(' ').ok_or("usage: sd-file PATH TEXT")?;
            let mut c = hostcmd::command("mtype");
            c.arg("-i").arg(hostcmd::path(&sd_card_path(arch))).arg(format!("::{path}"));
            hostcmd::env(&mut c, "MTOOLS_SKIP_CHECK", "1");
            let out = c.output().map_err(|e| e.to_string())?;
            let got = String::from_utf8_lossy(&out.stdout);
            if out.status.success() && got.contains(text) { Ok(()) } else { Err(format!("{path} on the SD card: {:?}", got.trim())) }
        }
        "wav-sound" => {
            let p = wav.ok_or("the case records no sound (machine: wav)")?;
            let d = fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
            let rms = wav_rms(&d).ok_or("not a 16-bit PCM WAV file")?;
            if rms > 100.0 { Ok(()) } else { Err(format!("sound output is silent (RMS {rms:.1})")) }
        }
        "disk2-blank" => {
            let p = crate::qemu::extra_disk_path(arch);
            let d = fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
            match d.iter().position(|&b| b != 0) {
                None => Ok(()),
                Some(i) => Err(format!("the extra disk was written (first changed byte at {i})")),
            }
        }
        "installed-boots" => {
            let p = crate::qemu::extra_disk_path(arch);
            let o = crate::Opts { arch, timeout: 240, ..crate::Opts::default() };
            let m = crate::qemu::Machine { boot_from: Some(p), ..crate::qemu::Machine::default() };
            let check = crate::qemu::Check {
                markers: ["selftest: PASS", "holds the running system", "'OCHRE HOME' (ext4) on /home"].map(String::from).to_vec(),
                forbidden: ["selftest: FAIL", "BUG: sleeping lock", "range checks FAILED"].map(String::from).to_vec(),
                ..crate::qemu::Check::default()
            };
            let out = crate::qemu::boot_test(arch, &o, &m, &check);
            let _ = fs::write(build_dir().join(format!("suite-{}-installed-boot.log", arch.name())), &out.log);
            if out.failures.is_empty() { Ok(()) } else { Err(format!("booting the installed disk: {}", out.failures.join("; "))) }
        }
        _ => Err(format!("unknown check '{name}'")),
    }
}

/// RMS level of a 16-bit PCM WAV file (all channels).
pub fn wav_rms(d: &[u8]) -> Option<f64> {
    if d.len() < 12 || &d[0..4] != b"RIFF" || &d[8..12] != b"WAVE" {
        return None;
    }
    let mut i = 12;
    let mut bits = 0;
    while i + 8 <= d.len() {
        let id = &d[i..i + 4];
        let len = u32::from_le_bytes(d[i + 4..i + 8].try_into().ok()?) as usize;
        let body = d.get(i + 8..(i + 8).saturating_add(len).min(d.len()))?;
        if id == b"fmt " && body.len() >= 16 {
            bits = u16::from_le_bytes([body[14], body[15]]);
        } else if id == b"data" {
            if bits != 16 {
                return None;
            }
            let samples: Vec<f64> = body.as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes(*c) as f64).collect();
            if samples.is_empty() {
                return Some(0.0);
            }
            return Some((samples.iter().map(|s| s * s).sum::<f64>() / samples.len() as f64).sqrt());
        }
        i += 8 + len + (len & 1);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(samples: &[i16]) -> Vec<u8> {
        let mut d = Vec::new();
        let data_len = samples.len() as u32 * 2;
        d.extend_from_slice(b"RIFF");
        d.extend_from_slice(&(36 + data_len).to_le_bytes());
        d.extend_from_slice(b"WAVEfmt ");
        d.extend_from_slice(&16u32.to_le_bytes());
        d.extend_from_slice(&[1, 0, 1, 0]); // PCM, mono
        d.extend_from_slice(&44100u32.to_le_bytes());
        d.extend_from_slice(&88200u32.to_le_bytes());
        d.extend_from_slice(&[2, 0, 16, 0]);
        d.extend_from_slice(b"data");
        d.extend_from_slice(&data_len.to_le_bytes());
        for s in samples {
            d.extend_from_slice(&s.to_le_bytes());
        }
        d
    }

    #[test]
    fn rms_of_silence_and_tone() {
        assert_eq!(wav_rms(&wav(&[0; 100])), Some(0.0));
        let tone: Vec<i16> = (0..1000).map(|i| if i % 2 == 0 { 1000 } else { -1000 }).collect();
        assert_eq!(wav_rms(&wav(&tone)), Some(1000.0));
        assert_eq!(wav_rms(&wav(&[])), Some(0.0));
    }

    #[test]
    fn rms_rejects_garbage() {
        assert_eq!(wav_rms(b"RIFF"), None);
        assert_eq!(wav_rms(b"not a wav file at all"), None);
        let mut truncated = wav(&[5; 10]);
        truncated.truncate(40);
        assert_eq!(wav_rms(&truncated), None);
    }

    #[test]
    fn expands_variables() {
        let mut a = Active::default();
        a.vars.insert("HTTP_PORT".into(), "8080".into());
        a.vars.insert("HOST_IP".into(), HOST_IP.into());
        assert_eq!(a.expand("http get http://${HOST_IP}:${HTTP_PORT}/"), "http get http://10.0.2.2:8080/");
        assert_eq!(a.expand("${UNKNOWN} stays"), "${UNKNOWN} stays");
    }
}
