//! Error codes: the kernel's `errno` values (libs/abi `err`).

use crate::fmt;
use crate::io::ErrorKind;
use crate::sys::pal::abi::err;

pub fn errno() -> i32 {
    0
}

pub fn is_interrupted(code: i32) -> bool {
    code as isize == err::EINTR
}

pub fn decode_error_kind(code: i32) -> ErrorKind {
    match code as isize {
        err::ENOENT => ErrorKind::NotFound,
        err::EACCES | err::EPERM => ErrorKind::PermissionDenied,
        err::EEXIST => ErrorKind::AlreadyExists,
        err::EINVAL => ErrorKind::InvalidInput,
        err::EINTR => ErrorKind::Interrupted,
        err::ENOTDIR => ErrorKind::NotADirectory,
        err::EISDIR => ErrorKind::IsADirectory,
        err::ENOTEMPTY => ErrorKind::DirectoryNotEmpty,
        err::ENOSPC => ErrorKind::StorageFull,
        err::EROFS => ErrorKind::ReadOnlyFilesystem,
        err::EPIPE => ErrorKind::BrokenPipe,
        err::EAGAIN => ErrorKind::WouldBlock,
        err::ENOMEM => ErrorKind::OutOfMemory,
        err::ENOSYS => ErrorKind::Unsupported,
        err::ETIMEDOUT => ErrorKind::TimedOut,
        err::ECONNREFUSED => ErrorKind::ConnectionRefused,
        err::EHOSTUNREACH => ErrorKind::HostUnreachable,
        err::ENOTCONN => ErrorKind::NotConnected,
        err::EADDRINUSE => ErrorKind::AddrInUse,
        err::ENETDOWN => ErrorKind::NetworkDown,
        err::ENAMETOOLONG => ErrorKind::InvalidFilename,
        err::EBUSY => ErrorKind::ResourceBusy,
        err::EXDEV => ErrorKind::CrossesDevices,
        err::ESPIPE => ErrorKind::NotSeekable,
        err::ELOOP => ErrorKind::FilesystemLoop,
        err::E2BIG => ErrorKind::ArgumentListTooLong,
        _ => ErrorKind::Uncategorized,
    }
}

pub fn format_error(errno: i32, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(err::name(-(errno as isize)))
}
