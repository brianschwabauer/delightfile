//! Archives as directories (PLAN §7.3): `A`'s question, entering an archive
//! as a folder, extracting from it, and its preview.
//!
//! A child of `app` for the reason the other surfaces' glue is: it needs the
//! private fields.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use df_core::ops::Outcome;
use df_core::tasks::{FnJob, Lane, TaskCtx, TaskId};

use super::{extract_focus, plural, App, ArchiveIntent, PendingArchive};
use crate::archive::ExtractMode;

impl App {
    /// Read an archive off the event loop, and then browse or unpack it.
    ///
    /// A job rather than an inline call because listing is a read of the whole
    /// file: a 400 MB `.tar.zst` is streamed through `zstd` and parsed block by
    /// block, and doing that between two frames is `→` freezing the window.
    pub(super) fn ask_archive(&mut self, path: PathBuf, intent: ArchiveIntent) {
        // One list pane, so one request: opening a second archive while the
        // first is still being read cancels it, because only the last thing
        // asked for can land.
        if let Some(pending) = self.archive_job.take() {
            self.engine.cancel(pending.id);
        }
        let slot: Arc<std::sync::Mutex<Option<std::result::Result<_, String>>>> =
            Arc::new(std::sync::Mutex::new(None));
        let job_slot = Arc::clone(&slot);
        let job_path = path.clone();
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let job = FnJob::new(format!("Read {name}"), Lane::Micro, move |_ctx| {
            let result = df_core::archive::list(&job_path).map_err(|e| e.to_string());
            match job_slot.lock() {
                Ok(mut guard) => *guard = Some(result),
                Err(poisoned) => *poisoned.into_inner() = Some(result),
            }
            Ok(())
        });
        let id = self.engine.spawn(job);
        self.archive_job = Some(PendingArchive {
            id,
            path,
            intent,
            slot,
        });
    }

    /// Has the listing landed? Called once a frame, and a hash-free early
    /// return when nothing is in flight (PLAN §1).
    pub(super) fn poll_archive(&mut self, now: Instant) -> bool {
        let Some(pending) = self.archive_job.as_ref() else {
            return false;
        };
        let landed = match pending.slot.lock() {
            Ok(mut guard) => guard.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        };
        let Some(result) = landed else {
            return false;
        };
        let Some(pending) = self.archive_job.take() else {
            return false;
        };
        let tree = match result {
            Ok(tree) => Arc::new(tree),
            Err(message) => {
                self.toasts.error(message, now);
                return true;
            }
        };
        match pending.intent {
            ArchiveIntent::Browse => self.enter_archive(pending.path, tree, now),
            ArchiveIntent::ExtractHere | ArchiveIntent::ExtractSubfolder => {
                let into = pending
                    .path
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| self.cwd());
                let dest = self.extract_dest(
                    &pending.path,
                    into.clone(),
                    pending.intent == ArchiveIntent::ExtractSubfolder,
                    now,
                );
                if let Some(dest) = dest {
                    self.spawn_extract(&tree, &[], dest, &into, now);
                }
            }
        }
        true
    }

    /// Put the tab inside the archive.
    pub(super) fn enter_archive(
        &mut self,
        path: PathBuf,
        tree: Arc<df_core::archive::ArchiveTree>,
        now: Instant,
    ) {
        // Everything worth warning about, in one notice rather than three: the
        // listing is about to appear and a stack of toasts over it would be
        // read as an error (PLAN §5's one-at-a-time rule).
        let mut warnings: Vec<String> = Vec::new();
        if tree.truncated() {
            warnings.push("the listing was cut short".to_string());
        }
        if tree.unsafe_count() > 0 {
            warnings.push(format!(
                "{} cannot be extracted safely",
                plural(tree.unsafe_count(), "entry", "entries")
            ));
        }
        if tree.has_encrypted() {
            warnings.push("some entries are encrypted".to_string());
        }

        let browse = crate::archive::Browse { path, tree };
        let (mgr, sort) = (self.mgr.clone(), self.sort());
        self.tabs
            .active_mut()
            .open_archive(browse, &mgr, sort, &self.scanner, now);
        // Leaving is leaving, even into an archive: a visual run is anchored to
        // a row in a listing that is no longer on screen.
        self.visual = None;
        self.rewatch();
        self.archive_preview = None;
        if !warnings.is_empty() {
            self.toasts.notice(warnings.join("; "), now);
        }
    }

    /// `e` / `E`, and the context menu's extract rows: the targets — the
    /// selection, or the row under the cursor.
    pub(super) fn extract(&mut self, mode: ExtractMode, now: Instant) {
        let targets = self.targets();
        self.extract_paths(mode, targets, now);
    }

    /// Extract `paths` — the one door `e`, `E`, the context menu and the three
    /// `builtin:extract…` openers all come through.
    ///
    /// Inside an archive the tree is already in hand and the subject is the
    /// selection within it. Outside, the paths are folded into archives and
    /// multi-part sets ([`crate::archive::units`]), and each takes the road it
    /// can:
    ///
    /// - **One archive the reader lists** goes the way it always has: listed
    ///   first, planned, and its plan is what the cursor lands on.
    /// - **Anything else** — 7z, rar, a set, or several at once — is a
    ///   [`df_core::archive::Unpack`] on the pool, whose outcome says what it
    ///   made. "Extract to folder" is one job per archive, each into its own
    ///   folder; "Extract here" and "Extract all into one folder" are one job
    ///   for all of them, in listing order, so which file wins a collision is
    ///   the listing's order and not a race.
    pub(super) fn extract_paths(&mut self, mode: ExtractMode, paths: Vec<PathBuf>, now: Instant) {
        if self.tab().archive.is_some() {
            self.extract_selection(mode != ExtractMode::Here, now);
            return;
        }
        if paths.is_empty() {
            self.toasts.notice("Nothing here to extract", now);
            return;
        }
        let folded = self.archive_units(&paths);
        let units = folded.units;
        if units.is_empty() {
            let message = match folded.orphans.first() {
                Some(name) => {
                    format!(
                        "{name} is one part of a multi-part archive whose first part is not here"
                    )
                }
                None => "Not an archive".to_string(),
            };
            self.toasts.notice(message, now);
            return;
        }
        // Settled before anything is made, so a missing 7-Zip is one toast
        // rather than a folder that appears and a job that fails in it.
        let extractor = units
            .iter()
            .any(|unit| !unit.listable)
            .then(df_core::archive::external_extractor)
            .flatten();
        let unreadable = units.iter().find(|unit| {
            !unit.listable
                && !extractor
                    .as_ref()
                    .is_some_and(|e| unit.volumes.is_none() || e.reads_volumes())
        });
        if let Some(unit) = unreadable {
            self.toasts.error(
                format!("Install 7-Zip to extract {}", unit.whole().format_label()),
                now,
            );
            return;
        }

        let into = units[0]
            .head
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.cwd());
        // "All into one folder" of one archive is its own folder.
        let mode = if units.len() == 1 && mode == ExtractMode::Merged {
            ExtractMode::Folder
        } else {
            mode
        };
        match (mode, units.as_slice()) {
            (ExtractMode::Folder | ExtractMode::Here, [unit]) if unit.listable => {
                let intent = if mode == ExtractMode::Here {
                    ArchiveIntent::ExtractHere
                } else {
                    ArchiveIntent::ExtractSubfolder
                };
                self.ask_archive(unit.head.clone(), intent);
            }
            (ExtractMode::Folder, _) => {
                let mut jobs = Vec::new();
                for unit in &units {
                    let parent = unit
                        .head
                        .parent()
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| into.clone());
                    let Some(folder) = self.extract_dest(&unit.head, parent.clone(), true, now)
                    else {
                        continue;
                    };
                    let job = df_core::archive::Unpack {
                        items: vec![unit.whole()],
                        dest: folder,
                        overwrite: false,
                        fresh: true,
                    };
                    jobs.push((job, parent));
                }
                // Every job lands on every folder, the first taking the
                // cursor — but only once, when the last of them is done.
                let folders: Vec<PathBuf> = jobs.iter().map(|(job, _)| job.dest.clone()).collect();
                let ids: Vec<TaskId> = jobs
                    .into_iter()
                    .map(|(job, parent)| {
                        self.spawn_unpack(job, extractor.clone(), &parent, folders.clone())
                    })
                    .collect();
                if let (Some(first), true) = (ids.first().copied(), ids.len() > 1) {
                    // Nothing can have finished yet: task events are handled
                    // on this thread, after this returns.
                    for op in self.ops.iter_mut().filter(|op| ids.contains(&op.id)) {
                        op.group = Some(first);
                    }
                }
            }
            (ExtractMode::Here, _) => {
                let job = df_core::archive::Unpack {
                    items: units.iter().map(crate::archive::Unit::whole).collect(),
                    dest: into.clone(),
                    // One archive keeps the never-overwrite rule; several
                    // spilled into one place are a merge, last one wins.
                    overwrite: units.len() > 1,
                    fresh: false,
                };
                self.spawn_unpack(job, extractor, &into, Vec::new());
            }
            (ExtractMode::Merged, _) => {
                let names: Vec<String> = units
                    .iter()
                    .filter_map(|unit| unit.head.file_name())
                    .map(|name| name.to_string_lossy().into_owned())
                    .collect();
                let name = df_core::archive::merged_folder_name(&names);
                let Some(folder) = self.make_folder(&into, &name, now) else {
                    return;
                };
                let job = df_core::archive::Unpack {
                    items: units.iter().map(crate::archive::Unit::whole).collect(),
                    dest: folder.clone(),
                    overwrite: true,
                    fresh: true,
                };
                self.spawn_unpack(job, extractor, &into, vec![folder]);
            }
        }
    }

    /// The archives among `paths`, each multi-part set folded into one, in
    /// the order the listing shows them.
    ///
    /// The pieces of a set are found by looking at the whole directory, not
    /// only at the paths: the directory on screen is already in memory, and
    /// any other one (a path handed over from elsewhere) is read once.
    pub(super) fn archive_units(&self, paths: &[PathBuf]) -> crate::archive::Units {
        let cwd = self.cwd();
        let dir = &self.tab().cwd.dir;
        let here: HashMap<&str, &df_core::fs::Entry> = dir
            .entries()
            .iter()
            .map(|entry| (entry.name.as_str(), entry))
            .collect();
        let mut out = crate::archive::Units::default();
        let mut parents: Vec<PathBuf> = paths
            .iter()
            .filter_map(|path| path.parent().map(Path::to_path_buf))
            .collect();
        parents.sort();
        parents.dedup();
        for parent in parents {
            let in_view = parent == cwd;
            let listing: Vec<String> = if in_view {
                here.keys().map(|name| (*name).to_string()).collect()
            } else {
                std::fs::read_dir(&parent)
                    .map(|entries| {
                        entries
                            .filter_map(|e| e.ok())
                            .map(|e| e.file_name().to_string_lossy().into_owned())
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let candidates: Vec<crate::archive::Candidate> = paths
                .iter()
                .filter(|path| path.parent() == Some(parent.as_path()))
                .filter_map(|path| {
                    let name = path.file_name()?.to_string_lossy().into_owned();
                    let read;
                    let entry = match here.get(name.as_str()).filter(|_| in_view) {
                        Some(entry) => *entry,
                        None => {
                            read = df_core::fs::Entry::read(path.clone()).ok()?;
                            &read
                        }
                    };
                    Some(crate::archive::Candidate {
                        path: path.clone(),
                        is_dir: entry.is_dir(),
                        listable: crate::archive::looks_like_archive(entry),
                        archive: crate::archive::extractable(entry),
                    })
                })
                .collect();
            let folded = crate::archive::units(&candidates, &listing);
            out.units.extend(folded.units);
            out.orphans.extend(folded.orphans);
        }
        // The listing's order, which is the order a merge writes in — so the
        // archive lower in the list is the one whose file survives.
        let position = |unit: &crate::archive::Unit| {
            unit.head
                .file_name()
                .and_then(|name| dir.position_of(&name.to_string_lossy()))
                .unwrap_or(usize::MAX)
        };
        out.units.sort_by_key(position);
        out
    }

    /// Whether the row called `name` in this listing is a piece of a
    /// multi-part set.
    pub(super) fn in_volume_set(&self, name: &str) -> bool {
        if df_core::archive::volume_of(name).is_none() {
            return false;
        }
        let listing: Vec<String> = self
            .tab()
            .cwd
            .dir
            .entries()
            .iter()
            .map(|entry| entry.name.clone())
            .collect();
        df_core::archive::volume_sets(&listing)
            .iter()
            .any(|set| set.contains(name))
    }

    /// Queue a whole-archive extraction and remember what it is for.
    ///
    /// `into` is the directory it was started from, re-read when it lands;
    /// `focus` the rows it will make there, when those are known now (the
    /// folders it extracts into). Empty `focus` means the outcome says.
    pub(super) fn spawn_unpack(
        &mut self,
        job: df_core::archive::Unpack,
        extractor: Option<df_core::archive::Extractor>,
        into: &Path,
        focus: Vec<PathBuf>,
    ) -> TaskId {
        let slot: Outcome = Arc::new(std::sync::Mutex::new(None));
        let sink = Arc::clone(&slot);
        let mut dirs = vec![into.to_path_buf(), job.dest.clone()];
        dirs.dedup();
        let name = job.name();
        let run = FnJob::new(name, Lane::Macro, move |ctx: &TaskCtx| {
            let outcome = job.run(extractor.as_ref(), ctx);
            match sink.lock() {
                Ok(mut guard) => *guard = Some(outcome),
                Err(poisoned) => *poisoned.into_inner() = Some(outcome),
            }
            Ok(())
        });
        let id = self.engine.spawn(run);
        self.track_focus(id, slot, dirs, focus);
        id
    }

    /// Extract what is selected inside the archive being browsed.
    ///
    /// The subject, in order: the rows marked with `Space`; failing that the row
    /// under the cursor; failing that the whole archive. The same ladder every
    /// other operation in the program uses for "what am I acting on", so `Enter`
    /// inside an archive needs no explanation to somebody who has used `d`.
    pub(super) fn extract_selection(&mut self, subfolder: bool, now: Instant) {
        let Some(browse) = &self.tab().archive else {
            return;
        };
        let tree = Arc::clone(&browse.tree);
        let archive = browse.path.clone();
        let into = browse.real();
        let dir = &self.tab().cwd.dir;
        let mut selection: Vec<String> = dir
            .selected_paths()
            .iter()
            .filter_map(|path| browse.inner(path))
            .collect();
        if selection.is_empty() {
            if let Some(inner) = dir.cursor_entry().and_then(|e| browse.inner(&e.path)) {
                selection.push(inner);
            }
        }
        // An empty selection means the whole archive to `plan_extract`, which
        // is exactly right at the root of an empty listing.
        let Some(dest) = self.extract_dest(&archive, into.clone(), subfolder, now) else {
            return;
        };
        let borrowed: Vec<&str> = selection.iter().map(String::as_str).collect();
        self.spawn_extract(&tree, &borrowed, dest, &into, now);
    }

    /// Where an extraction lands: the directory itself, or a fresh folder named
    /// after the archive.
    pub(super) fn extract_dest(
        &mut self,
        archive: &Path,
        into: PathBuf,
        subfolder: bool,
        now: Instant,
    ) -> Option<PathBuf> {
        if !subfolder {
            return Some(into);
        }
        let name = crate::archive::subfolder_name(archive);
        self.make_folder(&into, &name, now)
    }

    /// Make a fresh folder called `name` in `into` for an extraction to fill.
    ///
    /// Claimed through the same `name_1` ladder a paste uses, so "Extract to
    /// folder" twice gives `src` and `src_1` rather than merging the second one
    /// into the first. A failure is toasted here and is `None`.
    pub(super) fn make_folder(&mut self, into: &Path, name: &str, now: Instant) -> Option<PathBuf> {
        match df_core::ops::paste::unique_name(into, std::ffi::OsStr::new(name), &[]) {
            Ok(dest) => match std::fs::create_dir_all(&dest) {
                Ok(()) => Some(dest),
                Err(e) => {
                    self.toasts
                        .error(df_core::DfError::io(&dest, e).to_string(), now);
                    None
                }
            },
            Err(e) => {
                self.toasts.error(e.to_string(), now);
                None
            }
        }
    }

    /// Plan and queue the extraction.
    ///
    /// `into` is the directory the archive sits in — the listing the result
    /// appears in, whether that is its top level spilled straight into it or
    /// the one fresh subfolder `dest` is.
    pub(super) fn spawn_extract(
        &mut self,
        tree: &df_core::archive::ArchiveTree,
        selection: &[&str],
        dest: PathBuf,
        into: &Path,
        now: Instant,
    ) {
        let plan = df_core::archive::plan_extract(tree, selection, &dest);
        if plan.is_empty() {
            // Two different nothings, and they must not read alike: an empty
            // selection, and a selection every entry of which was refused.
            let message = if plan.skipped.is_empty() {
                "Nothing to extract".to_string()
            } else {
                format!(
                    "Nothing extractable — {} refused",
                    plural(plan.skipped.len(), "entry was", "entries were")
                )
            };
            self.toasts.notice(message, now);
            return;
        }
        let focus = extract_focus(plan.items.iter().map(|item| item.dest.as_path()), into);
        let job = df_core::ops::ExtractJob::new(plan);
        let slot = job.outcome();
        let id = self.engine.spawn(job);
        self.track_focus(id, slot, vec![dest], focus);
    }

    /// The preview card's body: the entry under the cursor, decompressed once.
    ///
    /// One slot, keyed by the entry it holds, so a settled cursor costs nothing
    /// and a held `↓` costs one read per row it stops on rather than one per
    /// frame (PLAN §1).
    pub(super) fn sync_archive_preview(&mut self) -> bool {
        // A folded preview has no card to put a body under: what was being
        // read for it is retired, and nothing more is asked for until it
        // opens again — at which point the slot is empty and this asks anew.
        if !self.preview_open() {
            let had = self.archive_preview.take().is_some();
            if had {
                self.bodies.cancel(crate::preview::body::Which::Entry);
            }
            return had;
        }
        let Some(browse) = &self.tab().archive else {
            let had = self.archive_preview.is_some();
            self.archive_preview = None;
            return had;
        };
        let archive = browse.path.clone();
        let Some(inner) = self
            .tab()
            .cwd
            .dir
            .cursor_entry()
            .and_then(|entry| browse.inner(&entry.path))
        else {
            let had = self.archive_preview.is_some();
            self.archive_preview = None;
            return had;
        };
        if self
            .archive_preview
            .as_ref()
            .is_some_and(|(a, i, _)| *a == archive && *i == inner)
        {
            return false;
        }
        let wanted = browse
            .tree
            .get(&inner)
            .is_some_and(crate::archive::previewable);
        // The read itself is a container re-scan and up to a mebibyte of
        // inflate, so it is a worker's (`preview::body`). The card goes up now
        // with the entry's facts; the body lands under them a frame or two
        // later, which is what a card whose subject is inside an archive
        // already does for its listing.
        if wanted {
            self.bodies.request(crate::preview::body::Job::Entry {
                archive: archive.clone(),
                inner: inner.clone(),
                limit: crate::archive::PREVIEW_LIMIT,
            });
        } else {
            self.bodies.cancel(crate::preview::body::Which::Entry);
        }
        self.archive_preview = Some((archive, inner, None));
        true
    }
}
