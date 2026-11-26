//! Maps a PE32+ program into memory and prepares it to run.
//!
//! 1. Reserve one read/write mapping for the image plus a few pages after
//!    it for the fake thread and process environment blocks (TEB / PEB).
//!    Ochre's `mmap` picks the address, so the image is always relocated
//!    through its `.reloc` table.
//! 2. Copy headers and sections, apply base relocations, fill the import
//!    address table from the shim DLLs, set up static TLS.
//! 3. Rewrite `gs:`-relative loads and stores in code (`mov rax, gs:[0x30]`
//!    reads the TEB on Windows; Ochre does not let programs set the GS base)
//!    into RIP-relative accesses of the fake TEB, which lies within 2 GiB.
//! 4. Apply section permissions with `mprotect`: code RX, data RW, the rest
//!    read-only — never writable and executable at once.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::pe::{ImageView, Pe, PeError, dir, scn};
use crate::win::{self, kernel32};

/// Pages after the image: TEB (2), PEB (1), process parameters and TLS array (1).
const TEB_PAGES: usize = 2;
const EXTRA_PAGES: usize = TEB_PAGES + 2;
/// gs: displacements we redirect (the TEB fields live below this).
const TEB_SIZE: usize = TEB_PAGES * 4096;

pub struct Loaded {
    pub base: usize,
    pub size: usize,
    pub entry: usize,
    pub teb: usize,
    pub peb: usize,
    pub stack: usize,
    pub gui: bool,
    pub tls_callbacks: Vec<usize>,
    pub missing: Vec<String>,
}

fn align_up(v: usize, a: usize) -> usize {
    (v + a - 1) & !(a - 1)
}

/// Load `data` (the whole .exe file). `exe` is the Ochre path, `args` the arguments.
pub fn load(data: &[u8], exe: &str, args: &[String]) -> Result<Loaded, String> {
    let pe = Pe::parse(data).map_err(|e| e.message())?;
    if !pe.relocatable() {
        return Err(format!(
            "This Windows program can only run at address {:#x} (it has no relocation table), which Ochre cannot provide.",
            pe.image_base
        ));
    }
    let size = align_up(pe.size_of_image as usize, 4096);
    let total = size + EXTRA_PAGES * 4096;
    let base = rt::heap::mmap(total, abi::mmap::READ | abi::mmap::WRITE).ok_or_else(|| String::from("Not enough memory to load the program."))?;
    let img = ImageView { base, size };
    let teb = base + size;
    let peb = teb + TEB_SIZE;
    let params = peb + 4096;

    // Headers and sections.
    let hdr = (pe.size_of_headers as usize).min(data.len()).min(size);
    img.bytes_mut(0, hdr).ok_or(PeError::Truncated.message())?.copy_from_slice(&data[..hdr]);
    for s in &pe.sections {
        let n = (s.raw_size.min(s.mem_size())) as usize;
        if n == 0 || s.flags & scn::UNINITIALIZED != 0 {
            continue;
        }
        let src = data.get(s.raw_off as usize..s.raw_off as usize + n).ok_or(PeError::Truncated.message())?;
        img.bytes_mut(s.vaddr as usize, n).ok_or_else(|| PeError::Bad("section outside the image").message())?.copy_from_slice(src);
    }

    relocate(&pe, &img)?;
    win::init_process(exe, args, base, size, teb);
    let missing = resolve_imports(&pe, &img)?;
    let (tls_array, tls_callbacks) = setup_tls(&pe, &img, params + 2048)?;
    build_teb_peb(teb, peb, params, base, tls_array);
    let patched = patch_gs(&pe, &img, teb);
    if patched > 0 {
        rt::println!("winrun: redirected {} gs: TEB access(es) to the emulated TEB", patched);
    }
    protect_sections(&pe, base, size)?;
    *EXPORTS.lock() = Some((base, size, pe.dir(dir::EXPORT)));

    Ok(Loaded {
        base,
        size,
        entry: base + pe.entry as usize,
        teb,
        peb,
        stack: (pe.stack_reserve as usize).clamp(1 << 20, 64 << 20),
        gui: pe.is_gui(),
        tls_callbacks,
        missing,
    })
}

fn relocate(pe: &Pe, img: &ImageView) -> Result<(), String> {
    let delta = (img.base as u64).wrapping_sub(pe.image_base);
    if delta == 0 {
        return Ok(());
    }
    let bad = || PeError::Bad("damaged relocation table").message();
    let (rva, len) = pe.dir(dir::BASERELOC);
    let (mut p, end) = (rva as usize, rva as usize + len as usize);
    let mut high32 = false;
    while p + 8 <= end {
        let page = img.u32(p).ok_or_else(bad)? as usize;
        let block = img.u32(p + 4).ok_or_else(bad)? as usize;
        if block < 8 || p + block > end {
            break;
        }
        for i in 0..(block - 8) / 2 {
            let e = img.u16(p + 8 + i * 2).ok_or_else(bad)?;
            let at = page + (e & 0xfff) as usize;
            match e >> 12 {
                0 => {}
                10 => {
                    let v = img.u64(at).ok_or_else(bad)?;
                    img.put_u64(at, v.wrapping_add(delta));
                }
                3 => {
                    let v = img.u32(at).ok_or_else(bad)?;
                    img.put_u32(at, v.wrapping_add(delta as u32));
                    high32 = true;
                }
                t => return Err(format!("This Windows program uses an unsupported relocation type ({}).", t)),
            }
        }
        p += block;
    }
    if high32 {
        rt::println!("winrun: warning: 32-bit absolute relocations present; the image is loaded above 4 GiB");
    }
    Ok(())
}

/// Fill the import address table. Returns the imports that have no shim.
fn resolve_imports(pe: &Pe, img: &ImageView) -> Result<Vec<String>, String> {
    let bad = || PeError::Bad("damaged import table").message();
    let (rva, _) = pe.dir(dir::IMPORT);
    let mut missing = Vec::new();
    if rva == 0 {
        return Ok(missing);
    }
    let mut thunks = win::ThunkPage::new().ok_or_else(|| String::from("Not enough memory to load the program."))?;
    let mut d = rva as usize;
    loop {
        let ilt = img.u32(d).ok_or_else(bad)? as usize;
        let name = img.u32(d + 12).ok_or_else(bad)? as usize;
        let iat = img.u32(d + 16).ok_or_else(bad)? as usize;
        if name == 0 && iat == 0 {
            break;
        }
        let dll = String::from_utf8_lossy(img.cstr(name).ok_or_else(bad)?).into_owned();
        let module = win::module_for(&dll);
        let lookup = if ilt != 0 { ilt } else { iat };
        let mut i = 0;
        loop {
            let t = img.u64(lookup + i * 8).ok_or_else(bad)?;
            if t == 0 {
                break;
            }
            let (label, addr) = if t & (1 << 63) != 0 {
                (format!("{}!#{}", dll, t & 0xffff), None)
            } else {
                let f = String::from_utf8_lossy(img.cstr((t as usize & 0x7fff_ffff) + 2).ok_or_else(bad)?).into_owned();
                let a = win::lookup(module, &f);
                (format!("{}!{}", dll, f), a)
            };
            let addr = match addr {
                Some(a) => a,
                None => {
                    missing.push(label.clone());
                    thunks.stub(label).ok_or_else(|| String::from("This program imports too many unknown functions."))?
                }
            };
            if !img.put_u64(iat + i * 8, addr as u64) {
                return Err(bad());
            }
            i += 1;
        }
        d += 20;
    }
    if !thunks.seal() {
        return Err(String::from("Could not protect the import stubs."));
    }
    Ok(missing)
}

/// Static TLS (IMAGE_TLS_DIRECTORY64): one copy of the template for the
/// program (all threads share it), index 0. Returns the TLS pointer array
/// address and the callbacks to run before the entry point.
fn setup_tls(pe: &Pe, img: &ImageView, array: usize) -> Result<(usize, Vec<usize>), String> {
    let (rva, _) = pe.dir(dir::TLS);
    let mut callbacks = Vec::new();
    if rva == 0 {
        return Ok((0, callbacks));
    }
    let bad = || PeError::Bad("damaged TLS directory").message();
    let r = rva as usize;
    let start = img.u64(r).ok_or_else(bad)?;
    let end = img.u64(r + 8).ok_or_else(bad)?;
    let index = img.u64(r + 16).ok_or_else(bad)?;
    let cbs = img.u64(r + 24).ok_or_else(bad)?;
    let zero = img.u32(r + 32).ok_or_else(bad)? as usize;
    let tmpl = end.saturating_sub(start) as usize;
    if tmpl > 16 << 20 || zero > 16 << 20 {
        return Err(bad());
    }
    let block = win::heap::alloc_block(tmpl + zero + 16, true);
    if block == 0 {
        return Err(String::from("Not enough memory for thread-local storage."));
    }
    if tmpl > 0 {
        let s = img.rva_of(start).ok_or_else(bad)?;
        let src = img.bytes_mut(s, tmpl).ok_or_else(bad)?;
        unsafe { core::ptr::copy_nonoverlapping(src.as_ptr(), block as *mut u8, tmpl) };
    }
    if index != 0 {
        let i = img.rva_of(index).ok_or_else(bad)?;
        img.put_u32(i, 0);
    }
    unsafe { *(array as *mut usize) = block };
    if cbs != 0 {
        let mut c = img.rva_of(cbs).ok_or_else(bad)?;
        for _ in 0..64 {
            let f = img.u64(c).ok_or_else(bad)?;
            if f == 0 {
                break;
            }
            img.rva_of(f).ok_or_else(bad)?;
            callbacks.push(f as usize);
            c += 8;
        }
    }
    Ok((array, callbacks))
}

fn build_teb_peb(teb: usize, peb: usize, params: usize, base: usize, tls_array: usize) {
    let w = |a: usize, v: usize| unsafe { *(a as *mut usize) = v };
    w(teb, usize::MAX); // no SEH frame list on x64
    w(teb + 0x30, teb); // NT_TIB.Self
    w(teb + 0x40, rt::proc::getpid() as usize);
    w(teb + 0x48, 0);
    w(teb + 0x58, tls_array);
    w(teb + 0x60, peb);
    w(peb + 0x10, base);
    w(peb + 0x20, params);
    w(peb + 0x30, kernel32::PROCESS_HEAP);
    // RTL_USER_PROCESS_PARAMETERS: ImagePathName (0x60) and CommandLine (0x70).
    let (cmd, exe) = win::with_process(|p| (p.cmdline_w, win::leak_wstr(&win::to_windows_path(&p.exe)))).unwrap_or_default();
    let ustr = |at: usize, s: usize| unsafe {
        let n = win::wstr(s as *const u16).len() * 2;
        *(at as *mut u16) = n.min(0xfffc) as u16;
        *((at + 2) as *mut u16) = (n + 2).min(0xfffe) as u16;
        *((at + 8) as *mut usize) = s;
    };
    ustr(params + 0x60, exe);
    ustr(params + 0x70, cmd);
}

/// Rewrite `gs:[disp32]` loads and stores in executable sections into
/// RIP-relative accesses of the fake TEB. Returns the number patched.
fn patch_gs(pe: &Pe, img: &ImageView, teb: usize) -> usize {
    let mut count = 0;
    for s in pe.sections.iter().filter(|s| s.flags & scn::EXECUTE != 0) {
        let n = s.mem_size() as usize;
        let Some(code) = img.bytes_mut(s.vaddr as usize, n) else { continue };
        let at = img.base + s.vaddr as usize;
        let mut i = 0;
        while i + 9 <= code.len() {
            if code[i] != 0x65 {
                i += 1;
                continue;
            }
            let rex = (0x40..=0x4f).contains(&code[i + 1]) as usize;
            let j = i + 1 + rex;
            // mov/cmp/add/xor reg <-> gs:[disp32]  (ModRM mod=00 rm=100, SIB=0x25)
            if j + 7 <= code.len() && matches!(code[j], 0x8b | 0x89 | 0x3b | 0x39 | 0x03 | 0x33) && code[j + 1] & 0xc7 == 0x04 && code[j + 2] == 0x25 {
                let disp = u32::from_le_bytes([code[j + 3], code[j + 4], code[j + 5], code[j + 6]]) as usize;
                let end = j + 7;
                if disp < TEB_SIZE {
                    let rel = (teb + disp) as i64 - (at + end) as i64;
                    if let Ok(rel) = i32::try_from(rel) {
                        let (op, modrm) = (code[j], (code[j + 1] & 0x38) | 0x05);
                        let rexb = if rex == 1 { Some(code[i + 1]) } else { None };
                        let mut k = i;
                        code[k] = 0x66;
                        code[k + 1] = 0x90;
                        k += 2;
                        if let Some(r) = rexb {
                            code[k] = r;
                            k += 1;
                        }
                        code[k] = op;
                        code[k + 1] = modrm;
                        code[k + 2..k + 6].copy_from_slice(&rel.to_le_bytes());
                        count += 1;
                        i = end;
                        continue;
                    }
                }
            }
            // mov rax/eax, gs:[moffs64]  (65 [48] A1 imm64)
            if j + 9 <= code.len() && code[j] == 0xa1 && (rex == 0 || code[i + 1] == 0x48) {
                let disp = u64::from_le_bytes(code[j + 1..j + 9].try_into().unwrap_or([0xff; 8])) as usize;
                let end = j + 9;
                if disp < TEB_SIZE {
                    let rel = (teb + disp) as i64 - (at + end) as i64;
                    if let Ok(rel) = i32::try_from(rel) {
                        let mut k = i;
                        let newlen = 6 + rex;
                        let pad = (end - i) - newlen;
                        // NOP padding, then the RIP-relative load ending where the old one did
                        const NOP4: [u8; 4] = [0x0f, 0x1f, 0x40, 0x00];
                        for p in 0..pad {
                            code[k + p] = if pad == 4 { NOP4[p] } else { 0x90 };
                        }
                        k += pad;
                        if rex == 1 {
                            code[k] = 0x48;
                            k += 1;
                        }
                        code[k] = 0x8b;
                        code[k + 1] = 0x05;
                        code[k + 2..k + 6].copy_from_slice(&rel.to_le_bytes());
                        count += 1;
                        i = end;
                        continue;
                    }
                }
            }
            i += 1;
        }
    }
    count
}

/// Windows protection for a section's characteristics.
fn section_prot(flags: u32) -> u32 {
    match (flags & scn::EXECUTE != 0, flags & scn::WRITE != 0) {
        (true, true) => kernel32::PAGE_EXECUTE_READWRITE,
        (true, false) => kernel32::PAGE_EXECUTE_READ,
        (false, true) => kernel32::PAGE_READWRITE,
        (false, false) => kernel32::PAGE_READONLY,
    }
}

fn protect_sections(pe: &Pe, base: usize, size: usize) -> Result<(), String> {
    let pages = size / 4096;
    let mut prot = alloc::vec![kernel32::PAGE_READONLY; pages];
    for s in &pe.sections {
        let first = s.vaddr as usize / 4096;
        let last = align_up(s.vaddr as usize + s.mem_size() as usize, 4096) / 4096;
        let p = section_prot(s.flags);
        for e in prot.iter_mut().take(last.min(pages)).skip(first) {
            // Pages shared by two sections get the union of their rights.
            let x = matches!(*e, kernel32::PAGE_EXECUTE_READ | kernel32::PAGE_EXECUTE_READWRITE) || matches!(p, kernel32::PAGE_EXECUTE_READ | kernel32::PAGE_EXECUTE_READWRITE);
            let w = matches!(*e, kernel32::PAGE_READWRITE | kernel32::PAGE_EXECUTE_READWRITE) || matches!(p, kernel32::PAGE_READWRITE | kernel32::PAGE_EXECUTE_READWRITE);
            *e = match (x, w) {
                (true, true) => kernel32::PAGE_EXECUTE_READWRITE,
                (true, false) => kernel32::PAGE_EXECUTE_READ,
                (false, true) => kernel32::PAGE_READWRITE,
                (false, false) => kernel32::PAGE_READONLY,
            };
        }
    }
    let mut i = 0;
    while i < pages {
        let mut j = i;
        while j < pages && prot[j] == prot[i] {
            j += 1;
        }
        if prot[i] == kernel32::PAGE_EXECUTE_READWRITE {
            // W^X: such sections stay executable; writes to them will fault.
            rt::println!("winrun: warning: writable code section at {:#x} mapped read+execute (W^X)", base + i * 4096);
            prot[i..j].iter_mut().for_each(|p| *p = kernel32::PAGE_EXECUTE_READ);
        }
        let fl = kernel32::ochre_prot(prot[i]);
        if fl != abi::mmap::READ | abi::mmap::WRITE && !kernel32::protect_range(base + i * 4096, (j - i) * 4096, fl) {
            return Err(String::from("Could not set the memory protection of the program."));
        }
        i = j;
    }
    *kernel32::IMAGE_PROT.lock() = prot;
    Ok(())
}

/// The program's own exports (for GetProcAddress on its module handle).
static EXPORTS: rt::sync::Mutex<Option<(usize, usize, (u32, u32))>> = rt::sync::Mutex::new(None);

pub fn find_export(name: &str) -> Option<usize> {
    let (base, size, (rva, _)) = (*EXPORTS.lock())?;
    if rva == 0 {
        return None;
    }
    let img = ImageView { base, size };
    let r = rva as usize;
    let nfuncs = img.u32(r + 20)? as usize;
    let nnames = img.u32(r + 24)? as usize;
    let funcs = img.u32(r + 28)? as usize;
    let names = img.u32(r + 32)? as usize;
    let ords = img.u32(r + 36)? as usize;
    for i in 0..nnames.min(65536) {
        let n = img.u32(names + i * 4)? as usize;
        if img.cstr(n)? == name.as_bytes() {
            let o = img.u16(ords + i * 2)? as usize;
            if o >= nfuncs {
                return None;
            }
            return Some(base + img.u32(funcs + o * 4)? as usize);
        }
    }
    None
}

/// First code run on the program thread: TLS callbacks, then the entry point.
pub extern "win64" fn program_start(arg: u64) -> u64 {
    let info = unsafe { &*(arg as *const StartInfo) };
    win::crt::start_clock();
    for &cb in &info.tls_callbacks {
        unsafe { win::asm::call3(cb, info.base as u64, 1, 0) }; // DLL_PROCESS_ATTACH
    }
    let code = unsafe { win::asm::call1(info.entry, info.peb as u64) } as u32;
    // Returning from the entry point ends the process like ExitProcess.
    kernel32::exit_process(code)
}

pub struct StartInfo {
    pub base: usize,
    pub entry: usize,
    pub peb: usize,
    pub tls_callbacks: Vec<usize>,
}

