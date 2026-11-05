//! No snapshots yet: stands in on macOS until Time Machine is read (N3.1) and
//! on Windows until File History is (N3.2), `plans/snapshots/README.md`.

use std::path::Path;

use crate::snapshots::Found;

/// This target does not look for snapshots yet.
pub const SUPPORTED: bool = false;

/// Nothing found: there is no backend here to look with.
pub fn find(_folder: &Path) -> Found {
    Found::default()
}
