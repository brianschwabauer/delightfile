//! The file primitives Linux and macOS answer with a syscall of their own,
//! answered with "no": stands in on Windows (macOS has its own,
//! `platform/macos/fs.rs`).
//!
//! - [`reflink`] and [`clone_before_open`]: `false`, so every copy takes the
//!   chunked path.
//! - [`copy_range`]: `Unsupported`, for the same reason.
//! - [`forget_cached`]: nothing. A verify then reads through the cache, which
//!   still catches everything but a lying medium.
//! - [`is_remote`] / [`magic_of`]: `false` / `None`, so automatic folder sizes
//!   walk a network mount as they would a disk until W4.x answers it.

use std::fs::File;
use std::path::Path;

/// Never: no reflink on this platform (yet).
pub fn reflink(_reader: &File, _writer: &File) -> bool {
    false
}

/// Never: no in-kernel copy on this platform (yet), so every copy reads and
/// writes.
pub fn copy_range(_reader: &File, _writer: &File, _len: usize) -> std::io::Result<usize> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// Every [`copy_range`] failure here is the one that means "the long way".
pub fn copy_range_unsupported(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::Unsupported
}

/// Never: no clone copy on this platform (yet).
pub fn clone_before_open(_reader: &File, _dst: &Path) -> std::io::Result<bool> {
    Ok(false)
}

/// Nothing to ask the kernel for here.
pub fn forget_cached(_file: &File, _path: &Path) {}

/// Not known, so not remote.
pub fn is_remote(_path: &Path) -> bool {
    false
}

/// No `statfs` magic on this platform.
pub fn magic_of(_path: &Path) -> Option<i64> {
    None
}
