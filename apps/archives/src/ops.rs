//! The work of the Archives app, without any user interface: open, extract
//! into a new folder (never over existing files), create from a folder.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use archive::{Limits, NewEntry};

/// Archives larger than this are not opened (everything is read into memory).
pub const MAX_FILE: u64 = 512 << 20;

pub fn limits() -> Limits {
    Limits { max_total: 1 << 30, max_entries: 100_000 }
}

fn err(e: isize) -> String {
    abi::err::name(e).to_string()
}

/// The archive's bytes, checked for size first.
pub fn read(path: &str) -> Result<Vec<u8>, String> {
    let st = rt::fs::stat(path).map_err(|e| format!("{path}: {}", err(e)))?;
    if st.is_dir != 0 {
        return Err(format!("{path} is a folder"));
    }
    if st.size > MAX_FILE {
        return Err(format!("{path} is larger than {} MB", MAX_FILE >> 20));
    }
    rt::fs::read(path).map_err(|e| format!("{path}: {}", err(e)))
}

/// `dir/name`, or `dir/name (2)`, ... : a name nothing has yet.
pub fn fresh(dir: &str, name: &str) -> String {
    let first = rt::fs::join(dir, name);
    if !rt::fs::exists(&first) {
        return first;
    }
    (2..10_000).map(|i| rt::fs::join(dir, &format!("{name} ({i})"))).find(|p| !rt::fs::exists(p)).unwrap_or(first)
}

/// The archive's name without its extension(s).
pub fn stem(path: &str) -> String {
    let base = path.rsplit('/').next().unwrap_or(path);
    let lower = base.to_ascii_lowercase();
    for ext in [".tar.gz", ".tgz", ".zip", ".tar", ".gz"] {
        if lower.ends_with(ext) && base.len() > ext.len() {
            return base[..base.len() - ext.len()].to_string();
        }
    }
    format!("{base} contents")
}

fn parent(path: &str) -> String {
    match path.rfind('/') {
        Some(0) => "/".into(),
        Some(i) => path[..i].into(),
        None => ".".into(),
    }
}

fn mkdirs(path: &str) -> Result<(), String> {
    let mut cur = String::new();
    for part in path.split('/').filter(|p| !p.is_empty()) {
        cur.push('/');
        cur.push_str(part);
        if !rt::fs::exists(&cur) {
            rt::fs::mkdir(&cur).map_err(|e| format!("{cur}: {}", err(e)))?;
        }
    }
    Ok(())
}

pub struct Extracted {
    pub dir: String,
    pub files: usize,
    pub skipped: usize,
}

/// Extract every entry (or only `only`) of the archive at `path` into a new
/// folder next to it (or under `into`). Names were already made safe when
/// the archive was opened; links and devices are skipped.
pub fn extract(path: &str, into: Option<&str>, only: Option<usize>, progress: &mut dyn FnMut(usize, usize)) -> Result<Extracted, String> {
    let data = read(path)?;
    let a = archive::open(&data, path, limits()).map_err(|e| e.to_string())?;
    let base = match into {
        Some(d) => d.to_string(),
        None => fresh(&parent(path), &stem(path)),
    };
    mkdirs(&base)?;
    let (mut files, mut skipped) = (0, 0);
    let n = a.entries().len();
    for (i, e) in a.entries().iter().enumerate() {
        if only.is_some_and(|o| o != i) {
            continue;
        }
        progress(i, n);
        let target = rt::fs::join(&base, &e.name);
        if e.special {
            skipped += 1;
            continue;
        }
        if e.is_dir {
            mkdirs(&target)?;
            continue;
        }
        mkdirs(&parent(&target))?;
        let bytes = a.read(i).map_err(|x| format!("{}: {x}", e.name))?;
        if rt::fs::exists(&target) {
            return Err(format!("{target} already exists"));
        }
        rt::fs::write(&target, &bytes).map_err(|x| format!("{target}: {}", err(x)))?;
        files += 1;
    }
    Ok(Extracted { dir: base, files, skipped })
}

/// Every file and folder under `dir` (relative names), links left out.
fn walk(dir: &str, rel: &str, out: &mut Vec<(String, bool, u64)>, total: &mut u64) -> Result<(), String> {
    let mut list = rt::fs::read_dir(dir).map_err(|e| format!("{dir}: {}", err(e)))?;
    list.sort_by(|a, b| a.name().cmp(b.name()));
    for e in list {
        let full = rt::fs::join(dir, e.name());
        let name = if rel.is_empty() { e.name().to_string() } else { format!("{rel}/{}", e.name()) };
        let st = rt::fs::lstat(&full).map_err(|x| format!("{full}: {}", err(x)))?;
        if st.is_link != 0 {
            continue;
        }
        if out.len() >= 100_000 {
            return Err("too many files".into());
        }
        if st.is_dir != 0 {
            out.push((name.clone(), true, 0));
            walk(&full, &name, out, total)?;
        } else {
            *total += st.size;
            if *total > MAX_FILE {
                return Err(format!("the files are larger than {} MB together", MAX_FILE >> 20));
            }
            out.push((name, false, st.size));
        }
    }
    Ok(())
}

/// Pack folder `dir` into `out` (.zip, .tar or .tar.gz/.tgz by its name).
/// Returns the number of files.
pub fn create(dir: &str, out: &str) -> Result<usize, String> {
    let st = rt::fs::stat(dir).map_err(|e| format!("{dir}: {}", err(e)))?;
    if st.is_dir == 0 {
        return Err(format!("{dir} is not a folder"));
    }
    if rt::fs::exists(out) {
        return Err(format!("{out} already exists"));
    }
    let lower = out.to_ascii_lowercase();
    let kind = if lower.ends_with(".zip") {
        0
    } else if lower.ends_with(".tar") {
        1
    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        2
    } else {
        return Err("the name must end in .zip, .tar or .tar.gz".into());
    };
    let top = dir.trim_end_matches('/').rsplit('/').next().unwrap_or("folder").to_string();
    let mut list = Vec::new();
    let mut total = 0;
    walk(dir, "", &mut list, &mut total)?;
    let mut datas = Vec::with_capacity(list.len());
    for (name, is_dir, _) in &list {
        datas.push(if *is_dir { Vec::new() } else { rt::fs::read(&rt::fs::join(dir, name)).map_err(|e| format!("{name}: {}", err(e)))? });
    }
    let names: Vec<String> = core::iter::once(top.clone()).chain(list.iter().map(|(n, _, _)| format!("{top}/{n}"))).collect();
    let now = rt::time::now_ms() / 1000;
    let mut items = alloc::vec![NewEntry { name: &names[0], data: &[], is_dir: true, mtime: now, mode: 0 }];
    for (i, (_, is_dir, _)) in list.iter().enumerate() {
        items.push(NewEntry { name: &names[i + 1], data: &datas[i], is_dir: *is_dir, mtime: now, mode: 0 });
    }
    let bytes = match kind {
        0 => archive::write_zip(&items),
        1 => archive::write_tar(&items),
        _ => archive::write_tar(&items).map(|t| archive::gzip(&t)),
    }
    .map_err(|e| e.to_string())?;
    rt::fs::write(out, &bytes).map_err(|e| format!("{out}: {}", err(e)))?;
    Ok(list.iter().filter(|x| !x.1).count())
}
