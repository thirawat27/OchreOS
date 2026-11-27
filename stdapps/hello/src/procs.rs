//! Environment variables and child processes, with their refusals.
use std::env;
use std::io::{ErrorKind, Read, Write};
use std::process::{Command, Stdio};

pub fn run(check: &mut dyn FnMut(&str, bool)) {
    // Defaults like the C library's, and changes within the process.
    check("env HOME and PATH", env::var("HOME").as_deref() == Ok("/home") && env::var("PATH").is_ok_and(|p| p.contains("/sys/apps")));
    unsafe { env::set_var("OCHRE_TEST", "สวัสดี") };
    check("env set and get", env::var("OCHRE_TEST").as_deref() == Ok("สวัสดี"));
    check("env listed", env::vars().any(|(k, _)| k == "OCHRE_TEST"));
    unsafe { env::remove_var("OCHRE_TEST") };
    check("env removed", env::var("OCHRE_TEST").is_err());
    check("env missing is NotPresent", matches!(env::var("NO_SUCH_VAR"), Err(env::VarError::NotPresent)));

    // A child's output, exit code and arguments.
    let out = Command::new("hello").arg("--echo").arg("a b").output();
    check("Command output", out.as_ref().is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout) == "echo: [\"a b\"]\n"));
    let st = Command::new("hello").arg("--exit").arg("3").status();
    check("exit code of a child", st.as_ref().ok().and_then(|s| s.code()) == Some(3));
    check("failed status is not ok", st.is_ok_and(|s| !s.success()));
    // stdin through a pipe, stderr kept apart.
    let mut child = Command::new("hello").arg("--cat").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
    let piped = match child.as_mut() {
        Ok(c) => {
            if let Some(mut i) = c.stdin.take() {
                let _ = i.write_all(b"through a pipe\n");
            } // dropped: the child sees the end of its input
            let mut s = String::new();
            let _ = c.stdout.take().map(|mut o| o.read_to_string(&mut s));
            let mut e = String::new();
            let _ = c.stderr.take().map(|mut o| o.read_to_string(&mut e));
            c.wait().is_ok_and(|s| s.success()) && s == "through a pipe\n" && e == "cat: done\n"
        }
        Err(_) => false,
    };
    check("stdin, stdout and stderr pipes", piped);
    // Working directory of the child.
    let o = Command::new("hello").arg("--pwd").current_dir("/tmp").output();
    check("child working directory", o.is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "/tmp"));
    // try_wait and kill.
    let mut c = Command::new("hello").arg("--sleep").spawn().unwrap();
    let running = c.try_wait().is_ok_and(|s| s.is_none());
    let killed = c.kill().is_ok() && c.wait().is_ok_and(|s| !s.success());
    check("try_wait and kill", running && killed);
    check("process id", std::process::id() > 0);

    // Refusals.
    let e = Command::new("no-such-program").status().err().map(|e| e.kind());
    check("missing program is NotFound", e == Some(ErrorKind::NotFound));
    let e = Command::new("hello").env("X", "1").status().err().map(|e| e.kind());
    check("child environment refused", e == Some(ErrorKind::Unsupported));
    let e = Command::new("hello").arg("").status().err().map(|e| e.kind());
    check("empty argument refused", e == Some(ErrorKind::InvalidInput));
    let e = Command::new("hello").current_dir("/nowhere").status();
    check("missing working directory refused", e.is_err() || e.is_ok_and(|s| !s.success()));
}
