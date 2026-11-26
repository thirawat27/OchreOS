//! Running Ochre in QEMU and the automated smoke test.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::image::data_disk_path;
use crate::{Arch, Opts, build_dir};

fn firmware(arch: Arch) -> (PathBuf, PathBuf) {
    let b = build_dir();
    match arch {
        Arch::X86_64 => {
            let code = find_first(&[
                "/usr/share/OVMF/OVMF_CODE_4M.fd",
                "/usr/share/OVMF/OVMF_CODE.fd",
                "/usr/share/edk2/ovmf/OVMF_CODE.fd",
                "/usr/share/qemu/edk2-x86_64-code.fd",
            ]);
            let vars_src = find_first(&[
                "/usr/share/OVMF/OVMF_VARS_4M.fd",
                "/usr/share/OVMF/OVMF_VARS.fd",
                "/usr/share/edk2/ovmf/OVMF_VARS.fd",
                "/usr/share/qemu/edk2-i386-vars.fd",
            ]);
            let vars = b.join("ovmf-vars.fd");
            if !vars.exists() {
                fs::copy(&vars_src, &vars).unwrap();
            }
            (code, vars)
        }
        Arch::Aarch64 => {
            let code = find_first(&[
                "/usr/share/AAVMF/AAVMF_CODE.fd",
                "/usr/share/qemu-efi-aarch64/QEMU_EFI.fd",
                "/usr/share/edk2/aarch64/QEMU_EFI-pflash.raw",
                "/usr/share/qemu/edk2-aarch64-code.fd",
            ]);
            let vars = b.join("aavmf-vars.fd");
            if !vars.exists() {
                let src =
                    find_first(&["/usr/share/AAVMF/AAVMF_VARS.fd", "/usr/share/edk2/aarch64/vars-template-pflash.raw", "/usr/share/qemu/edk2-arm-vars.fd"]);
                fs::copy(&src, &vars).unwrap();
            }
            // pflash images must be exactly 64 MiB.
            let code64 = b.join("aavmf-code.fd");
            if !code64.exists() {
                let mut d = fs::read(&code).unwrap();
                d.resize(64 << 20, 0);
                fs::write(&code64, d).unwrap();
            }
            (code64, vars)
        }
    }
}

fn find_first(c: &[&str]) -> PathBuf {
    for p in c {
        if Path::new(p).exists() {
            return PathBuf::from(p);
        }
    }
    eprintln!("UEFI firmware not found (install ovmf / qemu-efi-aarch64). Tried: {c:?}");
    std::process::exit(1)
}

fn audio_backend(headless: bool) -> &'static str {
    // OCHRE_AUDIO_WAV=path records the guest's audio output to a WAV file
    // (used by tests to check what was played).
    if let Ok(p) = std::env::var("OCHRE_AUDIO_WAV") {
        return Box::leak(format!("wav,path={p}").into_boxed_str());
    }
    if headless {
        return "none";
    }
    if let Ok(v) = std::env::var("OCHRE_AUDIO") {
        return Box::leak(v.into_boxed_str());
    }
    if cfg!(target_os = "macos") {
        "coreaudio"
    } else if cfg!(target_os = "windows") {
        "dsound"
    } else {
        "pa"
    }
}

/// `--board rpi4`: boot the Raspberry Pi 4 SD-card image (MBR + FAT32, Limine
/// at the firmware's GOP resolution) on a QEMU virt machine made to look like
/// the Pi where it matters to the kernel: Cortex-A72, GICv2 (the RPi4 has a
/// GIC-400), a device tree instead of ACPI (OCHRE_ACPI=on to change that),
/// and only a firmware framebuffer (ramfb) for display. The image sits on a
/// virtio-blk disk because QEMU 8.x has no `raspi4b` machine and the
/// emulated `raspi3b`/`raspi4b` boards cannot run UEFI firmware.
fn rpi4_args(o: &Opts, headless: bool) -> (String, Vec<String>) {
    let b = build_dir();
    let (code, vars) = firmware(Arch::Aarch64);
    let acpi = std::env::var("OCHRE_ACPI").unwrap_or_else(|_| "off".into());
    let gic = std::env::var("OCHRE_GIC").unwrap_or_else(|_| "2".into());
    let cpu = std::env::var("OCHRE_CPU").unwrap_or_else(|_| "cortex-a72".into());
    let mut a: Vec<String> = Vec::new();
    for s in [
        "-machine".to_string(),
        format!("virt,gic-version={gic},acpi={acpi}"),
        "-cpu".into(),
        cpu,
        "-smp".into(),
        o.smp.to_string(),
        "-m".into(),
        o.mem.clone(),
        "-drive".into(),
        format!("if=pflash,format=raw,unit=0,file={},readonly=on", code.display()),
        "-drive".into(),
        format!("if=pflash,format=raw,unit=1,file={}", vars.display()),
        "-drive".into(),
        format!("file={},format=raw,if=none,id=rpi4sd", b.join("ochre-rpi4.img").display()),
        "-device".into(),
        "virtio-blk-pci,drive=rpi4sd,bootindex=0".into(),
        "-device".into(),
        "ramfb".into(),
        "-rtc".into(),
        "base=utc".into(),
    ] {
        a.push(s);
    }
    if headless {
        a.push("-display".into());
        a.push("none".into());
    }
    a.extend(o.extra.iter().cloned());
    ("qemu-system-aarch64".into(), a)
}

pub fn qemu_args(arch: Arch, o: &Opts, headless: bool) -> (String, Vec<String>) {
    if o.board == "rpi4" {
        return rpi4_args(o, headless);
    }
    let b = build_dir();
    let (code, vars) = firmware(arch);
    let mut a: Vec<String> = Vec::new();
    let mut push = |s: &str| a.push(s.to_string());
    let bin;
    let disk = if o.disk.is_empty() { "virtio" } else { o.disk.as_str() };
    match arch {
        Arch::X86_64 => {
            bin = "qemu-system-x86_64".to_string();
            for s in ["-machine", "q35", "-cpu", "max"] {
                push(s);
            }
        }
        Arch::Aarch64 => {
            bin = "qemu-system-aarch64".to_string();
            // OCHRE_GIC=2 selects a GICv2 (like the Raspberry Pi 4's GIC-400),
            // OCHRE_ACPI=off makes the firmware pass a device tree only, and
            // OCHRE_CPU overrides the CPU model (e.g. cortex-a72 = RPi4).
            let gic = std::env::var("OCHRE_GIC").unwrap_or_else(|_| "3".into());
            let mut machine = format!("virt,gic-version={gic}");
            if let Ok(acpi) = std::env::var("OCHRE_ACPI") {
                machine.push_str(&format!(",acpi={acpi}"));
            }
            let cpu = std::env::var("OCHRE_CPU").unwrap_or_else(|_| "cortex-a76".into());
            for s in ["-machine", machine.as_str(), "-cpu", cpu.as_str()] {
                push(s);
            }
        }
    }
    push("-smp");
    push(&o.smp.to_string());
    push("-m");
    push(&o.mem);
    push("-drive");
    push(&format!("if=pflash,format=raw,unit=0,file={},readonly=on", code.display()));
    push("-drive");
    push(&format!("if=pflash,format=raw,unit=1,file={}", vars.display()));
    // boot media
    match arch {
        Arch::X86_64 => {
            push("-drive");
            push(&format!("file={},media=cdrom,if=none,id=cd0,format=raw", b.join("ochre-x86_64.iso").display()));
            push("-device");
            push("ide-cd,drive=cd0,bus=ide.2,bootindex=0");
        }
        Arch::Aarch64 => {
            push("-drive");
            push(&format!("file={},format=raw,if=none,id=boot0", b.join("ochre-aarch64.img").display()));
            push("-device");
            push("virtio-blk-pci,drive=boot0,bootindex=0");
        }
    }
    // data disk for /home
    let home = data_disk_path(arch);
    push("-drive");
    push(&format!("file={},format=raw,if=none,id=hd0", home.display()));
    match disk {
        "ahci" | "sata" => {
            if arch == Arch::Aarch64 {
                push("-device");
                push("ich9-ahci,id=ahci0");
                push("-device");
                push("ide-hd,drive=hd0,bus=ahci0.0");
            } else {
                push("-device");
                push("ide-hd,drive=hd0,bus=ide.0");
            }
        }
        "nvme" => {
            push("-device");
            push("nvme,drive=hd0,serial=ochre0");
        }
        _ => {
            push("-device");
            push("virtio-blk-pci,drive=hd0");
        }
    }
    // display: virtio-gpu by default on aarch64 (1280x800), std VGA on x86_64;
    // `--gpu std` (or `ramfb`) selects the firmware framebuffer on aarch64.
    let gpu = match o.gpu.as_str() {
        "" if arch == Arch::Aarch64 => "virtio",
        g => g,
    };
    match gpu {
        "virtio" => {
            if arch == Arch::X86_64 {
                push("-vga");
                push("none");
            }
            push("-device");
            push("virtio-gpu-pci,xres=1280,yres=800");
        }
        _ => match arch {
            Arch::X86_64 => {
                push("-vga");
                push("std");
            }
            Arch::Aarch64 => {
                push("-device");
                push("ramfb");
            }
        },
    }
    // input (with OCHRE_USB_HUB the only keyboard and tablet are the USB
    // ones behind the hub, so QEMU routes all scripted input to them)
    let hub = std::env::var("OCHRE_USB_HUB").is_ok_and(|v| v != "0");
    match arch {
        Arch::X86_64 => {}
        Arch::Aarch64 if hub => {}
        Arch::Aarch64 => {
            push("-device");
            push("virtio-keyboard-pci");
            push("-device");
            push("virtio-tablet-pci");
        }
    }
    // USB controller with keyboard, tablet and (optionally) a flash drive
    let usb = b.join(format!("usb-{}.img", arch.name()));
    push("-device");
    push("qemu-xhci,id=xhci");
    // OCHRE_USB_HUB=1 puts the USB devices behind hubs instead: a hub on root
    // port 1 with the keyboard (1.1) and tablet (1.2), and a second hub on
    // its port 3 with the flash drive (1.3.1).
    if hub {
        for d in [
            "usb-hub,bus=xhci.0,port=1,id=hub1",
            "usb-kbd,bus=xhci.0,port=1.1,id=hubkbd",
            "usb-tablet,bus=xhci.0,port=1.2,id=hubtablet",
            "usb-hub,bus=xhci.0,port=1.3,id=hub2",
        ] {
            push("-device");
            push(d);
        }
    } else if std::env::var("OCHRE_USB_HID").is_ok() {
        push("-device");
        push("usb-kbd,bus=xhci.0");
        push("-device");
        push("usb-tablet,bus=xhci.0");
    }
    if usb.exists() {
        push("-drive");
        push(&format!("file={},format=raw,if=none,id=usb0", usb.display()));
        push("-device");
        push(if hub { "usb-storage,drive=usb0,bus=xhci.0,port=1.3.1,id=usbstick" } else { "usb-storage,drive=usb0,bus=xhci.0" });
    }
    // network
    if o.net != "none" {
        // User networking, dual-stack (IPv6 prefix fec0::/64, host fec0::2).
        // OCHRE_NETDEV=<backend options> replaces it, e.g.
        // "dgram,local.type=inet,local.host=127.0.0.1,local.port=5550,remote.type=inet,remote.host=127.0.0.1,remote.port=5551"
        // to exchange raw frames with a test peer (tests/ipv6peer.py).
        push("-netdev");
        match std::env::var("OCHRE_NETDEV") {
            Ok(nd) if !nd.is_empty() => push(&format!("{nd},id=net0")),
            _ => push("user,id=net0,ipv4=on,ipv6=on"),
        }
        push("-device");
        push(if arch == Arch::X86_64 && o.net != "virtio" { "e1000,netdev=net0" } else { "virtio-net-pci,netdev=net0" });
    }
    // audio: HD Audio on x86, virtio-sound on ARM; OCHRE_AUDIO_DEV=hda|virtio|none overrides
    push("-audiodev");
    push(&format!("{},id=snd0", audio_backend(headless)));
    let default_dev = if arch == Arch::X86_64 { "hda" } else { "virtio" };
    match std::env::var("OCHRE_AUDIO_DEV").unwrap_or_else(|_| default_dev.into()).as_str() {
        "none" => {}
        "virtio" => {
            push("-device");
            push("virtio-sound-pci,audiodev=snd0");
        }
        _ => {
            push("-device");
            push("intel-hda");
            push("-device");
            push("hda-output,audiodev=snd0");
        }
    }
    push("-rtc");
    push("base=utc");
    if headless {
        push("-display");
        push("none");
        // No default "vc" monitor/parallel: QEMU 8.2 aborts in
        // input-send-event with a "device" target when a text console exists.
        push("-monitor");
        push("none");
        push("-parallel");
        push("none");
    }
    a.extend(o.extra.iter().cloned());
    (bin, a)
}

pub fn run(arch: Arch, o: &Opts, debug: bool) {
    let (bin, mut args) = qemu_args(arch, o, o.headless);
    args.push("-serial".into());
    args.push("mon:stdio".into());
    if debug {
        args.push("-s".into());
        args.push("-S".into());
        let k = build_dir().join(format!("kernel-{}", arch.name()));
        println!("QEMU is waiting for GDB on localhost:1234. In another terminal run:");
        println!("  gdb {} -ex 'target remote :1234'", k.display());
    }
    println!("{} {}", bin, args.join(" "));
    let st = Command::new(&bin).args(&args).status().expect("failed to start qemu");
    std::process::exit(st.code().unwrap_or(1));
}

// ---- QMP --------------------------------------------------------------------------

pub struct Qmp {
    s: BufReader<UnixStream>,
    /// Input device (QEMU id) that key and pointer events are sent to, set by
    /// the script command `device <id>` (`device` alone: QEMU's default).
    device: Option<String>,
}

impl Qmp {
    pub fn connect(path: &Path) -> Option<Qmp> {
        for _ in 0..100 {
            if let Ok(s) = UnixStream::connect(path) {
                s.set_read_timeout(Some(Duration::from_secs(10))).ok();
                let mut q = Qmp { s: BufReader::new(s), device: None };
                q.line();
                q.cmd(r#"{"execute":"qmp_capabilities"}"#);
                return Some(q);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        None
    }
    fn line(&mut self) -> String {
        let mut l = String::new();
        let _ = self.s.read_line(&mut l);
        l
    }
    pub fn cmd(&mut self, c: &str) -> String {
        let _ = self.s.get_mut().write_all(c.as_bytes());
        let _ = self.s.get_mut().write_all(b"\n");
        loop {
            let l = self.line();
            if l.is_empty() || l.contains("\"return\"") || l.contains("\"error\"") {
                return l;
            }
        }
    }
    /// `"device":"id",` for input-send-event when a target device is set.
    fn dev_arg(&self) -> String {
        self.device.as_ref().map(|d| format!(r#""device":"{d}","#)).unwrap_or_default()
    }
    pub fn send_key(&mut self, keys: &[&str]) {
        if self.device.is_some() {
            // send-key cannot pick a device: press and release explicitly.
            let ev = |k: &str, down: bool| format!(r#"{{"type":"key","data":{{"down":{down},"key":{{"type":"qcode","data":"{k}"}}}}}}"#);
            let downs: Vec<String> = keys.iter().map(|k| ev(k, true)).collect();
            let ups: Vec<String> = keys.iter().rev().map(|k| ev(k, false)).collect();
            let d = self.dev_arg();
            self.cmd(&format!(r#"{{"execute":"input-send-event","arguments":{{{d}"events":[{}]}}}}"#, downs.join(",")));
            std::thread::sleep(Duration::from_millis(20));
            self.cmd(&format!(r#"{{"execute":"input-send-event","arguments":{{{d}"events":[{}]}}}}"#, ups.join(",")));
            return;
        }
        let k: Vec<String> = keys.iter().map(|k| format!(r#"{{"type":"qcode","data":"{k}"}}"#)).collect();
        self.cmd(&format!(r#"{{"execute":"send-key","arguments":{{"keys":[{}]}}}}"#, k.join(",")));
    }
    pub fn type_text(&mut self, s: &str) {
        for c in s.chars() {
            let (k, shift) = qcode(c);
            if shift {
                self.send_key(&["shift", k]);
            } else {
                self.send_key(&[k]);
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }
    pub fn mouse_move_abs(&mut self, x: i32, y: i32, w: i32, h: i32) {
        let ax = x * 32767 / w;
        let ay = y * 32767 / h;
        let d = self.dev_arg();
        self.cmd(&format!(
            r#"{{"execute":"input-send-event","arguments":{{{d}"events":[{{"type":"abs","data":{{"axis":"x","value":{ax}}}}},{{"type":"abs","data":{{"axis":"y","value":{ay}}}}}]}}}}"#
        ));
    }
    pub fn mouse_rel(&mut self, dx: i32, dy: i32) {
        self.cmd(&format!(
            r#"{{"execute":"input-send-event","arguments":{{"events":[{{"type":"rel","data":{{"axis":"x","value":{dx}}}}},{{"type":"rel","data":{{"axis":"y","value":{dy}}}}}]}}}}"#
        ));
    }
    pub fn mouse_button(&mut self, down: bool) {
        let d = self.dev_arg();
        self.cmd(&format!(r#"{{"execute":"input-send-event","arguments":{{{d}"events":[{{"type":"btn","data":{{"down":{down},"button":"left"}}}}]}}}}"#));
    }
    pub fn screendump(&mut self, file: &Path) {
        self.cmd(&format!(r#"{{"execute":"screendump","arguments":{{"filename":"{}"}}}}"#, file.display()));
    }
    pub fn quit(&mut self) {
        let _ = self.s.get_mut().write_all(b"{\"execute\":\"quit\"}\n");
    }
}

fn qcode(c: char) -> (&'static str, bool) {
    const LOWER: &str = "abcdefghijklmnopqrstuvwxyz";
    if c.is_ascii_lowercase() || c.is_ascii_uppercase() {
        let i = LOWER.find(c.to_ascii_lowercase()).unwrap();
        let names = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r", "s", "t", "u", "v", "w", "x", "y", "z"];
        return (names[i], c.is_ascii_uppercase());
    }
    match c {
        '0'..='9' => (["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"][(c as u8 - b'0') as usize], false),
        ' ' => ("spc", false),
        '\n' => ("ret", false),
        '-' => ("minus", false),
        '=' => ("equal", false),
        '+' => ("equal", true),
        '*' => ("8", true),
        '/' => ("slash", false),
        '.' => ("dot", false),
        ',' => ("comma", false),
        ':' => ("semicolon", true),
        ';' => ("semicolon", false),
        '_' => ("minus", true),
        '!' => ("1", true),
        '@' => ("2", true),
        '#' => ("3", true),
        '$' => ("4", true),
        '%' => ("5", true),
        '^' => ("6", true),
        '&' => ("7", true),
        '(' => ("9", true),
        ')' => ("0", true),
        '\'' => ("apostrophe", false),
        '"' => ("apostrophe", true),
        '?' => ("slash", true),
        '<' => ("comma", true),
        '>' => ("dot", true),
        '[' => ("bracket_left", false),
        ']' => ("bracket_right", false),
        '{' => ("bracket_left", true),
        '}' => ("bracket_right", true),
        '\\' => ("backslash", false),
        '|' => ("backslash", true),
        '`' => ("grave_accent", false),
        '~' => ("grave_accent", true),
        '\t' => ("tab", false),
        _ => ("spc", false),
    }
}

/// Analyse a PPM screenshot: (width, height, distinct colour count, fraction of teal-ish pixels).
pub fn analyse_ppm(p: &Path) -> Option<(usize, usize, usize, f32)> {
    let mut f = fs::File::open(p).ok()?;
    let mut d = Vec::new();
    f.read_to_end(&mut d).ok()?;
    // header: P6\n<w> <h>\n<max>\n
    let mut fields = Vec::new();
    let mut i = 0;
    while fields.len() < 4 && i < d.len() {
        while i < d.len() && d[i].is_ascii_whitespace() {
            i += 1;
        }
        let s = i;
        while i < d.len() && !d[i].is_ascii_whitespace() {
            i += 1;
        }
        fields.push(String::from_utf8_lossy(&d[s..i]).to_string());
    }
    i += 1;
    let w: usize = fields.get(1)?.parse().ok()?;
    let h: usize = fields.get(2)?.parse().ok()?;
    let px = &d[i..];
    let mut colors = std::collections::HashSet::new();
    let mut teal = 0usize;
    for c in px.as_chunks::<3>().0.iter().step_by(7) {
        colors.insert((c[0], c[1], c[2]));
        if c[0] < 40 && (100..150).contains(&c[1]) && (100..150).contains(&c[2]) {
            teal += 1;
        }
    }
    let total = px.len() / 3 / 7;
    Some((w, h, colors.len(), teal as f32 / total.max(1) as f32))
}

fn wait_for(log: &Path, markers: &[&str], child: &mut Child, timeout: Duration) -> (bool, String) {
    let start = Instant::now();
    loop {
        let s = fs::read_to_string(log).unwrap_or_default();
        if s.contains("KERNEL PANIC") {
            return (false, s);
        }
        if markers.iter().all(|m| s.contains(m)) {
            return (true, s);
        }
        if let Ok(Some(_)) = child.try_wait() {
            return (false, s);
        }
        if start.elapsed() > timeout {
            return (false, s);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Boot headless, check the serial log and take a screenshot.
pub fn smoke_test(arch: Arch, o: &Opts) -> bool {
    let b = build_dir();
    let log = b.join(format!("serial-{}.log", arch.name()));
    let sock = b.join(format!("qmp-{}.sock", arch.name()));
    let shot = b.join(format!("screen-{}.ppm", arch.name()));
    let _ = fs::remove_file(&log);
    let _ = fs::remove_file(&sock);
    let _ = fs::remove_file(&shot);
    let (bin, mut args) = qemu_args(arch, o, true);
    args.extend(["-serial".into(), format!("file:{}", log.display()), "-qmp".into(), format!("unix:{},server,nowait", sock.display())]);
    let mut child = Command::new(&bin).args(&args).stdin(Stdio::null()).spawn().expect("failed to start qemu");
    let timeout = Duration::from_secs(o.timeout);
    let mut markers: Vec<&str> = vec!["Ochre boot OK"];
    let have_desktop = crate::image::app_names().iter().any(|a| a == "desktop");
    // The recovery boot entry starts the Repair & Recovery app instead of the desktop.
    let recovery_boot = std::env::var("OCHRE_BOOT_ENTRY").is_ok_and(|e| e == "recovery");
    if recovery_boot {
        markers.push("recovery: ready");
    } else if have_desktop {
        markers.push("desktop: ready");
    }
    let extra: Vec<String> = std::env::var("OCHRE_TEST_MARKERS").map(|s| s.split(',').map(String::from).collect()).unwrap_or_default();
    for e in &extra {
        markers.push(e);
    }
    // OCHRE_BOOT_SHOTS="800,2500,..." takes screenshots that many milliseconds
    // after QEMU starts (boot splash, early boot), before the markers are seen.
    let boot_shots = std::env::var("OCHRE_BOOT_SHOTS").ok().map(|v| {
        let sock = sock.clone();
        // Items are milliseconds since start ("1500") or "serial text@delay_ms"
        // (wait for the text on the serial log, then the delay).
        let items: Vec<String> = v.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
        let log = log.clone();
        std::thread::spawn(move || {
            let t0 = std::time::Instant::now();
            let Some(mut q) = Qmp::connect(&sock) else { return };
            for (i, item) in items.iter().enumerate() {
                // "key=<qcode>" presses a key instead of taking a screenshot.
                if let Some(k) = item.strip_prefix("key=") {
                    q.send_key(&[k]);
                    continue;
                }
                if let Some((text, delay)) = item.rsplit_once('@') {
                    let end = std::time::Instant::now() + Duration::from_secs(120);
                    while !fs::read_to_string(&log).unwrap_or_default().contains(text) && std::time::Instant::now() < end {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    std::thread::sleep(Duration::from_millis(delay.parse().unwrap_or(0)));
                } else if let Ok(t) = item.parse::<u64>()
                    && let Some(wait) = Duration::from_millis(t).checked_sub(t0.elapsed())
                {
                    std::thread::sleep(wait);
                }
                q.screendump(&build_dir().join(format!("boot-{i}.ppm")));
            }
        })
    });
    let (ok, text) = wait_for(&log, &markers, &mut child, timeout);
    if let Some(h) = boot_shots {
        let _ = h.join();
    }
    // Markers that must appear only after the UI script ran (e.g. "stress: PASS").
    let after: Vec<String> =
        std::env::var("OCHRE_TEST_MARKERS_AFTER").map(|s| s.split(',').filter(|m| !m.is_empty()).map(String::from).collect()).unwrap_or_default();
    let mut qmp = Qmp::connect(&sock);
    let mut pass = ok;
    if let Some(q) = qmp.as_mut() {
        if ok {
            // Interactive checks: open the Start menu etc. are done by scripts in tests/.
            if let Ok(script) = std::env::var("OCHRE_TEST_SCRIPT") {
                if !run_script(q, &script, &log, &data_disk_path(arch)) {
                    println!("[{}] a host check of the script failed", arch.name());
                    pass = false;
                }
                // Give long-running jobs started by the script time to report.
                for _ in 0..(timeout.as_secs() as usize) {
                    let t = fs::read_to_string(&log).unwrap_or_default();
                    if after.iter().all(|m| t.contains(m.as_str())) {
                        break;
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
            std::thread::sleep(Duration::from_millis(1500));
        }
        // A failed boot: record every CPU's registers twice, a second apart (are they
        // spinning in one place?), for tracking down hangs. Also with OCHRE_HANG_DUMP=1.
        let after_ok = {
            let t = fs::read_to_string(&log).unwrap_or_default();
            after.iter().all(|m| t.contains(m.as_str()))
        };
        if !ok || !after_ok || std::env::var("OCHRE_HANG_DUMP").is_ok() {
            let mut dump = String::new();
            for round in 0..2 {
                let r = q.cmd(r#"{"execute":"human-monitor-command","arguments":{"command-line":"info registers -a"}}"#);
                dump.push_str(&format!("---- round {round}\n{}\n", r.replace("\\r\\n", "\n").replace("\\n", "\n")));
                std::thread::sleep(Duration::from_secs(1));
            }
            let p = b.join(format!("hang-{}.txt", arch.name()));
            let _ = fs::write(&p, dump);
            println!("[{}] CPU registers saved to {}", arch.name(), p.display());
        }
        q.screendump(&shot);
        std::thread::sleep(Duration::from_millis(500));
        q.quit();
    }
    let _ = child.wait();
    let text2 = fs::read_to_string(&log).unwrap_or(text);
    if text2.contains("KERNEL PANIC") {
        pass = false;
    }
    match analyse_ppm(&shot) {
        Some((w, h, colors, teal)) => {
            println!("[{}] screenshot {}x{}, {} colours, {:.0}% desktop teal -> {}", arch.name(), w, h, colors, teal * 100.0, shot.display());
            if colors < 2 {
                println!("[{}] screen is blank", arch.name());
                pass = false;
            }
        }
        None => println!("[{}] no screenshot", arch.name()),
    }
    for m in &markers {
        println!("[{}] {} '{}'", arch.name(), if text2.contains(m) { "found  " } else { "MISSING" }, m);
    }
    for m in &after {
        let found = text2.contains(m.as_str());
        println!("[{}] {} '{}' (after script)", arch.name(), if found { "found  " } else { "MISSING" }, m);
        if !found {
            pass = false;
        }
    }
    if !pass {
        println!("---- serial log ({}) ----", log.display());
        let lines: Vec<&str> = text2.lines().collect();
        for l in lines.iter().skip(lines.len().saturating_sub(60)) {
            println!("{l}");
        }
    }
    println!("[{}] smoke test {}", arch.name(), if pass { "PASSED" } else { "FAILED" });
    pass
}

/// Tiny scripting language for interactive tests:
/// `key a`, `type text`, `move x y`, `click`, `sleep ms`, `shot name`, `wait marker`, `qmp {json}`,
/// `device id` (send the following input to that QEMU device),
/// `host <shell command>` (runs on the host with `$OCHRE_HOME_IMG` set to the data disk's ext4
/// partition, e.g. for debugfs / e2fsck; a non-zero exit fails the test).
/// Returns false if a host command failed.
pub fn run_script(q: &mut Qmp, script: &str, log: &Path, home: &Path) -> bool {
    let mut ok = true;
    let text = fs::read_to_string(script).unwrap_or_else(|_| script.replace(';', "\n"));
    let (mut sw, mut sh) = (1280, 800);
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (cmd, rest) = line.split_once(' ').unwrap_or((line, ""));
        match cmd {
            "key" => q.send_key(&rest.split('+').collect::<Vec<_>>()),
            "type" => q.type_text(rest),
            "move" => {
                let v: Vec<i32> = rest.split_whitespace().filter_map(|x| x.parse().ok()).collect();
                if v.len() >= 2 {
                    q.mouse_move_abs(v[0], v[1], sw, sh);
                }
            }
            "screen" => {
                let v: Vec<i32> = rest.split_whitespace().filter_map(|x| x.parse().ok()).collect();
                if v.len() >= 2 {
                    sw = v[0];
                    sh = v[1];
                }
            }
            "rel" => {
                let v: Vec<i32> = rest.split_whitespace().filter_map(|x| x.parse().ok()).collect();
                if v.len() >= 2 {
                    q.mouse_rel(v[0], v[1]);
                }
            }
            // Route the following input to one QEMU device (e.g. a USB keyboard behind a hub).
            "device" => q.device = Some(rest.trim().to_string()).filter(|d| !d.is_empty()),
            "down" => q.mouse_button(true),
            "up" => q.mouse_button(false),
            "click" => {
                q.mouse_button(true);
                std::thread::sleep(Duration::from_millis(60));
                q.mouse_button(false);
            }
            "dclick" => {
                for _ in 0..2 {
                    q.mouse_button(true);
                    std::thread::sleep(Duration::from_millis(40));
                    q.mouse_button(false);
                    std::thread::sleep(Duration::from_millis(60));
                }
            }
            "sleep" => std::thread::sleep(Duration::from_millis(rest.parse().unwrap_or(500))),
            // Raw QMP command, e.g. device_add/device_del for hot-plug tests.
            "qmp" => println!("qmp: {}", q.cmd(rest).trim()),
            "shot" => {
                let p = build_dir().join(format!("{}.ppm", rest));
                q.screendump(&p);
                std::thread::sleep(Duration::from_millis(300));
            }
            "wait" => {
                let start = Instant::now();
                while start.elapsed() < Duration::from_secs(30) {
                    if fs::read_to_string(log).unwrap_or_default().contains(rest) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
            "host" => {
                let out = Command::new("sh").arg("-c").arg(rest).env("OCHRE_HOME_IMG", crate::image::ext4_spec(home)).output();
                let good = out.as_ref().is_ok_and(|o| o.status.success());
                if let Ok(o) = &out {
                    for l in String::from_utf8_lossy(&o.stdout).lines().chain(String::from_utf8_lossy(&o.stderr).lines()) {
                        println!("host: {l}");
                    }
                }
                println!("host: `{rest}` {}", if good { "ok" } else { "FAILED" });
                ok &= good;
            }
            _ => eprintln!("unknown script command {cmd}"),
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    ok
}
