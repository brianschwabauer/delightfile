//! Earlier versions, from the snapshots the machine keeps
//! (`plans/snapshots/README.md`, N1–N2.1).
//!
//! ## A snapshot is a folder, so it is browsed as one
//!
//! Every snapshot system this program reads leaves the snapshot on disk as an
//! ordinary read-only folder: `/home/.snapshots/8575/snapshot/brian/Work` *is*
//! `~/Work` as it was at 13:00. So going back in time is a navigation, not a
//! new kind of listing: `g S` lists the snapshots that hold this folder and
//! choosing one goes to its copy, where the list, the preview, `Tab`, the
//! filter and search all work because nothing about them changed. The trash
//! needed a virtual listing because its rows are not where they came from; a
//! snapshot's are exactly where they were, under a different root.
//!
//! ## Knowing where it is, from the path alone
//!
//! The tab does not remember that it went into a snapshot. Every time it lands
//! somewhere ([`App::rewatch`] follows every door), the path is read
//! ([`df_core::snapshots::containing`]): a bookmark into
//! `/home/.snapshots/…`, a typed path, a history step and the `g S` card all
//! arrive in the same state. That state is three things:
//!
//! - **the chip** beside the position counter, `As of Today 13:00`, whose
//!   tooltip names the snapshot and says that `r` restores;
//! - **the row notes**: the linemode column says `deleted since` or
//!   `changed since` against the live folder, by name;
//! - **the rules**: every verb that would write is refused out loud with the
//!   archive's list ([`crate::archive::inert_in_archive`] — a snapshot is
//!   read-only for the same reasons, and the list is the same list), `r`
//!   restores, and `←` at the snapshot's root comes back to the live folder.
//!
//! ## Restoring is a paste
//!
//! `r` copies the selection (or the row) into the live folder this snapshot
//! folder is a copy of, through [`App::paste_into`] — the conflict card
//! ("keep both / replace / skip"), the task, the journal record and `u` all
//! come with it, and nothing about a restore is special after the
//! destination has been worked out.

use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use df_core::keymap::Command;
use df_core::ops::paste::{Clipboard, PasteMode};
use df_core::snapshots::{self, Comparison, Coverage, Snapshot};

use super::App;
use crate::chrome;
use crate::finder::{self, Choice, Finder, Kind, Source};

impl App {
    /// Read where the tab has landed: whether it is inside a snapshot, and if
    /// so what its rows say against the live folder. Cheap — the path, one
    /// small file, and two `read_dir`s — and run on every arrival.
    pub(super) fn notice_snapshot(&mut self) {
        self.snapshot_notes.clear();
        let here = if self.tab().virtual_kind().is_some() {
            None
        } else {
            snapshots::containing(&self.cwd())
        };
        if let Some(snapshot) = &here {
            if let Some(live) = snapshot.live_of(&self.cwd()) {
                if let Some(diff) = snapshots::compare(&live, snapshot) {
                    for name in diff.deleted {
                        self.snapshot_notes
                            .insert(name.to_string_lossy().into_owned(), "deleted since".into());
                    }
                    for name in diff.changed {
                        self.snapshot_notes
                            .insert(name.to_string_lossy().into_owned(), "changed since".into());
                    }
                }
            }
        }
        self.snapshot_here = here;
    }

    /// The chip beside the position counter while the list is a snapshot's.
    pub(super) fn snapshot_chip(&self) -> Option<chrome::TrashChip> {
        let snapshot = self.snapshot_here.as_ref()?;
        let when = crate::format::when(snapshot.taken, SystemTime::now());
        let what = if snapshot.label.is_empty() || snapshot.label == "timeline" {
            String::new()
        } else {
            format!(" ({})", snapshot.label)
        };
        Some(chrome::TrashChip {
            label: format!("As of {when}"),
            tip: Some(format!(
                "{} snapshot {}{what}, read-only. r restores into {}.",
                snapshot.source.name(),
                snapshot.id,
                display(&snapshot.live_of(&self.cwd()).unwrap_or_default())
            )),
        })
    }

    /// Why `command` is turned away here, as far as snapshots are concerned.
    pub(super) fn snapshot_refusal(&self, command: Command) -> Option<&'static str> {
        // An archive's folder, a server's, the trash and a search's hits are
        // not folders on this disk for a snapshot to hold.
        if matches!(command, Command::Snapshots | Command::Versions)
            && self.tab().virtual_kind().is_some()
        {
            return Some("Snapshots hold folders on this disk");
        }
        if self.snapshot_here.is_some()
            && command != Command::Rename
            && crate::archive::inert_in_archive(command)
        {
            return Some("Snapshots are read-only — r restores into the folder now");
        }
        None
    }

    /// The live folder the list stands for: itself, or what the snapshot
    /// folder on screen is a copy of.
    fn live_here(&self) -> PathBuf {
        let cwd = self.cwd();
        self.snapshot_here
            .as_ref()
            .and_then(|snapshot| snapshot.live_of(&cwd))
            .unwrap_or(cwd)
    }

    /// The snapshots that hold `live`, or `None` once the toast has said why
    /// there are none.
    fn snapshots_of(&mut self, live: &Path, now: Instant) -> Option<Vec<Snapshot>> {
        match snapshots::covering(live) {
            Coverage::Here(found) => Some(found),
            Coverage::Unreadable(unreadable) => {
                self.toasts.error(unreadable.hint, now);
                None
            }
            Coverage::Nothing => {
                self.toasts.notice(
                    if snapshots::supported() {
                        "No snapshots hold this folder"
                    } else {
                        "Snapshots are not available on this platform yet"
                    },
                    now,
                );
                None
            }
        }
    }

    /// `g S`: the snapshots that hold this folder, newest first, each saying
    /// what differs from now; choosing one goes to its copy of the folder.
    pub(super) fn open_snapshots(&mut self, now: Instant) {
        let live = self.live_here();
        let Some(found) = self.snapshots_of(&live, now) else {
            return;
        };
        let clock = SystemTime::now();
        let mut rows = Vec::with_capacity(found.len() + 1);
        if self.snapshot_here.is_some() {
            rows.push(finder::Row {
                label: "Now".to_string(),
                detail: display(&live),
                kind: Kind::Place,
                choice: Choice::Cd(live.clone()),
            });
        }
        for snapshot in &found {
            let (target, diff) = match snapshot.path_of(&live) {
                Some(copy) if copy.is_dir() => (
                    copy,
                    snapshots::compare(&live, snapshot)
                        .map(|c| describe(&c))
                        .unwrap_or_default(),
                ),
                // The folder did not exist yet: the nearest folder above it
                // that the snapshot does hold.
                copy => (
                    nearest_folder(copy.as_deref(), &snapshot.root),
                    "this folder wasn't there yet".to_string(),
                ),
            };
            let mut detail = diff;
            if !snapshot.label.is_empty() && snapshot.label != "timeline" {
                detail = format!("{detail} · {}", snapshot.label);
            }
            rows.push(finder::Row {
                label: crate::format::when(snapshot.taken, clock),
                detail,
                kind: Kind::Place,
                choice: Choice::Cd(target),
            });
        }
        self.finder = Some(Finder::new(Source::Snapshots, rows));
        self.sync_context();
    }

    /// `g V`: the earlier versions of the file (or folder) under the cursor,
    /// newest first; choosing one shows it in its snapshot, the cursor on it.
    pub(super) fn open_versions(&mut self, now: Instant) {
        let Some(entry) = self.tab().cwd.dir.cursor_entry().cloned() else {
            return;
        };
        let live = self
            .snapshot_here
            .as_ref()
            .and_then(|snapshot| snapshot.live_of(&entry.path))
            .unwrap_or_else(|| entry.path.clone());
        let folder = live
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| live.clone());
        let Some(found) = self.snapshots_of(&folder, now) else {
            return;
        };
        let versions = snapshots::versions_of(&live, &found);
        if versions.is_empty() {
            self.toasts.notice(
                format!("No earlier versions of {} in the snapshots", entry.name),
                now,
            );
            return;
        }
        let clock = SystemTime::now();
        let mut rows = Vec::with_capacity(versions.len() + 1);
        if live.exists() {
            let meta = std::fs::symlink_metadata(&live).ok();
            rows.push(finder::Row {
                label: "Now".to_string(),
                detail: facts(
                    meta.as_ref().is_some_and(std::fs::Metadata::is_dir),
                    meta.as_ref().map_or(0, std::fs::Metadata::len),
                    meta.and_then(|m| m.modified().ok()),
                ),
                kind: Kind::Place,
                choice: Choice::Reveal(live.clone()),
            });
        }
        for version in versions {
            let mut detail = facts(version.dir, version.size, version.modified);
            let label = &version.snapshot.label;
            if !label.is_empty() && label != "timeline" {
                detail = format!("{detail} · {label}");
            }
            rows.push(finder::Row {
                label: crate::format::when(version.snapshot.taken, clock),
                detail,
                kind: Kind::Place,
                choice: Choice::Reveal(version.path),
            });
        }
        self.finder = Some(Finder::new(Source::Versions, rows));
        self.sync_context();
    }

    /// `r` in a snapshot: copy the selection, or the row, back into the live
    /// folder through the paste machinery.
    pub(super) fn snapshot_restore(&mut self, now: Instant) {
        let Some(snapshot) = self.snapshot_here.clone() else {
            return;
        };
        let Some(dest) = snapshot.live_of(&self.cwd()) else {
            return;
        };
        let paths = self.targets();
        if paths.is_empty() {
            return;
        }
        // A folder that is gone now has to come back as a folder, from the
        // level above, where it is a row; a paste into a missing folder would
        // fail half-way through with nothing to undo.
        if !dest.is_dir() {
            self.toasts.notice(
                format!(
                    "{} is gone now — restore it from the folder above",
                    display(&dest)
                ),
                now,
            );
            return;
        }
        let clipboard = Clipboard {
            mode: PasteMode::Copy,
            paths,
        };
        self.paste_into(&clipboard, dest, false, now);
    }

    /// `←` at a snapshot's root: back to the live folder it is a copy of,
    /// rather than up into the folder that keeps the snapshots. Answers
    /// whether it took the key.
    pub(super) fn snapshot_leave(&mut self, now: Instant) -> bool {
        let Some(snapshot) = &self.snapshot_here else {
            return false;
        };
        if self.cwd() != snapshot.root {
            return false;
        }
        let live = snapshot.live_root.clone();
        self.navigate(live, now);
        true
    }
}

/// "3 deleted · 1 changed · 2 new", or "same as now".
fn describe(diff: &Comparison) -> String {
    if diff.same() {
        return "same as now".to_string();
    }
    let mut parts = Vec::new();
    if !diff.deleted.is_empty() {
        parts.push(format!("{} deleted", diff.deleted.len()));
    }
    if !diff.changed.is_empty() {
        parts.push(format!("{} changed", diff.changed.len()));
    }
    if !diff.added.is_empty() {
        parts.push(format!("{} new", diff.added.len()));
    }
    parts.join(" · ")
}

/// A version's size and time, or that it is a folder.
fn facts(dir: bool, size: u64, modified: Option<SystemTime>) -> String {
    if dir {
        format!("folder · modified {}", crate::format::long_stamp(modified))
    } else {
        format!(
            "{} · modified {}",
            crate::format::human_size(size),
            crate::format::long_stamp(modified)
        )
    }
}

/// The nearest folder at or above `copy` that exists, stopping at `root`.
fn nearest_folder(copy: Option<&Path>, root: &Path) -> PathBuf {
    let mut at = copy
        .map(Path::to_path_buf)
        .unwrap_or_else(|| root.to_path_buf());
    while !at.is_dir() && at != root {
        match at.parent() {
            Some(parent) if parent.starts_with(root) => at = parent.to_path_buf(),
            _ => return root.to_path_buf(),
        }
    }
    at
}

/// A path as the toast and tooltip say it: `~` for home.
fn display(path: &Path) -> String {
    match df_core::platform::dirs::home().and_then(|home| {
        path.strip_prefix(&home)
            .ok()
            .map(|rel| Path::new("~").join(rel))
    }) {
        Some(tilde) => tilde.display().to_string(),
        None => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use df_core::snapshots::{Snapshot, Source as SnapSource};
    use std::ffi::OsString;
    use std::time::Duration;

    #[test]
    fn a_comparison_reads_as_counts() {
        let diff = Comparison {
            deleted: vec![OsString::from("a"), OsString::from("b")],
            changed: vec![OsString::from("c")],
            added: vec![],
        };
        assert_eq!(describe(&diff), "2 deleted · 1 changed");
        assert_eq!(describe(&Comparison::default()), "same as now");
    }

    #[test]
    fn a_folder_not_held_yet_falls_back_to_one_that_is() {
        let tree = df_core::test_support::TempTree::new("snapshots-nearest");
        let root = tree.dir("snap");
        tree.dir("snap/home/brian");
        let wanted = root.join("home/brian/Work/new");
        assert_eq!(
            nearest_folder(Some(&wanted), &root),
            root.join("home/brian")
        );
        assert_eq!(nearest_folder(None, &root), root);
        let _ = Snapshot {
            source: SnapSource::Snapper,
            taken: SystemTime::UNIX_EPOCH + Duration::from_secs(1),
            label: String::new(),
            id: "1".into(),
            root,
            live_root: PathBuf::from("/"),
        };
    }
}
