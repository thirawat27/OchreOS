//! Read-only filesystem backed by the initrd (ustar archive loaded by Limine).

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;

use super::{FileSystem, FsResult, Inode, dirent};
use abi::{DirEntry, Stat, err};

pub enum Node {
    File { data: &'static [u8], mtime: u64 },
    Dir { children: BTreeMap<String, Arc<InitrdInode>> },
}

pub struct InitrdInode {
    node: spin_free::Cell<Node>,
}

/// Tiny interior-mutability helper used only while building the tree.
mod spin_free {
    pub struct Cell<T>(core::cell::UnsafeCell<T>);
    unsafe impl<T: Send> Sync for Cell<T> {}
    unsafe impl<T: Send> Send for Cell<T> {}
    impl<T> Cell<T> {
        pub fn new(v: T) -> Self {
            Cell(core::cell::UnsafeCell::new(v))
        }
        pub fn get(&self) -> &T {
            unsafe { &*self.0.get() }
        }
        #[allow(clippy::mut_from_ref)]
        pub unsafe fn get_mut(&self) -> &mut T {
            unsafe { &mut *self.0.get() }
        }
    }
}

impl Inode for InitrdInode {
    fn stat(&self) -> Stat {
        match self.node.get() {
            // The system image belongs to root; programs (ELF files) are executable.
            Node::File { data, mtime } => Stat {
                size: data.len() as u64,
                mtime: *mtime,
                is_dir: 0,
                read_only: 1,
                mode: if data.starts_with(b"\x7fELF") { 0o755 } else { 0o644 },
                ..Default::default()
            },
            Node::Dir { .. } => Stat { is_dir: 1, read_only: 1, mode: 0o755, ..Default::default() },
        }
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> FsResult<usize> {
        match self.node.get() {
            Node::File { data, .. } => {
                let off = off as usize;
                if off >= data.len() {
                    return Ok(0);
                }
                let n = buf.len().min(data.len() - off);
                buf[..n].copy_from_slice(&data[off..off + n]);
                Ok(n)
            }
            Node::Dir { .. } => Err(-err::EISDIR),
        }
    }
    fn lookup(&self, name: &str) -> FsResult<Arc<dyn Inode>> {
        match self.node.get() {
            Node::Dir { children } => children.get(name).map(|c| c.clone() as Arc<dyn Inode>).ok_or(-err::ENOENT),
            _ => Err(-err::ENOTDIR),
        }
    }
    fn readdir(&self) -> FsResult<Vec<DirEntry>> {
        match self.node.get() {
            Node::Dir { children } => Ok(children
                .iter()
                .map(|(n, c)| {
                    let s = c.stat();
                    dirent(n, s.size, s.is_dir != 0, s.mtime)
                })
                .collect()),
            _ => Err(-err::ENOTDIR),
        }
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub struct InitrdFs {
    root: Arc<InitrdInode>,
}

impl FileSystem for InitrdFs {
    fn root(&self) -> Arc<dyn Inode> {
        self.root.clone()
    }
    fn name(&self) -> &'static str {
        "initrd"
    }
}

fn octal(b: &[u8]) -> u64 {
    let mut v = 0;
    for &c in b {
        if c.is_ascii_digit() {
            v = v * 8 + (c - b'0') as u64;
        } else if (c == 0 || c == b' ') && v != 0 {
            break;
        }
    }
    v
}

fn cstr(b: &[u8]) -> &str {
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    core::str::from_utf8(&b[..n]).unwrap_or("")
}

fn dir_node() -> Arc<InitrdInode> {
    Arc::new(InitrdInode { node: spin_free::Cell::new(Node::Dir { children: BTreeMap::new() }) })
}

fn insert(root: &Arc<InitrdInode>, path: &str, node: Option<(&'static [u8], u64)>) {
    let comps: Vec<&str> = path.split('/').filter(|c| !c.is_empty() && *c != ".").collect();
    if comps.is_empty() {
        return;
    }
    let mut cur = root.clone();
    for (i, c) in comps.iter().enumerate() {
        let last = i == comps.len() - 1;
        let next = {
            let Node::Dir { children } = (unsafe { cur.node.get_mut() }) else { return };
            if last {
                let n = match node {
                    Some((data, mtime)) => Arc::new(InitrdInode { node: spin_free::Cell::new(Node::File { data, mtime }) }),
                    None => children.get(*c).cloned().unwrap_or_else(dir_node),
                };
                children.insert(String::from(*c), n);
                return;
            }
            children.entry(String::from(*c)).or_insert_with(dir_node).clone()
        };
        cur = next;
    }
}

pub fn parse(data: &'static [u8]) -> InitrdFs {
    let root = dir_node();
    let mut off = 0;
    let mut files = 0;
    while off + 512 <= data.len() {
        let h = &data[off..off + 512];
        if h.iter().all(|&b| b == 0) {
            break;
        }
        let mut name = String::from(cstr(&h[0..100]));
        if &h[257..262] == b"ustar" {
            let prefix = cstr(&h[345..500]);
            if !prefix.is_empty() {
                name = alloc::format!("{}/{}", prefix, name);
            }
        }
        let size = octal(&h[124..136]) as usize;
        let mtime = octal(&h[136..148]);
        let kind = h[156];
        let body = off + 512;
        match kind {
            b'0' | 0 => {
                if body + size <= data.len() {
                    insert(&root, &name, Some((&data[body..body + size], mtime)));
                    files += 1;
                }
            }
            b'5' => insert(&root, &name, None),
            _ => {}
        }
        off = body + size.div_ceil(512) * 512;
    }
    klog!("initrd: {} files, {} KiB", files, data.len() / 1024);
    InitrdFs { root }
}
