//! Child processes: SPAWN_EX (program, arguments, working directory and
//! the descriptors that become its stdin, stdout and stderr), WAIT, KILL.
//! Ochre gives a new process no environment, so a command whose
//! environment was changed is refused rather than run with it ignored.

use super::env::{CommandEnv, CommandEnvs, CommandResolvedEnvs};
pub use crate::ffi::OsString as EnvKey;
use crate::ffi::{OsStr, OsString};
use crate::num::NonZero;
use crate::path::Path;
use crate::process::StdioPipes;
use crate::sys::fs::File;
use crate::sys::pal::{abi, call, cvt, syscall};
use crate::sys::pipe::Pipe;
use crate::{fmt, io};

pub struct Command {
    program: OsString,
    args: Vec<OsString>,
    env: CommandEnv,
    cwd: Option<OsString>,
    stdin: Option<Stdio>,
    stdout: Option<Stdio>,
    stderr: Option<Stdio>,
}

#[derive(Debug)]
pub enum Stdio {
    Inherit,
    Null,
    MakePipe,
    ParentStdout,
    ParentStderr,
    InheritFile(File),
    InheritPipe(Pipe),
}

impl Command {
    pub fn new(program: &OsStr) -> Command {
        Command { program: program.to_owned(), args: vec![program.to_owned()], env: Default::default(), cwd: None, stdin: None, stdout: None, stderr: None }
    }
    pub fn arg(&mut self, arg: &OsStr) {
        self.args.push(arg.to_owned());
    }
    pub fn env_mut(&mut self) -> &mut CommandEnv {
        &mut self.env
    }
    pub fn cwd(&mut self, dir: &OsStr) {
        self.cwd = Some(dir.to_owned());
    }
    pub fn stdin(&mut self, stdin: Stdio) {
        self.stdin = Some(stdin);
    }
    pub fn stdout(&mut self, stdout: Stdio) {
        self.stdout = Some(stdout);
    }
    pub fn stderr(&mut self, stderr: Stdio) {
        self.stderr = Some(stderr);
    }
    pub fn get_program(&self) -> &OsStr {
        &self.program
    }
    pub fn get_args(&self) -> CommandArgs<'_> {
        let mut iter = self.args.iter();
        iter.next();
        CommandArgs { iter }
    }
    pub fn get_envs(&self) -> CommandEnvs<'_> {
        self.env.iter()
    }
    pub fn get_env_clear(&self) -> bool {
        self.env.does_clear()
    }
    pub fn get_resolved_envs(&self) -> CommandResolvedEnvs {
        CommandResolvedEnvs::new(self.env.capture())
    }
    pub fn get_current_dir(&self) -> Option<&Path> {
        self.cwd.as_ref().map(|cs| Path::new(cs))
    }

    pub fn spawn(&mut self, default: Stdio, needs_stdin: bool) -> io::Result<(Process, StdioPipes)> {
        if !self.env.is_unchanged() {
            return Err(io::const_error!(io::ErrorKind::Unsupported, "Ochre cannot give a new process environment variables"));
        }
        let text = |s: &OsStr| -> io::Result<String> {
            let s = s.to_str().ok_or(io::const_error!(io::ErrorKind::InvalidInput, "program, argument or folder is not valid UTF-8"))?;
            if s.contains('\0') {
                return Err(io::const_error!(io::ErrorKind::InvalidInput, "NUL in a program name or argument"));
            }
            Ok(s.to_string())
        };
        let program = text(&self.program)?;
        if program.is_empty() {
            return Err(io::const_error!(io::ErrorKind::InvalidInput, "empty program name"));
        }
        let mut args = String::new();
        for a in &self.args[1..] {
            let a = text(a)?;
            if a.is_empty() {
                return Err(io::const_error!(io::ErrorKind::InvalidInput, "Ochre cannot pass an empty argument"));
            }
            args.push_str(&a);
            args.push('\0');
        }
        let cwd = match &self.cwd {
            Some(c) => text(c)?,
            None => String::new(),
        };
        // Descriptors for the child: (fd for SPAWN_EX, our end if a pipe).
        let mut ours: [Option<Pipe>; 3] = [None, None, None];
        let mut theirs: Vec<Pipe> = Vec::new();
        // What each stream becomes: a descriptor of ours to pass, none, or a new pipe.
        enum Choice {
            Fd(i32),
            Pipe,
        }
        let choose = |s: &Option<Stdio>, i: usize| -> Choice {
            let own = |x: &Stdio| match x {
                Stdio::Inherit => Choice::Fd(i as i32),
                Stdio::Null => Choice::Fd(-1),
                Stdio::ParentStdout => Choice::Fd(1),
                Stdio::ParentStderr => Choice::Fd(2),
                Stdio::InheritFile(f) => Choice::Fd(f.fd() as i32),
                Stdio::InheritPipe(p) => Choice::Fd(p.fd() as i32),
                Stdio::MakePipe => Choice::Pipe,
            };
            match s {
                Some(x) => own(x),
                None if i == 0 && !needs_stdin => Choice::Fd(-1),
                None => match default {
                    Stdio::MakePipe => Choice::Pipe,
                    Stdio::Null => Choice::Fd(-1),
                    _ => Choice::Fd(i as i32),
                },
            }
        };
        let mut fds = [-1i32; 3];
        let choices = [choose(&self.stdin, 0), choose(&self.stdout, 1), choose(&self.stderr, 2)];
        for (i, c) in choices.into_iter().enumerate() {
            fds[i] = match c {
                Choice::Fd(fd) => fd,
                Choice::Pipe => {
                    let (r, w) = crate::sys::pipe::pipe()?;
                    let (child, parent) = if i == 0 { (r, w) } else { (w, r) };
                    let fd = child.fd() as i32;
                    theirs.push(child);
                    ours[i] = Some(parent);
                    fd
                }
            };
        }
        let ex = abi::SpawnEx { stdio: fds, cwd_ptr: cwd.as_ptr() as u64, cwd_len: cwd.len() as u64, ..Default::default() };
        let r = unsafe { syscall(abi::sys::SPAWN_EX, program.as_ptr() as usize, program.len(), args.as_ptr() as usize, args.len(), &ex as *const abi::SpawnEx as usize) };
        // The child has its copies: close our references to its ends.
        drop(theirs);
        let pid = cvt(r)? as u32;
        let [stdin, stdout, stderr] = ours;
        Ok((Process { pid, status: None }, StdioPipes { stdin, stdout, stderr }))
    }
}

pub fn output(cmd: &mut Command) -> io::Result<(ExitStatus, Vec<u8>, Vec<u8>)> {
    let (mut p, mut pipes) = cmd.spawn(Stdio::MakePipe, false)?;
    drop(pipes.stdin.take());
    let (mut out, mut err) = (Vec::new(), Vec::new());
    match (pipes.stdout.take(), pipes.stderr.take()) {
        (Some(o), Some(e)) => read_output(o, &mut out, e, &mut err)?,
        (Some(o), None) => {
            o.read_to_end(&mut out)?;
        }
        (None, Some(e)) => {
            e.read_to_end(&mut err)?;
        }
        (None, None) => {}
    }
    Ok((p.wait()?, out, err))
}

impl From<ChildPipe> for Stdio {
    fn from(pipe: ChildPipe) -> Stdio {
        Stdio::InheritPipe(pipe)
    }
}
impl From<io::Stdout> for Stdio {
    fn from(_: io::Stdout) -> Stdio {
        Stdio::ParentStdout
    }
}
impl From<io::Stderr> for Stdio {
    fn from(_: io::Stderr) -> Stdio {
        Stdio::ParentStderr
    }
}
impl From<File> for Stdio {
    fn from(file: File) -> Stdio {
        Stdio::InheritFile(file)
    }
}

impl fmt::Debug for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(ref cwd) = self.cwd {
            write!(f, "cd {cwd:?} && ")?;
        }
        write!(f, "{:?}", self.args[0])?;
        for arg in &self.args[1..] {
            write!(f, " {:?}", arg)?;
        }
        Ok(())
    }
}

/// How a process ended: its exit code, or a negative code when the kernel
/// ended it (a fault or a signal).
#[derive(PartialEq, Eq, Clone, Copy, Debug, Default)]
pub struct ExitStatus(i32);

impl ExitStatus {
    pub fn exit_ok(&self) -> Result<(), ExitStatusError> {
        if self.0 == 0 { Ok(()) } else { Err(ExitStatusError(*self)) }
    }
    pub fn code(&self) -> Option<i32> {
        if self.0 >= 0 { Some(self.0) } else { None }
    }
}

impl fmt::Display for ExitStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 >= 0 { write!(f, "exit status: {}", self.0) } else { write!(f, "ended by the system ({})", self.0) }
    }
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub struct ExitStatusError(ExitStatus);

impl Into<ExitStatus> for ExitStatusError {
    fn into(self) -> ExitStatus {
        self.0
    }
}

impl ExitStatusError {
    pub fn code(self) -> Option<NonZero<i32>> {
        self.0.code().and_then(NonZero::new)
    }
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub struct ExitCode(u8);

impl ExitCode {
    pub const SUCCESS: ExitCode = ExitCode(0);
    pub const FAILURE: ExitCode = ExitCode(1);
    pub fn as_i32(&self) -> i32 {
        self.0 as i32
    }
}

impl From<u8> for ExitCode {
    fn from(code: u8) -> Self {
        Self(code)
    }
}

pub struct Process {
    pid: u32,
    status: Option<ExitStatus>,
}

impl Process {
    pub fn id(&self) -> u32 {
        self.pid
    }
    pub fn kill(&mut self) -> io::Result<()> {
        if self.status.is_some() {
            return Ok(());
        }
        cvt(call(abi::sys::KILL, self.pid as usize, 0, 0)).map(|_| ())
    }
    fn wait_ms(&mut self, ms: usize) -> io::Result<Option<ExitStatus>> {
        if let Some(s) = self.status {
            return Ok(Some(s));
        }
        let mut code: i32 = 0;
        let r = call(abi::sys::WAIT, self.pid as usize, ms, &mut code as *mut i32 as usize);
        if r == -abi::err::ETIMEDOUT || r == -abi::err::EAGAIN {
            return Ok(None);
        }
        cvt(r)?;
        self.status = Some(ExitStatus(code));
        Ok(self.status)
    }
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        loop {
            if let Some(s) = self.wait_ms(usize::MAX)? {
                return Ok(s);
            }
        }
    }
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.wait_ms(0)
    }
}

pub struct CommandArgs<'a> {
    iter: crate::slice::Iter<'a, OsString>,
}

impl<'a> Iterator for CommandArgs<'a> {
    type Item = &'a OsStr;
    fn next(&mut self) -> Option<&'a OsStr> {
        self.iter.next().map(|os| &**os)
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.iter.size_hint()
    }
}

impl<'a> ExactSizeIterator for CommandArgs<'a> {
    fn len(&self) -> usize {
        self.iter.len()
    }
    fn is_empty(&self) -> bool {
        self.iter.is_empty()
    }
}

impl<'a> fmt::Debug for CommandArgs<'a> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter.clone()).finish()
    }
}

pub type ChildPipe = crate::sys::pipe::Pipe;

/// Read both pipes to the end without deadlocking on a full one: stderr is
/// read by a helper thread.
pub fn read_output(out: ChildPipe, stdout: &mut Vec<u8>, err: ChildPipe, stderr: &mut Vec<u8>) -> io::Result<()> {
    let h = crate::thread::spawn(move || {
        let mut v = Vec::new();
        err.read_to_end(&mut v).map(|_| v)
    });
    let r = out.read_to_end(stdout);
    let e = h.join().map_err(|_| io::const_error!(io::ErrorKind::Other, "reading stderr failed"))??;
    stderr.extend_from_slice(&e);
    r.map(|_| ())
}

pub fn getpid() -> u32 {
    call(abi::sys::GETPID, 0, 0, 0) as u32
}
