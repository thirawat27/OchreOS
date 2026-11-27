//! What the App Store and `pkg` do on the device: read sources, verify their
//! signed indexes, install, upgrade and remove packages.
//!
//! Layout:
//! - `/sys/pkg/repo`: the repository that comes with the system (source
//!   `builtin`); `/sys/pkg/keys/*.pub`: the keys an index must be signed with.
//! - `/home/apps/NAME`: an installed program (found by name like the
//!   system's own); `/home/apps/.pkg/NAME/PACKAGE` its manifest and
//!   `/home/apps/.pkg/NAME/source` where it came from.
//! - `/home/apps/.pkg/sources`: further repositories, one `http://` or
//!   `https://` URL per line.
//!
//! An index is used only if a trusted key verifies its signature, a package
//! only if its SHA-256 is the one that index gives; nothing installed by
//! hand and no system program is ever overwritten.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub const ARCH: &str = if cfg!(target_arch = "x86_64") { "x86_64" } else { "aarch64" };
pub const BUILTIN: &str = "builtin";
const BUILTIN_DIR: &str = "/sys/pkg/repo";
const KEYS_DIR: &str = "/sys/pkg/keys";
const APPS: &str = "/home/apps";
const DB: &str = "/home/apps/.pkg";
const SOURCES: &str = "/home/apps/.pkg/sources";
/// Most extra sources.
pub const MAX_SOURCES: usize = 16;

pub fn log(s: &str) {
    rt::log(&format!("pkg: {s}"));
}

// ---- sources --------------------------------------------------------------------------------

/// `builtin` and then the added URLs.
pub fn sources() -> Vec<String> {
    let mut v = alloc::vec![BUILTIN.to_string()];
    if let Ok(t) = rt::fs::read_to_string(SOURCES) {
        for l in t.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            if check_url(l).is_ok() && !v.iter().any(|x| x == l) && v.len() <= MAX_SOURCES {
                v.push(l.to_string());
            }
        }
    }
    v
}

fn check_url(u: &str) -> Result<(), String> {
    if u.len() > 200 || u.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("not a usable address".into());
    }
    if !(u.starts_with("http://") || u.starts_with("https://")) {
        return Err("only http:// and https:// sources are supported".into());
    }
    if rt::http::Url::parse(u).is_none() {
        return Err("not a valid URL".into());
    }
    Ok(())
}

fn write_sources(list: &[String]) -> Result<(), String> {
    ensure_db()?;
    let mut t = String::new();
    for s in list.iter().filter(|s| *s != BUILTIN) {
        t.push_str(s);
        t.push('\n');
    }
    rt::fs::write(SOURCES, t.as_bytes()).map_err(|e| format!("cannot save the sources: {}", abi::err::name(e)))
}

pub fn add_source(url: &str) -> Result<(), String> {
    let url = url.trim().trim_end_matches('/');
    check_url(url)?;
    let mut list = sources();
    if list.iter().any(|s| s == url) {
        return Err(format!("{url} is already a source"));
    }
    if list.len() > MAX_SOURCES {
        return Err(format!("at most {MAX_SOURCES} sources"));
    }
    list.push(url.to_string());
    write_sources(&list)
}

pub fn remove_source(url: &str) -> Result<(), String> {
    let url = url.trim().trim_end_matches('/');
    if url == BUILTIN {
        return Err("the built-in source cannot be removed".into());
    }
    let mut list = sources();
    let n = list.len();
    list.retain(|s| s != url);
    if list.len() == n {
        return Err(format!("{url} is not a source"));
    }
    write_sources(&list)
}

// ---- fetching -------------------------------------------------------------------------------

fn keys() -> Vec<[u8; 32]> {
    rt::fs::read_dir(KEYS_DIR)
        .unwrap_or_default()
        .iter()
        .filter(|d| d.is_dir == 0 && d.name().ends_with(".pub"))
        .filter_map(|d| rt::fs::read_to_string(&format!("{KEYS_DIR}/{}", d.name())).ok())
        .filter_map(|t| pkg::parse_key(&t).ok())
        .collect()
}

/// A file of a source, at most `limit` bytes.
fn fetch(source: &str, file: &str, limit: u64) -> Result<Vec<u8>, String> {
    let data = if source == BUILTIN {
        rt::fs::read(&format!("{BUILTIN_DIR}/{file}")).map_err(|e| format!("{file}: {}", abi::err::name(e)))?
    } else {
        let url = format!("{}/{}", source.trim_end_matches('/'), file);
        let r = rt::http::get(&url).map_err(|e| format!("{url}: {e}"))?;
        if r.status != 200 {
            return Err(format!("{url}: HTTP {}", r.status));
        }
        r.body
    };
    if data.len() as u64 > limit {
        return Err(format!("{file}: too large"));
    }
    Ok(data)
}

/// A package one of the sources offers.
#[derive(Clone)]
pub struct Available {
    pub entry: pkg::Entry,
    pub source: String,
    pub origin: String,
}

/// Every package the sources offer for this architecture (the newest
/// version of each name; on a tie the earlier source), and the sources
/// that could not be used with the reason.
pub struct Catalog {
    pub items: Vec<Available>,
    pub errors: Vec<(String, String)>,
}

impl Catalog {
    pub fn find(&self, name: &str) -> Option<&Available> {
        self.items.iter().find(|a| a.entry.manifest.name == name)
    }
}

pub fn catalog() -> Catalog {
    let keys = keys();
    let mut cat = Catalog { items: Vec::new(), errors: Vec::new() };
    for src in sources() {
        let r = fetch(&src, "index", pkg::MAX_INDEX as u64)
            .and_then(|idx| fetch(&src, "index.sig", 1024).map(|sig| (idx, sig)))
            .and_then(|(idx, sig)| pkg::verify_index(&idx, &sig, &keys).map_err(|e| e.to_string()));
        match r {
            Ok(index) => {
                for e in index.entries.into_iter().filter(|e| e.manifest.arch == ARCH) {
                    match cat.items.iter_mut().find(|a| a.entry.manifest.name == e.manifest.name) {
                        Some(a) if e.manifest.version > a.entry.manifest.version => {
                            *a = Available { entry: e, source: src.clone(), origin: index.origin.clone() };
                        }
                        Some(_) => {}
                        None => cat.items.push(Available { entry: e, source: src.clone(), origin: index.origin.clone() }),
                    }
                }
            }
            Err(e) => {
                log(&format!("source {src} refused: {e}"));
                cat.errors.push((src.clone(), e));
            }
        }
    }
    cat.items.sort_by(|a, b| a.entry.manifest.title.to_lowercase().cmp(&b.entry.manifest.title.to_lowercase()));
    cat
}

// ---- installed packages ---------------------------------------------------------------------

pub struct Installed {
    pub manifest: pkg::Manifest,
    pub source: String,
}

fn db_dir(name: &str) -> String {
    format!("{DB}/{name}")
}

pub fn installed() -> Vec<Installed> {
    let mut v: Vec<Installed> = rt::fs::read_dir(DB)
        .unwrap_or_default()
        .iter()
        .filter(|d| d.is_dir != 0 && pkg::check_name(d.name()).is_ok())
        .filter_map(|d| {
            let dir = db_dir(d.name());
            let manifest = pkg::parse_manifest(&rt::fs::read_to_string(&format!("{dir}/PACKAGE")).ok()?).ok()?;
            if manifest.name != d.name() || !rt::fs::exists(&format!("{APPS}/{}", d.name())) {
                return None;
            }
            let source = rt::fs::read_to_string(&format!("{dir}/source")).map(|s| s.trim().to_string()).unwrap_or_default();
            Some(Installed { manifest, source })
        })
        .collect();
    v.sort_by(|a, b| a.manifest.name.cmp(&b.manifest.name));
    v
}

pub fn installed_version(name: &str) -> Option<pkg::Version> {
    installed().into_iter().find(|i| i.manifest.name == name).map(|i| i.manifest.version)
}

fn ensure_db() -> Result<(), String> {
    for d in [APPS, DB] {
        if !rt::fs::exists(d) {
            rt::fs::mkdir(d).map_err(|e| format!("cannot create {d}: {}", abi::err::name(e)))?;
        }
    }
    Ok(())
}

/// Download (or read), verify and install `a`. `downgrade` allows an older
/// version than the one installed.
pub fn install(a: &Available, downgrade: bool) -> Result<String, String> {
    let m = &a.entry.manifest;
    match pkg::action(installed_version(&m.name).as_ref(), &m.version) {
        pkg::Action::UpToDate => return Ok(format!("{} {} is already installed", m.name, m.version)),
        pkg::Action::Downgrade if !downgrade => {
            return Err(format!("{} {} is older than the installed version", m.name, m.version));
        }
        _ => {}
    }
    let data = fetch(&a.source, &a.entry.file, pkg::MAX_PACKAGE)?;
    let p = pkg::open_package(&data, Some(&a.entry), ARCH).map_err(|e| e.to_string())?;
    put(p, &a.source)
}

/// Install a package file from disk (no index vouches for it; logged as such).
pub fn install_file(path: &str) -> Result<String, String> {
    let data = rt::fs::read(path).map_err(|e| format!("{path}: {}", abi::err::name(e)))?;
    let p = pkg::open_package(&data, None, ARCH).map_err(|e| e.to_string())?;
    if pkg::action(installed_version(&p.manifest.name).as_ref(), &p.manifest.version) == pkg::Action::Downgrade {
        return Err(format!("{} {} is older than the installed version", p.manifest.name, p.manifest.version));
    }
    log(&format!("{path} is a local file: no signed index vouches for it"));
    put(p, &format!("file {path}"))
}

/// Write a verified package's program and records.
fn put(p: pkg::Package, source: &str) -> Result<String, String> {
    let name = p.manifest.name.clone();
    pkg::check_name(&name).map_err(|e| e.to_string())?;
    if rt::fs::exists(&format!("/sys/apps/{name}")) {
        return Err(format!("{name}: a system program has that name"));
    }
    let target = format!("{APPS}/{name}");
    let dir = db_dir(&name);
    if rt::fs::exists(&target) && !rt::fs::exists(&format!("{dir}/PACKAGE")) {
        return Err(format!("{target} was not installed by the App Store; it is left alone"));
    }
    ensure_db()?;
    if !rt::fs::exists(&dir) {
        rt::fs::mkdir(&dir).map_err(|e| format!("cannot create {dir}: {}", abi::err::name(e)))?;
    }
    let err = |what: &str, e: isize| format!("cannot write {what}: {}", abi::err::name(e));
    // The program goes in beside the records first, then replaces the old one.
    let tmp = format!("{dir}/app.new");
    rt::fs::write(&tmp, &p.app).map_err(|e| err(&tmp, e))?;
    rt::user::chmod(&tmp, 0o755).map_err(|e| err(&tmp, e))?;
    if rt::fs::exists(&target) {
        rt::fs::remove(&target).map_err(|e| err(&target, e))?;
    }
    rt::fs::rename(&tmp, &target).map_err(|e| err(&target, e))?;
    rt::fs::write(&format!("{dir}/PACKAGE"), p.manifest.to_text().as_bytes()).map_err(|e| err("the manifest", e))?;
    rt::fs::write(&format!("{dir}/source"), source.as_bytes()).map_err(|e| err("the source", e))?;
    if let Some(icon) = &p.icon {
        let _ = rt::fs::write(&format!("{dir}/icon.png"), icon);
    }
    let msg = format!("installed {} {} from {}", name, p.manifest.version, source);
    log(&msg);
    Ok(msg)
}

pub fn remove(name: &str) -> Result<String, String> {
    pkg::check_name(name).map_err(|e| e.to_string())?;
    let dir = db_dir(name);
    if !rt::fs::exists(&format!("{dir}/PACKAGE")) {
        return Err(format!("{name} is not installed from the App Store"));
    }
    let target = format!("{APPS}/{name}");
    if rt::fs::exists(&target) {
        rt::fs::remove(&target).map_err(|e| format!("cannot remove {target}: {}", abi::err::name(e)))?;
    }
    rt::fs::remove_all(&dir).map_err(|e| format!("cannot remove {dir}: {}", abi::err::name(e)))?;
    let msg = format!("removed {name}");
    log(&msg);
    Ok(msg)
}

/// Installed packages a source offers a newer version of.
pub fn upgrades<'a>(cat: &'a Catalog, inst: &[Installed]) -> Vec<&'a Available> {
    inst.iter().filter_map(|i| cat.find(&i.manifest.name).filter(|a| a.entry.manifest.version > i.manifest.version)).collect()
}

/// "1.2 MB" style size.
pub fn size_text(n: u64) -> String {
    if n >= 1 << 20 { format!("{}.{} MB", n >> 20, ((n & 0xfffff) * 10) >> 20) } else { format!("{} KB", n.div_ceil(1024)) }
}
