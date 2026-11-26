//! A self-contained ext4 filesystem library for `no_std` kernels.
//!
//! Features:
//!
//! * Mounting ext2/3/4 volumes with 1 KiB .. 64 KiB blocks and the features
//!   `mke2fs` enables by default: extents, 64bit, flex_bg, sparse_super,
//!   dir_index, filetype, huge_file, dir_nlink, extra_isize, metadata_csum
//!   (plus metadata_csum_seed, orphan_file and gdt_csum).
//! * Reading and writing files (extent trees of any depth, leaf / index
//!   splitting and tree growth, sparse files, unwritten extents read as
//!   zeros), creating, removing and renaming files and directories,
//!   truncating, timestamps (atime with relatime semantics, ctime, mtime,
//!   crtime).
//! * Directories: linear and htree (`dir_index`) directories are read; a
//!   modified indexed directory is converted to a valid linear one and its
//!   index flag cleared, as Linux permits.
//! * Every metadata block written carries a correct checksum
//!   (superblock, group descriptors, bitmaps, inodes, extent blocks,
//!   directory blocks).
//! * The jbd2 journal: a dirty journal is replayed on mount (descriptor,
//!   commit and revoke blocks, 32/64-bit tags, checksum v2/v3). Metadata
//!   changes are written as real jbd2 transactions on [`Ext4Fs::flush`]
//!   (ordered mode: file data first, then the journal, then the in-place
//!   checkpoint), so a crash at any point leaves a volume that Linux or
//!   `e2fsck` recovers to the state of the last completed flush.
//! * A write-back block cache; large transfers go straight to the device.
//! * Volumes with incompatible features this library cannot write are
//!   mounted read-only ([`Ext4Fs::read_only_reason`]).
//! * Defensive parsing: corrupt structures yield [`Error::Corrupt`] rather
//!   than panics.
//!
//! The caller is responsible for partition offsets: LBA 0 of the
//! [`BlockDev`] is the start of the volume (the superblock is at byte 1024).
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

mod balloc;
mod bytes;
mod cache;
mod check;
mod crc;
mod dir;
mod extent;
mod fs;
mod inode;
mod journal;
mod mkfs;
mod sb;

pub use check::{CheckOptions, Issue, IssueKind, Report, check_device};
pub use fs::{DEFAULT_CACHE_BLOCKS, Ext4Fs, MountOptions};
pub use mkfs::{FormatOptions, MIN_BYTES, format};

/// Size of a device sector in bytes.
pub const SECTOR_SIZE: usize = 512;

/// Offset of the superblock magic (`0xEF53`, little endian) from the start
/// of the volume; useful for probing.
pub const MAGIC_OFFSET: usize = 1080;

/// Whether the 512-byte sector at byte offset 1024 of a volume (LBA 2)
/// looks like an ext2/3/4 superblock.
pub fn probe(sector2: &[u8]) -> bool {
    sector2.len() >= 64 && sector2[56] == 0x53 && sector2[57] == 0xEF
}

/// A block device addressed in 512-byte sectors.
///
/// Methods take `&self` so that devices can be shared; implementations use
/// interior mutability where needed.
#[allow(clippy::result_unit_err)]
pub trait BlockDev {
    /// Read `buf.len() / 512` sectors starting at `lba`.
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), ()>;
    /// Write `buf.len() / 512` sectors starting at `lba`.
    fn write(&self, lba: u64, buf: &[u8]) -> Result<(), ()>;
    /// Total number of sectors on the device.
    fn sectors(&self) -> u64;
    /// Make previous writes durable (write barrier). The journal relies on
    /// it for ordering; the default does nothing.
    fn flush(&self) -> Result<(), ()> {
        Ok(())
    }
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
    fn flush(&self) -> Result<(), ()> {
        (**self).flush()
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
    fn flush(&self) -> Result<(), ()> {
        (**self).flush()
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
    /// Out of free blocks or inodes, or the file would be too large.
    NoSpace,
    /// The name is not valid (empty, too long, contains `/` or NUL, `.`/`..`)
    /// or the operation would create a directory cycle.
    InvalidName,
    /// On-disk structures are inconsistent (or a checksum is wrong).
    Corrupt,
    /// The volume (or this inode) uses a feature this library does not support.
    Unsupported,
    /// The volume is mounted read-only.
    ReadOnly,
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
            Error::Unsupported => "unsupported feature",
            Error::ReadOnly => "read-only filesystem",
        };
        f.write_str(s)
    }
}

impl core::error::Error for Error {}

/// Handle to a file or directory: its inode number plus the inode's
/// generation, so a handle to a deleted inode does not silently refer to a
/// later file that reuses the number.
///
/// Inode numbers do not change on rename, so a node stays valid until the
/// file is deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Node {
    pub(crate) ino: u32,
    pub(crate) generation: u32,
}

impl Node {
    /// The inode number.
    pub fn ino(&self) -> u32 {
        self.ino
    }

    /// Whether this is the root directory (inode 2).
    pub fn is_root(&self) -> bool {
        self.ino == 2
    }

    /// A stable 64-bit identifier for this node.
    pub fn id(&self) -> u64 {
        (self.generation as u64) << 32 | self.ino as u64
    }

    /// Reconstruct a node from [`Node::id`].
    pub fn from_id(id: u64) -> Node {
        Node { ino: id as u32, generation: (id >> 32) as u32 }
    }
}

/// Owner, group and permission bits (`0o7777` at most) for a new inode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Owner {
    /// Owner id.
    pub uid: u32,
    /// Group id.
    pub gid: u32,
    /// Permission bits (`0o7777` at most).
    pub perm: u16,
}

/// Kind of an inode (from the mode bits).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    /// Regular file.
    File,
    /// Directory.
    Dir,
    /// Symbolic link.
    Symlink,
    /// Device node, FIFO or socket.
    Other,
}

/// Metadata of a file or directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Meta {
    /// Inode number.
    pub ino: u32,
    /// Size in bytes (directories: size of the directory blocks).
    pub size: u64,
    /// File kind.
    pub kind: FileKind,
    /// Whether the node is a directory (`kind == FileKind::Dir`).
    pub is_dir: bool,
    /// Permission and type bits (`st_mode`).
    pub mode: u16,
    /// Owner id.
    pub uid: u32,
    /// Group id.
    pub gid: u32,
    /// Hard link count.
    pub links: u32,
    /// Last modification time, unix seconds.
    pub mtime: i64,
    /// Last status change time, unix seconds.
    pub ctime: i64,
    /// Last access time, unix seconds.
    pub atime: i64,
    /// Creation time (0 if the inode has no room for it).
    pub crtime: i64,
    /// Space used, in bytes.
    pub allocated: u64,
    /// No write permission bit set for anyone, or the volume is read-only.
    pub read_only: bool,
}

/// One entry returned by [`Ext4Fs::readdir`] (`.` and `..` are omitted).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntryInfo {
    /// File name (invalid UTF-8 is replaced).
    pub name: alloc::string::String,
    /// Handle for the entry.
    pub node: Node,
    /// The entry's metadata.
    pub meta: Meta,
}

/// Statistics about the last journal replay done by [`Ext4Fs::mount`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReplayStats {
    /// Committed transactions found in the log.
    pub transactions: u32,
    /// Blocks written back to the file system.
    pub blocks_replayed: u32,
    /// Blocks skipped because a later revoke record covers them.
    pub blocks_revoked: u32,
}
