//! "What's big" mode and the folder-size column (PLAN §7.3): the du
//! scanner's walks and what their answers fill in.
//!
//! A child of `app` for the reason the other surfaces' glue is: it needs the
//! private fields.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use df_core::config::{LineMode, SortBy};
use df_core::fs::SortOptions;

use super::{plural, scannable, App, FOLDER_RESORT};

impl App {
    /// The recursive-size walker, started the first time it is asked for.
    ///
    /// The cache's lifetime is set here, once, because that is the one place
    /// the scanner is built: the config is read at startup and there is nothing
    /// that changes `[mgr] folder_size_ttl` while the program runs.
    pub(super) fn du(&mut self) -> &df_core::du::DuScanner {
        let waker = self.waker.named("du");
        let ttl = Duration::from_secs(self.mgr.folder_size_ttl);
        self.du.get_or_insert_with(|| {
            let du = df_core::du::DuScanner::start(Arc::new(move || waker.wake()));
            du.set_ttl(ttl);
            du
        })
    }

    // ── Folder sizes (PLAN §7.3) ────────────────────────────────────────────

    /// Whether the directory on screen is one a recursive walk may touch.
    ///
    /// Three conditions, and each one is a way of asking "would this walk be
    /// work nobody asked for": the feature is on, the listing is a real
    /// directory on this machine rather than an archive/sftp/trash view, and
    /// the size column is the one being shown. The last is not an optimisation
    /// — a walk whose answer has nowhere to go is pure heat.
    pub(super) fn folder_sizes_wanted(&self) -> bool {
        self.mgr.folder_sizes
            && self.mgr.linemode == LineMode::Size
            && self.tab().virtual_kind().is_none()
            && scannable(&self.cwd())
    }

    /// Whether a walk may be *started* this frame.
    ///
    /// Not while the listing itself is still arriving. The walker is two
    /// threads and a queue, and starting them during the cold-start path would
    /// spend PLAN §6's first-frame budget on a number the user cannot see yet —
    /// there are no rows to put it in.
    ///
    /// Deliberately **not** part of [`App::folder_sizes_wanted`]. It was, and
    /// that made every rescan of the directory on screen tear the numbers down:
    /// [`App::rescan`] marks the sizes stale and calls `begin_scan`, which puts
    /// the pane back into `Loading` — so the next frame read "not wanted",
    /// cleared [`crate::folders::Folders`] outright, and the walk that
    /// [`crate::folders::RESTALE_QUIET`] exists to debounce started again from
    /// nothing the moment the scan landed. The debounce never once ran. Now the
    /// two questions are asked separately: *wanted* decides whether the state
    /// lives at all, *ready* decides whether a walk starts now, and a rescan of
    /// the same directory is only the second one saying "not yet".
    pub(super) fn folder_sizes_ready(&self) -> bool {
        self.tab().cwd.dir.state() != df_core::fs::LoadState::Loading
    }

    /// Keep the folder-size walk pointed at the directory on screen, and take
    /// whatever it has said. Returns whether anything on screen moved.
    ///
    /// Driven from the frame rather than from every navigation path on purpose:
    /// "which directory is on screen" has a dozen doors into it — a bookmark, a
    /// breadcrumb, a tab switch, an undo that moved you — and one comparison
    /// per frame is cheaper than remembering to call something from all of
    /// them.
    pub(super) fn poll_folders(&mut self, now: Instant) -> bool {
        use crate::folders::Step;

        // The "what's big" mode owns the walker while it is on. Checked before
        // anything is requested, not after: `DuScanner::request` cancels any
        // walk of the same root, so starting one here would quietly kill the
        // drill-down the user is watching. Leaving the mode clears this state,
        // and the next frame starts again from the cache the mode just filled.
        //
        // Ahead of the teardown as well as ahead of the request: the mode has
        // taken the walk over, and the numbers it is filling in are the ones
        // this pane will read when the mode ends.
        if self.usage.is_some() {
            return false;
        }

        let cwd = self.cwd();
        let tab = self.tabs.active_index();
        // The five facts, and then one function that decides from them. See
        // [`crate::folders::step`] for why the decision lives there and not in
        // a chain of `else if`s here: it is the part that was wrong, and it is
        // the part a test can reach.
        let step = crate::folders::step(
            self.folder_sizes_wanted(),
            self.folder_sizes_ready(),
            self.folders.token().is_some() || !self.folders.is_empty(),
            self.folders.is_about(&cwd, tab),
            self.folders.due(now),
        );
        let mut changed = false;
        match step {
            Step::Idle | Step::Keep => {}
            Step::Stop => {
                self.stop_folder_sizes();
                changed = true;
            }
            Step::Begin => changed = self.begin_folder_sizes(cwd.clone(), now),
            Step::Rewalk => {
                // The directory has been quiet since the last watcher event, so
                // the numbers on screen can be corrected. The cache is
                // forgotten *here* — once per quiet period rather than once per
                // event — because its freshness check cannot see a file written
                // three levels down.
                //
                // Through the same network-mount refusal `begin_folder_sizes`
                // makes: a re-walk is a walk, and a directory that has had an
                // NFS mount appear under it since the first one must not be
                // walked just because the first walk was allowed.
                if df_core::du::on_device(&cwd, &self.gvfs) || df_core::du::is_remote(&cwd) {
                    log::debug!(
                        "folder sizes: {} became a network mount; not re-walking",
                        cwd.display()
                    );
                    self.stop_folder_sizes();
                    self.folders.decline(cwd.clone(), tab);
                    return true;
                }
                if let Some(du) = &self.du {
                    du.forget(&cwd);
                }
                // Still allowed to reuse the subtrees below it: the watcher
                // that marked this stale watches *this* directory, so what
                // changed is a name at this level, and re-counting every
                // subtree to find out that one of them is new is the work this
                // whole file exists to avoid.
                let options = df_core::du::DuOptions::at_depth(1)
                    .counting_children()
                    .reusing_cache();
                let token = self.du().request_with(cwd.clone(), options);
                self.folders.restart(token);
                changed = true;
            }
        }
        // Nothing more to do when there is no walk and nothing held — and
        // nothing to drain either, because the channel belongs to the scanner
        // and the scanner has not been started.
        if matches!(step, Step::Idle) {
            return changed;
        }
        // Drained unconditionally, even with no walk of our own in flight: the
        // channel is shared with every other `request`, and a frame that
        // returned without emptying it would leave the messages of a cancelled
        // walk sitting in front of the ones this pane is waiting for.
        //
        // Through [`App::drain_du`], the door the trash's weight is read at
        // too: a channel with three readers loses one's answers to whichever
        // other drains it first.
        if self.du.is_none() {
            return changed;
        }
        let messages = self.drain_du();
        let token = self.folders.token();
        for message in messages {
            if Some(message.token()) != token {
                continue;
            }
            match message {
                df_core::du::DuMessage::Counts { counts, .. } => {
                    changed |= self.folders.apply_counts(&counts);
                }
                df_core::du::DuMessage::Progress { updates, .. } => {
                    changed |= self.folders.apply(&updates);
                }
                df_core::du::DuMessage::Done { .. } => {
                    self.folders.finish();
                    changed = true;
                }
                // Silent. A directory that could not be walked is one whose
                // rows keep their em dash; a toast for it would fire every time
                // you passed a folder you cannot read, which is a complaint
                // about a thing you did not ask for.
                df_core::du::DuMessage::Failed { root, error, .. } => {
                    log::debug!("folder sizes for {}: {error}", root.display());
                    self.folders.finish();
                    changed = true;
                }
                df_core::du::DuMessage::Started { .. } => {}
            }
        }
        if changed {
            self.apply_folder_sizes(now);
        }
        changed
    }

    /// Point the walk at `dir`, seeding whatever the cache already knows — and
    /// not walking at all when what it knows is recent enough.
    ///
    /// Three outcomes, in the order they are cheap:
    ///
    /// 1. **The cache has a recent answer and the directory still looks the
    ///    same.** The numbers go up settled and no walk is started. This is the
    ///    round trip — into a folder, back out to its parent, back in — that
    ///    used to cost a full re-walk each way.
    /// 2. **The cache has something older or the directory has changed.** The
    ///    numbers still go up, wearing their `~`, and a walk runs behind them.
    /// 3. **Nothing is remembered.** The walk, and the cheap `12 items` pass in
    ///    front of it.
    ///
    /// In cases 2 and 3 the walk is allowed to reuse fresh subtrees
    /// ([`df_core::du::DuOptions::reusing_cache`]), which is what makes the
    /// walk of a *parent* nearly free: the child you have just come up from was
    /// counted a moment ago and is folded in whole rather than counted again.
    pub(super) fn begin_folder_sizes(&mut self, dir: PathBuf, now: Instant) -> bool {
        // The walk this replaces is cancelled first. `DuScanner::request`
        // supersedes by *root*, so arrowing from one directory into another
        // left the first walk running with nobody reading it — two threads
        // stat'ing a tree that is no longer on screen, which is precisely the
        // work PLAN §1 says must not happen.
        self.stop_folder_sizes();
        // A new directory's first numbers are worth ordering straight away
        // rather than waiting out a clock the last one started.
        self.folders_sorted = None;
        // Depth 1 and the cheap child-count pass: the column is about this
        // directory's own rows, and everything below them is counted *into*
        // them rather than reported.
        let options = df_core::du::DuOptions::at_depth(1)
            .counting_children()
            .reusing_cache();
        let tab = self.tabs.active_index();
        // **Not on a network mount.** `cross_filesystems` keeps a walk from
        // *wandering* onto one, but it cannot see that the root itself is one:
        // an sshfs or NFS mount browsed as an ordinary path is an ordinary path
        // as far as `st_dev` goes, and a walk of somebody's NFS home is minutes
        // of round trips nobody asked for, holding the mount busy while they
        // are trying to browse it. Asked once per directory rather than per
        // frame, which is what recording the refusal here buys: the pane is
        // "measured by nobody" and the next frame does not ask again.
        //
        // `m u` is untouched — a walk somebody typed goes wherever they pointed
        // it (see [`df_core::du::fstype`]).
        //
        // A phone or a camera is asked by its path first, before `statfs`
        // would put the question to the device itself: every read of one is a
        // USB round trip, and a locked phone holds it
        // ([`df_core::du::on_device`]).
        if df_core::du::on_device(&dir, &self.gvfs) {
            log::debug!("folder sizes: {} is on a phone", dir.display());
            self.folders.decline(dir, tab);
            return true;
        }
        if df_core::du::is_remote(&dir) {
            log::debug!("folder sizes: {} is a network mount", dir.display());
            self.folders.decline(dir, tab);
            return true;
        }
        let remembered = self.du().remembered(&dir);
        let children = self.du().remembered_children(&dir);
        // Recent, unchanged, and complete enough to stand on its own. The last
        // clause is what stops a record that gave up counting children — see
        // `MAX_TRACKED_DIRS` — from being served as the whole answer, and what
        // stops a directory whose children were never reported (a walk at depth
        // 0) from showing an empty column forever. `dirs <= 1` is a directory
        // with no subdirectories at all, whose empty child list is the truth.
        let settled = remembered.as_ref().is_some_and(|r| {
            r.fresh
                && r.record.children_complete
                && (!children.is_empty() || r.record.totals.dirs <= 1)
        });
        if settled {
            self.folders.begin_cached(dir, tab);
        } else {
            let token = self.du().request_with(dir.clone(), options);
            self.folders.begin(dir, tab, token);
        }
        let mut seeded = false;
        if let Some(remembered) = &remembered {
            seeded |= self.folders.seed(&remembered.record, settled);
        }
        // After the record, so a child's own — newer — walk wins over what the
        // parent's last walk believed about it.
        seeded |= self.folders.seed_children(&children);
        if seeded {
            self.apply_folder_sizes(now);
        }
        true
    }

    pub(super) fn stop_folder_sizes(&mut self) {
        if let (Some(du), Some(token)) = (&self.du, self.folders.token()) {
            du.cancel(token);
        }
        self.restore_stat_sizes();
        self.folders.clear();
    }

    /// Put every directory row's `Entry::len` back to what `stat` said.
    ///
    /// The walk writes its answer into `Entry::len` because that is the field
    /// the size sort reads — and then nothing used to write it back, so a
    /// listing kept the walked number after the column was turned off, after
    /// the linemode changed, and after the walk was stopped. Everything else
    /// that asks a row how big it is (the spot panel, a dialog, a future
    /// column) then read a recursive total from a field documented as the stat
    /// size, with no way to tell which it had.
    ///
    /// No rebuild: this is not a reorder, and a listing that resorted itself
    /// because the size column was switched off would be the rows moving for a
    /// reason nobody could see.
    pub(super) fn restore_stat_sizes(&mut self) {
        // Only the listing the numbers were written into. The sizes are keyed
        // by name, and a directory called `photos` in the folder you have just
        // walked into is not the `photos` the last walk measured.
        //
        // Named explicitly — the recorded tab *and* the recorded directory —
        // rather than asked as `watches(&self.cwd())`. That guard was read
        // against wherever the cursor is *now*, so the one case this function
        // exists for, navigating away with a walk in flight, was the case it
        // refused: by the time `stop_folder_sizes` ran, `cwd()` was the new
        // directory, `watches` said no, and the walked totals stayed in the old
        // listing's `Entry::len` for as long as the tab held it in history.
        let (dir, tab) = (self.folders.dir().to_path_buf(), self.folders.tab());
        if dir.as_os_str().is_empty() {
            return;
        }
        // The tab may have been closed or dragged into another window since,
        // and the index is a position in the strip rather than an identity — so
        // the path is checked as well, which is what makes the pair a name.
        let Some(pane) = self
            .tabs
            .iter()
            .nth(tab)
            .map(|t| &t.cwd)
            .filter(|pane| pane.path() == dir)
        else {
            return;
        };
        let restore: HashMap<String, u64> = pane
            .dir
            .entries()
            .iter()
            .filter(|entry| entry.is_dir())
            .filter_map(|entry| {
                self.folders
                    .stat_len(&entry.name)
                    .map(|len| (entry.name.clone(), len))
            })
            .collect();
        if restore.is_empty() {
            return;
        }
        let Some(pane) = self.tabs.iter_mut().nth(tab) else {
            return;
        };
        pane.cwd.dir.revise_entries_in_place(|entries| {
            for entry in entries.iter_mut() {
                if let Some(len) = restore.get(&entry.name) {
                    entry.len = *len;
                }
            }
            true
        });
    }

    /// Push the walk's numbers into the rows, so the size *sort* sees them.
    ///
    /// The twin of [`App::apply_usage_sizes`], and the same argument: `len` is
    /// the field the sort reads, so writing it there is what makes `, s` order
    /// directories by what is in them. The `~` and the `12 items` cannot live
    /// in a `u64` and stay in [`crate::folders::Folders`].
    ///
    /// ## Why the rows do not move on every batch
    ///
    /// The walk streams: ten batches a second, each one a few directories'
    /// running totals. Re-sorting the listing on each of them was the rows
    /// shuffling continuously for as long as a big directory took to count —
    /// unreadable on its own, and worse than that for a **visual run**, whose
    /// anchor is a position in the listing: every reorder moved a different
    /// file under a run somebody was drawing.
    ///
    /// So the write and the reorder are separated. The numbers always land,
    /// because the column reads them; the *order* changes only when it is what
    /// the user asked for (the sort is by size), nobody is mid-run, and at most
    /// once every [`FOLDER_RESORT`] — enough that the biggest thing still
    /// floats to the top while the walk runs, slow enough to read.
    ///
    /// `Folders` is lent out and given back rather than copied into a map keyed
    /// by an owned `String` per directory row: this runs about ten times a
    /// second while a walk streams, and a map existed only to end the borrow
    /// of `self.folders` before `self.tabs` is taken mutably. `Folders::default()`
    /// is empty, so the borrow checker's stand-in is also the honest value if a
    /// panic unwound past here.
    pub(super) fn apply_folder_sizes(&mut self, now: Instant) {
        let mut folders = std::mem::take(&mut self.folders);
        // What each row said before the walk reached it, so the number can be
        // put back when the column goes away (see [`App::restore_stat_sizes`]).
        for entry in self.tab().cwd.dir.entries().iter() {
            if !entry.is_dir() {
                continue;
            }
            if folders
                .size(&entry.name)
                .is_some_and(|size| size.bytes != entry.len)
            {
                folders.remember_stat(&entry.name, entry.len);
            }
        }

        let write = |entries: &mut [df_core::fs::Entry]| {
            let mut changed = false;
            for entry in entries.iter_mut() {
                if !entry.is_dir() {
                    continue;
                }
                if let Some(size) = folders.size(&entry.name) {
                    if entry.len != size.bytes {
                        entry.len = size.bytes;
                        changed = true;
                    }
                }
            }
            changed
        };

        let reorder = self.mgr.sort_by == SortBy::Size
            && self.visual.is_none()
            && self
                .folders_sorted
                .is_none_or(|at| now.saturating_duration_since(at) >= FOLDER_RESORT);
        let dir = &mut self.tabs.active_mut().cwd.dir;
        if reorder {
            // The cursor keeps its *name* through the rebuild, so the row being
            // read stays the row being read however far it travels.
            if dir.revise_entries(write) {
                self.folders_sorted = Some(now);
            }
        } else {
            dir.revise_entries_in_place(write);
        }
        self.folders = folders;
    }

    /// Put the sizes back into a listing that has just been read again.
    pub(super) fn relist_folder_sizes(&mut self, now: Instant) {
        let (cwd, tab) = (self.cwd(), self.tabs.active_index());
        if self.folders.is_empty()
            || !self.folders.is_about(&cwd, tab)
            || self.tab().cwd.dir.state() != df_core::fs::LoadState::Loaded
        {
            return;
        }
        // Lent out, as `apply_folder_sizes` lends it.
        let mut folders = std::mem::take(&mut self.folders);
        let dir = &self.tab().cwd.dir;
        let present: HashSet<&str> = dir.entries().iter().map(|e| e.name.as_str()).collect();
        folders.keep(|name| present.contains(name));
        self.folders = folders;
        // One reorder with the numbers in place, not one a moment later.
        self.folders_sorted = None;
        self.apply_folder_sizes(now);
    }

    /// `m u`, and the palette's "Show disk usage": the mode goes on, or off.
    pub(super) fn toggle_usage(&mut self, now: Instant) {
        if self.usage.is_some() {
            self.leave_usage(now);
            return;
        }
        let dir = self.cwd();
        // What the cache already knows, read before the walk is asked for so
        // it is what was known *before* this walk and not a record the walk
        // might, on a tiny directory, already have replaced. The directory's
        // own total at any age: a stale number is a far better denominator
        // than the zero the bars would otherwise be a share of.
        let remembered = self
            .du()
            .remembered(&dir)
            .map(|remembered| remembered.record.totals.total_bytes);
        let mut children = self.du().remembered_children(&dir);
        // …and what the size column has on screen right now. Its walk is about
        // to be cancelled by the request below — same root — and a walk the
        // cache only hears from when it finishes leaves nothing behind when it
        // is cut short. The running numbers it had reached are still the best
        // estimate of the rows it had reached, and they are the numbers the
        // person was just looking at: a bar that started from them carries on
        // from the column, where one that started from the cache alone would
        // drop to nothing for every row the column had counted past the cache.
        // `seed` keeps the larger of a name given twice, so a stale cache
        // record never lowers a fresher running count.
        let tab = self.tabs.active_index();
        if self.folders.is_about(&dir, tab) {
            for entry in self.tab().cwd.dir.entries() {
                let Some(size) = self.folders.size(&entry.name) else {
                    continue;
                };
                children.push(df_core::du::ChildTotal {
                    name: entry.name.clone(),
                    totals: df_core::du::DuTotals {
                        total_bytes: size.bytes,
                        apparent_bytes: size.bytes,
                        files: 0,
                        dirs: 0,
                    },
                    entries: None,
                    fresh: false,
                });
            }
        }
        // The files' part of the total, for when the directory itself has no
        // record to take one from. Every entry, hidden or not, because the
        // walk counts every entry.
        let files_bytes = self
            .tab()
            .cwd
            .dir
            .entries()
            .iter()
            .filter(|entry| !entry.is_dir())
            .fold(0u64, |sum, entry| sum.saturating_add(entry.len));
        // Depth 1: the mode shows this directory's children, and every level
        // below that is counted into them rather than listed.
        //
        // Reusing the cache: a subtree counted recently and unchanged since is
        // folded in whole instead of counted again. Speed over exactness, the
        // bargain the size column already makes, and the one that makes `m u`
        // on a parent you have just walked up to nearly free. Approximate
        // records are still refused (`DuCache::reusable_under`), so the walk
        // never builds an estimate on an estimate.
        let options = df_core::du::DuOptions::at_depth(1).reusing_cache();
        let token = self.du().request_with(dir.clone(), options);
        let previous = SortOptions {
            by: self.mgr.sort_by,
            reverse: self.mgr.sort_reverse,
            ..self.sort()
        };
        let mut usage = crate::usage::Usage::new(dir, token, previous, now);
        // The immediate estimate: the rows carry the remembered sizes from the
        // first frame, and the walk corrects them as it goes.
        let seeded = usage.seed(&children, remembered, files_bytes);
        self.usage = Some(usage);
        // Into `Entry::len` *before* the sort below, so the FLIP carries every
        // row to its estimated place in one movement. After it, the rows would
        // land in the old order's idea of "biggest" and then jump again a
        // frame later when the first update arrived.
        if seeded {
            self.apply_usage_sizes();
        }
        // Biggest first — which *is* the drill-down (PLAN §7.3). The sort is
        // the existing one, applied by the existing command, so the FLIP
        // animation carries the rows to their new places exactly as `, s`
        // would. Not reversed: the size sort is biggest-first on its own
        // (`df_core::fs::sort`, the way `ls -S` and yazi's are), and asking
        // for it reversed here put the *smallest* thing at the top of a mode
        // whose one job is to put the biggest there.
        self.flip_before = Some(self.last_layout.clone());
        self.sort_by(SortBy::Size, false, None);
        self.toasts.notice("Measuring…", now);
    }

    /// `Esc`, the toggle again, or navigating away.
    pub(super) fn leave_usage(&mut self, now: Instant) {
        let Some(usage) = self.usage.take() else {
            return;
        };
        if let Some(du) = &self.du {
            // A walk nobody is looking at is work nobody asked for (PLAN §1).
            du.cancel(usage.token);
        }
        self.flip_before = Some(self.last_layout.clone());
        self.sort_by(usage.previous_sort.by, usage.previous_sort.reverse, None);
        // The mode's own walk superseded the size column's — same root, so
        // `request_with` cancelled it — and the cache it filled is exactly
        // what the column wants. Dropping this makes the next frame ask again,
        // and the answer is already sitting in the cache.
        //
        // **Before the rescan, not after.** `rescan` looks at this state to
        // decide whether the directory it is re-reading is one being measured;
        // clearing it afterwards meant `rescan` saw the record it was about to
        // throw away, marked it stale, and the next frame started from nothing
        // instead of from the cache the mode had just filled.
        self.folders.clear();
        // Re-read, so the directory rows go back to the honest zero they
        // started as rather than keeping numbers nothing is maintaining.
        self.rescan(&usage.dir.clone(), now);
    }

    /// Take whatever the walk has said since the last frame.
    ///
    /// Returns whether anything on screen moved. Early-returns on the common
    /// case — the mode is off — so a session that never used it never touches
    /// a channel.
    pub(super) fn poll_usage(&mut self, now: Instant) -> bool {
        if self.usage.is_none() {
            return false;
        }
        // The mode belongs to a directory; walking out of it ends it.
        let cwd = self.cwd();
        if self.usage.as_ref().is_some_and(|u| !u.is_about(&cwd)) {
            self.leave_usage(now);
            return true;
        }
        // Through the one door, for the reason `poll_folders` gives.
        if self.du.is_none() {
            return false;
        }
        let messages = self.drain_du();
        let mut changed = false;
        for message in messages {
            let Some(usage) = &mut self.usage else { break };
            if message.token() != usage.token {
                // A walk that has been superseded. Its numbers are about a
                // directory nobody is looking at.
                continue;
            }
            match message {
                df_core::du::DuMessage::Progress { updates, .. } => {
                    changed |= usage.apply(&updates);
                }
                df_core::du::DuMessage::Done { totals, .. } => {
                    usage.finish(totals.total_bytes);
                    let summary = format!(
                        "{} in {}",
                        crate::format::human_size(usage.total()),
                        plural(totals.files as usize, "file", "files")
                    );
                    self.toasts.notice(summary, now);
                    changed = true;
                }
                df_core::du::DuMessage::Failed { error, .. } => {
                    let message = error.to_string();
                    self.leave_usage(now);
                    self.toasts.error(message, now);
                    return true;
                }
                // Neither is asked for by this mode: `Started` is the bell
                // that a walk exists, and `Counts` is the size column's cheap
                // pass, which a drill-down that is about to have real numbers
                // has no use for.
                df_core::du::DuMessage::Started { .. } | df_core::du::DuMessage::Counts { .. } => {}
            }
        }
        if changed {
            self.apply_usage_sizes();
        }
        changed
    }

    /// Push the walk's numbers into the rows, and re-sort around them.
    ///
    /// The sizes go into [`df_core::fs::Entry::len`] itself rather than being
    /// carried alongside, because that is the field the size *sort* reads — and
    /// the whole point of the mode is that the biggest thing floats to the top
    /// while the walk is still running. Free as a side effect: `Tab`'s size
    /// linemode and the spot panel agree with the bars, because there is one
    /// number.
    pub(super) fn apply_usage_sizes(&mut self) {
        let Some(usage) = &self.usage else { return };
        // A map, not a list to scan: a walk reports ten times a second and a
        // directory can hold thousands of rows, so a linear search per row
        // would be the one part of this mode that got slower the more there was
        // to measure.
        let weights: HashMap<String, u64> = self
            .tab()
            .cwd
            .dir
            .entries()
            .iter()
            .filter(|entry| entry.is_dir())
            .filter_map(|entry| {
                usage
                    .weight(&entry.name)
                    .map(|weight| (entry.name.clone(), weight.bytes))
            })
            .collect();
        if weights.is_empty() {
            return;
        }
        self.tabs.active_mut().cwd.dir.revise_entries(|entries| {
            let mut changed = false;
            for entry in entries.iter_mut() {
                if let Some(bytes) = weights.get(&entry.name) {
                    if entry.len != *bytes {
                        entry.len = *bytes;
                        changed = true;
                    }
                }
            }
            changed
        });
    }
}
