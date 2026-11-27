//! The package repository built with the system: apps whose Cargo.toml says
//! `[package.metadata.ochre] store = true` are not put in /sys/apps but
//! packed into signed packages (libs/pkg) in `build/repo-<arch>/`, which the
//! image carries as /sys/pkg/repo (the App Store's built-in source) together
//! with the public key in /sys/pkg/keys.
//!
//! The signing key is a 32-byte seed in `build/pkg-signing.seed`, made from
//! the system's random source the first time; `OCHRE_PKG_KEY=<file>` uses
//! another one (e.g. to sign a repository for systems built elsewhere).

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::{Arch, build_dir, root};

/// What an app's `[package.metadata.ochre]` table says about its package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreMeta {
    pub version: String,
    pub title: String,
    pub title_th: Option<String>,
    pub summary: String,
    pub summary_th: Option<String>,
    pub category: String,
}

/// Read `[package.metadata.ochre]` from a Cargo.toml text: `None` unless it
/// has `store = true`.
pub fn parse_meta(toml: &str) -> Option<StoreMeta> {
    let mut in_table = false;
    let mut kv: Vec<(String, String)> = Vec::new();
    for line in toml.lines().map(str::trim) {
        if line.starts_with('[') {
            in_table = line == "[package.metadata.ochre]";
            continue;
        }
        if in_table && let Some((k, v)) = line.split_once('=') {
            kv.push((k.trim().to_string(), v.trim().trim_matches('"').to_string()));
        }
    }
    let get = |k: &str| kv.iter().find(|(x, _)| x == k).map(|(_, v)| v.clone());
    if get("store").as_deref() != Some("true") {
        return None;
    }
    Some(StoreMeta {
        version: get("version").unwrap_or_else(|| "1.0.0".into()),
        title: get("title")?,
        title_th: get("title-th"),
        summary: get("summary").unwrap_or_default(),
        summary_th: get("summary-th"),
        category: get("category").unwrap_or_else(|| "other".into()),
    })
}

/// The store metadata of app crate `name`, if it is a store app.
pub fn store_meta(name: &str) -> Option<StoreMeta> {
    parse_meta(&fs::read_to_string(root().join("apps").join(name).join("Cargo.toml")).ok()?)
}

/// The signing seed (made on first use).
pub fn signing_seed() -> [u8; 32] {
    let path = std::env::var_os("OCHRE_PKG_KEY").map(PathBuf::from).unwrap_or_else(|| build_dir().join("pkg-signing.seed"));
    if let Ok(d) = fs::read(&path) {
        if let Ok(seed) = <[u8; 32]>::try_from(d.as_slice()) {
            return seed;
        }
        eprintln!("{} is not a 32-byte signing seed", path.display());
        std::process::exit(2);
    }
    let seed = random_seed();
    let _ = fs::create_dir_all(path.parent().unwrap_or(Path::new(".")));
    fs::write(&path, seed).unwrap_or_else(|e| panic!("cannot write {}: {e}", path.display()));
    println!("made a package signing key: {}", path.display());
    seed
}

/// 32 bytes from the operating system's random source (/dev/urandom; on
/// Windows, where gom also runs, hashes of fresh random states and time).
fn random_seed() -> [u8; 32] {
    let mut seed = [0u8; 32];
    if fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut seed)).is_ok() {
        return seed;
    }
    use std::hash::{BuildHasher, Hasher};
    let mut material = Vec::new();
    for _ in 0..16 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
        material.extend_from_slice(&h.finish().to_le_bytes());
    }
    sha256::digest(&material)
}

/// A package for each store app: (manifest, program).
pub fn store_packages(arch: Arch, apps: &[(String, PathBuf, Vec<u8>)]) -> Vec<(pkg::Manifest, Vec<u8>)> {
    let mut v = Vec::new();
    for (name, _, data) in apps {
        let Some(m) = store_meta(name) else { continue };
        let manifest = pkg::Manifest {
            name: name.clone(),
            version: pkg::Version::parse(&m.version).unwrap_or_else(|e| panic!("apps/{name}: {e}")),
            arch: arch.name().to_string(),
            title: m.title,
            title_th: m.title_th,
            summary: m.summary,
            summary_th: m.summary_th,
            category: m.category,
        };
        manifest.check().unwrap_or_else(|e| panic!("apps/{name}: {e}"));
        v.push((manifest, data.clone()));
    }
    v
}

/// Write a signed repository to `dir` (emptied first): the packages, `index`
/// and `index.sig`.
pub fn write_repo(dir: &Path, origin: &str, packages: &[(pkg::Manifest, Vec<u8>)], seed: &[u8; 32]) {
    let _ = fs::remove_dir_all(dir);
    fs::create_dir_all(dir).unwrap();
    let mut entries = Vec::new();
    for (m, app) in packages {
        let file = pkg::build_package(m, app, None).unwrap_or_else(|e| panic!("package {}: {e}", m.name));
        fs::write(dir.join(m.file_name()), &file).unwrap();
        entries.push(pkg::entry_for(m, &file));
    }
    let index = pkg::Index { origin: origin.to_string(), entries }.to_text();
    fs::write(dir.join("index"), &index).unwrap();
    fs::write(dir.join("index.sig"), pkg::sign_index(seed, index.as_bytes())).unwrap();
}

/// The repository shipped in the image for `arch`.
pub fn builtin_repo_dir(arch: Arch) -> PathBuf {
    build_dir().join(format!("repo-{}", arch.name()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata() {
        let t = "[package]\nname = \"units\"\n\n[package.metadata.ochre]\nstore = true\nversion = \"1.2.0\"\ntitle = \"Unit Converter\"\ntitle-th = \"แปลงหน่วย\"\ncategory = \"utilities\"\n\n[dependencies]\ntitle = \"no\"\n";
        let m = parse_meta(t).unwrap();
        assert_eq!(m.version, "1.2.0");
        assert_eq!(m.title, "Unit Converter");
        assert_eq!(m.title_th.as_deref(), Some("แปลงหน่วย"));
        assert_eq!(m.category, "utilities");
        assert_eq!(parse_meta("[package.metadata.ochre]\nstore = false\ntitle = \"x\"\n"), None);
        assert_eq!(parse_meta("[package]\nname = \"x\"\n"), None);
        // A store app without a title is a mistake, not a package.
        assert_eq!(parse_meta("[package.metadata.ochre]\nstore = true\n"), None);
    }

    #[test]
    fn repository_verifies() {
        let dir = std::env::temp_dir().join(format!("gom-repo-test-{}", std::process::id()));
        let mut elf = vec![0u8; 128];
        elf[..4].copy_from_slice(b"\x7fELF");
        elf[4] = 2;
        elf[5] = 1;
        elf[16] = 2;
        elf[18] = 62;
        let m = pkg::Manifest {
            name: "units".into(),
            version: pkg::Version::parse("1.0").unwrap(),
            arch: "x86_64".into(),
            title: "Units".into(),
            title_th: None,
            summary: "s".into(),
            summary_th: None,
            category: "utilities".into(),
        };
        let seed = [3u8; 32];
        write_repo(&dir, "Test", &[(m.clone(), elf)], &seed);
        let index = fs::read(dir.join("index")).unwrap();
        let sig = fs::read(dir.join("index.sig")).unwrap();
        let idx = pkg::verify_index(&index, &sig, &[pkg::public_key(&seed)]).unwrap();
        let e = idx.find("units", "x86_64").unwrap();
        let file = fs::read(dir.join(&e.file)).unwrap();
        assert!(pkg::open_package(&file, Some(e), "x86_64").is_ok());
        let _ = fs::remove_dir_all(&dir);
    }
}
