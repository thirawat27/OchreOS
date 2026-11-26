//! Minimal implementation of the Limine boot protocol (base revision 3).
//!
//! Only the requests Ochre needs are defined. Request structures live in the
//! `.limine_requests` section between the start and end markers.

use core::cell::UnsafeCell;
use core::ffi::{CStr, c_char};

const COMMON_MAGIC: [u64; 2] = [0xc7b1dd30df4c8b88, 0x0a82e883a194f07b];

#[repr(C)]
pub struct Request<Resp, Extra = ()> {
    id: [u64; 4],
    revision: u64,
    response: UnsafeCell<*const Resp>,
    extra: Extra,
}

unsafe impl<R, E> Sync for Request<R, E> {}

impl<R, E> Request<R, E> {
    pub const fn new(id: [u64; 2], revision: u64, extra: E) -> Self {
        Request { id: [COMMON_MAGIC[0], COMMON_MAGIC[1], id[0], id[1]], revision, response: UnsafeCell::new(core::ptr::null()), extra }
    }
    pub fn response(&self) -> Option<&'static R> {
        let p = unsafe { core::ptr::read_volatile(self.response.get()) };
        if p.is_null() { None } else { Some(unsafe { &*p }) }
    }
}

#[repr(C)]
pub struct BaseRevision(UnsafeCell<[u64; 3]>);
unsafe impl Sync for BaseRevision {}
impl BaseRevision {
    pub const fn new(rev: u64) -> Self {
        BaseRevision(UnsafeCell::new([0xf9562b2d5c95a6c8, 0x6a7b384944536bdc, rev]))
    }
    pub fn is_supported(&self) -> bool {
        unsafe { (self.0.get() as *const u64).add(2).read_volatile() == 0 }
    }
}

#[repr(C)]
pub struct Marker([u64; 4]);

#[repr(C)]
pub struct EndMarker([u64; 2]);

// ---- responses ------------------------------------------------------------

#[repr(C)]
pub struct HhdmResponse {
    pub revision: u64,
    pub offset: u64,
}

pub const MEMMAP_USABLE: u64 = 0;
pub const MEMMAP_ACPI_RECLAIMABLE: u64 = 2;
pub const MEMMAP_ACPI_NVS: u64 = 3;
pub const MEMMAP_BOOTLOADER_RECLAIMABLE: u64 = 5;
pub const MEMMAP_EXECUTABLE_AND_MODULES: u64 = 6;
pub const MEMMAP_FRAMEBUFFER: u64 = 7;

#[repr(C)]
pub struct MemmapEntry {
    pub base: u64,
    pub length: u64,
    pub kind: u64,
}

#[repr(C)]
pub struct MemmapResponse {
    pub revision: u64,
    count: u64,
    entries: *const *const MemmapEntry,
}

impl MemmapResponse {
    pub fn entries(&self) -> impl Iterator<Item = &'static MemmapEntry> {
        let n = self.count as usize;
        let e = self.entries;
        (0..n).map(move |i| unsafe { &**e.add(i) })
    }
}

#[repr(C)]
pub struct Framebuffer {
    pub address: *mut u8,
    pub width: u64,
    pub height: u64,
    pub pitch: u64,
    pub bpp: u16,
    pub memory_model: u8,
    pub red_mask_size: u8,
    pub red_mask_shift: u8,
    pub green_mask_size: u8,
    pub green_mask_shift: u8,
    pub blue_mask_size: u8,
    pub blue_mask_shift: u8,
    _unused: [u8; 7],
    pub edid_size: u64,
    pub edid: *const u8,
}

#[repr(C)]
pub struct FramebufferResponse {
    pub revision: u64,
    count: u64,
    fbs: *const *const Framebuffer,
}

impl FramebufferResponse {
    pub fn first(&self) -> Option<&'static Framebuffer> {
        if self.count == 0 { None } else { Some(unsafe { &**self.fbs }) }
    }
}

#[repr(C)]
pub struct File {
    pub revision: u64,
    pub address: *const u8,
    pub size: u64,
    path: *const c_char,
    cmdline: *const c_char,
    pub media_type: u32,
    _unused: u32,
    pub tftp_ip: u32,
    pub tftp_port: u32,
    pub partition_index: u32,
    pub mbr_disk_id: u32,
    pub gpt_disk_uuid: [u8; 16],
    pub gpt_part_uuid: [u8; 16],
    pub part_uuid: [u8; 16],
}

impl File {
    pub fn data(&self) -> &'static [u8] {
        unsafe { core::slice::from_raw_parts(self.address, self.size as usize) }
    }
    pub fn path(&self) -> &'static str {
        unsafe { CStr::from_ptr(self.path).to_str().unwrap_or("") }
    }
    pub fn cmdline(&self) -> &'static str {
        unsafe { CStr::from_ptr(self.cmdline).to_str().unwrap_or("") }
    }
}

#[repr(C)]
pub struct ModuleResponse {
    pub revision: u64,
    count: u64,
    modules: *const *const File,
}

impl ModuleResponse {
    pub fn modules(&self) -> impl Iterator<Item = &'static File> {
        let n = self.count as usize;
        let m = self.modules;
        (0..n).map(move |i| unsafe { &**m.add(i) })
    }
}

#[repr(C)]
pub struct RsdpResponse {
    pub revision: u64,
    /// Physical address in base revision 3.
    pub address: u64,
}

#[cfg(target_arch = "aarch64")]
#[repr(C)]
pub struct DtbResponse {
    pub revision: u64,
    /// Virtual (HHDM) address.
    pub address: u64,
}

#[repr(C)]
pub struct DateAtBootResponse {
    pub revision: u64,
    pub timestamp: i64,
}

#[repr(C)]
pub struct ExecutableAddressResponse {
    pub revision: u64,
    pub physical_base: u64,
    pub virtual_base: u64,
}

#[repr(C)]
pub struct ExecutableCmdlineResponse {
    pub revision: u64,
    cmdline: *const c_char,
}

impl ExecutableCmdlineResponse {
    pub fn cmdline(&self) -> &'static str {
        if self.cmdline.is_null() {
            return "";
        }
        unsafe { CStr::from_ptr(self.cmdline).to_str().unwrap_or("") }
    }
}

/// The executable (kernel) file as loaded, with the medium it came from.
#[repr(C)]
pub struct ExecutableFileResponse {
    pub revision: u64,
    file: *const File,
}

impl ExecutableFileResponse {
    pub fn file(&self) -> Option<&'static File> {
        if self.file.is_null() { None } else { Some(unsafe { &*self.file }) }
    }
}

pub type GotoAddress = unsafe extern "C" fn(*const MpInfo) -> !;

#[cfg(target_arch = "x86_64")]
#[repr(C)]
pub struct MpInfo {
    pub processor_id: u32,
    pub lapic_id: u32,
    _reserved: u64,
    pub goto_address: core::sync::atomic::AtomicUsize,
    pub extra_argument: core::sync::atomic::AtomicU64,
}

#[cfg(target_arch = "x86_64")]
#[repr(C)]
pub struct MpResponse {
    pub revision: u64,
    pub flags: u32,
    pub bsp_lapic_id: u32,
    count: u64,
    cpus: *const *const MpInfo,
}

#[cfg(target_arch = "aarch64")]
#[repr(C)]
pub struct MpInfo {
    pub processor_id: u32,
    _reserved1: u32,
    pub mpidr: u64,
    _reserved: u64,
    pub goto_address: core::sync::atomic::AtomicUsize,
    pub extra_argument: core::sync::atomic::AtomicU64,
}

#[cfg(target_arch = "aarch64")]
#[repr(C)]
pub struct MpResponse {
    pub revision: u64,
    pub flags: u64,
    pub bsp_mpidr: u64,
    count: u64,
    cpus: *const *const MpInfo,
}

impl MpResponse {
    pub fn cpus(&self) -> impl Iterator<Item = &'static MpInfo> {
        let n = self.count as usize;
        let c = self.cpus;
        (0..n).map(move |i| unsafe { &**c.add(i) })
    }
}

impl MpInfo {
    pub fn start(&self, f: GotoAddress, arg: u64) {
        use core::sync::atomic::Ordering;
        self.extra_argument.store(arg, Ordering::SeqCst);
        self.goto_address.store(f as usize, Ordering::SeqCst);
    }
}

// ---- the requests ---------------------------------------------------------

#[used]
#[unsafe(link_section = ".limine_requests_start")]
static START_MARKER: Marker = Marker([0xf6b8f4b39de7d1ae, 0xfab91a6940fcb9cf, 0x785c6ed015d3e316, 0x181e920a7852b9d9]);

#[used]
#[unsafe(link_section = ".limine_requests")]
pub static BASE_REVISION: BaseRevision = BaseRevision::new(3);

#[used]
#[unsafe(link_section = ".limine_requests")]
pub static HHDM: Request<HhdmResponse> = Request::new([0x48dcf1cb8ad2b852, 0x63984e959a98244b], 0, ());

#[used]
#[unsafe(link_section = ".limine_requests")]
pub static MEMMAP: Request<MemmapResponse> = Request::new([0x67cf3d9d378a806f, 0xe304acdfc50c3c62], 0, ());

#[used]
#[unsafe(link_section = ".limine_requests")]
pub static FRAMEBUFFER: Request<FramebufferResponse> = Request::new([0x9d5827dcd881dd75, 0xa3148604f6fab11b], 0, ());

#[repr(C)]
pub struct ModuleExtra {
    internal_count: u64,
    internal: *const (),
}
unsafe impl Sync for ModuleExtra {}

#[used]
#[unsafe(link_section = ".limine_requests")]
pub static MODULES: Request<ModuleResponse, ModuleExtra> =
    Request::new([0x3e7e279702be32af, 0xca1c4f3bd1280cee], 0, ModuleExtra { internal_count: 0, internal: core::ptr::null() });

#[used]
#[unsafe(link_section = ".limine_requests")]
pub static RSDP: Request<RsdpResponse> = Request::new([0xc5e77b6b397e7b43, 0x27637845accdcf3c], 0, ());

#[used]
#[unsafe(link_section = ".limine_requests")]
#[cfg(target_arch = "aarch64")]
pub static DTB: Request<DtbResponse> = Request::new([0xb40ddb48fb54bac7, 0x545081493f81ffb7], 0, ());

#[used]
#[unsafe(link_section = ".limine_requests")]
pub static DATE_AT_BOOT: Request<DateAtBootResponse> = Request::new([0x502746e184c088aa, 0xfbc5ec83e6327893], 0, ());

#[used]
#[unsafe(link_section = ".limine_requests")]
pub static EXECUTABLE_ADDRESS: Request<ExecutableAddressResponse> = Request::new([0x71ba76863cc55f63, 0xb2644a48c516a487], 0, ());

#[used]
#[unsafe(link_section = ".limine_requests")]
pub static EXECUTABLE_FILE: Request<ExecutableFileResponse> = Request::new([0xad97e90e83f1ed67, 0x31eb5d1c5ff23b69], 0, ());

#[used]
#[unsafe(link_section = ".limine_requests")]
pub static EXECUTABLE_CMDLINE: Request<ExecutableCmdlineResponse> = Request::new([0x4b161536e598651e, 0xb390ad4a2f1f303a], 0, ());

/// Stack size for the BSP and APs (Limine provides at least this much).
#[used]
#[unsafe(link_section = ".limine_requests")]
pub static STACK_SIZE: Request<HhdmResponse, u64> = Request::new([0x224ef0460a8e8926, 0xe1cb0fc25f46ea3d], 0, 256 * 1024);

#[used]
#[unsafe(link_section = ".limine_requests")]
pub static MP: Request<MpResponse, u64> = Request::new([0x95a67b819a1b857e, 0xa0b61b723b6a73e0], 0, 0);

#[used]
#[unsafe(link_section = ".limine_requests_end")]
static END_MARKER: EndMarker = EndMarker([0xadc0e0531bb10d03, 0x9572709f31764c62]);
