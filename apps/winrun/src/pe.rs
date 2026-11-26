//! Portable Executable (PE/COFF) header parsing.
//!
//! Everything read from the file is bounds-checked: a truncated or hostile
//! `.exe` produces a [`PeError`], never a panic. Only the headers are parsed
//! here; the loader (`loader.rs`) maps the sections and then walks the data
//! directories in the mapped image through [`ImageView`].

// Header fields and constants are kept complete for reference.
#![allow(dead_code)]

use alloc::string::String;
use alloc::vec::Vec;

pub const MACHINE_I386: u16 = 0x014c;
pub const MACHINE_AMD64: u16 = 0x8664;
pub const MACHINE_ARM: u16 = 0x01c4;
pub const MACHINE_ARM64: u16 = 0xaa64;
pub const MACHINE_IA64: u16 = 0x0200;

/// Data directory indices.
pub mod dir {
    pub const EXPORT: usize = 0;
    pub const IMPORT: usize = 1;
    pub const BASERELOC: usize = 5;
    pub const TLS: usize = 9;
    pub const CLR: usize = 14;
}

/// Section characteristics.
pub mod scn {
    pub const UNINITIALIZED: u32 = 0x0000_0080;
    pub const EXECUTE: u32 = 0x2000_0000;
    pub const READ: u32 = 0x4000_0000;
    pub const WRITE: u32 = 0x8000_0000;
    pub const CODE: u32 = 0x0000_0020;
}

pub const SUBSYSTEM_GUI: u16 = 2;
pub const SUBSYSTEM_CUI: u16 = 3;

const FILE_DLL: u16 = 0x2000;
const FILE_RELOCS_STRIPPED: u16 = 0x0001;

/// The largest image we agree to map (keeps all RIP-relative patches in range).
pub const MAX_IMAGE: u32 = 1 << 30;

#[derive(Debug)]
pub enum PeError {
    /// Not an MZ/PE file at all.
    NotPe,
    /// Headers or section table run past the end of the file.
    Truncated,
    /// A valid PE for another CPU (machine type).
    WrongMachine(u16),
    /// A 32-bit (PE32) image.
    ThirtyTwoBit,
    /// A .NET assembly (CLR header present).
    DotNet,
    /// A DLL rather than a program.
    Dll,
    /// Inconsistent headers.
    Bad(&'static str),
}

impl PeError {
    /// A user-facing explanation (English; translated by the caller with `ui::tr`).
    pub fn message(&self) -> String {
        match self {
            PeError::NotPe => String::from("This file is not a Windows program."),
            PeError::Truncated => String::from("This Windows program is damaged (the file is truncated)."),
            PeError::WrongMachine(m) => alloc::format!("This Windows program is for another kind of processor ({}).", machine_name(*m)),
            PeError::ThirtyTwoBit => String::from("This is a 32-bit Windows program. Only 64-bit (x64) programs are supported."),
            PeError::DotNet => String::from("This is a .NET program. .NET is not supported."),
            PeError::Dll => String::from("This file is a Windows library (DLL), not a program."),
            PeError::Bad(why) => alloc::format!("This Windows program cannot be loaded: {}.", why),
        }
    }
}

pub fn machine_name(m: u16) -> &'static str {
    match m {
        MACHINE_I386 => "x86, 32-bit",
        MACHINE_AMD64 => "x86-64",
        MACHINE_ARM => "ARM, 32-bit",
        MACHINE_ARM64 => "ARM64",
        MACHINE_IA64 => "Itanium",
        _ => "unknown",
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Section {
    pub name: [u8; 8],
    pub vaddr: u32,
    pub vsize: u32,
    pub raw_off: u32,
    pub raw_size: u32,
    pub flags: u32,
}

impl Section {
    pub fn name(&self) -> &str {
        let n = self.name.iter().position(|&b| b == 0).unwrap_or(8);
        core::str::from_utf8(&self.name[..n]).unwrap_or("?")
    }
    /// Size the section occupies in memory.
    pub fn mem_size(&self) -> u32 {
        if self.vsize != 0 { self.vsize } else { self.raw_size }
    }
}

/// Parsed PE32+ headers.
pub struct Pe<'a> {
    pub data: &'a [u8],
    pub machine: u16,
    pub characteristics: u16,
    pub entry: u32,
    pub image_base: u64,
    pub section_align: u32,
    pub size_of_image: u32,
    pub size_of_headers: u32,
    pub subsystem: u16,
    pub dll_characteristics: u16,
    pub stack_reserve: u64,
    pub dirs: Vec<(u32, u32)>,
    pub sections: Vec<Section>,
}

pub fn u16_at(d: &[u8], o: usize) -> Option<u16> {
    d.get(o..o.checked_add(2)?).map(|b| u16::from_le_bytes([b[0], b[1]]))
}

pub fn u32_at(d: &[u8], o: usize) -> Option<u32> {
    d.get(o..o.checked_add(4)?).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

pub fn u64_at(d: &[u8], o: usize) -> Option<u64> {
    let b = d.get(o..o.checked_add(8)?)?;
    let mut a = [0u8; 8];
    a.copy_from_slice(b);
    Some(u64::from_le_bytes(a))
}

/// Quick check for the `MZ` signature (used for file associations).
pub fn looks_like_pe(head: &[u8]) -> bool {
    head.len() >= 2 && &head[..2] == b"MZ"
}

impl<'a> Pe<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Pe<'a>, PeError> {
        if !looks_like_pe(data) {
            return Err(PeError::NotPe);
        }
        let lfanew = u32_at(data, 0x3c).ok_or(PeError::NotPe)? as usize;
        if data.get(lfanew..lfanew.saturating_add(4)) != Some(b"PE\0\0".as_slice()) {
            return Err(PeError::NotPe);
        }
        let coff = lfanew + 4;
        let machine = u16_at(data, coff).ok_or(PeError::Truncated)?;
        let nsect = u16_at(data, coff + 2).ok_or(PeError::Truncated)? as usize;
        let opt_size = u16_at(data, coff + 16).ok_or(PeError::Truncated)? as usize;
        let characteristics = u16_at(data, coff + 18).ok_or(PeError::Truncated)?;
        let opt = coff + 20;
        let magic = u16_at(data, opt).ok_or(PeError::Truncated)?;
        if magic == 0x10b {
            // PE32: report the most useful reason first.
            if machine != MACHINE_I386 {
                return Err(PeError::WrongMachine(machine));
            }
            return Err(PeError::ThirtyTwoBit);
        }
        if magic != 0x20b {
            return Err(PeError::Bad("unknown optional header"));
        }
        if machine != MACHINE_AMD64 {
            return Err(PeError::WrongMachine(machine));
        }
        if opt_size < 112 {
            return Err(PeError::Bad("optional header too small"));
        }
        let rd32 = |o: usize| u32_at(data, opt + o).ok_or(PeError::Truncated);
        let entry = rd32(16)?;
        let image_base = u64_at(data, opt + 24).ok_or(PeError::Truncated)?;
        let section_align = rd32(32)?;
        let size_of_image = rd32(56)?;
        let size_of_headers = rd32(60)?;
        let subsystem = u16_at(data, opt + 68).ok_or(PeError::Truncated)?;
        let dll_characteristics = u16_at(data, opt + 70).ok_or(PeError::Truncated)?;
        let stack_reserve = u64_at(data, opt + 72).ok_or(PeError::Truncated)?;
        let ndirs = (rd32(108)? as usize).min(16).min((opt_size - 112) / 8);
        let mut dirs = Vec::with_capacity(16);
        for i in 0..ndirs {
            dirs.push((rd32(112 + i * 8)?, rd32(116 + i * 8)?));
        }
        dirs.resize(16, (0, 0));
        if size_of_image == 0 || size_of_image > MAX_IMAGE {
            return Err(PeError::Bad("image size out of range"));
        }
        if size_of_headers > size_of_image {
            return Err(PeError::Bad("headers larger than the image"));
        }
        let mut sections = Vec::with_capacity(nsect);
        let sh = opt + opt_size;
        for i in 0..nsect {
            let o = sh + i * 40;
            let raw = data.get(o..o + 40).ok_or(PeError::Truncated)?;
            let mut name = [0u8; 8];
            name.copy_from_slice(&raw[..8]);
            let s = Section {
                name,
                vsize: u32_at(raw, 8).unwrap_or(0),
                vaddr: u32_at(raw, 12).unwrap_or(0),
                raw_size: u32_at(raw, 16).unwrap_or(0),
                raw_off: u32_at(raw, 20).unwrap_or(0),
                flags: u32_at(raw, 36).unwrap_or(0),
            };
            let end = (s.vaddr as u64) + s.mem_size() as u64;
            if end > size_of_image as u64 {
                return Err(PeError::Bad("a section lies outside the image"));
            }
            sections.push(s);
        }
        let pe = Pe {
            data,
            machine,
            characteristics,
            entry,
            image_base,
            section_align,
            size_of_image,
            size_of_headers,
            subsystem,
            dll_characteristics,
            stack_reserve,
            dirs,
            sections,
        };
        if pe.dirs[dir::CLR].0 != 0 {
            return Err(PeError::DotNet);
        }
        if characteristics & FILE_DLL != 0 {
            return Err(PeError::Dll);
        }
        if entry == 0 || entry >= size_of_image {
            return Err(PeError::Bad("no entry point"));
        }
        Ok(pe)
    }

    pub fn dir(&self, i: usize) -> (u32, u32) {
        self.dirs.get(i).copied().unwrap_or((0, 0))
    }

    /// Whether the image can be moved away from its preferred base.
    pub fn relocatable(&self) -> bool {
        self.characteristics & FILE_RELOCS_STRIPPED == 0 && self.dir(dir::BASERELOC).0 != 0
    }

    pub fn is_gui(&self) -> bool {
        self.subsystem == SUBSYSTEM_GUI
    }
}

/// Bounds-checked read access to a mapped image (`base .. base + size`).
#[derive(Clone, Copy)]
pub struct ImageView {
    pub base: usize,
    pub size: usize,
}

impl ImageView {
    fn ok(&self, rva: usize, n: usize) -> bool {
        rva.checked_add(n).is_some_and(|e| e <= self.size)
    }
    pub fn u16(&self, rva: usize) -> Option<u16> {
        self.ok(rva, 2).then(|| unsafe { core::ptr::read_unaligned((self.base + rva) as *const u16) })
    }
    pub fn u32(&self, rva: usize) -> Option<u32> {
        self.ok(rva, 4).then(|| unsafe { core::ptr::read_unaligned((self.base + rva) as *const u32) })
    }
    pub fn u64(&self, rva: usize) -> Option<u64> {
        self.ok(rva, 8).then(|| unsafe { core::ptr::read_unaligned((self.base + rva) as *const u64) })
    }
    pub fn put_u64(&self, rva: usize, v: u64) -> bool {
        if !self.ok(rva, 8) {
            return false;
        }
        unsafe { core::ptr::write_unaligned((self.base + rva) as *mut u64, v) };
        true
    }
    pub fn put_u32(&self, rva: usize, v: u32) -> bool {
        if !self.ok(rva, 4) {
            return false;
        }
        unsafe { core::ptr::write_unaligned((self.base + rva) as *mut u32, v) };
        true
    }
    /// A NUL-terminated string inside the image (at most 512 bytes).
    pub fn cstr(&self, rva: usize) -> Option<&[u8]> {
        if rva >= self.size {
            return None;
        }
        let max = (self.size - rva).min(512);
        let s = unsafe { core::slice::from_raw_parts((self.base + rva) as *const u8, max) };
        let n = s.iter().position(|&b| b == 0)?;
        Some(&s[..n])
    }
    /// Convert a virtual address to an RVA inside the image.
    pub fn rva_of(&self, va: u64) -> Option<usize> {
        let r = va.checked_sub(self.base as u64)? as usize;
        (r < self.size).then_some(r)
    }
    pub fn bytes_mut(&self, rva: usize, n: usize) -> Option<&mut [u8]> {
        self.ok(rva, n).then(|| unsafe { core::slice::from_raw_parts_mut((self.base + rva) as *mut u8, n) })
    }
}
