//! QEMU Machine Protocol client and the UI script language of the tests.
//!
//! QMP runs over TCP on 127.0.0.1 (not a Unix socket) so the same code works
//! on Linux, macOS and Windows.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

/// How long `wait` steps of a script and boot-shot triggers wait for their
/// serial text by default.
pub const WAIT_TIMEOUT: Duration = Duration::from_secs(30);

/// A free TCP port on 127.0.0.1 for QEMU's QMP server.
pub fn free_port() -> u16 {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).and_then(|l| l.local_addr()).map(|a| a.port()).expect("no free TCP port for QMP")
}

/// The `-qmp` argument for a server on `port`.
pub fn qemu_arg(port: u16) -> String {
    format!("tcp:127.0.0.1:{port},server=on,wait=off")
}

/// `s` as a JSON string literal (paths on Windows contain backslashes).
pub fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub struct Qmp {
    s: BufReader<TcpStream>,
    /// Input device (QEMU id) that key and pointer events are sent to, set by
    /// the script command `device <id>` (`device` alone: QEMU's default).
    device: Option<String>,
}

impl Qmp {
    /// Connect to QEMU's QMP server (retrying while QEMU starts) and leave
    /// capability negotiation.
    pub fn connect(port: u16) -> Option<Qmp> {
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        for _ in 0..100 {
            if let Ok(s) = TcpStream::connect_timeout(&addr, Duration::from_millis(500)) {
                s.set_read_timeout(Some(Duration::from_secs(10))).ok();
                let mut q = Qmp { s: BufReader::new(s), device: None };
                q.line(); // greeting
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

    /// Send one command and return its reply line (events are skipped).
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
        self.device.as_ref().map(|d| format!(r#""device":{},"#, json_str(d))).unwrap_or_default()
    }

    fn send_events(&mut self, events: &str) {
        let d = self.dev_arg();
        self.cmd(&format!(r#"{{"execute":"input-send-event","arguments":{{{d}"events":[{events}]}}}}"#));
    }

    /// Press and release a key combination (QEMU qcodes, e.g. `["ctrl", "s"]`).
    pub fn send_key(&mut self, keys: &[&str]) {
        if self.device.is_some() {
            // send-key cannot pick a device: press and release explicitly.
            let ev = |k: &str, down: bool| format!(r#"{{"type":"key","data":{{"down":{down},"key":{{"type":"qcode","data":{}}}}}}}"#, json_str(k));
            let downs: Vec<String> = keys.iter().map(|k| ev(k, true)).collect();
            let ups: Vec<String> = keys.iter().rev().map(|k| ev(k, false)).collect();
            self.send_events(&downs.join(","));
            std::thread::sleep(Duration::from_millis(20));
            self.send_events(&ups.join(","));
            return;
        }
        let k: Vec<String> = keys.iter().map(|k| format!(r#"{{"type":"qcode","data":{}}}"#, json_str(k))).collect();
        self.cmd(&format!(r#"{{"execute":"send-key","arguments":{{"keys":[{}]}}}}"#, k.join(",")));
    }

    /// Press (`down`) or release a key and leave it so (e.g. hold Alt
    /// while pressing Tab several times).
    pub fn key_state(&mut self, key: &str, down: bool) {
        self.send_events(&format!(r#"{{"type":"key","data":{{"down":{down},"key":{{"type":"qcode","data":{}}}}}}}"#, json_str(key)));
    }

    /// Type text on a US keyboard layout.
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

    /// Move an absolute pointer to (x, y) on a `w` x `h` screen.
    pub fn mouse_move_abs(&mut self, x: i32, y: i32, w: i32, h: i32) {
        let ax = x * 32767 / w.max(1);
        let ay = y * 32767 / h.max(1);
        self.send_events(&format!(r#"{{"type":"abs","data":{{"axis":"x","value":{ax}}}}},{{"type":"abs","data":{{"axis":"y","value":{ay}}}}}"#));
    }

    pub fn mouse_rel(&mut self, dx: i32, dy: i32) {
        self.send_events(&format!(r#"{{"type":"rel","data":{{"axis":"x","value":{dx}}}}},{{"type":"rel","data":{{"axis":"y","value":{dy}}}}}"#));
    }

    pub fn mouse_button(&mut self, down: bool) {
        self.button("left", down);
    }

    /// Press or release a QEMU pointer button (`left`, `right`, `middle`,
    /// `wheel-up`, ...).
    pub fn button(&mut self, name: &str, down: bool) {
        self.send_events(&btn_event(name, down));
    }

    /// A press and release of `name`.
    pub fn button_click(&mut self, name: &str) {
        self.button(name, true);
        std::thread::sleep(Duration::from_millis(60));
        self.button(name, false);
    }

    /// Save the screen as a PPM file.
    pub fn screendump(&mut self, file: &Path) {
        self.cmd(&format!(r#"{{"execute":"screendump","arguments":{{"filename":{}}}}}"#, json_str(&file.to_string_lossy())));
    }

    /// Every CPU's registers (`info registers -a`), for hang reports.
    pub fn registers(&mut self) -> String {
        let r = self.cmd(r#"{"execute":"human-monitor-command","arguments":{"command-line":"info registers -a"}}"#);
        r.replace("\\r\\n", "\n").replace("\\n", "\n")
    }

    pub fn quit(&mut self) {
        let _ = self.s.get_mut().write_all(b"{\"execute\":\"quit\"}\n");
    }
}

/// The QEMU qcode for a character on a US layout and whether it needs Shift.
pub fn qcode(c: char) -> (&'static str, bool) {
    const LETTERS: [&str; 26] =
        ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r", "s", "t", "u", "v", "w", "x", "y", "z"];
    const DIGITS: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
    if c.is_ascii_alphabetic() {
        return (LETTERS[(c.to_ascii_lowercase() as u8 - b'a') as usize], c.is_ascii_uppercase());
    }
    if c.is_ascii_digit() {
        return (DIGITS[(c as u8 - b'0') as usize], false);
    }
    match c {
        ' ' => ("spc", false),
        '\n' => ("ret", false),
        '\t' => ("tab", false),
        '-' => ("minus", false),
        '_' => ("minus", true),
        '=' => ("equal", false),
        '+' => ("equal", true),
        '/' => ("slash", false),
        '?' => ("slash", true),
        '.' => ("dot", false),
        '>' => ("dot", true),
        ',' => ("comma", false),
        '<' => ("comma", true),
        ';' => ("semicolon", false),
        ':' => ("semicolon", true),
        '\'' => ("apostrophe", false),
        '"' => ("apostrophe", true),
        '[' => ("bracket_left", false),
        '{' => ("bracket_left", true),
        ']' => ("bracket_right", false),
        '}' => ("bracket_right", true),
        '\\' => ("backslash", false),
        '|' => ("backslash", true),
        '`' => ("grave_accent", false),
        '~' => ("grave_accent", true),
        '!' => ("1", true),
        '@' => ("2", true),
        '#' => ("3", true),
        '$' => ("4", true),
        '%' => ("5", true),
        '^' => ("6", true),
        '&' => ("7", true),
        '*' => ("8", true),
        '(' => ("9", true),
        ')' => ("0", true),
        _ => ("spc", false),
    }
}

/// What a script step needs from its surroundings.
pub struct ScriptEnv<'a> {
    /// The guest's serial log.
    pub log: &'a Path,
    /// The `/home` data disk image (for `host` steps).
    pub home: &'a Path,
    /// Where `shot` steps write their screenshots.
    pub shots: &'a Path,
}

/// Run a UI script. Steps, one per line (`#` starts a comment):
///
/// | step | effect |
/// |---|---|
/// | `key a`, `key ctrl+s` | press a key combination (QEMU qcodes) |
/// | `type text` | type text (US layout) |
/// | `press key`, `release key` | hold a key down / let it go (QEMU qcode) |
/// | `move x y`, `rel dx dy`, `screen w h` | move the pointer (absolute positions are relative to `screen`, default 1600x900) |
/// | `click`, `dclick` (optionally `X Y`: move there first), `down`, `up` | left button |
/// | `rclick`, `mclick` (optionally `X Y`) | right / middle button click |
/// | `wheel n`, `hwheel n` | n wheel steps: positive down (right), negative up (left) |
/// | `device id` | send input to that QEMU device (`device` alone: the default) |
/// | `sleep ms` | pause |
/// | `wait text` | wait up to 30 s for `text` on the serial log; failing the run if it never comes |
/// | `waitn n text` | wait up to 3 min until `text` appears `n` times (e.g. the second boot after a reset) |
/// | `shot name` | screenshot to `<shots>/<name>.ppm` |
/// | `changed a b x y w h` | fail unless the area differs between screenshots `a` and `b` (a window that stopped repainting) |
/// | `qmp {json}` | raw QMP command (hot-plug etc.) |
/// | `host command` | shell command on the host (in WSL on Windows) with `$OCHRE_HOME_IMG` = the data disk's ext4 partition; a non-zero exit fails the run |
///
/// Returns the list of failed steps (empty: all passed).
/// QMP input event for pressing or releasing a pointer button.
fn btn_event(name: &str, down: bool) -> String {
    format!(r#"{{"type":"btn","data":{{"down":{down},"button":{}}}}}"#, json_str(name))
}

/// Steps of a `wheel` / `hwheel` step: one non-zero whole number.
fn wheel_steps(rest: &str) -> Option<i32> {
    match rest.split_whitespace().collect::<Vec<_>>()[..] {
        [n] => n.parse().ok().filter(|&n: &i32| n != 0),
        _ => None,
    }
}

/// The QEMU button for one wheel step: positive is down (or right).
fn wheel_button(steps: i32, horizontal: bool) -> &'static str {
    match (horizontal, steps > 0) {
        (false, true) => "wheel-down",
        (false, false) => "wheel-up",
        (true, true) => "wheel-right",
        (true, false) => "wheel-left",
    }
}

/// Exactly two whole numbers (a step with anything else is a mistake in the case).
fn pair(rest: &str) -> Option<(i32, i32)> {
    let w: Vec<&str> = rest.split_whitespace().collect();
    match w[..] {
        [a, b] => Some((a.parse().ok()?, b.parse().ok()?)),
        _ => None,
    }
}

pub fn run_script(q: &mut Qmp, text: &str, env: &ScriptEnv) -> Vec<String> {
    let mut failed = Vec::new();
    let (mut sw, mut sh) = (1600, 900);
    let nums = |rest: &str| -> Vec<i32> { rest.split_whitespace().filter_map(|x| x.parse().ok()).collect() };
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (cmd, rest) = line.split_once(' ').unwrap_or((line, ""));
        let bad = |what: &str| format!("line {}: `{}`: {}", n + 1, line, what);
        match cmd {
            "key" => q.send_key(&rest.split('+').collect::<Vec<_>>()),
            "press" => q.key_state(rest.trim(), true),
            "release" => q.key_state(rest.trim(), false),
            "type" => q.type_text(rest),
            "move" => match pair(rest) {
                Some((x, y)) => q.mouse_move_abs(x, y, sw, sh),
                None => failed.push(bad("expected `move X Y`")),
            },
            "screen" => match pair(rest) {
                Some((w, h)) if w > 0 && h > 0 => (sw, sh) = (w, h),
                _ => failed.push(bad("expected `screen WIDTH HEIGHT`")),
            },
            "rel" => match pair(rest) {
                Some((dx, dy)) => q.mouse_rel(dx, dy),
                None => failed.push(bad("expected `rel DX DY`")),
            },
            "device" => q.device = Some(rest.trim().to_string()).filter(|d| !d.is_empty()),
            "down" => q.mouse_button(true),
            "up" => q.mouse_button(false),
            "click" | "dclick" | "rclick" | "mclick" if !rest.trim().is_empty() && pair(rest).is_none() => failed.push(bad("expected no arguments or X Y")),
            "rclick" | "mclick" => {
                if let Some((x, y)) = pair(rest) {
                    q.mouse_move_abs(x, y, sw, sh);
                    std::thread::sleep(Duration::from_millis(120));
                }
                q.button_click(if cmd == "rclick" { "right" } else { "middle" });
            }
            "wheel" | "hwheel" => match wheel_steps(rest) {
                Some(n) => {
                    for _ in 0..n.unsigned_abs() {
                        q.button_click(wheel_button(n, cmd == "hwheel"));
                        std::thread::sleep(Duration::from_millis(40));
                    }
                }
                None => failed.push(bad("expected `wheel N` / `hwheel N` with N a non-zero whole number")),
            },
            "click" => {
                if let Some((x, y)) = pair(rest) {
                    q.mouse_move_abs(x, y, sw, sh);
                    std::thread::sleep(Duration::from_millis(120));
                }
                q.mouse_button(true);
                std::thread::sleep(Duration::from_millis(60));
                q.mouse_button(false);
            }
            "dclick" => {
                if let Some((x, y)) = pair(rest) {
                    q.mouse_move_abs(x, y, sw, sh);
                    std::thread::sleep(Duration::from_millis(120));
                }
                for _ in 0..2 {
                    q.mouse_button(true);
                    std::thread::sleep(Duration::from_millis(40));
                    q.mouse_button(false);
                    std::thread::sleep(Duration::from_millis(60));
                }
            }
            "sleep" => match rest.trim().parse() {
                Ok(ms) => std::thread::sleep(Duration::from_millis(ms)),
                Err(_) => failed.push(bad("expected `sleep MILLISECONDS`")),
            },
            "qmp" => println!("qmp: {}", q.cmd(rest).trim()),
            "shot" => {
                q.screendump(&env.shots.join(format!("{rest}.ppm")));
                std::thread::sleep(Duration::from_millis(300));
            }
            "changed" => {
                let parts: Vec<&str> = rest.split_whitespace().collect();
                let ok = match parts[..] {
                    [a, b, ..] => {
                        let r = nums(&parts[2..].join(" "));
                        let area = |n: &str| ppm_area(&env.shots.join(format!("{n}.ppm")), &r);
                        match (area(a), area(b)) {
                            (Some(x), Some(y)) => x != y,
                            _ => false,
                        }
                    }
                    _ => false,
                };
                if !ok {
                    println!("script line {}: the screen area did not change ({rest})", n + 1);
                    failed.push(format!("changed {rest}"));
                }
            }
            "wait" => {
                if !wait_for_text(env.log, rest, WAIT_TIMEOUT) {
                    println!("script line {}: `{rest}` did not appear on the serial log", n + 1);
                    failed.push(format!("wait {rest}"));
                }
            }
            "waitn" => {
                let (count, text) = rest.split_once(' ').unwrap_or(("1", rest));
                let count: usize = count.parse().unwrap_or(1);
                if !wait_for_count(env.log, text, count, REBOOT_TIMEOUT) {
                    println!("script line {}: `{text}` did not appear {count} times on the serial log", n + 1);
                    failed.push(format!("waitn {rest}"));
                }
            }
            "host" => {
                if !host_step(rest, env.home) {
                    failed.push(format!("host {rest}"));
                }
            }
            _ => {
                println!("script line {}: unknown step `{cmd}`", n + 1);
                failed.push(format!("unknown step {cmd}"));
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    failed
}

/// The pixels of area `[x, y, w, h]` of a binary PPM (P6, 8-bit) screenshot;
/// the whole image if no area is given. None if the file is not such a PPM
/// or the area is outside it.
pub fn ppm_area(path: &Path, r: &[i32]) -> Option<Vec<u8>> {
    let d = fs::read(path).ok()?;
    // Header: "P6" w h maxval, separated by whitespace, then one whitespace byte.
    let mut fields = Vec::new();
    let mut i = 0;
    while fields.len() < 4 {
        while d.get(i)?.is_ascii_whitespace() {
            i += 1;
        }
        let start = i;
        while !d.get(i)?.is_ascii_whitespace() {
            i += 1;
        }
        fields.push(std::str::from_utf8(&d[start..i]).ok()?.to_string());
    }
    i += 1;
    if fields[0] != "P6" || fields[3] != "255" {
        return None;
    }
    let (w, h): (usize, usize) = (fields[1].parse().ok()?, fields[2].parse().ok()?);
    let px = d.get(i..i + w * h * 3)?;
    let (x, y, aw, ah) = match r {
        [x, y, aw, ah, ..] => (*x as usize, *y as usize, *aw as usize, *ah as usize),
        _ => (0, 0, w, h),
    };
    if x + aw > w || y + ah > h {
        return None;
    }
    let mut out = Vec::with_capacity(aw * ah * 3);
    for row in y..y + ah {
        out.extend_from_slice(&px[(row * w + x) * 3..(row * w + x + aw) * 3]);
    }
    Some(out)
}

/// How long `waitn` waits (long enough for a full reboot under emulation).
pub const REBOOT_TIMEOUT: Duration = Duration::from_secs(180);

/// Wait until `text` is on the serial log.
pub fn wait_for_text(log: &Path, text: &str, timeout: Duration) -> bool {
    wait_for_count(log, text, 1, timeout)
}

/// Wait until `text` is on the serial log at least `count` times.
pub fn wait_for_count(log: &Path, text: &str, count: usize, timeout: Duration) -> bool {
    let start = Instant::now();
    loop {
        if fs::read_to_string(log).unwrap_or_default().matches(text).count() >= count {
            return true;
        }
        if start.elapsed() > timeout {
            return false;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// A `host` step: a shell command with `$OCHRE_HOME_IMG` set.
fn host_step(command: &str, home: &Path) -> bool {
    let mut c = hostcmd::command("sh");
    c.arg("-c").arg(command);
    hostcmd::env(&mut c, "OCHRE_HOME_IMG", crate::image::ext4_spec(home));
    let out = c.output();
    let good = out.as_ref().is_ok_and(|o| o.status.success());
    if let Ok(o) = &out {
        for l in String::from_utf8_lossy(&o.stdout).lines().chain(String::from_utf8_lossy(&o.stderr).lines()) {
            println!("host: {l}");
        }
    }
    println!("host: `{command}` {}", if good { "ok" } else { "FAILED" });
    good
}

#[cfg(test)]
mod tests {
    #[test]
    fn ppm_areas() {
        let dir = std::env::temp_dir().join(format!("gom-ppm-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.ppm");
        let mut d = b"P6\n4 3\n255\n".to_vec();
        d.extend((0..36).map(|i| i as u8));
        std::fs::write(&p, &d).unwrap();
        assert_eq!(ppm_area(&p, &[1, 1, 2, 1]).unwrap(), vec![15, 16, 17, 18, 19, 20]);
        assert_eq!(ppm_area(&p, &[]).unwrap().len(), 36);
        assert!(ppm_area(&p, &[3, 0, 2, 1]).is_none());
        assert!(ppm_area(&p, &[0, 2, 1, 2]).is_none());
        std::fs::write(&p, b"P5\n1 1\n255\n\0").unwrap();
        assert!(ppm_area(&p, &[]).is_none());
        std::fs::write(&p, b"P6\n4 3\n255\n\0\0").unwrap();
        assert!(ppm_area(&p, &[]).is_none());
        assert!(ppm_area(&dir.join("missing.ppm"), &[]).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::*;

    #[test]
    fn step_arguments() {
        assert_eq!(pair("431 246"), Some((431, 246)));
        assert_eq!(pair(" -5  7 "), Some((-5, 7)));
        assert_eq!(pair(""), None);
        assert_eq!(pair("10"), None);
        assert_eq!(pair("1 2 3"), None);
        assert_eq!(pair("x 2"), None);
        assert_eq!(pair("1.5 2"), None);
    }

    #[test]
    fn button_events() {
        assert_eq!(btn_event("right", true), r#"{"type":"btn","data":{"down":true,"button":"right"}}"#);
        assert_eq!(btn_event("middle", false), r#"{"type":"btn","data":{"down":false,"button":"middle"}}"#);
    }

    #[test]
    fn wheel_steps_and_buttons() {
        assert_eq!(wheel_steps("3"), Some(3));
        assert_eq!(wheel_steps(" -2 "), Some(-2));
        assert_eq!(wheel_steps("0"), None);
        assert_eq!(wheel_steps(""), None);
        assert_eq!(wheel_steps("x"), None);
        assert_eq!(wheel_steps("1 2"), None);
        assert_eq!(wheel_button(2, false), "wheel-down");
        assert_eq!(wheel_button(-1, false), "wheel-up");
        assert_eq!(wheel_button(1, true), "wheel-right");
        assert_eq!(wheel_button(-4, true), "wheel-left");
    }

    #[test]
    fn json_escapes_windows_paths() {
        assert_eq!(json_str(r"D:\OchreOS\build\a.ppm"), r#""D:\\OchreOS\\build\\a.ppm""#);
        assert_eq!(json_str("a\"b\nc"), r#""a\"b\nc""#);
        assert_eq!(json_str("\u{1}"), r#""\u0001""#);
    }

    #[test]
    fn qcodes() {
        assert_eq!(qcode('a'), ("a", false));
        assert_eq!(qcode('Z'), ("z", true));
        assert_eq!(qcode('7'), ("7", false));
        assert_eq!(qcode('&'), ("7", true));
        assert_eq!(qcode(':'), ("semicolon", true));
        assert_eq!(qcode('\n'), ("ret", false));
        // Characters without a key on a US layout type a space rather than nothing.
        assert_eq!(qcode('ก'), ("spc", false));
    }

    #[test]
    fn free_ports_differ_and_bind() {
        let a = free_port();
        assert!(a > 0);
        assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, a)).is_ok());
        assert_eq!(qemu_arg(4444), "tcp:127.0.0.1:4444,server=on,wait=off");
    }
}
