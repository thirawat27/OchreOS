//! `pkg`: the App Store from the command line.
//!
//! ```text
//! pkg list                 packages the sources offer (and which are installed)
//! pkg installed            installed packages
//! pkg info NAME            details of a package
//! pkg search WORDS         packages whose name, title or summary match
//! pkg install NAME|FILE    install a package by name, or a local .opk file
//! pkg remove NAME          remove an installed package
//! pkg upgrade              install every newer version the sources offer
//! pkg sources              list sources; pkg source add|remove URL
//! ```
#![no_std]
#![no_main]

extern crate alloc;

#[path = "../ops.rs"]
mod ops;

use alloc::format;
use alloc::string::{String, ToString};

rt::entry!(main);

fn usage() -> i32 {
    rt::println!(
        "usage: pkg list | installed | info NAME | search WORDS | install NAME|FILE.opk [--downgrade] | remove NAME | upgrade | sources | source add|remove URL"
    );
    2
}

fn fail(msg: &str) -> i32 {
    rt::println!("pkg: {msg}");
    ops::log(&format!("refused: {msg}"));
    1
}

fn report_errors(cat: &ops::Catalog) {
    for (s, e) in &cat.errors {
        rt::println!("pkg: source {s} not used: {e}");
    }
}

fn main() -> i32 {
    let args = rt::args();
    let arg = |i: usize| args.get(i).map(|s| s.as_str());
    match arg(0) {
        Some("list") => {
            let cat = ops::catalog();
            report_errors(&cat);
            let inst = ops::installed();
            for a in &cat.items {
                let m = &a.entry.manifest;
                let mark = match inst.iter().find(|i| i.manifest.name == m.name) {
                    Some(i) if i.manifest.version < m.version => format!(" [installed {}, update]", i.manifest.version),
                    Some(_) => String::from(" [installed]"),
                    None => String::new(),
                };
                rt::println!("{} {} - {}{}", m.name, m.version, m.title, mark);
            }
            ops::log(&format!("{} packages available from {} sources", cat.items.len(), ops::sources().len()));
            0
        }
        Some("installed") => {
            let inst = ops::installed();
            for i in &inst {
                rt::println!("{} {} ({})", i.manifest.name, i.manifest.version, i.source);
            }
            ops::log(&format!("{} packages installed", inst.len()));
            0
        }
        Some("info") => {
            let Some(name) = arg(1) else { return usage() };
            let cat = ops::catalog();
            let Some(a) = cat.find(name) else { return fail(&format!("no package called {name}")) };
            let m = &a.entry.manifest;
            rt::println!(
                "{} {} ({})\n{}\n{}\ncategory: {}\nsize: {}\nsource: {} ({})",
                m.name,
                m.version,
                m.arch,
                m.title,
                m.summary,
                m.category,
                ops::size_text(a.entry.size),
                a.origin,
                a.source
            );
            0
        }
        Some("search") => {
            let words: alloc::vec::Vec<String> = args[1..].iter().map(|w| w.to_lowercase()).collect();
            if words.is_empty() || words.iter().any(|w| w.len() > 64) {
                return fail("nothing to search for");
            }
            let cat = ops::catalog();
            let mut n = 0;
            for a in &cat.items {
                let m = &a.entry.manifest;
                let hay = format!("{} {} {} {}", m.name, m.title, m.summary, m.title_th.as_deref().unwrap_or("")).to_lowercase();
                if words.iter().all(|w| hay.contains(w.as_str())) {
                    rt::println!("{} {} - {}", m.name, m.version, m.title);
                    n += 1;
                }
            }
            ops::log(&format!("search found {n} packages"));
            0
        }
        Some("install") => {
            let Some(what) = arg(1) else { return usage() };
            let downgrade = args.iter().any(|a| a == "--downgrade");
            let r = if what.ends_with(".opk") || what.contains('/') {
                ops::install_file(what)
            } else {
                if let Err(e) = pkg::check_name(what) {
                    return fail(&e.to_string());
                }
                let cat = ops::catalog();
                report_errors(&cat);
                match cat.find(what) {
                    Some(a) => ops::install(a, downgrade),
                    None => Err(format!("no source offers {what}")),
                }
            };
            match r {
                Ok(m) => {
                    rt::println!("pkg: {m}");
                    0
                }
                Err(e) => fail(&e),
            }
        }
        Some("remove") => {
            let Some(name) = arg(1) else { return usage() };
            match ops::remove(name) {
                Ok(m) => {
                    rt::println!("pkg: {m}");
                    0
                }
                Err(e) => fail(&e),
            }
        }
        Some("upgrade") => {
            let cat = ops::catalog();
            report_errors(&cat);
            let inst = ops::installed();
            let ups = ops::upgrades(&cat, &inst);
            let mut failed = 0;
            for a in &ups {
                match ops::install(a, false) {
                    Ok(m) => rt::println!("pkg: {m}"),
                    Err(e) => {
                        failed += 1;
                        fail(&e);
                    }
                }
            }
            ops::log(&format!("upgrade: {} upgraded, {failed} failed", ups.len() - failed));
            if failed > 0 { 1 } else { 0 }
        }
        Some("sources") => {
            for s in ops::sources() {
                rt::println!("{s}");
            }
            0
        }
        Some("source") => {
            let (Some(op), Some(url)) = (arg(1), arg(2)) else { return usage() };
            let r = match op {
                "add" => ops::add_source(url),
                "remove" => ops::remove_source(url),
                _ => return usage(),
            };
            match r {
                Ok(()) => {
                    ops::log(&format!("source {op} {url}"));
                    rt::println!("pkg: source {op} {url}");
                    0
                }
                Err(e) => fail(&e),
            }
        }
        _ => usage(),
    }
}
