//! Ochre packages and repositories.
//!
//! A **package** (`NAME-VERSION-ARCH.opk`) is a gzip-compressed tar archive
//! holding exactly:
//! - `PACKAGE`: the manifest, `key: value` lines (see [`Manifest`]);
//! - `app`: the program, an ELF file for the package's architecture;
//! - `icon.png` (optional).
//!
//! A **repository** is a folder (on disk or behind `http://` / `https://`)
//! with `index`, `index.sig` and the packages. `index` lists every package
//! with its manifest fields, file name, size and SHA-256; `index.sig` is an
//! Ed25519 signature (RFC 8032) of `index` in hex. A device trusts an index
//! only if one of its keys verifies the signature, and a package only if its
//! SHA-256 is the one the verified index gives, so a repository can be served
//! over plain HTTP or mirrored without being trusted itself.
//!
//! Everything read from a repository or a package is checked: names,
//! versions, sizes, architecture, ELF header, archive member names. Errors
//! are returned, never panics.
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::fmt;

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

/// Largest index accepted (bytes).
pub const MAX_INDEX: usize = 1 << 20;
/// Most packages in one index.
pub const MAX_ENTRIES: usize = 2000;
/// Largest package file (compressed) and largest program in it.
pub const MAX_PACKAGE: u64 = 32 << 20;
/// Largest icon in a package.
pub const MAX_ICON: u64 = 1 << 20;
/// Longest field value in characters (titles, summaries, origin).
pub const MAX_FIELD: usize = 200;
/// Longest package name.
pub const MAX_NAME: usize = 32;
/// The first line of every index.
pub const INDEX_MAGIC: &str = "ochre-index 1";
/// Categories a package may name.
pub const CATEGORIES: [&str; 7] = ["games", "utilities", "education", "graphics", "office", "development", "other"];
/// Architectures packages are built for.
pub const ARCHES: [&str; 2] = ["x86_64", "aarch64"];

/// Why a package, index or signature was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// A name that is not 1-32 of `a-z 0-9 -`, starting with a letter.
    BadName(String),
    /// A version that is not 1-4 numbers (each below 100000) joined by dots.
    BadVersion(String),
    /// A required field is missing.
    Missing(&'static str),
    /// A field is present twice, too long, has control characters, or an
    /// unknown value (category, architecture).
    BadField(String),
    /// A line that is not `key: value`.
    BadLine(usize),
    /// The index does not start with [`INDEX_MAGIC`].
    NotAnIndex,
    /// The same package (name and architecture) is listed twice.
    Duplicate(String),
    /// Too large: index, package, program, icon or too many entries.
    TooLarge(&'static str),
    /// The signature is malformed or no trusted key verifies it.
    BadSignature,
    /// A key file is not 64 hex digits, or not a valid Ed25519 key.
    BadKey,
    /// The package's SHA-256 or size is not the one the index gives.
    HashMismatch,
    /// The package is not a gzip-compressed tar archive, or is damaged.
    BadArchive(String),
    /// The archive holds a member other than `PACKAGE`, `app`, `icon.png`,
    /// or one of them twice.
    UnexpectedMember(String),
    /// The manifest inside the package disagrees with the index entry.
    ManifestMismatch(&'static str),
    /// The package is for another architecture.
    WrongArch(String),
    /// `app` is not an ELF program for the package's architecture.
    NotAProgram,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::BadName(n) => write!(f, "\"{}\" is not a valid package name", clip(n)),
            Error::BadVersion(v) => write!(f, "\"{}\" is not a valid version", clip(v)),
            Error::Missing(k) => write!(f, "the field \"{k}\" is missing"),
            Error::BadField(k) => write!(f, "the field \"{}\" is not valid", clip(k)),
            Error::BadLine(n) => write!(f, "line {n} is not \"key: value\""),
            Error::NotAnIndex => f.write_str("not a package index"),
            Error::Duplicate(n) => write!(f, "{} is listed twice", clip(n)),
            Error::TooLarge(what) => write!(f, "the {what} is too large"),
            Error::BadSignature => f.write_str("the index is not signed by a trusted key"),
            Error::BadKey => f.write_str("not an Ed25519 public key"),
            Error::HashMismatch => f.write_str("the package is not the one the index lists (SHA-256 or size differs)"),
            Error::BadArchive(e) => write!(f, "not a valid package archive: {e}"),
            Error::UnexpectedMember(n) => write!(f, "unexpected file \"{}\" in the package", clip(n)),
            Error::ManifestMismatch(k) => write!(f, "the package's {k} differs from the index"),
            Error::WrongArch(a) => write!(f, "the package is for {}", clip(a)),
            Error::NotAProgram => f.write_str("the package's program is not an ELF file for its architecture"),
        }
    }
}

/// At most 40 characters of untrusted text for a message.
fn clip(s: &str) -> String {
    let mut out: String = s.chars().filter(|c| !c.is_control()).take(40).collect();
    if s.chars().count() > 40 {
        out.push('…');
    }
    out
}

pub type Result<T> = core::result::Result<T, Error>;

// ---- names and versions ---------------------------------------------------------------------

/// Check a package name: 1-32 characters of `a-z`, `0-9`, `-`, starting with
/// a letter, not ending with `-`, no `--`.
pub fn check_name(n: &str) -> Result<()> {
    let ok = !n.is_empty()
        && n.len() <= MAX_NAME
        && n.as_bytes()[0].is_ascii_lowercase()
        && !n.ends_with('-')
        && !n.contains("--")
        && n.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if ok { Ok(()) } else { Err(Error::BadName(n.to_string())) }
}

/// A version: 1 to 4 numbers joined by dots (`1`, `1.2`, `2.0.13`).
/// Compared number by number; missing parts count as 0 (`1.2` == `1.2.0`).
#[derive(Debug, Clone, Eq)]
pub struct Version(Vec<u32>);

impl Version {
    pub fn parse(s: &str) -> Result<Version> {
        let bad = || Error::BadVersion(s.to_string());
        let parts: Vec<&str> = s.split('.').collect();
        if parts.is_empty() || parts.len() > 4 {
            return Err(bad());
        }
        let mut v = Vec::new();
        for p in parts {
            if p.is_empty() || p.len() > 5 || !p.bytes().all(|b| b.is_ascii_digit()) || (p.len() > 1 && p.starts_with('0')) {
                return Err(bad());
            }
            v.push(p.parse().map_err(|_| bad())?);
        }
        Ok(Version(v))
    }

    fn part(&self, i: usize) -> u32 {
        self.0.get(i).copied().unwrap_or(0)
    }
}

impl Ord for Version {
    fn cmp(&self, o: &Version) -> Ordering {
        (0..4).map(|i| self.part(i).cmp(&o.part(i))).find(|c| c.is_ne()).unwrap_or(Ordering::Equal)
    }
}
impl PartialOrd for Version {
    fn partial_cmp(&self, o: &Version) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl PartialEq for Version {
    fn eq(&self, o: &Version) -> bool {
        self.cmp(o).is_eq()
    }
}
impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, p) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(".")?;
            }
            write!(f, "{p}")?;
        }
        Ok(())
    }
}

/// What installing a package means given the version installed, if any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Install,
    Upgrade,
    UpToDate,
    /// The offered version is older than the installed one: refused unless asked for.
    Downgrade,
}

pub fn action(installed: Option<&Version>, offered: &Version) -> Action {
    match installed {
        None => Action::Install,
        Some(v) => match offered.cmp(v) {
            Ordering::Greater => Action::Upgrade,
            Ordering::Equal => Action::UpToDate,
            Ordering::Less => Action::Downgrade,
        },
    }
}

// ---- manifests ------------------------------------------------------------------------------

/// What a package says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub name: String,
    pub version: Version,
    pub arch: String,
    pub title: String,
    /// Thai title, if given.
    pub title_th: Option<String>,
    pub summary: String,
    pub summary_th: Option<String>,
    pub category: String,
}

impl Manifest {
    /// The title in `lang` ("th" or anything else for English).
    pub fn title_in(&self, lang: &str) -> &str {
        if lang == "th" { self.title_th.as_deref().unwrap_or(&self.title) } else { &self.title }
    }
    pub fn summary_in(&self, lang: &str) -> &str {
        if lang == "th" { self.summary_th.as_deref().unwrap_or(&self.summary) } else { &self.summary }
    }

    /// The manifest as `key: value` lines (what [`parse_manifest`] reads).
    pub fn to_text(&self) -> String {
        let mut s = String::new();
        self.write_fields(&mut s);
        s
    }

    fn write_fields(&self, s: &mut String) {
        let mut put = |k: &str, v: &str| {
            s.push_str(k);
            s.push_str(": ");
            s.push_str(v);
            s.push('\n');
        };
        put("name", &self.name);
        put("version", &self.version.to_string());
        put("arch", &self.arch);
        put("title", &self.title);
        if let Some(t) = &self.title_th {
            put("title.th", t);
        }
        put("summary", &self.summary);
        if let Some(t) = &self.summary_th {
            put("summary.th", t);
        }
        put("category", &self.category);
    }

    /// The file name of this package in a repository.
    pub fn file_name(&self) -> String {
        format!("{}-{}-{}.opk", self.name, self.version, self.arch)
    }

    /// Check every field (what parsing checks; for manifests built in code).
    pub fn check(&self) -> Result<()> {
        check_name(&self.name)?;
        if !ARCHES.contains(&self.arch.as_str()) {
            return Err(Error::BadField(format!("arch: {}", self.arch)));
        }
        if !CATEGORIES.contains(&self.category.as_str()) {
            return Err(Error::BadField(format!("category: {}", self.category)));
        }
        for (k, v) in
            [("title", Some(&self.title)), ("title.th", self.title_th.as_ref()), ("summary", Some(&self.summary)), ("summary.th", self.summary_th.as_ref())]
        {
            if let Some(v) = v {
                check_value(k, v)?;
            }
        }
        if self.title.is_empty() {
            return Err(Error::Missing("title"));
        }
        Ok(())
    }
}

fn check_value(key: &str, v: &str) -> Result<()> {
    if v.chars().count() > MAX_FIELD || v.chars().any(|c| c.is_control()) || v.trim() != v {
        return Err(Error::BadField(key.to_string()));
    }
    Ok(())
}

/// Fields of one block: (key, value) in order; duplicates refused.
fn fields(lines: &[(usize, &str)]) -> Result<Vec<(String, String)>> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (n, l) in lines {
        let (k, v) = l.split_once(':').ok_or(Error::BadLine(*n))?;
        let (k, v) = (k.trim(), v.trim());
        if k.is_empty() || !k.bytes().all(|b| b.is_ascii_lowercase() || b == b'.' || b.is_ascii_digit()) {
            return Err(Error::BadLine(*n));
        }
        if out.iter().any(|(x, _)| x == k) {
            return Err(Error::BadField(format!("{k} (twice)")));
        }
        check_value(k, v)?;
        out.push((k.to_string(), v.to_string()));
    }
    Ok(out)
}

fn get<'a>(f: &'a [(String, String)], k: &'static str) -> Result<&'a str> {
    f.iter().find(|(x, _)| x == k).map(|(_, v)| v.as_str()).ok_or(Error::Missing(k))
}

fn get_opt(f: &[(String, String)], k: &str) -> Option<String> {
    f.iter().find(|(x, _)| x == k).map(|(_, v)| v.clone()).filter(|v| !v.is_empty())
}

fn manifest_from(f: &[(String, String)]) -> Result<Manifest> {
    let m = Manifest {
        name: get(f, "name")?.to_string(),
        version: Version::parse(get(f, "version")?)?,
        arch: get(f, "arch")?.to_string(),
        title: get(f, "title")?.to_string(),
        title_th: get_opt(f, "title.th"),
        summary: get(f, "summary")?.to_string(),
        summary_th: get_opt(f, "summary.th"),
        category: get(f, "category")?.to_string(),
    };
    m.check()?;
    Ok(m)
}

/// Lines with their numbers (from 1), blank lines and `#` comments kept out
/// by the callers as needed.
fn numbered(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.lines().enumerate().map(|(i, l)| (i + 1, l.trim_end_matches('\r')))
}

/// Read a `PACKAGE` manifest. Unknown keys are ignored (newer tools may add
/// some); known ones must be valid.
pub fn parse_manifest(text: &str) -> Result<Manifest> {
    if text.len() > 16 * 1024 {
        return Err(Error::TooLarge("manifest"));
    }
    let lines: Vec<(usize, &str)> = numbered(text).filter(|(_, l)| !l.trim().is_empty() && !l.starts_with('#')).collect();
    manifest_from(&fields(&lines)?)
}

// ---- indexes --------------------------------------------------------------------------------

/// One package in an index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub manifest: Manifest,
    /// File name in the repository (`name-version-arch.opk`).
    pub file: String,
    /// Size of the package file in bytes.
    pub size: u64,
    pub sha256: [u8; 32],
}

/// A repository's list of packages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Index {
    /// Who publishes the repository (shown to the user).
    pub origin: String,
    pub entries: Vec<Entry>,
}

impl Index {
    /// The newest entry called `name` for `arch`.
    pub fn find(&self, name: &str, arch: &str) -> Option<&Entry> {
        self.entries.iter().filter(|e| e.manifest.name == name && e.manifest.arch == arch).max_by(|a, b| a.manifest.version.cmp(&b.manifest.version))
    }

    /// The index as text (what [`parse_index`] reads and what is signed).
    pub fn to_text(&self) -> String {
        let mut s = String::new();
        s.push_str(INDEX_MAGIC);
        s.push('\n');
        s.push_str("origin: ");
        s.push_str(&self.origin);
        s.push('\n');
        for e in &self.entries {
            s.push('\n');
            e.manifest.write_fields(&mut s);
            s.push_str(&format!("file: {}\nsize: {}\nsha256: {}\n", e.file, e.size, &*sha256::hex(&e.sha256)));
        }
        s
    }
}

fn parse_hex<const N: usize>(s: &str) -> Option<[u8; N]> {
    let s = s.trim();
    if s.len() != N * 2 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; N];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Read an index (without checking its signature: see [`verify_index`]).
pub fn parse_index(text: &str) -> Result<Index> {
    if text.len() > MAX_INDEX {
        return Err(Error::TooLarge("index"));
    }
    let mut lines = numbered(text);
    if lines.next().map(|(_, l)| l.trim()) != Some(INDEX_MAGIC) {
        return Err(Error::NotAnIndex);
    }
    // Blocks separated by blank lines; the first holds the origin.
    let mut blocks: Vec<Vec<(usize, &str)>> = alloc::vec![Vec::new()];
    for (n, l) in lines {
        if l.trim().is_empty() {
            if !blocks.last().is_some_and(|b| b.is_empty()) {
                blocks.push(Vec::new());
            }
        } else if !l.starts_with('#') {
            blocks.last_mut().unwrap().push((n, l));
        }
    }
    blocks.retain(|b| !b.is_empty());
    let mut it = blocks.into_iter();
    let head = fields(&it.next().ok_or(Error::Missing("origin"))?)?;
    let origin = get(&head, "origin")?.to_string();
    if origin.is_empty() {
        return Err(Error::Missing("origin"));
    }
    let mut entries: Vec<Entry> = Vec::new();
    for b in it {
        if entries.len() >= MAX_ENTRIES {
            return Err(Error::TooLarge("index (entries)"));
        }
        let f = fields(&b)?;
        let manifest = manifest_from(&f)?;
        let file = get(&f, "file")?.to_string();
        if file != manifest.file_name() {
            return Err(Error::BadField(format!("file: {file}")));
        }
        let size: u64 = get(&f, "size")?.parse().map_err(|_| Error::BadField("size".into()))?;
        if size == 0 || size > MAX_PACKAGE {
            return Err(Error::BadField("size".into()));
        }
        let sha256 = parse_hex::<32>(get(&f, "sha256")?).ok_or(Error::BadField("sha256".into()))?;
        if entries.iter().any(|e| e.manifest.name == manifest.name && e.manifest.arch == manifest.arch) {
            return Err(Error::Duplicate(manifest.name));
        }
        entries.push(Entry { manifest, file, size, sha256 });
    }
    Ok(Index { origin, entries })
}

/// A trusted public key from a key file (64 hex digits, `#` comment lines allowed).
pub fn parse_key(text: &str) -> Result<[u8; 32]> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')).ok_or(Error::BadKey)?;
    let k = parse_hex::<32>(line).ok_or(Error::BadKey)?;
    VerifyingKey::from_bytes(&k).map_err(|_| Error::BadKey)?;
    Ok(k)
}

/// Check `sig` (the text of `index.sig`: 128 hex digits) over `index` with
/// each trusted key, then parse the index. Uses strict verification (no
/// malleable or small-order signatures).
pub fn verify_index(index: &[u8], sig: &[u8], keys: &[[u8; 32]]) -> Result<Index> {
    if index.len() > MAX_INDEX {
        return Err(Error::TooLarge("index"));
    }
    let sig = core::str::from_utf8(sig).ok().and_then(parse_hex::<64>).ok_or(Error::BadSignature)?;
    let sig = Signature::from_bytes(&sig);
    let trusted = keys.iter().filter_map(|k| VerifyingKey::from_bytes(k).ok()).any(|k| k.verify_strict(index, &sig).is_ok());
    if !trusted {
        return Err(Error::BadSignature);
    }
    parse_index(core::str::from_utf8(index).map_err(|_| Error::NotAnIndex)?)
}

/// The public key of a signing seed (32 secret bytes).
pub fn public_key(seed: &[u8; 32]) -> [u8; 32] {
    SigningKey::from_bytes(seed).verifying_key().to_bytes()
}

/// The text of a key file for `public`.
pub fn key_text(public: &[u8; 32]) -> String {
    format!("{}\n", to_hex(public))
}

/// Sign an index's text: the contents of `index.sig`.
pub fn sign_index(seed: &[u8; 32], index: &[u8]) -> String {
    format!("{}\n", to_hex(&SigningKey::from_bytes(seed).sign(index).to_bytes()))
}

// ---- packages -------------------------------------------------------------------------------

/// The ELF machine number of an architecture.
fn elf_machine(arch: &str) -> Option<u16> {
    match arch {
        "x86_64" => Some(62),
        "aarch64" => Some(183),
        _ => None,
    }
}

/// Whether `data` is a 64-bit little-endian ELF executable for `arch`.
pub fn is_program_for(data: &[u8], arch: &str) -> bool {
    data.len() >= 64
        && data.starts_with(b"\x7fELF")
        && data[4] == 2 // 64-bit
        && data[5] == 1 // little-endian
        && u16::from_le_bytes([data[16], data[17]]) == 2 // ET_EXEC
        && elf_machine(arch) == Some(u16::from_le_bytes([data[18], data[19]]))
}

/// A package's contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub manifest: Manifest,
    pub app: Vec<u8>,
    pub icon: Option<Vec<u8>>,
}

/// Make a package file (checks the manifest and the program first).
pub fn build_package(manifest: &Manifest, app: &[u8], icon: Option<&[u8]>) -> Result<Vec<u8>> {
    manifest.check()?;
    if !is_program_for(app, &manifest.arch) {
        return Err(Error::NotAProgram);
    }
    let text = manifest.to_text();
    let mut items = alloc::vec![
        archive::NewEntry { name: "PACKAGE", data: text.as_bytes(), is_dir: false, mtime: 0, mode: 0o644 },
        archive::NewEntry { name: "app", data: app, is_dir: false, mtime: 0, mode: 0o755 },
    ];
    if let Some(i) = icon {
        items.push(archive::NewEntry { name: "icon.png", data: i, is_dir: false, mtime: 0, mode: 0o644 });
    }
    let tar = archive::write_tar(&items).map_err(|e| Error::BadArchive(e.to_string()))?;
    let out = archive::gzip(&tar);
    if out.len() as u64 > MAX_PACKAGE {
        return Err(Error::TooLarge("package"));
    }
    Ok(out)
}

/// The index entry for a package file made by [`build_package`].
pub fn entry_for(manifest: &Manifest, file: &[u8]) -> Entry {
    Entry { manifest: manifest.clone(), file: manifest.file_name(), size: file.len() as u64, sha256: sha256::digest(file) }
}

/// Open a package file. With `expected` (the entry of a verified index) the
/// file must have that size and SHA-256 and its manifest must agree with
/// the entry; `arch` is the device's architecture.
pub fn open_package(data: &[u8], expected: Option<&Entry>, arch: &str) -> Result<Package> {
    if data.len() as u64 > MAX_PACKAGE {
        return Err(Error::TooLarge("package"));
    }
    if let Some(e) = expected
        && (e.size != data.len() as u64 || !sha256::ct_eq(&sha256::digest(data), &e.sha256))
    {
        return Err(Error::HashMismatch);
    }
    if !data.starts_with(&[0x1f, 0x8b]) {
        return Err(Error::BadArchive("not gzip-compressed".into()));
    }
    let limits = archive::Limits { max_total: MAX_PACKAGE + MAX_ICON + 64 * 1024, max_entries: 8 };
    let opened = archive::open(data, "package.tar.gz", limits).map_err(|e| Error::BadArchive(e.to_string()))?;
    if opened.kind() != archive::Kind::TarGz {
        return Err(Error::BadArchive("not a tar archive".into()));
    }
    let (mut manifest, mut app, mut icon) = (None, None, None);
    for (i, e) in opened.entries().iter().enumerate() {
        let slot = match e.name.as_str() {
            "PACKAGE" if !e.is_dir && !e.special => &mut manifest,
            "app" if !e.is_dir && !e.special => &mut app,
            "icon.png" if !e.is_dir && !e.special => &mut icon,
            _ => return Err(Error::UnexpectedMember(e.name.clone())),
        };
        if slot.is_some() {
            return Err(Error::UnexpectedMember(e.name.clone()));
        }
        if e.name == "icon.png" && e.size > MAX_ICON {
            return Err(Error::TooLarge("icon"));
        }
        if e.size > MAX_PACKAGE {
            return Err(Error::TooLarge("program"));
        }
        *slot = Some(opened.read(i).map_err(|e| Error::BadArchive(e.to_string()))?);
    }
    let text = manifest.ok_or(Error::Missing("PACKAGE"))?;
    let manifest = parse_manifest(core::str::from_utf8(&text).map_err(|_| Error::BadField("PACKAGE (not UTF-8)".into()))?)?;
    let app = app.ok_or(Error::Missing("app"))?;
    if let Some(e) = expected {
        let m = &e.manifest;
        if manifest.name != m.name {
            return Err(Error::ManifestMismatch("name"));
        }
        if manifest.version != m.version {
            return Err(Error::ManifestMismatch("version"));
        }
        if manifest.arch != m.arch {
            return Err(Error::ManifestMismatch("architecture"));
        }
    }
    if manifest.arch != arch {
        return Err(Error::WrongArch(manifest.arch));
    }
    if !is_program_for(&app, &manifest.arch) {
        return Err(Error::NotAProgram);
    }
    Ok(Package { manifest, app, icon })
}
