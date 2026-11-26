//! Flattened device tree (DTB) parser.
//!
//! Used on AArch64 when the firmware passes a device tree instead of (or as
//! well as) ACPI tables: QEMU `virt` with `acpi=off`, the Raspberry Pi 4 UEFI
//! firmware in "Device Tree" mode, and boards booted by U-Boot. The blob is
//! copied to the heap first, because Limine places it in bootloader-reclaimable
//! memory.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

const FDT_MAGIC: u32 = 0xd00d_feed;
const FDT_BEGIN_NODE: u32 = 1;
const FDT_END_NODE: u32 = 2;
const FDT_PROP: u32 = 3;
const FDT_NOP: u32 = 4;
const FDT_END: u32 = 9;

fn be32(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

pub struct Node {
    /// Node name including the unit address (`serial@7e201000`).
    pub name: &'static str,
    pub parent: Option<usize>,
    props: Vec<(&'static str, &'static [u8])>,
}

pub struct DeviceTree {
    pub nodes: Vec<Node>,
}

/// Total size of the blob at `p` (from its header), if it looks like a DTB.
pub fn blob_size(header: &[u8]) -> Option<usize> {
    if be32(header, 0)? != FDT_MAGIC {
        return None;
    }
    let size = be32(header, 4)? as usize;
    if !(40..=16 << 20).contains(&size) { None } else { Some(size) }
}

fn cstr(b: &'static [u8]) -> &'static str {
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    core::str::from_utf8(&b[..n]).unwrap_or("")
}

impl DeviceTree {
    /// Parse a DTB. The data is copied and kept for the lifetime of the kernel.
    pub fn parse(blob: &[u8]) -> Option<DeviceTree> {
        let size = blob_size(blob)?;
        let data: &'static [u8] = Box::leak(blob.get(..size)?.to_vec().into_boxed_slice());
        let off_struct = be32(data, 8)? as usize;
        let off_strings = be32(data, 12)? as usize;
        let version = be32(data, 20)?;
        if version < 16 {
            return None;
        }
        let strings = data.get(off_strings..)?;
        let mut nodes: Vec<Node> = Vec::new();
        let mut stack: Vec<usize> = Vec::new();
        let mut o = off_struct;
        loop {
            let tok = be32(data, o)?;
            o += 4;
            match tok {
                FDT_BEGIN_NODE => {
                    let rest = data.get(o..)?;
                    let name = cstr(rest);
                    o = (o + name.len() + 1 + 3) & !3;
                    nodes.push(Node { name, parent: stack.last().copied(), props: Vec::new() });
                    stack.push(nodes.len() - 1);
                }
                FDT_END_NODE => {
                    stack.pop()?;
                }
                FDT_PROP => {
                    let len = be32(data, o)? as usize;
                    let nameoff = be32(data, o + 4)? as usize;
                    o += 8;
                    let val = data.get(o..o + len)?;
                    o = (o + len + 3) & !3;
                    let name = cstr(strings.get(nameoff..)?);
                    let cur = *stack.last()?;
                    nodes[cur].props.push((name, val));
                }
                FDT_NOP => {}
                FDT_END => break,
                _ => return None,
            }
        }
        if nodes.is_empty() { None } else { Some(DeviceTree { nodes }) }
    }

    pub fn prop(&self, n: usize, name: &str) -> Option<&'static [u8]> {
        self.nodes[n].props.iter().find(|p| p.0 == name).map(|p| p.1)
    }

    /// First string of a string(-list) property.
    pub fn prop_str(&self, n: usize, name: &str) -> Option<&'static str> {
        self.prop(n, name).map(cstr)
    }

    pub fn prop_u32(&self, n: usize, name: &str) -> Option<u32> {
        be32(self.prop(n, name)?, 0)
    }

    /// Big-endian u32 cells of a property.
    pub fn cells(&self, n: usize, name: &str) -> Vec<u32> {
        let p = self.prop(n, name).unwrap_or(&[]);
        (0..p.len() / 4).filter_map(|i| be32(p, i * 4)).collect()
    }

    pub fn strings(&self, n: usize, name: &str) -> impl Iterator<Item = &'static str> {
        self.prop(n, name).unwrap_or(&[]).split(|&c| c == 0).filter(|s| !s.is_empty()).map(|s| core::str::from_utf8(s).unwrap_or(""))
    }

    pub fn is_compatible(&self, n: usize, compat: &[&str]) -> bool {
        self.strings(n, "compatible").any(|c| compat.contains(&c))
    }

    /// `status` is absent, "okay" or "ok".
    pub fn enabled(&self, n: usize) -> bool {
        matches!(self.prop_str(n, "status"), None | Some("okay") | Some("ok"))
    }

    /// Enabled nodes compatible with any of `compat`.
    pub fn find_compatible<'a>(&'a self, compat: &'a [&'a str]) -> impl Iterator<Item = usize> + 'a {
        (0..self.nodes.len()).filter(move |&n| self.enabled(n) && self.is_compatible(n, compat))
    }

    pub fn root_compatible(&self) -> impl Iterator<Item = &'static str> {
        self.strings(0, "compatible")
    }

    pub fn model(&self) -> Option<&'static str> {
        self.prop_str(0, "model")
    }

    /// Node by name directly under `parent` (matches with or without unit address).
    pub fn child(&self, parent: usize, name: &str) -> Option<usize> {
        (0..self.nodes.len()).find(|&n| {
            self.nodes[n].parent == Some(parent) && {
                let nm = self.nodes[n].name;
                nm == name || nm.split('@').next() == Some(name)
            }
        })
    }

    /// Look up `/a/b/c` or an alias (`serial0`, optionally followed by `:options`).
    pub fn find_path(&self, path: &str) -> Option<usize> {
        let path = path.split(':').next()?;
        if !path.starts_with('/') {
            let aliases = self.child(0, "aliases")?;
            let target = self.prop_str(aliases, path)?;
            if !target.starts_with('/') {
                return None;
            }
            return self.find_path(target);
        }
        let mut n = 0;
        for comp in path.split('/').filter(|c| !c.is_empty()) {
            n = self.child(n, comp)?;
        }
        Some(n)
    }

    pub fn path(&self, n: usize) -> String {
        let mut parts = Vec::new();
        let mut c = Some(n);
        while let Some(i) = c {
            if self.nodes[i].parent.is_some() {
                parts.push(self.nodes[i].name);
            }
            c = self.nodes[i].parent;
        }
        let mut s = String::new();
        for p in parts.iter().rev() {
            s.push('/');
            s.push_str(p);
        }
        if s.is_empty() {
            s.push('/');
        }
        s
    }

    /// `#address-cells` / `#size-cells` that apply to the children of `n`.
    pub fn address_cells(&self, n: usize) -> usize {
        self.prop_u32(n, "#address-cells").unwrap_or(2) as usize
    }
    pub fn size_cells(&self, n: usize) -> usize {
        self.prop_u32(n, "#size-cells").unwrap_or(1) as usize
    }

    /// Node by phandle.
    pub fn by_phandle(&self, ph: u32) -> Option<usize> {
        (0..self.nodes.len()).find(|&n| self.prop_u32(n, "phandle").or_else(|| self.prop_u32(n, "linux,phandle")) == Some(ph))
    }

    /// `reg` entries of `n` as CPU physical addresses (bus addresses are
    /// translated through the `ranges` of every ancestor).
    pub fn reg(&self, n: usize) -> Vec<(u64, u64)> {
        let Some(parent) = self.nodes[n].parent else { return Vec::new() };
        let ac = self.address_cells(parent);
        let sc = self.size_cells(parent);
        let c = self.cells(n, "reg");
        let mut v = Vec::new();
        if ac == 0 || ac > 2 || sc > 2 {
            return v;
        }
        for e in c.chunks_exact(ac + sc) {
            let addr = join(&e[..ac]);
            let size = join(&e[ac..]);
            if let Some(a) = self.translate(parent, addr) {
                v.push((a, size));
            }
        }
        v
    }

    /// Translate an address in the child address space of `bus` up to the root.
    pub fn translate(&self, mut bus: usize, mut addr: u64) -> Option<u64> {
        while let Some(up) = self.nodes[bus].parent {
            let Some(ranges) = self.prop(bus, "ranges") else {
                return None; // not memory-mapped (e.g. an I2C bus)
            };
            if !ranges.is_empty() {
                let cac = self.address_cells(bus);
                let csc = self.size_cells(bus);
                let pac = self.address_cells(up);
                if cac == 0 || cac > 3 || pac == 0 || pac > 2 || csc > 2 {
                    return None;
                }
                let r = self.cells(bus, "ranges");
                let mut hit = None;
                for e in r.chunks_exact(cac + pac + csc) {
                    // PCI-style 3-cell child addresses: ignore the flags cell.
                    let child = if cac == 3 { join(&e[1..3]) } else { join(&e[..cac]) };
                    let paddr = join(&e[cac..cac + pac]);
                    let size = join(&e[cac + pac..]);
                    if addr >= child && addr - child < size {
                        hit = Some(paddr + (addr - child));
                        break;
                    }
                }
                addr = hit?;
            }
            bus = up;
        }
        Some(addr)
    }

    /// GIC interrupt specifiers of `n` as INTIDs (`<type number flags>`
    /// triples: type 0 = SPI, 1 = PPI).
    pub fn gic_interrupts(&self, n: usize) -> Vec<u32> {
        self.cells(n, "interrupts")
            .as_chunks::<3>()
            .0
            .iter()
            .map(|t| match t[0] {
                1 => t[1] + 16,
                _ => t[1] + 32,
            })
            .collect()
    }
}

fn join(c: &[u32]) -> u64 {
    c.iter().fold(0u64, |a, &x| (a << 32) | x as u64)
}
