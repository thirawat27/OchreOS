//! A self-contained FAT12/16/32 filesystem library for `no_std` kernels.
//!
//! Features:
//!
//! * Mounting FAT12, FAT16 and FAT32 volumes (512-byte sectors), formatting
//!   new FAT32 volumes with [`format`].
//! * VFAT long file names (UTF-16) for reading and writing, with Windows-style
//!   8.3 short-name generation (`NAME~N.EXT`) and LFN checksums.
//! * Reading, writing (with zero-filled gaps), truncating, creating,
//!   removing and renaming files and directories.
//! * A small write-back LRU sector cache; FAT updates are mirrored to every
//!   FAT copy, and FSInfo is refreshed on [`FatFs::flush`].
//! * Large sequential transfers go straight to/from the device in contiguous
//!   cluster runs; the last cluster position of recently used chains is
//!   remembered so sequential I/O does not re-walk the FAT.
//! * Consistency check and repair ([`FatFs::check`], [`check_device`]) and
//!   the clean-shutdown flag ([`FatFs::set_dirty_mark`]).
//! * Defensive parsing: corrupt structures yield [`Error::Corrupt`] rather
//!   than panics (cluster numbers are bounds-checked, chains are
//!   loop-checked).
//!
//! The caller is responsible for partition offsets: LBA 0 of the
//! [`BlockDev`] is the volume's boot sector.
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

mod cache;
pub mod check;
mod dir;
mod dirent;
mod format;
mod fs;
mod name;
mod time;

pub use check::{CheckOptions, Issue, IssueKind, LostAction, Report, check_device, restore_boot_sector};
pub use format::{FormatOptions, format, format_with};
pub use fs::{DEFAULT_CACHE_SECTORS, FatFs, FatType};

/// Size of a device sector in bytes. Only 512-byte sectors are supported.
pub const SECTOR_SIZE: usize = 512;

/// A block device addressed in 512-byte sectors.
///
/// Methods take `&self` so that devices can be shared; implementations use
/// interior mutability where needed.
#[allow(clippy::result_unit_err)]
pub trait BlockDev {
    /// Read `buf.len() / 512` sectors starting at `lba` (`buf.len()` is a
    /// multiple of 512).
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), ()>;
    /// Write `buf.len() / 512` sectors starting at `lba` (`buf.len()` is a
    /// multiple of 512).
    fn write(&self, lba: u64, buf: &[u8]) -> Result<(), ()>;
    /// Total number of sectors on the device.
    fn sectors(&self) -> u64;
}

impl<T: BlockDev + ?Sized> BlockDev for &T {
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        (**self).read(lba, buf)
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<(), ()> {
        (**self).write(lba, buf)
    }
    fn sectors(&self) -> u64 {
        (**self).sectors()
    }
}

impl<T: BlockDev + ?Sized> BlockDev for alloc::boxed::Box<T> {
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        (**self).read(lba, buf)
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<(), ()> {
        (**self).write(lba, buf)
    }
    fn sectors(&self) -> u64 {
        (**self).sectors()
    }
}

/// Errors returned by filesystem operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The block device reported an error.
    Io,
    /// No entry with that name / the node no longer exists.
    NotFound,
    /// An entry with the target name already exists.
    Exists,
    /// A directory was expected.
    NotDir,
    /// A regular file was expected.
    IsDir,
    /// The directory is not empty.
    NotEmpty,
    /// Out of free clusters, directory full, or file size limit (4 GiB - 1).
    NoSpace,
    /// The name is not a valid FAT long file name (or the operation would
    /// create a directory cycle).
    InvalidName,
    /// On-disk structures are inconsistent.
    Corrupt,
    /// The volume uses a feature this library does not support.
    Unsupported,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let s = match self {
            Error::Io => "I/O error",
            Error::NotFound => "not found",
            Error::Exists => "already exists",
            Error::NotDir => "not a directory",
            Error::IsDir => "is a directory",
            Error::NotEmpty => "directory not empty",
            Error::NoSpace => "no space left",
            Error::InvalidName => "invalid name",
            Error::Corrupt => "filesystem corrupt",
            Error::Unsupported => "unsupported filesystem",
        };
        f.write_str(s)
    }
}

impl core::error::Error for Error {}

/// Handle to a file or directory: the location of its directory entry
/// (first cluster of the containing directory + index of the short entry).
///
/// The root directory has a special value ([`FatFs::root`]). A node stays
/// valid until the entry is removed or renamed ([`FatFs::rename_node`]
/// returns the new node). Children of a moved directory stay valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Node {
    /// Key of the containing directory: its first cluster, or 0 for the
    /// fixed FAT12/16 root directory. `u32::MAX` marks the root node itself.
    pub(crate) dir: u32,
    /// Index of the 32-byte short directory entry within that directory.
    pub(crate) index: u32,
}

impl Node {
    pub(crate) const ROOT: Node = Node {
        dir: u32::MAX,
        index: u32::MAX,
    };

    /// Whether this is the root directory node.
    pub fn is_root(&self) -> bool {
        *self == Node::ROOT
    }

    /// A stable 64-bit identifier for this node (usable as an inode number).
    pub fn id(&self) -> u64 {
        ((self.dir as u64) << 32) | self.index as u64
    }

    /// Reconstruct a node from [`Node::id`].
    pub fn from_id(id: u64) -> Node {
        Node {
            dir: (id >> 32) as u32,
            index: id as u32,
        }
    }
}

/// Metadata of a file or directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Meta {
    /// File size in bytes (0 for directories).
    pub size: u64,
    /// Whether the node is a directory.
    pub is_dir: bool,
    /// Last modification time, unix seconds (UTC); 0 if unknown.
    pub mtime: u64,
    /// The FAT read-only attribute.
    pub read_only: bool,
}

/// One entry returned by [`FatFs::readdir`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntryInfo {
    /// Long name if present, otherwise the (case-adjusted) short name.
    pub name: alloc::string::String,
    /// Handle for the entry.
    pub node: Node,
    /// The entry's metadata.
    pub meta: Meta,
}
