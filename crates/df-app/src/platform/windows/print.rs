//! Whether this platform prints: not yet, so `builtin:print` is not in this
//! platform's opener table and `Command::Print` says so.
//!
//! Linux prints through CUPS's command-line tools ([`crate::cups`]). macOS
//! has the same tools and could take the same path; Windows needs its own.
//! Both are a later round.

/// Whether this platform can print at all: not yet.
pub const SUPPORTED: bool = false;
