//! winrun: runs simple 64-bit Windows console programs (and programs that
//! only show message boxes) on Ochre.
//!
//! `winrun <program.exe> [arguments]` maps the PE32+ image (`loader.rs`),
//! links its imports against Win32 / C runtime shims written in Rust
//! (`win/`), and runs it on its own thread. This thread shows the console
//! window (`console.rs`) and the program's message boxes; the two sides talk
//! through `host.rs`.
//!
//! Only x86-64 programs can run, and only on an x86-64 PC: on AArch64 winrun
//! explains that instead.
#![no_std]
#![no_main]

extern crate alloc;

#[cfg(target_arch = "x86_64")]
mod console;
#[cfg(target_arch = "x86_64")]
mod host;
#[cfg(target_arch = "x86_64")]
mod loader;
mod pe;
#[cfg(target_arch = "x86_64")]
mod win;

use alloc::string::String;
#[cfg(target_arch = "x86_64")]
use alloc::vec::Vec;

use ui::tr;

rt::entry!(main);

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn main() -> i32 {
    let args = rt::args();
    let Some(first) = args.first() else {
        ui::dialog::info("winrun", &tr("Usage: winrun <program.exe> [arguments]"));
        return 2;
    };
    let path = if first.starts_with('/') { first.clone() } else { rt::fs::join("/home", first) };
    run(&path, &args[1..])
}

/// A one-line description of what kind of program a file is (for the error dialog).
#[cfg(not(target_arch = "x86_64"))]
fn describe(path: &str) -> String {
    let data = rt::fs::read(path).unwrap_or_default();
    match pe::Pe::parse(&data) {
        Ok(_) => tr("This is a 64-bit Windows (x86-64) program."),
        Err(e) => tr(&e.message()),
    }
}

#[cfg(not(target_arch = "x86_64"))]
fn run(path: &str, _args: &[String]) -> i32 {
    let text = alloc::format!("{}\n\n{}\n{}", file_name(path), describe(path), tr("Windows programs need an x86-64 PC."));
    rt::println!("winrun: {}: Windows programs need an x86-64 PC", path);
    ui::dialog::message(&tr("Cannot run Windows program"), &text, ui::Icon::Warning, &[&tr("OK")]);
    1
}

#[cfg(target_arch = "x86_64")]
fn fail(path: &str, msg: &str) -> i32 {
    rt::println!("winrun: {}: {}", path, msg);
    let text = alloc::format!("{}\n\n{}", file_name(path), tr(msg));
    ui::dialog::error(&tr("Cannot run Windows program"), &text);
    1
}

#[cfg(target_arch = "x86_64")]
fn run(path: &str, args: &[String]) -> i32 {
    let data = match rt::fs::read(path) {
        Ok(d) => d,
        Err(e) => return fail(path, &alloc::format!("{} ({})", tr("The file cannot be read."), abi::err::name(e))),
    };
    win::handles::init();
    let img = match loader::load(&data, path, args) {
        Ok(i) => i,
        Err(msg) => return fail(path, &msg),
    };
    drop(data);
    win::crt::init();
    rt::println!(
        "winrun: loaded {} at {:#x} ({} KiB, {}), entry {:#x}",
        path,
        img.base,
        img.size / 1024,
        if img.gui { "GUI" } else { "console" },
        img.entry
    );
    if !img.missing.is_empty() {
        let list: Vec<&str> = img.missing.iter().map(|s| s.as_str()).collect();
        rt::println!("winrun: {} import(s) without a shim (stubs return 0): {}", list.len(), list.join(", "));
    }
    let title = String::from(file_name(path));
    {
        let mut h = host::HOST.lock();
        h.gui = img.gui;
        h.console = !img.gui;
        h.title = title.clone();
    }
    let start = alloc::boxed::Box::leak(alloc::boxed::Box::new(loader::StartInfo { base: img.base, entry: img.entry, peb: img.peb, tls_callbacks: img.tls_callbacks.clone() }));
    if let Err(e) = win::kernel32::spawn_thread(loader::program_start as *const () as usize, start as *const _ as usize, img.stack) {
        return fail(path, &alloc::format!("{} ({})", tr("Could not start the program."), e));
    }
    let _ = img.teb;
    let code = if img.gui { gui_loop(&title) } else { console::run(&title) };
    rt::println!("winrun: {} exited with code {}", path, code);
    code
}

/// GUI-subsystem programs get no console window: answer message boxes until
/// the program exits (or opens a console with AllocConsole).
#[cfg(target_arch = "x86_64")]
fn gui_loop(title: &str) -> i32 {
    loop {
        console::poll_message_box();
        let (exited, console) = {
            let h = host::HOST.lock();
            (h.exited, h.console)
        };
        if console {
            return console::run(title);
        }
        if let Some(c) = exited {
            return c as i32;
        }
        rt::time::sleep_ms(30);
    }
}
